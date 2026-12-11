//! Durable intent transitions shared by Native and ACP. Worktree access stays with the host.
use anyhow::{Context, Result, ensure};
use pl_studio_protocol::{AgentBackend, StateError, Thread};
use pl_studio_storage::{
    agent_close::{AgentCloseRecord, OwnedWorktreeBinding},
    studio_store::StudioStorage,
    workspace_identity::WorkspaceIdentity,
    worktree_lease::WorktreeLease,
};
use pl_tool::collaboration::control::AgentWorktreeCleanup;

use crate::{directory_state::StudioDirectoryState, records::DirectoryMember};

/// The collaboration-tree identity a saved close intent must still describe.
pub struct ChildCloseIdentity {
    agent_id: String,
    parent_id: String,
    root_id: String,
    workspace_id: String,
}

impl ChildCloseIdentity {
    pub fn native(thread: &Thread) -> Result<Self> {
        Ok(Self {
            agent_id: thread.id.clone(),
            parent_id: thread
                .parent_thread_id
                .clone()
                .context("cannot close a root as a child")?,
            root_id: thread.root_thread_id.clone(),
            workspace_id: thread.workspace_id.clone(),
        })
    }

    pub fn acp(member: &DirectoryMember) -> Result<Self> {
        ensure!(
            matches!(&member.agent.backend, AgentBackend::Acp { .. }),
            "ACP close requires an ACP member"
        );
        Ok(Self {
            agent_id: member.agent.thread_id.clone(),
            parent_id: member
                .parent_thread_id
                .clone()
                .context("cannot close root as child")?,
            root_id: member.root_thread_id.clone(),
            workspace_id: member.session.workspace_id.clone(),
        })
    }

    pub fn agent_id(&self) -> &str {
        &self.agent_id
    }

    pub fn ensure_matches(&self, record: &AgentCloseRecord) -> Result<()> {
        ensure!(
            record.agent_id == self.agent_id
                && record.parent_id == self.parent_id
                && record.root_id == self.root_id
                && record.workspace_id == self.workspace_id,
            "saved close identity differs from the original collaboration tree"
        );
        Ok(())
    }
}

/// Borrows the original Storage and directory owners. The host supplies the exact lease
/// identity validator and error adaptation used by the existing physical boundary.
pub struct CloseIntents<'a> {
    storage: &'a StudioStorage,
    directory: &'a StudioDirectoryState,
    validate_lease: fn(&WorktreeLease) -> Result<()>,
    input_error: fn(anyhow::Error) -> anyhow::Error,
}

impl<'a> CloseIntents<'a> {
    pub fn new(
        storage: &'a StudioStorage,
        directory: &'a StudioDirectoryState,
        validate_lease: fn(&WorktreeLease) -> Result<()>,
        input_error: fn(anyhow::Error) -> anyhow::Error,
    ) -> Self {
        Self {
            storage,
            directory,
            validate_lease,
            input_error,
        }
    }

    pub async fn read(&self, id: &str) -> Result<Option<AgentCloseRecord>> {
        self.storage
            .agent_close(id, self.validate_lease)
            .await
            .map_err(self.input_error)
    }

    async fn save(&self, record: &AgentCloseRecord) -> Result<()> {
        self.storage
            .save_agent_close(record, self.validate_lease)
            .await
            .map_err(self.input_error)
    }

    async fn save_and_publish(&self, record: &AgentCloseRecord) -> Result<()> {
        self.save(record).await?;
        self.directory.commit_explicit_close(&record.agent_id).await
    }

    /// Upgrade or reopen a qualified, retriable intent without modifying its frozen binding.
    pub async fn retry(&self, record: &mut AgentCloseRecord, force: bool) -> Result<bool> {
        let mut updated = false;
        if force && !record.force && !record.worktree_cleanup.is_terminal() {
            record.force = true;
            updated = true;
        }
        if !record.execution_closed || !record.worktree_cleanup.is_terminal() {
            if record.error.take().is_some() {
                updated = true;
            }
            if record.execution_closed
                && matches!(record.worktree_cleanup, AgentWorktreeCleanup::Failed { .. })
            {
                record.worktree_cleanup = AgentWorktreeCleanup::Pending;
                updated = true;
            }
        }
        if updated {
            record.changed()?;
            self.save_and_publish(record).await?;
        }
        Ok(updated)
    }

    /// Persist the irreversible execution seal. If saving does not give a definitive result,
    /// keep the physical workspace sealed until the original job can be reconciled.
    pub async fn create(
        &self,
        identity: &ChildCloseIdentity,
        worktree: Option<OwnedWorktreeBinding>,
        force: bool,
        restore_seal: impl FnOnce(&str, WorkspaceIdentity) -> Result<()>,
    ) -> Result<AgentCloseRecord> {
        let record = AgentCloseRecord {
            agent_id: identity.agent_id.clone(),
            parent_id: identity.parent_id.clone(),
            root_id: identity.root_id.clone(),
            workspace_id: identity.workspace_id.clone(),
            revision: 1,
            force,
            worktree,
            git: None,
            execution_closed: false,
            worktree_cleanup: AgentWorktreeCleanup::Pending,
            error: None,
        };
        if let Some(binding) = &record.worktree
            && let Some(frozen) = self
                .storage
                .workspace_identity(&record.agent_id)
                .await
                .map_err(crate::session_data_error::SessionDataError::WorkspaceIdentityStorage)?
        {
            ensure!(
                frozen == binding.identity,
                "closed child physical identity changed"
            );
        }
        // The product transaction is the permanent execution seal. A readback error is not rollback.
        let saved = self.save(&record).await;
        if let Some(binding) = &record.worktree {
            match self.read(&record.agent_id).await {
                Ok(Some(actual)) if actual == record => {
                    restore_seal(&record.agent_id, binding.identity.clone())?
                }
                Ok(None) => {}
                Ok(_) => anyhow::bail!("close intent changed during save; resources preserved"),
                Err(error) => {
                    restore_seal(&record.agent_id, binding.identity.clone())?;
                    return Err(error.context(
                        "close save outcome unresolved; physical workspace remains sealed",
                    ));
                }
            }
        }
        saved?;
        self.directory
            .commit_explicit_close(&record.agent_id)
            .await?;
        Ok(record)
    }

    /// Called only after the original execution/physical owners acknowledge idle.
    pub async fn mark_execution_closed(&self, record: &mut AgentCloseRecord) -> Result<()> {
        if !record.execution_closed {
            record.execution_closed = true;
            record.error = None;
            record.changed()?;
            self.save(record).await?;
        }
        self.directory.commit_explicit_close(&record.agent_id).await
    }

    pub async fn record_failure(
        &self,
        id: &str,
        failure: impl FnOnce() -> StateError,
    ) -> Result<Option<AgentCloseRecord>> {
        let Some(mut record) = self.read(id).await? else {
            return Ok(None);
        };
        record.error = Some(failure());
        record.changed()?;
        self.save_and_publish(&record).await?;
        Ok(Some(record))
    }
}

pub fn agent_close_recovery_issue(
    record: &AgentCloseRecord,
) -> Option<pl_studio_protocol::StudioRecoveryIssue> {
    use pl_studio_protocol::{
        StudioRecoveryImpact, StudioRecoveryIssue, StudioRecoveryIssueAction,
        StudioRecoveryIssueCategory, StudioRecoveryIssueScope,
    };
    let residual_registration = matches!(
        record.worktree_cleanup,
        AgentWorktreeCleanup::NotPresent {
            registration_present: true,
            ..
        }
    );
    if record.execution_closed
        && record.worktree_cleanup.is_terminal()
        && record.error.is_none()
        && !residual_registration
    {
        return None;
    }
    Some(StudioRecoveryIssue {
        id: format!("agent-close:{}", record.agent_id),
        scope: StudioRecoveryIssueScope::Thread,
        category: StudioRecoveryIssueCategory::Storage,
        impact: StudioRecoveryImpact::Advisory,
        action: if residual_registration && record.error.is_none() {
            StudioRecoveryIssueAction::None
        } else {
            StudioRecoveryIssueAction::Retry
        },
        workspace_id: Some(record.workspace_id.clone()),
        thread_id: Some(record.agent_id.clone()),
        message: record.error.as_ref().map_or_else(
            || {
                if residual_registration {
                    "Closed child path is absent; its exact Git registration was preserved without pruning".into()
                } else {
                    "Explicit child close has unfinished execution or owned-worktree cleanup".into()
                }
            },
            |error| error.message.clone(),
        ),
        worktree: None,
    })
}

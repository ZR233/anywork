//! The explicit execution seal and one original owned-worktree binding, not a history source.
use pl_tool::collaboration::control::{AgentCloseResult, AgentWorktreeCleanup};
#[cfg(test)]
mod migration;
use super::{
    StudioStore,
    object::{PersistedStudioObject, checked_bump_revision, list_objects, load_object, put_object},
};
use crate::studio::worktree::worktree_lease::{
    WorkspaceEndpoint, WorkspaceIdentity, WorktreeLease, WorktreeLeaseOwnerKind,
};
use anyhow::{Result, ensure};
use sea_orm::TransactionTrait;
use serde::{Deserialize, Serialize};

pub(super) async fn upgrade_bindings(db: &impl sea_orm::ConnectionTrait) -> Result<()> {
    pl_studio_migration::agent_close::upgrade_bindings::<AgentCloseRecord>(db).await
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(crate) struct OwnedWorktreeBinding {
    pub(in crate::studio) lease: WorktreeLease,
    pub identity: WorkspaceIdentity,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(crate) struct AgentCloseGitGrant {
    pub delivery: WorkspaceIdentity,
    pub expected_head: String,
    pub expected_common_dir: String,
    /// An interrupted remove must never replay its authority against a replacement path.
    pub removal_started: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum AgentCloseStatus {
    Closing,
    CloseFailed,
    Closed,
}

impl AgentCloseStatus {
    pub(crate) fn thread_status(self) -> crate::ThreadStatus {
        match self {
            Self::Closing => crate::ThreadStatus::Closing,
            Self::CloseFailed => crate::ThreadStatus::CloseFailed,
            Self::Closed => crate::ThreadStatus::Closed,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(crate) struct AgentCloseRecord {
    pub agent_id: String,
    pub parent_id: String,
    pub root_id: String,
    pub workspace_id: String,
    pub revision: u64,
    pub force: bool,
    pub worktree: Option<OwnedWorktreeBinding>,
    pub git: Option<AgentCloseGitGrant>,
    pub execution_closed: bool,
    pub worktree_cleanup: AgentWorktreeCleanup,
    pub error: Option<crate::StateError>,
}

impl AgentCloseRecord {
    pub(crate) fn changed(&mut self) -> Result<()> {
        checked_bump_revision(&mut self.revision, "agent close")
    }

    pub(crate) fn result(&self) -> AgentCloseResult {
        AgentCloseResult {
            agent_id: self.agent_id.clone(),
            execution_closed: self.execution_closed,
            worktree_cleanup: self.worktree_cleanup.clone(),
        }
    }

    pub(crate) fn lifecycle_status(&self) -> AgentCloseStatus {
        if self.error.is_some()
            || matches!(self.worktree_cleanup, AgentWorktreeCleanup::Failed { .. })
        {
            AgentCloseStatus::CloseFailed
        } else if self.execution_closed && self.worktree_cleanup.is_terminal() {
            AgentCloseStatus::Closed
        } else {
            AgentCloseStatus::Closing
        }
    }
}

pub(in crate::studio) fn agent_close_recovery_issue(
    record: &AgentCloseRecord,
) -> Option<crate::StudioRecoveryIssue> {
    use crate::{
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

impl PersistedStudioObject for AgentCloseRecord {
    type PersistenceDto = Self;
    const OWNER_KIND: &'static str = "thread";
    const OBJECT_KIND: &'static str = "agentClose";
    const SCHEMA_VERSION: i64 = 3;

    fn revision(&self) -> u64 {
        self.revision
    }
    fn to_persistence_dto(&self) -> Self {
        self.clone()
    }
    fn from_persistence_dto(dto: Self) -> Result<Self> {
        Ok(dto)
    }
    fn validate_owner(&self, owner: &str) -> Result<()> {
        ensure!(
            self.agent_id == owner && self.parent_id != owner && self.root_id != owner,
            "agent close owner identity mismatch"
        );
        if let Some(binding) = &self.worktree {
            let lease = &binding.lease;
            lease.validate_identity()?;
            ensure!(
                lease.owner_kind == WorktreeLeaseOwnerKind::Child
                    && lease.owner_thread_id == owner
                    && lease.root_thread_id == self.root_id
                    && lease.workspace_id == self.workspace_id
                    && binding.identity.matches_root(&lease.path),
                "agent close worktree ownership mismatch"
            );
            ensure!(
                matches!(binding.identity.endpoint, WorkspaceEndpoint::Ssh { .. })
                    == lease.ssh_alias.is_some(),
                "close endpoint differs from the original lease transport"
            );
            WorkspaceIdentity::canonical(
                binding.identity.endpoint.clone(),
                binding.identity.root.clone(),
            )?;
            match &self.worktree_cleanup {
                AgentWorktreeCleanup::Removed { path }
                | AgentWorktreeCleanup::NotPresent { path, .. } => ensure!(
                    *path == lease.path,
                    "close result path differs from its ownership binding"
                ),
                AgentWorktreeCleanup::NotApplicable => {
                    anyhow::bail!("owned worktree cannot have a not-applicable result")
                }
                AgentWorktreeCleanup::Pending | AgentWorktreeCleanup::Failed { .. } => {}
            }
            if let Some(grant) = &self.git {
                ensure!(
                    grant.delivery.endpoint == binding.identity.endpoint
                        && grant.delivery != binding.identity
                        && !grant.expected_common_dir.is_empty()
                        && matches!(grant.expected_head.len(), 40 | 64)
                        && grant
                            .expected_head
                            .bytes()
                            .all(|byte| byte.is_ascii_hexdigit()),
                    "invalid exact child close Git grant"
                );
                WorkspaceIdentity::canonical(
                    grant.delivery.endpoint.clone(),
                    grant.delivery.root.clone(),
                )?;
            }
        } else {
            ensure!(
                self.git.is_none(),
                "close without an owned worktree has a Git grant"
            );
            ensure!(
                !matches!(
                    self.worktree_cleanup,
                    AgentWorktreeCleanup::Removed { .. } | AgentWorktreeCleanup::NotPresent { .. }
                ),
                "close without ownership cannot report worktree removal"
            );
        }
        ensure!(
            self.execution_closed || self.worktree_cleanup == AgentWorktreeCleanup::Pending,
            "worktree result precedes real execution closure"
        );
        Ok(())
    }
}

impl StudioStore {
    pub(crate) async fn agent_close(&self, id: &str) -> Result<Option<AgentCloseRecord>> {
        load_object(self.database(), id).await
    }

    pub(crate) async fn agent_closes(&self) -> Result<Vec<AgentCloseRecord>> {
        list_objects(self.database()).await
    }

    /// An unpublished old candidate never grants deletion; its source is left untouched.
    pub(crate) fn has_legacy_retirement(&self, id: &str) -> bool {
        self.legacy_retirements.contains(id)
    }

    /// The domain job owns this transaction even when its original caller stops waiting.
    pub(crate) async fn save_agent_close(&self, record: &AgentCloseRecord) -> Result<()> {
        record.validate_owner(&record.agent_id)?;
        let tx = self.database().begin().await?;
        put_object(&tx, &record.agent_id, record, crate::studio::unix_seconds()).await?;
        tx.commit().await?;
        Ok(())
    }
}

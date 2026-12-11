//! Durable child close intent shared by Native and ACP children.
//!
//! `ChildCloseCoordinator` owns the saved record's lifecycle: resuming an existing intent, proving
//! its binding still matches the frozen lease, freezing a new intent, advancing execution-close
//! progress and recording failures. Each backend proves the closing identity from its own directory
//! facts and releases its own owner; neither re-implements the record transitions. No model or
//! execution workspace is restored while closing a saved child.
use super::{StudioThreadFactory, errors::resource_error};
use crate::Thread;
use crate::studio::worktree::worktree_lease::WorktreeLeasePhysical;
use crate::studio::{
    agent_close::state_error,
    store::agent_close::{AgentCloseRecord, OwnedWorktreeBinding},
    worktree::{workspace_preparation, worktree_lease::WorkspaceCloseSeal},
};
use crate::thread_assembler::ThreadAssemblyError;
use anyhow::{Context, Result, ensure};
use pl_studio_session::agent_close::{
    ChildCloseIdentity, CloseIntents, agent_close_recovery_issue,
};
use pl_tool::collaboration::control::{AgentCloseResult, AgentWorktreeCleanup};

/// The exact binding that was qualified under the reversible close admission.
pub(crate) struct PreparedChildClose {
    identity: ChildCloseIdentity,
    action: CloseAction,
}

enum CloseAction {
    Resume,
    New {
        worktree: Option<Box<OwnedWorktreeBinding>>,
        seal: Option<WorkspaceCloseSeal>,
    },
}

impl PreparedChildClose {
    pub(crate) fn has_new_worktree(&self) -> bool {
        matches!(
            &self.action,
            CloseAction::New {
                worktree: Some(_),
                ..
            }
        )
    }

    pub(crate) async fn admit(
        &mut self,
        factory: &StudioThreadFactory,
        closing: &std::collections::BTreeSet<String>,
        force: bool,
        mut ensure_idle: impl FnMut(&str) -> Result<()>,
    ) -> Result<()> {
        if let CloseAction::New {
            worktree: Some(binding),
            seal,
        } = &mut self.action
        {
            let admission = factory.admit_owned_worktree_close(binding, closing).await?;
            ensure_idle(&binding.lease.owner_thread_id)?;
            for borrower in admission.borrowers()? {
                ensure_idle(&borrower)?;
            }
            factory.check_owned_worktree_close(binding, force).await?;
            *seal = Some(admission);
        }
        Ok(())
    }

    pub(crate) async fn persist(
        self,
        factory: &StudioThreadFactory,
        force: bool,
    ) -> Result<AgentCloseRecord> {
        let coordinator = factory.child_close(&self.identity);
        match self.action {
            CloseAction::Resume => coordinator
                .resume(force)
                .await?
                .context("saved close intent disappeared"),
            CloseAction::New {
                worktree,
                seal: _seal,
            } => {
                coordinator
                    .create(worktree.map(|binding| *binding), force)
                    .await
            }
        }
    }
}

/// Durable close-intent lifecycle for one child, independent of the owning backend.
pub(super) struct ChildCloseCoordinator<'a> {
    factory: &'a StudioThreadFactory,
    identity: &'a ChildCloseIdentity,
}

impl StudioThreadFactory {
    fn close_intents(&self) -> CloseIntents<'_> {
        CloseIntents::new(
            self.services.store.product(),
            &self.services.directory_state,
            crate::studio::store::agent_close::validate_lease,
            crate::studio::startup::input_error,
        )
    }

    pub(super) fn child_close<'a>(
        &'a self,
        identity: &'a ChildCloseIdentity,
    ) -> ChildCloseCoordinator<'a> {
        ChildCloseCoordinator {
            factory: self,
            identity,
        }
    }
}

impl ChildCloseCoordinator<'_> {
    /// Resume the saved intent: prove its identity and lease, honour a force upgrade while the
    /// worktree cleanup is still retriable, and restore the physical seal. `None` when no intent
    /// is saved yet.
    pub(super) async fn resume(&self, force: bool) -> Result<Option<AgentCloseRecord>> {
        let Some(mut record) = self
            .factory
            .close_intents()
            .read(self.identity.agent_id())
            .await?
        else {
            return Ok(None);
        };
        self.validate_saved(&record)?;
        if self
            .factory
            .close_intents()
            .retry(&mut record, force)
            .await?
        {
            self.factory.sync_agent_close_recovery(&record);
        }
        if let Some(binding) = &record.worktree
            && !record.worktree_cleanup.is_terminal()
        {
            self.factory
                .services
                .worktrees
                .restore_workspace_seal(&record.agent_id, binding.identity.clone())?;
        }
        Ok(Some(record))
    }

    /// Prove the saved record still describes this child and its immutable lease binding.
    /// Generic shutdown may settle Preserve, but can never change that binding.
    pub(super) fn validate_saved(&self, record: &AgentCloseRecord) -> Result<()> {
        self.identity.ensure_matches(record)?;
        let id = self.identity.agent_id();
        if let Some(binding) = &record.worktree {
            let current = self
                .factory
                .services
                .worktrees
                .get(id)
                .context("closed child ownership lease is missing")?;
            let original = &binding.lease;
            ensure!(
                current.owner_kind == original.owner_kind
                    && current.owner_thread_id == original.owner_thread_id
                    && current.root_thread_id == original.root_thread_id
                    && current.workspace_id == original.workspace_id
                    && current.repository_root == original.repository_root
                    && current.path == original.path
                    && current.base_commit == original.base_commit
                    && current.ssh_alias == original.ssh_alias,
                "closed child ownership binding changed"
            );
        }
        Ok(())
    }

    /// Freeze a new intent after the backend proved the child's workspace ownership.
    pub(super) async fn create(
        &self,
        worktree: Option<OwnedWorktreeBinding>,
        force: bool,
    ) -> Result<AgentCloseRecord> {
        self.factory
            .close_intents()
            .create(self.identity, worktree, force, |id, identity| {
                self.factory
                    .services
                    .worktrees
                    .restore_workspace_seal(id, identity)
            })
            .await
    }

    /// Advance the saved intent to execution-closed once every owner joined, then release the
    /// physical resources of a child that owns no worktree. Worktree cleanup stays with the caller.
    pub(super) async fn mark_execution_closed(&self) -> Result<AgentCloseRecord> {
        let id = self.identity.agent_id();
        let mut record = self
            .factory
            .close_intents()
            .read(id)
            .await?
            .context("close intent is missing")?;
        self.validate_saved(&record)?;
        self.factory
            .services
            .worktrees
            .ensure_thread_workspace_idle(id)?;
        self.factory
            .close_intents()
            .mark_execution_closed(&mut record)
            .await?;
        self.factory.sync_agent_close_recovery(&record);
        if record.worktree.is_none()
            && let Some(identity) = self.factory.services.store.workspace_identity(id).await?
        {
            // Retained SessionFiles are not a live use after all runtime owners joined.
            self.factory
                .services
                .worktrees
                .release_workspace_resources(id, &identity)?;
        }
        Ok(record)
    }
}

impl StudioThreadFactory {
    /// Native: the caller holds the root/tree coordinator. No model or execution workspace is restored.
    pub(crate) async fn prepare_native_child_close(
        &self,
        thread: &Thread,
        snapshot: Option<&any_agent::thread::ThreadSnapshot>,
    ) -> Result<PreparedChildClose> {
        self.validate_child_close_association(thread).await?;
        ensure!(
            !self
                .services
                .store
                .product()
                .has_legacy_retirement(&thread.id),
            "old unpublished retirement facts require explicit recovery; original data preserved"
        );
        let identity = ChildCloseIdentity::native(thread)?;
        if snapshot.is_none() {
            let record = self
                .services
                .store
                .agent_close(identity.agent_id())
                .await?
                .context("saved close intent disappeared")?;
            self.child_close(&identity).validate_saved(&record)?;
            return Ok(PreparedChildClose {
                identity,
                action: CloseAction::Resume,
            });
        }
        let snapshot = snapshot.context("explicit close needs the original saved assignment")?;
        self.validate_child_close(thread, snapshot)?;
        let assignment = crate::studio::workspace_receipt::from_snapshot(snapshot)
            .map_err(anyhow::Error::msg)?
            .context("child has no frozen workspace")?;
        let worktree = if assignment.mode == crate::AgentWorkspaceMode::Worktree {
            let lease = self
                .services
                .worktrees
                .get(&thread.id)
                .context("child ownership lease is missing")?;
            let physical =
                workspace_preparation::cleanup_identity(&self.services.store, &lease).await?;
            ensure!(
                physical.matches_root(&assignment.root),
                "owned worktree assignment changed"
            );
            Some(Box::new(OwnedWorktreeBinding {
                lease,
                identity: physical,
            }))
        } else {
            None
        };
        Ok(PreparedChildClose {
            identity,
            action: CloseAction::New {
                worktree,
                seal: None,
            },
        })
    }

    #[cfg(test)]
    pub(crate) async fn begin_child_close(
        &self,
        thread: &Thread,
        snapshot: Option<&any_agent::thread::ThreadSnapshot>,
        force: bool,
    ) -> Result<AgentCloseRecord> {
        self.prepare_native_child_close(thread, snapshot)
            .await?
            .persist(self, force)
            .await
    }

    /// ACP children use the existing workspace and final-worktree owners, not Native Threads.
    pub(crate) async fn prepare_acp_child_close(&self, id: &str) -> Result<PreparedChildClose> {
        let member = self.directory_member(id)?;
        let identity = ChildCloseIdentity::acp(&member)?;
        if let Some(record) = self.services.store.agent_close(id).await? {
            self.child_close(&identity).validate_saved(&record)?;
            return Ok(PreparedChildClose {
                identity,
                action: CloseAction::Resume,
            });
        }
        let worktree = if let Some(lease) = self.services.worktrees.get(id) {
            ensure!(
                lease.owner_kind
                    == crate::studio::worktree::worktree_lease::WorktreeLeaseOwnerKind::Child
                    && lease.owner_thread_id == id
                    && lease.root_thread_id == member.root_thread_id
                    && lease.workspace_id == member.session.workspace_id,
                "ACP child does not own this worktree"
            );
            let physical =
                workspace_preparation::cleanup_identity(&self.services.store, &lease).await?;
            ensure!(
                self.services.store.workspace_identity(id).await?.as_ref() == Some(&physical)
                    && physical.matches_root(&lease.path),
                "ACP execution workspace changed"
            );
            Some(Box::new(OwnedWorktreeBinding {
                lease,
                identity: physical,
            }))
        } else {
            None
        };
        Ok(PreparedChildClose {
            identity,
            action: CloseAction::New {
                worktree,
                seal: None,
            },
        })
    }

    pub(crate) async fn resume_acp_child_close(&self, id: &str) -> Result<()> {
        let identity = ChildCloseIdentity::acp(&self.directory_member(id)?)?;
        self.child_close(&identity)
            .resume(false)
            .await?
            .context("saved ACP close intent disappeared")?;
        Ok(())
    }

    /// Native: called only after actual Turn/tool/process/observer/writer/report ACK completion.
    pub(crate) async fn finish_child_execution(&self, thread: &Thread) -> Result<()> {
        let identity = ChildCloseIdentity::native(thread)?;
        self.child_close(&identity)
            .mark_execution_closed()
            .await
            .map(|_| ())
    }

    pub(crate) async fn finish_acp_child_execution(&self, id: &str) -> Result<()> {
        let identity = ChildCloseIdentity::acp(&self.directory_member(id)?)?;
        self.child_close(&identity)
            .mark_execution_closed()
            .await
            .map(|_| ())
    }

    pub(crate) async fn finish_acp_child_close(
        &self,
        id: &str,
    ) -> Result<(AgentCloseResult, Option<crate::StateError>)> {
        let identity = ChildCloseIdentity::acp(&self.directory_member(id)?)?;
        let mut record = self
            .services
            .store
            .agent_close(id)
            .await?
            .context("close intent is missing")?;
        self.child_close(&identity).validate_saved(&record)?;
        ensure!(
            record.execution_closed,
            "child execution/save owners have not finished"
        );
        match self.cleanup_one_owned_worktree(&mut record).await {
            Ok(()) => {
                self.services
                    .directory_state
                    .commit_explicit_close(id)
                    .await?;
                self.sync_agent_close_recovery(&record);
                Ok((record.result(), None))
            }
            Err(error) => {
                if !record.worktree_cleanup.is_terminal() {
                    record.worktree_cleanup = AgentWorktreeCleanup::Failed {
                        path: record
                            .worktree
                            .as_ref()
                            .map(|binding| binding.lease.path.clone()),
                        error: state_error(&error),
                    };
                }
                record.error = Some(state_error(&error));
                record.changed()?;
                self.services.store.save_agent_close(&record).await?;
                self.services
                    .directory_state
                    .commit_explicit_close(id)
                    .await?;
                self.sync_agent_close_recovery(&record);
                Ok((record.result(), record.error))
            }
        }
    }

    /// Live-sync `agent-close:{id}` into `StudioRecoveryRegistry` whenever a close record
    /// advances to a failure or terminal completion.
    pub(crate) fn sync_agent_close_recovery(&self, record: &AgentCloseRecord) {
        let issue_id = format!("agent-close:{}", record.agent_id);
        let issue = agent_close_recovery_issue(record);
        self.services
            .recovery
            .update_if_current(&issue_id, issue, || true);
    }

    /// Native worktree cleanup re-proves the same saved binding before touching Git.
    pub(super) fn validate_close_identity(
        &self,
        thread: &Thread,
        record: &AgentCloseRecord,
    ) -> Result<()> {
        let identity = ChildCloseIdentity::native(thread)?;
        self.child_close(&identity).validate_saved(record)
    }

    pub(crate) async fn record_child_close_error(
        &self,
        id: &str,
        error: &anyhow::Error,
    ) -> Result<()> {
        if let Some(record) = self
            .close_intents()
            .record_failure(id, || state_error(error))
            .await?
        {
            self.sync_agent_close_recovery(&record);
        }
        Ok(())
    }

    /// Qualify the current document's permanent intent, then publish the durable close job's progress.
    /// The Core owner's resource lifecycle cannot stand in for the execution-close ACK.
    pub(crate) async fn project_child_close(
        &self,
        thread: &crate::Thread,
        snapshot: &any_agent::thread::ThreadSnapshot,
    ) -> Result<(), ThreadAssemblyError> {
        let result = async {
            anyhow::ensure!(
                crate::studio::agent_close::is_explicitly_closed(snapshot)?,
                "explicit close projection requires canonical intent"
            );
            let record = self
                .services
                .store
                .agent_close(&thread.id)
                .await?
                .context("close intent is missing")?;
            self.validate_close_identity(thread, &record)?;
            self.services
                .directory_state
                .commit_explicit_close(&thread.id)
                .await?;
            Ok::<_, anyhow::Error>(())
        }
        .await;
        result.map_err(|error| resource_error("project durable child closure", error))
    }

    pub(crate) async fn child_close_storage(
        &self,
        thread: &crate::Thread,
        current: &any_agent::thread::current::ThreadCurrent,
    ) -> Result<
        std::sync::Arc<pl_studio_session::conversation_store::ProjectionBinding>,
        ThreadAssemblyError,
    > {
        if current.thread_id != thread.id {
            return Err(ThreadAssemblyError::Identity(thread.id.clone()));
        }
        crate::studio::storage::thread_writer::ThreadStorageSink::new(
            self.services.store.clone(),
            thread.clone(),
        )
        .await
        .map(|sink| sink.binding())
        .map_err(|error| resource_error("open closing child persistence", error))
    }

    pub(crate) fn validate_child_close(
        &self,
        thread: &crate::Thread,
        snapshot: &any_agent::thread::ThreadSnapshot,
    ) -> Result<(), ThreadAssemblyError> {
        let saved = snapshot
            .extensions
            .get(crate::studio::workspace_receipt::EXTENSION)
            .ok_or_else(|| {
                ThreadAssemblyError::Identity(format!(
                    "child {} has no workspace receipt",
                    thread.id
                ))
            })?;
        let assignment = crate::studio::workspace_receipt::from_payload(&saved.payload)
            .map_err(|error| resource_error("decode closing child workspace", error))?;
        self.validate_child_close_workspace(thread, &assignment)
    }

    pub(crate) fn validate_child_close_workspace(
        &self,
        thread: &crate::Thread,
        assignment: &crate::AgentWorkspaceAssignmentSnapshot,
    ) -> Result<(), ThreadAssemblyError> {
        use crate::studio::worktree::worktree_lease::WorktreeLeaseOwnerKind;
        let lease = self.services.worktrees.get(&thread.id);
        if assignment.mode != crate::AgentWorkspaceMode::Worktree {
            // In particular a reviewer never owns the worktree named by its review assignment.
            if lease.is_some() {
                return Err(ThreadAssemblyError::Identity(
                    "non-worktree child owns an unexpected lease".into(),
                ));
            }
            return Ok(());
        }
        let receipt = assignment
            .worktree
            .as_ref()
            .filter(|receipt| receipt.path == assignment.root)
            .ok_or_else(|| {
                ThreadAssemblyError::Identity("invalid closing worktree receipt".into())
            })?;
        let lease = lease
            .filter(|lease| {
                lease.owner_kind == WorktreeLeaseOwnerKind::Child
                    && lease.owner_thread_id == thread.id
                    && lease.root_thread_id == thread.root_thread_id
                    && lease.workspace_id == thread.workspace_id
                    && lease.repository_root == receipt.repository_root
                    && lease.path == receipt.path
                    && lease.base_commit == receipt.base_commit
            })
            .ok_or_else(|| {
                ThreadAssemblyError::Identity(
                    "closing child workspace ownership cannot be proven".into(),
                )
            })?;
        lease
            .validate_identity()
            .map_err(|error| resource_error("validate closing child workspace", error))
    }

    /// Directory inheritance identifies the collaboration tree, not a child's assigned checkout.
    pub(super) async fn validate_child_close_association(
        &self,
        thread: &crate::Thread,
    ) -> Result<(), ThreadAssemblyError> {
        let parent_id = thread
            .parent_thread_id
            .as_deref()
            .ok_or(ThreadAssemblyError::Closed)?;
        let parent = self.directory_member(parent_id)?;
        let root = self.directory_member(&thread.root_thread_id)?;
        if root.parent_thread_id.is_some()
            || root.agent.thread_id != root.root_thread_id
            || parent.root_thread_id != root.agent.thread_id
            || parent.session.workspace_id != thread.workspace_id
            || root.session.workspace_id != thread.workspace_id
            || parent.session.workspace_path != thread.workspace_path
            || root.session.workspace_path != thread.workspace_path
            || parent.session.workspace_mode != thread.workspace_mode
            || root.session.workspace_mode != thread.workspace_mode
        {
            return Err(ThreadAssemblyError::Identity(
                "closing child directory ancestry changed".into(),
            ));
        }
        Ok(())
    }
}

//! One explicit child close owns only its frozen Git worktree, never its history or SessionFiles.
use super::StudioThreadFactory;
use crate::Thread;
use crate::{
    agent::worktree::{
        ChildCleanupSite, ChildRetirementError, ExecutorWorktreeBackend, WorktreeBackend,
        WorktreeHandle, WorktreeManager, WorktreeRetirementRequest,
    },
    studio::{
        agent_close::state_error,
        store::agent_close::{AgentCloseGitGrant, AgentCloseRecord, OwnedWorktreeBinding},
        worktree::worktree_lease::{WorkspaceCloseSeal, WorkspaceEndpoint, WorkspaceIdentity},
    },
};
use anyhow::{Context, Result, ensure};
use pl_studio_storage::agent_close::RemovalPhase;
use pl_tool::collaboration::control::{AgentCloseResult, AgentWorktreeCleanup};
use std::{
    path::{Path, PathBuf},
    sync::Arc,
};

impl StudioThreadFactory {
    pub(crate) async fn finish_child_worktree_cleanup(
        &self,
        thread: &Thread,
    ) -> Result<(AgentCloseResult, Option<crate::StateError>)> {
        let mut record = self
            .services
            .store
            .agent_close(&thread.id)
            .await?
            .context("close intent is missing")?;
        ensure!(
            record.execution_closed,
            "child execution/save owners have not finished"
        );
        let cleanup = async {
            self.validate_close_identity(thread, &record)?;
            self.cleanup_one_owned_worktree(&mut record).await
        }
        .await;
        match cleanup {
            Ok(()) => {
                self.services
                    .directory_state
                    .commit_explicit_close(&thread.id)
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
                let mut failure = error;
                record.error = Some(state_error(&failure));
                record.changed()?;
                if let Err(save) = self.services.store.save_agent_close(&record).await {
                    failure =
                        failure.context(format!("close result save remains unconfirmed: {save:#}"));
                } else {
                    self.services
                        .directory_state
                        .commit_explicit_close(&thread.id)
                        .await?;
                    self.sync_agent_close_recovery(&record);
                }
                Ok((record.result(), Some(state_error(&failure))))
            }
        }
    }

    pub(super) async fn cleanup_one_owned_worktree(
        &self,
        record: &mut AgentCloseRecord,
    ) -> Result<()> {
        let Some(binding) = record.worktree.clone() else {
            record.worktree_cleanup = AgentWorktreeCleanup::NotApplicable;
            record.error = None;
            record.changed()?;
            return self.services.store.save_agent_close(record).await;
        };
        if let Some(frozen) = self
            .services
            .store
            .workspace_identity(&record.agent_id)
            .await?
        {
            ensure!(
                frozen == binding.identity,
                "closed child physical identity changed"
            );
        }
        let manager = self.close_worktree_manager(&binding).await?;
        let handle = child_handle(&binding);
        let common = close_repository(&manager, &binding).await?;
        if let Some(grant) = &record.git {
            ensure!(
                grant.expected_common_dir == common,
                "close repository common-dir changed"
            );
        }
        if record.worktree_cleanup.is_terminal() {
            // A completed request cannot delete a new site at the same path, even with force.
            match &record.worktree_cleanup {
                AgentWorktreeCleanup::Removed { .. } => {
                    manager.verify_child_retired(&handle, &common).await?;
                    self.settle_closed_worktree(&record.agent_id).await?;
                }
                AgentWorktreeCleanup::NotPresent {
                    registration_present,
                    ..
                } => {
                    let (site, registered) =
                        manager.child_cleanup_site(&handle, record.force).await?;
                    ensure!(
                        site.is_none() && registered == *registration_present,
                        "absent child path/registration changed; replacement preserved"
                    );
                }
                _ => anyhow::bail!("owned worktree has an invalid terminal result"),
            }
            if record.error.is_some() {
                record.error = None;
                record.changed()?;
                self.services.store.save_agent_close(record).await?;
            }
            self.services
                .worktrees
                .release_workspace_seal(&record.agent_id, &binding.identity)?;
            return Ok(());
        }
        self.ensure_close_storage_outside(&binding.identity).await?;
        self.services
            .worktrees
            .ensure_thread_workspace_idle(&record.agent_id)?;
        self.services
            .worktrees
            .try_seal_workspace(
                &record.agent_id,
                binding.identity.clone(),
                &std::collections::BTreeSet::from([record.agent_id.clone()]),
            )?
            .durable()?;
        let removal = self
            .services
            .worktrees
            .begin_workspace_removal(&record.agent_id, &binding.identity)?;
        let (site, registration_present) =
            manager.child_cleanup_site(&handle, record.force).await?;
        let Some(site) = site else {
            record.worktree_cleanup = AgentWorktreeCleanup::NotPresent {
                path: binding.lease.path,
                registration_present,
            };
            record.error = None;
            record.changed()?;
            self.services.store.save_agent_close(record).await?;
            removal.complete();
            self.services
                .worktrees
                .release_workspace_seal(&record.agent_id, &binding.identity)?;
            return Ok(());
        };
        ensure!(
            !record
                .git
                .as_ref()
                .is_some_and(|grant| grant.phase != RemovalPhase::Preflight),
            "previous Git removal outcome is unresolved; refusing to replay it against a possible replacement"
        );
        let (delivery, request) = self
            .checked_child_retirement(
                &manager,
                &binding,
                &record.root_id,
                &site,
                common,
                record.force,
            )
            .await?;
        if let Some(grant) = &record.git {
            ensure!(
                grant.delivery == delivery
                    && grant
                        .expected_site
                        .as_ref()
                        .is_none_or(|site| *site == request.expected_site),
                "previous close grant delivery identity changed; possible replacement preserved"
            );
        }
        record.git = Some(AgentCloseGitGrant {
            delivery,
            expected_head: request.expected_head.clone(),
            expected_common_dir: request.expected_common_dir.clone(),
            phase: RemovalPhase::CheckoutRequested,
            expected_site: Some(request.expected_site.clone()),
        });
        record.changed()?;
        // The exact delete grant crosses its real transaction ACK before Git is called.
        self.services.store.save_agent_close(record).await?;
        #[cfg(test)]
        self.child_git_removal_pause.reach(&record.agent_id).await;
        if let Err(error) = manager.retire_child_classified(&handle, &request).await {
            let retryable = match &error {
                ChildRetirementError::BeforeRemoval(_) => true,
                // A known command refusal can be retried only after re-proving the remaining site.
                ChildRetirementError::Remove(error) if removal_definitely_refused(error) => {
                    matches!(manager.child_cleanup_site(&handle, request.force).await,
                        Ok((Some(current), true)) if current.head == request.expected_head)
                }
                ChildRetirementError::Remove(_) | ChildRetirementError::Verify(_) => false,
            };
            if retryable && let Some(grant) = &mut record.git {
                grant.phase = RemovalPhase::Preflight;
            }
            return Err(error.into());
        }
        if let Some(grant) = &mut record.git {
            grant.phase = RemovalPhase::Complete;
        }
        record.worktree_cleanup = AgentWorktreeCleanup::Removed {
            path: binding.lease.path,
        };
        record.error = None;
        record.changed()?;
        self.services.store.save_agent_close(record).await?;
        self.settle_closed_worktree(&record.agent_id).await?;
        removal.complete();
        self.services
            .worktrees
            .release_workspace_seal(&record.agent_id, &binding.identity)?;
        Ok(())
    }

    /// Seal physical admission while the backend checks its existing execution owner and Git.
    /// The owner's resident lease is not evidence of active execution.
    pub(super) async fn admit_owned_worktree_close(
        &self,
        binding: &OwnedWorktreeBinding,
        closing: &std::collections::BTreeSet<String>,
    ) -> Result<WorkspaceCloseSeal> {
        self.ensure_close_storage_outside(&binding.identity).await?;
        let id = &binding.lease.owner_thread_id;
        self.services
            .worktrees
            .try_seal_workspace(id, binding.identity.clone(), closing)
    }

    pub(super) async fn check_owned_worktree_close(
        &self,
        binding: &OwnedWorktreeBinding,
        force: bool,
    ) -> Result<()> {
        let manager = self.close_worktree_manager(binding).await?;
        let common = close_repository(&manager, binding).await?;
        let (site, _) = manager
            .child_cleanup_site(&child_handle(binding), force)
            .await?;
        let Some(site) = site else {
            // There is no checkout to delete. Cleanup rechecks the
            // location and reports any remaining Git registration after execution closes.
            return Ok(());
        };
        self.checked_child_retirement(
            &manager,
            binding,
            &binding.lease.root_thread_id,
            &site,
            common,
            force,
        )
        .await?;
        Ok(())
    }

    /// Admission and removal share the same checkout and root workspace identity checks.
    async fn checked_child_retirement(
        &self,
        manager: &WorktreeManager,
        binding: &OwnedWorktreeBinding,
        root_id: &str,
        site: &ChildCleanupSite,
        common: String,
        force: bool,
    ) -> Result<(WorkspaceIdentity, WorktreeRetirementRequest)> {
        if binding.identity.endpoint == WorkspaceEndpoint::Local {
            let path = PathBuf::from(&binding.identity.root);
            let expected = path.clone();
            let actual = tokio::task::spawn_blocking(move || dunce::canonicalize(path)).await??;
            ensure!(
                actual == expected,
                "owned child path changed canonical identity"
            );
        }
        let delivery = self
            .services
            .store
            .workspace_identity(root_id)
            .await?
            .context("actual root delivery workspace has no frozen physical binding")?;
        ensure!(
            delivery.endpoint == binding.identity.endpoint && delivery != binding.identity,
            "root delivery workspace endpoint or identity differs from owned child"
        );
        // A cold or closed root has no live tool package; its frozen identity is the delivery site.
        if let Ok((workspace, project)) = self.actual_tool_workspace(root_id) {
            let actual = self
                .resolve_workspace_identity(&project, workspace.root())
                .await?;
            ensure!(
                actual == delivery,
                "actual root delivery assignment changed"
            );
        } else if delivery.endpoint == WorkspaceEndpoint::Local {
            let expected = PathBuf::from(&delivery.root);
            let path = expected.clone();
            let actual = tokio::task::spawn_blocking(move || dunce::canonicalize(path)).await??;
            ensure!(
                actual == expected,
                "frozen root delivery path changed canonical identity"
            );
        }
        let request = WorktreeRetirementRequest {
            delivery_target: delivery.root.clone().into(),
            expected_head: site.head.clone(),
            expected_site: site.site_id.clone(),
            expected_common_dir: common.clone(),
            force,
        };
        manager
            .validate_child_retirement(&child_handle(binding), &request, site)
            .await?;
        Ok((delivery, request))
    }

    async fn settle_closed_worktree(&self, id: &str) -> Result<()> {
        use crate::studio::worktree::worktree_lease::WorktreeLeaseState;
        let mut lease = self
            .services
            .worktrees
            .get(id)
            .context("closed worktree lease disappeared")?;
        // Final close retains all independent refs. Generic release cannot replay this close's
        // physical authority; its exact terminal result remains in the durable close record.
        if !matches!(
            lease.state,
            WorktreeLeaseState::Preserved | WorktreeLeaseState::Cleaned
        ) {
            lease.transition(WorktreeLeaseState::Preserved);
            self.services.worktrees.record_durable(lease).await?;
        }
        Ok(())
    }

    async fn close_worktree_manager(
        &self,
        binding: &OwnedWorktreeBinding,
    ) -> Result<WorktreeManager> {
        let root = PathBuf::from(&binding.lease.repository_root);
        let home = self.services.store.product().paths().home().to_owned();
        let (backend, pool_root): (Arc<dyn WorktreeBackend>, PathBuf) =
            match &binding.identity.endpoint {
                WorkspaceEndpoint::Local => {
                    let executor = pl_remote_helper::Executor::local()?;
                    let pool = crate::studio::worktree::workspace_preparation::worktree_pool_root(
                        &home, &executor,
                    )?;
                    (Arc::new(ExecutorWorktreeBackend::new(executor)), pool)
                }
                WorkspaceEndpoint::Ssh { .. } => {
                    let host = super::ssh_binding::open_frozen_workspace(
                        &self.services.ssh_manager,
                        &binding.identity.endpoint,
                        &root.to_string_lossy(),
                        "frozen close SSH endpoint is not configured",
                        "frozen close endpoint or repository canonical identity changed",
                    )
                    .await?;
                    let executor = host.files().executor().clone();
                    let pool = crate::studio::worktree::workspace_preparation::worktree_pool_root(
                        &home, &executor,
                    )?;
                    (Arc::new(ExecutorWorktreeBackend::new(executor)), pool)
                }
            };
        Ok(WorktreeManager::new(pool_root, root, backend))
    }

    async fn ensure_close_storage_outside(&self, identity: &WorkspaceIdentity) -> Result<()> {
        if identity.endpoint == WorkspaceEndpoint::Local {
            let home = self.services.store.product().paths().home().to_owned();
            let home = tokio::task::spawn_blocking(move || dunce::canonicalize(home)).await??;
            ensure!(
                !home.starts_with(&identity.root),
                "cannot remove a worktree containing Studio history or reliable resources; original data preserved"
            );
        }
        Ok(())
    }
}

fn child_handle(binding: &OwnedWorktreeBinding) -> WorktreeHandle {
    WorktreeHandle {
        path: binding.lease.path.clone().into(),
        base_commit: binding.lease.base_commit.clone(),
    }
}

async fn close_repository(
    manager: &WorktreeManager,
    binding: &OwnedWorktreeBinding,
) -> Result<String> {
    manager
        .git_common_dir(Path::new(&binding.lease.repository_root))
        .await?
        .context("close repository common-dir cannot be resolved")
}

/// A partial removal or transport failure never releases the persisted fence.
pub(in crate::studio) fn removal_definitely_refused(
    error: &crate::agent::worktree::WorktreeError,
) -> bool {
    matches!(
        error,
        crate::agent::worktree::WorktreeError::Embedded(
            pl_git::Failure::Invalid(_)
                | pl_git::Failure::Unsupported(_)
                | pl_git::Failure::Changed
                | pl_git::Failure::Git(_)
        )
    )
}

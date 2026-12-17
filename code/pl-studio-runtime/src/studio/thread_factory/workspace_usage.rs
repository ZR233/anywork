//! Resolve outside the canonical admission mutex; no business workspace preparation precedes it.
use super::{StudioThreadFactory, errors::resource_error};
use crate::session::ThreadAssemblyError;
use crate::studio::{
    WorkspaceRecord,
    worktree::worktree_lease::{WorkspaceIdentity, WorkspaceUsageLease, WorktreeLease},
};
use anyhow::Result;
use std::path::Path;

impl StudioThreadFactory {
    pub(super) async fn confirm_worktree_binding(
        &self,
        verified: &WorktreeLease,
        usage: &WorkspaceUsageLease,
        preparation: &impl crate::session::WorkspaceBindingAdmission,
    ) -> Result<()> {
        let write = preparation.with_binding_admission(&verified.owner_thread_id, || {
            self.services
                .worktrees
                .prepare_verified_binding(verified, usage)
                .map_err(super::errors::WorkspacePreparationFailure)
                .map_err(Into::into)
        })?;
        let confirmed = self
            .services
            .worktrees
            .confirm_prepared_binding(write)
            .await?;
        preparation.with_binding_admission(&verified.owner_thread_id, || {
            self.services
                .recovery
                .confirm_worktree(verified, &confirmed, || {
                    self.services
                        .worktrees
                        .get(&confirmed.owner_thread_id)
                        .as_ref()
                        == Some(&confirmed)
                });
            Ok(())
        })
    }
    /// Restore execution seals and only unfinished physical delete seals before preparation opens.
    pub(in crate::studio) async fn restore_workspace_admission(
        &self,
        leases: Vec<WorktreeLease>,
    ) -> Result<()> {
        let records = self.services.store.agent_closes().await?;
        let catalog = self.services.store.product().catalog();
        let mut orphaned_count = 0usize;
        for record in &records {
            if catalog.agent_by_thread(&record.agent_id).is_some() {
                self.services
                    .directory_state
                    .commit_explicit_close(&record.agent_id)
                    .await?;
            } else {
                // Historical or cross-store skew can leave an agentClose row in studio.sqlite
                // after its session is gone from catalog.toml. Skip directory projection without
                // aborting startup, while still restoring or releasing any physical worktree seal.
                orphaned_count += 1;
                tracing::debug!(
                    agent_id = %record.agent_id,
                    root_id = %record.root_id,
                    execution_closed = record.execution_closed,
                    worktree_terminal = record.worktree_cleanup.is_terminal(),
                    "skipping explicit-close directory projection for agent absent from catalog"
                );
            }
            if let Some(binding) = &record.worktree {
                if record.worktree_cleanup.is_terminal() {
                    self.services
                        .worktrees
                        .release_workspace_seal(&record.agent_id, &binding.identity)?;
                } else {
                    self.services
                        .worktrees
                        .restore_workspace_seal(&record.agent_id, binding.identity.clone())?;
                    self.services
                        .worktrees
                        .preserve_workspace_resources(&record.agent_id, binding.identity.clone());
                }
            }
        }
        if orphaned_count > 0 {
            tracing::warn!(
                orphaned_count,
                "skipped explicit-close directory projection for agentClose records absent from catalog"
            );
        }
        // Pending physical seals must precede hydration so cleanupRequested is not downgraded.
        // Conversely, hydration's legacy-resource protection cannot revive a terminal member's
        // already returned use: retained SessionFiles and refs are not live borrowers.
        self.services
            .worktrees
            .restore(&self.services.store, leases)
            .await?;
        for record in &records {
            if record.worktree_cleanup.is_terminal() {
                self.services
                    .worktrees
                    .release_stopped_runtime_resources(&record.agent_id);
            }
        }
        Ok(())
    }

    pub(in crate::studio) async fn reserve_workspace_use(
        &self,
        id: &str,
        project: &WorkspaceRecord,
    ) -> Result<WorkspaceUsageLease> {
        self.services
            .worktrees
            .reserve_project_workspace(id, &self.services.ssh_manager, project)
            .await
    }
    pub(in crate::studio) async fn resolve_workspace_identity(
        &self,
        project: &WorkspaceRecord,
        root: &Path,
    ) -> Result<WorkspaceIdentity> {
        crate::studio::worktree::worktree_lease::resolve_physical_workspace(
            &self.services.ssh_manager,
            project,
            root,
        )
        .await
    }

    pub(in crate::studio) async fn assign_workspace_use(
        &self,
        usage: &WorkspaceUsageLease,
        project: &WorkspaceRecord,
        root: &Path,
    ) -> Result<WorkspaceIdentity> {
        let identity = self.resolve_workspace_identity(project, root).await?;
        self.assign_workspace_identity(usage, identity).await
    }

    pub(in crate::studio) async fn assign_workspace_identity(
        &self,
        usage: &WorkspaceUsageLease,
        identity: WorkspaceIdentity,
    ) -> Result<WorkspaceIdentity> {
        let owner = self.services.worktrees.usage_owner(usage)?;
        if self
            .services
            .store
            .thread_preparation(&owner)
            .await?
            .is_some()
        {
            self.services
                .store
                .bind_thread_preparation(&owner, &identity)
                .await?;
        }
        self.services
            .worktrees
            .assign_workspace(usage, identity.clone())?;
        self.services
            .store
            .bind_workspace_identity(&self.services.worktrees.usage_owner(usage)?, &identity)
            .await?;
        Ok(identity)
    }

    pub(in crate::studio) fn workspace_usage_error(error: anyhow::Error) -> ThreadAssemblyError {
        resource_error("workspace physical usage admission", error)
    }
}

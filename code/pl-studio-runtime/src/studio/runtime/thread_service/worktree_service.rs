//! Worktree commands exposed to the native bridge and the SDK client.
//!
//! Every command reads the persisted lease as its only ownership fact and re-derives the
//! physical manager from it, so a local and an SSH thread are served by the same code path.

use std::path::{Path, PathBuf};

use anyhow::{Context, Result};

use crate::agent::worktree::{WorktreeHandle, WorktreeManager, WorktreeOwnership};
use crate::studio::StudioRecoveryWorktreeOwner;
use crate::studio::thread_factory::ExecutionWorkspaceCheck;
use crate::studio::worktree::migration;
use crate::studio::worktree::workspace_preparation::{
    manager_from_lease, repository_manager, resolved_project_root,
};
use crate::studio::worktree::worktree_lease::{
    WorkspaceIdentity, WorktreeLease, WorktreeLeaseOwnerKind, WorktreeLeaseState,
};
use crate::{
    BranchInfoDto, RepositoryBranchListingDto, StudioWorktreeInspection, ThreadWorktreeStatusDto,
};

use super::super::StudioRuntime;

fn handle(lease: &WorktreeLease) -> WorktreeHandle {
    WorktreeHandle {
        path: PathBuf::from(&lease.path),
        base_commit: lease.base_commit.clone(),
    }
}

fn owner_label(kind: WorktreeLeaseOwnerKind) -> StudioRecoveryWorktreeOwner {
    match kind {
        WorktreeLeaseOwnerKind::Session => StudioRecoveryWorktreeOwner::Session,
        WorktreeLeaseOwnerKind::Child => StudioRecoveryWorktreeOwner::Child,
    }
}

impl StudioRuntime {
    /// Lists one Project's local branches together with its current checkout.
    pub async fn list_workspace_branches(
        &self,
        workspace_id: String,
    ) -> Result<RepositoryBranchListingDto> {
        let project = self
            .session_commands
            .directory
            .project_snapshot()
            .await
            .into_iter()
            .find(|project| project.id == workspace_id)
            .context("selected Project not found")?;
        let home = self.store.product().paths().home().to_owned();
        let project_root = resolved_project_root(&project)?;
        let (repository_root, manager, _) = repository_manager(
            &home,
            &self.workspaces.ssh_manager,
            project.ssh_alias.as_deref(),
            &project_root,
        )
        .await?;
        let listing = manager.list_branches(&repository_root).await?;
        Ok(RepositoryBranchListingDto {
            current_branch: listing.current_branch,
            head_commit: listing.head_commit,
            branches: listing
                .branches
                .into_iter()
                .map(|branch| BranchInfoDto {
                    name: branch.name,
                    commit: branch.commit,
                    is_head: branch.is_head,
                })
                .collect(),
        })
    }

    /// Reports one Thread's worktree facts; `None` means the Thread has no worktree lease.
    pub async fn get_thread_worktree_status(
        &self,
        thread_id: String,
    ) -> Result<Option<ThreadWorktreeStatusDto>> {
        let Some(lease) = self.workspaces.worktrees.get(&thread_id) else {
            return Ok(None);
        };
        Ok(Some(self.worktree_status(&lease).await))
    }

    /// Turns the checkout's detached `HEAD` into a named branch at the same commit.
    pub async fn create_thread_worktree_branch(
        &self,
        thread_id: String,
        branch_name: String,
    ) -> Result<ThreadWorktreeStatusDto> {
        let lease = self.require_lease(&thread_id)?;
        let manager = self.manager_for(&lease).await?;
        let branch = manager
            .create_branch(Path::new(&lease.path), &branch_name)
            .await?;
        let updated = self
            .remember_lease(&lease, |lease| {
                lease.branch_name = Some(branch.name.clone());
                lease.head_commit = Some(branch.commit.clone());
            })
            .await?;
        Ok(self.worktree_status(&updated).await)
    }

    /// Rebuilds a session worktree whose managed directory disappeared.
    ///
    /// An archive recovery snapshot is preferred, so uncommitted and untracked work returns.
    /// Without one the checkout is rebuilt from the original branch, the last recorded `HEAD`,
    /// the frozen base commit or the repository `HEAD`, in that order.
    pub async fn recreate_thread_worktree(
        &self,
        thread_id: String,
        base_ref: Option<String>,
    ) -> Result<ThreadWorktreeStatusDto> {
        let lease = self.require_lease(&thread_id)?;
        anyhow::ensure!(
            lease.owner_kind == WorktreeLeaseOwnerKind::Session
                && lease.owner_thread_id == lease.root_thread_id,
            "only a root session worktree can be recreated"
        );
        let manager = self.manager_for(&lease).await?;
        let pool_root = manager.pool_root().to_owned();
        let target = migration::pooled_target(&pool_root, &lease);
        anyhow::ensure!(
            !target.symlink_metadata().is_ok(),
            "the managed worktree directory still exists"
        );
        // A checkout whose directory was deleted outside Studio keeps its Git registration.
        // Rebuilding owns that exact leaf again, so the stale registration is released first
        // instead of colliding with the rebuilt one.
        let stale = WorktreeHandle {
            path: target.clone(),
            base_commit: lease.base_commit.clone(),
        };
        if manager.is_registered(&stale).await? {
            manager
                .cleanup(
                    &stale,
                    crate::agent::worktree::WorktreeCleanupPolicy::Discard,
                )
                .await
                .map_err(anyhow::Error::from)
                .context("the stale worktree registration could not be released")?;
        }
        let (head_commit, branch_name) = match &lease.snapshot_ref {
            Some(snapshot_ref) => {
                let restored = manager
                    .restore_snapshot(&target, snapshot_ref, lease.branch_name.as_deref())
                    .await
                    .context("the archive recovery snapshot could not be restored")?;
                (restored.head_commit, restored.branch_name)
            }
            None => {
                let commit = self
                    .rebuild_base_commit(&manager, &lease, base_ref.as_deref())
                    .await?;
                let ownership = WorktreeOwnership::Session {
                    thread_id: lease.root_thread_id.clone(),
                };
                manager
                    .create(crate::agent::worktree::WorktreeCreateSpec {
                        repo_root: PathBuf::from(&lease.repository_root),
                        root_thread_id: lease.root_thread_id.clone(),
                        ownership,
                        base_commit: commit.clone(),
                    })
                    .await
                    .map_err(|failure| failure.into_error())?;
                (commit, None)
            }
        };
        let target_text = target.to_string_lossy().into_owned();
        let previous_path = lease.path.clone();
        let updated = self
            .remember_lease(&lease, |lease| {
                lease.transition(WorktreeLeaseState::Active);
                lease.path = target_text.clone();
                lease.head_commit = Some(head_commit.clone());
                lease.branch_name = branch_name.clone();
                lease.migration_state =
                    pl_studio_storage::worktree_lease::WorktreeMigrationState::None;
                lease.legacy_path = None;
            })
            .await?;
        if previous_path != updated.path {
            self.rebind_identity(&updated, &previous_path).await?;
            migration::rewrite_saved_paths(
                &self.store,
                &self.session_commands.directory,
                &updated.owner_thread_id,
                &previous_path,
                &updated.path,
            )
            .await?;
        }
        // The missing-worktree diagnosis no longer describes this checkout, and a Thread that
        // can execute again must not stay blocked by its pre-repair entries.
        self.settle_workspace_repair(&updated.owner_thread_id).await;
        Ok(self.worktree_status(&updated).await)
    }

    /// Repeats a failed or pending one-time relocation of a legacy checkout.
    pub async fn retry_worktree_migration(
        &self,
        owner_kind: StudioRecoveryWorktreeOwner,
        owner_thread_id: String,
    ) -> Result<Option<ThreadWorktreeStatusDto>> {
        let Some(lease) = self.workspaces.worktrees.get(&owner_thread_id) else {
            return Ok(None);
        };
        anyhow::ensure!(
            owner_label(lease.owner_kind) == owner_kind,
            "worktree owner kind does not match its lease"
        );
        anyhow::ensure!(
            lease.ssh_alias.is_none(),
            "an SSH worktree moves when its session next activates"
        );
        anyhow::ensure!(
            !matches!(
                lease.state,
                WorktreeLeaseState::Cleaned | WorktreeLeaseState::CleanupRequested
            ),
            "a retired worktree has nothing left to move"
        );
        anyhow::ensure!(
            lease.migration_state
                != pl_studio_storage::worktree_lease::WorktreeMigrationState::None,
            "this worktree no longer has a pending relocation"
        );
        let (moved, _) = migration::migrate_local_lease(
            &self.store,
            &self.workspaces.worktrees,
            &self.session_commands.directory,
            &self.workspaces.ssh_manager,
            &lease,
        )
        .await?;
        let settled = self
            .remember_lease(&lease, |current| {
                current.path = moved.path.clone();
                current.migration_state = moved.migration_state;
                current.legacy_path = moved.legacy_path.clone();
            })
            .await?;
        // The relocation settled the recorded lease, so the entry published for its pre-move
        // facts is derived again from the location the checkout now has.
        self.settle_workspace_repair(&settled.owner_thread_id).await;
        Ok(Some(self.worktree_status(&settled).await))
    }

    fn require_lease(&self, thread_id: &str) -> Result<WorktreeLease> {
        self.workspaces
            .worktrees
            .get(thread_id)
            .with_context(|| format!("thread {thread_id} has no worktree lease"))
    }

    /// Rebuilds the managed checkout of an archived root session before it becomes visible.
    ///
    /// A checkout that is still present is simply reactivated. A missing one is rebuilt from
    /// its recovery snapshot or its original commit. An unreachable repository never blocks
    /// unarchiving: the session stays browsable and reports its missing workspace instead.
    pub(in crate::studio::runtime) async fn rebuild_archived_session_worktree(
        &self,
        thread_id: &str,
    ) -> Result<()> {
        let Some(lease) = self.workspaces.worktrees.get(thread_id) else {
            return Ok(());
        };
        if lease.owner_kind != WorktreeLeaseOwnerKind::Session || lease.owner_thread_id != thread_id
        {
            return Ok(());
        }
        let manager = match self.manager_for(&lease).await {
            Ok(manager) => manager,
            Err(error) => {
                tracing::warn!(
                    target: "worktree",
                    owner = thread_id,
                    reason = "restore_repository_unreachable",
                    %error,
                    "archived session kept its worktree lease as it is"
                );
                return Ok(());
            }
        };
        if manager.verify(&handle(&lease)).await.is_ok() {
            if lease.state != WorktreeLeaseState::Active {
                self.remember_lease(&lease, |lease| {
                    lease.transition(WorktreeLeaseState::Active);
                })
                .await?;
            }
            // The checkout is back in place, so its pre-archive diagnosis is settled.
            self.settle_workspace_repair(thread_id).await;
            return Ok(());
        }
        if let Err(error) = self
            .recreate_thread_worktree(thread_id.to_owned(), None)
            .await
        {
            tracing::warn!(
                target: "worktree",
                owner = thread_id,
                reason = "restore_worktree_rebuild_failed",
                %error,
                "archived session was restored without its worktree"
            );
        }
        Ok(())
    }

    async fn manager_for(&self, lease: &WorktreeLease) -> Result<WorktreeManager> {
        manager_from_lease(&self.store, &self.workspaces.ssh_manager, lease, None).await
    }

    /// Settles the Recovery of one repaired workspace owner.
    ///
    /// The worktree entry follows the lease the repair just recorded. The execution entry keeps
    /// its own owner, the actual workspace check, so a Thread that can execute again is
    /// unblocked without waiting for the next audit, while a failure which outlives the repair
    /// keeps whatever cause its own owner published.
    async fn settle_workspace_repair(&self, owner_thread_id: &str) {
        self.workspaces
            .workspace_recovery
            .settle_worktree_repair(owner_thread_id)
            .await;
        let thread = match self
            .session_commands
            .reads
            .read_protocol_thread(owner_thread_id)
            .await
        {
            Ok(thread) => thread,
            Err(error) => {
                tracing::debug!(
                    target: "worktree",
                    owner = owner_thread_id,
                    %error,
                    "repaired workspace has no published Thread to verify"
                );
                return;
            }
        };
        if self
            .session_commands
            .thread_factory
            .verify_execution_workspace(&thread, None, ExecutionWorkspaceCheck::Audit)
            .await
            .is_ok()
        {
            self.lifecycle
                .recovery
                .apply_execution_workspace_check(&thread, None);
            // A scan while the checkout was missing may have cached a failed
            // tool catalog for this same path. Supersede it even if that scan
            // is still running. Only the catalog owner can clear its issue.
            self.session_commands
                .thread_factory
                .retry_tool_refresh(owner_thread_id);
        }
    }

    /// Persists one edited lease as the next revision and keeps the in-memory table in step.
    ///
    /// The edit owns its own state transition: `transition` advances the revision itself, while a
    /// plain fact update advances that same single step here. Either way the stored lease is
    /// exactly the caller's next revision, never two steps ahead of the table.
    async fn remember_lease(
        &self,
        lease: &WorktreeLease,
        edit: impl FnOnce(&mut WorktreeLease),
    ) -> Result<WorktreeLease> {
        let next = lease
            .revision
            .checked_add(1)
            .context("worktree lease revision exhausted")?;
        let mut updated = lease.clone();
        edit(&mut updated);
        if updated.revision == lease.revision {
            updated.revision = next;
        }
        anyhow::ensure!(
            updated.revision == next,
            "worktree lease edit advanced more than one revision"
        );
        self.workspaces
            .worktrees
            .record_durable(updated.clone())
            .await?;
        Ok(updated)
    }

    /// Moves the frozen physical identity onto the rebuilt location.
    async fn rebind_identity(&self, lease: &WorktreeLease, previous_path: &str) -> Result<()> {
        let Some(previous) = self
            .store
            .workspace_identity(&lease.owner_thread_id)
            .await?
        else {
            return Ok(());
        };
        if !previous.matches_root(previous_path) {
            return Ok(());
        }
        let next = WorkspaceIdentity::canonical(previous.endpoint.clone(), lease.path.clone())?;
        self.store
            .product()
            .clear_rejected_workspace_identity(&lease.owner_thread_id, &previous)
            .await?;
        self.store
            .bind_workspace_identity(&lease.owner_thread_id, &next)
            .await?;
        Ok(())
    }

    async fn rebuild_base_commit(
        &self,
        manager: &WorktreeManager,
        lease: &WorktreeLease,
        base_ref: Option<&str>,
    ) -> Result<String> {
        let repository_root = PathBuf::from(&lease.repository_root);
        let requested = base_ref
            .map(str::trim)
            .filter(|value| !value.is_empty())
            .map(str::to_owned);
        for candidate in [
            requested,
            lease.branch_name.clone(),
            lease.head_commit.clone(),
            Some(lease.base_commit.clone()),
        ]
        .into_iter()
        .flatten()
        {
            if let Ok(commit) = manager
                .resolve_ref(&repository_root, Some(&candidate))
                .await
            {
                return Ok(commit);
            }
        }
        manager
            .resolve_ref(&repository_root, None)
            .await
            .map_err(anyhow::Error::from)
            .context("the repository has no commit to rebuild the worktree from")
    }

    async fn worktree_status(&self, lease: &WorktreeLease) -> ThreadWorktreeStatusDto {
        let observation = match self.manager_for(lease).await {
            Ok(manager) => manager.preview(&handle(lease)).await,
            Err(_) => Err(crate::agent::worktree::WorktreeError::Missing),
        };
        let (inspection, status, head) = match observation {
            Ok(status) => {
                let head = status.head.clone();
                (
                    StudioWorktreeInspection::Available,
                    Some(status),
                    Some(head),
                )
            }
            Err(crate::agent::worktree::WorktreeError::Missing) => (
                StudioWorktreeInspection::Missing,
                None,
                lease.head_commit.clone(),
            ),
            Err(crate::agent::worktree::WorktreeError::IdentityMismatch(_)) => (
                StudioWorktreeInspection::IdentityMismatch,
                None,
                lease.head_commit.clone(),
            ),
            Err(_) => (
                StudioWorktreeInspection::Unavailable,
                None,
                lease.head_commit.clone(),
            ),
        };
        let changed = status
            .as_ref()
            .map(|status| status.changed_files.len() as u32);
        let branch = status
            .as_ref()
            .map(|status| status.branch.clone())
            .unwrap_or_else(|| lease.branch_name.clone());
        ThreadWorktreeStatusDto {
            inspection,
            path: lease.path.clone(),
            repository_root: lease.repository_root.clone(),
            base_ref: lease.base_ref.clone(),
            base_commit: lease.base_commit.clone(),
            head_commit: head,
            branch_name: branch,
            dirty: changed.map(|count| count > 0),
            changed_count: changed,
            has_snapshot: lease.snapshot_ref.is_some(),
            migration_state: lease.migration_state.label().to_owned(),
            state: lease.state.label().to_owned(),
        }
    }
}

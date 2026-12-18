//! Physical cleanup stays in WorktreeManager; this record only retains the original operation.
use crate::studio::worktree::worktree_lease::WorktreeLeasePhysical;
use anyhow::{Context, Result, ensure};

use super::archive_host::ArchivePhysical;
use crate::{
    agent::worktree::{
        WorktreeCleanupPolicy, WorktreeError, WorktreeHandle, WorktreeManager, safe_component,
    },
    studio::{
        store::thread_archive::ThreadArchiveOperation,
        worktree::{
            workspace_preparation::{cleanup_identity, manager_from_lease},
            worktree_lease::{
                WorkspaceEndpoint, WorkspaceIdentity, WorktreeLease, WorktreeLeaseOwnerKind,
                WorktreeLeaseState,
            },
        },
    },
};

impl ArchivePhysical {
    /// One hidden ref per root session; the name is derived from the owner so a retry
    /// overwrites the same snapshot instead of accumulating references.
    fn snapshot_ref(lease: &WorktreeLease) -> String {
        format!(
            "{}{}",
            pl_git::WORKTREE_SNAPSHOT_REF_PREFIX,
            safe_component(&lease.root_thread_id)
        )
    }

    /// Captures uncommitted and untracked work into the hidden ref before the checkout goes.
    ///
    /// A checkout that is already gone has nothing to preserve; every other capture refusal
    /// keeps archiving from destroying work the user never committed.
    async fn capture_archive_snapshot(
        &self,
        manager: &WorktreeManager,
        lease: &WorktreeLease,
        handle: &WorktreeHandle,
    ) -> Result<WorktreeLease> {
        match manager.verify(handle).await {
            Ok(()) => {}
            Err(WorktreeError::Missing) => return Ok(lease.clone()),
            Err(error) => {
                tracing::warn!(
                    target: "worktree",
                    owner = %lease.owner_thread_id,
                    %error,
                    "archive snapshot skipped for an unreadable checkout"
                );
                return Ok(lease.clone());
            }
        }
        let snapshot_ref = Self::snapshot_ref(lease);
        let info = manager
            .capture_snapshot(&handle.path, &snapshot_ref)
            .await
            .context("the archive recovery snapshot could not be captured")?;
        let mut updated = lease.clone();
        updated.revision = lease
            .revision
            .checked_add(1)
            .context("worktree lease revision exhausted")?;
        updated.snapshot_ref = Some(info.ref_name);
        updated.snapshot_commit = Some(info.snapshot_commit);
        updated.head_commit = Some(info.head_commit);
        updated.branch_name = info.branch_name.or_else(|| lease.branch_name.clone());
        self.bindings
            .worktrees
            .record_durable(updated.clone())
            .await?;
        Ok(updated)
    }

    /// Permanent deletion keeps no recovery reference behind.
    async fn delete_archive_snapshot(
        &self,
        manager: &WorktreeManager,
        lease: &WorktreeLease,
    ) -> Result<()> {
        let snapshot_ref = lease
            .snapshot_ref
            .clone()
            .unwrap_or_else(|| Self::snapshot_ref(lease));
        manager
            .delete_snapshot(&snapshot_ref)
            .await
            .map_err(anyhow::Error::from)
            .context("the archive recovery snapshot could not be deleted")?;
        Ok(())
    }

    /// Collapses a lease whose repository cannot be reached and whose managed checkout is
    /// already gone. Nothing on disk can be protected in that state, so archiving and deletion
    /// finish instead of keeping a session stuck.
    async fn finish_unreachable_archive_lease(
        &self,
        operation: &mut ThreadArchiveOperation,
        index: usize,
        owner: &str,
        path: &str,
        identity: &WorkspaceIdentity,
        error: anyhow::Error,
    ) -> Result<()> {
        if identity.endpoint != WorkspaceEndpoint::Local {
            return Err(error);
        }
        if !self.release_unreachable_checkout(path).await? {
            return Err(error);
        }
        tracing::warn!(
            target: "worktree",
            owner,
            reason = "archive_repository_unreachable_checkout_released",
            path,
            %error,
            "archived thread released a checkout whose repository cannot be reached"
        );
        let leases = &self.bindings.worktrees;
        let mut cleaned = leases
            .get(owner)
            .context("archive cleanup lost its lease")?;
        if cleaned.state != WorktreeLeaseState::Cleaned {
            cleaned.transition(WorktreeLeaseState::Cleaned);
            leases.record_durable(cleaned).await?;
        }
        let mut completed = operation.clone();
        completed.worktrees[index].cleaned = true;
        completed.changed()?;
        self.store.save_thread_archive(&completed).await?;
        *operation = completed;
        leases.release_workspace_seal(owner, identity)?;
        Ok(())
    }

    /// Releases one local checkout whose repository cannot be reached.
    ///
    /// A checkout that is already gone protects nothing, and a real managed checkout inside the
    /// user-level pool belongs to this Studio installation, so an orphaned one is removed instead
    /// of keeping its Thread blocked forever. Any other path keeps the original failure visible.
    async fn release_unreachable_checkout(&self, path: &str) -> Result<bool> {
        match std::fs::symlink_metadata(path) {
            Err(source) if source.kind() == std::io::ErrorKind::NotFound => Ok(true),
            Ok(metadata) if metadata.is_dir() && !metadata.file_type().is_symlink() => {
                self.remove_orphaned_pool_checkout(path).await
            }
            _ => Ok(false),
        }
    }

    /// Removes one orphaned managed checkout from the user-level pool.
    ///
    /// The pool location is owned by this installation, so its managed leaf can be released even
    /// when the repository which registered it was deleted or moved away. Reliable Studio storage
    /// is never removable, and neither a link nor a path outside the local pool is touched.
    async fn remove_orphaned_pool_checkout(&self, path: &str) -> Result<bool> {
        let paths = self.store.product().paths();
        let pool = paths.worktrees_dir();
        let target = std::path::Path::new(path);
        if !target.starts_with(&pool) {
            return Ok(false);
        }
        let home = paths.home().to_owned();
        let target = target.to_owned();
        let removed = tokio::task::spawn_blocking(move || -> Result<bool> {
            let metadata = std::fs::symlink_metadata(&target)?;
            if metadata.file_type().is_symlink() || !metadata.is_dir() {
                return Ok(false);
            }
            let real_home = dunce::canonicalize(&home)?;
            let real_target = dunce::canonicalize(&target)?;
            ensure!(
                !real_home.starts_with(&real_target),
                "cannot remove a worktree containing Studio reliable storage"
            );
            pl_tool::workspace::path_safety::remove_dir_all_no_follow_force(&pool, &target)
                .map_err(|error| anyhow::anyhow!("{error}"))?;
            let mut current = target.parent();
            while let Some(dir) = current {
                if dir == pool.as_path() || !dir.starts_with(&pool) {
                    break;
                }
                if std::fs::remove_dir(dir).is_err() {
                    break;
                }
                current = dir.parent();
            }
            Ok(true)
        })
        .await??;
        Ok(removed)
    }

    pub(super) async fn clean_archive_worktree(
        &self,
        operation: &mut ThreadArchiveOperation,
        index: usize,
        deleting: bool,
    ) -> Result<()> {
        let entry = operation.worktrees[index].clone();
        let owner = &entry.lease.owner_thread_id;
        let leases = &self.bindings.worktrees;
        let current = leases
            .get(owner)
            .context("archive worktree lease disappeared")?;
        ensure!(
            current.owner_kind == entry.lease.owner_kind
                && current.workspace_id == entry.lease.workspace_id
                && current.root_thread_id == entry.lease.root_thread_id
                && current.repository_root == entry.lease.repository_root
                && current.path == entry.lease.path
                && current.ssh_alias == entry.lease.ssh_alias
                && current.base_commit == entry.lease.base_commit
                && cleanup_identity(&self.store, &current).await? == entry.identity,
            "archive original worktree lease or endpoint changed"
        );
        current.validate_identity()?;
        if entry.identity.endpoint
            == crate::studio::worktree::worktree_lease::WorkspaceEndpoint::Local
        {
            let home = self.store.product().paths().home().to_owned();
            let home = tokio::task::spawn_blocking(move || dunce::canonicalize(home)).await??;
            ensure!(
                !home.starts_with(&entry.identity.root),
                "cannot remove a worktree containing Studio reliable storage"
            );
        }
        let manager = match manager_from_lease(&self.store, &self.ssh_manager, &current, None).await
        {
            Ok(manager) => manager,
            Err(error) => {
                return self
                    .finish_unreachable_archive_lease(
                        operation,
                        index,
                        owner,
                        &entry.lease.path,
                        &entry.identity,
                        error,
                    )
                    .await;
            }
        };
        let handle = WorktreeHandle {
            path: entry.lease.path.clone().into(),
            base_commit: entry.lease.base_commit.clone(),
        };
        let common = match manager
            .git_common_dir(std::path::Path::new(&entry.lease.repository_root))
            .await
        {
            Ok(Some(common)) => common,
            Ok(None) => {
                return self
                    .finish_unreachable_archive_lease(
                        operation,
                        index,
                        owner,
                        &entry.lease.path,
                        &entry.identity,
                        anyhow::anyhow!("archive Git common-dir is unavailable"),
                    )
                    .await;
            }
            Err(error) => {
                return self
                    .finish_unreachable_archive_lease(
                        operation,
                        index,
                        owner,
                        &entry.lease.path,
                        &entry.identity,
                        error.into(),
                    )
                    .await;
            }
        };
        if let Some(original) = &entry.common_dir {
            ensure!(*original == common, "archive repository identity changed");
        }
        let mut current = current;
        let removal = leases.begin_workspace_cleanup(owner, &entry.identity, None)?;
        // Git no longer claims this path. Permanent deletion may release the stale association,
        // but must preserve the entire unowned directory (including its SessionFiles subtree).
        // Archive retains its stricter physical cleanup guarantee.
        let unregistered = deleting && !manager.is_registered(&handle).await?;
        let (site, registered) = if unregistered {
            tracing::warn!(thread_id = %owner, reason = "worktree_unregistered",
                decision = "preserve", "永久删除保留未登记的工作树路径，仅释放会话关联");
            (None, false)
        } else {
            manager.removal_site(&handle).await?
        };
        // A checkout this lease rebuilt after its archive belongs to the lease again, so removing
        // it stays this cleanup's duty. Only a checkout the retired lease no longer owns is a
        // replacement that must be preserved.
        let rebuilt = !matches!(
            current.state,
            WorktreeLeaseState::Cleaned | WorktreeLeaseState::CleanupRequested
        );
        if (entry.cleaned || current.state == WorktreeLeaseState::Cleaned) && !rebuilt {
            ensure!(
                site.is_none() && !registered,
                "completed archive refuses a replacement worktree"
            );
        } else if entry.removal_started && site.is_some() && !rebuilt {
            anyhow::bail!(
                "previous archive Git removal outcome is unresolved; possible replacement preserved"
            );
        } else if !unregistered {
            // The archive keeps the user's uncommitted and untracked work reachable through a
            // hidden ref before the checkout disappears. Only a checkout this attempt is allowed
            // to remove may replace it, so a refused replacement never overwrites the work the
            // earlier archive preserved. Permanent deletion keeps no such ref.
            if !deleting && entry.lease.owner_kind == WorktreeLeaseOwnerKind::Session {
                current = self
                    .capture_archive_snapshot(&manager, &current, &handle)
                    .await?;
            }
            let mut intent = current.clone();
            intent.transition(WorktreeLeaseState::CleanupRequested);
            leases.record_durable(intent).await?;
            let mut intent = operation.clone();
            intent.worktrees[index].common_dir = Some(common);
            intent.worktrees[index].removal_started = true;
            intent.changed()?;
            self.store.save_thread_archive(&intent).await?;
            *operation = intent;
            let result = manager
                .cleanup_with_authority(&handle, WorktreeCleanupPolicy::Discard, site.as_deref())
                .await;
            if let Err(error) = result {
                // A real Git refusal consumes no authority. Transport/exit uncertainty leaves
                // removal_started durable, so restart cannot remove a replacement checkout.
                if crate::studio::thread_factory::worktree_removal_definitely_refused(&error)
                    && let Some(original) = &site
                    && let Ok((Some(remaining), true)) = manager.removal_site(&handle).await
                    && remaining == *original
                {
                    operation.worktrees[index].removal_started = false;
                    operation.changed()?;
                    self.store.save_thread_archive(operation).await?;
                }
                return Err(error.into());
            }
        }
        if deleting && entry.lease.owner_kind == WorktreeLeaseOwnerKind::Session {
            self.delete_archive_snapshot(&manager, &current).await?;
        }
        let mut cleaned = leases
            .get(owner)
            .context("archive cleanup lost its lease")?;
        if cleaned.state != WorktreeLeaseState::Cleaned {
            cleaned.transition(WorktreeLeaseState::Cleaned);
            leases.record_durable(cleaned).await?;
        }
        // Failed completion ACKs must not leak into another worktree's independent save.
        // The physical removal and durable lease remain available for a safe retry.
        let mut completed = operation.clone();
        completed.worktrees[index].cleaned = true;
        completed.changed()?;
        self.store.save_thread_archive(&completed).await?;
        *operation = completed;
        removal.complete();
        leases.release_workspace_seal(owner, &entry.identity)?;
        Ok(())
    }
}

//! One-time relocation of the retired in-repository worktree pool into the user-level pool.
//!
//! Every lease records whether its checkout still has to move ([`WorktreeMigrationState`]).
//! Local checkouts move on startup without any network access; SSH checkouts keep their pending
//! marker until an activation already holds a live remote executor. A failed move never deletes
//! the old checkout and never blocks startup: the lease keeps the failure so the Settings retry
//! entry can repeat exactly that responsibility.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use anyhow::{Context, Result};

use super::worktree_lease::{
    WorkspaceIdentity, WorktreeLease, WorktreeLeaseOwner, WorktreeLeaseOwnerKind,
    WorktreeLeaseState,
};
use crate::agent::worktree::{
    LEGACY_WORKTREE_DIR, WorktreeCleanupPolicy, WorktreeHandle, WorktreeManager, WorktreeOwnership,
};
use crate::studio::StudioStore;
use crate::studio::store::thread_preparation::PreparationBinding;
use pl_studio_storage::worktree_lease::WorktreeMigrationState;

/// Result of one lease's relocation attempt.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(in crate::studio) enum MigrationOutcome {
    /// The checkout now lives in the user-level pool.
    Migrated { path: String },
    /// The old checkout was already gone; its stale registration was released.
    Absent { legacy_path: String },
}

/// One relocation attempt, paired with the lease fact which now describes reality.
///
/// The move becomes irreversible when the moved lease is stored: from that moment the retired
/// lease no longer exists as a saved fact, so a later failure must never be written back as
/// `MigrationFailed` on it. Only an attempt which stopped before that point keeps the retired
/// lease and its failure.
pub(in crate::studio) enum RelocationAttempt {
    /// The checkout, its lease fact and every saved path now describe the pool location.
    Settled(Box<WorktreeLease>, MigrationOutcome),
    /// The moved lease is stored, but a saved path still names the retired location.
    Incomplete {
        lease: Box<WorktreeLease>,
        error: anyhow::Error,
    },
    /// Nothing was stored: the retired lease keeps its original location and the failure.
    Unmoved(anyhow::Error),
}

/// Ownership of one lease, rebuilt from its persisted kind and owner identity.
fn ownership(lease: &WorktreeLease) -> WorktreeOwnership {
    match lease.owner_kind {
        WorktreeLeaseOwnerKind::Session => WorktreeOwnership::Session {
            thread_id: lease.owner_thread_id.clone(),
        },
        WorktreeLeaseOwnerKind::Child => WorktreeOwnership::Child {
            child_id: lease.owner_thread_id.clone(),
        },
    }
}

/// The exact managed leaf this lease owns inside `pool_root`.
pub(in crate::studio) fn pooled_target(pool_root: &Path, lease: &WorktreeLease) -> PathBuf {
    let ownership = ownership(lease);
    WorktreeManager::allocate_path(
        pool_root,
        Path::new(&lease.repository_root),
        &lease.root_thread_id,
        &ownership,
    )
}

fn exists(path: &Path) -> bool {
    path.symlink_metadata().is_ok()
}

/// Whether this lease still has to move out of a retired in-repository pool.
pub(in crate::studio) fn needs_local_move(lease: &WorktreeLease) -> bool {
    lease.migration_state == WorktreeMigrationState::PendingLocalMove
        && lease.ssh_alias.is_none()
        && !matches!(
            lease.state,
            WorktreeLeaseState::Cleaned | WorktreeLeaseState::CleanupRequested
        )
}

/// Whether this lease still has to leave a retired in-repository pool on its remote host.
///
/// The move waits for an activation that already holds a live remote executor and knows the
/// remote home directory, because startup never opens a connection of its own.
pub(in crate::studio) fn needs_remote_move(lease: &WorktreeLease) -> bool {
    lease.migration_state == WorktreeMigrationState::PendingRemoteMove
        && lease.ssh_alias.is_some()
        && !matches!(
            lease.state,
            WorktreeLeaseState::Cleaned | WorktreeLeaseState::CleanupRequested
        )
}

/// Relocates one remote legacy checkout while its activation holds the live remote target.
///
/// `manager` must already be anchored on this lease's repository and on the remote
/// `<home>/.anywork/worktrees` pool. Absence of the old directory releases its registration and
/// clears the pending marker instead of failing the activation.
pub(in crate::studio) async fn migrate_remote_lease(
    store: &StudioStore,
    worktrees: &WorktreeLeaseOwner,
    directory: &crate::studio::StudioDirectoryState,
    lease: &WorktreeLease,
    manager: &WorktreeManager,
) -> RelocationAttempt {
    match remote_relocation(store, worktrees, directory, lease, manager).await {
        Ok(attempt) => attempt,
        // Nothing was saved, so the retired lease is still the stored fact and keeps the failure.
        Err(error) => RelocationAttempt::Unmoved(error),
    }
}

/// Runs one remote move up to the moment its outcome is written.
async fn remote_relocation(
    store: &StudioStore,
    worktrees: &WorktreeLeaseOwner,
    directory: &crate::studio::StudioDirectoryState,
    lease: &WorktreeLease,
    manager: &WorktreeManager,
) -> Result<RelocationAttempt> {
    anyhow::ensure!(
        lease.ssh_alias.is_some(),
        "remote migration requires a remote lease"
    );
    let target = pooled_target(manager.pool_root(), lease);
    let old_path = PathBuf::from(&lease.path);
    let new_path_text = target.to_string_lossy().into_owned();
    let old_exists = manager
        .legacy_path_exists(&old_path)
        .await
        .context("remote legacy worktree could not be inspected")?;
    let new_exists = manager
        .pooled_path_exists(&target)
        .await
        .context("remote worktree pool could not be inspected")?;

    if !old_exists {
        // An interrupted earlier attempt may already have moved the checkout. Adopting it keeps
        // the same responsibility from being lost.
        if new_exists
            && manager
                .verify(&WorktreeHandle {
                    path: target.clone(),
                    base_commit: lease.base_commit.clone(),
                })
                .await
                .is_ok()
        {
            return Ok(
                settle_moved(store, worktrees, directory, lease, &new_path_text, &target).await,
            );
        }
        // Nothing is left to protect: releasing the stale registration is best effort so an
        // unreachable repository never blocks activation.
        let handle = WorktreeHandle {
            path: old_path.clone(),
            base_commit: lease.base_commit.clone(),
        };
        if let Err(error) = manager
            .cleanup(&handle, WorktreeCleanupPolicy::Discard)
            .await
        {
            tracing::warn!(
                target: "worktree",
                reason = "remote_legacy_migration_prune_failed",
                owner = %lease.owner_thread_id,
                %error,
                "removed remote legacy worktree kept its Git registration"
            );
        }
        let settled = save_settled_absent(worktrees, lease).await?;
        return Ok(RelocationAttempt::Settled(
            Box::new(settled),
            MigrationOutcome::Absent {
                legacy_path: lease.path.clone(),
            },
        ));
    }

    anyhow::ensure!(!new_exists, "worktree move target is already occupied");
    manager
        .move_worktree(&old_path, &target)
        .await
        .map_err(anyhow::Error::from)
        .context("remote legacy worktree could not be moved into the user-level pool")?;
    Ok(settle_moved(store, worktrees, directory, lease, &new_path_text, &target).await)
}

/// Moves every pending local legacy checkout before workspace admission is restored.
///
/// A failure is recorded on the lease and published as a recovery issue; startup itself never
/// fails because one checkout could not move.
pub(in crate::studio) async fn migrate_local_leases(
    store: &StudioStore,
    worktrees: &WorktreeLeaseOwner,
    directory: &crate::studio::StudioDirectoryState,
    ssh_manager: &Arc<pl_tool::remote::SshManager>,
    leases: Vec<WorktreeLease>,
) -> (Vec<WorktreeLease>, Vec<WorktreeLease>) {
    let mut settled = Vec::with_capacity(leases.len());
    let mut failed_leases = Vec::new();
    for lease in leases {
        if !needs_local_move(&lease) {
            settled.push(lease);
            continue;
        }
        match local_attempt(store, worktrees, directory, ssh_manager, &lease).await {
            RelocationAttempt::Settled(updated, outcome) => {
                tracing::info!(
                    target: "worktree",
                    owner = %lease.owner_thread_id,
                    outcome = ?outcome,
                    "legacy worktree relocated"
                );
                settled.push(*updated);
            }
            // The moved lease is the stored fact. Recording the failure on the retired lease
            // would move the stored location back into the retired pool.
            RelocationAttempt::Incomplete {
                lease: moved,
                error,
            } => {
                tracing::warn!(
                    target: "worktree",
                    reason = "legacy_migration_paths_unsynced",
                    owner = %moved.owner_thread_id,
                    %error,
                    "legacy worktree moved into the pool but a saved path still names the old location"
                );
                settled.push(*moved);
            }
            RelocationAttempt::Unmoved(error) => {
                tracing::warn!(
                    target: "worktree",
                    reason = "legacy_migration_failed",
                    owner = %lease.owner_thread_id,
                    %error,
                    "legacy worktree kept its original location"
                );
                match mark_migration_failed(worktrees, &lease).await {
                    Some(failed) => {
                        failed_leases.push(failed.clone());
                        settled.push(failed);
                    }
                    None => settled.push(lease),
                }
            }
        }
    }
    (settled, failed_leases)
}

/// Records one failed relocation on the lease without moving the checkout.
///
/// Returns the recorded lease, or `None` when the failure could not be persisted so the caller
/// keeps the unchanged lease as its only fact.
pub(in crate::studio) async fn mark_migration_failed(
    worktrees: &WorktreeLeaseOwner,
    lease: &WorktreeLease,
) -> Option<WorktreeLease> {
    let revision = lease.revision.checked_add(1)?;
    let mut failed = lease.clone();
    failed.revision = revision;
    failed.migration_state = WorktreeMigrationState::MigrationFailed;
    failed.legacy_path = Some(lease.path.clone());
    match worktrees.persist_lease_fact(failed.clone()).await {
        Ok(()) => Some(failed),
        Err(error) => {
            tracing::warn!(
                target: "worktree",
                owner = %lease.owner_thread_id,
                error = %error,
                "failed legacy migration state was not saved"
            );
            None
        }
    }
}

/// Repeats one failed or pending local relocation and reports its cause to the caller.
///
/// The caller passes the lease as it is saved right now. Success is only reported after the
/// checkout, its lease fact, the frozen workspace identity and the visible session record all
/// describe the new location.
pub(in crate::studio) async fn migrate_local_lease(
    store: &StudioStore,
    worktrees: &WorktreeLeaseOwner,
    directory: &crate::studio::StudioDirectoryState,
    ssh_manager: &Arc<pl_tool::remote::SshManager>,
    lease: &WorktreeLease,
) -> Result<(WorktreeLease, MigrationOutcome)> {
    match local_attempt(store, worktrees, directory, ssh_manager, lease).await {
        RelocationAttempt::Settled(lease, outcome) => Ok((*lease, outcome)),
        // The next attempt adopts the moved checkout, so reporting the cause is enough here.
        RelocationAttempt::Incomplete { error, .. } | RelocationAttempt::Unmoved(error) => {
            Err(error)
        }
    }
}

/// One local relocation attempt; an error before the moved lease is stored is reported as
/// [`RelocationAttempt::Unmoved`], so the caller may record it on the retired lease.
async fn local_attempt(
    store: &StudioStore,
    worktrees: &WorktreeLeaseOwner,
    directory: &crate::studio::StudioDirectoryState,
    ssh_manager: &Arc<pl_tool::remote::SshManager>,
    lease: &WorktreeLease,
) -> RelocationAttempt {
    match local_relocation(store, worktrees, directory, ssh_manager, lease).await {
        Ok(attempt) => attempt,
        Err(error) => RelocationAttempt::Unmoved(error),
    }
}

/// Runs one local move up to the moment its outcome is written.
async fn local_relocation(
    store: &StudioStore,
    worktrees: &WorktreeLeaseOwner,
    directory: &crate::studio::StudioDirectoryState,
    ssh_manager: &Arc<pl_tool::remote::SshManager>,
    lease: &WorktreeLease,
) -> Result<RelocationAttempt> {
    anyhow::ensure!(
        lease.ssh_alias.is_none(),
        "local migration requires a local lease"
    );
    let pool_root = store.product().paths().worktrees_dir();
    let target = pooled_target(&pool_root, lease);
    let old_path = PathBuf::from(&lease.path);
    let new_path_text = target.to_string_lossy().into_owned();
    let old_exists = exists(&old_path);
    let new_exists = exists(&target);
    let manager = super::workspace_preparation::manager_from_lease(store, ssh_manager, lease, None)
        .await
        .context("legacy worktree migration could not resolve its repository")?;

    if !old_exists {
        // An interrupted earlier attempt may already have moved the checkout and repaired its
        // links. Adopting it keeps the same responsibility from being lost.
        if new_exists
            && manager
                .verify(&WorktreeHandle {
                    path: target.clone(),
                    base_commit: lease.base_commit.clone(),
                })
                .await
                .is_ok()
        {
            return Ok(
                settle_moved(store, worktrees, directory, lease, &new_path_text, &target).await,
            );
        }
        // The checkout is gone. Releasing the stale registration is best effort: an unreachable
        // repository must not stop startup, because nothing is left to protect.
        let handle = WorktreeHandle {
            path: old_path.clone(),
            base_commit: lease.base_commit.clone(),
        };
        if let Err(error) = manager
            .cleanup(&handle, WorktreeCleanupPolicy::Discard)
            .await
        {
            tracing::warn!(
                target: "worktree",
                reason = "legacy_migration_prune_failed",
                owner = %lease.owner_thread_id,
                %error,
                "removed legacy worktree kept its Git registration"
            );
        }
        let settled = save_settled_absent(worktrees, lease).await?;
        return Ok(RelocationAttempt::Settled(
            Box::new(settled),
            MigrationOutcome::Absent {
                legacy_path: lease.path.clone(),
            },
        ));
    }

    anyhow::ensure!(!new_exists, "worktree move target is already occupied");
    manager
        .move_worktree(&old_path, &target)
        .await
        .map_err(anyhow::Error::from)
        .context("legacy worktree could not be moved into the user-level pool")?;
    Ok(settle_moved(store, worktrees, directory, lease, &new_path_text, &target).await)
}

/// Clears the pending move of a lease whose retired checkout no longer exists.
async fn save_settled_absent(
    worktrees: &WorktreeLeaseOwner,
    lease: &WorktreeLease,
) -> Result<WorktreeLease> {
    let mut settled = lease.clone();
    settled.revision = lease
        .revision
        .checked_add(1)
        .context("worktree lease revision exhausted")?;
    settled.migration_state = WorktreeMigrationState::None;
    settled.legacy_path = Some(lease.path.clone());
    worktrees.persist_lease_fact(settled.clone()).await?;
    Ok(settled)
}

/// Persists the moved location and every saved fact that names the old path.
///
/// The moved lease is stored first: from that moment the retired lease is no longer a stored
/// fact, so a failure of the follow-up updates is reported with the moved lease instead of being
/// written back as a failed move of the retired one.
async fn settle_moved(
    store: &StudioStore,
    worktrees: &WorktreeLeaseOwner,
    directory: &crate::studio::StudioDirectoryState,
    lease: &WorktreeLease,
    new_path: &str,
    target: &Path,
) -> RelocationAttempt {
    let moved = match save_moved_lease(store, worktrees, lease, new_path, target).await {
        Ok(moved) => moved,
        Err(error) => return RelocationAttempt::Unmoved(error),
    };
    match sync_moved_paths(store, directory, &moved, &lease.path, new_path).await {
        Ok(()) => RelocationAttempt::Settled(
            Box::new(moved),
            MigrationOutcome::Migrated {
                path: new_path.to_owned(),
            },
        ),
        Err(error) => RelocationAttempt::Incomplete {
            lease: Box::new(moved),
            error,
        },
    }
}

/// Stores the moved lease fact and the frozen identity that follows it.
async fn save_moved_lease(
    store: &StudioStore,
    worktrees: &WorktreeLeaseOwner,
    lease: &WorktreeLease,
    new_path: &str,
    target: &Path,
) -> Result<WorktreeLease> {
    let mut moved = lease.clone();
    moved.revision = lease
        .revision
        .checked_add(1)
        .context("worktree lease revision exhausted")?;
    moved.path = new_path.to_owned();
    moved.migration_state = WorktreeMigrationState::None;
    moved.legacy_path = None;
    // The frozen physical identity follows the checkout it describes.
    if let Some(previous) = store.workspace_identity(&lease.owner_thread_id).await?
        && previous.matches_root(&lease.path)
    {
        let next = WorkspaceIdentity::canonical(
            previous.endpoint.clone(),
            target
                .canonicalize()
                .unwrap_or_else(|_| target.to_path_buf())
                .to_string_lossy()
                .into_owned(),
        )?;
        store
            .product()
            .clear_rejected_workspace_identity(&lease.owner_thread_id, &previous)
            .await
            .context("legacy worktree migration could not release the old physical identity")?;
        store
            .bind_workspace_identity(&lease.owner_thread_id, &next)
            .await
            .context("legacy worktree migration could not bind the new physical identity")?;
    }
    worktrees.persist_lease_fact(moved.clone()).await?;
    Ok(moved)
}

/// Makes every remaining saved fact name the moved location.
async fn sync_moved_paths(
    store: &StudioStore,
    directory: &crate::studio::StudioDirectoryState,
    moved: &WorktreeLease,
    old_path: &str,
    new_path: &str,
) -> Result<()> {
    rewrite_saved_paths(store, directory, &moved.owner_thread_id, old_path, new_path).await?;
    prune_legacy_pool_shell(Path::new(&moved.repository_root));
    Ok(())
}

/// Rewrites the session directory row and any unfinished close/archive journal that names the
/// exact retired path. Historical conversation content is never touched.
pub(in crate::studio) async fn rewrite_saved_paths(
    store: &StudioStore,
    directory: &crate::studio::StudioDirectoryState,
    thread_id: &str,
    old_path: &str,
    new_path: &str,
) -> Result<()> {
    if let Some((session, _)) = directory.directory_facts(thread_id)
        && session.workspace_path == old_path
    {
        // The manifest is the saved fact of the same relocation. Rewriting it before the
        // directory commit keeps that commit from reading a stale `workspacePath` back.
        pl_studio_storage::session_layout::update_session_manifest_workspace_path(
            store.product().paths(),
            &session.workspace_id,
            thread_id,
            new_path,
        )
        .await
        .context("legacy worktree migration could not update the Thread manifest")?;
        let baseline = session.clone();
        let mut updated = session;
        updated.workspace_path = new_path.to_owned();
        updated.updated_at = crate::studio::unix_seconds();
        directory.commit_session_update(baseline, updated).await?;
    }
    // The preparation record freezes the same physical root as the workspace identity. A moved
    // checkout must keep that pairing: every later archive and permanent deletion compares the
    // two frozen facts, so a stale preparation root refuses to delete the session at all.
    if let Some(record) = store.thread_preparation(thread_id).await?
        && let PreparationBinding::Bound { identity } = &record.binding
        && identity.matches_root(old_path)
    {
        let next = WorkspaceIdentity::canonical(identity.endpoint.clone(), new_path.to_owned())?;
        store
            .relocate_preparation_binding(thread_id, identity, &next)
            .await
            .context("worktree relocation could not update the preparation binding")?;
    }
    for mut record in store.agent_closes().await? {
        if let Some(binding) = &mut record.worktree
            && binding.lease.owner_thread_id == thread_id
            && binding.lease.path == old_path
        {
            binding.lease.path = new_path.to_owned();
            if binding.identity.matches_root(old_path) {
                binding.identity = WorkspaceIdentity::canonical(
                    binding.identity.endpoint.clone(),
                    new_path.to_owned(),
                )?;
            }
            record.changed()?;
            store.save_agent_close(&record).await?;
        }
    }
    for mut operation in store.thread_archives().await? {
        let mut changed = false;
        for entry in &mut operation.worktrees {
            if entry.lease.owner_thread_id == thread_id && entry.lease.path == old_path {
                entry.lease.path = new_path.to_owned();
                if entry.identity.matches_root(old_path) {
                    entry.identity = WorkspaceIdentity::canonical(
                        entry.identity.endpoint.clone(),
                        new_path.to_owned(),
                    )?;
                }
                changed = true;
            }
        }
        for member in &mut operation.members {
            if member.thread_id == thread_id && member.execution.matches_root(old_path) {
                member.execution = WorkspaceIdentity::canonical(
                    member.execution.endpoint.clone(),
                    new_path.to_owned(),
                )?;
                changed = true;
            }
        }
        if changed {
            operation.changed()?;
            store.save_thread_archive(&operation).await?;
        }
    }
    Ok(())
}

/// Removes the retired `<repository>/.anywork/worktrees` shell when nothing but its generated
/// `.gitignore` and empty directories remain. Any other content keeps the directory untouched.
pub(in crate::studio) fn prune_legacy_pool_shell(repository_root: &Path) {
    let pool = repository_root.join(LEGACY_WORKTREE_DIR);
    if !pool.is_dir() {
        return;
    }
    let mut empty = true;
    if let Err(error) = shell_is_empty(&pool, true, &mut empty) {
        tracing::warn!(path = %pool.display(), %error, "legacy worktree pool could not be inspected");
        return;
    }
    if !empty {
        return;
    }
    if let Err(error) = remove_shell(&pool, true) {
        tracing::warn!(path = %pool.display(), %error, "legacy worktree pool shell was kept");
    }
}

fn shell_is_empty(directory: &Path, top: bool, empty: &mut bool) -> std::io::Result<()> {
    for entry in std::fs::read_dir(directory)? {
        let entry = entry?;
        let path = entry.path();
        let metadata = path.symlink_metadata()?;
        if metadata.is_dir() && !metadata.file_type().is_symlink() {
            shell_is_empty(&path, false, empty)?;
        } else if top && path.file_name().is_some_and(|name| name == ".gitignore") {
            // The pool's own ignore file is generated, never user content.
        } else {
            *empty = false;
        }
    }
    Ok(())
}

fn remove_shell(directory: &Path, top: bool) -> std::io::Result<()> {
    for entry in std::fs::read_dir(directory)? {
        let entry = entry?;
        let path = entry.path();
        if path.is_dir() {
            remove_shell(&path, false)?;
        } else if !(top && path.file_name().is_some_and(|name| name == ".gitignore")) {
            return Ok(());
        }
    }
    for entry in std::fs::read_dir(directory)? {
        let entry = entry?;
        let path = entry.path();
        if path.is_dir() {
            std::fs::remove_dir(&path)?;
        } else {
            std::fs::remove_file(&path)?;
        }
    }
    std::fs::remove_dir(directory)
}

#[cfg(test)]
mod tests {
    use super::*;
    use pl_studio_storage::worktree_lease::{LeaseGitPhase, WorktreeLeaseOwnerKind};

    fn lease(owner_kind: WorktreeLeaseOwnerKind, ssh: Option<&str>) -> WorktreeLease {
        WorktreeLease {
            revision: 3,
            state: WorktreeLeaseState::Active,
            owner_kind,
            owner_thread_id: "thread-1".into(),
            root_thread_id: "thread-1".into(),
            workspace_id: "project-1".into(),
            ssh_alias: ssh.map(str::to_owned),
            repository_root: "/repositories/demo".into(),
            path: if owner_kind == WorktreeLeaseOwnerKind::Session {
                "/repositories/demo/.anywork/worktrees/thread-1/session".into()
            } else {
                "/repositories/demo/.anywork/worktrees/thread-1/child-1".into()
            },
            base_commit: "a".repeat(40),
            git_phase: LeaseGitPhase::Bound,
            base_ref: None,
            head_commit: None,
            branch_name: None,
            snapshot_ref: None,
            snapshot_commit: None,
            migration_state: WorktreeMigrationState::PendingLocalMove,
            legacy_path: None,
        }
    }

    #[test]
    fn pool_target_uses_the_owned_leaf_and_ignores_remote_pending_leases() {
        let root = lease(WorktreeLeaseOwnerKind::Session, None);
        assert!(needs_local_move(&root));
        assert_eq!(
            pooled_target(Path::new("/home/user/worktrees"), &root),
            PathBuf::from("/home/user/worktrees/thread-1/demo")
        );
        let child = lease(WorktreeLeaseOwnerKind::Child, None);
        assert_eq!(
            pooled_target(Path::new("/home/user/worktrees"), &child),
            PathBuf::from("/home/user/worktrees/thread-1/children/thread-1/demo")
        );
        // A remote relocation waits for its own activation; startup never connects to it.
        assert!(!needs_local_move(&lease(
            WorktreeLeaseOwnerKind::Session,
            Some("server")
        )));
    }

    #[test]
    fn legacy_pool_shell_is_removed_only_when_no_user_content_remains() {
        let directory = tempfile::tempdir().unwrap();
        let pool = directory.path().join(".anywork/worktrees");
        std::fs::create_dir_all(pool.join("thread-1")).unwrap();
        std::fs::write(pool.join(".gitignore"), "*\n").unwrap();
        prune_legacy_pool_shell(directory.path());
        assert!(
            !pool.exists(),
            "generated ignore file and empty dirs are removed"
        );

        let kept = directory.path().join("kept/.anywork/worktrees");
        std::fs::create_dir_all(kept.join("thread-2")).unwrap();
        std::fs::write(kept.join(".gitignore"), "*\n").unwrap();
        std::fs::write(kept.join("thread-2/notes.txt"), "user content").unwrap();
        prune_legacy_pool_shell(&directory.path().join("kept"));
        assert!(kept.join("thread-2/notes.txt").exists());
    }
}

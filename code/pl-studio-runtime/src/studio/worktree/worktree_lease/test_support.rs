use std::path::{Path, PathBuf};

use super::{WorktreeLease, WorktreeLeaseOwnerKind, WorktreeLeaseState};
use crate::agent::worktree::{WorktreeManager, WorktreeOwnership};

/// User-level pool root used by tests: the caller's directory acts as the Studio home.
pub(in crate::studio) fn test_pool_root(home: &Path) -> PathBuf {
    home.join(".anywork").join("worktrees")
}

pub(in crate::studio) fn prepared_child_lease(repo: &Path, id: &str) -> WorktreeLease {
    let ownership = WorktreeOwnership::Child {
        child_id: id.into(),
    };
    WorktreeLease {
        git_phase: pl_studio_storage::worktree_lease::LeaseGitPhase::CreateRequested,
        revision: 1,
        state: WorktreeLeaseState::Prepared,
        owner_kind: WorktreeLeaseOwnerKind::Child,
        owner_thread_id: id.into(),
        root_thread_id: "root".into(),
        workspace_id: "project".into(),
        ssh_alias: None,
        repository_root: repo.to_string_lossy().into_owned(),
        path: WorktreeManager::allocate_path(&test_pool_root(repo), repo, "root", &ownership)
            .to_string_lossy()
            .into_owned(),
        base_commit: "a".repeat(40),
        base_ref: None,
        head_commit: None,
        branch_name: None,
        snapshot_ref: None,
        snapshot_commit: None,
        migration_state: pl_studio_storage::worktree_lease::WorktreeMigrationState::None,
        legacy_path: None,
    }
}

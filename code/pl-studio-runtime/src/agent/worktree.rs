//! Studio child Agent 的 Git worktree 隔离实现。

mod backend;
mod diagnostic;
mod error;
pub(crate) mod git_path;
mod manager;

pub use backend::RegisteredWorktree;
pub use backend::{ExecutorWorktreeBackend, WorktreeBackend, WorktreeStatus};
pub use error::{WorktreeCreateFailure, WorktreeCreateFailureDisposition, WorktreeError};
pub(crate) use manager::ChildRetirementError;
pub(crate) use manager::{
    LEGACY_WORKTREE_DIR, WORKTREE_CHILDREN_DIR, repo_component, safe_component,
};
pub use manager::{
    WorktreeCleanupPolicy, WorktreeCreateSpec, WorktreeHandle, WorktreeManager, WorktreeOwnership,
    WorktreeRetirementRequest,
};
pub use pl_tool::workspace_file::WorkspaceDownloadError;

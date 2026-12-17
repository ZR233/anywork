//! Workspace tool construction, instruction discovery, and atomic file writes.

mod assignment;
mod atomic_file;
mod layout;
mod session_files;
mod session_temp;
pub use assignment::{AgentWorkspace, WorkspaceBoundary, WorkspaceMutability};
pub use layout::{
    POOL_GITIGNORE, SESSIONS_POOL, WORKTREE_CHILDREN_DIR, WORKTREES_HOME_DIR, WORKTREES_POOL,
    prepare_command_capture, prepare_session_files, prepare_worktree_pool,
    prepare_worktree_pool_parent, worktree_pool_parent,
};
pub use session_files::SessionFiles;
pub use session_temp::{SessionRemovalError, SessionTempBackend};
mod path_policy;
pub use path_policy::{PathAccess, ToolPathPolicy, resolve_absolute_path};
pub use pl_remote_helper::path_safety;

mod instructions;

pub use atomic_file::{
    WriteMode, move_owned_path, write_file_atomically, write_file_atomically_in_existing_directory,
    write_file_with_mode,
};

pub use instructions::{
    WorkspaceInstructionDocument, WorkspaceInstructions, load_workspace_instruction_documents,
    resolve_workspace_root,
};

mod capabilities;
pub use capabilities::ToolCapabilityConfig;

mod runtime;
pub(crate) use runtime::FileNotification;
pub use runtime::{ToolWorkspace, WorkspaceWriteGuard};

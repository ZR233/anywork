//! Studio 持久化事实的存储所有者。

pub mod acp_file_display;
pub mod agent_close;
pub mod agent_evaluations;
pub mod attachments;
pub mod catalog;
pub mod coordinator;
pub mod current_file;
pub mod current_writer;
pub mod history;
pub mod history_order;
pub use pl_studio_db_support::migration_policy;
pub use pl_studio_db_support::sqlite_file;
pub mod host_execution;
pub mod paths;
pub mod product_database;
pub mod records;
pub mod resource_store;
pub mod session_layout;
pub mod settings;
pub mod storage_paths;
pub mod studio_objects;
pub mod studio_store;
pub mod thread_delete;
pub mod thread_preparation;
pub mod thread_writer;
pub mod toml_store;
pub mod workspace_identity;
pub mod workspaces;
pub mod worktree_lease;
pub mod write_behind;

fn unix_seconds() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs() as i64
}

/// Deletion releases the same owners without creating a final preservation obligation.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ClosePurpose {
    Preserve,
    Delete,
}

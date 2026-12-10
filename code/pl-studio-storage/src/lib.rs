//! Studio 持久化事实的存储所有者。

pub mod acp_file_display;
pub mod agent_evaluations;
pub mod attachments;
pub mod catalog;
pub mod current_file;
pub mod current_writer;
pub mod history;
pub mod history_order;
pub mod product_database;
pub mod records;
pub mod resource_store;
pub mod settings;
pub mod sqlite_file;
pub mod studio_objects;
pub mod toml_store;
pub mod workspaces;

/// Deletion releases the same owners without creating a final preservation obligation.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ClosePurpose {
    Preserve,
    Delete,
}

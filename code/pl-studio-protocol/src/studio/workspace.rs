//! Workspace ownership shared by directory consumers.

use serde::{Deserialize, Serialize};

/// A standalone owner retains normal Thread storage without being a user project.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum WorkspaceKind {
    Project,
    Standalone,
}

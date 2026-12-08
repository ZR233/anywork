pub mod schema;

use anyhow::Result;
use pl_studio_protocol::{ThreadWorkspaceMode, WorkspaceKind};
use serde::{Deserialize, Serialize};

pub const WORKSPACE_MANIFEST_SCHEMA_VERSION: u32 = 2;
pub const SESSION_MANIFEST_SCHEMA_VERSION: u32 = 2;

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct WorkspaceManifest {
    pub schema_version: u32,
    pub workspace_id: String,
    pub kind: WorkspaceKind,
    pub path: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub ssh_alias: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct SessionManifest {
    pub schema_version: u32,
    pub thread_id: String,
    pub workspace_id: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub parent_thread_id: Option<String>,
    pub root_thread_id: String,
    pub workspace_mode: ThreadWorkspaceMode,
    pub workspace_path: String,
    pub created_at: i64,
}

/// Validates and maps the pure session manifest fields; directory resolution helpers stay in `pl-studio-runtime`.
pub fn build_session_manifest(
    session: &crate::records::SessionDirectoryRecord,
    agent: &crate::records::AgentDirectoryRecord,
    parent_thread_id: Option<String>,
    root_thread_id: String,
) -> Result<SessionManifest> {
    Ok(SessionManifest {
        schema_version: SESSION_MANIFEST_SCHEMA_VERSION,
        thread_id: agent.thread_id.clone(),
        workspace_id: session.workspace_id.clone(),
        parent_thread_id,
        root_thread_id,
        workspace_mode: session.workspace_mode,
        workspace_path: session.workspace_path.clone(),
        created_at: agent.created_at,
    })
}

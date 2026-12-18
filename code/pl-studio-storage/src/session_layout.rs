//! Current canonical Workspace and Thread manifests. Legacy decoding remains explicit.
use std::path::Path;

use anyhow::{Context, Result, ensure};
use pl_studio_protocol::{ThreadWorkspaceMode, WorkspaceKind};
use serde::{Deserialize, Serialize};

use crate::paths::{SessionPaths, StudioPaths};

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

/// Validates and maps the pure session manifest fields; the caller supplies verified directory parent/root identities.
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
#[derive(Debug, Serialize, Deserialize, version_migrate::Versioned)]
#[versioned(version = "2.0.0")]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct WorkspaceV2 {
    pub workspace_id: String,
    pub kind: WorkspaceKind,
    pub path: String,
    pub ssh_alias: Option<String>,
}

#[derive(Debug, Serialize, Deserialize, version_migrate::Versioned)]
#[versioned(version = "2.0.0")]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct SessionV2 {
    pub thread_id: String,
    pub workspace_id: String,
    pub parent_thread_id: Option<String>,
    pub root_thread_id: String,
    pub workspace_mode: ThreadWorkspaceMode,
    pub workspace_path: String,
    pub created_at: i64,
}
impl version_migrate::IntoDomain<WorkspaceV2> for WorkspaceV2 {
    fn into_domain(self) -> Self {
        self
    }
}
impl version_migrate::IntoDomain<SessionV2> for SessionV2 {
    fn into_domain(self) -> Self {
        self
    }
}

pub fn encode_workspace(document: &WorkspaceManifest) -> Result<String> {
    pl_studio_config::toml_schema::encode(
        &WorkspaceV2 {
            workspace_id: document.workspace_id.clone(),
            kind: document.kind,
            path: document.path.clone(),
            ssh_alias: document.ssh_alias.clone(),
        },
        "schemaVersion",
    )
}
pub fn encode_session(document: &SessionManifest) -> Result<String> {
    pl_studio_config::toml_schema::encode(
        &SessionV2 {
            workspace_id: document.workspace_id.clone(),
            thread_id: document.thread_id.clone(),
            parent_thread_id: document.parent_thread_id.clone(),
            root_thread_id: document.root_thread_id.clone(),
            workspace_mode: document.workspace_mode,
            workspace_path: document.workspace_path.clone(),
            created_at: document.created_at,
        },
        "schemaVersion",
    )
}
pub async fn persist_workspace_manifest(
    paths: &StudioPaths,
    expected: &WorkspaceManifest,
) -> Result<()> {
    ensure!(
        expected.schema_version == WORKSPACE_MANIFEST_SCHEMA_VERSION
            && !expected.workspace_id.is_empty()
            && !expected.path.is_empty(),
        "invalid Workspace manifest"
    );
    let path = paths.workspace_manifest(&expected.workspace_id)?;
    safe_path(paths, &path).await?;
    match tokio::fs::read_to_string(&path).await {
        Ok(content) => {
            let existing: WorkspaceManifest = toml::from_str(&content)?;
            ensure!(existing == *expected, "conflicting Workspace manifest");
        }
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            write_manifest(&path, &encode_workspace(expected)?).await?
        }
        Err(error) => return Err(error.into()),
    }
    Ok(())
}

pub async fn persist_session_manifest(
    paths: &StudioPaths,
    expected: &SessionManifest,
) -> Result<SessionPaths> {
    ensure!(
        expected.schema_version == SESSION_MANIFEST_SCHEMA_VERSION
            && !expected.thread_id.is_empty()
            && !expected.workspace_id.is_empty()
            && !expected.root_thread_id.is_empty(),
        "invalid session manifest"
    );
    ensure!(
        expected.parent_thread_id.is_some() || expected.root_thread_id == expected.thread_id,
        "root session is not its own root"
    );
    let session = paths.session_paths(&expected.workspace_id, &expected.thread_id)?;
    let path = session.session_manifest();
    safe_path(paths, &path).await?;
    match tokio::fs::read_to_string(&path).await {
        Ok(content) => {
            let existing: SessionManifest = toml::from_str(&content)?;
            ensure!(existing == *expected, "conflicting session manifest");
        }
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            write_manifest(&path, &encode_session(expected)?).await?
        }
        Err(error) => return Err(error.into()),
    }
    Ok(session)
}

pub async fn safe_path(paths: &StudioPaths, candidate: &Path) -> Result<()> {
    pl_tool::workspace::path_safety::validate_path_for_write_async(paths.home(), candidate)
        .await
        .with_context(|| format!("unsafe storage path: {}", candidate.display()))
}

/// Rewrites the saved workspace location of one existing Thread manifest.
///
/// A manifest already names its Thread and Workspace, so only `workspacePath` follows the
/// checkout that moved; a manifest of another identity is rejected instead of being rewritten.
/// The rewrite is atomic and leaves every other field untouched, which keeps the next
/// [`persist_session_manifest`] commit of the same facts free of a stale `workspacePath`. A
/// manifest that does not exist yet stays absent, because that commit writes it in full.
pub async fn update_session_manifest_workspace_path(
    paths: &StudioPaths,
    workspace_id: &str,
    thread_id: &str,
    workspace_path: &str,
) -> Result<()> {
    ensure!(
        !workspace_id.is_empty() && !thread_id.is_empty() && !workspace_path.is_empty(),
        "invalid session manifest"
    );
    let path = paths
        .session_paths(workspace_id, thread_id)?
        .session_manifest();
    safe_path(paths, &path).await?;
    let content = match tokio::fs::read_to_string(&path).await {
        Ok(content) => content,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        Err(error) => return Err(error.into()),
    };
    let mut existing: SessionManifest = toml::from_str(&content)?;
    ensure!(
        existing.schema_version == SESSION_MANIFEST_SCHEMA_VERSION
            && existing.workspace_id == workspace_id
            && existing.thread_id == thread_id,
        "session manifest belongs to another Thread"
    );
    if existing.workspace_path == workspace_path {
        return Ok(());
    }
    existing.workspace_path = workspace_path.to_owned();
    write_manifest(&path, &encode_session(&existing)?).await
}

pub async fn write_manifest(path: &Path, content: &str) -> Result<()> {
    let path = path.to_owned();
    let bytes = content.as_bytes().to_vec();
    tokio::task::spawn_blocking(move || pl_tool::workspace::write_file_atomically(&path, &bytes))
        .await??;
    Ok(())
}

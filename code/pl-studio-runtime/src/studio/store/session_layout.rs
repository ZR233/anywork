//! Current Workspace/Thread identity manifests. Legacy formats are decoded only by layout migration.
use std::path::Path;

use anyhow::{Context, Result, ensure};

use super::StudioStore;
use crate::studio::paths::{SessionPaths, StudioPaths};
use crate::studio::records::WorkspaceRecord;
pub(crate) use pl_studio_migration::session_layout::{
    SESSION_MANIFEST_SCHEMA_VERSION, SessionManifest, WORKSPACE_MANIFEST_SCHEMA_VERSION,
    WorkspaceManifest, schema,
};

fn build_session_manifest(
    session: &crate::studio::records::SessionDirectoryRecord,
    agent: &crate::studio::records::AgentDirectoryRecord,
    resolve: impl Fn(&str) -> Option<crate::studio::records::AgentDirectoryRecord>,
) -> Result<SessionManifest> {
    let member =
        crate::studio::records::DirectoryMember::resolve(session.clone(), agent.clone(), resolve)?;
    pl_studio_migration::session_layout::build_session_manifest(
        session,
        agent,
        member.parent_thread_id,
        member.root_thread_id,
    )
}

impl StudioStore {
    pub(crate) fn registered_session_paths(&self, thread_id: &str) -> Result<SessionPaths> {
        let agent = self
            .catalog()
            .agent_by_thread(thread_id)
            .context("Thread is not registered in the Studio catalog")?;
        let workspace_id = self
            .catalog()
            .get_session(&agent.session_id)
            .map(|session| session.workspace_id)
            .context("session is not registered in the Studio catalog")?;
        self.paths.session_paths(&workspace_id, thread_id)
    }

    pub(crate) fn session_paths(
        &self,
        workspace_id: &str,
        thread_id: &str,
    ) -> Result<SessionPaths> {
        self.paths.session_paths(workspace_id, thread_id)
    }

    pub(crate) async fn prepare_workspace_manifest(
        &self,
        workspace: &WorkspaceRecord,
    ) -> Result<()> {
        persist_workspace_manifest(
            &self.paths,
            &WorkspaceManifest {
                schema_version: WORKSPACE_MANIFEST_SCHEMA_VERSION,
                workspace_id: workspace.id.clone(),
                kind: workspace.kind,
                path: workspace.path.clone(),
                ssh_alias: workspace.ssh_alias.clone(),
            },
        )
        .await
    }

    pub(in crate::studio) async fn prepare_session_manifest(
        &self,
        session: &crate::studio::records::SessionDirectoryRecord,
        agent: &crate::studio::records::AgentDirectoryRecord,
        resolve: impl Fn(&str) -> Option<crate::studio::records::AgentDirectoryRecord>,
    ) -> Result<SessionPaths> {
        let manifest = persist_session_manifest(
            &self.paths,
            &build_session_manifest(session, agent, resolve)?,
        )
        .await?;
        safe_path(&self.paths, &manifest.temp_dir()).await?;
        tokio::fs::create_dir_all(manifest.temp_dir()).await?;
        Ok(manifest)
    }

    pub(in crate::studio) async fn prepare_root_session_manifest(
        &self,
        thread_id: &crate::ThreadId,
        session: &crate::studio::records::SessionDirectoryRecord,
    ) -> Result<()> {
        persist_session_manifest(
            &self.paths,
            &SessionManifest {
                schema_version: SESSION_MANIFEST_SCHEMA_VERSION,
                thread_id: thread_id.to_string(),
                workspace_id: session.workspace_id.clone(),
                parent_thread_id: None,
                root_thread_id: thread_id.to_string(),
                workspace_mode: session.workspace_mode,
                workspace_path: session.workspace_path.clone(),
                created_at: session.created_at,
            },
        )
        .await?;
        Ok(())
    }
}

pub(crate) async fn persist_workspace_manifest(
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
            write_manifest(&path, &schema::encode_workspace(expected)?).await?
        }
        Err(error) => return Err(error.into()),
    }
    Ok(())
}

pub(crate) async fn persist_session_manifest(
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
            write_manifest(&path, &schema::encode_session(expected)?).await?
        }
        Err(error) => return Err(error.into()),
    }
    Ok(session)
}

pub(crate) async fn safe_path(paths: &StudioPaths, candidate: &Path) -> Result<()> {
    pl_tool::workspace::path_safety::validate_path_for_write_async(paths.home(), candidate)
        .await
        .with_context(|| format!("unsafe storage path: {}", candidate.display()))
}

pub(crate) async fn write_manifest(path: &Path, content: &str) -> Result<()> {
    let path = path.to_owned();
    let bytes = content.as_bytes().to_vec();
    tokio::task::spawn_blocking(move || pl_tool::workspace::write_file_atomically(&path, &bytes))
        .await??;
    Ok(())
}

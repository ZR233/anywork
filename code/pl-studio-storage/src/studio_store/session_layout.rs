//! Current Workspace/Thread identity manifests. Legacy formats are decoded only by layout migration.
use anyhow::{Context, Result};

use super::StudioStorage;
use crate::paths::SessionPaths;
use crate::records::DirectoryMember;
use crate::session_layout::*;
use pl_studio_protocol::WorkspaceRecord;

fn resolve_session_manifest(
    session: &crate::records::SessionDirectoryRecord,
    agent: &crate::records::AgentDirectoryRecord,
    resolve: impl Fn(&str) -> Option<crate::records::AgentDirectoryRecord>,
) -> Result<SessionManifest> {
    let member = DirectoryMember::resolve(session.clone(), agent.clone(), resolve)?;
    crate::session_layout::build_session_manifest(
        session,
        agent,
        member.parent_thread_id,
        member.root_thread_id,
    )
}

impl StudioStorage {
    pub fn registered_session_paths(&self, thread_id: &str) -> Result<SessionPaths> {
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

    pub fn session_paths(&self, workspace_id: &str, thread_id: &str) -> Result<SessionPaths> {
        self.paths.session_paths(workspace_id, thread_id)
    }

    pub async fn prepare_workspace_manifest(&self, workspace: &WorkspaceRecord) -> Result<()> {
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

    pub async fn prepare_session_manifest(
        &self,
        session: &crate::records::SessionDirectoryRecord,
        agent: &crate::records::AgentDirectoryRecord,
        resolve: impl Fn(&str) -> Option<crate::records::AgentDirectoryRecord>,
    ) -> Result<SessionPaths> {
        let manifest = persist_session_manifest(
            &self.paths,
            &resolve_session_manifest(session, agent, resolve)?,
        )
        .await?;
        safe_path(&self.paths, &manifest.temp_dir()).await?;
        tokio::fs::create_dir_all(manifest.temp_dir()).await?;
        Ok(manifest)
    }

    pub async fn prepare_root_session_manifest(
        &self,
        thread_id: &str,
        session: &crate::records::SessionDirectoryRecord,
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

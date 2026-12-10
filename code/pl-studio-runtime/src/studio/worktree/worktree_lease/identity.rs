//! Frozen physical endpoint/path facts; resolution and persistence never hold admission locks.
use crate::studio::session_data_error::SessionDataError;
use anyhow::Result;
use std::path::Path;

pub(crate) use pl_studio_storage::workspace_identity::{WorkspaceEndpoint, WorkspaceIdentity};

pub(in crate::studio) fn workspace_execution_key(identity: &WorkspaceIdentity) -> String {
    crate::hash::canonical_json_hash(&serde_json::json!(identity.endpoint))
}

impl crate::studio::StudioStore {
    pub(in crate::studio) async fn workspace_identity(
        &self,
        owner: &str,
    ) -> Result<Option<WorkspaceIdentity>> {
        std::ops::Deref::deref(self)
            .workspace_identity(owner)
            .await
            .map_err(|source| SessionDataError::WorkspaceIdentityStorage(source).into())
    }

    pub(in crate::studio) async fn bind_workspace_identity(
        &self,
        owner: &str,
        identity: &WorkspaceIdentity,
    ) -> Result<()> {
        std::ops::Deref::deref(self)
            .bind_workspace_identity(owner, identity)
            .await
            .map_err(|error| {
                match error.downcast::<pl_studio_storage::studio_store::WorkspaceBindingFailure>() {
                    Ok(error) => SessionDataError::WorkspaceIdentityStorage(error.0).into(),
                    Err(error) => error,
                }
            })
    }
}

#[cfg(test)]
pub(in crate::studio) use pl_studio_storage::studio_store::SavedWorkspaceIdentity;

pub(in crate::studio) async fn resolve_physical_workspace(
    ssh: &pl_tool::remote::SshManager,
    project: &crate::studio::WorkspaceRecord,
    root: &Path,
) -> Result<WorkspaceIdentity> {
    match project.ssh_alias.as_deref() {
        Some(alias) => {
            let host = ssh
                .open_workspace_binding(alias, root.to_string_lossy().into_owned())
                .await?;
            WorkspaceIdentity::canonical(
                WorkspaceEndpoint::from_profile(Some(&host.profile)),
                host.files().canonical_path().into(),
            )
        }
        None => {
            let path = root.to_owned();
            let canonical =
                tokio::task::spawn_blocking(move || dunce::canonicalize(path)).await??;
            WorkspaceIdentity::canonical(
                WorkspaceEndpoint::Local,
                canonical.to_string_lossy().into_owned(),
            )
        }
    }
}

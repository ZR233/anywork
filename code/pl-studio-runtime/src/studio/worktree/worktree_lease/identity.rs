//! Frozen physical endpoint/path facts; resolution and persistence never hold admission locks.
use crate::agent::worktree::git_path::workspace_path_text;
use crate::studio::session_data_error::SessionDataError;
use anyhow::{Result, ensure};
use serde::{Deserialize, Serialize};
use std::path::Path;

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(tag = "kind", rename_all = "camelCase")]
pub(crate) enum WorkspaceEndpoint {
    Local,
    Ssh {
        host: String,
        port: u16,
        username: String,
    },
}
impl WorkspaceEndpoint {
    pub(crate) fn from_profile(profile: Option<&pl_tool::remote::SshServerProfile>) -> Self {
        match profile {
            None => Self::Local,
            Some(profile) => Self::Ssh {
                host: profile.host_name.clone(),
                port: profile.port,
                username: profile.username.clone(),
            },
        }
    }
}

/// Only constructors supplied with OS/helper canonical results may create a new identity.
#[derive(Debug, Clone, Serialize, Deserialize, Eq)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(crate) struct WorkspaceIdentity {
    pub endpoint: WorkspaceEndpoint,
    pub root: String,
}
impl PartialEq for WorkspaceIdentity {
    fn eq(&self, other: &Self) -> bool {
        self.endpoint == other.endpoint && self.matches_root(&other.root)
    }
}
impl WorkspaceIdentity {
    pub(in crate::studio) fn execution_key(&self) -> String {
        crate::hash::canonical_json_hash(&serde_json::json!(self.endpoint))
    }

    pub(crate) fn canonical(endpoint: WorkspaceEndpoint, root: String) -> Result<Self> {
        match &endpoint {
            WorkspaceEndpoint::Local => {
                ensure!(
                    Path::new(&root).is_absolute(),
                    "workspace identity is not absolute"
                );
                ensure!(
                    !Path::new(&root).components().any(|part| matches!(
                        part,
                        std::path::Component::ParentDir | std::path::Component::CurDir
                    )),
                    "workspace identity is not normalized"
                );
            }
            WorkspaceEndpoint::Ssh { .. } => ensure!(
                workspace_path_text(Path::new(&root), true)? == root,
                "SSH workspace identity is not canonical POSIX"
            ),
        }
        Ok(Self { endpoint, root })
    }
    /// Compares a frozen root without resolving or rebinding it. Only local paths use the host's
    /// component semantics and safe Windows prefix simplification; SSH paths stay POSIX strings.
    pub(crate) fn matches_root(&self, root: &str) -> bool {
        match self.endpoint {
            WorkspaceEndpoint::Local => {
                dunce::simplified(Path::new(&self.root)) == dunce::simplified(Path::new(root))
            }
            WorkspaceEndpoint::Ssh { .. } => self.root == root,
        }
    }
    pub(crate) fn within(&self, outer: &Self) -> bool {
        if self.endpoint != outer.endpoint {
            return false;
        }
        match self.endpoint {
            WorkspaceEndpoint::Local => dunce::simplified(Path::new(&self.root))
                .starts_with(dunce::simplified(Path::new(&outer.root))),
            WorkspaceEndpoint::Ssh { .. } => {
                self.root == outer.root
                    || self
                        .root
                        .strip_prefix(outer.root.trim_end_matches('/'))
                        .is_some_and(|suffix| suffix.starts_with('/'))
            }
        }
    }
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(in crate::studio) struct SavedWorkspaceIdentity {
    owner: String,
    pub identity: WorkspaceIdentity,
}

/// The layout operation owns this physical representation move, not a new workspace admission.
pub(in crate::studio) async fn migrate_bot_identities(
    db: &sea_orm::DatabaseConnection,
    mappings: &mut [crate::studio::startup::storage_layout::bot_roots::BotRootMove],
) -> Result<()> {
    use crate::studio::store::object::{PersistedStudioObject, decode_object, studio_object};
    use sea_orm::{
        ActiveModelTrait, ActiveValue::Set, EntityTrait, IntoActiveModel, TransactionTrait,
    };
    let tx = db.begin().await?;
    for mapping in mappings {
        let evidence = mapping.clone();
        for (thread, proof) in &mapping.threads {
            if !proof.proven_local_root {
                continue;
            }
            let key = (
                SavedWorkspaceIdentity::OWNER_KIND.to_owned(),
                thread.clone(),
                SavedWorkspaceIdentity::OBJECT_KIND.to_owned(),
            );
            let Some(row) = studio_object::Entity::find_by_id(key).one(&tx).await? else {
                continue;
            };
            let mut saved = decode_object::<SavedWorkspaceIdentity>(row.clone())?;
            if saved.identity.endpoint != WorkspaceEndpoint::Local
                || evidence.exact_path(&mut saved.identity.root).is_err()
            {
                mapping.blocked.insert(thread.clone(), "frozen WorkspaceIdentity is not the exact local bot managed root; original binding was preserved".into());
                continue;
            }
            let payload = serde_json::to_string(&saved)?;
            let mut active = row.into_active_model();
            active.payload_hash = Set(any_agent::context::content_hash(payload.as_bytes()));
            active.payload_json = Set(payload);
            active.update(&tx).await?;
        }
    }
    tx.commit().await?;
    Ok(())
}
impl crate::studio::store::object::PersistedStudioObject for SavedWorkspaceIdentity {
    type PersistenceDto = Self;
    const OWNER_KIND: &'static str = "thread";
    const OBJECT_KIND: &'static str = "workspaceIdentity";
    const SCHEMA_VERSION: i64 = 1;
    fn revision(&self) -> u64 {
        1
    }
    fn to_persistence_dto(&self) -> Self {
        self.clone()
    }
    fn from_persistence_dto(dto: Self) -> Result<Self> {
        WorkspaceIdentity::canonical(dto.identity.endpoint.clone(), dto.identity.root.clone())?;
        Ok(dto)
    }
    fn validate_owner(&self, id: &str) -> Result<()> {
        ensure!(self.owner == id, "workspace identity owner mismatch");
        Ok(())
    }
}
impl crate::studio::StudioStore {
    pub(in crate::studio) async fn workspace_identity(
        &self,
        owner: &str,
    ) -> Result<Option<WorkspaceIdentity>> {
        Ok(
            crate::studio::store::object::load_object::<SavedWorkspaceIdentity>(
                self.database(),
                owner,
            )
            .await
            .map_err(SessionDataError::WorkspaceIdentityStorage)?
            .map(|saved| saved.identity),
        )
    }
    /// Clears an unpublished attempt's exact physical binding after its usage has drained.
    pub(in crate::studio) async fn clear_rejected_workspace_identity(
        &self,
        owner: &str,
        expected: &WorkspaceIdentity,
    ) -> Result<()> {
        use crate::studio::store::object::{
            PersistedStudioObject, decode_object, load_object_row, studio_object,
        };
        use sea_orm::{ColumnTrait, EntityTrait, QueryFilter};

        let Some(row) = load_object_row::<SavedWorkspaceIdentity>(self.database(), owner).await?
        else {
            return Ok(());
        };
        let hash = row.payload_hash.clone();
        ensure!(
            decode_object::<SavedWorkspaceIdentity>(row)?.identity == *expected,
            "the rejected attempt's workspace identity changed"
        );
        let removed = studio_object::Entity::delete_many()
            .filter(studio_object::Column::OwnerKind.eq(SavedWorkspaceIdentity::OWNER_KIND))
            .filter(studio_object::Column::OwnerId.eq(owner))
            .filter(studio_object::Column::ObjectKind.eq(SavedWorkspaceIdentity::OBJECT_KIND))
            .filter(studio_object::Column::PayloadHash.eq(hash))
            .exec(self.database())
            .await?;
        ensure!(
            removed.rows_affected == 1,
            "the rejected attempt's workspace identity changed"
        );
        Ok(())
    }
    pub(in crate::studio) async fn bind_workspace_identity(
        &self,
        owner: &str,
        identity: &WorkspaceIdentity,
    ) -> Result<()> {
        use crate::studio::store::object::put_object;
        if let Some(saved) = self.workspace_identity(owner).await? {
            ensure!(
                saved == *identity,
                "frozen physical workspace identity changed for {owner}"
            );
            return Ok(());
        }
        put_object(
            self.database(),
            owner,
            &SavedWorkspaceIdentity {
                owner: owner.into(),
                identity: identity.clone(),
            },
            crate::studio::unix_seconds(),
        )
        .await
        .map_err(|source| SessionDataError::WorkspaceIdentityStorage(source).into())
    }
}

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

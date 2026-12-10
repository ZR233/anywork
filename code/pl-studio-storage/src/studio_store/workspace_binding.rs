use crate::workspace_identity::WorkspaceIdentity;
use anyhow::{Result, ensure};
use serde::{Deserialize, Serialize};

#[derive(Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct SavedWorkspaceIdentity {
    owner: String,
    pub identity: WorkspaceIdentity,
}

impl crate::studio_objects::PersistedStudioObject for SavedWorkspaceIdentity {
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
#[derive(Debug, thiserror::Error)]
#[error("workspace identity storage failed")]
pub struct WorkspaceBindingFailure(#[source] pub anyhow::Error);

impl super::StudioStorage {
    pub async fn workspace_identity(&self, owner: &str) -> Result<Option<WorkspaceIdentity>> {
        Ok(self
            .load_product_object::<SavedWorkspaceIdentity>(owner)
            .await?
            .map(|saved| saved.identity))
    }
    /// Clears an unpublished attempt's exact physical binding after its usage has drained.
    pub async fn clear_rejected_workspace_identity(
        &self,
        owner: &str,
        expected: &WorkspaceIdentity,
    ) -> Result<()> {
        use crate::studio_objects::{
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
    pub async fn bind_workspace_identity(
        &self,
        owner: &str,
        identity: &WorkspaceIdentity,
    ) -> Result<()> {
        use crate::studio_objects::put_object;
        if let Some(saved) = self
            .workspace_identity(owner)
            .await
            .map_err(WorkspaceBindingFailure)?
        {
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
            crate::unix_seconds(),
        )
        .await
        .map_err(|source| WorkspaceBindingFailure(source).into())
    }
}

//! Startup-exclusive validation/upgrade of physical worktree lease objects.
use super::StudioStorage;
use crate::studio_objects::{PersistedStudioObject, decode_object, studio_object};
use anyhow::Result;
use sea_orm::{
    ActiveModelTrait, ActiveValue::Set, ColumnTrait, EntityTrait, IntoActiveModel, QueryFilter,
    QueryOrder, TransactionTrait,
};

impl StudioStorage {
    /// Decodes every lease row inside one startup transaction.
    ///
    /// `normalize` upgrades retained historical rows and `validate` applies the caller's physical
    /// identity rule; both run before the commit, so one rejected row rolls back every preceding
    /// upgrade instead of leaving a half-upgraded object set behind.
    pub async fn load_worktree_leases<T: PersistedStudioObject>(
        &self,
        normalize: fn(studio_object::Model) -> Result<studio_object::Model>,
        validate: fn(&T) -> Result<()>,
    ) -> Result<Vec<T>> {
        let tx = self.database().begin().await?;
        let rows = studio_object::Entity::find()
            .filter(studio_object::Column::OwnerKind.eq(T::OWNER_KIND))
            .filter(studio_object::Column::ObjectKind.eq(T::OBJECT_KIND))
            .order_by_asc(studio_object::Column::OwnerId)
            .all(&tx)
            .await?;
        let mut leases = Vec::with_capacity(rows.len());
        for row in rows {
            let original_schema = row.schema_version;
            let row = normalize(row)?;
            let upgrade =
                (row.schema_version != original_schema).then(|| studio_object::ActiveModel {
                    schema_version: Set(row.schema_version),
                    payload_hash: Set(row.payload_hash.clone()),
                    payload_json: Set(row.payload_json.clone()),
                    ..row.clone().into_active_model()
                });
            // All rows use the current decoder, including owner, identity, revision and hash checks.
            // A corrupt later record rolls back every preceding upgrade in this same transaction.
            let decoded = decode_object::<T>(row)?;
            validate(&decoded)?;
            if let Some(active) = upgrade {
                active.update(&tx).await?;
            }
            leases.push(decoded);
        }
        tx.commit().await?;
        Ok(leases)
    }
}

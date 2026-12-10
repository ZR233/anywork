//! Startup-exclusive lease maintenance and current envelope validation.
use anyhow::Result;
use pl_studio_storage::studio_objects::{PersistedStudioObject, decode_object, studio_object};
use sea_orm::{
    ColumnTrait, DatabaseConnection, EntityTrait, QueryFilter, QueryOrder, TransactionTrait,
};

#[cfg(feature = "product-state-migration")]
use sea_orm::{ActiveModelTrait, ActiveValue::Set, IntoActiveModel};

#[cfg(feature = "product-state-migration")]
mod legacy;

pub async fn load<T: PersistedStudioObject>(db: &DatabaseConnection) -> Result<Vec<T>> {
    let tx = db.begin().await?;
    let rows = studio_object::Entity::find()
        .filter(studio_object::Column::OwnerKind.eq(T::OWNER_KIND))
        .filter(studio_object::Column::ObjectKind.eq(T::OBJECT_KIND))
        .order_by_asc(studio_object::Column::OwnerId)
        .all(&tx)
        .await?;
    let mut leases = Vec::with_capacity(rows.len());
    for row in rows {
        let original_schema = row.schema_version;
        #[cfg(feature = "product-state-migration")]
        let row = legacy::normalize_historical_row::<T>(row)?;
        #[cfg(not(feature = "product-state-migration"))]
        if matches!(original_schema, 2..=4) {
            anyhow::bail!(
                "worktree lease {} requires product state maintenance (schema {})",
                row.owner_id,
                original_schema
            );
        }
        #[cfg(feature = "product-state-migration")]
        let upgrade = (row.schema_version != original_schema).then(|| studio_object::ActiveModel {
            schema_version: Set(row.schema_version),
            payload_hash: Set(row.payload_hash.clone()),
            payload_json: Set(row.payload_json.clone()),
            ..row.clone().into_active_model()
        });
        // All rows use the current decoder, including owner, identity, revision and hash checks.
        // A corrupt later record rolls back every preceding upgrade in this same transaction.
        let decoded = decode_object::<T>(row)?;
        #[cfg(feature = "product-state-migration")]
        if let Some(active) = upgrade {
            active.update(&tx).await?;
        }
        leases.push(decoded);
    }
    tx.commit().await?;
    Ok(leases)
}

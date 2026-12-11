//! Explicit legacy decoder for worktree leases. Storage owns the DB transaction.
use anyhow::Result;
use pl_studio_storage::studio_objects::{PersistedStudioObject, studio_object};

#[cfg(feature = "product-state-migration")]
mod legacy;

pub fn normalize_historical_row<T: PersistedStudioObject>(
    row: studio_object::Model,
) -> Result<studio_object::Model> {
    #[cfg(feature = "product-state-migration")]
    {
        legacy::normalize_historical_row::<T>(row)
    }
    #[cfg(not(feature = "product-state-migration"))]
    {
        if matches!(row.schema_version, 2..=4) {
            anyhow::bail!(
                "worktree lease {} requires product state maintenance (schema {})",
                row.owner_id,
                row.schema_version,
            );
        }
        Ok(row)
    }
}

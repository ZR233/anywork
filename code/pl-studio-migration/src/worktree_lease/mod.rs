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
        if matches!(row.schema_version, 2..=5) {
            anyhow::bail!(
                "worktree lease {} requires product state maintenance (schema {})",
                row.owner_id,
                row.schema_version,
            );
        }
        Ok(row)
    }
}

#[cfg(feature = "product-state-migration")]
pub(crate) fn add_git_phase(value: &mut serde_json::Value) -> Result<()> {
    let phase = match value.get("state").and_then(serde_json::Value::as_str) {
        Some("active") => "bound",
        Some("cleaned") => "removed",
        Some("prepared" | "preserved" | "cleanupRequested") => "legacyUnknown",
        _ => anyhow::bail!("unknown historical lease state"),
    };
    anyhow::ensure!(
        value.get("gitPhase").is_none(),
        "conflicting historical lease phase"
    );
    value["gitPhase"] = phase.into();
    Ok(())
}

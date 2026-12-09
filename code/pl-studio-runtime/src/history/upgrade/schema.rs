use std::path::Path;

#[cfg(test)]
pub(super) use maintenance::{CURRENT_SCHEMA_SQL, MIGRATION_V26, MIGRATION_V27, MIGRATION_V28};
pub(super) use maintenance::{
    MIGRATION_V29, migration_identity_v27, migration_identity_v28, require_current,
};
use pl_studio_storage::history::maintenance;

pub(super) async fn connect(
    path: &Path,
    read_only: bool,
    create: bool,
) -> super::Result<sea_orm::DatabaseConnection> {
    Ok(
        sea_orm::Database::connect(maintenance::file_options(path, read_only, create).await?)
            .await?,
    )
}

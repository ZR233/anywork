use std::path::Path;

#[cfg(all(test, feature = "history-migration"))]
pub(super) use maintenance::CURRENT_SCHEMA_SQL;
#[cfg(all(test, feature = "history-migration"))]
pub(super) use maintenance::MIGRATION_V26;
#[cfg(feature = "history-migration")]
pub(super) use maintenance::MIGRATION_V29;
pub(super) use maintenance::require_current;
#[cfg(feature = "history-migration")]
pub(super) use maintenance::{MIGRATION_V27, MIGRATION_V28};

#[cfg(feature = "history-migration")]
pub(super) async fn migration_identity_v27(
    db: &sea_orm::DatabaseConnection,
    thread_id: &str,
) -> super::Result<(String, u64)> {
    maintenance::validate_identity(
        db,
        thread_id,
        27,
        MIGRATION_V27,
        &["history_bodies", "history_body_chunks"],
    )
    .await
}

#[cfg(feature = "history-migration")]
pub(super) async fn migration_identity_v28(
    db: &sea_orm::DatabaseConnection,
    thread_id: &str,
) -> super::Result<(String, u64)> {
    maintenance::validate_identity(db, thread_id, 28, MIGRATION_V28, &[]).await
}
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

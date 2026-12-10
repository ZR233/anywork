//! Explicit offline History maintenance primitives.
//!
//! The legacy converter owns its connection and transaction, and shares the live
//! writer's lease. These functions cannot extract a connection from a current
//! History store or reader.

use sea_orm::ConnectionTrait;

use super::{HistoryEventRecord, Result, db, schema};

pub use super::writer_lease::WriterLease;

pub const CURRENT_SCHEMA_SQL: &str = include_str!("schema.sql");
pub const MIGRATION_V26: &str = schema::MIGRATION_V26;
pub const MIGRATION_V27: &str = schema::MIGRATION_V27;
pub const MIGRATION_V28: &str = schema::MIGRATION_V28;
pub const MIGRATION_V29: &str = schema::MIGRATION_V29;

pub async fn file_options(
    path: &std::path::Path,
    read_only: bool,
    create: bool,
) -> Result<sea_orm::ConnectOptions> {
    schema::file_options(path, read_only, create).await
}

/// Tests whether the existing database has no application objects to maintain.
pub async fn is_empty(db: &impl ConnectionTrait) -> Result<bool> {
    schema::is_empty(db).await
}

pub async fn require_current(
    db: &sea_orm::DatabaseConnection,
    thread_id: &str,
) -> Result<(String, u64)> {
    schema::require_current(db, thread_id).await
}

/// Checks a converter-owned database against its expected identity and required tables,
/// reusing the current owner's checks for the common append-only layout.
pub async fn validate_identity(
    db: &sea_orm::DatabaseConnection,
    thread_id: &str,
    version: u32,
    required_migration: &str,
    additional_tables: &[&str],
) -> Result<(String, u64)> {
    schema::validate_identity(
        db,
        thread_id,
        version,
        required_migration,
        additional_tables,
    )
    .await
}

/// Reads the row header and opaque payload within the converter's transaction.
pub async fn read_event_row(
    db: &impl ConnectionTrait,
    id: &str,
) -> Result<Option<HistoryEventRecord>> {
    Ok(db::event(db, id).await?.map(|row| row.record))
}

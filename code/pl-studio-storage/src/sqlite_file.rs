//! Construct native SQLite file options without opening a connection.

use std::path::Path;

use anyhow::{Context, Result};

pub enum SqliteFileMode {
    ReadOnly,
    ReadWrite,
    Create,
}

/// Keeps filesystem names out of URI parsing and preserves native canonical prefixes.
/// Parent creation belongs to writers; this boundary never creates a directory or database.
pub async fn sqlite_file_options(
    path: &Path,
    mode: SqliteFileMode,
    configure: impl Fn(
        sea_orm::sqlx::sqlite::SqliteConnectOptions,
    ) -> sea_orm::sqlx::sqlite::SqliteConnectOptions
    + Send
    + Sync
    + 'static,
) -> Result<sea_orm::ConnectOptions> {
    let parent = path
        .parent()
        .context("SQLite database path has no parent")?;
    let filename = path
        .file_name()
        .context("SQLite database path has no filename")?;
    let native = tokio::fs::canonicalize(parent).await?.join(filename);
    let mut options = sea_orm::ConnectOptions::new("sqlite:");
    // SeaORM keeps one mapper. Compose the native filename and each store's tuning here.
    options.map_sqlx_sqlite_opts(move |options| {
        configure(
            options
                .filename(&native)
                .read_only(matches!(mode, SqliteFileMode::ReadOnly))
                .create_if_missing(matches!(mode, SqliteFileMode::Create)),
        )
    });
    Ok(options)
}

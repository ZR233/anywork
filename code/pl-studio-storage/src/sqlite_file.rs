//! Construct native SQLite file options without opening a connection.

use sea_orm::{ConnectionTrait, DatabaseBackend, Statement};
use std::path::{Path, PathBuf};

use anyhow::{Context, Result, ensure};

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

/// Runs `PRAGMA quick_check`.
///
/// A connection or decode failure remains [`sea_orm::DbErr`]. A completed check whose row is
/// not `ok` is reported with `failed` and does not replace that database error.
pub async fn preflight_sqlite(db: &impl ConnectionTrait, failed: &'static str) -> Result<()> {
    for row in db
        .query_all_raw(Statement::from_string(
            DatabaseBackend::Sqlite,
            "PRAGMA quick_check",
        ))
        .await?
    {
        ensure!(row.try_get_by_index::<String>(0)? == "ok", "{failed}");
    }
    Ok(())
}

/// 只有数据库忙/锁/IO 类错误允许自动重试；结构或约束错误必须显式回给调用方。
pub fn is_retryable_write(message: &str) -> bool {
    let message = message.to_ascii_lowercase();
    message.contains("database is locked")
        || message.contains("database table is locked")
        || message.contains("database is busy")
        || message.contains("disk i/o error")
        || message.contains("sqlite_busy")
        || message.contains("sqlite_locked")
        || message.contains("sqlite_ioerr")
}

pub fn sqlite_family_paths(database: &Path) -> [PathBuf; 3] {
    let [wal, shm] = ["-wal", "-shm"].map(|suffix| {
        let mut path = database.as_os_str().to_os_string();
        path.push(suffix);
        PathBuf::from(path)
    });
    [database.to_path_buf(), wal, shm]
}

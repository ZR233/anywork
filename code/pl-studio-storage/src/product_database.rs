//! The product SQLite connection, readonly preflight, schema fingerprint and close.
//! The host controls the named migration steps and the order across stores.
use crate::sqlite_file::{SqliteFileMode, sqlite_family_paths, sqlite_file_options};
use anyhow::{Context, Result, bail, ensure};
use sea_orm::sqlx::sqlite::{SqliteJournalMode, SqliteSynchronous};
use sea_orm::{
    ConnectOptions, ConnectionTrait, Database, DatabaseBackend, DatabaseConnection, DbErr,
    Statement,
};
use std::{
    future::Future,
    path::{Path, PathBuf},
    time::Duration,
};
use tokio::sync::OnceCell;

/// Studio 数据库打开失败时需要跨越 runtime/Bridge 边界保留的稳定错误。
#[derive(Debug, thiserror::Error)]
pub enum StudioDatabaseError {
    /// 数据库 schema 来自更高版本，当前应用必须原样保留并拒绝打开。
    #[error("Studio 数据库版本 {found} 高于当前支持版本 {supported}，已保留原数据库")]
    UnsupportedSchema {
        /// 数据库实际 schema 版本。
        found: i64,
        /// 当前应用支持的 schema 版本。
        supported: i64,
    },
    /// SQLite 完整性检查失败；当前应用必须保留现场并拒绝打开。
    #[error("Studio 数据库完整性检查失败：{reason}，已保留原数据库")]
    CorruptDatabase { reason: String },
}

/// A failed close changes startup failure classification, regardless of the original error.
#[derive(Debug, thiserror::Error)]
#[error("startup resource cleanup failed")]
pub struct CleanupFailure;

pub fn cleanup_error(error: impl Into<anyhow::Error>) -> anyhow::Error {
    error.into().context(CleanupFailure)
}

/// Named schema migration for this one product file. The adapter has no database of its own.
pub trait ProductSchema {
    const VERSION: i64;
    const OLDEST_IN_PLACE: i64;
    fn fingerprint_cache() -> &'static OnceCell<String>;
    fn preflight(db: &DatabaseConnection) -> impl Future<Output = Result<()>> + Send;
    fn migrate(db: &DatabaseConnection) -> impl Future<Output = Result<()>> + Send;
    fn cleanup_error(error: DbErr) -> anyhow::Error;
}

#[derive(Clone)]
pub struct ProductDatabase(DatabaseConnection);

impl ProductDatabase {
    pub async fn open<S: ProductSchema>(path: &Path) -> Result<Self> {
        let database_exists = tokio::fs::try_exists(path).await?;
        let family_exists = database_family_exists(path).await?;
        if database_exists {
            inspect_database::<S>(path).await?;
        } else if family_exists {
            return Err(StudioDatabaseError::CorruptDatabase {
                reason: "orphan Studio WAL/SHM files".into(),
            }
            .into());
        }
        let db = connect_sqlite(
            sqlite_file_options(path, SqliteFileMode::Create, |options| {
                configure_sqlite(options, SqliteSynchronous::Full)
            })
            .await?,
            1,
        )
        .await?;
        if let Err(error) = async {
            S::migrate(&db).await?;
            validate_database::<S>(&db).await
        }
        .await
        {
            return Err(match db.close().await {
                Ok(()) => error.context("Studio database initialization failed"),
                Err(cleanup) => S::cleanup_error(cleanup).context(error),
            });
        }
        Ok(Self(db))
    }

    pub async fn open_memory<S: ProductSchema>() -> Result<Self> {
        let db = connect_memory().await?;
        S::migrate(&db).await?;
        validate_database::<S>(&db).await?;
        Ok(Self(db))
    }

    /// The existing transaction capability for product repositories and maintenance callers.
    pub fn connection(&self) -> &DatabaseConnection {
        &self.0
    }

    pub async fn close(self) -> Result<(), DbErr> {
        self.0.close().await
    }

    pub async fn close_by_ref(&self) -> Result<(), DbErr> {
        self.0.close_by_ref().await
    }
}

pub(crate) async fn connect_memory() -> Result<DatabaseConnection> {
    let mut options = ConnectOptions::new("sqlite::memory:");
    options.map_sqlx_sqlite_opts(|options| configure_sqlite(options, SqliteSynchronous::Normal));
    connect_sqlite(options, /* max_connections */ 1).await
}

async fn connect_sqlite(
    mut options: ConnectOptions,
    max_connections: u32,
) -> Result<DatabaseConnection> {
    options
        .max_connections(max_connections)
        .min_connections(1)
        .connect_timeout(Duration::from_secs(8))
        .acquire_timeout(Duration::from_secs(8))
        .sqlx_logging(false);
    Ok(Database::connect(options).await?)
}

fn configure_sqlite(
    options: sea_orm::sqlx::sqlite::SqliteConnectOptions,
    synchronous: SqliteSynchronous,
) -> sea_orm::sqlx::sqlite::SqliteConnectOptions {
    options
        .journal_mode(SqliteJournalMode::Wal)
        .synchronous(synchronous)
        .busy_timeout(Duration::from_secs(5))
        .foreign_keys(true)
}

async fn connect_read_only_database(path: &Path) -> Result<DatabaseConnection> {
    let mut options =
        sqlite_file_options(path, SqliteFileMode::ReadOnly, |options| options).await?;
    options
        .max_connections(1)
        .min_connections(1)
        .connect_timeout(Duration::from_secs(8))
        .acquire_timeout(Duration::from_secs(8))
        .sqlx_logging(false);
    Database::connect(options)
        .await
        .with_context(|| format!("无法以只读方式打开 Studio 数据库：{}", path.display()))
}

async fn inspect_database<S: ProductSchema>(path: &Path) -> Result<()> {
    let database = connect_read_only_database(path).await?;
    let version = async {
        S::preflight(&database).await?;
        database_schema_version(&database).await
    }
    .await;
    let validation = match version {
        Ok(version) if version == S::VERSION => validate_database::<S>(&database).await,
        // 上一个大版本的 v2 库可以在打开后原地升级；其余版本已在 preflight 以
        // `UnsupportedSchema` 拒绝，这里只保留防御性兜底。
        Ok(0) => Ok(()),
        Ok(version) if (S::OLDEST_IN_PLACE..S::VERSION).contains(&version) => Ok(()),
        Ok(found) => Err(StudioDatabaseError::UnsupportedSchema {
            found,
            supported: S::VERSION,
        }
        .into()),
        Err(error) => Err(error),
    };
    let close = database.close().await;
    match (validation, close) {
        (Ok(state), Ok(())) => Ok(state),
        (Err(error), Ok(())) => Err(error),
        (Ok(_), Err(error)) => Err(error).context("failed to close Studio schema probe"),
        (Err(error), Err(close_error)) => Err(S::cleanup_error(close_error).context(error)),
    }
}

pub(crate) async fn validate_database<S: ProductSchema>(db: &DatabaseConnection) -> Result<()> {
    let expected_version = S::VERSION;
    let version = database_schema_version(db).await?;
    if version != expected_version {
        return Err(StudioDatabaseError::UnsupportedSchema {
            found: version,
            supported: expected_version,
        }
        .into());
    }

    let actual = schema_fingerprint(db).await?;
    let expected = expected_schema_fingerprint::<S>().await?;
    if actual != *expected {
        return Err(StudioDatabaseError::CorruptDatabase {
            reason: "incompatible schema fingerprint".into(),
        }
        .into());
    }
    Ok(())
}

pub(crate) async fn database_schema_version(db: &impl sea_orm::ConnectionTrait) -> Result<i64> {
    let row = db
        .query_one_raw(Statement::from_string(
            DatabaseBackend::Sqlite,
            "PRAGMA user_version".to_string(),
        ))
        .await?
        .ok_or_else(|| anyhow::anyhow!("SQLite 未返回 user_version"))?;
    Ok(row.try_get("", "user_version")?)
}

async fn expected_schema_fingerprint<S: ProductSchema>() -> Result<&'static String> {
    S::fingerprint_cache()
        .get_or_try_init(|| async {
            let database = connect_memory().await?;
            let fingerprint = async {
                S::migrate(&database).await?;
                schema_fingerprint(&database).await
            }
            .await;
            let close = database.close().await;
            let fingerprint = fingerprint?;
            close?;
            Ok(fingerprint)
        })
        .await
}

pub(crate) async fn schema_fingerprint(db: &DatabaseConnection) -> Result<String> {
    schema_fingerprint_where(db, "1 = 1").await
}

pub(crate) async fn schema_fingerprint_where(
    db: &DatabaseConnection,
    predicate: &str,
) -> Result<String> {
    let rows = db
        .query_all_raw(Statement::from_string(
            DatabaseBackend::Sqlite,
            format!(
                "SELECT type, name, tbl_name, sql
             FROM sqlite_schema
             WHERE name NOT LIKE 'sqlite_%'
               AND tbl_name <> 'seaql_migrations'
               AND type IN ('table', 'index')
               AND sql IS NOT NULL
               AND {predicate}
             ORDER BY type, name"
            ),
        ))
        .await?;
    let mut entries = Vec::with_capacity(rows.len());
    for row in rows {
        let kind: String = row.try_get("", "type")?;
        let name: String = row.try_get("", "name")?;
        let table: String = row.try_get("", "tbl_name")?;
        let sql: String = row.try_get("", "sql")?;
        let normalized_sql = sql.split_whitespace().collect::<Vec<_>>().join(" ");
        entries.push(format!("{kind}:{name}:{table}:{normalized_sql}"));
    }
    Ok(format!("v1:{}", entries.join("|")))
}

pub async fn resolve_configured_database_path(path: &Path) -> Result<PathBuf> {
    let path = if path.is_absolute() {
        path.to_path_buf()
    } else {
        std::env::current_dir()?.join(path)
    };
    let file_name = path
        .file_name()
        .context("configured Studio database path has no file name")?
        .to_os_string();
    let parent = path
        .parent()
        .context("configured Studio database path has no parent")?;
    tokio::fs::create_dir_all(parent).await?;
    // Keep StudioPaths in the same logical spelling as workspace identities. Native SQLite
    // paths are derived separately at the IO boundary, not retained as a different home.
    let parent = dunce::canonicalize(parent)
        .context("failed to resolve configured Studio database directory")?;
    let resolved = parent.join(file_name);
    if tokio::fs::try_exists(&resolved).await? {
        validate_database_family_member(&resolved, &parent)?;
    }
    Ok(resolved)
}

async fn database_family_exists(path: &Path) -> Result<bool> {
    for member in sqlite_family_paths(path) {
        if tokio::fs::try_exists(member).await? {
            return Ok(true);
        }
    }
    Ok(false)
}

fn validate_database_family_member(path: &Path, expected_parent: &Path) -> Result<()> {
    ensure!(
        path.parent() == Some(expected_parent),
        "Studio database cleanup target escaped its configured directory"
    );
    let metadata = std::fs::symlink_metadata(path)
        .with_context(|| format!("failed to inspect Studio database file {}", path.display()))?;
    if pl_tool::workspace::path_safety::is_link_or_reparse(&metadata) || !metadata.is_file() {
        bail!(
            "Studio database cleanup target is not a regular non-reparse file: {}",
            path.display()
        );
    }
    Ok(())
}

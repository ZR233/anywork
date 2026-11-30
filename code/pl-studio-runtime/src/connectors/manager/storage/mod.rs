use crate::connectors::platforms::feishu::protocol::error::{FeishuError, FeishuErrorKind};
use crate::connectors::state_file::RuntimeStateFile;
use crate::studio::paths::{SqliteFileMode, sqlite_file_options};
use crate::studio::unix_seconds;
use sea_orm::sqlx::sqlite::{SqliteJournalMode, SqliteSynchronous};
use sea_orm::{
    ConnectionTrait, Database, DatabaseBackend, DatabaseConnection, QueryResult, Statement,
    TransactionTrait, Value,
};
use std::path::{Path, PathBuf};
use std::time::Duration;

mod pairing;
mod schema;
mod send;

pub use send::{SendRecord, SendRecordStatus, SendSegmentFact};
pub(crate) use send::{segment_facts_bytes, verify_send_identity};

#[derive(Clone)]
pub struct BotStateStore {
    path: PathBuf,
    writer: tokio::sync::OnceCell<DatabaseConnection>,
    legacy: tokio::sync::OnceCell<Option<LegacyState>>,
    pub(super) runtime_state: RuntimeStateFile,
}

#[derive(Clone)]
struct LegacyState {
    db: DatabaseConnection,
    thread_ids: std::collections::BTreeSet<String>,
    sends: bool,
    send_has_segments: bool,
}

impl BotStateStore {
    pub fn new(path: PathBuf) -> Self {
        Self {
            runtime_state: RuntimeStateFile::new(path.with_file_name("state.sqlite")),
            path,
            writer: tokio::sync::OnceCell::new(),
            legacy: tokio::sync::OnceCell::new(),
        }
    }

    async fn db(&self) -> Result<&DatabaseConnection, FeishuError> {
        self.writer
            .get_or_try_init(|| async { open_bot_state(&self.path).await })
            .await
    }

    async fn legacy(&self) -> Result<Option<&LegacyState>, FeishuError> {
        let path = self.path.with_file_name("state.sqlite");
        self.legacy
            .get_or_try_init(|| async {
                if !tokio::fs::try_exists(&path).await.map_err(storage)? {
                    return Ok(None);
                }
                let options =
                    sqlite_file_options(&path, SqliteFileMode::ReadOnly, |options| options)
                        .await
                        .map_err(storage)?;
                let db = Database::connect(options).await.map_err(storage)?;
                let schema = sea_orm_migration::SchemaManager::new(&db);
                let mut thread_ids = std::collections::BTreeSet::new();
                if schema.has_table("thread_bindings").await.map_err(storage)? {
                    for row in db
                        .query_all_raw(statement(
                            "SELECT thread_id FROM thread_bindings WHERE thread_id<>''",
                            vec![],
                        ))
                        .await
                        .map_err(storage)?
                    {
                        thread_ids.insert(stored_text(&row, "thread_id")?);
                    }
                }
                let sends = schema.has_table("send_operations").await.map_err(storage)?;
                let send_has_segments = sends
                    && schema
                        .has_column("send_operations", "segment_facts")
                        .await
                        .map_err(storage)?;
                Ok(Some(LegacyState {
                    db,
                    thread_ids,
                    sends,
                    send_has_segments,
                }))
            })
            .await
            .map(Option::as_ref)
    }

    pub(super) async fn owns_legacy_thread(&self, id: &str) -> Result<bool, FeishuError> {
        Ok(self
            .legacy()
            .await?
            .is_some_and(|state| state.thread_ids.contains(id)))
    }

    pub(super) async fn has_app_identity(&self) -> Result<bool, FeishuError> {
        let has_runtime = self
            .runtime_state
            .update(|state| {
                Ok(!state.active_sessions.is_empty()
                    || !state.observed_directs.is_empty()
                    || !state.pairing_requests.is_empty())
            })
            .await
            .map_err(storage)?;
        if has_runtime {
            return Ok(true);
        }
        let query = || statement("SELECT 1 AS present FROM send_operations LIMIT 1", vec![]);
        if self
            .db()
            .await?
            .query_one_raw(query())
            .await
            .map_err(storage)?
            .is_some()
        {
            return Ok(true);
        }
        let Some(legacy) = self.legacy().await? else {
            return Ok(false);
        };
        Ok(!legacy.thread_ids.is_empty()
            || legacy.sends
                && legacy
                    .db
                    .query_one_raw(query())
                    .await
                    .map_err(storage)?
                    .is_some())
    }
}

fn storage(error: impl std::fmt::Display) -> FeishuError {
    FeishuError::new(
        FeishuErrorKind::Unavailable,
        format!("bot state failed: {error:#}"),
        true,
        None,
    )
}

fn statement(sql: &str, values: Vec<Value>) -> Statement {
    Statement::from_sql_and_values(DatabaseBackend::Sqlite, sql, values)
}

fn stored_record_unreadable() -> FeishuError {
    FeishuError::new(
        FeishuErrorKind::Unavailable,
        "bot state record has unreadable persisted fields; local recovery required",
        false,
        None,
    )
}

/// 读取持久文本字段；类型不可解码是固定的本机恢复错误，不回显原值。
fn stored_text(row: &QueryResult, column: &str) -> Result<String, FeishuError> {
    row.try_get("", column)
        .map_err(|_| stored_record_unreadable())
}

async fn open_bot_state(path: &Path) -> Result<DatabaseConnection, FeishuError> {
    if let Some(parent) = path.parent() {
        tokio::fs::create_dir_all(parent).await.map_err(storage)?;
    }
    let mut options = sqlite_file_options(path, SqliteFileMode::Create, |options| {
        options
            .journal_mode(SqliteJournalMode::Wal)
            .synchronous(SqliteSynchronous::Full)
            .busy_timeout(Duration::from_secs(5))
            .foreign_keys(true)
    })
    .await
    .map_err(storage)?;
    options
        .max_connections(1)
        .min_connections(1)
        .connect_timeout(Duration::from_secs(8))
        .acquire_timeout(Duration::from_secs(8))
        .sqlx_logging(false);
    let db = Database::connect(options).await.map_err(storage)?;
    if let Err(error) = schema::initialize(&db).await {
        if let Err(cleanup) = db.close().await {
            return Err(storage(
                error.context(format!("bot ledger cleanup failed: {cleanup}")),
            ));
        }
        return Err(storage(error));
    }
    Ok(db)
}

#[cfg(test)]
mod tests;

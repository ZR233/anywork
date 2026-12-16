//! Immutable model records and parent links. Only the atomically published leaf is visible.
//! A compaction/reorder creates a new path, sharing retained payloads by digest.
use super::*;
use crate::sqlite_file::{SqliteFileMode, sqlite_file_options};
use any_agent::context::{ContextRecord, ContextRecords};
use sea_orm::{
    ConnectionTrait, Database, DatabaseBackend, DatabaseConnection, Statement, TransactionTrait,
    sqlx::sqlite::SqliteSynchronous,
};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

pub(super) const VERSION: u32 = 5;

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(crate) struct Head {
    pub schema_version: u32,
    pub checkpoint: ThreadCurrent,
    leaf: Option<String>,
    count: usize,
}

#[derive(Clone, Default)]
pub(super) struct PathIndex {
    records: ContextRecords,
    leaf: Option<String>,
}

fn key(bytes: &[u8]) -> String {
    hex::encode(Sha256::digest(bytes))
}

fn node_id(parent: Option<&str>, digest: &str) -> String {
    key(format!("{}:{digest}", parent.unwrap_or_default()).as_bytes())
}

async fn connect(directory: &std::path::Path, mode: SqliteFileMode) -> Result<DatabaseConnection> {
    let path = directory.join("context.sqlite");
    if let Ok(metadata) = tokio::fs::symlink_metadata(&path).await {
        ensure!(metadata.is_file(), "invalid context journal file");
    }
    #[cfg(unix)]
    if matches!(mode, SqliteFileMode::Create) {
        tokio::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .mode(0o600)
            .open(&path)
            .await?;
    }
    let mut options = sqlite_file_options(&path, mode, |options| {
        options.synchronous(SqliteSynchronous::Full)
    })
    .await?;
    options.max_connections(1).sqlx_logging(false);
    Ok(Database::connect(options).await?)
}

impl CurrentFile {
    pub(super) async fn encode_head(&self, current: Arc<ThreadCurrent>) -> Result<Vec<u8>> {
        let mut index = self.index.lock().await;
        let previous = index.clone();
        let (bytes, next, additions) = tokio::task::spawn_blocking(move || -> Result<_> {
            let mut checkpoint = Arc::unwrap_or_clone(current);
            let records = std::mem::take(&mut checkpoint.state.context.records);
            let (mut leaf, start) = if records.starts_with(&previous.records) {
                (previous.leaf, previous.records.len())
            } else {
                (None, 0)
            };
            let mut additions = Vec::new();
            for record in records.iter().skip(start) {
                let payload = serde_json::to_vec(record)?;
                let digest = key(&payload);
                let id = node_id(leaf.as_deref(), &digest);
                additions.push((id.clone(), leaf, digest, payload));
                leaf = Some(id);
            }
            let head = Head {
                schema_version: VERSION,
                checkpoint,
                leaf,
                count: records.len(),
            };
            let bytes = serde_json::to_vec(&head)?;
            Ok((
                bytes,
                PathIndex {
                    records,
                    leaf: head.leaf,
                },
                additions,
            ))
        })
        .await??;
        if !additions.is_empty() {
            tokio::fs::create_dir_all(&self.directory).await?;
            let db = connect(&self.directory, SqliteFileMode::Create).await?;
            let tx = db.begin().await?;
            tx.execute_unprepared("CREATE TABLE IF NOT EXISTS records (digest TEXT PRIMARY KEY, payload BLOB NOT NULL) WITHOUT ROWID").await?;
            tx.execute_unprepared("CREATE TABLE IF NOT EXISTS nodes (id TEXT PRIMARY KEY, parent TEXT REFERENCES nodes(id), digest TEXT NOT NULL REFERENCES records(digest)) WITHOUT ROWID").await?;
            for (id, parent, digest, payload) in additions {
                tx.execute_raw(Statement::from_sql_and_values(DatabaseBackend::Sqlite,
                    "INSERT INTO records(digest,payload) VALUES (?,?) ON CONFLICT(digest) DO NOTHING",
                    [digest.clone().into(), payload.into()])).await?;
                tx.execute_raw(Statement::from_sql_and_values(
                    DatabaseBackend::Sqlite,
                    "INSERT INTO nodes(id,parent,digest) VALUES (?,?,?) ON CONFLICT(id) DO NOTHING",
                    [id.into(), parent.into(), digest.into()],
                ))
                .await?;
            }
            tx.commit().await?;
            db.close().await?;
        }
        *index = next;
        Ok(bytes)
    }
}

pub(super) fn is_head(bytes: &[u8]) -> bool {
    #[derive(Deserialize)]
    #[serde(rename_all = "camelCase")]
    struct Header {
        schema_version: u32,
    }
    serde_json::from_slice::<Header>(bytes).is_ok_and(|h| h.schema_version == VERSION)
}

/// Resolve one pinned head during cold recovery. No live request consults the journal.
pub async fn restore(
    directory: &std::path::Path,
    bytes: &[u8],
    thread_id: &str,
) -> Result<ThreadCurrent> {
    if !is_head(bytes) {
        return Ok(ThreadCurrent::from_json(bytes, thread_id)?);
    }
    restore_head(directory, bytes, thread_id).await
}

pub(super) async fn restore_head(
    directory: &std::path::Path,
    bytes: &[u8],
    thread_id: &str,
) -> Result<ThreadCurrent> {
    let mut head: Head = serde_json::from_slice(bytes)?;
    ensure!(
        head.checkpoint.thread_id == thread_id && head.checkpoint.state.context.records.is_empty(),
        "invalid context head"
    );
    ensure!(
        head.leaf.is_some() == (head.count != 0),
        "invalid context length"
    );
    if let Some(leaf) = head.leaf {
        let db = connect(directory, SqliteFileMode::ReadOnly).await?;
        let rows = db
            .query_all_raw(Statement::from_sql_and_values(
                DatabaseBackend::Sqlite,
                "WITH RECURSIVE path(id,parent,digest) AS (
               SELECT id,parent,digest FROM nodes WHERE id=?
               UNION SELECT n.id,n.parent,n.digest FROM nodes n JOIN path p ON n.id=p.parent
             ) SELECT p.id,p.parent,r.payload FROM path p JOIN records r ON r.digest=p.digest",
                [leaf.clone().into()],
            ))
            .await?;
        db.close().await?;
        ensure!(rows.len() == head.count, "incomplete context journal");
        head.checkpoint.state.context.records =
            tokio::task::spawn_blocking(move || -> Result<_> {
                let mut path = HashMap::new();
                for row in rows {
                    let id: String = row.try_get_by_index(0)?;
                    let parent: Option<String> = row.try_get_by_index(1)?;
                    let bytes: Vec<u8> = row.try_get_by_index(2)?;
                    ensure!(
                        node_id(parent.as_deref(), &key(&bytes)) == id,
                        "context record digest mismatch"
                    );
                    path.insert(
                        id,
                        (parent, serde_json::from_slice::<ContextRecord>(&bytes)?),
                    );
                }
                let mut cursor = Some(leaf);
                let mut records = Vec::with_capacity(path.len());
                while let Some(id) = cursor {
                    let (parent, record) = path.remove(&id).context("broken context path")?;
                    records.push(record);
                    cursor = parent;
                }
                records.reverse();
                Ok(ContextRecords::from(records))
            })
            .await??;
    }
    head.checkpoint.validate(thread_id)?;
    Ok(head.checkpoint)
}

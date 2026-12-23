//! Immutable model records and parent links. Only the atomically published leaf is visible.
//! A compaction/reorder creates a new path, sharing retained payloads by digest.
use super::*;
use crate::sqlite_file::{SqliteFileMode, sqlite_file_options};
use any_agent::context::{ContextRecord, ContextRecords, ContextSnapshot};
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
    let path = directory.join(JOURNAL_NAME);
    if let Ok(metadata) = tokio::fs::symlink_metadata(&path).await {
        ensure!(metadata.is_file(), "invalid context.sqlite journal file");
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

struct Addition {
    id: String,
    parent: Option<String>,
    digest: String,
    payload: Vec<u8>,
}

pub(super) struct Candidate<'a> {
    index: tokio::sync::MutexGuard<'a, PathIndex>,
    next: PathIndex,
    additions: Vec<Addition>,
    bytes: Arc<Vec<u8>>,
}

/// Read the published head during cold recovery or offline inspection.
/// A pre-journal JSON checkpoint can coexist with a format-5 records-only database.
pub async fn read_head(directory: &std::path::Path) -> Result<Option<Vec<u8>>> {
    let path = directory.join(JOURNAL_NAME);
    if !tokio::fs::try_exists(&path).await? {
        return Ok(None);
    }
    let db = connect(directory, SqliteFileMode::ReadOnly).await?;
    let exists = db
        .query_one_raw(Statement::from_string(
            DatabaseBackend::Sqlite,
            "SELECT 1 FROM sqlite_master WHERE type='table' AND name='checkpoint'",
        ))
        .await?
        .is_some();
    let head = if exists {
        let row = db
            .query_one_raw(Statement::from_string(
                DatabaseBackend::Sqlite,
                "SELECT head FROM checkpoint WHERE id=1",
            ))
            .await?
            .context("missing context checkpoint")?;
        let bytes: Vec<u8> = row.try_get_by_index(0)?;
        ensure!(is_head(&bytes), "invalid context.sqlite checkpoint format");
        Some(bytes)
    } else {
        // Only an uncommitted new file or a legacy records-only journal can lack a head.
        ensure!(
            tokio::fs::metadata(&path).await?.len() == 0
                || tokio::fs::try_exists(directory.join(CURRENT_FILE_NAME)).await?,
            "missing context.sqlite checkpoint"
        );
        None
    };
    db.close().await?;
    Ok(head)
}

fn append_path(
    records: &ContextRecords,
    previous: PathIndex,
    additions: &mut Vec<Addition>,
) -> Result<Option<String>> {
    let (mut leaf, start) = if records.starts_with(&previous.records) {
        (previous.leaf, previous.records.len())
    } else {
        (None, 0)
    };

    for record in records.iter().skip(start) {
        let payload = serde_json::to_vec(record)?;
        let digest = key(&payload);
        let id = node_id(leaf.as_deref(), &digest);
        additions.push(Addition {
            id: id.clone(),
            parent: leaf,
            digest,
            payload,
        });
        leaf = Some(id);
    }

    Ok(leaf)
}

async fn insert_records(tx: &sea_orm::DatabaseTransaction, additions: Vec<Addition>) -> Result<()> {
    for Addition {
        id,
        parent,
        digest,
        payload,
    } in additions
    {
        tx.execute_raw(Statement::from_sql_and_values(
            DatabaseBackend::Sqlite,
            "INSERT INTO records(digest,payload) VALUES (?,?) ON CONFLICT(digest) DO NOTHING",
            [digest.clone().into(), payload.into()],
        ))
        .await?;
        tx.execute_raw(Statement::from_sql_and_values(
            DatabaseBackend::Sqlite,
            "INSERT INTO nodes(id,parent,digest) VALUES (?,?,?) ON CONFLICT(id) DO NOTHING",
            [id.into(), parent.into(), digest.into()],
        ))
        .await?;
    }

    Ok(())
}

async fn restore_path(
    db: &DatabaseConnection,
    leaf: String,
    count: usize,
) -> Result<ContextRecords> {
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
    ensure!(rows.len() == count, "incomplete context journal");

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
    .await?
}

/// A path is meaningful only in the owning Thread's journal. Sharing a digest
/// never gives a caller authority to read another Thread's records.
#[derive(Debug, Clone, Serialize, Deserialize)]
struct ContextPath {
    revision: u64,
    leaf: String,
    count: usize,
}

impl ContextPath {
    fn retain(
        context: ContextSnapshot,
        previous: PathIndex,
        additions: &mut Vec<Addition>,
    ) -> Result<Self> {
        Ok(Self {
            revision: context.revision,
            leaf: append_path(&context.records, previous, additions)?
                .context("empty retained context")?,
            count: context.records.len(),
        })
    }

    async fn restore(&self, db: &DatabaseConnection) -> Result<ContextSnapshot> {
        Ok(ContextSnapshot {
            revision: self.revision,
            records: restore_path(db, self.leaf.clone(), self.count).await?,
        })
    }
}

/// Exact before/after paths pinned by a committed compaction, newest last.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CompactionPaths {
    before: ContextPath,
    after: ContextPath,
}

impl CurrentFile {
    /// Stage immutable nodes under the same writer lock as Current. Only the host's
    /// subsequent Current commit can make a reference to this pair active.
    pub(crate) async fn retain_compaction(
        &self,
        before: ContextSnapshot,
        after: ContextSnapshot,
    ) -> Result<CompactionPaths> {
        let index = self.index.lock().await;
        let previous = index.clone();
        let (paths, additions) = tokio::task::spawn_blocking(move || -> Result<_> {
            let mut additions = Vec::new();
            let before = ContextPath::retain(before, previous, &mut additions)?;
            let after = ContextPath::retain(after, PathIndex::default(), &mut additions)?;
            Ok((CompactionPaths { before, after }, additions))
        })
        .await??;
        let db = connect(&self.directory, SqliteFileMode::ReadWrite).await?;
        let tx = db.begin().await?;
        insert_records(&tx, additions).await?;
        tx.commit().await?;
        db.close().await?;
        Ok(paths)
    }

    pub(crate) async fn restore_compactions(
        &self,
        paths: &[CompactionPaths],
    ) -> Result<Vec<(ContextSnapshot, ContextSnapshot)>> {
        let db = connect(&self.directory, SqliteFileMode::ReadOnly).await?;
        let mut pairs = Vec::with_capacity(paths.len());
        for path in paths.iter().rev() {
            pairs.push((
                path.before.restore(&db).await?,
                path.after.restore(&db).await?,
            ));
        }
        db.close().await?;
        Ok(pairs)
    }

    pub(super) async fn prepare(&self, current: Arc<ThreadCurrent>) -> Result<Candidate<'_>> {
        let index = self.index.lock().await;
        let previous = index.clone();
        let (bytes, next, additions) = tokio::task::spawn_blocking(move || -> Result<_> {
            let mut checkpoint = Arc::unwrap_or_clone(current);
            // Display text is available to live observers only. Keep the execution
            // metadata needed to identify the process when a tool is interrupted.
            checkpoint.state.tool_previews.retain(|_, preview| {
                preview.parts.clear();
                preview.execution.is_some()
            });
            let records = std::mem::take(&mut checkpoint.state.context.records);
            let mut additions = Vec::new();
            let leaf = append_path(&records, previous, &mut additions)?;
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
        Ok(Candidate {
            index,
            next,
            additions,
            bytes: Arc::new(bytes),
        })
    }

    pub(super) async fn publish(&self, candidate: Candidate<'_>) -> Result<()> {
        let Candidate {
            mut index,
            next,
            additions,
            bytes,
        } = candidate;
        #[cfg(test)]
        if let Some(write) = &self.write {
            let write = write.clone();
            let path = self.directory.join(JOURNAL_NAME);
            tokio::task::spawn_blocking(move || write(&path, &bytes)).await??;
            return Ok(());
        }
        {
            tokio::fs::create_dir_all(&self.directory).await?;
            let db = connect(&self.directory, SqliteFileMode::Create).await?;
            let tx = db.begin().await?;
            tx.execute_unprepared("CREATE TABLE IF NOT EXISTS records (digest TEXT PRIMARY KEY, payload BLOB NOT NULL) WITHOUT ROWID").await?;
            tx.execute_unprepared("CREATE TABLE IF NOT EXISTS nodes (id TEXT PRIMARY KEY, parent TEXT REFERENCES nodes(id), digest TEXT NOT NULL REFERENCES records(digest)) WITHOUT ROWID").await?;
            tx.execute_unprepared("CREATE TABLE IF NOT EXISTS checkpoint (id INTEGER PRIMARY KEY CHECK(id=1), head BLOB NOT NULL)").await?;
            insert_records(&tx, additions).await?;
            tx.execute_raw(Statement::from_sql_and_values(DatabaseBackend::Sqlite,
                "INSERT INTO checkpoint(id,head) VALUES (1,?) ON CONFLICT(id) DO UPDATE SET head=excluded.head",
                [bytes.as_slice().into()])).await?;
            #[cfg(any(test, feature = "test-support"))]
            self.commit_hook(false, &bytes).await?;
            tx.commit().await.context(CommitUncertain)?;
            #[cfg(any(test, feature = "test-support"))]
            self.commit_hook(true, &bytes)
                .await
                .context(CommitUncertain)?;
            db.close().await.context(CommitUncertain)?;
        }
        *index = next;
        Ok(())
    }
}

#[derive(Debug, thiserror::Error)]
#[error("context.sqlite commit outcome unknown")]
pub(crate) struct CommitUncertain;

pub(super) fn is_head(bytes: &[u8]) -> bool {
    #[derive(Deserialize)]
    #[serde(rename_all = "camelCase")]
    struct Header {
        schema_version: u32,
    }
    serde_json::from_slice::<Header>(bytes).is_ok_and(|h| h.schema_version == VERSION)
}

/// Rewind an isolated, closed acceptance fixture to a previously pinned branch.
#[cfg(feature = "test-support")]
pub async fn rewind_fixture(
    directory: &std::path::Path,
    bytes: &[u8],
    thread_id: &str,
) -> Result<()> {
    restore_head(directory, bytes, thread_id).await?;
    let db = connect(directory, SqliteFileMode::ReadWrite).await?;
    let result = db
        .execute_raw(Statement::from_sql_and_values(
            DatabaseBackend::Sqlite,
            "UPDATE checkpoint SET head=? WHERE id=1",
            [bytes.into()],
        ))
        .await?;
    ensure!(result.rows_affected() == 1, "missing fixture checkpoint");
    db.close().await?;
    Ok(())
}

/// Restore the committed journal without opening History or a model.
pub async fn load_checkpoint(
    directory: &std::path::Path,
    thread_id: &str,
) -> Result<ThreadCurrent> {
    let head = read_head(directory)
        .await?
        .context("no committed context checkpoint")?;
    restore_head(directory, &head, thread_id).await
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
        head.schema_version == VERSION
            && head.checkpoint.thread_id == thread_id
            && head.checkpoint.state.context.records.is_empty(),
        "invalid context head"
    );
    ensure!(
        head.leaf.is_some() == (head.count != 0),
        "invalid context length"
    );
    if let Some(leaf) = head.leaf {
        let db = connect(directory, SqliteFileMode::ReadOnly).await?;
        head.checkpoint.state.context.records = restore_path(&db, leaf, head.count).await?;
        db.close().await?;
    }
    head.checkpoint.validate(thread_id)?;
    Ok(head.checkpoint)
}

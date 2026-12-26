//! Read-only ownership evidence from the retained Bot database, without any platform dependency.
use sea_orm::{
    ConnectionTrait, DatabaseBackend, DatabaseConnection, DbErr, QueryResult, Statement,
};

pub(crate) async fn thread_bindings(db: &DatabaseConnection) -> Result<Vec<QueryResult>, DbErr> {
    let schema = sea_orm_migration::SchemaManager::new(db);
    if !schema.has_table("thread_bindings").await? {
        return Ok(Vec::new());
    }
    db.query_all_raw(Statement::from_string(
        DatabaseBackend::Sqlite,
        "SELECT thread_id FROM thread_bindings WHERE thread_id<>''",
    ))
    .await
}

/// A no-platform product cannot publish or retire Bot directories. Check the retained
/// Bot ledgers directly using read-only SQLite, without starting registration or recovery.
pub async fn owns_thread(root: &std::path::Path, thread_id: &str) -> anyhow::Result<bool> {
    owns_any(root, &[thread_id], None).await
}

/// Match only the requested root IDs. Retained Bot bindings are immutable; no
/// reference-specific cache is needed, and each ledger is opened once per batch.
pub async fn owns_any_thread(root: &std::path::Path, ids: &[&str]) -> anyhow::Result<bool> {
    owns_any(root, ids, Some(1024)).await
}

async fn owns_any(
    root: &std::path::Path,
    ids: &[&str],
    entry_limit: Option<usize>,
) -> anyhow::Result<bool> {
    use pl_studio_storage::sqlite_file::{SqliteFileMode, sqlite_file_options};
    if ids.is_empty() {
        return Ok(false);
    }
    anyhow::ensure!(ids.len() <= 64, "too many legacy ownership lookups");
    let parameters = vec!["?"; ids.len()].join(",");
    let sql = format!("SELECT 1 FROM thread_bindings WHERE thread_id IN ({parameters}) LIMIT 1");
    let mut entries = match tokio::fs::read_dir(root).await {
        Ok(entries) => entries,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(false),
        Err(error) => return Err(error.into()),
    };
    let mut inspected = 0;
    while let Some(entry) = entries.next_entry().await? {
        inspected += 1;
        anyhow::ensure!(
            entry_limit.is_none_or(|limit| inspected <= limit),
            "legacy ownership lookup exceeds its directory budget"
        );
        if !entry.file_type().await?.is_dir()
            || !entry
                .file_name()
                .to_str()
                .is_some_and(pl_studio_protocol::is_bot_id)
        {
            continue;
        }
        let path = entry.path().join("state.sqlite");
        if !tokio::fs::try_exists(&path).await? {
            continue;
        }
        let options =
            sqlite_file_options(&path, SqliteFileMode::ReadOnly, |options| options).await?;
        let db = sea_orm::Database::connect(options).await?;
        let matched = async {
            if !sea_orm_migration::SchemaManager::new(&db)
                .has_table("thread_bindings")
                .await?
            {
                return Ok::<_, DbErr>(false);
            }
            Ok(db
                .query_one_raw(Statement::from_sql_and_values(
                    DatabaseBackend::Sqlite,
                    &sql,
                    ids.iter().copied().map(sea_orm::Value::from),
                ))
                .await?
                .is_some())
        }
        .await;
        let closed = db.close().await;
        closed?;
        if matched? {
            return Ok(true);
        }
    }
    Ok(false)
}

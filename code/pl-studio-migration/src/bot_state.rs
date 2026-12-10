//! Read-only decoder for the retained bot SQLite ledger.
use anyhow::{Result, ensure};
use pl_studio_connectors::state_file::{LegacyStateRows, ObservedDirect, PairingRow};
use pl_studio_connectors::{
    bot_store::LegacyState,
    platforms::feishu::protocol::error::FeishuError,
    send_ledger::{storage_error as storage, stored_text},
};
use pl_studio_storage::sqlite_file::{SqliteFileMode, sqlite_file_options};
use sea_orm::{ConnectionTrait, Database, DatabaseBackend, Statement, TransactionTrait};
use std::{
    collections::{BTreeMap, BTreeSet},
    future::Future,
    path::Path,
    pin::Pin,
};

pub fn load_state(
    path: &Path,
) -> Pin<Box<dyn Future<Output = Result<LegacyStateRows>> + Send + '_>> {
    Box::pin(async move {
        let options =
            sqlite_file_options(path, SqliteFileMode::ReadOnly, |options| options).await?;
        let db = Database::connect(options).await?;
        let result = async {
            let transaction = db.begin().await?;
            let tables = transaction.query_all_raw(sql(
                "SELECT name FROM sqlite_schema WHERE type='table' AND name IN ('pairing_requests','observed_directs')",
            )).await?;
            let mut pairings = BTreeMap::new();
            let mut directs = BTreeMap::new();
            for table in tables {
                match table.try_get::<String>("", "name")?.as_str() {
                    "pairing_requests" => {
                        for row in transaction.query_all_raw(sql(
                            "SELECT request_id, open_id, display_name, created_at FROM pairing_requests",
                        )).await? {
                            let pairing = PairingRow {
                                request_id: row.try_get("", "request_id")?,
                                open_id: row.try_get("", "open_id")?,
                                display_name: nonempty(row.try_get("", "display_name")?),
                                created_at: row.try_get("", "created_at")?,
                            };
                            ensure!(pairings.insert(pairing.open_id.clone(), pairing).is_none(),
                                "duplicate open ID in legacy pairing requests");
                        }
                    }
                    "observed_directs" => {
                        for row in transaction.query_all_raw(sql(
                            "SELECT chat_id, open_id, name, last_observed_at FROM observed_directs",
                        )).await? {
                            let direct = ObservedDirect {
                                chat_id: row.try_get("", "chat_id")?,
                                open_id: nonempty(row.try_get("", "open_id")?),
                                name: nonempty(row.try_get("", "name")?),
                                last_observed_at: row.try_get("", "last_observed_at")?,
                            };
                            directs.insert(direct.chat_id.clone(), direct);
                        }
                    }
                    _ => unreachable!("query restricts table names"),
                }
            }
            transaction.commit().await?;
            Ok((pairings, directs))
        }.await;
        let closed = db.close().await;
        let state = result?;
        closed?;
        Ok(state)
    })
}

fn sql(statement: &str) -> Statement {
    Statement::from_string(DatabaseBackend::Sqlite, statement)
}

fn nonempty(value: String) -> Option<String> {
    (!value.is_empty()).then_some(value)
}

pub fn load_ledger(
    path: &Path,
) -> Pin<Box<dyn Future<Output = Result<Option<LegacyState>, FeishuError>> + Send + '_>> {
    Box::pin(async move {
        if !tokio::fs::try_exists(path).await.map_err(storage)? {
            return Ok(None);
        }
        let options = sqlite_file_options(path, SqliteFileMode::ReadOnly, |options| options)
            .await
            .map_err(storage)?;
        let db = Database::connect(options).await.map_err(storage)?;
        let schema = sea_orm_migration::SchemaManager::new(&db);
        let mut thread_ids = BTreeSet::new();
        if schema.has_table("thread_bindings").await.map_err(storage)? {
            for row in db
                .query_all_raw(sql(
                    "SELECT thread_id FROM thread_bindings WHERE thread_id<>''",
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
        Ok(Some(LegacyState::new(
            db,
            thread_ids,
            sends,
            send_has_segments,
        )))
    })
}

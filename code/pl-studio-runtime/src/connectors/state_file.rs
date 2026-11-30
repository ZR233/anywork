//! Authoritative connector-local state and read-only import from the old bot ledger.

use anyhow::{Context, Result, ensure};
use sea_orm::{ConnectionTrait, Database, DatabaseBackend, Statement};
use serde::{Deserialize, Serialize};
use std::{
    collections::{BTreeMap, VecDeque},
    io::ErrorKind,
    path::PathBuf,
    sync::Arc,
};
use tokio::sync::Mutex;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct ObservedDirect {
    pub(crate) chat_id: String,
    pub(crate) open_id: Option<String>,
    pub(crate) name: Option<String>,
    pub(crate) last_observed_at: i64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct PairingRow {
    pub(crate) request_id: String,
    pub(crate) open_id: String,
    pub(crate) display_name: Option<String>,
    pub(crate) created_at: i64,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct RuntimeState {
    pub(crate) pairing_requests: BTreeMap<String, PairingRow>,
    pub(crate) observed_directs: BTreeMap<String, ObservedDirect>,
    pub(crate) active_sessions: BTreeMap<String, String>,
    #[serde(default)]
    pub(crate) recent_resets: VecDeque<String>,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Document {
    version: u32,
    state: RuntimeState,
}

#[derive(Clone)]
pub(crate) struct RuntimeStateFile {
    path: PathBuf,
    legacy_path: PathBuf,
    // One managed connector owns the path. Clones use the same transaction boundary.
    gate: Arc<Mutex<()>>,
}

impl RuntimeStateFile {
    pub(crate) fn new(legacy_path: PathBuf) -> Self {
        Self {
            path: legacy_path.with_file_name("runtime-state.json"),
            legacy_path,
            gate: Arc::new(Mutex::new(())),
        }
    }

    /// A dropped waiter cannot release the gate while an atomic replacement is in progress.
    pub(crate) async fn update<T>(
        &self,
        update: impl FnOnce(&mut RuntimeState) -> Result<T>,
    ) -> Result<T> {
        let gate = self.gate.clone().lock_owned().await;
        let (mut state, migrated) = self.load().await?;
        let previous = state.clone();
        let result = update(&mut state)?;
        if migrated || state != previous {
            let bytes = serde_json::to_vec(&Document { version: 1, state })?;
            let path = self.path.clone();
            tokio::task::spawn_blocking(move || {
                let _gate = gate;
                pl_tool::workspace::write_file_atomically(&path, &bytes)
            })
            .await
            .context("join connector state write")??;
        }
        Ok(result)
    }

    async fn load(&self) -> Result<(RuntimeState, bool)> {
        match tokio::fs::read(&self.path).await {
            Ok(bytes) => {
                let document: Document = serde_json::from_slice(&bytes)?;
                ensure!(
                    document.version == 1,
                    "unsupported connector runtime state version"
                );
                return Ok((document.state, false));
            }
            Err(error) if error.kind() == ErrorKind::NotFound => {}
            Err(error) => return Err(error.into()),
        }
        if !tokio::fs::try_exists(&self.legacy_path).await? {
            return Ok((RuntimeState::default(), false));
        }
        Ok((self.import_legacy().await?, true))
    }

    async fn import_legacy(&self) -> Result<RuntimeState> {
        use crate::studio::paths::{SqliteFileMode, sqlite_file_options};

        let options = sqlite_file_options(&self.legacy_path, SqliteFileMode::ReadOnly, |options| {
            options
        })
        .await?;
        let db = Database::connect(options).await?;
        let result = async {
            let transaction = db.begin().await?;
            let tables = transaction.query_all_raw(sql(
                "SELECT name FROM sqlite_schema WHERE type='table' AND name IN ('pairing_requests','observed_directs')",
            )).await?;
            let mut state = RuntimeState::default();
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
                            ensure!(state.pairing_requests.insert(pairing.open_id.clone(), pairing).is_none(),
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
                            state.observed_directs.insert(direct.chat_id.clone(), direct);
                        }
                    }
                    _ => unreachable!("query restricts table names"),
                }
            }
            transaction.commit().await?;
            Ok(state)
        }.await;
        let closed = db.close().await;
        let state = result?;
        closed?;
        Ok(state)
    }
}

use sea_orm::TransactionTrait;

fn sql(statement: &str) -> Statement {
    Statement::from_string(DatabaseBackend::Sqlite, statement)
}

fn nonempty(value: String) -> Option<String> {
    (!value.is_empty()).then_some(value)
}

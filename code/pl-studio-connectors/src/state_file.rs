//! Authoritative connector-local state; the host injects the retained legacy decoder.

use crate::platforms::feishu::protocol::error::{FeishuError, FeishuErrorKind};
use crate::send_ledger::storage_error as storage;
use crate::unix_seconds;
use anyhow::{Context, Result, ensure};
use serde::{Deserialize, Serialize};
use std::{
    collections::{BTreeMap, VecDeque},
    future::Future,
    io::ErrorKind,
    path::{Path, PathBuf},
    pin::Pin,
    sync::Arc,
};
use tokio::sync::Mutex;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ObservedDirect {
    pub chat_id: String,
    pub open_id: Option<String>,
    pub name: Option<String>,
    pub last_observed_at: i64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PairingRow {
    pub request_id: String,
    pub open_id: String,
    pub display_name: Option<String>,
    pub created_at: i64,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct RuntimeState {
    pairing_requests: BTreeMap<String, PairingRow>,
    observed_directs: BTreeMap<String, ObservedDirect>,
    active_sessions: BTreeMap<String, String>,
    #[serde(default)]
    recent_resets: VecDeque<String>,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Document {
    version: u32,
    state: RuntimeState,
}

/// The old tables are decoded by the migration boundary, not by the current state store.
pub type LegacyStateRows = (
    BTreeMap<String, PairingRow>,
    BTreeMap<String, ObservedDirect>,
);
pub type LegacyStateLoader =
    fn(&Path) -> Pin<Box<dyn Future<Output = Result<LegacyStateRows>> + Send + '_>>;

#[derive(Clone)]
pub struct RuntimeStateFile {
    path: PathBuf,
    legacy_path: PathBuf,
    import_legacy: LegacyStateLoader,
    // One managed connector owns the path. Clones use the same transaction boundary.
    gate: Arc<Mutex<()>>,
}

impl RuntimeStateFile {
    pub fn new(legacy_path: PathBuf, import_legacy: LegacyStateLoader) -> Self {
        Self {
            path: legacy_path.with_file_name("runtime-state.json"),
            legacy_path,
            import_legacy,
            gate: Arc::new(Mutex::new(())),
        }
    }

    /// A dropped waiter cannot release the gate while an atomic replacement is in progress.
    async fn update<T>(&self, update: impl FnOnce(&mut RuntimeState) -> Result<T>) -> Result<T> {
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
        let (pairing_requests, observed_directs) = (self.import_legacy)(&self.legacy_path).await?;
        Ok((
            RuntimeState {
                pairing_requests,
                observed_directs,
                ..RuntimeState::default()
            },
            true,
        ))
    }
}

const PAIRING_LIMIT: usize = 32;
const PAIRING_TTL_SECONDS: i64 = 7 * 24 * 60 * 60;

impl RuntimeStateFile {
    pub async fn observe_direct(
        &self,
        chat_id: &str,
        open_id: Option<&str>,
        name: Option<&str>,
    ) -> Result<(), FeishuError> {
        self.update(|state| {
            let old_name = state
                .observed_directs
                .get(chat_id)
                .and_then(|direct| direct.name.clone());
            state.observed_directs.insert(
                chat_id.to_owned(),
                ObservedDirect {
                    chat_id: chat_id.to_owned(),
                    open_id: open_id.filter(|id| !id.is_empty()).map(str::to_owned),
                    name: name
                        .filter(|name| !name.is_empty())
                        .map(str::to_owned)
                        .or(old_name),
                    last_observed_at: unix_seconds(),
                },
            );
            Ok(())
        })
        .await
        .map_err(storage)
    }

    pub async fn last_observed_at(&self) -> Result<Option<i64>, FeishuError> {
        self.update(|state| {
            Ok(state
                .observed_directs
                .values()
                .map(|direct| direct.last_observed_at)
                .max())
        })
        .await
        .map_err(storage)
    }

    pub async fn has_app_identity(&self) -> Result<bool, FeishuError> {
        self.update(|state| {
            Ok(!state.active_sessions.is_empty()
                || !state.observed_directs.is_empty()
                || !state.pairing_requests.is_empty())
        })
        .await
        .map_err(storage)
    }

    pub async fn has_reset(&self, id: &str) -> Result<bool> {
        self.update(|state| Ok(state.recent_resets.iter().any(|saved| saved == id)))
            .await
    }

    pub async fn reset_session(
        &self,
        chat: String,
        operation: String,
        allocate: impl FnOnce() -> String,
    ) -> Result<()> {
        self.update(|state| {
            state.active_sessions.insert(chat, allocate());
            state.recent_resets.push_back(operation);
            if state.recent_resets.len() > 128 {
                state.recent_resets.pop_front();
            }
            Ok(())
        })
        .await
    }

    pub async fn active_session(
        &self,
        chat: String,
        allocate: impl FnOnce() -> String,
    ) -> Result<String> {
        self.update(|state| {
            Ok(state
                .active_sessions
                .entry(chat)
                .or_insert_with(allocate)
                .clone())
        })
        .await
    }

    pub async fn list_observed_directs(&self) -> Result<Vec<ObservedDirect>, FeishuError> {
        self.update(|state| {
            let mut directs = state.observed_directs.values().cloned().collect::<Vec<_>>();
            directs.sort_by_key(|direct| std::cmp::Reverse(direct.last_observed_at));
            Ok(directs)
        })
        .await
        .map_err(storage)
    }

    pub async fn record_pairing(
        &self,
        request_id: &str,
        open_id: &str,
        display_name: Option<&str>,
    ) -> Result<(), FeishuError> {
        let admitted = self
            .update(|state| {
                let now = unix_seconds();
                prune_pairings(&mut state.pairing_requests, now);
                let display_name = display_name
                    .filter(|name| !name.is_empty())
                    .map(str::to_owned);
                if let Some(pairing) = state.pairing_requests.get_mut(open_id) {
                    pairing.display_name = display_name;
                    pairing.created_at = now;
                    return Ok(true);
                }
                if state.pairing_requests.len() >= PAIRING_LIMIT {
                    return Ok(false);
                }
                anyhow::ensure!(
                    !state
                        .pairing_requests
                        .values()
                        .any(|row| row.request_id == request_id),
                    "duplicate pairing request ID"
                );
                state.pairing_requests.insert(
                    open_id.to_owned(),
                    PairingRow {
                        request_id: request_id.to_owned(),
                        open_id: open_id.to_owned(),
                        display_name,
                        created_at: now,
                    },
                );
                Ok(true)
            })
            .await
            .map_err(storage)?;
        if admitted {
            Ok(())
        } else {
            Err(FeishuError::new(
                FeishuErrorKind::Unavailable,
                "pairing request budget is full",
                true,
                None,
            ))
        }
    }

    pub async fn list_pairings(&self) -> Result<Vec<PairingRow>, FeishuError> {
        self.update(|state| {
            prune_pairings(&mut state.pairing_requests, unix_seconds());
            let mut pairings = state.pairing_requests.values().cloned().collect::<Vec<_>>();
            pairings.sort_by_key(|pairing| std::cmp::Reverse(pairing.created_at));
            pairings.truncate(PAIRING_LIMIT);
            Ok(pairings)
        })
        .await
        .map_err(storage)
    }

    pub async fn clear_pairing(&self, open_id: &str) -> Result<(), FeishuError> {
        self.update(|state| {
            state.pairing_requests.remove(open_id);
            Ok(())
        })
        .await
        .map_err(storage)
    }
}

fn prune_pairings(pairings: &mut std::collections::BTreeMap<String, PairingRow>, now: i64) {
    let cutoff = now.saturating_sub(PAIRING_TTL_SECONDS);
    pairings.retain(|_, row| row.created_at >= cutoff);
}

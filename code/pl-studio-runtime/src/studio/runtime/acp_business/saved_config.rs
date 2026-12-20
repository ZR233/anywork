//! Persisted generic dynamic ACP session configuration intent (`DesiredConfig`) so
//! Load/Resume/Recover and same-account child activation can replay peer-declared options
//! without hardcoded option semantics, serialized per thread with Windows-safe atomic writes.

use std::collections::HashMap;
use std::fs;
use std::io::ErrorKind;
use std::sync::{Arc, Weak};

use anyhow::{Context, Result, ensure};
use pl_acp::session::schema::{SessionConfigId, SessionConfigOptionValue, SessionModeId};
use serde::{Deserialize, Serialize};
use tokio::sync::Mutex;

use crate::studio::runtime::state_cell::StateCell;
use crate::studio::{DraftAcpSelection, paths::StudioPaths};

const SCHEMA_VERSION: u32 = 1;

/// Durable user/inherited desired ACP session configuration intent.
///
/// Kept strictly separate from peer-observed snapshots (`ObservedConfig`): transient peer
/// option incompatibilities during replay never erase persisted desired intent.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(super) struct SavedAcpSessionConfig {
    pub(super) schema_version: u32,
    pub(super) account_id: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub(super) selections: Vec<DraftAcpSelection>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(super) legacy_mode: Option<SessionModeId>,
}

impl SavedAcpSessionConfig {
    pub(super) fn is_empty(&self) -> bool {
        self.selections.is_empty() && self.legacy_mode.is_none()
    }
}

/// Per-thread serialized coordinator for `SavedAcpSessionConfig` disk operations.
///
/// Uses `Weak` lock entries so deleted or idle threads leave no lingering memory entries.
#[derive(Clone)]
pub(super) struct AcpConfigStore {
    locks: Arc<StateCell<HashMap<String, Weak<Mutex<()>>>>>,
}

impl AcpConfigStore {
    pub(super) fn new() -> Self {
        Self {
            locks: Arc::new(StateCell::new(HashMap::new())),
        }
    }

    fn thread_lock(&self, thread_id: &str) -> Arc<Mutex<()>> {
        let mut locks = self.locks.lock();
        locks.retain(|_, weak| weak.strong_count() > 0);
        if let Some(existing) = locks.get(thread_id).and_then(Weak::upgrade) {
            return existing;
        }
        let lock = Arc::new(Mutex::new(()));
        locks.insert(thread_id.to_owned(), Arc::downgrade(&lock));
        lock
    }

    pub(super) async fn load(
        &self,
        paths: StudioPaths,
        thread_id: String,
    ) -> Result<Option<SavedAcpSessionConfig>> {
        let lock = self.thread_lock(&thread_id);
        let _guard = lock.lock().await;
        tokio::task::spawn_blocking(move || load(&paths, &thread_id))
            .await
            .context("join ACP session config load")?
    }

    pub(super) async fn record_initial(
        &self,
        paths: StudioPaths,
        thread_id: String,
        account_id: String,
        selections: Vec<DraftAcpSelection>,
        legacy_mode: Option<SessionModeId>,
    ) -> Result<()> {
        let lock = self.thread_lock(&thread_id);
        let _guard = lock.lock().await;
        tokio::task::spawn_blocking(move || {
            record_initial(&paths, &thread_id, &account_id, &selections, legacy_mode)
        })
        .await
        .context("join ACP initial session config save")?
    }

    pub(super) async fn record_selection(
        &self,
        paths: StudioPaths,
        thread_id: String,
        account_id: String,
        id: SessionConfigId,
        value: SessionConfigOptionValue,
    ) -> Result<()> {
        let lock = self.thread_lock(&thread_id);
        let _guard = lock.lock().await;
        tokio::task::spawn_blocking(move || {
            record_selection(&paths, &thread_id, &account_id, id, value)
        })
        .await
        .context("join ACP session config selection save")?
    }

    pub(super) async fn record_legacy_mode(
        &self,
        paths: StudioPaths,
        thread_id: String,
        account_id: String,
        mode: SessionModeId,
    ) -> Result<()> {
        let lock = self.thread_lock(&thread_id);
        let _guard = lock.lock().await;
        tokio::task::spawn_blocking(move || {
            record_legacy_mode(&paths, &thread_id, &account_id, mode)
        })
        .await
        .context("join ACP session legacy mode save")?
    }
}

pub(super) fn load(paths: &StudioPaths, thread_id: &str) -> Result<Option<SavedAcpSessionConfig>> {
    let path = paths.acp_session_config_file(thread_id)?;
    let content = match fs::read_to_string(&path) {
        Ok(content) => content,
        Err(error) if error.kind() == ErrorKind::NotFound => return Ok(None),
        Err(error) => {
            return Err(error)
                .with_context(|| format!("read ACP session config {}", path.display()));
        }
    };
    let config: SavedAcpSessionConfig = serde_json::from_str(&content)
        .with_context(|| format!("parse ACP session config {}", path.display()))?;
    ensure!(
        config.schema_version == SCHEMA_VERSION,
        "unsupported ACP session config schema version {} in {}",
        config.schema_version,
        path.display()
    );
    Ok(Some(config))
}

pub(super) fn save(
    paths: &StudioPaths,
    thread_id: &str,
    config: &SavedAcpSessionConfig,
) -> Result<()> {
    let path = paths.acp_session_config_file(thread_id)?;
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).context("create acp-session-config dir")?;
    }
    pl_tool::workspace::path_safety::validate_path_for_write(paths.home(), &path)?;
    let body = serde_json::to_vec(config).context("serialize ACP session config")?;
    pl_tool::workspace::write_file_atomically_in_existing_directory(&path, &body)
        .with_context(|| format!("commit ACP session config {}", path.display()))?;
    Ok(())
}

pub(in crate::studio::runtime) fn delete(paths: &StudioPaths, thread_id: &str) -> Result<()> {
    let path = paths.acp_session_config_file(thread_id)?;
    pl_tool::workspace::path_safety::validate_path_for_write(paths.home(), &path)?;
    match fs::remove_file(&path) {
        Ok(()) => Ok(()),
        Err(error) if error.kind() == ErrorKind::NotFound => Ok(()),
        Err(error) => {
            Err(error).with_context(|| format!("remove ACP session config {}", path.display()))
        }
    }
}

pub(super) fn record_initial(
    paths: &StudioPaths,
    thread_id: &str,
    account_id: &str,
    selections: &[DraftAcpSelection],
    legacy_mode: Option<SessionModeId>,
) -> Result<()> {
    let mut config = SavedAcpSessionConfig {
        schema_version: SCHEMA_VERSION,
        account_id: account_id.to_owned(),
        selections: selections.to_vec(),
        legacy_mode,
    };
    if config.is_empty() {
        return Ok(());
    }
    dedup_selections(&mut config.selections);
    save(paths, thread_id, &config)
}

pub(super) fn record_selection(
    paths: &StudioPaths,
    thread_id: &str,
    account_id: &str,
    id: SessionConfigId,
    value: SessionConfigOptionValue,
) -> Result<()> {
    let mut config = match load(paths, thread_id) {
        Ok(Some(existing)) if existing.account_id == account_id => existing,
        Ok(_) => SavedAcpSessionConfig {
            schema_version: SCHEMA_VERSION,
            account_id: account_id.to_owned(),
            selections: Vec::new(),
            legacy_mode: None,
        },
        Err(error) => return Err(error),
    };
    if let Some(existing) = config.selections.iter_mut().find(|item| item.id == id) {
        existing.value = value;
    } else {
        config.selections.push(DraftAcpSelection { id, value });
    }
    save(paths, thread_id, &config)
}

pub(super) fn record_legacy_mode(
    paths: &StudioPaths,
    thread_id: &str,
    account_id: &str,
    mode: SessionModeId,
) -> Result<()> {
    let mut config = match load(paths, thread_id) {
        Ok(Some(existing)) if existing.account_id == account_id => existing,
        Ok(_) => SavedAcpSessionConfig {
            schema_version: SCHEMA_VERSION,
            account_id: account_id.to_owned(),
            selections: Vec::new(),
            legacy_mode: None,
        },
        Err(error) => return Err(error),
    };
    config.legacy_mode = Some(mode);
    save(paths, thread_id, &config)
}

fn dedup_selections(selections: &mut Vec<DraftAcpSelection>) {
    let mut deduped: Vec<DraftAcpSelection> = Vec::with_capacity(selections.len());
    for item in selections.drain(..) {
        if let Some(existing) = deduped.iter_mut().find(|entry| entry.id == item.id) {
            existing.value = item.value;
        } else {
            deduped.push(item);
        }
    }
    *selections = deduped;
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn saved_config_persists_dedups_deletes_and_surfaces_corruption() {
        let dir = tempfile::tempdir().unwrap();
        let paths = StudioPaths::from_home(dir.path().to_path_buf());
        let thread_id = "thread-acp-1";

        assert_eq!(load(&paths, thread_id).unwrap(), None);

        record_initial(
            &paths,
            thread_id,
            "peer-1",
            &[
                DraftAcpSelection {
                    id: SessionConfigId::new("workflow"),
                    value: SessionConfigOptionValue::value_id("plan"),
                },
                DraftAcpSelection {
                    id: SessionConfigId::new("workflow"),
                    value: SessionConfigOptionValue::value_id("execute"),
                },
                DraftAcpSelection {
                    id: SessionConfigId::new("verbose"),
                    value: SessionConfigOptionValue::boolean(true),
                },
            ],
            None,
        )
        .unwrap();

        let loaded = load(&paths, thread_id).unwrap().expect("saved config");
        assert_eq!(loaded.account_id, "peer-1");
        assert_eq!(loaded.selections.len(), 2);
        assert_eq!(loaded.selections[0].id.0.as_ref(), "workflow");
        assert_eq!(
            loaded.selections[0].value,
            SessionConfigOptionValue::value_id("execute")
        );
        assert_eq!(loaded.selections[1].id.0.as_ref(), "verbose");
        assert_eq!(
            loaded.selections[1].value,
            SessionConfigOptionValue::boolean(true)
        );

        record_selection(
            &paths,
            thread_id,
            "peer-1",
            SessionConfigId::new("model"),
            SessionConfigOptionValue::value_id("model-x"),
        )
        .unwrap();
        let loaded = load(&paths, thread_id).unwrap().expect("updated config");
        assert_eq!(loaded.selections.len(), 3);

        // Switching to a different account replaces stale selections from the old account.
        record_legacy_mode(
            &paths,
            thread_id,
            "other-account",
            SessionModeId::new("plan-flow"),
        )
        .unwrap();
        let loaded = load(&paths, thread_id)
            .unwrap()
            .expect("account-switched config");
        assert_eq!(loaded.account_id, "other-account");
        assert!(loaded.selections.is_empty());
        assert_eq!(loaded.legacy_mode, Some(SessionModeId::new("plan-flow")));

        // Corrupt JSON surfaces an explicit error instead of silently returning None.
        let path = paths.acp_session_config_file(thread_id).unwrap();
        fs::write(&path, b"{not valid json").unwrap();
        assert!(load(&paths, thread_id).is_err());

        // Delete cleans up the persisted file cleanly and is idempotent.
        delete(&paths, thread_id).unwrap();
        assert_eq!(load(&paths, thread_id).unwrap(), None);
        delete(&paths, thread_id).unwrap();
    }

    #[tokio::test]
    async fn concurrent_selection_updates_do_not_lose_writes() {
        let dir = tempfile::tempdir().unwrap();
        let paths = StudioPaths::from_home(dir.path().to_path_buf());
        let store = AcpConfigStore::new();
        let thread_id = "thread-concurrent-config";

        let mut tasks = Vec::new();
        for index in 0..16 {
            let store = store.clone();
            let paths = paths.clone();
            tasks.push(tokio::spawn(async move {
                store
                    .record_selection(
                        paths,
                        thread_id.to_owned(),
                        "peer-1".to_owned(),
                        SessionConfigId::new(format!("opt-{index}")),
                        SessionConfigOptionValue::value_id(format!("val-{index}")),
                    )
                    .await
            }));
        }
        for task in tasks {
            task.await.unwrap().unwrap();
        }

        let loaded = store
            .load(paths, thread_id.to_owned())
            .await
            .unwrap()
            .expect("saved config");
        assert_eq!(loaded.selections.len(), 16);
        for index in 0..16 {
            let expected_id = format!("opt-{index}");
            let expected_val = SessionConfigOptionValue::value_id(format!("val-{index}"));
            assert!(
                loaded
                    .selections
                    .iter()
                    .any(|item| item.id.0.as_ref() == expected_id && item.value == expected_val),
                "missing concurrently saved option {expected_id}"
            );
        }
    }
}

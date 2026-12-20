//! Persisted generic dynamic ACP session configuration intent so Load/Resume/Recover and
//! same-account child activation can replay peer-declared options without any hardcoded option semantics.

use std::fs;

use anyhow::{Context, Result};
use pl_acp::session::schema::{SessionConfigId, SessionConfigOptionValue, SessionModeId};
use serde::{Deserialize, Serialize};

use crate::studio::{DraftAcpSelection, paths::StudioPaths};

const SCHEMA_VERSION: u32 = 1;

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

pub(super) fn load(paths: &StudioPaths, thread_id: &str) -> Option<SavedAcpSessionConfig> {
    let path = paths.acp_session_config_file(thread_id).ok()?;
    let content = fs::read_to_string(&path).ok()?;
    let config: SavedAcpSessionConfig = serde_json::from_str(&content).ok()?;
    (config.schema_version == SCHEMA_VERSION).then_some(config)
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
    let tmp = path.with_extension(format!("json.tmp.{}", uuid::Uuid::new_v4()));
    fs::write(&tmp, body).context("write temp ACP session config")?;
    if let Err(error) = fs::rename(&tmp, &path) {
        let _ = fs::remove_file(&tmp);
        return Err(error).context("commit ACP session config");
    }
    Ok(())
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
    let mut config = load(paths, thread_id)
        .filter(|existing| existing.account_id == account_id)
        .unwrap_or_else(|| SavedAcpSessionConfig {
            schema_version: SCHEMA_VERSION,
            account_id: account_id.to_owned(),
            selections: Vec::new(),
            legacy_mode: None,
        });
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
    let mut config = load(paths, thread_id)
        .filter(|existing| existing.account_id == account_id)
        .unwrap_or_else(|| SavedAcpSessionConfig {
            schema_version: SCHEMA_VERSION,
            account_id: account_id.to_owned(),
            selections: Vec::new(),
            legacy_mode: None,
        });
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
    fn saved_config_persists_dedups_and_isolates_by_account() {
        let dir = tempfile::tempdir().unwrap();
        let paths = StudioPaths::from_home(dir.path().to_path_buf());
        let thread_id = "thread-acp-1";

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

        let loaded = load(&paths, thread_id).expect("saved config");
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
        let loaded = load(&paths, thread_id).expect("updated config");
        assert_eq!(loaded.selections.len(), 3);

        // Switching to a different account replaces stale selections from the old account.
        record_legacy_mode(
            &paths,
            thread_id,
            "other-account",
            SessionModeId::new("plan-flow"),
        )
        .unwrap();
        let loaded = load(&paths, thread_id).expect("account-switched config");
        assert_eq!(loaded.account_id, "other-account");
        assert!(loaded.selections.is_empty());
        assert_eq!(loaded.legacy_mode, Some(SessionModeId::new("plan-flow")));
    }
}

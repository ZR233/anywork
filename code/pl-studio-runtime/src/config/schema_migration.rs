//! 配置 schema 迁移的可恢复操作。
//!
//! 中断后必须先接续同一操作：磁盘文件既不是原件也不是候选说明被外部改写，此时明确报错而
//! 不覆盖；只要仍是原件就继续替换，已是候选则跳过。全部资源确认到达候选后才清理操作目录。
//! 迁移失败保留原件、原件副本和操作记录，重新启动可继续，不通过重置或默认值绕过。

use std::fs;
use std::path::{Path, PathBuf};

use serde::Serialize;
use sha2::{Digest, Sha256};

use super::credential::CredentialStore;
use super::{ConfigPaths, StudioConfig, validate_user_agent_profile_id};
use crate::{PureError, Result};

mod resources;

pub(super) fn resume_for_startup(
    paths: &ConfigPaths,
    credentials: &dyn CredentialStore,
    agents: &dyn crate::config::AgentDefinitionCatalog,
) -> anyhow::Result<()> {
    let journal_path = operation_dir(paths).join(JOURNAL_FILE_NAME);
    let bytes = match fs::read(&journal_path) {
        Ok(bytes) => bytes,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        Err(error) => return Err(error.into()),
    };
    #[derive(serde::Deserialize)]
    struct Header {
        version: u32,
    }
    let header: Header = serde_json::from_slice(&bytes)?;
    anyhow::ensure!(
        header.version == resources::VERSION,
        "unsupported configuration migration journal version"
    );
    resources::resume(paths, credentials, &bytes, agents)?;
    Ok(())
}

pub(super) fn prepare_for_startup(
    paths: &ConfigPaths,
    credentials: &dyn CredentialStore,
    original: Option<&[u8]>,
    write: ResourceWriter<'_>,
    agents: &dyn crate::config::AgentDefinitionCatalog,
) -> anyhow::Result<StudioConfig> {
    resources::prepare(paths, credentials, original, write, agents)
}

use pl_studio_config::store::{
    SCHEMA_MIGRATION_DIR as JOURNAL_DIR_NAME, SCHEMA_MIGRATION_JOURNAL as JOURNAL_FILE_NAME,
};
const ORIGINAL_DIR_NAME: &str = "original";
const CANDIDATE_DIR_NAME: &str = "candidate";

struct ResourcePlan {
    relative_path: String,
    original: Vec<u8>,
    candidate: Vec<u8>,
}

impl ResourcePlan {
    fn original_hash(&self) -> String {
        digest(&self.original)
    }

    fn candidate_hash(&self) -> String {
        digest(&self.candidate)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
enum MigrationPhase {
    Prepared,
    Credentials,
    Committing,
}

type ResourceWriter<'a> = &'a dyn Fn(&Path, &[u8]) -> Result<()>;

fn atomic_write(path: &Path, content: &[u8]) -> Result<()> {
    pl_tool::workspace::write_file_atomically(path, content).map_err(Into::into)
}

/// 迁移 journal 中用户 Profile 资源的唯一合法形状：`agents/<profile_id>.toml`。
fn validate_profile_resource_path(
    relative_path: &str,
    agents: &dyn crate::config::AgentDefinitionCatalog,
) -> Result<()> {
    let rejected = || {
        PureError::ConfigError(format!(
            "Studio config migration resource `{relative_path}` is not a user Agent Profile; existing files preserved"
        ))
    };
    let Some(rest) = relative_path.strip_prefix("agents/") else {
        return Err(rejected());
    };
    let Some(profile_id) = rest.strip_suffix(".toml") else {
        return Err(rejected());
    };
    if profile_id.is_empty() || profile_id.contains('/') || profile_id.contains('\\') {
        return Err(rejected());
    }
    validate_user_agent_profile_id(profile_id, agents).map_err(|_| rejected())?;
    Ok(())
}

fn write_protected(
    directory: &Path,
    kind: &str,
    plan: &ResourcePlan,
    content: &[u8],
) -> Result<()> {
    let path = directory.join(kind).join(&plan.relative_path);
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)?;
    }
    fs::write(&path, content)?;
    Ok(())
}

fn operation_dir(paths: &ConfigPaths) -> PathBuf {
    paths.config_dir().join(JOURNAL_DIR_NAME)
}

fn config_resource_path(paths: &ConfigPaths, relative_path: &str) -> PathBuf {
    if relative_path == super::STUDIO_CONFIG_FILE_NAME {
        return paths.config_file().to_path_buf();
    }
    paths.config_dir().join(relative_path)
}

fn digest(content: &[u8]) -> String {
    hex::encode(Sha256::digest(content))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::STUDIO_CONFIG_SCHEMA_VERSION;

    fn make_fixture(config: &str) -> (tempfile::TempDir, crate::config::ConfigStore) {
        let directory = tempfile::tempdir().expect("isolated config directory");
        let paths = ConfigPaths::from_config_dir(directory.path());
        fs::create_dir_all(paths.config_dir()).unwrap();
        fs::write(paths.config_file(), config).unwrap();
        let store =
            crate::config::ConfigStore::new(paths, crate::config::test_config_environment());
        (directory, store)
    }

    fn config_backups(paths: &ConfigPaths) -> Vec<std::path::PathBuf> {
        let prefix = format!("{}.migrated.", super::super::STUDIO_CONFIG_FILE_NAME);
        let mut backups: Vec<std::path::PathBuf> = fs::read_dir(paths.config_dir())
            .expect("read config directory")
            .filter_map(|entry| entry.ok())
            .map(|entry| entry.path())
            .filter(|path| {
                path.file_name()
                    .and_then(|name| name.to_str())
                    .is_some_and(|name| name.starts_with(&prefix) && name.ends_with(".bak"))
            })
            .collect();
        backups.sort();
        backups
    }

    #[test]
    fn current_schema_without_new_optional_fields_loads_without_migration() {
        let config = StudioConfig::default_config().expect("default config");
        let base = pl_studio_config::current_document::main::serialize_persisted_config(&config)
            .expect("encode");
        let mut document: toml::Value = toml::from_str(&base).expect("parse");
        let table = document.as_table_mut().expect("document table");
        table.remove("delegation");
        for (_, account) in table["models"]["accounts"]
            .as_table_mut()
            .expect("accounts")
            .iter_mut()
        {
            let account = account.as_table_mut().expect("account table");
            account.remove("disabled_models");
            account.remove("billing_kind");
        }
        let document = toml::to_string(&document).expect("encode");
        let (_dir, store) = make_fixture(&document);
        let loaded = store
            .load_for_startup()
            .expect("current schema with missing optional fields loads");
        assert_eq!(loaded.schema_version, STUDIO_CONFIG_SCHEMA_VERSION);
        assert_eq!(loaded.delegation, crate::DelegationSettings::default());
        assert!(
            loaded
                .models
                .accounts
                .values()
                .all(|account| account.model_enabled_overrides().is_empty()
                    && account.billing_policy.is_none())
        );
        assert_eq!(
            fs::read_to_string(store.paths().config_file()).unwrap(),
            document
        );
        assert!(config_backups(store.paths()).is_empty());
        assert!(!operation_dir(store.paths()).exists());
    }

    #[test]
    fn schema_34_upgrades_to_current_preserving_backup_and_idempotence() {
        let config = StudioConfig::default_config().expect("default config");
        let base = pl_studio_config::current_document::main::serialize_persisted_config(&config)
            .expect("encode");
        let mut document: toml::Value = toml::from_str(&base).expect("parse");
        document["schema_version"] = toml::Value::Integer(34);
        let legacy_34 = toml::to_string(&document).expect("encode v34");
        let (_dir, store) = make_fixture(&legacy_34);

        let loaded = store.load_for_startup().expect("schema 34 upgrades");
        assert_eq!(loaded.schema_version, STUDIO_CONFIG_SCHEMA_VERSION);
        let backups = config_backups(store.paths());
        assert_eq!(backups.len(), 1);
        assert_eq!(fs::read_to_string(&backups[0]).unwrap(), legacy_34);
        assert!(!operation_dir(store.paths()).exists());

        let upgraded = fs::read_to_string(store.paths().config_file()).unwrap();
        let reopened = store.load_for_startup().expect("reopen current");
        assert_eq!(reopened, loaded);
        assert_eq!(
            fs::read_to_string(store.paths().config_file()).unwrap(),
            upgraded
        );
        assert_eq!(config_backups(store.paths()).len(), 1);
    }

    #[test]
    fn startup_migrates_explicit_v36_local_policy_and_keeps_original_bytes() -> anyhow::Result<()> {
        use pl_model::config::{AccountId, RemoteCompactionPolicy, builtin_account_catalog};

        let mut config = StudioConfig::default_config()?;
        let responses_id = AccountId::new("responses-subject")?;
        let gemini_id = AccountId::new("gemini-subject")?;
        let templates = builtin_account_catalog()?;
        let account = |id| {
            templates
                .templates
                .iter()
                .find(|template| template.id.as_str() == id)
                .expect("official model template")
                .account
                .clone()
        };
        let responses = account("openai");
        let expected_url = responses.base_url.clone();
        config
            .models
            .accounts
            .insert(responses_id.clone(), responses);
        config
            .models
            .accounts
            .insert(gemini_id.clone(), account("gemini"));

        let base = pl_studio_config::current_document::main::serialize_persisted_config(&config)?;
        let mut document: toml::Value = toml::from_str(&base)?;
        document["schema_version"] = 36.into();
        document.as_table_mut().unwrap().insert(
            "runtime".into(),
            toml::from_str("openai_compaction_mode = 'local'")?,
        );
        let legacy = toml::to_string(&document)?;
        let (_dir, store) = make_fixture(&legacy);

        let migrated = store.load_for_startup()?;
        let responses = &migrated.models.accounts[&responses_id];
        assert_eq!(responses.base_url, expected_url);
        assert_eq!(
            responses.remote_compaction_policy,
            RemoteCompactionPolicy::Disabled
        );
        assert_eq!(
            migrated.models.accounts[&gemini_id].remote_compaction_policy,
            RemoteCompactionPolicy::Auto
        );
        let current = fs::read_to_string(store.paths().config_file())?;
        assert!(!current.contains("openai_compaction_mode"));
        let backups = config_backups(store.paths());
        assert_eq!(backups.len(), 1);
        assert_eq!(fs::read_to_string(&backups[0])?, legacy);
        assert_eq!(store.load_for_startup()?, migrated);
        assert_eq!(fs::read_to_string(store.paths().config_file())?, current);
        assert_eq!(config_backups(store.paths()), backups);
        Ok(())
    }

    #[test]
    fn pre_cutoff_main_and_v1_journal_fail_closed_preserving_originals() {
        let config = StudioConfig::default_config().expect("default config");
        let current = pl_studio_config::current_document::main::serialize_persisted_config(&config)
            .expect("encode");
        let mut document: toml::Value = toml::from_str(&current).expect("parse");
        document["schema_version"] = toml::Value::Integer(33);
        let legacy_33 = toml::to_string(&document).expect("encode v33");

        let (_dir, store) = make_fixture(&legacy_33);
        assert!(store.load_for_startup().is_err());
        assert_eq!(
            fs::read_to_string(store.paths().config_file()).unwrap(),
            legacy_33
        );
        assert!(config_backups(store.paths()).is_empty());
        assert!(!operation_dir(store.paths()).exists());

        let (_dir, store) = make_fixture(&current);
        let journal_dir = operation_dir(store.paths());
        fs::create_dir_all(&journal_dir).unwrap();
        let journal_path = journal_dir.join(JOURNAL_FILE_NAME);
        fs::write(&journal_path, br#"{"version":1}"#).unwrap();
        let error = store.load_for_startup().expect_err("reject v1 journal");
        assert!(error.to_string().contains("journal version"), "{error}");
        assert_eq!(
            fs::read_to_string(store.paths().config_file()).unwrap(),
            current
        );
        assert_eq!(fs::read(&journal_path).unwrap(), br#"{"version":1}"#);
    }
}

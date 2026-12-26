//! Runtime integration tests for startup config schema migration (owned by `pl-studio-migration`).
use std::fs;

use std::path::Path;

use pl_studio_config::StudioConfig;
use pl_studio_config::store::{ConfigPaths, SCHEMA_MIGRATION_JOURNAL as JOURNAL_FILE_NAME};
use pl_studio_migration::config::document_migration::load_profile;
use pl_studio_migration::config::schema_migration::{
    operation_dir, prepare_for_startup as prepare, resume_for_startup,
};
use sha2::{Digest, Sha256};

const CANDIDATE_DIR_NAME: &str = "candidate";

fn atomic_write(path: &Path, content: &[u8]) -> pl_protocol::Result<()> {
    pl_tool::workspace::write_file_atomically(path, content).map_err(Into::into)
}

fn digest(content: &[u8]) -> String {
    hex::encode(Sha256::digest(content))
}

#[cfg(test)]
mod startup_tests {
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
        let prefix = format!("{}.migrated.", crate::config::STUDIO_CONFIG_FILE_NAME);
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
        crate::config::legacy_bundled_catalogs(&mut document);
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
        crate::config::legacy_bundled_catalogs(&mut document);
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

#[cfg(test)]
mod resource_tests {
    use super::*;
    use crate::PureError;
    use crate::config::ConfigStore;
    use crate::config::credential::MemoryCredentialStore;
    use pl_studio_config::STUDIO_CONFIG_SCHEMA_VERSION;

    const IMPORT: &str = r#"
enabled = false
display_name = "Saved"
description = "Saved description"
when_to_use = "Saved usage"
system_instructions = "Saved instructions"
provider = "deepseek"
model = "deepseek-flash"
workspace_mode = "directory"
"#;

    fn fixture() -> (tempfile::TempDir, ConfigStore) {
        let directory = tempfile::tempdir().unwrap();
        let store = ConfigStore::new(
            ConfigPaths::from_config_dir(directory.path()),
            crate::config::test_config_environment(),
        );
        store
            .save(&StudioConfig::default_config().unwrap())
            .unwrap();
        fs::create_dir_all(store.paths().agents_dir()).unwrap();
        (directory, store)
    }

    #[test]
    fn current_main_imports_later_profile_without_replacing_main_and_resumes_after_lost_ack() {
        let (_directory, store) = fixture();
        let paths = store.paths();
        let profile_path = paths.agents_dir().join("saved.toml");
        fs::write(&profile_path, IMPORT).unwrap();
        let main_before = fs::read(paths.config_file()).unwrap();
        let credentials = MemoryCredentialStore::default();
        let result = prepare(
            paths,
            &credentials,
            Some(&main_before),
            &|path, bytes| {
                assert_eq!(path, profile_path);
                atomic_write(path, bytes)?;
                Err(PureError::Io(std::io::Error::other(
                    "lost replacement acknowledgement",
                )))
            },
            crate::config::test_builtin_agents().as_ref(),
        );
        assert!(result.is_err());
        let candidate = fs::read(&profile_path).unwrap();
        let journal_path = operation_dir(paths).join(JOURNAL_FILE_NAME);
        let journal_bytes = fs::read(&journal_path).unwrap();
        let journal: serde_json::Value = serde_json::from_slice(&journal_bytes).unwrap();
        assert_eq!(journal["version"], 2);
        let resources = journal["resources"].as_array().unwrap();
        assert_eq!(resources.len(), 1);
        assert_eq!(resources[0]["document"], "profile");
        assert!(resources[0]["sourceVersion"].is_null());
        assert_eq!(resources[0]["targetVersion"], 3);
        assert_eq!(
            journal["unchangedMainHash"].as_str(),
            Some(digest(&main_before).as_str())
        );
        assert_eq!(fs::read(paths.config_file()).unwrap(), main_before);
        let error = store.load().unwrap_err();
        assert!(
            error
                .to_string()
                .contains("pending configuration migration journal")
        );
        assert!(matches!(
            crate::config::AgentProfileCatalog::load_validated(
                paths,
                crate::config::test_builtin_agents().as_ref()
            ),
            Err(crate::config::ConfigRuntimeError::MaintenanceRequired(_))
        ));
        assert_eq!(fs::read(&journal_path).unwrap(), journal_bytes);
        let recovered = store.load_for_startup().unwrap();
        assert_eq!(recovered.schema_version, STUDIO_CONFIG_SCHEMA_VERSION);
        assert_eq!(fs::read(&profile_path).unwrap(), candidate);
        assert_eq!(fs::read(paths.config_file()).unwrap(), main_before);
        assert!(!operation_dir(paths).exists());
        let profile =
            load_profile(&profile_path, std::str::from_utf8(&candidate).unwrap()).unwrap();
        assert!(!profile.migrated);
        assert!(!profile.document.into_profile().unwrap().enabled);
        let loaded = store.load_for_startup().unwrap();
        assert_eq!(loaded.schema_version, STUDIO_CONFIG_SCHEMA_VERSION);
        assert_eq!(fs::read(&profile_path).unwrap(), candidate);
        assert_eq!(fs::read(paths.config_file()).unwrap(), main_before);
    }

    #[test]
    fn current_documents_are_byte_noops_including_comments() {
        let (_directory, store) = fixture();
        let paths = store.paths();
        let imported = load_profile(Path::new("saved.toml"), IMPORT).unwrap();
        let profile = format!(
            "# keep Profile comment\n{}",
            imported.document.encode().unwrap()
        );
        let profile_path = paths.agents_dir().join("saved.toml");
        fs::write(&profile_path, &profile).unwrap();
        let main = format!(
            "# keep main comment\n{}",
            fs::read_to_string(paths.config_file()).unwrap()
        );
        fs::write(paths.config_file(), &main).unwrap();
        for _ in 0..2 {
            store.load_for_startup().unwrap();
            assert_eq!(fs::read_to_string(paths.config_file()).unwrap(), main);
            assert_eq!(fs::read_to_string(&profile_path).unwrap(), profile);
            assert!(!operation_dir(paths).exists());
        }
        let entries: Vec<_> = fs::read_dir(paths.config_dir())
            .unwrap()
            .map(|entry| entry.unwrap().file_name())
            .collect();
        assert!(
            !entries
                .iter()
                .any(|name| name.to_string_lossy().ends_with(".bak"))
        );
    }

    #[tokio::test]
    async fn removing_profile_only_account_keeps_current_profiles_editable_after_restart() {
        for enabled in [true, false] {
            let (_directory, store) = fixture();
            let paths = store.paths();
            let mut config = store.load().unwrap();
            for account in config.models.accounts.values_mut() {
                account.bearer_token = Some("profile-route-regression-test-token".into());
            }
            let account_id = crate::config::AccountId::new("profile-only").unwrap();
            let account = config.models.accounts.values().next().unwrap().clone();
            config.models.accounts.insert(account_id.clone(), account);
            store.save(&config).unwrap();
            let runtime = crate::config::ConfigRuntime::initialize_current_for_test(
                store.clone(),
                crate::config::test_thread_mode_registry(crate::mode::ThreadModeManager::default()),
            )
            .unwrap();
            let mut profile = load_profile(Path::new("saved.toml"), IMPORT)
                .unwrap()
                .document
                .into_profile()
                .unwrap();
            let crate::AgentBinding::Native(native) = &mut profile.binding else {
                panic!("imported Profile must be Native");
            };
            let route = native.route.as_mut().expect("imported Native route");
            route.account_id = account_id.to_string();
            profile.enabled = enabled;
            route.effort = Some("high".into());
            let (saved, _) = runtime
                .save_user_agent_profile(None, "saved", &profile)
                .unwrap();
            let profile_path = paths.agents_dir().join("saved.toml");
            let profile_bytes = fs::read(&profile_path).unwrap();
            assert!(
                !runtime
                    .agent_profiles_snapshot()
                    .unwrap()
                    .catalog
                    .diagnostics
                    .iter()
                    .any(|diagnostic| diagnostic.path == profile_path)
            );
            let removed = runtime
                .update(saved.revision, |current| {
                    crate::config_editor::remove_account(
                        current,
                        "profile-only",
                        None,
                        crate::config::test_builtin_agents().as_ref(),
                    )
                })
                .unwrap();
            assert!(!removed.config.models.accounts.contains_key(&account_id));
            let assert_unavailable = |owner: &crate::config::ConfigRuntime| {
                let snapshot = owner.agent_profiles_snapshot().unwrap();
                let saved = snapshot
                    .catalog
                    .profiles
                    .iter()
                    .find(|profile| profile.definition.definition_id == "saved")
                    .expect("unavailable Profile stays in the editable settings catalog");
                let crate::AgentBinding::Native(native) = &saved.binding else {
                    panic!("saved Profile must be Native");
                };
                assert_eq!(
                    native
                        .route
                        .as_ref()
                        .expect("saved Native route")
                        .account_id,
                    "profile-only"
                );
                assert_eq!(saved.enabled, enabled);
                assert!(
                    snapshot
                        .catalog
                        .diagnostics
                        .iter()
                        .any(|diagnostic| diagnostic.path == profile_path)
                );
                assert!(
                    !snapshot
                        .catalog
                        .executable(crate::DelegationMode::Profile)
                        .unwrap()
                        .profiles
                        .iter()
                        .any(|profile| profile.definition.definition_id == "saved")
                );
            };
            assert_unavailable(&runtime);
            let main_bytes = fs::read(paths.config_file()).unwrap();
            drop(runtime);

            let restarted = crate::config::ConfigRuntime::initialize_current_for_test(
                store.clone(),
                crate::config::test_thread_mode_registry(crate::mode::ThreadModeManager::default()),
            )
            .expect("a current unavailable Profile does not block app startup");
            assert_unavailable(&restarted);
            assert_eq!(fs::read(paths.config_file()).unwrap(), main_bytes);
            assert_eq!(fs::read(&profile_path).unwrap(), profile_bytes);
            assert!(!operation_dir(paths).exists());
            let profile_files: Vec<_> = fs::read_dir(paths.agents_dir())
                .unwrap()
                .map(|entry| entry.unwrap().path())
                .collect();
            assert!(profile_files.iter().all(|path| {
                !path
                    .file_name()
                    .unwrap()
                    .to_string_lossy()
                    .starts_with("saved.toml.migrated.")
            }));

            let crate::AgentBinding::Native(native) = &mut profile.binding else {
                panic!("saved Profile must be Native");
            };
            native
                .route
                .as_mut()
                .expect("saved Native route")
                .account_id = "deepseek".into();
            profile.description = "Repaired after account deletion".into();
            let profiles = restarted.agent_profiles_snapshot().unwrap();
            let opened = profiles
                .catalog
                .profiles
                .iter()
                .find(|profile| profile.definition.definition_id == "saved")
                .unwrap();
            let (_, changed) = restarted
                .save_user_agent_profile(Some(&opened.definition.revision), "saved", &profile)
                .expect("the retained Profile can be repaired through the normal editor");
            assert!(changed);
            let repaired = restarted.agent_profiles_snapshot().unwrap();
            assert!(
                !repaired
                    .catalog
                    .diagnostics
                    .iter()
                    .any(|diagnostic| diagnostic.path == profile_path)
            );
            let saved = repaired
                .catalog
                .profiles
                .iter()
                .find(|profile| profile.definition.definition_id == "saved")
                .unwrap();
            let crate::AgentBinding::Native(native) = &saved.binding else {
                panic!("repaired Profile must be Native");
            };
            assert_eq!(
                native
                    .route
                    .as_ref()
                    .expect("repaired Native route")
                    .account_id,
                "deepseek"
            );
            assert_eq!(saved.enabled, enabled);
            assert_eq!(saved.definition.description, profile.description);
        }
    }

    #[test]
    fn current_main_keeps_an_unreferenced_empty_model_account_without_rewriting() {
        let (_directory, store) = fixture();
        let mut config = store.load().unwrap();
        let account_id = crate::config::AccountId::new("unfinished").unwrap();
        config.models.accounts.insert(
            account_id.clone(),
            pl_model::config::AccountConfig::from_explicit_models(
                pl_model::protocol::providers::openai::compatible_endpoint(
                    "Unfinished account",
                    "http://127.0.0.1:1",
                ),
                Vec::new(),
            ),
        );
        store.save(&config).unwrap();
        let path = store.paths().config_file();
        let original = fs::read_to_string(path).unwrap();

        let loaded = store.load_for_startup().unwrap();
        assert!(
            loaded.models.accounts[&account_id]
                .effective_catalog(None)
                .unwrap()
                .is_empty()
        );
        assert_eq!(loaded.schema_version, STUDIO_CONFIG_SCHEMA_VERSION);
        assert_eq!(fs::read_to_string(path).unwrap(), original);
        assert!(
            store
                .load()
                .unwrap()
                .models
                .accounts
                .contains_key(&account_id)
        );
        assert_eq!(fs::read_to_string(path).unwrap(), original);
    }

    #[test]
    fn current_config_keeps_the_existing_retired_ui_key_read_policy() {
        let (_directory, store) = fixture();
        let path = store.paths().config_file();
        let mut table: toml::Table = toml::from_str(&fs::read_to_string(path).unwrap()).unwrap();
        let ui = table
            .entry("ui")
            .or_insert_with(|| toml::Value::Table(toml::Table::new()))
            .as_table_mut()
            .unwrap();
        ui.insert("follow_system_theme".into(), true.into());
        let original = toml::to_string_pretty(&table).unwrap();
        fs::write(path, &original).unwrap();

        let config = store.load_for_startup().unwrap();
        assert_eq!(fs::read_to_string(path).unwrap(), original);
        assert!(config.ui.follow_active_turn);
        store.save(&config).unwrap();
        let saved: toml::Table = toml::from_str(&fs::read_to_string(path).unwrap()).unwrap();
        assert!(
            saved
                .get("ui")
                .and_then(toml::Value::as_table)
                .is_none_or(|ui| !ui.contains_key("follow_system_theme"))
        );
    }

    #[test]
    fn current_profiles_still_validate_structure_and_fields_before_becoming_noops() {
        let current = load_profile(Path::new("saved.toml"), IMPORT)
            .unwrap()
            .document
            .encode()
            .unwrap();
        let mut empty_field: toml::Table = toml::from_str(&current).unwrap();
        empty_field.insert("description".into(), "".into());
        let mut wrong_type: toml::Table = toml::from_str(&current).unwrap();
        wrong_type.insert("model_id".into(), 7.into());
        for invalid in [
            format!("{current}\nunknown_profile_field=true\n"),
            toml::to_string(&empty_field).unwrap(),
            toml::to_string(&wrong_type).unwrap(),
        ] {
            let (_directory, store) = fixture();
            let paths = store.paths();
            let main_bytes = fs::read(paths.config_file()).unwrap();
            let profile_path = paths.agents_dir().join("saved.toml");
            fs::write(&profile_path, &invalid).unwrap();
            let error = store
                .load_for_startup()
                .expect_err("current format is still validated");
            let crate::config::ConfigRuntimeError::Migration(error) = error else {
                panic!("invalid current Profile must retain migration context");
            };
            assert!(error.is::<pl_studio_config::toml_schema::DocumentMigrationFailed>());
            assert_eq!(fs::read(paths.config_file()).unwrap(), main_bytes);
            assert_eq!(fs::read_to_string(profile_path).unwrap(), invalid);
            assert!(!operation_dir(paths).exists());
        }
    }

    #[test]
    fn imported_profiles_still_require_joint_references_even_when_disabled() {
        for enabled in [true, false] {
            let (_directory, store) = fixture();
            let paths = store.paths();
            let main_bytes = fs::read(paths.config_file()).unwrap();
            let profile_path = paths.agents_dir().join("saved.toml");
            let invalid = IMPORT
                .replace("enabled = false", &format!("enabled = {enabled}"))
                .replace("provider = \"deepseek\"", "provider = \"removed\"");
            fs::write(&profile_path, &invalid).unwrap();
            let error = store
                .load_for_startup()
                .expect_err("import requires valid references");
            let crate::config::ConfigRuntimeError::Migration(error) = error else {
                panic!("invalid import references must retain migration context");
            };
            assert!(error.is::<pl_studio_config::toml_schema::DocumentMigrationFailed>());
            assert_eq!(fs::read(paths.config_file()).unwrap(), main_bytes);
            assert_eq!(fs::read_to_string(profile_path).unwrap(), invalid);
            assert!(!operation_dir(paths).exists());
        }
    }

    #[test]
    fn profile_only_recovery_rejects_changed_main_guard_and_candidate_digest() {
        for tamper_main in [false, true] {
            let (_directory, store) = fixture();
            let paths = store.paths();
            let profile_path = paths.agents_dir().join("saved.toml");
            fs::write(&profile_path, IMPORT).unwrap();
            let main = fs::read(paths.config_file()).unwrap();
            let credentials = MemoryCredentialStore::default();
            prepare(
                paths,
                &credentials,
                Some(&main),
                &|_, _| Err(PureError::Io(std::io::Error::other("interrupted"))),
                crate::config::test_builtin_agents().as_ref(),
            )
            .unwrap_err();
            let journal_path = operation_dir(paths).join(JOURNAL_FILE_NAME);
            let journal = fs::read(&journal_path).unwrap();
            if tamper_main {
                let mut changed = main.clone();
                changed.extend_from_slice(b"\n# external edit\n");
                fs::write(paths.config_file(), changed).unwrap();
            } else {
                fs::write(
                    operation_dir(paths)
                        .join(CANDIDATE_DIR_NAME)
                        .join("agents/saved.toml"),
                    b"changed",
                )
                .unwrap();
            }
            assert!(
                resume_for_startup(
                    paths,
                    &credentials,
                    crate::config::test_builtin_agents().as_ref()
                )
                .is_err()
            );
            assert_eq!(fs::read(&profile_path).unwrap(), IMPORT.as_bytes());
            assert_eq!(fs::read(&journal_path).unwrap(), journal);
        }
    }

    #[test]
    fn invalid_later_import_is_migration_error_without_any_replacement() {
        let (_directory, store) = fixture();
        let paths = store.paths();
        let main = fs::read(paths.config_file()).unwrap();
        let profile_path = paths.agents_dir().join("saved.toml");
        let invalid = format!("schema_version=0\n{IMPORT}");
        fs::write(&profile_path, &invalid).unwrap();
        let error = store.load_for_startup().unwrap_err();
        let crate::config::ConfigRuntimeError::Migration(error) = error else {
            panic!("document error must retain its migration source");
        };
        assert!(error.is::<pl_studio_config::toml_schema::DocumentMigrationFailed>());
        assert_eq!(fs::read(paths.config_file()).unwrap(), main);
        assert_eq!(fs::read_to_string(profile_path).unwrap(), invalid);
        assert!(!operation_dir(paths).exists());
    }
}

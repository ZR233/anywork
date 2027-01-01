//! Startup name maintenance uses real isolated documents and the existing migration entry.
use std::cell::Cell;
use std::fs;
use std::path::Path;
use std::sync::Arc;

use pl_model::config::{AccountConfig, AccountId};
use pl_studio_config::credential::{CredentialStore, MemoryCredentialStore};
use pl_studio_config::{ConfigPaths, ConfigRuntime, ConfigStore, StudioConfig};
use pl_studio_migration::config::schema_migration::prepare_for_startup;

#[test]
fn startup_names_reserve_original_suffixes_and_preserve_all_non_name_values() -> anyhow::Result<()>
{
    let (original, first, second) = duplicate_native_config()?;
    let (_directory, store, credentials) = fixture(&original)?;
    let paths = store.paths();
    write_acp(
        paths,
        "a-cross-type",
        Some(" OpenAI "),
        "command='agent'\nenabled=false",
    )?;
    write_acp(
        paths,
        "b-template",
        Some("Antigravity"),
        "template='antigravity'",
    )?;
    write_acp(
        paths,
        "c-suffix",
        Some("Antigravity2"),
        "template='antigravity'",
    )?;
    write_acp(paths, "d-missing-template", None, "template='antigravity'")?;
    write_acp(paths, "e-missing-command", None, "command='agent'")?;
    write_acp(paths, "f-missing-command", None, "command='agent'")?;
    write_acp(paths, "g-command-suffix", Some("ACP2"), "command='agent'")?;
    let invalid = b"not valid TOML; keep original bytes";
    fs::write(paths.acp_dir().join("invalid.toml"), invalid)?;
    fs::write(
        paths.config_dir().join("unrelated.txt"),
        b"other user configuration",
    )?;
    credentials.save_strict(first.as_str(), "protected-key-sentinel")?;
    let main_source = fs::read_to_string(paths.config_file())?;
    let main_source = format!(
        "# main comment\n{}",
        main_source.replace(
            "name = \" OpenAI \"",
            "name = \" OpenAI \" # renamed name comment",
        ),
    );
    fs::write(paths.config_file(), main_source)?;
    let acp_path = paths.acp_dir().join("a-cross-type.toml");
    let acp_source = fs::read_to_string(&acp_path)?.replace(
        "display_name = \" OpenAI \"",
        "display_name = \" OpenAI \" # ACP name comment",
    );
    fs::write(&acp_path, format!("# ACP comment\n{acp_source}"))?;
    let main_before: toml::Value = toml::from_str(&fs::read_to_string(paths.config_file())?)?;
    let acp_before: toml::Value = toml::from_str(&fs::read_to_string(
        paths.acp_dir().join("a-cross-type.toml"),
    )?)?;

    // Exercise actual owner startup, not just an in-memory rename helper.
    let runtime = ConfigRuntime::initialize_for_startup(
        store.clone(),
        false,
        super::test_thread_mode_registry(crate::mode::ThreadModeManager::default()),
    )?;
    let state = runtime.read()?;
    assert_eq!(state.config.models.accounts[&first].name, "OpenAI");
    assert_eq!(state.config.models.accounts[&second].name, "OpenAI3");
    let names = |id: &str| state.acp.definitions[id].definition.display_name.as_str();
    assert_eq!(names("a-cross-type"), "OpenAI4");
    assert!(!state.acp.definitions["a-cross-type"].definition.enabled);
    assert_eq!(names("b-template"), "Antigravity");
    assert_eq!(names("c-suffix"), "Antigravity2");
    assert_eq!(names("d-missing-template"), "Antigravity3");
    assert_eq!(names("e-missing-command"), "ACP");
    assert_eq!(names("f-missing-command"), "ACP3");
    assert_eq!(names("g-command-suffix"), "ACP2");
    assert_eq!(state.acp.diagnostics.len(), 1);
    let main_after = fs::read_to_string(paths.config_file())?;
    assert!(main_after.contains("# main comment"));
    assert!(main_after.contains("# renamed name comment"));
    let acp_after = fs::read_to_string(&acp_path)?;
    assert!(acp_after.contains("# ACP comment"));
    assert!(acp_after.contains("# ACP name comment"));

    let mut expected = main_before;
    expected["models"]["accounts"][second.as_str()]["name"] = "OpenAI3".into();
    assert_eq!(
        toml::from_str::<toml::Value>(&fs::read_to_string(paths.config_file())?)?,
        expected,
    );
    let mut expected_acp = acp_before;
    expected_acp["display_name"] = "OpenAI4".into();
    assert_eq!(
        toml::from_str::<toml::Value>(&fs::read_to_string(
            paths.acp_dir().join("a-cross-type.toml"),
        )?)?,
        expected_acp,
    );
    assert_eq!(fs::read(paths.acp_dir().join("invalid.toml"))?, invalid);
    assert_eq!(
        fs::read(paths.config_dir().join("unrelated.txt"))?,
        b"other user configuration",
    );
    assert_eq!(
        credentials.load_strict(first.as_str())?.as_deref(),
        Some("protected-key-sentinel"),
    );
    let before_restart = directory_bytes(paths.config_dir())?;
    let restarted = ConfigRuntime::initialize_for_startup(
        store.clone(),
        false,
        super::test_thread_mode_registry(crate::mode::ThreadModeManager::default()),
    )?;
    assert_eq!(
        restarted.read()?.canonical_config(),
        state.canonical_config(),
    );
    assert_eq!(directory_bytes(paths.config_dir())?, before_restart);
    Ok(())
}

#[test]
fn startup_names_truncate_utf8_safely_and_reserve_existing_truncated_suffixes() -> anyhow::Result<()>
{
    let config = StudioConfig::default_config()?;
    let (_directory, store, _credentials) = fixture(&config)?;
    let base = format!("aa{}", "界".repeat(66));
    assert_eq!(base.len(), pl_studio_config::acp::MAX_ACP_NAME_BYTES);
    let prefix = &base[..197];
    let reserved = format!("{prefix}2");
    write_acp(store.paths(), "a-first", Some(&base), "command='agent'")?;
    write_acp(store.paths(), "b-duplicate", Some(&base), "command='agent'")?;
    write_acp(
        store.paths(),
        "c-reserved",
        Some(&reserved),
        "command='agent'",
    )?;
    store.load_for_startup()?;
    let acp = pl_studio_config::acp_resource::scan(&store.paths().acp_dir(), true);
    assert!(acp.diagnostics.is_empty());
    assert_eq!(acp.definitions["a-first"].definition.display_name, base);
    assert_eq!(
        acp.definitions["c-reserved"].definition.display_name,
        reserved
    );
    let migrated = &acp.definitions["b-duplicate"].definition;
    assert_eq!(migrated.display_name, format!("{prefix}3"));
    migrated.validate()?;
    let before = directory_bytes(store.paths().config_dir())?;
    store.load_for_startup()?;
    assert_eq!(directory_bytes(store.paths().config_dir())?, before);
    Ok(())
}

#[test]
fn startup_names_retry_after_each_partial_commit_and_lost_ack_without_renaming_again()
-> anyhow::Result<()> {
    // 0: fail before first write; 1..=3: fail after main / first ACP / last ACP.
    for cut in 0..=3 {
        let (config, _first, second) = duplicate_native_config()?;
        let (_directory, store, credentials) = fixture(&config)?;
        write_acp(store.paths(), "a", Some("OpenAI"), "command='agent'")?;
        write_acp(store.paths(), "b", Some("OpenAI"), "command='agent'")?;
        let original = fs::read(store.paths().config_file())?;
        let calls = Cell::new(0);
        let writer = |path: &Path, bytes: &[u8]| -> pl_protocol::Result<()> {
            if cut == 0 {
                return Err(pl_protocol::PureError::ConfigError(
                    "injected before write".into(),
                ));
            }
            pl_tool::workspace::write_file_atomically(path, bytes)?;
            calls.set(calls.get() + 1);
            if calls.get() == cut {
                return Err(pl_protocol::PureError::ConfigError(
                    "injected lost ack".into(),
                ));
            }
            Ok(())
        };
        assert!(
            prepare_for_startup(
                store.paths(),
                credentials.as_ref(),
                Some(&original),
                &writer,
                super::test_builtin_agents().as_ref(),
            )
            .is_err(),
            "cut {cut} must actually inject a failure",
        );
        let recovered = store.load_for_startup()?;
        assert_eq!(
            recovered.models.accounts[&second].name, "OpenAI3",
            "cut {cut}"
        );
        let acp = pl_studio_config::acp_resource::scan(&store.paths().acp_dir(), true);
        assert_eq!(
            acp.definitions["a"].definition.display_name, "OpenAI4",
            "cut {cut}"
        );
        assert_eq!(
            acp.definitions["b"].definition.display_name, "OpenAI5",
            "cut {cut}"
        );
        let before = directory_bytes(store.paths().config_dir())?;
        assert_eq!(store.load_for_startup()?, recovered);
        assert_eq!(directory_bytes(store.paths().config_dir())?, before);
    }
    Ok(())
}

#[test]
fn name_field_edits_reject_stale_sources_without_exposing_sensitive_values() -> anyhow::Result<()> {
    let (original, _first, second) = duplicate_native_config()?;
    let mut next = original.clone();
    next.models.accounts.get_mut(&second).unwrap().name = "OpenAI3".into();
    let source = pl_studio_config::current_document::main::serialize_persisted_config(&original)?;
    let stale = source.replace("name = \" OpenAI \"", "name = \"External\"");
    let error = pl_studio_config::current_document::main::render_account_name_edits(
        &stale, &original, &next,
    )
    .unwrap_err();
    assert!(!format!("{error:#}").contains("External"));
    let source = "schema_version=1\nid='private-id'\ncommand='agent'\nenv={TOKEN='secret-value'}";
    let definition = pl_studio_config::AcpServiceDefinition::decode(source, "private-id")?;
    let error = definition
        .render_display_name_edit(&source.replace("agent", "changed"), "New")
        .unwrap_err();
    assert!(!format!("{error:?}").contains("private-id"));
    assert!(!format!("{error:?}").contains("secret-value"));
    Ok(())
}

#[test]
fn startup_name_migration_rejects_main_changed_since_admission() -> anyhow::Result<()> {
    let (config, _first, _second) = duplicate_native_config()?;
    let (_directory, store, credentials) = fixture(&config)?;
    let original = fs::read(store.paths().config_file())?;
    let external =
        String::from_utf8(original.clone())?.replace("name = \" OpenAI \"", "name = \"External\"");
    fs::write(store.paths().config_file(), &external)?;
    let calls = Cell::new(0);
    let writer = |_path: &Path, _bytes: &[u8]| {
        calls.set(calls.get() + 1);
        Ok(())
    };
    assert!(
        prepare_for_startup(
            store.paths(),
            credentials.as_ref(),
            Some(&original),
            &writer,
            super::test_builtin_agents().as_ref(),
        )
        .is_err(),
    );
    assert_eq!(calls.get(), 0);
    assert_eq!(fs::read_to_string(store.paths().config_file())?, external);
    Ok(())
}

fn duplicate_native_config() -> anyhow::Result<(StudioConfig, AccountId, AccountId)> {
    let mut config = StudioConfig::default_config()?;
    let first = config.models.accounts.keys().next().unwrap().clone();
    config.models.accounts.get_mut(&first).unwrap().name = "OpenAI".into();
    let second = AccountId::new("second")?;
    let mut account = AccountConfig::deepseek_template();
    account.name = " OpenAI ".into();
    account.enabled = false;
    config
        .models
        .accounts
        .insert(second.clone(), account.clone());
    account.name = "OpenAI2".into();
    config
        .models
        .accounts
        .insert(AccountId::new("third")?, account);
    Ok((config, first, second))
}

fn fixture(
    config: &StudioConfig,
) -> anyhow::Result<(tempfile::TempDir, ConfigStore, Arc<MemoryCredentialStore>)> {
    let directory = tempfile::tempdir()?;
    let credentials = Arc::new(MemoryCredentialStore::default());
    let store = ConfigStore::with_credential_store(
        ConfigPaths::from_config_dir(directory.path()),
        credentials.clone(),
        super::test_config_environment(),
    );
    store.save(config)?;
    Ok((directory, store, credentials))
}

fn write_acp(
    paths: &ConfigPaths,
    id: &str,
    name: Option<&str>,
    launch: &str,
) -> anyhow::Result<()> {
    fs::create_dir_all(paths.acp_dir())?;
    let mut raw: toml::Value = toml::from_str(&format!(
        "schema_version=1\nid='{id}'\n{launch}\nenv={{SYNTHETIC_SECRET='preserve-me'}}",
    ))?;
    if let Some(name) = name {
        raw.as_table_mut()
            .unwrap()
            .insert("display_name".into(), name.into());
    }
    fs::write(
        paths.acp_dir().join(format!("{id}.toml")),
        toml::to_string_pretty(&raw)?,
    )?;
    Ok(())
}

fn directory_bytes(
    root: &Path,
) -> anyhow::Result<std::collections::BTreeMap<std::path::PathBuf, Vec<u8>>> {
    let mut bytes = std::collections::BTreeMap::new();
    for entry in fs::read_dir(root)? {
        let path = entry?.path();
        if path.is_dir() {
            bytes.extend(directory_bytes(&path)?);
        } else {
            bytes.insert(path.clone(), fs::read(path)?);
        }
    }
    Ok(bytes)
}

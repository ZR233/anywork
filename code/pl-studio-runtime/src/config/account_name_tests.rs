//! Black-box regression coverage for the shared display-name commit boundary.
use std::collections::BTreeMap;
use std::fs;
use std::sync::{Arc, Barrier};

use pl_model::config::{AccountConfig, AccountId};
use pl_studio_config::credential::{CredentialStore, MemoryCredentialStore};
use pl_studio_config::{
    AcpLaunch, AcpServiceDefinition, ConfigPaths, ConfigRuntime, ConfigRuntimeError, ConfigStore,
    StudioConfig,
};

#[test]
fn account_names_reject_both_types_including_disabled_without_touching_disk_or_credentials()
-> anyhow::Result<()> {
    let config = StudioConfig::default_config()?;
    let native_id = config.models.accounts.keys().next().unwrap().clone();
    let native_name = config.models.accounts[&native_id].name.clone();
    let (_directory, store, credentials) = fixture(&config)?;
    credentials.save_strict(native_id.as_str(), "protected-sentinel")?;
    let runtime = initialize(store.clone())?;
    let mut acp = command(native_id.as_str(), "Disabled");
    acp.enabled = false;
    let saved = runtime.save_acp_definition(&acp, None)?;
    let entry = &saved.acp.definitions[native_id.as_str()];
    // Same ACP type/key is self, even when its name is trimmed for comparison.
    acp.display_name = " Disabled ".into();
    let saved = runtime.save_acp_definition(&acp, Some(entry.document_revision))?;
    let before = fs::read(store.paths().config_file())?;
    let acp_path = store.paths().acp_dir().join(format!("{native_id}.toml"));
    let acp_before = fs::read(&acp_path)?;

    let native_error = runtime
        .update_with_effective(None, |desired, _| {
            let mut next = desired.clone();
            // Same key but different type must NOT be excluded as self.
            next.models.accounts.get_mut(&native_id).unwrap().name = "Disabled".into();
            Ok(next)
        })
        .unwrap_err();
    assert_duplicate(native_error);
    let mut duplicate = command("another-private-id", &format!(" {native_name} "));
    assert_duplicate(runtime.save_acp_definition(&duplicate, None).unwrap_err());
    assert_duplicate(
        runtime
            .save_acp_definition(&command("private-acp-competitor", "Disabled"), None)
            .unwrap_err(),
    );
    duplicate = acp.clone();
    duplicate.display_name = native_name.clone();
    assert_duplicate(
        runtime
            .save_acp_definition(
                &duplicate,
                Some(saved.acp.definitions[native_id.as_str()].document_revision),
            )
            .unwrap_err(),
    );
    assert_duplicate(
        runtime
            .update_with_effective(None, |desired, _| {
                let mut next = desired.clone();
                let mut account = next.models.accounts[&native_id].clone();
                account.name = format!(" {native_name} ");
                next.models
                    .accounts
                    .insert(AccountId::new("another-private-native")?, account);
                Ok(next)
            })
            .unwrap_err(),
    );
    assert_eq!(fs::read(store.paths().config_file())?, before);
    assert_eq!(fs::read(acp_path)?, acp_before);
    assert!(
        !store
            .paths()
            .acp_dir()
            .join("another-private-id.toml")
            .exists()
    );
    assert_eq!(runtime.read()?.revision, saved.revision);
    assert_eq!(
        credentials.load_strict(native_id.as_str())?.as_deref(),
        Some("protected-sentinel"),
    );
    // Comparison is case-sensitive, not case folding.
    let different_case = if native_name == native_name.to_lowercase() {
        native_name.to_uppercase()
    } else {
        native_name.to_lowercase()
    };
    runtime.save_acp_definition(&command("case-sensitive", &different_case), None)?;
    runtime.update_with_effective(None, |desired, _| {
        let mut next = desired.clone();
        next.models.accounts.get_mut(&native_id).unwrap().name = format!(" {native_name} ");
        Ok(next)
    })?;
    Ok(())
}

#[test]
fn concurrent_cross_type_creates_have_exactly_one_durable_winner() -> anyhow::Result<()> {
    race_names(false)
}

#[test]
fn concurrent_cross_type_renames_have_exactly_one_durable_winner() -> anyhow::Result<()> {
    race_names(true)
}

#[test]
fn unrelated_preferences_and_non_name_edits_survive_externally_introduced_duplicates()
-> anyhow::Result<()> {
    let config = StudioConfig::default_config()?;
    let name = &config.models.accounts.values().next().unwrap().name;
    let (_directory, store, _credentials) = fixture(&config)?;
    let runtime = initialize(store.clone())?;
    let mut external = command("manual-private-id", name);
    fs::create_dir_all(store.paths().acp_dir())?;
    fs::write(
        store.paths().acp_dir().join("manual-private-id.toml"),
        external.encode()?,
    )?;
    let reloaded = runtime.reload_acp_definitions()?;
    let state = runtime.update_with_effective(None, |desired, _| {
        let mut next = desired.clone();
        next.ui.compact_timeline = !next.ui.compact_timeline;
        Ok(next)
    })?;
    assert_ne!(state.config.ui.compact_timeline, config.ui.compact_timeline);
    external.enabled = false;
    runtime.save_acp_definition(
        &external,
        Some(reloaded.acp.definitions["manual-private-id"].document_revision),
    )?;
    Ok(())
}

#[test]
fn omitted_acp_names_use_recognizable_defaults_and_never_stable_ids() -> anyhow::Result<()> {
    for (launch, expected) in [
        ("command='agent'", "ACP"),
        ("template='antigravity'", "Antigravity"),
    ] {
        let definition = AcpServiceDefinition::decode(
            &format!("schema_version=1\nid='private-stable-identity'\n{launch}"),
            "private-stable-identity",
        )?;
        assert_eq!(definition.display_name, expected);
    }
    let long_id = "x".repeat(201);
    assert_eq!(
        AcpServiceDefinition::decode(
            &format!("schema_version=1\nid='{long_id}'\ncommand='agent'"),
            &long_id,
        )?
        .display_name,
        "ACP",
    );
    // An explicit display name equal to the key must still survive encode/decode.
    let definition = command("explicit-name", "explicit-name");
    let encoded = definition.encode()?;
    assert!(encoded.contains("display_name"));
    assert_eq!(
        AcpServiceDefinition::decode(&encoded, &definition.id)?,
        definition
    );
    Ok(())
}

fn race_names(rename: bool) -> anyhow::Result<()> {
    let config = StudioConfig::default_config()?;
    let existing_id = config.models.accounts.keys().next().unwrap().clone();
    let (_directory, store, _credentials) = fixture(&config)?;
    let runtime = initialize(store.clone())?;
    let target = if rename {
        existing_id
    } else {
        AccountId::new("same-cross-type-key")?
    };
    let initial = command(target.as_str(), "Before");
    let expected = if rename {
        Some(
            runtime.save_acp_definition(&initial, None)?.acp.definitions[target.as_str()]
                .document_revision,
        )
    } else {
        None
    };
    let barrier = Arc::new(Barrier::new(3));
    let native_runtime = runtime.clone();
    let native_barrier = barrier.clone();
    let native_target = target.clone();
    let native = std::thread::spawn(move || {
        native_barrier.wait();
        native_runtime.update_with_effective(None, |desired, _| {
            let mut next = desired.clone();
            let mut account = AccountConfig::deepseek_template();
            account.name = "Race".into();
            next.models.accounts.insert(native_target, account);
            Ok(next)
        })
    });
    let acp_runtime = runtime.clone();
    let acp_barrier = barrier.clone();
    let acp = std::thread::spawn(move || {
        acp_barrier.wait();
        acp_runtime.save_acp_definition(&command(target.as_str(), " Race "), expected)
    });
    barrier.wait();
    let native_result = native.join().expect("Native writer must not panic");
    let acp_result = acp.join().expect("ACP writer must not panic");
    assert_eq!(
        usize::from(native_result.is_ok()) + usize::from(acp_result.is_ok()),
        1,
    );
    for result in [native_result, acp_result] {
        if let Err(error) = result {
            assert_duplicate(error);
        }
    }
    let persisted = store.load()?;
    let acp = pl_studio_config::acp_resource::scan(&store.paths().acp_dir(), true);
    let winners = persisted
        .models
        .accounts
        .values()
        .filter(|account| account.name.trim() == "Race")
        .count()
        + acp
            .definitions
            .values()
            .filter(|entry| entry.definition.display_name.trim() == "Race")
            .count();
    assert_eq!(winners, 1);
    Ok(())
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

fn initialize(store: ConfigStore) -> anyhow::Result<ConfigRuntime> {
    Ok(ConfigRuntime::initialize_current_for_test(
        store,
        super::test_thread_mode_registry(crate::mode::ThreadModeManager::default()),
    )?)
}

fn command(id: &str, name: &str) -> AcpServiceDefinition {
    AcpServiceDefinition {
        id: id.into(),
        display_name: name.into(),
        enabled: true,
        launch: AcpLaunch::Command {
            command: "synthetic-agent".into(),
            args: vec!["literal argument".into()],
        },
        env: BTreeMap::from([("SYNTHETIC_SECRET".into(), "preserve-me".into())]),
        billing_policy: None,
    }
}

fn assert_duplicate(error: ConfigRuntimeError) {
    assert!(matches!(error, ConfigRuntimeError::DuplicateAccountName));
    let public = crate::error_mapping::studio_error_from_anyhow(error.into());
    assert_eq!(public.code, crate::StudioErrorCode::InvalidArgument);
    assert_eq!(public.message, "Account display name is already in use");
    assert!(!format!("{public:?}").contains("private"));
}

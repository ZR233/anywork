use crate::bot_config::BotConfigFile;
use crate::manager::compat::BotCompatibility;
use crate::manager::credentials::{CredentialChange, CredentialDecision, CredentialPrepare};
use crate::platforms::feishu::protocol::error::{FeishuError, FeishuErrorKind};
use pl_studio_config::bot_credentials::{
    BotCredentialCapability, BotCredentialRef, BotCredentialRefKind, BotProtectedPayload,
    BotSecretVersion,
};
use pl_studio_config::credential::MemoryCredentialStore;
use pl_studio_protocol::BotSecretUpdate;
use std::path::{Path, PathBuf};
use std::sync::Arc;

fn local_codec_compatibility() -> BotCompatibility {
    fn load(path: &Path) -> Result<BotConfigFile, FeishuError> {
        let text = std::fs::read_to_string(path).map_err(|error| {
            FeishuError::new(
                FeishuErrorKind::Unavailable,
                format!("read connector test config: {error}"),
                true,
                None,
            )
        })?;
        crate::bot_config::parse_current_config(path, &text)
    }
    fn try_load(path: &Path) -> Result<Option<BotConfigFile>, FeishuError> {
        match std::fs::symlink_metadata(path) {
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(None),
            Ok(_) => load(path).map(Some),
            Err(error) => Err(FeishuError::new(
                FeishuErrorKind::Unavailable,
                format!("inspect connector test config: {error}"),
                true,
                None,
            )),
        }
    }
    fn save(path: &Path, config: &BotConfigFile) -> Result<(), FeishuError> {
        crate::bot_config::save_current_config(path, config)
    }
    fn encode(config: &BotConfigFile) -> Result<serde_json::Value, FeishuError> {
        crate::bot_config::encode_current_snapshot(config)
    }
    fn decode(path: &Path, value: serde_json::Value) -> Result<BotConfigFile, FeishuError> {
        crate::bot_config::decode_current_snapshot(path, value)
    }
    fn bot_store(path: PathBuf) -> crate::bot_store::BotStateStore {
        crate::bot_store::test_store(path)
    }
    BotCompatibility::new(try_load, load, save, encode, decode, bot_store)
}

#[test]
fn selected_system_secret_is_available_only_for_its_bot_and_app_identity() {
    let capability = BotCredentialCapability::new(Arc::new(MemoryCredentialStore::default()));
    let mut payload = BotProtectedPayload::default();
    payload
        .upsert(BotSecretVersion {
            id: "version-1".into(),
            bot_id: "botA1234".into(),
            app_id: "app-1".into(),
            secret: "secret-value".into(),
        })
        .unwrap();
    capability.persist_system("botA1234", &payload).unwrap();

    let selected = BotCredentialRef {
        kind: BotCredentialRefKind::System,
        version: "version-1".into(),
    };
    assert_eq!(
        capability
            .inspect_selected("botA1234", "app-1", Some(&selected))
            .unwrap()
            .secret
            .as_deref(),
        Some("secret-value")
    );
    assert!(
        capability
            .inspect_selected("botA1234", "different-app", Some(&selected))
            .is_err(),
        "a stored credential must not be returned for a different app identity"
    );
}

#[test]
fn missing_selected_reference_does_not_reveal_unselected_secret() {
    let capability = BotCredentialCapability::new(Arc::new(MemoryCredentialStore::default()));
    let mut payload = BotProtectedPayload::default();
    payload
        .upsert(BotSecretVersion {
            id: "version-1".into(),
            bot_id: "botA1234".into(),
            app_id: "app-1".into(),
            secret: "secret-value".into(),
        })
        .unwrap();
    capability.persist_system("botA1234", &payload).unwrap();

    let selected = BotCredentialRef::system("missing-version");
    let result = capability
        .inspect_selected("botA1234", "app-1", Some(&selected))
        .unwrap();
    assert_eq!(result.secret, None);
}

#[test]
fn prepared_replacement_recovers_to_durable_previous_config_and_reclaims_candidate()
-> anyhow::Result<()> {
    let directory = tempfile::tempdir()?;
    let compatibility = local_codec_compatibility();
    let capability = BotCredentialCapability::new(Arc::new(MemoryCredentialStore::default()));
    let mut payload = BotProtectedPayload::default();
    payload.upsert(BotSecretVersion {
        id: "old-version".into(),
        bot_id: "botA1234".into(),
        app_id: "app-1".into(),
        secret: "old-secret".into(),
    })?;
    capability.persist_system("botA1234", &payload)?;

    let mut previous = BotConfigFile::new(
        "botA1234".into(),
        "Bot".into(),
        "workspace".into(),
        "app-1".into(),
    )?;
    previous.selected_ref = Some(BotCredentialRef::system("old-version"));
    crate::bot_config::save_current_config(&directory.path().join("config.toml"), &previous)?;
    let mut candidate = previous.clone();
    candidate.feishu_mut().app_id = "app-2".into();

    let prepared = super::prepare_bot_credentials(
        directory.path(),
        "botA1234",
        &capability,
        CredentialChange {
            previous: &previous,
            candidate,
            secret: BotSecretUpdate::Replace {
                value: "new-secret".into(),
            },
        },
        "replace-before-commit",
        compatibility,
    )?;
    assert!(matches!(prepared, CredentialPrepare::Ready(_)));
    assert!(super::has_credential_journal(directory.path()));
    let journal = super::journal::read_journal(directory.path(), compatibility)?
        .expect("preparation writes a durable journal");
    let candidate_version = journal
        .candidate_version
        .clone()
        .expect("replacement records its candidate credential version");

    let recovered = super::recover_bot_directory(
        directory.path(),
        "botA1234",
        &capability,
        Some(previous.clone()),
        compatibility,
    )?;
    assert_eq!(recovered.decision, CredentialDecision::NotApplied);
    assert_eq!(
        recovered
            .config
            .as_ref()
            .and_then(|config| config.selected_ref.as_ref()),
        previous.selected_ref.as_ref()
    );
    assert!(!super::has_credential_journal(directory.path()));
    assert_eq!(
        capability
            .inspect_selected("botA1234", "app-1", previous.selected_ref.as_ref())?
            .secret
            .as_deref(),
        Some("old-secret")
    );
    assert_eq!(
        capability
            .inspect_selected(
                "botA1234",
                "app-2",
                Some(&BotCredentialRef::system(candidate_version))
            )?
            .secret,
        None
    );
    Ok(())
}

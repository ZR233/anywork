use std::path::Path;

use anyhow::{Result, ensure};
use serde::{Deserialize, Serialize};
use version_migrate::{IntoDomain, Versioned};

use super::VERSION_KEY;
use crate::desired::StudioConfig;
use crate::document_wire::CurrentMainWire;
use crate::toml_schema;
use pl_model::config::AccountConfig;

pub const ENTITY: &str = "studio-config";
/// First main TOML version still supported by official startup maintenance.
pub const FIRST_MAINTAINED_SCHEMA: u32 = 34;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Versioned)]
#[versioned(version = "40.0.0")]
#[serde(transparent)]
pub struct MainDocument(pub CurrentMainWire<AccountConfig>);

impl IntoDomain<MainDocument> for MainDocument {
    fn into_domain(self) -> Self {
        self
    }
}

impl MainDocument {
    pub fn encode(&self) -> Result<String> {
        // TOML retains identity hints; the live grant is read exclusively from protected storage.
        let mut persisted = self.clone();
        for account in persisted.0.models.accounts.values_mut() {
            if let Some(identity) = &mut account.chatgpt_account {
                identity.granted_scopes.clear();
            }
        }
        toml_schema::encode(&persisted, VERSION_KEY)
    }
}

pub fn main_schema_version() -> Result<u32> {
    let version = toml_schema::integer_version(MainDocument::VERSION)
        .map_err(|error| toml_schema::chain_error(ENTITY, error))?;
    if version != crate::STUDIO_CONFIG_SCHEMA_VERSION {
        return Err(toml_schema::chain_error(
            ENTITY,
            anyhow::anyhow!("MainDocument schema does not match STUDIO_CONFIG_SCHEMA_VERSION"),
        ));
    }
    Ok(version)
}

pub fn decode_main(path: &Path, content: &str) -> Result<MainDocument> {
    let target = main_schema_version()?;
    let table = toml_schema::parse(path, content, ENTITY, target)?;
    let source = toml_schema::integer_header(&table, VERSION_KEY);
    if source.is_some_and(|version| (FIRST_MAINTAINED_SCHEMA..target).contains(&version)) {
        return Err(super::LegacyDocument {
            path: path.to_owned(),
            entity: ENTITY,
            source_version: source,
            target_version: target,
        }
        .into());
    }
    toml_schema::decode_current_table(path, table, ENTITY, VERSION_KEY)
}

impl MainDocument {
    pub fn into_desired_config(
        self,
        system_profile_ids: impl Fn() -> pl_protocol::Result<std::collections::BTreeSet<String>>,
    ) -> Result<StudioConfig> {
        let mut value = toml::Value::try_from(self)?;
        value
            .as_table_mut()
            .ok_or_else(|| anyhow::anyhow!("config DTO is not a table"))?
            .insert(
                VERSION_KEY.into(),
                i64::from(crate::STUDIO_CONFIG_SCHEMA_VERSION).into(),
            );
        let config: StudioConfig = value.try_into()?;
        ensure!(
            config
                .models
                .accounts
                .values()
                .all(|account| account.bearer_token.is_none()),
            "current config forbids inline credentials"
        );
        config.validate_declarations(system_profile_ids)?;
        Ok(config)
    }
}

pub fn main_from_config(config: &StudioConfig) -> Result<MainDocument> {
    let mut value = toml::Value::try_from(config)?;
    value
        .as_table_mut()
        .ok_or_else(|| anyhow::anyhow!("config is not a table"))?
        .remove(VERSION_KEY);
    value.try_into().map_err(Into::into)
}

pub fn parse_current_config(
    content: &str,
    system_profile_ids: impl Fn() -> pl_protocol::Result<std::collections::BTreeSet<String>>,
) -> pl_protocol::Result<StudioConfig> {
    let document = decode_main(Path::new(crate::STUDIO_CONFIG_FILE_NAME), content)
        .map_err(|error| pl_protocol::PureError::ConfigError(error.to_string()))?;
    document
        .into_desired_config(system_profile_ids)
        .map_err(|error| pl_protocol::PureError::ConfigError(error.to_string()))
}

pub fn serialize_persisted_config(config: &StudioConfig) -> pl_protocol::Result<String> {
    let mut persisted = config.clone();
    clear_inline_credentials(&mut persisted);
    main_from_config(&persisted)
        .and_then(|document| document.encode())
        .map_err(|error| {
            pl_protocol::PureError::ConfigError(format!(
                "failed to serialize Studio config: {error}"
            ))
        })
}

/// Same-schema maintenance: change only names whose original value still matches the snapshot.
/// Parsing errors are deliberately redacted: this file can contain sensitive configuration.
pub fn render_account_name_edits(
    source: &str,
    previous: &StudioConfig,
    next: &StudioConfig,
) -> Result<String> {
    let mut edited = source
        .parse::<toml_edit::DocumentMut>()
        .map_err(|_| anyhow::anyhow!("invalid main document during account name migration"))?;
    for (id, account) in &next.models.accounts {
        let old = previous
            .models
            .accounts
            .get(id)
            .ok_or_else(|| anyhow::anyhow!("account changed during name migration"))?;
        if old.name == account.name {
            continue;
        }
        let item = edited
            .get_mut("models")
            .and_then(|models| models.get_mut("accounts"))
            .and_then(|accounts| accounts.get_mut(id.as_str()))
            .and_then(|account| account.get_mut("name"))
            .ok_or_else(|| anyhow::anyhow!("account name field changed during migration"))?;
        ensure!(
            item.as_str() == Some(old.name.as_str()),
            "account name changed during migration; existing file preserved"
        );
        crate::account_names::replace_name_value(item, &account.name);
    }
    Ok(edited.to_string())
}

fn clear_inline_credentials(config: &mut StudioConfig) {
    for account in config.models.accounts.values_mut() {
        account.bearer_token = None;
    }
}

#[cfg(test)]
mod speech_tests {
    use super::*;
    use crate::AccountId;
    use pl_studio_protocol::StudioReadAloudVoice;

    #[test]
    fn speech_preferences_round_trip_and_older_documents_get_defaults() -> Result<()> {
        let mut config = StudioConfig::default_config()?;
        let defaults = serialize_persisted_config(&config)?;
        assert!(!defaults.contains("[ui]"));
        let decoded = parse_current_config(&defaults, || Ok(Default::default()))?;
        assert_eq!(decoded.ui.speech_input_account_id, None);
        assert_eq!(decoded.ui.read_aloud_account_id, None);
        assert_eq!(decoded.ui.read_aloud_voice, StudioReadAloudVoice::Stella);
        assert!(decoded.ui.interaction_sound && decoded.ui.keep_screen_awake);

        config.ui.speech_input_account_id = Some(AccountId::new("previously-removed-input")?);
        config.ui.read_aloud_account_id = Some(AccountId::new("previously-removed-output")?);
        config.ui.read_aloud_voice = StudioReadAloudVoice::Tide;
        config.ui.interaction_sound = false;
        config.ui.keep_screen_awake = false;
        config.ui.follow_active_turn = false;
        let stored = serialize_persisted_config(&config)?;
        assert_eq!(
            parse_current_config(&stored, || Ok(Default::default()))?.ui,
            config.ui
        );
        let invalid = stored.replace(
            r#"read_aloud_voice = "tide""#,
            r#"read_aloud_voice = "bad""#,
        );
        assert_ne!(stored, invalid);
        assert!(parse_current_config(&invalid, || Ok(Default::default())).is_err());
        Ok(())
    }
}

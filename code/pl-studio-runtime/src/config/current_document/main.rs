use std::path::Path;

use anyhow::{Result, ensure};
use serde::{Deserialize, Serialize};
use version_migrate::{IntoDomain, Versioned};

use super::VERSION_KEY;
use crate::config::document_wire::MainWire;
use crate::toml_schema;
use pl_model::config::AccountConfig;

const ENTITY: &str = "studio-config";

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Versioned)]
#[versioned(version = "36.0.0")]
#[serde(transparent)]
pub(in crate::config) struct MainDocument(pub(in crate::config) MainWire<AccountConfig>);

impl IntoDomain<MainDocument> for MainDocument {
    fn into_domain(self) -> Self {
        self
    }
}

impl MainDocument {
    pub(in crate::config) fn into_config(self) -> Result<crate::config::StudioConfig> {
        let mut value = toml::Value::try_from(self)?;
        value
            .as_table_mut()
            .ok_or_else(|| anyhow::anyhow!("config DTO is not a table"))?
            .insert(
                VERSION_KEY.into(),
                i64::from(crate::config::STUDIO_CONFIG_SCHEMA_VERSION).into(),
            );
        let config: crate::config::StudioConfig = value.try_into()?;
        ensure!(
            config
                .models
                .accounts
                .values()
                .all(|account| account.bearer_token.is_none()),
            "current config forbids inline credentials"
        );
        config.validate_declarations()?;
        Ok(config)
    }

    pub(in crate::config) fn from_config(config: &crate::config::StudioConfig) -> Result<Self> {
        let mut value = toml::Value::try_from(config)?;
        value
            .as_table_mut()
            .ok_or_else(|| anyhow::anyhow!("config is not a table"))?
            .remove(VERSION_KEY);
        value.try_into().map_err(Into::into)
    }

    pub(in crate::config) fn encode(&self) -> Result<String> {
        toml_schema::encode(self, VERSION_KEY)
    }
}

pub(in crate::config) fn main_schema_version() -> Result<u32> {
    let version = toml_schema::integer_version(MainDocument::VERSION)
        .map_err(|error| toml_schema::chain_error(ENTITY, error))?;
    if version != crate::config::STUDIO_CONFIG_SCHEMA_VERSION {
        return Err(toml_schema::chain_error(
            ENTITY,
            anyhow::anyhow!("MainDocument schema does not match STUDIO_CONFIG_SCHEMA_VERSION"),
        ));
    }
    Ok(version)
}

pub(in crate::config) fn decode_main(path: &Path, content: &str) -> Result<MainDocument> {
    main_schema_version()?;
    toml_schema::decode_current(path, content, ENTITY, VERSION_KEY)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn current_main_codec_never_admits_historical_or_unknown_headers() -> Result<()> {
        let config = crate::config::StudioConfig::default_config()?;
        let encoded = MainDocument::from_config(&config)?.encode()?;
        let original: toml::Table = toml::from_str(&encoded)?;
        assert_eq!(original[VERSION_KEY].as_integer(), Some(36));
        assert_eq!(
            decode_main(Path::new("current.toml"), &encoded)?.into_config()?,
            config
        );
        for version in (18..36).chain([0, -1, 37]) {
            let mut table = original.clone();
            table.insert(VERSION_KEY.into(), version.into());
            assert!(
                decode_main(Path::new("not-current.toml"), &toml::to_string(&table)?).is_err(),
                "version {version} must not reach a historical chain"
            );
        }
        let mut table = original.clone();
        table.remove(VERSION_KEY);
        assert!(decode_main(Path::new("missing.toml"), &toml::to_string(&table)?).is_err());
        table.insert(VERSION_KEY.into(), "36.0.0".into());
        assert!(decode_main(Path::new("semver.toml"), &toml::to_string(&table)?).is_err());
        let mut table = original;
        table.insert("unknown_current_field".into(), true.into());
        assert!(decode_main(Path::new("unknown.toml"), &toml::to_string(&table)?).is_err());
        Ok(())
    }
}

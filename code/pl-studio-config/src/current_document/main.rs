use std::path::Path;

use anyhow::Result;
use serde::{Deserialize, Serialize};
use version_migrate::{IntoDomain, Versioned};

use super::VERSION_KEY;
use crate::document_wire::MainWire;
use crate::toml_schema;
use pl_model::config::AccountConfig;

pub const ENTITY: &str = "studio-config";
/// First main TOML version still supported by official startup maintenance.
pub const FIRST_MAINTAINED_SCHEMA: u32 = 34;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Versioned)]
#[versioned(version = "36.0.0")]
#[serde(transparent)]
pub struct MainDocument(pub MainWire<AccountConfig>);

impl IntoDomain<MainDocument> for MainDocument {
    fn into_domain(self) -> Self {
        self
    }
}

impl MainDocument {
    pub fn encode(&self) -> Result<String> {
        toml_schema::encode(self, VERSION_KEY)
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

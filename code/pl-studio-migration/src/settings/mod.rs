pub mod history;
pub mod migration;
pub mod payload;

use version_migrate::{IntoDomain, Versioned};

use crate::toml_store::RevisionedDocument;

pub const ENTITY: &str = "settings";
pub const VERSION_KEY: &str = "schemaVersion";

#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct SettingEntry {
    pub key: String,
    pub value: String,
    pub updated_at: i64,
}

#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize, Versioned)]
#[versioned(version = "2.0.0")]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct SettingsDocument {
    pub revision: u64,
    pub entries: Vec<SettingEntry>,
}

pub fn current_version() -> anyhow::Result<u32> {
    crate::toml_schema::integer_version(SettingsDocument::VERSION)
}

impl IntoDomain<SettingsDocument> for SettingsDocument {
    fn into_domain(self) -> SettingsDocument {
        self
    }
}

impl RevisionedDocument for SettingsDocument {
    const KIND: &'static str = "Studio settings";
    const VERSION_KEY: &'static str = VERSION_KEY;

    fn revision_mut(&mut self) -> &mut u64 {
        &mut self.revision
    }
}

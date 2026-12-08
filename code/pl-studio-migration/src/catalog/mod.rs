pub mod schema;
pub mod validation;

use version_migrate::Versioned;

use crate::records::{AgentDirectoryRecord, SessionDirectoryRecord};
use crate::toml_store::RevisionedDocument;

#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct CatalogDocument {
    pub revision: u64,
    pub sessions: Vec<SessionDirectoryRecord>,
    pub agents: Vec<AgentDirectoryRecord>,
}

impl Versioned for CatalogDocument {
    const VERSION: &'static str = schema::CatalogV9::VERSION;
}

impl RevisionedDocument for CatalogDocument {
    const KIND: &'static str = "Studio catalog";
    const VERSION_KEY: &'static str = schema::SCHEMA_KEY;

    fn revision_mut(&mut self) -> &mut u64 {
        &mut self.revision
    }
}

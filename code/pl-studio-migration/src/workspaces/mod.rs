pub mod schema;

use pl_studio_protocol::{WorkspaceKind, WorkspaceRecord};
use version_migrate::Versioned;

use crate::toml_store::RevisionedDocument;

#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct WorkspaceEntry {
    pub id: String,
    pub kind: WorkspaceKind,
    pub name: String,
    pub path: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ssh_alias: Option<String>,
    pub created_at: i64,
    pub updated_at: i64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_opened_at: Option<i64>,
    #[serde(default)]
    pub closed: bool,
}

impl WorkspaceEntry {
    pub fn project(&self) -> WorkspaceRecord {
        WorkspaceRecord::from_directory_projection(
            self.id.clone(),
            self.kind,
            self.name.clone(),
            self.path.clone(),
            self.ssh_alias.clone(),
            self.updated_at,
        )
    }
}

#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct WorkspacesDocument {
    pub revision: u64,
    pub workspaces: Vec<WorkspaceEntry>,
}

impl Versioned for WorkspacesDocument {
    const VERSION: &'static str = <schema::WorkspacesV2 as Versioned>::VERSION;
}

impl RevisionedDocument for WorkspacesDocument {
    const KIND: &'static str = "Studio workspaces";
    const VERSION_KEY: &'static str = schema::SCHEMA_KEY;

    fn revision_mut(&mut self) -> &mut u64 {
        &mut self.revision
    }
}

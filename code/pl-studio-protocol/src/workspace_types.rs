use serde::{Deserialize, Serialize};

use crate::WorkspaceKind;

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct WorkspaceRecord {
    pub id: String,
    pub kind: WorkspaceKind,
    pub name: String,
    pub path: String,
    pub ssh_alias: Option<String>,
    pub updated_at: i64,
}

impl WorkspaceRecord {
    pub fn from_directory_projection(
        id: impl Into<String>,
        kind: WorkspaceKind,
        name: impl Into<String>,
        path: impl Into<String>,
        ssh_alias: Option<String>,
        updated_at: i64,
    ) -> Self {
        Self {
            id: id.into(),
            kind,
            name: name.into(),
            path: path.into(),
            ssh_alias,
            updated_at,
        }
    }
}

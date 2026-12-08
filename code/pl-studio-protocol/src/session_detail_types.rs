use serde::{Deserialize, Serialize};
use utoipa::ToSchema;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub enum SessionDetailKind {
    Plan,
    Interactions,
    Todo,
    Workflow,
    ActiveSkills,
    ActiveMcpServers,
    ActiveLspServers,
}

/// A byte window of the selected field's JSON, identified by its metadata cut.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct SessionDetailWindow {
    pub owner_epoch: String,
    pub revision: u64,
    pub offset: u64,
    pub total_bytes: u64,
    pub bytes: Vec<u8>,
}

//! Explicit FRB wire types for ordinary Studio observations.

use crate::api::studio::statistics::types::agent::{
    BridgeAgentKey, BridgeAgentStatisticsSnapshot, BridgeTokenSpeedSnapshot,
};
use crate::api::studio::types::{
    BridgeAgentDirectoryState, BridgeAgentProfilesStateSnapshot, BridgeBotsStateSnapshot,
    BridgeChildInteractionsState, BridgeLspStateSnapshot, BridgeMcpCatalogSnapshot, BridgeMcpScope,
    BridgeModelCatalogStateSnapshot, BridgePersistenceQueueStateSnapshot,
    BridgePersistenceStateSnapshot, BridgeProjectDirectoryState, BridgeRecoveryStateSnapshot,
    BridgeSessionAgentsState, BridgeSessionCostsSnapshot, BridgeSettingsConfigStateSnapshot,
    BridgeSkillsStateSnapshot, BridgeThreadLspStateSnapshot, BridgeThreadMcpStateSnapshot,
    BridgeThreadModeCatalogSnapshot, BridgeUpdaterStateSnapshot,
};

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BridgeObservationRequest {
    AgentStatistics(BridgeAgentKey),
    TokenSpeed(BridgeAgentKey),
    RecoveryState,
    ProjectDirectory,
    AgentDirectory,
    SessionAgents { session_id: String },
    SettingsConfig,
    ModelCatalog,
    McpCatalog { scope: BridgeMcpScope },
    ThreadMcp { thread_id: String },
    ThreadLsp { thread_id: String },
    Lsp,
    Skills { workspace_id: String },
    ThreadModeCatalog,
    SessionCosts { session_id: String },
    ChildInteractions { host_thread_id: String },
    Updater,
    Persistence,
    PersistenceQueue,
    AgentProfiles,
    Bots,
}

#[derive(Debug, Clone, PartialEq)]
pub enum BridgeObservationValue {
    AgentStatistics(Box<BridgeAgentStatisticsSnapshot>),
    TokenSpeed(BridgeTokenSpeedSnapshot),
    RecoveryState(BridgeRecoveryStateSnapshot),
    ProjectDirectory(BridgeProjectDirectoryState),
    AgentDirectory(BridgeAgentDirectoryState),
    SessionAgents(BridgeSessionAgentsState),
    SettingsConfig(Box<BridgeSettingsConfigStateSnapshot>),
    ModelCatalog(Box<BridgeModelCatalogStateSnapshot>),
    McpCatalog(BridgeMcpCatalogSnapshot),
    ThreadMcp(BridgeThreadMcpStateSnapshot),
    ThreadLsp(BridgeThreadLspStateSnapshot),
    Lsp(BridgeLspStateSnapshot),
    Skills(BridgeSkillsStateSnapshot),
    ThreadModeCatalog(BridgeThreadModeCatalogSnapshot),
    SessionCosts(Box<BridgeSessionCostsSnapshot>),
    ChildInteractions(Box<BridgeChildInteractionsState>),
    Updater(BridgeUpdaterStateSnapshot),
    Persistence(BridgePersistenceStateSnapshot),
    PersistenceQueue(Box<BridgePersistenceQueueStateSnapshot>),
    AgentProfiles(Box<BridgeAgentProfilesStateSnapshot>),
    Bots(Box<BridgeBotsStateSnapshot>),
}

/// An authoritative source revision scoped to its owner and canonical resource.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BridgeObservationStamp {
    /// JSON array of the stable export ID followed by the source's ordered key parts.
    pub resource_key: String,
    pub owner_epoch: String,
    pub revision: u64,
}

#[derive(Debug, Clone, PartialEq)]
pub enum BridgeObservationFrame {
    Snapshot {
        stamp: BridgeObservationStamp,
        value: Box<BridgeObservationValue>,
    },
    /// Permanent domain deletion. Some owners do not publish a deletion revision.
    Deleted {
        resource_key: String,
        owner_epoch: String,
        revision: Option<u64>,
    },
    /// Transport ended, distinct from a domain deletion or a typed error.
    Closed,
}

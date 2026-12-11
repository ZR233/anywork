//! FRB DTO for the Studio shutdown report.
//!
//! Mirrors the runtime protocol shape (`StudioShutdownReport`), including each owner's typed
//! close status, release evidence and issues.

use serde::{Deserialize, Serialize};

use super::runtime::BridgeStateError;

/// The first desktop exit request fixes whether a prepared update restarts the app.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub enum BridgeExitIntent {
    Exit,
    UpdateRestart { version: String },
}

/// Installer handoff is independent of the reliable runtime shutdown result.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(tag = "kind", content = "data", rename_all = "camelCase")]
pub enum BridgeUpdateHandoff {
    NotRequested,
    Launched { version: String },
    Failed { error: BridgeStateError },
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct BridgeExitReport {
    pub shutdown: BridgeShutdownReport,
    pub update_handoff: BridgeUpdateHandoff,
}

/// Shutdown result classification.
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub enum BridgeShutdownOutcome {
    NotStarted,
    Clean,
    Degraded,
}

/// Pending reliable-persistence state observed during shutdown.
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(tag = "kind", content = "data", rename_all = "camelCase")]
pub enum BridgePendingPersistence {
    Unknown,
    Pending { count: u64 },
    Drained,
}

/// One aggregated shutdown-stage diagnostic.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct BridgeShutdownIssue {
    pub stage: String,
    pub code: String,
    pub message: String,
    pub retryable: bool,
    pub correlation_id: String,
}

/// Stable identity of the original resource owner, optionally scoped to an incarnation.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct BridgeShutdownResourceId {
    pub domain: BridgeShutdownResourceDomain,
    pub owner_id: String,
    pub agent_id: Option<String>,
    pub epoch: Option<String>,
    pub resource_id: Option<String>,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub enum BridgeShutdownResourceDomain {
    Runtime,
    Lifecycle,
    Session,
    Thread,
    Program,
    Acp,
    ReliableDelivery,
    Observation,
    Directory,
    Current,
    History,
    Calls,
    ProductDatabase,
    CallsDatabase,
    RunExport,
    LocalExecutor,
    RemoteExecutor,
    Mcp,
    Lsp,
    Ssh,
    Authentication,
    Catalog,
    Titles,
    Recovery,
    Bot,
    Bridge,
    Update,
    InstanceLock,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub enum BridgeShutdownOperation {
    SealAdmission,
    RequestStop,
    Settle,
    FlushThrough,
    Finalize,
    Close,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub enum BridgeCloseStatus {
    Closed,
    Failed,
    Blocked,
    TimedOut,
    NotStarted,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub enum BridgeReleaseState {
    Released,
    Retained,
    Unknown,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub enum BridgeShutdownIssueCode {
    Thread,
    ThreadAssembly,
    Program,
    TaskPanicked,
    TaskCancelled,
    Observation,
    Storage,
    Database,
    Io,
    PersistenceGap,
    DeadlineExceeded,
    Unclassified,
}

/// The owning domain's issue, distinct from the aggregate stage diagnostic.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct BridgeResourceShutdownIssue {
    pub code: BridgeShutdownIssueCode,
    pub source_code: Option<String>,
    pub correlation_id: Option<String>,
    pub retryable: bool,
    pub message: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct BridgeResourceCloseReport {
    pub resource: BridgeShutdownResourceId,
    pub operation: BridgeShutdownOperation,
    pub status: BridgeCloseStatus,
    pub release: BridgeReleaseState,
    pub blocked_by: Vec<BridgeShutdownResourceId>,
    pub issues: Vec<BridgeResourceShutdownIssue>,
    pub elapsed_ms: u64,
    pub remaining_ms: Option<u64>,
}

/// Result of `shutdown_runtime(remaining_ms)`.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct BridgeShutdownReport {
    pub outcome: BridgeShutdownOutcome,
    pub issues: Vec<BridgeShutdownIssue>,
    pub resources: Vec<BridgeResourceCloseReport>,
    pub persistence: BridgePendingPersistence,
}

impl BridgeShutdownReport {
    pub(crate) fn not_started() -> Self {
        Self {
            outcome: BridgeShutdownOutcome::NotStarted,
            issues: Vec::new(),
            resources: Vec::new(),
            persistence: BridgePendingPersistence::Drained,
        }
    }

    pub(crate) fn is_clean(&self) -> bool {
        matches!(self.outcome, BridgeShutdownOutcome::Clean)
    }
}

/// 一次关机进度的精确阶段状态；只有持久化刷新阶段携带 pending commit 数。
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(tag = "kind", content = "data", rename_all = "camelCase")]
pub enum BridgeShutdownProgress {
    StoppingSubscriptions,
    CancellingTurns,
    FlushingPersistence { pending_commits: u64 },
    StoppingAgents,
    StoppingMcp,
    StoppingLsp,
    ClosingStores,
    Stopped,
}

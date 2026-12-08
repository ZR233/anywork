use crate::StateError;
use serde::{Deserialize, Serialize};

/// Safe startup recovery metadata; original configuration and credentials never enter this DTO.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct StudioStartupRecovery {
    pub backup_path: String,
    pub reason: String,
    pub created_at: i64,
}

/// Studio runtime 当前活动 turn。
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct StudioActiveTurn {
    pub thread_id: String,
    pub turn_id: String,
}

/// Studio runtime 的 canonical 生命周期状态。
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(tag = "kind", content = "data", rename_all = "camelCase")]
pub enum StudioRuntimeLifecycleState {
    Uninitialized(UninitializedStudioRuntime),
    Initializing(InitializingStudioRuntime),
    Ready(ReadyStudioRuntime),
    ShuttingDown(ShuttingDownStudioRuntime),
    Stopped(StoppedStudioRuntime),
    Failed(FailedStudioRuntime),
}

/// Studio runtime 状态种类的只读投影。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StudioRuntimeStateKind {
    Uninitialized,
    Initializing,
    Ready,
    ShuttingDown,
    Stopped,
    Failed,
}

impl StudioRuntimeLifecycleState {
    pub fn kind(&self) -> StudioRuntimeStateKind {
        match self {
            Self::Uninitialized(_) => StudioRuntimeStateKind::Uninitialized,
            Self::Initializing(_) => StudioRuntimeStateKind::Initializing,
            Self::Ready(_) => StudioRuntimeStateKind::Ready,
            Self::ShuttingDown(_) => StudioRuntimeStateKind::ShuttingDown,
            Self::Stopped(_) => StudioRuntimeStateKind::Stopped,
            Self::Failed(_) => StudioRuntimeStateKind::Failed,
        }
    }

    pub fn updated_at(&self) -> i64 {
        match self {
            Self::Uninitialized(state) => state.created_at(),
            Self::Initializing(state) => state.started_at(),
            Self::Ready(state) => state.ready_at(),
            Self::ShuttingDown(state) => state.started_at(),
            Self::Stopped(state) => state.stopped_at(),
            Self::Failed(state) => state.failed_at(),
        }
    }

    pub fn is_ready(&self) -> bool {
        matches!(self, Self::Ready(_))
    }

    pub fn is_stopped(&self) -> bool {
        matches!(self, Self::Stopped(_))
    }
}

/// UI 与 adapter 读取的完整 runtime 聚合快照。
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct StudioRuntimeSnapshot {
    pub revision: u64,
    pub state: StudioRuntimeLifecycleState,
    pub active_turns: Vec<StudioActiveTurn>,
    pub startup_recovery: Option<StudioStartupRecovery>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct FailedStudioRuntime {
    pub failed_at: i64,
    pub error: StateError,
}

impl FailedStudioRuntime {
    pub fn new(failed_at: i64, error: StateError) -> Self {
        Self { failed_at, error }
    }

    pub fn failed_at(&self) -> i64 {
        self.failed_at
    }

    pub fn error(&self) -> &StateError {
        &self.error
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct InitializingStudioRuntime {
    pub started_at: i64,
}

impl InitializingStudioRuntime {
    pub fn new(started_at: i64) -> Self {
        Self { started_at }
    }

    pub fn started_at(&self) -> i64 {
        self.started_at
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ReadyStudioRuntime {
    pub ready_at: i64,
}

impl ReadyStudioRuntime {
    pub fn new(ready_at: i64) -> Self {
        Self { ready_at }
    }

    pub fn ready_at(&self) -> i64 {
        self.ready_at
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ShuttingDownStudioRuntime {
    pub started_at: i64,
}

impl ShuttingDownStudioRuntime {
    pub fn new(started_at: i64) -> Self {
        Self { started_at }
    }

    pub fn started_at(&self) -> i64 {
        self.started_at
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct StoppedStudioRuntime {
    pub stopped_at: i64,
}

impl StoppedStudioRuntime {
    pub fn new(stopped_at: i64) -> Self {
        Self { stopped_at }
    }

    pub fn stopped_at(&self) -> i64 {
        self.stopped_at
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct UninitializedStudioRuntime {
    pub created_at: i64,
}

impl UninitializedStudioRuntime {
    pub fn new(created_at: i64) -> Self {
        Self { created_at }
    }

    pub fn created_at(&self) -> i64 {
        self.created_at
    }
}

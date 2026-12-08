//! Studio runtime 自身生命周期；状态修改只能通过领域命令。

use std::sync::{Arc, Mutex};

use crate::StateError;
use thiserror::Error;

use crate::studio::ids::unix_seconds;

pub use pl_studio_protocol::runtime_state_types::{
    FailedStudioRuntime, InitializingStudioRuntime, ReadyStudioRuntime, ShuttingDownStudioRuntime,
    StoppedStudioRuntime, StudioActiveTurn, StudioRuntimeLifecycleState, StudioRuntimeSnapshot,
    StudioRuntimeStateKind, UninitializedStudioRuntime,
};

/// 可以改变 runtime 生命周期的命令。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum StudioRuntimeCommand {
    BeginInitialize {
        expected_revision: u64,
        at: i64,
    },
    FinishInitialize {
        expected_revision: u64,
        at: i64,
    },
    BeginShutdown {
        expected_revision: u64,
        at: i64,
    },
    FinishShutdown {
        expected_revision: u64,
        at: i64,
    },
    FailShutdown {
        expected_revision: u64,
        at: i64,
        error: StateError,
    },
}

impl StudioRuntimeCommand {
    fn expected_revision(&self) -> u64 {
        match self {
            Self::BeginInitialize {
                expected_revision, ..
            }
            | Self::FinishInitialize {
                expected_revision, ..
            }
            | Self::BeginShutdown {
                expected_revision, ..
            }
            | Self::FinishShutdown {
                expected_revision, ..
            }
            | Self::FailShutdown {
                expected_revision, ..
            } => *expected_revision,
        }
    }
}

/// runtime 生命周期的纯转换结果。
#[derive(Debug, Clone, PartialEq, Eq)]
struct StudioRuntimeTransitionDecision {
    pub next_state: StudioRuntimeLifecycleState,
    pub changed: bool,
}

/// runtime 生命周期转换错误。
#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub(in crate::studio) enum StudioRuntimeTransitionError {
    #[error("Studio runtime revision is stale: expected {expected}, actual {actual}")]
    StaleRevision {
        expected: u64,
        actual: u64,
        command: StudioRuntimeCommand,
    },
    #[error("Studio runtime in {current:?} rejects command {command:?}")]
    IllegalTransition {
        current: StudioRuntimeStateKind,
        command: StudioRuntimeCommand,
    },
}

trait RuntimeSnapshotExt {
    fn decide(
        &self,
        command: StudioRuntimeCommand,
    ) -> Result<StudioRuntimeTransitionDecision, StudioRuntimeTransitionError>;
}

impl RuntimeSnapshotExt for StudioRuntimeSnapshot {
    fn decide(
        &self,
        command: StudioRuntimeCommand,
    ) -> Result<StudioRuntimeTransitionDecision, StudioRuntimeTransitionError> {
        if command.expected_revision() != self.revision {
            return Err(StudioRuntimeTransitionError::StaleRevision {
                expected: command.expected_revision(),
                actual: self.revision,
                command,
            });
        }
        let next_state = match (&self.state, &command) {
            (
                StudioRuntimeLifecycleState::Uninitialized(_)
                | StudioRuntimeLifecycleState::Stopped(_)
                | StudioRuntimeLifecycleState::Failed(_),
                StudioRuntimeCommand::BeginInitialize { at, .. },
            ) => StudioRuntimeLifecycleState::Initializing(InitializingStudioRuntime::new(*at)),
            (
                StudioRuntimeLifecycleState::Initializing(_),
                StudioRuntimeCommand::FinishInitialize { at, .. },
            ) => StudioRuntimeLifecycleState::Ready(ReadyStudioRuntime::new(*at)),
            (
                StudioRuntimeLifecycleState::Ready(_) | StudioRuntimeLifecycleState::Failed(_),
                StudioRuntimeCommand::BeginShutdown { at, .. },
            ) => StudioRuntimeLifecycleState::ShuttingDown(ShuttingDownStudioRuntime::new(*at)),
            (
                StudioRuntimeLifecycleState::ShuttingDown(_),
                StudioRuntimeCommand::FinishShutdown { at, .. },
            ) => StudioRuntimeLifecycleState::Stopped(StoppedStudioRuntime::new(*at)),
            (
                StudioRuntimeLifecycleState::ShuttingDown(_),
                StudioRuntimeCommand::FailShutdown { at, error, .. },
            ) => StudioRuntimeLifecycleState::Failed(FailedStudioRuntime::new(*at, error.clone())),
            _ => {
                return Err(StudioRuntimeTransitionError::IllegalTransition {
                    current: self.state.kind(),
                    command,
                });
            }
        };
        Ok(StudioRuntimeTransitionDecision {
            changed: next_state != self.state,
            next_state,
        })
    }
}

/// 进程内 runtime 状态 owner。
#[derive(Debug, Clone)]
pub struct StudioRuntimeState {
    inner: Arc<Mutex<StudioRuntimeSnapshot>>,
}

impl StudioRuntimeState {
    pub fn new() -> Self {
        Self {
            inner: Arc::new(Mutex::new(StudioRuntimeSnapshot {
                revision: 0,
                state: StudioRuntimeLifecycleState::Uninitialized(UninitializedStudioRuntime::new(
                    unix_seconds(),
                )),
                active_turns: Vec::new(),
                startup_recovery: None,
            })),
        }
    }

    pub fn snapshot(&self) -> StudioRuntimeSnapshot {
        self.inner
            .lock()
            .expect("runtime state mutex poisoned")
            .clone()
    }

    pub(in crate::studio) fn apply(
        &self,
        command: StudioRuntimeCommand,
    ) -> Result<StudioRuntimeSnapshot, StudioRuntimeTransitionError> {
        let mut current = self.inner.lock().expect("runtime state mutex poisoned");
        let decision = current.decide(command)?;
        if decision.changed {
            current.revision = current.revision.saturating_add(1);
            current.state = decision.next_state;
        }
        Ok(current.clone())
    }
}

impl Default for StudioRuntimeState {
    fn default() -> Self {
        Self::new()
    }
}

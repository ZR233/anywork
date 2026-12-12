//! core lifecycle 快照桥接。

use crate::api::studio::types::*;
use pl_studio_runtime::*;

pub(crate) fn runtime_snapshot(snapshot: StudioRuntimeSnapshot) -> RuntimeSnapshot {
    RuntimeSnapshot {
        revision: snapshot.revision,
        startup_recovery: snapshot
            .startup_recovery
            .map(|report| BridgeStartupRecovery {
                backup_path: report.backup_path,
                reason: report.reason,
                created_at: report.created_at,
            }),
        state: match snapshot.state {
            StudioRuntimeLifecycleState::Uninitialized(state) => {
                BridgeRuntimeState::Uninitialized(BridgeRuntimeTimestamp {
                    at: state.created_at(),
                })
            }
            StudioRuntimeLifecycleState::Initializing(state) => {
                BridgeRuntimeState::Initializing(BridgeRuntimeTimestamp {
                    at: state.started_at(),
                })
            }
            StudioRuntimeLifecycleState::Ready(state) => {
                BridgeRuntimeState::Ready(BridgeRuntimeTimestamp {
                    at: state.ready_at(),
                })
            }
            StudioRuntimeLifecycleState::ShuttingDown(state) => {
                BridgeRuntimeState::ShuttingDown(BridgeRuntimeTimestamp {
                    at: state.started_at(),
                })
            }
            StudioRuntimeLifecycleState::Stopped(state) => {
                BridgeRuntimeState::Stopped(BridgeRuntimeTimestamp {
                    at: state.stopped_at(),
                })
            }
            StudioRuntimeLifecycleState::Failed(state) => {
                BridgeRuntimeState::Failed(BridgeFailedRuntimeState {
                    failed_at: state.failed_at(),
                    error: state.error().into(),
                })
            }
        },
        active_turns: snapshot
            .active_turns
            .into_iter()
            .map(|turn| BridgeActiveTurn {
                thread_id: turn.thread_id,
                turn_id: turn.turn_id,
            })
            .collect(),
    }
}

/// Converts the runtime shutdown report into its FRB mirror without reinterpreting success.
pub(crate) fn bridge_shutdown_report(report: StudioShutdownReport) -> BridgeShutdownReport {
    BridgeShutdownReport {
        outcome: match report.outcome {
            StudioShutdownOutcome::NotStarted => BridgeShutdownOutcome::NotStarted,
            StudioShutdownOutcome::Clean => BridgeShutdownOutcome::Clean,
            StudioShutdownOutcome::Degraded => BridgeShutdownOutcome::Degraded,
        },
        issues: report
            .issues
            .into_iter()
            .map(|issue| BridgeShutdownIssue {
                stage: issue.stage,
                code: issue.code,
                message: issue.message,
                retryable: issue.retryable,
                correlation_id: issue.correlation_id,
            })
            .collect(),
        resources: report
            .resources
            .into_iter()
            .map(bridge_resource_close_report)
            .collect(),
        persistence: match report.persistence {
            StudioPendingPersistence::Unknown => BridgePendingPersistence::Unknown,
            StudioPendingPersistence::Pending { count } => {
                BridgePendingPersistence::Pending { count }
            }
            StudioPendingPersistence::Drained => BridgePendingPersistence::Drained,
        },
    }
}

fn bridge_resource_close_report(report: ResourceCloseReport) -> BridgeResourceCloseReport {
    BridgeResourceCloseReport {
        resource: bridge_shutdown_resource_id(report.resource),
        operation: match report.operation {
            ShutdownOperation::SealAdmission => BridgeShutdownOperation::SealAdmission,
            ShutdownOperation::RequestStop => BridgeShutdownOperation::RequestStop,
            ShutdownOperation::Settle => BridgeShutdownOperation::Settle,
            ShutdownOperation::FlushThrough => BridgeShutdownOperation::FlushThrough,
            ShutdownOperation::Finalize => BridgeShutdownOperation::Finalize,
            ShutdownOperation::Close => BridgeShutdownOperation::Close,
        },
        status: match report.status {
            CloseStatus::Closed => BridgeCloseStatus::Closed,
            CloseStatus::Failed => BridgeCloseStatus::Failed,
            CloseStatus::Blocked => BridgeCloseStatus::Blocked,
            CloseStatus::TimedOut => BridgeCloseStatus::TimedOut,
            CloseStatus::NotStarted => BridgeCloseStatus::NotStarted,
        },
        release: match report.release {
            ReleaseState::Released => BridgeReleaseState::Released,
            ReleaseState::Retained => BridgeReleaseState::Retained,
            ReleaseState::Unknown => BridgeReleaseState::Unknown,
        },
        blocked_by: report
            .blocked_by
            .into_iter()
            .map(bridge_shutdown_resource_id)
            .collect(),
        issues: report
            .issues
            .into_iter()
            .map(|issue| BridgeResourceShutdownIssue {
                code: match issue.code {
                    ShutdownIssueCode::Thread => BridgeShutdownIssueCode::Thread,
                    ShutdownIssueCode::ThreadAssembly => BridgeShutdownIssueCode::ThreadAssembly,
                    ShutdownIssueCode::Program => BridgeShutdownIssueCode::Program,
                    ShutdownIssueCode::TaskPanicked => BridgeShutdownIssueCode::TaskPanicked,
                    ShutdownIssueCode::TaskCancelled => BridgeShutdownIssueCode::TaskCancelled,
                    ShutdownIssueCode::Observation => BridgeShutdownIssueCode::Observation,
                    ShutdownIssueCode::Storage => BridgeShutdownIssueCode::Storage,
                    ShutdownIssueCode::Database => BridgeShutdownIssueCode::Database,
                    ShutdownIssueCode::Io => BridgeShutdownIssueCode::Io,
                    ShutdownIssueCode::PersistenceGap => BridgeShutdownIssueCode::PersistenceGap,
                    ShutdownIssueCode::DeadlineExceeded => {
                        BridgeShutdownIssueCode::DeadlineExceeded
                    }
                    ShutdownIssueCode::Unclassified => BridgeShutdownIssueCode::Unclassified,
                },
                source_code: issue.source_code,
                correlation_id: issue.correlation_id,
                retryable: issue.retryable,
                message: issue.message,
            })
            .collect(),
        elapsed_ms: report.elapsed_ms,
        remaining_ms: report.remaining_ms,
    }
}

fn bridge_shutdown_resource_id(id: ShutdownResourceId) -> BridgeShutdownResourceId {
    use BridgeShutdownResourceDomain as Bridge;
    use ShutdownResourceDomain as Runtime;

    BridgeShutdownResourceId {
        domain: match id.domain {
            Runtime::Runtime => Bridge::Runtime,
            Runtime::Lifecycle => Bridge::Lifecycle,
            Runtime::Session => Bridge::Session,
            Runtime::Thread => Bridge::Thread,
            Runtime::Program => Bridge::Program,
            Runtime::Acp => Bridge::Acp,
            Runtime::ReliableDelivery => Bridge::ReliableDelivery,
            Runtime::Observation => Bridge::Observation,
            Runtime::Directory => Bridge::Directory,
            Runtime::Current => Bridge::Current,
            Runtime::History => Bridge::History,
            Runtime::Calls => Bridge::Calls,
            Runtime::ProductDatabase => Bridge::ProductDatabase,
            Runtime::CallsDatabase => Bridge::CallsDatabase,
            Runtime::RunExport => Bridge::RunExport,
            Runtime::LocalExecutor => Bridge::LocalExecutor,
            Runtime::RemoteExecutor => Bridge::RemoteExecutor,
            Runtime::Mcp => Bridge::Mcp,
            Runtime::Lsp => Bridge::Lsp,
            Runtime::Ssh => Bridge::Ssh,
            Runtime::Authentication => Bridge::Authentication,
            Runtime::Catalog => Bridge::Catalog,
            Runtime::Titles => Bridge::Titles,
            Runtime::Recovery => Bridge::Recovery,
            Runtime::Bot => Bridge::Bot,
            Runtime::Bridge => Bridge::Bridge,
            Runtime::Update => Bridge::Update,
            Runtime::InstanceLock => Bridge::InstanceLock,
        },
        owner_id: id.owner_id,
        agent_id: id.agent_id.map(|agent| agent.into_string()),
        epoch: id.epoch.map(|epoch| epoch.to_string()),
        resource_id: id.resource_id,
    }
}

/// Converts one bridge-side shutdown issue into the runtime protocol shape.
///
/// The two shapes are identical; the conversion only crosses the crate boundary so the bridge's
/// already-observed failures can seed the same runtime orchestration (single coordinator, no
/// post-hoc merge or second shutdown source of truth).
pub(crate) fn runtime_shutdown_issue(issue: BridgeShutdownIssue) -> StudioShutdownIssue {
    StudioShutdownIssue {
        stage: issue.stage,
        code: issue.code,
        message: issue.message,
        retryable: issue.retryable,
        correlation_id: issue.correlation_id,
    }
}

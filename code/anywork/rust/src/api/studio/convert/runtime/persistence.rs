use pl_studio_runtime::{PersistenceState, PersistenceStateSnapshot};

use crate::api::studio::types::{
    BridgeCurrentPersistenceSnapshot, BridgePersistenceQueueSnapshot,
    BridgePersistenceQueueStateSnapshot, BridgePersistenceState, BridgePersistenceStateSnapshot,
    BridgeThreadPersistenceSnapshot,
};

use super::bridge_state_error;

pub(crate) fn bridge_persistence_state(
    snapshot: PersistenceStateSnapshot,
) -> BridgePersistenceStateSnapshot {
    let state = match snapshot.state {
        PersistenceState::Ready(state) => BridgePersistenceState::Ready {
            pending_commits: state.pending_commits,
        },
        PersistenceState::Flushing(state) => BridgePersistenceState::Flushing {
            pending_commits: state.pending_commits,
            oldest_pending_revision: state.oldest_pending_revision,
        },
        PersistenceState::Degraded(state) => BridgePersistenceState::Degraded {
            pending_commits: state.pending_commits,
            oldest_pending_revision: state.oldest_pending_revision,
            first_failed_at: state.first_failed_at,
            error: bridge_state_error(&state.error),
        },
        PersistenceState::Recovering(state) => BridgePersistenceState::Recovering {
            pending_commits: state.pending_commits,
            oldest_pending_revision: state.oldest_pending_revision,
            first_failed_at: state.first_failed_at,
        },
        PersistenceState::Blocked(state) => BridgePersistenceState::Blocked {
            pending_commits: state.pending_commits,
            oldest_pending_revision: state.oldest_pending_revision,
            first_failed_at: state.first_failed_at,
            error: bridge_state_error(&state.error),
        },
    };
    BridgePersistenceStateSnapshot {
        revision: snapshot.revision,
        state,
        pressure_paused: snapshot.pressure_paused,
        history_fault: snapshot.history_fault,
    }
}

/// typed 持久化队列快照：发布 revision + 时间基线 + 协调器真实观测。
pub(crate) fn bridge_persistence_queue_state(
    snapshot: pl_studio_runtime::StudioPersistenceQueueStateSnapshot,
) -> BridgePersistenceQueueStateSnapshot {
    BridgePersistenceQueueStateSnapshot {
        revision: snapshot.revision,
        updated_at: snapshot.updated_at,
        queue: bridge_persistence_queue(snapshot.queue),
    }
}

/// 投影进程级持久化队列压力；每个字段都直接来自协调器观测，缺失保持 `None` 而非零。
///
/// 逐 Thread 水位沿用协调器的 `None`/`Some(0)` 区分：`None` 表示该 Thread 没有上报水位的
/// writer（未知），`Some(0)` 才是已观测到的零，桥接层不在这里折叠两者。
pub(crate) fn bridge_persistence_queue(
    snapshot: pl_studio_runtime::PersistenceQueueSnapshot,
) -> BridgePersistenceQueueSnapshot {
    BridgePersistenceQueueSnapshot {
        statistics_gap: snapshot.statistics_gap,
        pending_operations: snapshot.pending_operations,
        pending_bytes: snapshot.pending_bytes,
        in_flight_bytes: snapshot.in_flight_bytes,
        oldest_pending_age_millis: snapshot.oldest_pending_age_millis,
        last_error: snapshot.last_error,
        pressure_paused: snapshot.pressure_paused,
        threads: snapshot
            .threads
            .into_iter()
            .map(|thread| BridgeThreadPersistenceSnapshot {
                thread_id: thread.thread_id,
                fault_generation: thread.fault_generation,
                fault: thread.fault.map(|fault| {
                    match fault {
                        pl_studio_runtime::HistoryFault::QueueFull => "queueFull",
                        pl_studio_runtime::HistoryFault::WriteFailed => "writeFailed",
                        pl_studio_runtime::HistoryFault::WriterUnavailable => "writerUnavailable",
                        pl_studio_runtime::HistoryFault::NoProgress => "noProgress",
                        pl_studio_runtime::HistoryFault::CheckpointFailed => "checkpointFailed",
                        pl_studio_runtime::HistoryFault::BlobFailed => "blobFailed",
                    }
                    .to_owned()
                }),
                current: thread
                    .current
                    .map(|current| BridgeCurrentPersistenceSnapshot {
                        runtime_epoch: current.runtime_epoch,
                        dirty: current.dirty,
                        in_flight: current.in_flight,
                        saved_runtime_epoch: current.saved_runtime_epoch,
                        saved_revision: current.saved_revision,
                        last_successful_save_at: current.last_successful_save_at,
                        last_successful_capture_at: current.last_successful_capture_at,
                        snapshot_age_millis: current.snapshot_age_millis,
                        last_error: current.last_error,
                    }),
                history_admitted_sequence: thread.history_admitted_sequence,
                history_durable_sequence: thread.history_durable_sequence,
                pending_operations: thread.pending_operations,
                pending_bytes: thread.pending_bytes,
                oldest_pending_age_millis: thread.oldest_pending_age_millis,
                in_flight_bytes: thread.in_flight_bytes,
                last_error: thread.last_error,
                pressure_paused: thread.pressure_paused,
            })
            .collect(),
    }
}

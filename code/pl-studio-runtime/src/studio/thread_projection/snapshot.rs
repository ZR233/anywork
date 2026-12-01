//! Authoritative current snapshots and independently persisted history projections.
use super::ProjectionError;
use crate::{
    HistoryFault, ThreadPersistenceSnapshot, ThreadStatus, ThreadStorageExecution,
    ThreadStorageState,
};
use any_agent::thread::{
    ThreadLifecycle, ThreadSnapshot, TurnState,
    cold::{StorageExecutionPhase, StorageFaultKind},
    input::InputState,
};

/// Thread 存储状态：runtime 持久化协调器的 typed 故障/水位 + core 的存储执行阶段。
///
/// 故障类别与水位来自 typed 值（不是错误文本的解析结果）；core 的原始错误文本只作为诊断文本
/// 原样透出，绝不参与类别推断。
pub(in crate::studio) fn storage_state(
    state: &ThreadSnapshot,
    persistence: &ThreadPersistenceSnapshot,
) -> ThreadStorageState {
    ThreadStorageState {
        // The coordinator's typed fault is authoritative; when it has none the core storage latch's
        // typed category is used instead, so a plain SQLite Thread still reports a typed fault. Both
        // are values, not error-text parses.
        fault: persistence
            .fault
            .or_else(|| state.persistence.fault.map(storage_fault)),
        fault_generation: persistence.fault_generation,
        // The coordinator's watermarks are authoritative while it reports them. A plain core/SQLite
        // Thread has no product writer to report them, but an attached store still makes the owner's
        // own typed watermarks the same facts rather than unknown — a cold checkpoint without an
        // attached store keeps `None`, which is "unknown" and not a claimed zero.
        accepted_sequence: persistence.history_admitted_sequence.or_else(|| {
            state
                .persistence
                .attached
                .then_some(state.persistence.admitted_sequence)
        }),
        durable_sequence: persistence.history_durable_sequence.or_else(|| {
            state
                .persistence
                .attached
                .then_some(state.persistence.durable_sequence)
        }),
        execution: match state.persistence.execution_phase {
            StorageExecutionPhase::Running => ThreadStorageExecution::Running,
            StorageExecutionPhase::PausingForStorage => ThreadStorageExecution::Pausing,
            StorageExecutionPhase::PausedForStorage => ThreadStorageExecution::Paused,
        },
        pressure_paused: state.persistence.pressure_paused,
        // The explicit-continue latch is a core fact about the safety point, not a guess from the
        // fault category: a retried save clears the fault but must not resume admission on its own.
        resume_required: state.persistence.resume_required,
        // Readiness has exactly one owner: the Thread's storage owner recomputes it from its own
        // typed facts — the current fault generation, the durability fence it fixed for that
        // generation, the handed-over watermark, the byte threshold and — when the backend named the
        // generation — that backend's own verdict, which reaches the owner as the typed
        // `StoragePressure::recovered_generation` input rather than as a second published flag. No
        // other readiness exists to OR in here: a writer's own view of its retry can never light the
        // continue entry while a newer core fault still holds the Thread.
        can_resume: state.persistence.resume_ready,
        last_error: state.persistence.error.clone(),
    }
}

/// Core's typed storage fault as the protocol's typed fault category.
fn storage_fault(fault: StorageFaultKind) -> HistoryFault {
    match fault {
        StorageFaultKind::QueueFull => HistoryFault::QueueFull,
        StorageFaultKind::WriteFailed => HistoryFault::WriteFailed,
        StorageFaultKind::WriterUnavailable => HistoryFault::WriterUnavailable,
        StorageFaultKind::NoProgress => HistoryFault::NoProgress,
        StorageFaultKind::CheckpointFailed => HistoryFault::CheckpointFailed,
        StorageFaultKind::BlobFailed => HistoryFault::BlobFailed,
    }
}

pub(in crate::studio) fn status(state: &ThreadSnapshot) -> ThreadStatus {
    match state.lifecycle {
        // Non-explicit kernel lifecycle closing/closed (e.g. host shutdown or runtime eviction)
        // keeps directory status Idle; explicit close_agent owns Closing / Closed / CloseFailed.
        ThreadLifecycle::Closing | ThreadLifecycle::Closed => ThreadStatus::Idle,
        ThreadLifecycle::Open => {
            if matches!(
                state.input_execution,
                any_agent::thread::input::InputExecution::Interrupting { .. }
            ) {
                return ThreadStatus::Cancelling;
            }
            if matches!(
                state.input_execution,
                any_agent::thread::input::InputExecution::Failed { .. }
            ) {
                return ThreadStatus::Faulted;
            }
            if state.interactions.values().any(|record| {
                record.state == any_agent::thread::interactions::InteractionState::Pending
            }) || state.permissions.values().any(|record| {
                record.state == any_agent::thread::permissions::PermissionState::Pending
            }) {
                ThreadStatus::WaitingInteraction
            } else if state
                .turns
                .iter()
                .any(|turn| turn.state == TurnState::Running)
            {
                ThreadStatus::Running
            } else if state
                .inputs
                .iter()
                .any(|input| input.state == InputState::Pending)
            {
                ThreadStatus::Queued
            } else {
                ThreadStatus::Idle
            }
        }
    }
}

pub(in crate::studio) fn saved_mode(
    state: &ThreadSnapshot,
) -> Result<Option<crate::mode::ThreadModeId>, ProjectionError> {
    state
        .extensions
        .get("studio.mode")
        .map(|record| {
            crate::mode::decode_saved_mode(&record.payload).map_err(ProjectionError::from)
        })
        .transpose()
}

use pl_studio_runtime::HistoryFault;
use pl_studio_runtime::{
    ThreadActivity, ThreadActivityArguments, ThreadActivityKind, ThreadActivityTaskKind,
    ThreadActivityToolState, ThreadStorageExecution, ThreadStorageState,
};

use super::super::presentation::{current_state_field, tool_execution};
use crate::api::studio::types::{
    BridgeHistoryFault, BridgeThreadActivity, BridgeThreadActivityArguments,
    BridgeThreadActivityKind, BridgeThreadActivityTaskKind, BridgeThreadActivityToolEntry,
    BridgeThreadActivityToolState, BridgeThreadActivityTools, BridgeThreadStorageExecution,
    BridgeThreadStorageState,
};

pub(crate) fn activity(value: ThreadActivity) -> BridgeThreadActivity {
    BridgeThreadActivity {
        thread_id: value.thread_id,
        deferred: value
            .deferred
            .into_iter()
            .map(current_state_field)
            .collect(),
        identity: value.identity,
        revision: value.revision,
        turn_id: value.turn_id,
        execution_id: value.execution_id,
        input_id: value.input_id,
        attempt_id: value.attempt_id,
        kind: activity_kind(value.kind),
        summary: value.summary,
        summary_truncated: value.summary_truncated,
        thinking_summary: value.thinking_summary,
        thinking_seconds: value.thinking_seconds,
        tools: BridgeThreadActivityTools {
            count: value.tools.count,
            background: value.tools.background,
            active: value.tools.active.into_iter().map(activity_tool).collect(),
            latest_started: value.tools.latest_started.map(activity_tool),
        },
    }
}

pub(crate) fn activity_kind(value: ThreadActivityKind) -> BridgeThreadActivityKind {
    match value {
        ThreadActivityKind::Preparing => BridgeThreadActivityKind::Preparing,
        ThreadActivityKind::Compacting => BridgeThreadActivityKind::Compacting,
        ThreadActivityKind::Steering => BridgeThreadActivityKind::Steering,
        ThreadActivityKind::WaitingApi => BridgeThreadActivityKind::WaitingApi,
        ThreadActivityKind::Thinking => BridgeThreadActivityKind::Thinking,
        ThreadActivityKind::Responding => BridgeThreadActivityKind::Responding,
        ThreadActivityKind::Planning => BridgeThreadActivityKind::Planning,
        ThreadActivityKind::RunningTool => BridgeThreadActivityKind::RunningTool,
        ThreadActivityKind::Waiting => BridgeThreadActivityKind::Waiting,
        ThreadActivityKind::Idle => BridgeThreadActivityKind::Idle,
        ThreadActivityKind::AwaitingApproval => BridgeThreadActivityKind::AwaitingApproval,
        ThreadActivityKind::AwaitingInput => BridgeThreadActivityKind::AwaitingInput,
        ThreadActivityKind::Stopping => BridgeThreadActivityKind::Stopping,
    }
}

fn activity_arguments(value: ThreadActivityArguments) -> BridgeThreadActivityArguments {
    match value {
        ThreadActivityArguments::CommandLine => BridgeThreadActivityArguments::CommandLine,
        ThreadActivityArguments::Opaque => BridgeThreadActivityArguments::Opaque,
        ThreadActivityArguments::Streaming => BridgeThreadActivityArguments::Streaming,
        ThreadActivityArguments::Unavailable => BridgeThreadActivityArguments::Unavailable,
    }
}

pub(crate) fn tool_state(value: ThreadActivityToolState) -> BridgeThreadActivityToolState {
    match value {
        ThreadActivityToolState::Running => BridgeThreadActivityToolState::Running,
        ThreadActivityToolState::AwaitingApproval => {
            BridgeThreadActivityToolState::AwaitingApproval
        }
        ThreadActivityToolState::Cancelling => BridgeThreadActivityToolState::Cancelling,
        ThreadActivityToolState::Finished => BridgeThreadActivityToolState::Finished,
    }
}

fn activity_tool(
    value: pl_studio_runtime::ThreadActivityToolEntry,
) -> BridgeThreadActivityToolEntry {
    BridgeThreadActivityToolEntry {
        call_id: value.call_id,
        task_id: value.task_id,
        kind: match value.kind {
            ThreadActivityTaskKind::Program => BridgeThreadActivityTaskKind::Program,
            ThreadActivityTaskKind::Process => BridgeThreadActivityTaskKind::Process,
            ThreadActivityTaskKind::Tool => BridgeThreadActivityTaskKind::Tool,
        },
        origin_program_id: value.origin_program_id,
        origin_turn_id: value.origin_turn_id,
        domain: value.domain,
        wake_interval_ms: value.wake_interval_ms,
        started_at_ms: value.started_at_ms,
        output_preview: value.output_preview,
        name: value.name,
        summary: value.summary,
        purpose: value.purpose,
        cwd: value.cwd,
        arguments: activity_arguments(value.arguments),
        state: tool_state(value.state),
        ordinal: value.ordinal,
        started_at: value.started_at,
        wait: value.wait.map(super::wait_presentation),
        background_execution: value.background_execution.map(tool_execution),
    }
}

pub(crate) fn storage(value: ThreadStorageState) -> BridgeThreadStorageState {
    BridgeThreadStorageState {
        fault: value.fault.map(history_fault),
        fault_generation: value.fault_generation,
        accepted_sequence: value.accepted_sequence,
        durable_sequence: value.durable_sequence,
        execution: match value.execution {
            ThreadStorageExecution::Running => BridgeThreadStorageExecution::Running,
            ThreadStorageExecution::Pausing => BridgeThreadStorageExecution::Pausing,
            ThreadStorageExecution::Paused => BridgeThreadStorageExecution::Paused,
        },
        resume_required: value.resume_required,
        can_resume: value.can_resume,
        last_error: value.last_error,
    }
}

fn history_fault(value: HistoryFault) -> BridgeHistoryFault {
    match value {
        HistoryFault::WriteFailed => BridgeHistoryFault::WriteFailed,
        HistoryFault::WriterUnavailable => BridgeHistoryFault::WriterUnavailable,
        HistoryFault::NoProgress => BridgeHistoryFault::NoProgress,
        HistoryFault::CheckpointFailed => BridgeHistoryFault::CheckpointFailed,
        HistoryFault::BlobFailed => BridgeHistoryFault::BlobFailed,
    }
}

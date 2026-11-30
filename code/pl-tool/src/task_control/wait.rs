//! Native `wait` input, barrier codec, and result contract.

use super::{TaskRecord, TaskStatus, TaskStatusView};
use pl_agent_tool::{ToolDefinition, ToolHandle};
use pl_core::{
    context::OpaquePayload,
    model::ToolPresentationContract,
    thread::barrier::{
        BarrierCondition, BarrierOutcome, BarrierPlan, BarrierResolveContext, BarrierSignal,
        PlanBarrierCodec, TaskWaitMode,
    },
    tool::{
        PlanSkipReason, ToolOutput,
        opaque::{CallContext, PreparedRegistration, Registration, ToolError},
    },
};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use std::sync::Arc;

#[derive(Debug)]
pub(super) struct WaitTool(ToolDefinition);

impl WaitTool {
    pub(super) fn registration(
        definition: ToolDefinition,
        prepared: PreparedRegistration,
    ) -> Registration {
        prepared
            .attach(ToolHandle::new(Self(definition)))
            .with_presentation_contract(ToolPresentationContract::new("builtin.wait@1"))
            .with_plan_barrier(Arc::new(WaitCodec))
    }
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct WaitSpec {
    /// Use "task", "delay", or "event". Older task-readiness calls can omit the kind.
    #[serde(default)]
    pub kind: Option<WaitKind>,
    #[serde(default)]
    pub mode: Option<WaitMode>,
    /// Exact task IDs or zero-based references to an earlier call in this response.
    #[serde(default)]
    pub refs: Vec<WaitTaskRef>,
    /// Older task-readiness calls may supply exact receipt task IDs.
    #[serde(default)]
    pub task_ids: Vec<String>,
    /// Maximum wait in milliseconds; defaults to sixty seconds.
    #[serde(default)]
    #[schemars(range(min = 1, max = 300000))]
    pub timeout_ms: Option<u64>,
    #[schemars(range(min = 1, max = 86400000))]
    pub duration_ms: Option<u64>,
    pub source: Option<WaitEventSource>,
    #[serde(rename = "match")]
    pub matcher: Option<InboxMatch>,
    /// An inbox cursor to resume from. Omit to start at the current consumed-message cursor.
    pub after_cursor: Option<u64>,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum WaitKind {
    Task,
    Delay,
    Event,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum WaitEventSource {
    Inbox,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct InboxMatch {
    pub source_id: Option<String>,
}

#[derive(Debug, Clone, Copy, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum WaitMode {
    All,
    Any,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(untagged, deny_unknown_fields)]
pub enum WaitTaskRef {
    #[serde(rename_all = "camelCase")]
    Call { call_index: usize },
    #[serde(rename_all = "camelCase")]
    Task { task_id: String },
}

/// Committed task, inbox, and immediate user-input readiness without consuming bodies.
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct WaitTasksOutput {
    pub tasks: Vec<TaskRecord>,
    pub messages_ready: bool,
    #[serde(default)]
    pub user_inputs_ready: bool,
    pub timed_out: bool,
}

/// The exact lightweight result saved as delivered context and used by product projections.
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct WaitTasksView {
    pub tasks: Vec<TaskStatusView>,
    pub messages_ready: bool,
    #[serde(default)]
    pub user_inputs_ready: bool,
    pub timed_out: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub status: Option<WaitStatus>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub event_cursor: Option<u64>,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum WaitStatus {
    AllSucceeded,
    AnyTerminal,
    TimedOut,
    InterruptedByInput,
    DelayElapsed,
    EventReceived,
    EventSourceGap,
    Failed,
}

#[derive(Debug, thiserror::Error)]
enum WaitError {
    #[error("wait requires its execution context")]
    MissingRuntime,
    #[error("wait timeout must be between 1 and 300000 milliseconds")]
    Timeout,
    #[error("task wait requires kind=task, mode=all or any, and nonempty unique refs")]
    WaitTargets,
    #[error("callIndex {0} must refer to an earlier call in this response")]
    WaitCallIndex(usize),
    #[error("delay wait requires only durationMs between 1 and 86400000 milliseconds")]
    Delay,
    #[error("event wait requires source=inbox and accepts afterCursor and match.sourceId")]
    Event,
}

impl pl_agent_tool::Tool for WaitTool {
    type Input = OpaquePayload;
    type Context = CallContext;
    type Output = ToolOutput;
    type Error = ToolError;

    fn definition(&self) -> &ToolDefinition {
        &self.0
    }

    async fn execute(
        &self,
        _input: OpaquePayload,
        _context: CallContext,
    ) -> Result<ToolOutput, ToolError> {
        Err(ToolError::new(WaitError::MissingRuntime))
    }
}

#[derive(Debug)]
struct WaitCodec;

impl PlanBarrierCodec for WaitCodec {
    fn decode_barrier(
        &self,
        arguments: &OpaquePayload,
        ctx: &BarrierResolveContext<'_>,
    ) -> Result<BarrierPlan, ToolError> {
        let input: WaitSpec =
            pl_agent_tool::typed::decode_json(arguments.content()).map_err(ToolError::new)?;
        input.prepare(ctx)
    }

    fn format_outcome(&self, outcome: BarrierOutcome) -> Result<ToolOutput, ToolError> {
        let result = match outcome {
            BarrierOutcome::Tasks(result) => result,
            BarrierOutcome::Signal(signal) => return signal_output(signal).map_err(ToolError::new),
        };
        let status = if result.user_inputs_ready {
            Some(WaitStatus::InterruptedByInput)
        } else if result.timed_out {
            Some(WaitStatus::TimedOut)
        } else {
            match result.mode {
                TaskWaitMode::AnyOrMessage => None,
                TaskWaitMode::Any => Some(WaitStatus::AnyTerminal),
                TaskWaitMode::All
                    if result
                        .tasks
                        .iter()
                        .all(|task| task.status == TaskStatus::Succeeded) =>
                {
                    Some(WaitStatus::AllSucceeded)
                }
                TaskWaitMode::All => Some(WaitStatus::Failed),
            }
        };
        let payload = WaitTasksOutput {
            tasks: result.tasks,
            messages_ready: result.messages_ready,
            user_inputs_ready: result.user_inputs_ready,
            timed_out: result.timed_out,
        };
        let view = WaitTasksView {
            tasks: payload.tasks.iter().map(TaskStatusView::from).collect(),
            messages_ready: payload.messages_ready,
            user_inputs_ready: payload.user_inputs_ready,
            timed_out: payload.timed_out,
            status,
            event_cursor: None,
        };
        let details = serde_json::to_value(payload).map_err(ToolError::new)?;
        Ok(view.output().map_err(ToolError::new)?.with_details(details))
    }
}

impl WaitSpec {
    fn prepare(self, ctx: &BarrierResolveContext<'_>) -> Result<BarrierPlan, ToolError> {
        let input = self;
        if matches!(input.kind, Some(WaitKind::Delay)) {
            let duration = input
                .duration_ms
                .filter(|ms| (1..=86_400_000).contains(ms))
                .ok_or_else(|| ToolError::new(WaitError::Delay))?;
            if input.timeout_ms.is_some() || input.has_task_fields() || input.has_event_fields() {
                return Err(ToolError::new(WaitError::Delay));
            }
            return Ok(BarrierPlan {
                condition: BarrierCondition::Delay,
                duration_ms: duration,
            });
        }
        let timeout = input.timeout_ms.unwrap_or(60_000);
        if !(1..=300_000).contains(&timeout) {
            return Err(ToolError::new(WaitError::Timeout));
        }
        if matches!(input.kind, Some(WaitKind::Event)) {
            let Some(WaitEventSource::Inbox) = input.source else {
                return Err(ToolError::new(WaitError::Event));
            };
            if input.has_task_fields() || input.duration_ms.is_some() {
                return Err(ToolError::new(WaitError::Event));
            }
            let source_id = input.matcher.and_then(|criteria| criteria.source_id);
            if source_id.as_deref() == Some("") {
                return Err(ToolError::new(WaitError::Event));
            }
            return Ok(BarrierPlan {
                condition: BarrierCondition::Inbox {
                    after_cursor: input.after_cursor.unwrap_or_else(|| ctx.inbox_cursor()),
                    source_id,
                },
                duration_ms: timeout,
            });
        }
        if input.duration_ms.is_some() || input.has_event_fields() {
            return Err(ToolError::new(WaitError::WaitTargets));
        }
        let (ids, mode) = match (input.kind, input.mode) {
            (Some(WaitKind::Task), Some(mode))
                if input.task_ids.is_empty() && !input.refs.is_empty() =>
            {
                let ids = input
                    .refs
                    .into_iter()
                    .map(|reference| match reference {
                        WaitTaskRef::Call { call_index } => ctx
                            .preceding_task(call_index)
                            .ok_or(WaitError::WaitCallIndex(call_index)),
                        WaitTaskRef::Task { task_id } => Ok(task_id),
                    })
                    .collect::<Result<Vec<_>, _>>()
                    .map_err(ToolError::new)?;
                if ids.iter().any(String::is_empty)
                    || ids.iter().collect::<std::collections::BTreeSet<_>>().len() != ids.len()
                {
                    return Err(ToolError::new(WaitError::WaitTargets));
                }
                (
                    ids,
                    match mode {
                        WaitMode::All => TaskWaitMode::All,
                        WaitMode::Any => TaskWaitMode::Any,
                    },
                )
            }
            (None, None) if input.refs.is_empty() && input.task_ids.is_empty() => {
                return Ok(BarrierPlan {
                    condition: BarrierCondition::Inbox {
                        after_cursor: ctx.inbox_cursor(),
                        source_id: None,
                    },
                    duration_ms: timeout,
                });
            }
            (None, None) if input.refs.is_empty() => (input.task_ids, TaskWaitMode::AnyOrMessage),
            _ => return Err(ToolError::new(WaitError::WaitTargets)),
        };
        Ok(BarrierPlan {
            condition: BarrierCondition::Tasks { ids, mode },
            duration_ms: timeout,
        })
    }

    fn has_task_fields(&self) -> bool {
        self.mode.is_some() || !self.refs.is_empty() || !self.task_ids.is_empty()
    }

    fn has_event_fields(&self) -> bool {
        self.source.is_some() || self.matcher.is_some() || self.after_cursor.is_some()
    }
}

fn signal_output(signal: BarrierSignal) -> Result<ToolOutput, serde_json::Error> {
    let (status, event_cursor) = match signal {
        BarrierSignal::Interrupted => (WaitStatus::InterruptedByInput, None),
        BarrierSignal::DelayElapsed => (WaitStatus::DelayElapsed, None),
        BarrierSignal::Event(cursor) => (WaitStatus::EventReceived, Some(cursor)),
        BarrierSignal::EventSourceGap => (WaitStatus::EventSourceGap, None),
        BarrierSignal::TimedOut => (WaitStatus::TimedOut, None),
    };
    let view = WaitTasksView {
        tasks: Vec::new(),
        messages_ready: event_cursor.is_some(),
        user_inputs_ready: matches!(status, WaitStatus::InterruptedByInput),
        timed_out: matches!(status, WaitStatus::TimedOut),
        status: Some(status),
        event_cursor,
    };
    view.output()
}

impl WaitTasksView {
    fn output(&self) -> Result<ToolOutput, serde_json::Error> {
        let skip = match self.status {
            Some(WaitStatus::InterruptedByInput) => Some(PlanSkipReason::InterruptedByInput),
            Some(WaitStatus::TimedOut) => Some(PlanSkipReason::WaitTimedOut),
            Some(WaitStatus::Failed | WaitStatus::EventSourceGap) => {
                Some(PlanSkipReason::WaitFailed)
            }
            _ => None,
        };
        let output = ToolOutput::json(serde_json::to_value(self)?);
        Ok(match skip {
            Some(reason) => output.skipping_remaining(reason),
            None => output,
        })
    }
}

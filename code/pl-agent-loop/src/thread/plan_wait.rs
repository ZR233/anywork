//! Native ordered barriers authored and evaluated by the execution engine.

use super::{
    TaskWaitMode,
    task::{TaskRecord, TaskStatus, TaskStatusView},
};
use crate::{
    context::OpaquePayload,
    model::ToolPresentationContract,
    tool::{
        PlanSkipReason, ToolOutput,
        opaque::{CallContext, PreparedRegistration, Registration, ToolError},
    },
};
use pl_agent_tool::{ToolDefinition, ToolHandle};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use std::{sync::Arc, time::Duration};

#[derive(Debug)]
pub struct PlanWait(ToolDefinition);

impl PlanWait {
    pub fn registration(
        definition: ToolDefinition,
        prepared: PreparedRegistration,
    ) -> Registration {
        prepared
            .attach(ToolHandle::new(Self(definition)))
            .top_level_only()
            .with_presentation_contract(ToolPresentationContract::new("builtin.wait@1"))
            .with_plan_wait()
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
    #[error("the plan already has an active wait")]
    AlreadyActive,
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

impl pl_agent_tool::Tool for PlanWait {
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
        context: CallContext,
    ) -> Result<ToolOutput, ToolError> {
        let access = context
            .tasks
            .as_ref()
            .ok_or_else(|| ToolError::new(WaitError::MissingRuntime))?;
        let wait = access
            .prepared_plan_wait
            .as_ref()
            .ok_or_else(|| ToolError::new(WaitError::MissingRuntime))?
            .as_ref()
            .map_err(|error| ToolError::new(Arc::clone(error)))?;
        let deadline = wait.deadline(super::current::wall_clock_ms().map_err(ToolError::new)?)?;
        let (result, mode) = match &wait.condition {
            WaitCondition::Delay => {
                return access
                    .wait_for_plan_signal(None, deadline, context.cancellation)
                    .await
                    .map_err(ToolError::new)?
                    .output()
                    .map_err(ToolError::new);
            }
            WaitCondition::Inbox {
                after_cursor,
                source_id,
            } => {
                return access
                    .wait_for_plan_signal(
                        Some((*after_cursor, source_id.as_deref())),
                        deadline,
                        context.cancellation,
                    )
                    .await
                    .map_err(ToolError::new)?
                    .output()
                    .map_err(ToolError::new);
            }
            WaitCondition::Tasks { ids, mode } => (
                access
                    .wait_for_task_deadline(ids, *mode, deadline, context.cancellation)
                    .await
                    .map_err(ToolError::new)?,
                *mode,
            ),
        };
        let status = if result.user_inputs_ready {
            Some(WaitStatus::InterruptedByInput)
        } else if result.timed_out {
            Some(WaitStatus::TimedOut)
        } else {
            match mode {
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
        let output = ToolOutput::json(serde_json::to_value(view).map_err(ToolError::new)?)
            .with_details(details);
        let skip = match status {
            Some(WaitStatus::InterruptedByInput) => Some(PlanSkipReason::InterruptedByInput),
            Some(WaitStatus::TimedOut) => Some(PlanSkipReason::WaitTimedOut),
            Some(WaitStatus::Failed) => Some(PlanSkipReason::WaitFailed),
            _ => None,
        };
        Ok(match skip {
            Some(reason) => output.skipping_remaining(reason),
            None => output,
        })
    }
}

/// Logical wait state contains portable facts only. A live timer is derived from its fixed
/// wall-clock deadline and then observes the monotonic clock until it settles.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct PreparedPlanWait {
    pub(super) call_id: String,
    #[serde(default)]
    pub(super) guarded_tail: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(super) tool_projection: Option<OpaquePayload>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(super) base_context_revision: Option<u64>,
    until_ms: i64,
    condition: WaitCondition,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(
    tag = "kind",
    rename_all = "camelCase",
    rename_all_fields = "camelCase",
    deny_unknown_fields
)]
enum WaitCondition {
    Delay,
    Inbox {
        after_cursor: u64,
        source_id: Option<String>,
    },
    Tasks {
        ids: Vec<String>,
        mode: TaskWaitMode,
    },
}

impl PreparedPlanWait {
    pub(super) fn already_active() -> ToolError {
        ToolError::new(WaitError::AlreadyActive)
    }

    pub(super) fn has_deadline(&self) -> bool {
        self.until_ms > 0
    }

    pub(super) fn register(
        call_id: String,
        arguments: &OpaquePayload,
        guarded_tail: bool,
        inbox_cursor: u64,
        preceding_task: impl Fn(usize) -> Option<String>,
    ) -> Result<Self, ToolError> {
        let input: WaitSpec =
            pl_agent_tool::typed::decode_json(arguments.content()).map_err(ToolError::new)?;
        let (condition, duration_ms) = input.prepare(inbox_cursor, preceding_task)?;
        let now_ms = super::current::wall_clock_ms().map_err(ToolError::new)?;
        let until_ms = now_ms
            .checked_add(i64::try_from(duration_ms).expect("validated wait duration"))
            .ok_or_else(|| ToolError::new(WaitError::Timeout))?;
        Ok(Self {
            call_id,
            guarded_tail,
            tool_projection: None,
            base_context_revision: None,
            until_ms,
            condition,
        })
    }

    fn deadline(&self, now_ms: i64) -> Result<tokio::time::Instant, ToolError> {
        let remaining_ms = self.until_ms.saturating_sub(now_ms).max(0).unsigned_abs();
        tokio::time::Instant::now()
            .checked_add(Duration::from_millis(remaining_ms))
            .ok_or_else(|| ToolError::new(WaitError::Timeout))
    }
}

impl WaitSpec {
    fn prepare(
        self,
        inbox_cursor: u64,
        preceding_task: impl Fn(usize) -> Option<String>,
    ) -> Result<(WaitCondition, u64), ToolError> {
        let input = self;
        if matches!(input.kind, Some(WaitKind::Delay)) {
            let duration = input
                .duration_ms
                .filter(|ms| (1..=86_400_000).contains(ms))
                .ok_or_else(|| ToolError::new(WaitError::Delay))?;
            if input.timeout_ms.is_some() || input.has_task_fields() || input.has_event_fields() {
                return Err(ToolError::new(WaitError::Delay));
            }
            return Ok((WaitCondition::Delay, duration));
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
            return Ok((
                WaitCondition::Inbox {
                    after_cursor: input.after_cursor.unwrap_or(inbox_cursor),
                    source_id,
                },
                timeout,
            ));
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
                        WaitTaskRef::Call { call_index } => {
                            preceding_task(call_index).ok_or(WaitError::WaitCallIndex(call_index))
                        }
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
                return Ok((
                    WaitCondition::Inbox {
                        after_cursor: inbox_cursor,
                        source_id: None,
                    },
                    timeout,
                ));
            }
            (None, None) if input.refs.is_empty() => (input.task_ids, TaskWaitMode::AnyOrMessage),
            _ => return Err(ToolError::new(WaitError::WaitTargets)),
        };
        Ok((WaitCondition::Tasks { ids, mode }, timeout))
    }

    fn has_task_fields(&self) -> bool {
        self.mode.is_some() || !self.refs.is_empty() || !self.task_ids.is_empty()
    }

    fn has_event_fields(&self) -> bool {
        self.source.is_some() || self.matcher.is_some() || self.after_cursor.is_some()
    }
}

pub(super) enum PlanSignal {
    Interrupted,
    DelayElapsed,
    Event(u64),
    EventSourceGap,
    TimedOut,
}

impl PlanSignal {
    pub(super) fn output(self) -> Result<ToolOutput, serde_json::Error> {
        let (status, event_cursor, skip) = match self {
            Self::Interrupted => (
                WaitStatus::InterruptedByInput,
                None,
                Some(PlanSkipReason::InterruptedByInput),
            ),
            Self::DelayElapsed => (WaitStatus::DelayElapsed, None, None),
            Self::Event(cursor) => (WaitStatus::EventReceived, Some(cursor), None),
            Self::EventSourceGap => (
                WaitStatus::EventSourceGap,
                None,
                Some(PlanSkipReason::WaitFailed),
            ),
            Self::TimedOut => (
                WaitStatus::TimedOut,
                None,
                Some(PlanSkipReason::WaitTimedOut),
            ),
        };
        let view = WaitTasksView {
            tasks: Vec::new(),
            messages_ready: event_cursor.is_some(),
            user_inputs_ready: matches!(status, WaitStatus::InterruptedByInput),
            timed_out: matches!(status, WaitStatus::TimedOut),
            status: Some(status),
            event_cursor,
        };
        let output = ToolOutput::json(serde_json::to_value(view)?);
        Ok(match skip {
            Some(reason) => output.skipping_remaining(reason),
            None => output,
        })
    }
}

#[cfg(test)]
mod tests;

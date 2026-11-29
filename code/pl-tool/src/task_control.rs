//! Model-callable task controls over the Thread's restricted task capability.
use pl_core::{
    context::OpaquePayload,
    thread::{TaskAccess, TaskWaitMode, ThreadError, ToolOutcome},
    tool::{
        PlanSkipReason, ToolOutput,
        opaque::{CallContext, Registration, ToolError},
    },
};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use std::time::Duration;

pub use pl_core::thread::task::{TaskRecord, TaskStatus};

/// Task control appearance; scheduling and state transitions remain in core.
#[derive(Debug, Clone, Copy)]
pub enum TaskControlKind {
    Wait,
    Query,
    Cancel,
}

#[derive(Debug)]
pub struct TaskControlTool {
    definition: pl_agent_tool::ToolDefinition,
    kind: TaskControlKind,
}

impl TaskControlTool {
    /// Selects the task-control operation without creating runtime resources.
    pub fn new(kind: TaskControlKind, definition: pl_agent_tool::ToolDefinition) -> Self {
        Self { definition, kind }
    }

    /// Registers only the permissions needed by this control.
    ///
    /// The supplied preparation has already validated the registration identity.
    pub fn registration(
        self,
        prepared: pl_core::tool::opaque::PreparedRegistration,
    ) -> Registration {
        let kind = self.kind;
        let registration = prepared.attach(pl_agent_tool::ToolHandle::new(self));
        match kind {
            TaskControlKind::Wait => registration
                .with_presentation_contract(pl_core::model::ToolPresentationContract::new(
                    "builtin.wait@1",
                ))
                .with_plan_wait(),
            TaskControlKind::Cancel => registration.with_task_cancellation(),
            TaskControlKind::Query => registration,
        }
    }
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct WaitTasksInput {
    /// Use "task" for an ordered dependency barrier. Omit for inbox/legacy task readiness.
    #[serde(default)]
    pub kind: Option<WaitKind>,
    #[serde(default)]
    pub mode: Option<WaitMode>,
    /// Exact task IDs or zero-based references to an earlier call in this response.
    #[serde(default)]
    pub refs: Vec<WaitTaskRef>,
    /// Exact receipt task IDs to observe, including sleep timers. Any selected terminal task or new
    /// Thread message wakes the wait; an empty list observes messages only.
    #[serde(default)]
    pub task_ids: Vec<String>,
    /// Maximum wait in milliseconds; defaults to sixty seconds.
    #[serde(default)]
    #[schemars(range(min = 1, max = 300000))]
    pub timeout_ms: Option<u64>,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum WaitKind {
    Task,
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
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WaitTasksOutput {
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
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum WaitStatus {
    AllSucceeded,
    AnyTerminal,
    TimedOut,
    InterruptedByInput,
    Failed,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct QueryTaskInput {
    pub task_id: String,
    /// UTF-8 byte offset into the immutable complete result; omitted reads status only.
    #[serde(default)]
    pub result_cursor: Option<usize>,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct CancelTaskInput {
    pub task_id: String,
}

#[derive(Debug, thiserror::Error)]
enum ControlError {
    #[error("task controls require a Thread execution context")]
    MissingRuntime,
    #[error("wait timeout must be between 1 and 300000 milliseconds")]
    Timeout,
    #[error("task wait requires kind=task, mode=all or any, and nonempty unique refs")]
    WaitTargets,
    #[error("callIndex {0} must refer to an earlier call in this response")]
    WaitCallIndex(usize),
    #[error("result cursor is outside the result or splits a UTF-8 character")]
    Cursor,
    #[error(
        "Original result for terminal task {task_id:?} is unavailable. The task was not re-executed."
    )]
    ResultUnavailable { task_id: String },
    #[error("Saved result identity does not match task {task_id:?}")]
    ResultIdentity { task_id: String },
}

/// Task metadata in the model-visible status view, without the complete task's internal links.
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct TaskStatusView {
    pub task_id: String,
    pub tool_id: String,
    #[schemars(with = "String")]
    pub status: TaskStatus,
    pub cancel_requested: bool,
}

#[derive(Serialize, JsonSchema)]
struct QueryResult {
    task: TaskStatusView,
    #[serde(skip_serializing_if = "Option::is_none")]
    result: Option<ResultPage>,
}

#[derive(Serialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
struct ResultPage {
    content: String,
    next_cursor: Option<usize>,
    total_bytes: usize,
}
impl From<&TaskRecord> for TaskStatusView {
    fn from(task: &TaskRecord) -> Self {
        Self {
            task_id: task.id.clone(),
            tool_id: task.tool_id.clone(),
            status: task.status,
            cancel_requested: task.cancel_requested,
        }
    }
}

impl pl_agent_tool::Tool for TaskControlTool {
    type Input = pl_core::context::OpaquePayload;
    type Context = pl_core::tool::opaque::CallContext;
    type Output = pl_core::tool::ToolOutput;
    type Error = pl_core::tool::opaque::ToolError;

    fn definition(&self) -> &pl_agent_tool::ToolDefinition {
        &self.definition
    }

    async fn execute(
        &self,
        input: OpaquePayload,
        context: CallContext,
    ) -> Result<ToolOutput, ToolError> {
        let access = context
            .tasks
            .as_ref()
            .ok_or_else(|| ToolError::new(ControlError::MissingRuntime))?;
        match self.kind {
            TaskControlKind::Wait => {
                let input: WaitTasksInput =
                    pl_agent_tool::typed::decode_json(input.content()).map_err(ToolError::new)?;
                let timeout = input.timeout_ms.unwrap_or(60_000);
                if !(1..=300_000).contains(&timeout) {
                    return Err(ToolError::new(ControlError::Timeout));
                }
                let (ids, mode) = match (input.kind, input.mode) {
                    (Some(WaitKind::Task), Some(mode))
                        if input.task_ids.is_empty() && !input.refs.is_empty() =>
                    {
                        let ids = input
                            .refs
                            .into_iter()
                            .map(|reference| match reference {
                                WaitTaskRef::Call { call_index } => access
                                    .preceding_task_id(call_index)
                                    .ok_or(ControlError::WaitCallIndex(call_index)),
                                WaitTaskRef::Task { task_id } => Ok(task_id),
                            })
                            .collect::<Result<Vec<_>, _>>()
                            .map_err(ToolError::new)?;
                        if ids.iter().any(String::is_empty)
                            || ids.iter().collect::<std::collections::BTreeSet<_>>().len()
                                != ids.len()
                        {
                            return Err(ToolError::new(ControlError::WaitTargets));
                        }
                        (
                            ids,
                            match mode {
                                WaitMode::All => TaskWaitMode::All,
                                WaitMode::Any => TaskWaitMode::Any,
                            },
                        )
                    }
                    (None, None) if input.refs.is_empty() => {
                        (input.task_ids, TaskWaitMode::AnyOrMessage)
                    }
                    _ => return Err(ToolError::new(ControlError::WaitTargets)),
                };
                let result = access
                    .wait_for(
                        &ids,
                        mode,
                        Duration::from_millis(timeout),
                        context.cancellation.clone(),
                    )
                    .await
                    .map_err(ToolError::new)?;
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
                };
                let details = serde_json::to_value(payload).map_err(ToolError::new)?;
                let output = output(&view)?.with_details(details);
                let skip = match status {
                    Some(WaitStatus::InterruptedByInput) => {
                        Some(PlanSkipReason::InterruptedByInput)
                    }
                    Some(WaitStatus::TimedOut) => Some(PlanSkipReason::WaitTimedOut),
                    Some(WaitStatus::Failed) => Some(PlanSkipReason::WaitFailed),
                    _ => None,
                };
                Ok(match skip {
                    Some(reason) => output.skipping_remaining(reason),
                    None => output,
                })
            }
            TaskControlKind::Query => {
                let input: QueryTaskInput =
                    pl_agent_tool::typed::decode_json(input.content()).map_err(ToolError::new)?;
                query(access, input).await
            }
            TaskControlKind::Cancel => {
                let input: CancelTaskInput =
                    pl_agent_tool::typed::decode_json(input.content()).map_err(ToolError::new)?;
                let receipt = access
                    .cancel(input.task_id.clone())
                    .await
                    .map_err(ToolError::new)?;
                let view = serde_json::json!({"taskId":input.task_id,"cancellation":receipt});
                Ok(ToolOutput::json(view))
            }
        }
    }
}

async fn query(access: &TaskAccess, input: QueryTaskInput) -> Result<ToolOutput, ToolError> {
    let resident = match access.get(&input.task_id) {
        Ok(task) => Some(task),
        Err(ThreadError::TaskNotFound { .. }) => None,
        Err(error) => return Err(ToolError::new(error)),
    };
    let (task, delivery) = match resident {
        Some(task) if input.result_cursor.is_none() || task.status == TaskStatus::Running => {
            (task, None)
        }
        resident => {
            // Current may have relocated the call while History retains the original call ID.
            // Page the terminal task and delivery from the same committed fact.
            match access
                .durable(&input.task_id)
                .await
                .map_err(ToolError::new)?
            {
                Some(fact) => (fact.task, fact.delivery),
                None => (
                    resident.ok_or_else(|| {
                        ToolError::new(ThreadError::TaskNotFound {
                            task_id: input.task_id.clone(),
                        })
                    })?,
                    None,
                ),
            }
        }
    };
    if task.id != input.task_id {
        return Err(ToolError::new(ThreadError::TaskNotFound {
            task_id: input.task_id,
        }));
    }
    if input.result_cursor.is_some() && task.status != TaskStatus::Running && delivery.is_none() {
        return Err(ToolError::new(ControlError::ResultUnavailable {
            task_id: input.task_id,
        }));
    }
    let result = if let Some(start) = input.result_cursor
        && let Some(delivery) = delivery
    {
        if delivery.call_id != task.call_id
            || delivery.tool_id != task.tool_id
            || !matches!(
                (task.status, &delivery.outcome),
                (TaskStatus::Succeeded, ToolOutcome::Succeeded)
                    | (TaskStatus::Failed, ToolOutcome::Failed(_))
                    | (TaskStatus::Cancelled, ToolOutcome::Cancelled)
                    | (TaskStatus::Interrupted, ToolOutcome::Interrupted)
            )
        {
            return Err(ToolError::new(ControlError::ResultIdentity {
                task_id: input.task_id,
            }));
        }
        let text = serde_json::to_string(delivery.output.result()).map_err(ToolError::new)?;
        if start > text.len() || !text.is_char_boundary(start) {
            return Err(ToolError::new(ControlError::Cursor));
        }
        let mut end = start.saturating_add(8192).min(text.len());
        while !text.is_char_boundary(end) {
            end -= 1;
        }
        Some(ResultPage {
            content: text[start..end].to_owned(),
            next_cursor: (end < text.len()).then_some(end),
            total_bytes: text.len(),
        })
    } else {
        None
    };
    output(&QueryResult {
        task: TaskStatusView::from(&task),
        result,
    })
}

fn output(view: &impl Serialize) -> Result<ToolOutput, ToolError> {
    serde_json::to_value(view)
        .map(ToolOutput::json)
        .map_err(ToolError::new)
}

/// Lists this Thread's tasks without consuming messages or task results.
#[derive(Debug, Default)]
pub struct ListTasksTool;

impl ListTasksTool {
    /// Stable declaration for recovering task identities after a model context change.
    pub fn declaration() -> pl_agent_tool::ToolDefinition {
        list_tasks_tool_definition()
    }
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ListTasksInput {}

impl pl_agent_tool::typed::TypedTool for ListTasksTool {
    const NAME: &'static str = LIST_TASKS_TOOL_NAME;
    const DESCRIPTION: &'static str = LIST_TASKS_TOOL_DESCRIPTION;
    type Args = ListTasksInput;
    type Context = pl_core::tool::opaque::CallContext;
    type Output = pl_core::tool::ToolOutput;
    type Error = pl_core::tool::opaque::ToolError;

    async fn execute(&self, _: Self::Args, context: CallContext) -> Result<ToolOutput, ToolError> {
        let access = context
            .tasks
            .as_ref()
            .ok_or_else(|| ToolError::new(ControlError::MissingRuntime))?;
        let tasks = access.list();
        let view = tasks.iter().map(TaskStatusView::from).collect::<Vec<_>>();
        output(&view)
    }
}

pub fn list_tasks_tool_definition() -> pl_agent_tool::ToolDefinition {
    pl_agent_tool::ToolDefinition::json(
        LIST_TASKS_TOOL_NAME,
        LIST_TASKS_TOOL_DESCRIPTION,
        pl_agent_tool::typed::input_schema_for::<ListTasksInput>(),
    )
    .expect("static tool definition")
    .with_output_schema(crate::binding::program_schema::<Vec<TaskStatusView>>())
    .expect("static task list schema")
}

const LIST_TASKS_TOOL_NAME: &str = "list_tool_tasks";
const LIST_TASKS_TOOL_DESCRIPTION: &str = "List this Thread active and resident tasks without consuming results. Completed tasks may leave this list; keep returned taskId values and use get_tool_task to read their saved results.";

pub fn wait_definition() -> pl_agent_tool::ToolDefinition {
    pl_agent_tool::ToolDefinition::json("wait",
                r#"Top-level dependency barrier. In ONE model response you may declare background exec calls, then wait with {"kind":"task","mode":"all","refs":[{"callIndex":0},{"callIndex":1}]}, then a dependent tool. callIndex is zero-based, strictly earlier in this response; across responses use {"taskId":"task:..."} from the receipt. all continues only after every target succeeds; any continues at a terminal target. Failure, timeout or new user input can skip dependent calls. Wait never cancels background tasks and returns statuses only; results arrive separately. With kind, mode and refs omitted, taskIds observes any listed terminal task or inbox message; omit taskIds to wait for inbox messages only."#, pl_agent_tool::typed::input_schema_for::<crate::task_control::WaitTasksInput>()).expect("static tool definition")
        .with_output_schema(crate::binding::program_schema::<WaitTasksView>()).expect("static wait schema")
}

pub fn query_definition() -> pl_agent_tool::ToolDefinition {
    pl_agent_tool::ToolDefinition::json("get_tool_task",
                "Read this Thread receipt taskId without consuming events. resultCursor=0 starts UTF-8 byte pages of the original tool result. Check task identity and status, append result.content in cursor order until nextCursor is null, then decode the joined JSON. The program value, when present, is in data.value. This cursor does not page raw stdout/stderr files. Finished results remain queryable after resident eviction; never rerun commands to recover output.", pl_agent_tool::typed::input_schema_for::<crate::task_control::QueryTaskInput>()).expect("static tool definition")
        .with_output_schema(crate::binding::program_schema::<QueryResult>()).expect("static task query schema")
}

pub fn cancel_definition() -> pl_agent_tool::ToolDefinition {
    pl_agent_tool::ToolDefinition::json("cancel_tool_task",
                "Request cancellation of one task. The acknowledgement is not proof of process exit; use wait to observe its terminal result.", pl_agent_tool::typed::input_schema_for::<crate::task_control::CancelTaskInput>()).expect("static tool definition")
        .with_output_schema(serde_json::json!({"type":"object","properties":{
            "taskId":{"type":"string"},"cancellation":{"enum":["requested","alreadyRequested","alreadyFinished"]}
        },"required":["taskId","cancellation"],"additionalProperties":false}))
        .expect("static cancellation schema")
}

//! Model-callable task controls over the Thread's restricted task capability.
mod wait;

use crate::{
    context::OpaquePayload,
    thread::{TaskAccess, ThreadError, ToolOutcome},
    tool::{
        ToolOutput,
        opaque::{CallContext, Registration, ToolError},
    },
};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

pub use crate::thread::task::{TaskRecord, TaskStatus};
pub use wait::{
    InboxMatch, WaitEventSource, WaitKind, WaitMode, WaitSpec, WaitStatus, WaitTaskRef,
    WaitTasksView,
};

/// Model-visible task status without the scheduler's internal links.
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct TaskStatusView {
    pub task_id: String,
    pub tool_id: String,
    #[schemars(with = "String")]
    pub status: TaskStatus,
    pub cancel_requested: bool,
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

/// Task control appearance; scheduling and state transitions remain in core.
#[derive(Debug, Clone, Copy)]
pub enum TaskControlKind {
    Wait,
    Query,
    Cancel,
}

#[derive(Debug)]
struct TaskControlTool {
    definition: pl_agent_tool::ToolDefinition,
    cancel: bool,
}

impl TaskControlKind {
    pub fn declaration(self) -> pl_agent_tool::ToolDefinition {
        match self {
            Self::Wait => wait_definition(),
            Self::Query => query_definition(),
            Self::Cancel => cancel_definition(),
        }
    }

    /// Explicitly opts in to one operation; only Cancel grants cancellation authority.
    pub fn register(self) -> Result<Registration, crate::binding::BindingError> {
        let definition = self.declaration();
        let prepared = crate::binding::prepare_registration(
            definition.name(),
            &definition,
            crate::binding::ToolCallPolicy::DirectOnly,
        )?;
        Ok(self.registration(definition, prepared))
    }

    /// Registers the selected operation with the authority it needs.
    pub fn registration(
        self,
        definition: pl_agent_tool::ToolDefinition,
        prepared: crate::tool::opaque::PreparedRegistration,
    ) -> Registration {
        match self {
            Self::Wait => wait::WaitTool::registration(definition, prepared),
            Self::Query => prepared.attach(pl_agent_tool::ToolHandle::new(TaskControlTool {
                definition,
                cancel: false,
            })),
            Self::Cancel => prepared
                .attach(pl_agent_tool::ToolHandle::new(TaskControlTool {
                    definition,
                    cancel: true,
                }))
                .with_task_cancellation(),
        }
    }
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
    #[error("result cursor is outside the result or splits a UTF-8 character")]
    Cursor,
    #[error(
        "Original result for terminal task {task_id:?} is unavailable. The task was not re-executed."
    )]
    ResultUnavailable { task_id: String },
    #[error("Saved result identity does not match task {task_id:?}")]
    ResultIdentity { task_id: String },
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
impl pl_agent_tool::Tool for TaskControlTool {
    type Input = crate::context::OpaquePayload;
    type Context = crate::tool::opaque::CallContext;
    type Output = crate::tool::ToolOutput;
    type Error = crate::tool::opaque::ToolError;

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
        if self.cancel {
            let input: CancelTaskInput =
                pl_agent_tool::typed::decode_json(input.content()).map_err(ToolError::new)?;
            let receipt = access
                .cancel(input.task_id.clone())
                .await
                .map_err(ToolError::new)?;
            let view = serde_json::json!({"taskId":input.task_id,"cancellation":receipt});
            Ok(ToolOutput::json(view))
        } else {
            let input: QueryTaskInput =
                pl_agent_tool::typed::decode_json(input.content()).map_err(ToolError::new)?;
            query(access, input).await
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
        let mut end = start.saturating_add(QUERY_PAGE_BYTES).min(text.len());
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

const QUERY_PAGE_BYTES: usize = 32 * 1024;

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

    pub fn register() -> Result<Registration, crate::binding::BindingError> {
        let tool = crate::binding::prepare_native_tool::<Self>()?
            .with_output_schema(crate::binding::program_schema::<Vec<TaskStatusView>>())?;
        let registration = crate::binding::prepare_registration(
            LIST_TASKS_TOOL_NAME,
            tool.definition(),
            crate::binding::ToolCallPolicy::DirectOnly,
        )?;
        Ok(registration.attach(pl_agent_tool::ToolHandle::new(tool.attach(Self))))
    }
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ListTasksInput {}

impl pl_agent_tool::typed::TypedTool for ListTasksTool {
    const NAME: &'static str = LIST_TASKS_TOOL_NAME;
    const DESCRIPTION: &'static str = LIST_TASKS_TOOL_DESCRIPTION;
    type Args = ListTasksInput;
    type Context = crate::tool::opaque::CallContext;
    type Output = crate::tool::ToolOutput;
    type Error = crate::tool::opaque::ToolError;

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
                r#"Top-level dependency barrier. In ONE model response you may declare background exec calls, then wait with {"kind":"task","mode":"all","refs":[{"callIndex":0},{"callIndex":1}]}, then a dependent tool. callIndex is zero-based, strictly earlier in this response; across responses use {"taskId":"task:..."} from the receipt. all continues only after every target succeeds; any continues at a terminal target. Failure, timeout or new user input can skip dependent calls. Wait never cancels background tasks and returns statuses only; results arrive separately. Use {"kind":"delay","durationMs":1000} for a cancellable delay or {"kind":"event","source":"inbox","afterCursor":0,"match":{"sourceId":"agent:..."}} for a message newer than a retained cursor. Omit afterCursor to wait from the current inbox read position. The optional match restricts the source identity. Event wait returns eventCursor or an explicit event_source_gap."#, pl_agent_tool::typed::input_schema_for::<WaitSpec>()).expect("static tool definition")
        .with_output_schema(crate::binding::program_schema::<WaitTasksView>()).expect("static wait schema")
}

pub fn query_definition() -> pl_agent_tool::ToolDefinition {
    pl_agent_tool::ToolDefinition::json("get_tool_task",
                "Read this Thread receipt taskId without consuming events. resultCursor=0 starts UTF-8 byte pages of the original tool result. Check task identity and status, append result.content in cursor order until nextCursor is null, then decode the joined JSON. The program value, when present, is in data.value. This cursor does not page raw stdout/stderr files. Finished results remain queryable after resident eviction; never rerun commands to recover output.", pl_agent_tool::typed::input_schema_for::<crate::control::task_control::QueryTaskInput>()).expect("static tool definition")
        .with_output_schema(crate::binding::program_schema::<QueryResult>()).expect("static task query schema")
}

pub fn cancel_definition() -> pl_agent_tool::ToolDefinition {
    pl_agent_tool::ToolDefinition::json("cancel_tool_task",
                "Request cancellation of one task. The acknowledgement is not proof of process exit; use wait to observe its terminal result.", pl_agent_tool::typed::input_schema_for::<crate::control::task_control::CancelTaskInput>()).expect("static tool definition")
        .with_output_schema(serde_json::json!({"type":"object","properties":{
            "taskId":{"type":"string"},"cancellation":{"enum":["requested","alreadyRequested","alreadyFinished"]}
        },"required":["taskId","cancellation"],"additionalProperties":false}))
        .expect("static cancellation schema")
}

//! Model controls for admitted Program tasks.
use crate::{
    binding::{BindingError, PreparedNativeTool, prepare_native_tool},
    thread::{TaskAccess, ThreadError, ToolOutcome, task::TaskKind},
    tool::{
        ToolOutput,
        opaque::{CallContext, Registration, ToolError},
    },
};
use pl_agent_tool::{DefinitionError, ToolDefinition};
use serde::Deserialize;
use serde_json::{Value, json};

pub use crate::thread::task::{TaskRecord, TaskStatus};

#[derive(Debug)]
pub struct TaskControl;

#[derive(Debug, Deserialize, schemars::JsonSchema)]
#[serde(tag = "op", rename_all = "camelCase", deny_unknown_fields)]
#[schemars(transform = super::discover_tools::object_union)]
pub enum TaskInput {
    List {
        status: Option<TaskStatus>,
        cursor: Option<String>,
        #[schemars(range(min = 1, max = 50))]
        limit: Option<usize>,
    },
    Get {
        id: String,
    },
    Read {
        id: String,
        cursor: Option<usize>,
        #[schemars(range(min = 1, max = 65536))]
        limit: Option<usize>,
    },
    Cancel {
        id: String,
    },
    Wait {},
}

impl TaskControl {
    pub fn prepare() -> Result<PreparedNativeTool<Self>, DefinitionError> {
        prepare_native_tool::<Self>()
    }
}

impl pl_agent_tool::typed::TypedTool for TaskControl {
    const NAME: &'static str = "task";
    const DESCRIPTION: &'static str = "List, inspect, read a result page for, or request cancellation of an admitted Lua program, or wait for the next deliverable Thread event with op: wait.";
    type Args = TaskInput;
    type Context = CallContext;
    type Output = ToolOutput;
    type Error = ToolError;

    async fn execute(
        &self,
        request: TaskInput,
        context: CallContext,
    ) -> Result<ToolOutput, ToolError> {
        let access = context
            .tasks
            .as_ref()
            .ok_or_else(|| ToolError::new(ThreadError::TaskAccessDenied))?;
        let result = match request {
            TaskInput::List {
                status,
                cursor,
                limit,
            } => {
                let limit = super::page_limit(limit, 20, 50)?;
                let mut tasks = access
                    .list()
                    .into_iter()
                    .filter(|task| {
                        task.kind == TaskKind::Program
                            && status.is_none_or(|status| task.status == status)
                    })
                    .collect::<Vec<_>>();
                tasks.sort_unstable_by(|a, b| task_order(a).cmp(&task_order(b)));
                let filter = serde_json::to_string(&status).map_err(ToolError::new)?;
                let start = match cursor.as_deref() {
                    None => 0,
                    Some(cursor) => {
                        let (thread, bound, ordinal, id): (String, String, u64, String) =
                            hex::decode(cursor)
                                .ok()
                                .and_then(|bytes| serde_json::from_slice(&bytes).ok())
                                .ok_or_else(|| {
                                    ToolError::new(super::ControlInputError::StaleCursor)
                                })?;
                        if thread != context.thread_id || bound != filter {
                            return Err(ToolError::new(super::ControlInputError::StaleCursor));
                        }
                        tasks.partition_point(|task| task_order(task) <= (ordinal, id.as_str()))
                    }
                };
                let end = (start + limit).min(tasks.len());
                let next = if end < tasks.len() {
                    let (ordinal, id) = task_order(&tasks[end - 1]);
                    Some(hex::encode(
                        serde_json::to_vec(&(&context.thread_id, filter, ordinal, id))
                            .map_err(ToolError::new)?,
                    ))
                } else {
                    None
                };
                json!({"tasks": tasks[start..end].iter().map(summary).collect::<Vec<_>>(), "nextCursor": next})
            }
            TaskInput::Get { id } => {
                let (task, delivery) = program(access, &id).await.map_err(ToolError::new)?;
                let mut result = summary(&task);
                let preview = delivery.as_ref().map_or_else(
                    || access.preview(&id),
                    |delivery| crate::thread::background::output_preview(delivery.output.content()),
                );
                result["preview"] = json!(preview);
                result["resultAvailable"] = json!(delivery.is_some());
                let error = match delivery.as_ref().map(|delivery| &delivery.outcome) {
                    Some(ToolOutcome::Failed(error)) => Some(
                        json!({"code": error.control_error_code(), "message": error.to_string()}),
                    ),
                    _ => task_status_error(task.status),
                };
                if let Some(error) = error {
                    result["error"] = error;
                }
                result
            }
            TaskInput::Read { id, cursor, limit } => {
                let start = cursor.unwrap_or_default();
                let limit = super::page_limit(limit, 32 * 1024, 64 * 1024)?;
                let (task, delivery) = program(access, &id).await.map_err(ToolError::new)?;
                if task.status.is_terminal() {
                    let delivery =
                        delivery.ok_or_else(|| ToolError::new(ThreadError::TaskNotAvailable))?;
                    let text =
                        serde_json::to_string(delivery.output.result()).map_err(ToolError::new)?;
                    if start > text.len() || !text.is_char_boundary(start) {
                        return Err(ToolError::new(super::ControlInputError::InvalidArgument));
                    }
                    let end = if start < text.len() {
                        // A page must make progress even when the next scalar exceeds the limit.
                        let width = text[start..]
                            .chars()
                            .next()
                            .expect("nonempty suffix")
                            .len_utf8();
                        let mut end = start.saturating_add(limit.max(width)).min(text.len());
                        while !text.is_char_boundary(end) {
                            end -= 1;
                        }
                        end
                    } else {
                        start
                    };
                    json!({"id": id, "cursor": start, "nextCursor": (end < text.len()).then_some(end), "content": &text[start..end], "terminal": true})
                } else {
                    json!({"id": id, "cursor": start, "nextCursor": null, "content": "", "terminal": false})
                }
            }
            TaskInput::Wait {} => json!({"status": "waiting"}),
            TaskInput::Cancel { id } => {
                let receipt = access.cancel(id.clone()).await.map_err(ToolError::new)?;
                json!({"id": id, "cancellation": receipt})
            }
        };
        Ok(ToolOutput::json(result))
    }
}

pub(crate) fn waits_for_event(call: &crate::model::ModelToolCall) -> bool {
    use pl_agent_tool::typed::TypedTool;
    call.tool_id == TaskControl::NAME
        && matches!(
            serde_json::from_str::<TaskInput>(call.arguments.content()),
            Ok(TaskInput::Wait {})
        )
}

fn task_order(task: &TaskRecord) -> (u64, &str) {
    (task.started_sequence.unwrap_or_default(), &task.id)
}

fn summary(task: &TaskRecord) -> Value {
    let wake = task.wake_interval.map_or(-1, |duration| {
        i64::try_from(duration.as_millis()).unwrap_or(i64::MAX)
    });
    json!({"id": task.id, "status": task.status, "elapsedMs": task.elapsed_ms(), "wakeIntervalMs": wake, "cancelRequested": task.cancel_requested})
}

fn task_status_error(status: TaskStatus) -> Option<Value> {
    let error = match status {
        TaskStatus::Cancelled => ThreadError::Cancelled,
        TaskStatus::TimedOut => ThreadError::TaskTimedOut,
        TaskStatus::Interrupted => ThreadError::TaskInterrupted,
        _ => return None,
    };
    Some(json!({"code": error.control_error_code(), "message": error.to_string()}))
}

async fn program(
    access: &TaskAccess,
    id: &str,
) -> Result<(TaskRecord, Option<crate::thread::ToolDelivery>), ThreadError> {
    match access.get(id) {
        Ok(task) if task.kind != TaskKind::Program => {
            return Err(ThreadError::TaskNotFound {
                task_id: id.to_owned(),
            });
        }
        Ok(task) if !task.status.is_terminal() => return Ok((task, None)),
        Ok(_) | Err(ThreadError::TaskNotFound { .. }) => (),
        Err(error) => return Err(error),
    }
    access
        .durable(id)
        .await?
        .filter(|fact| fact.task.id == id && fact.task.kind == TaskKind::Program)
        .map(|fact| (fact.task, fact.delivery))
        .ok_or_else(|| ThreadError::TaskNotFound {
            task_id: id.to_owned(),
        })
}

pub fn declaration() -> ToolDefinition {
    TaskControl::prepare()
        .expect("static task declaration")
        .definition()
        .clone()
}

pub fn register() -> Result<Registration, BindingError> {
    Ok(super::register_native(TaskControl)?
        .into_inline_control()
        .with_task_cancellation())
}

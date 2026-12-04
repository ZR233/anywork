//! Model controls for admitted Program tasks.
use crate::{
    binding::{BindingError, PreparedNativeTool, prepare_native_tool},
    thread::{
        AgentHost, TaskAccess, ThreadError, ToolOutcome, task::TaskKind, task_access::TaskReader,
    },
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
    const DESCRIPTION: &'static str = r#"Manage admitted Lua programs through this top-level tool. List, get, read, or request cancellation. For get/read/cancel, use the complete id from the Program receipt. If an event wakes you while a needed result is still pending, call {"op":"wait"} to wait for the next deliverable Thread event."#;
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
        execute(request, &context.thread_id, Access::Native(access), None).await
    }
}

enum Access<'a> {
    Native(&'a TaskAccess),
    External {
        host: &'a AgentHost,
        reader: TaskReader,
        cancellation: tokio_util::sync::CancellationToken,
        request_task: Option<String>,
    },
}

impl Access<'_> {
    fn reader(&self) -> &TaskReader {
        match self {
            Self::Native(access) => &access.reader,
            Self::External { reader, .. } => reader,
        }
    }

    async fn cancel(
        &self,
        id: &str,
    ) -> Result<crate::thread::task::TaskCancellationReceipt, ThreadError> {
        match self {
            Self::Native(access) => access.cancel(id.to_owned()).await,
            Self::External { host, .. } => {
                let (task, _) = program(self, id).await?;
                if task.status.is_terminal() {
                    return Ok(crate::thread::task::TaskCancellationReceipt::AlreadyFinished);
                }
                host.cancel_task(id.to_owned()).await
            }
        }
    }
}

/// Project an authorized external Program query through the same control as Native.
pub async fn execute_external(
    host: &AgentHost,
    request: TaskInput,
    key: Option<String>,
    cancellation: tokio_util::sync::CancellationToken,
) -> Result<ToolOutput, ToolError> {
    if matches!(request, TaskInput::Wait {})
        || (key.is_some() && !matches!(request, TaskInput::List { .. }))
    {
        return Err(ToolError::new(super::ControlInputError::InvalidArgument));
    }
    let (reader, request_task) = host
        .external_task_reader(key.clone())
        .await
        .map_err(ToolError::new)?;
    execute(
        request,
        &host.runtime_epoch().to_string(),
        Access::External {
            host,
            reader,
            cancellation,
            request_task,
        },
        key,
    )
    .await
}

/// Reads the same Program fact used by the ordinary task control, for modern MCP Tasks.
pub async fn query_external_program(
    host: &AgentHost,
    id: &str,
    cancellation: tokio_util::sync::CancellationToken,
) -> Result<(TaskRecord, Option<crate::thread::ToolDelivery>), ThreadError> {
    let (reader, _) = host.external_task_reader(None).await?;
    program(
        &Access::External {
            host,
            reader,
            cancellation,
            request_task: None,
        },
        id,
    )
    .await
}

async fn execute(
    request: TaskInput,
    scope: &str,
    access: Access<'_>,
    client_request_id: Option<String>,
) -> Result<ToolOutput, ToolError> {
    let mut media = Vec::new();
    let result = match request {
        TaskInput::List {
            status,
            cursor,
            limit,
        } => {
            let limit = super::page_limit(limit, 20, 50)?;
            let candidates = match (&access, &client_request_id) {
                (Access::External { request_task, .. }, Some(_)) => match request_task {
                    Some(id) => vec![program(&access, id).await.map_err(ToolError::new)?.0],
                    None => Vec::new(),
                },
                (Access::External { .. }, None) => access.reader().list_including_terminal(),
                (Access::Native(_), None) => access.reader().list(),
                (Access::Native(_), Some(_)) => {
                    return Err(ToolError::new(super::ControlInputError::InvalidArgument));
                }
            };
            let mut tasks = candidates
                .into_iter()
                .filter(|task| {
                    task.kind == TaskKind::Program
                        && status.is_none_or(|status| task.status == status)
                })
                .collect::<Vec<_>>();
            tasks.sort_unstable_by(|a, b| task_order(a).cmp(&task_order(b)));
            let filter = match &access {
                Access::Native(_) => serde_json::to_string(&status),
                Access::External { .. } => serde_json::to_string(&(status, client_request_id)),
            }
            .map_err(ToolError::new)?;
            let start = match cursor.as_deref() {
                None => 0,
                Some(cursor) => {
                    let (thread, bound, ordinal, id): (String, String, u64, String) =
                        hex::decode(cursor)
                            .ok()
                            .and_then(|bytes| serde_json::from_slice(&bytes).ok())
                            .ok_or_else(|| ToolError::new(super::ControlInputError::StaleCursor))?;
                    if thread != scope || bound != filter {
                        return Err(ToolError::new(super::ControlInputError::StaleCursor));
                    }
                    tasks.partition_point(|task| task_order(task) <= (ordinal, id.as_str()))
                }
            };
            let end = (start + limit).min(tasks.len());
            let next = if end < tasks.len() {
                let (ordinal, id) = task_order(&tasks[end - 1]);
                Some(hex::encode(
                    serde_json::to_vec(&(scope, filter, ordinal, id)).map_err(ToolError::new)?,
                ))
            } else {
                None
            };
            json!({"tasks": tasks[start..end].iter().map(summary).collect::<Vec<_>>(), "nextCursor": next})
        }
        TaskInput::Get { id } => {
            let (task, delivery) = program(&access, &id).await.map_err(ToolError::new)?;
            let mut result = summary(&task);
            let preview = delivery.as_ref().map_or_else(
                || access.reader().preview(&id),
                |delivery| crate::thread::background::output_preview(delivery.output.content()),
            );
            result["preview"] = json!(preview);
            result["resultAvailable"] = json!(delivery.is_some());
            let error = task_failure(&task, delivery.as_ref());
            if let Some(error) = error {
                result["error"] = json!(error);
            }
            result
        }
        TaskInput::Read { id, cursor, limit } => {
            let start = cursor.unwrap_or_default();
            let limit = super::page_limit(limit, 32 * 1024, 64 * 1024)?;
            let (task, delivery) = program(&access, &id).await.map_err(ToolError::new)?;
            if task.status.is_terminal() {
                let delivery =
                    delivery.ok_or_else(|| ToolError::new(ThreadError::TaskNotAvailable))?;
                if start == 0 && matches!(access, Access::External { .. }) {
                    media.extend(
                        delivery
                            .output
                            .content()
                            .iter()
                            .filter(|part| {
                                matches!(
                                    part,
                                    crate::context::ContextContent::Resource { .. }
                                        | crate::context::ContextContent::Media { .. }
                                )
                            })
                            .cloned(),
                    );
                }
                let text =
                    serde_json::to_string(delivery.output.result()).map_err(ToolError::new)?;
                let mut page = utf8_page(&id, &text, start, limit)?;
                page["terminal"] = json!(true);
                page
            } else {
                json!({"id": id, "cursor": start, "nextCursor": null, "content": "", "terminal": false})
            }
        }
        TaskInput::Wait {} => {
            return Ok(ToolOutput::json(json!({"status": "waiting"})).passive());
        }
        TaskInput::Cancel { id } => {
            let receipt = access.cancel(&id).await.map_err(ToolError::new)?;
            json!({"id": id, "cancellation": receipt})
        }
    };
    if media.is_empty() {
        return Ok(ToolOutput::json(result));
    }
    media.insert(
        0,
        crate::context::ContextContent::Text {
            text: result.to_string().into(),
        },
    );
    Ok(ToolOutput::from_data(result, media))
}

/// Projects a page of an original, with byte offsets and progress at UTF-8 boundaries.
pub fn utf8_page(id: &str, text: &str, start: usize, limit: usize) -> Result<Value, ToolError> {
    if !(1..=65536).contains(&limit) || start > text.len() || !text.is_char_boundary(start) {
        return Err(ToolError::new(super::ControlInputError::InvalidArgument));
    }
    let end = if let Some(next) = text[start..].chars().next() {
        text.floor_char_boundary(
            start
                .saturating_add(limit.max(next.len_utf8()))
                .min(text.len()),
        )
    } else {
        start
    };
    Ok(json!({
        "id": id, "cursor": start, "nextCursor": (end < text.len()).then_some(end),
        "content": &text[start..end],
    }))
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

#[derive(Debug, serde::Serialize)]
pub struct TaskFailure {
    pub code: &'static str,
    pub message: String,
}

/// The committed execution failure, shared by ordinary and protocol task queries.
pub fn task_failure(
    task: &TaskRecord,
    delivery: Option<&crate::thread::ToolDelivery>,
) -> Option<TaskFailure> {
    let error = match task.status {
        TaskStatus::Cancelled => ThreadError::Cancelled,
        TaskStatus::TimedOut => ThreadError::TaskTimedOut,
        TaskStatus::Interrupted => ThreadError::TaskInterrupted,
        TaskStatus::Failed => {
            let Some(ToolOutcome::Failed(error)) = delivery.map(|item| &item.outcome) else {
                return None;
            };
            return Some(TaskFailure {
                code: error.control_error_code(),
                message: error.to_string(),
            });
        }
        TaskStatus::Queued
        | TaskStatus::Running
        | TaskStatus::Cancelling
        | TaskStatus::Succeeded => {
            return None;
        }
    };
    Some(TaskFailure {
        code: error.control_error_code(),
        message: error.to_string(),
    })
}

async fn program(
    access: &Access<'_>,
    id: &str,
) -> Result<(TaskRecord, Option<crate::thread::ToolDelivery>), ThreadError> {
    if let Access::External { host, .. } = access
        && !host.owns_external_program(id)
    {
        return Err(ThreadError::TaskNotFound {
            task_id: id.to_owned(),
        });
    }
    match access.reader().get(id) {
        Ok(task)
            if task.kind != TaskKind::Program
                || matches!(access, Access::External { host, .. } if task.external_epoch != Some(host.runtime_epoch())) =>
        {
            return Err(ThreadError::TaskNotFound {
                task_id: id.to_owned(),
            });
        }
        Ok(task) if !task.status.is_terminal() => return Ok((task, None)),
        Ok(_) | Err(ThreadError::TaskNotFound { .. }) => (),
        Err(error) => return Err(error),
    }
    match access {
        Access::Native(access) => access.durable(id).await,
        Access::External {
            reader,
            cancellation,
            ..
        } => {
            reader
                .durable(id, cancellation, || std::future::ready(Ok(())))
                .await
        }
    }?
    .filter(|fact| fact.task.id == id && fact.task.kind == TaskKind::Program &&
        !matches!(access, Access::External { host, .. } if fact.task.external_epoch != Some(host.runtime_epoch())))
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

use std::sync::Arc;

use rmcp::{
    RoleServer, ServerHandler,
    model::{
        CallToolRequestParams, CallToolResponse, CallToolResult, CancelTaskParams,
        ClientCapabilities, ContentBlock, CreateTaskResult, DetailedTask, ErrorData, GetTaskParams,
        GetTaskResult, InputRequiredResult, JsonObject, ListToolsResult, MetaObject,
        PaginatedRequestParams, ProtocolVersion, ServerCapabilities, ServerConfig, Task,
        TaskPayload, TaskStatus, Tool, UpdateTaskParams,
    },
    service::RequestContext,
};
use serde_json::{Value, json};

use crate::{
    HostCall, HostCallOutcome, HostCallState, HostError, HostInvocation, HostResult, HostTools,
    types::{PENDING_STATUS, call_metadata},
};

/// The same protocol service is used by in-process HTTP and IPC-backed stdio.
#[derive(Clone)]
pub struct HostMcpService<B> {
    backend: B,
}

impl<B: HostTools> HostMcpService<B> {
    pub fn new(backend: B) -> Self {
        Self { backend }
    }

    async fn read_task(
        &self,
        task_id: String,
        context: RequestContext<RoleServer>,
    ) -> Result<HostCall, ErrorData> {
        require_tasks(&context)?;
        let cancellation = context.ct.child_token();
        let _cancel_on_drop = cancellation.clone().drop_guard();
        self.backend
            .get_call(task_id, cancellation)
            .await
            .map_err(protocol_error)
    }
}

fn protocol_error(error: HostError) -> ErrorData {
    match error {
        HostError::InvalidToolInput(diagnostic) => {
            ErrorData::invalid_params(diagnostic.message.clone(), Some(json!(diagnostic)))
        }
        // SEP-2663 uses INVALID_PARAMS for an invalid or nonexistent task ID.
        HostError::InvalidRequest | HostError::TooLarge | HostError::CallUnavailable => {
            ErrorData::invalid_params(error.to_string(), None)
        }
        _ => ErrorData::internal_error(error.to_string(), None),
    }
}

fn call_protocol_error(error: HostError, call_id: &str) -> ErrorData {
    let mut error = protocol_error(error);
    error.data = Some(serde_json::json!({"taskId":call_id,"callId":call_id}));
    error
}

fn is_modern(context: &RequestContext<RoleServer>) -> bool {
    context.protocol_version() == Some(ProtocolVersion::V_2026_07_28)
}

fn supports_tasks(context: &RequestContext<RoleServer>) -> bool {
    is_modern(context)
        && context
            .meta
            .client_capabilities()
            .is_some_and(|capabilities| capabilities.supports_tasks())
}

fn require_tasks(context: &RequestContext<RoleServer>) -> Result<(), ErrorData> {
    if supports_tasks(context) {
        return Ok(());
    }
    Err(ErrorData::missing_required_client_capability(
        ClientCapabilities::builder().enable_tasks().build(),
    ))
}

fn task(call: &HostCall) -> Task {
    let mut task = Task::new(
        call.call_id.clone(),
        TaskStatus::Working,
        call.created_at.clone(),
        call.updated_at.clone(),
    );
    task.ttl_ms = call.ttl_ms;
    task.poll_interval_ms = call.poll_interval_ms;
    task
}

fn pending_receipt(call_id: &str, receipt: Option<HostResult>) -> CallToolResult {
    let Some(receipt) = receipt else {
        return HostResult::json(
            json!({
                "taskId": call_id,
                "status": PENDING_STATUS,
                "message": "Execution is owned by this instance. Query its original task through this MCP session."
            }),
            false,
        )
        .into_call_tool_result(Some(call_id));
    };
    let mut result = receipt.into_call_tool_result(Some(call_id));
    let query = json!({"taskId":call_id});
    result.content.push(ContentBlock::text(format!(
        "Host interaction is pending. Query its decision with anywork_interaction_status; host call {query}."
    )));
    result
}

fn cancelled_receipt(call_id: &str, partial_result: Option<HostResult>) -> CallToolResult {
    match partial_result {
        Some(result) => result.into_call_tool_result(Some(call_id)),
        None => CallToolResult::error(vec![ContentBlock::text("Host call was cancelled.")])
            .with_meta(Some(call_metadata(Some(call_id)))),
    }
}

fn json_object(value: &impl serde::Serialize) -> Result<JsonObject, ErrorData> {
    match serde_json::to_value(value) {
        Ok(Value::Object(object)) => Ok(object),
        _ => Err(ErrorData::internal_error("invalid host task payload", None)),
    }
}

impl<B: HostTools> ServerHandler for HostMcpService<B> {
    fn get_info(&self) -> ServerConfig {
        let mut config = ServerConfig::default();
        config.capabilities = ServerCapabilities::builder()
            .enable_tools()
            .enable_tasks()
            .build();
        config.instructions = Some("Use anywork_ tools for anywork-managed collaboration. Tool prefixes do not change permissions.".into());
        config
    }

    async fn list_tools(
        &self,
        request: Option<PaginatedRequestParams>,
        _: RequestContext<RoleServer>,
    ) -> Result<ListToolsResult, ErrorData> {
        if request.is_some_and(|request| request.cursor.is_some()) {
            return Err(ErrorData::invalid_params(
                "this tool list is not paginated",
                None,
            ));
        }
        let tools = self
            .backend
            .catalog()
            .await
            .map_err(protocol_error)?
            .into_iter()
            .map(|entry| {
                let mut tool = Tool::default();
                tool.name = entry.tool_id.into();
                tool.description = Some(entry.description.into());
                tool.input_schema = Arc::new(entry.input_schema);
                tool.output_schema = entry.output_schema.map(Arc::new);
                tool
            })
            .collect();
        Ok(ListToolsResult {
            tools,
            ..Default::default()
        })
    }

    async fn call_tool(
        &self,
        request: CallToolRequestParams,
        context: RequestContext<RoleServer>,
    ) -> Result<CallToolResponse, ErrorData> {
        // Studio owns the user's response. This protocol continuation only observes it.
        if request.input_responses.is_some() {
            return Err(ErrorData::invalid_params(
                "host tools do not accept inputResponses",
                None,
            ));
        }
        let first_call = request.request_state.is_none();
        let can_return_request_state = first_call && is_modern(&context);
        let can_return_task = first_call && supports_tasks(&context);
        let tool_id = self
            .backend
            .catalog()
            .await
            .map_err(protocol_error)?
            .into_iter()
            .find(|entry| entry.tool_id == request.name)
            .map(|entry| entry.tool_id)
            .ok_or_else(|| ErrorData::invalid_params("unknown host tool", None))?;
        let cancellation = context.ct.child_token();
        let _cancel_on_drop = cancellation.clone().drop_guard();
        let result = self
            .backend
            .invoke(
                HostInvocation {
                    tool_id,
                    arguments: request.arguments.unwrap_or_default(),
                    request_state: request.request_state,
                },
                cancellation,
            )
            .await
            .map_err(protocol_error)?;
        let call = match result {
            HostCallOutcome::Direct(result) => {
                return Ok(result.into_call_tool_result(None).into());
            }
            HostCallOutcome::Accepted(call) => call,
        };
        match call.state {
            HostCallState::AwaitingInteraction(mut receipt) => {
                if can_return_request_state
                    && let Some(interaction_id) = receipt.interaction_id.take()
                {
                    return Ok(CallToolResponse::InputRequired(
                        InputRequiredResult::from_request_state(interaction_id),
                    ));
                }
                Ok(pending_receipt(&call.call_id, Some(receipt)).into())
            }
            HostCallState::Pending if can_return_task => {
                Ok(CallToolResponse::Task(CreateTaskResult::new(task(&call))))
            }
            HostCallState::Pending => Ok(pending_receipt(&call.call_id, None).into()),
            HostCallState::Complete(result) => {
                Ok(result.into_call_tool_result(Some(&call.call_id)).into())
            }
            HostCallState::Failed(error) => Err(call_protocol_error(error, &call.call_id)),
            HostCallState::ExecutionFailed {
                mut original,
                diagnostic,
                ..
            } => {
                original.diagnostic = Some(*diagnostic);
                Ok(original.into_call_tool_result(Some(&call.call_id)).into())
            }
            HostCallState::Cancelled { partial_result } => {
                Ok(cancelled_receipt(&call.call_id, partial_result).into())
            }
        }
    }

    async fn get_task(
        &self,
        request: GetTaskParams,
        context: RequestContext<RoleServer>,
    ) -> Result<GetTaskResult, ErrorData> {
        let call = self.read_task(request.task_id, context).await?;
        let mut task = task(&call);
        let mut meta = None;
        let payload = match call.state {
            HostCallState::Pending => TaskPayload::Working,
            HostCallState::AwaitingInteraction(_) => {
                task.status_message = Some("Waiting for a Studio decision.".into());
                TaskPayload::Working
            }
            HostCallState::Complete(result) => TaskPayload::Completed {
                result: json_object(&result.into_call_tool_result(Some(&call.call_id)))?,
            },
            HostCallState::Failed(error) => TaskPayload::Failed {
                error: json_object(&call_protocol_error(error, &call.call_id))?,
            },
            HostCallState::ExecutionFailed {
                status,
                diagnostic,
                original,
            } => {
                let result = original.into_call_tool_result(Some(&call.call_id));
                meta = Some(MetaObject(JsonObject::from_iter([(
                    "io.anywork/partialResult".into(),
                    Value::Object(json_object(&result)?),
                )])));
                let mut error = ErrorData::internal_error(diagnostic.message.clone(), None);
                error.data = Some(json!({
                    "taskId": call.call_id,
                    "taskStatus": status,
                    "diagnostic": diagnostic,
                }));
                TaskPayload::Failed {
                    error: json_object(&error)?,
                }
            }
            HostCallState::Cancelled { partial_result } => {
                if let Some(partial) = partial_result {
                    let original = partial.into_call_tool_result(Some(&call.call_id));
                    meta = Some(MetaObject(JsonObject::from_iter([(
                        "io.anywork/partialResult".into(),
                        Value::Object(json_object(&original)?),
                    )])));
                }
                TaskPayload::Cancelled
            }
        };
        let mut result = GetTaskResult::new(DetailedTask::new(task, payload));
        result.meta = meta;
        Ok(result)
    }

    async fn cancel_task(
        &self,
        request: CancelTaskParams,
        context: RequestContext<RoleServer>,
    ) -> Result<(), ErrorData> {
        require_tasks(&context)?;
        let cancellation = context.ct.child_token();
        let _cancel_on_drop = cancellation.clone().drop_guard();
        self.backend
            .cancel_call(request.task_id, cancellation)
            .await
            .map_err(protocol_error)
    }

    async fn update_task(
        &self,
        request: UpdateTaskParams,
        context: RequestContext<RoleServer>,
    ) -> Result<(), ErrorData> {
        // This service never issues task input keys. Check access and ignore unknown responses.
        self.read_task(request.task_id, context).await?;
        Ok(())
    }
}

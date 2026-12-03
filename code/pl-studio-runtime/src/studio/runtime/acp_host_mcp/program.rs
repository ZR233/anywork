//! Ordinary Host MCP control replies over the instance's AgentHost.
use super::*;
use any_agent::{
    context::OpaquePayload,
    control::{discover_tools, task_control},
    thread::{AgentHost, external::ExternalProgram},
    tool::{ToolOutput, opaque::ToolError},
};
use pl_agent_tool::{Tool, typed::input_schema_for};
use std::time::Duration;

#[derive(Clone, Copy)]
enum Operation {
    Discover,
    Run,
    Task,
    Wait,
}

#[derive(Deserialize, schemars::JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct RunInput {
    input: String,
    client_request_id: Option<String>,
}

#[derive(Deserialize, schemars::JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct WaitInput {
    cursor: Option<String>,
    #[schemars(range(min = 1, max = 10000))]
    timeout_ms: Option<u64>,
}

impl Operation {
    fn definition(self) -> Result<ToolDefinition> {
        Ok(match self {
            Self::Discover => discover_tools::discover_tools_definition(),
            Self::Run => ToolDefinition::json(
                "run_code",
                "Submit a Lua Program and return its task ID immediately. Reuse clientRequestId with identical source when recovering a lost receipt.",
                input_schema_for::<RunInput>(),
            )?,
            Self::Task => {
                let mut schema = input_schema_for::<task_control::TaskInput>();
                let fields = schema.as_object_mut().expect("fixed task schema");
                for union in ["oneOf", "anyOf"] {
                    if let Some(variants) = fields.get_mut(union).and_then(Value::as_array_mut) {
                        variants.retain(|item| item["properties"]["op"]["const"] != "wait");
                        for list in variants
                            .iter_mut()
                            .filter(|item| item["properties"]["op"]["const"] == "list")
                        {
                            list["properties"]["clientRequestId"] =
                                json!({"type":"string","minLength":1,"maxLength":128});
                        }
                    }
                }
                if let Some(ops) = fields
                    .get_mut("properties")
                    .and_then(|p| p["op"]["enum"].as_array_mut())
                {
                    ops.retain(|op| op != "wait");
                }
                if let Some(properties) =
                    fields.get_mut("properties").and_then(Value::as_object_mut)
                {
                    properties.insert(
                        "clientRequestId".into(),
                        json!({"type":"string","minLength":1,"maxLength":128}),
                    );
                }
                ToolDefinition::json(
                    "task",
                    "List Programs, inspect status, read original output pages or request cancellation. Use wait to observe new events.",
                    schema,
                )?
            }
            Self::Wait => ToolDefinition::json(
                "wait",
                "Observe the next deliverable Thread events. Send the last received cursor to confirm its batch. A timeout does not stop work.",
                input_schema_for::<WaitInput>(),
            )?,
        })
    }
}

struct ProgramControl {
    operation: Operation,
    definition: ToolDefinition,
    owner: AgentHost,
}

struct Input {
    cancellation: CancellationToken,
    prompt_id: Option<String>,
}

impl Tool for ProgramControl {
    type Input = OpaquePayload;
    type Context = Input;
    type Output = ToolOutput;
    type Error = ToolError;

    fn definition(&self) -> &ToolDefinition {
        &self.definition
    }

    async fn execute(
        &self,
        payload: OpaquePayload,
        context: Input,
    ) -> Result<ToolOutput, ToolError> {
        let input = crate::tool_json::JsonToolInput::new(&payload)?;
        match self.operation {
            Operation::Discover => self
                .owner
                .discover_external(input.decode()?)
                .await
                .map_err(ToolError::new),
            Operation::Run => {
                let request: RunInput = input.decode()?;
                let input =
                    OpaquePayload::new("text/plain", 1, request.input).map_err(ToolError::new)?;
                let receipt = self
                    .owner
                    .submit_external(
                        ExternalProgram {
                            input,
                            client_request_id: request.client_request_id,
                            prompt_id: context.prompt_id,
                        },
                        context.cancellation,
                    )
                    .await
                    .map_err(ToolError::new)?;
                crate::tool_json::json_output(&receipt)
            }
            Operation::Task => {
                let mut arguments: serde_json::Map<String, Value> = input.decode()?;
                let key = arguments
                    .remove("clientRequestId")
                    .map(serde_json::from_value)
                    .transpose()
                    .map_err(ToolError::new)?;
                let request =
                    serde_json::from_value(Value::Object(arguments)).map_err(ToolError::new)?;
                task_control::execute_external(&self.owner, request, key, context.cancellation)
                    .await
            }
            Operation::Wait => {
                let request: WaitInput = input.decode()?;
                let timeout = request.timeout_ms.unwrap_or(5000);
                if !(1..=10000).contains(&timeout) {
                    return Err(ToolError::new(
                        any_agent::thread::ThreadError::InvalidWaitTimeout,
                    ));
                }
                let batch = self
                    .owner
                    .observe_next_event(
                        request.cursor,
                        tokio::time::Instant::now() + Duration::from_millis(timeout),
                        context.cancellation,
                    )
                    .await
                    .map_err(ToolError::new)?;
                crate::tool_json::json_output(&batch)
            }
        }
    }
}

pub(super) fn attach(
    tools: &mut BTreeMap<String, HostBinding>,
    owner: AgentHost,
    resources: Option<any_agent::context::ResourceAccess>,
) -> Result<()> {
    for operation in [
        Operation::Discover,
        Operation::Run,
        Operation::Task,
        Operation::Wait,
    ] {
        let definition = operation.definition()?;
        let projection =
            prepare_binding(tools, &definition, pl_studio_mcp::JsonInput::Object, false)?;
        let resources = resources.clone();
        attach_with_disposition(
            tools,
            projection,
            ProgramControl {
                operation,
                definition,
                owner: owner.clone(),
            },
            move |handle, host, payload, context| {
                let resources = resources.clone();
                Box::pin(async move {
                    let prompt_id = if matches!(operation, Operation::Run) {
                        host.acp_host_run()
                            .await?
                            .map(|run| format!("acp:{}:{}", run.instance, run.sequence))
                    } else {
                        None
                    };
                    let cancellation = context.cancellation.clone();
                    let result = handle
                        .execute(
                            payload,
                            Input {
                                cancellation: context.cancellation,
                                prompt_id,
                            },
                        )
                        .await;
                    Ok(BindingReply::Tool(
                        project_result(result, resources.as_ref(), cancellation).await,
                    ))
                })
            },
            Disposition::ProgramControl,
        );
    }
    Ok(())
}

async fn project_result(
    result: Result<ToolOutput, ToolError>,
    resources: Option<&any_agent::context::ResourceAccess>,
    cancellation: CancellationToken,
) -> HostResult {
    use any_agent::context::ContextContent;
    use base64::Engine as _;
    let Err(error) = &result else {
        let Ok(output) = result else { unreachable!() };
        let mut reply = host_result(Ok(output.clone()));
        let Some(resources) = resources else {
            return reply;
        };
        let mut remaining = 2 * 1024 * 1024;
        let mut content = reply.result.content().to_vec();
        for reference in output.content().iter().filter_map(|part| match part {
            ContextContent::Resource { reference } => Some(reference),
            _ => None,
        }) {
            if !matches!(
                reference.media_type(),
                "image/png" | "image/jpeg" | "image/webp" | "image/gif"
            ) || reference.byte_len() > remaining
            {
                continue;
            }
            if let Ok(bytes) = resources.read(reference, cancellation.clone()).await {
                remaining -= reference.byte_len();
                content.push(HostContent::Image {
                    data: base64::engine::general_purpose::STANDARD.encode(bytes),
                    mime_type: reference.media_type().to_owned(),
                });
            }
        }
        reply.result = ToolResult::new(reply.result.tool_data().clone(), content);
        return reply;
    };
    let code = error.control_error_code();
    HostResult::json(
        json!({ "error": { "code": code, "message": error.to_string() } }),
        true,
    )
}

pub(super) async fn get_call(
    owner: &AgentHost,
    id: String,
    observer: CancellationToken,
) -> Result<HostCall, HostError> {
    use any_agent::thread::{ToolOutcome, task::TaskStatus};
    let (task, delivery) = task_control::query_external_program(owner, &id, observer)
        .await
        .map_err(task_query_error)?;
    let terminal = delivery.map(|delivery| match delivery.outcome {
        ToolOutcome::Succeeded => host_result(Ok(delivery.output)),
        ToolOutcome::Failed(error) => {
            let mut result = host_result(Ok(delivery.output));
            result.is_error = true;
            let mut content = result.result.content().to_vec();
            content.push(HostContent::Text(error.to_string()));
            result.result = ToolResult::new(result.result.tool_data().clone(), content);
            result
        }
        _ => host_result(Ok(delivery.output)),
    });
    let state = match task.status {
        TaskStatus::Running | TaskStatus::Cancelling => HostCallState::Pending,
        TaskStatus::Cancelled => HostCallState::Cancelled {
            partial_result: terminal,
        },
        _ => terminal.map_or(
            HostCallState::Failed(HostError::ResultUnavailable),
            HostCallState::Complete,
        ),
    };
    let time = |ms: Option<u64>| {
        super::super::format_export_utc_rfc3339(
            std::time::UNIX_EPOCH + Duration::from_millis(ms.unwrap_or_default()),
        )
    };
    Ok(HostCall {
        call_id: id,
        created_at: time(task.started_at_ms),
        updated_at: time(task.finished_at_ms.or(task.started_at_ms)),
        ttl_ms: None,
        poll_interval_ms: None,
        state,
    })
}

pub(super) async fn cancel_call(
    owner: &AgentHost,
    id: String,
    observer: CancellationToken,
) -> Result<(), HostError> {
    task_control::execute_external(
        owner,
        task_control::TaskInput::Cancel { id },
        None,
        observer,
    )
    .await
    .map_err(|error| {
        error
            .source
            .downcast::<any_agent::thread::ThreadError>()
            .map_or(HostError::ResultUnavailable, |error| {
                task_query_error(*error)
            })
    })?;
    Ok(())
}

fn task_query_error(error: any_agent::thread::ThreadError) -> HostError {
    use any_agent::thread::ThreadError;
    match error {
        ThreadError::TaskNotFound { .. } | ThreadError::InvalidDriver => HostError::CallUnavailable,
        ThreadError::Closed | ThreadError::Cancelled => HostError::Closed,
        _ => HostError::ResultUnavailable,
    }
}

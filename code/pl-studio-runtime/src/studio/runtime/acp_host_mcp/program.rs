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
    #[schemars(range(min = 1, max = 300_000))]
    timeout_ms: Option<u64>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ReadEventInput {
    id: String,
    cursor: Option<usize>,
    limit: Option<usize>,
}

impl Operation {
    fn definition(self) -> Result<ToolDefinition> {
        Ok(match self {
            Self::Discover => discover_tools::discover_tools_definition(),
            Self::Run => {
                let description = format!(
                    "{}\n\nReuse the same request ID and source when recovering a lost receipt.\n\n{}",
                    const {
                        pl_agent_tool::checked_tool_description(
                            "Submit a Lua program and return its task ID immediately.",
                        )
                    },
                    pl_tool::lua::LuaTool::description_for_entry(
                        "anywork_discover_tools",
                        "anywork_task",
                    )
                );
                ToolDefinition::json("run_code", description, input_schema_for::<RunInput>())?
            }
            Self::Task => {
                let mut schema = input_schema_for::<task_control::TaskInput>();
                let fields = schema.as_object_mut().expect("fixed task schema");
                for union in ["oneOf", "anyOf"] {
                    if let Some(variants) = fields.get_mut(union).and_then(Value::as_array_mut) {
                        if let Some(mut read_event) = variants
                            .iter()
                            .find(|item| item["properties"]["op"]["const"] == "read")
                            .cloned()
                        {
                            read_event["properties"]["op"]["const"] = json!("readEvent");
                            variants.push(read_event);
                        }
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
                    ops.push(json!("readEvent"));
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
                    "List top-level Programs, inspect status, read original output pages, or request cancellation. list and cancel apply only to top-level Programs; get and read also accept nested child task IDs (task:nested:...) reported by a failed, cancelled, timed-out, or interrupted Program. A successful Program lists every call it made in details.nestedCallIds; prefix such a call ID with task: to read that call's full text or media, which is how an MCP tool that returned no structured output is recovered. Check child status before replaying side effects. Use readEvent with the messageRef to read an Inbox original. Use anywork_wait to observe new Program and child agent events.",
                    schema,
                )?
            }
            Self::Wait => ToolDefinition::json(
                "wait",
                "Observe the next deliverable Thread events, including run_code Programs and direct child agent completion, failure, or interaction reports. Send the last received cursor to confirm its batch; omit cursor or reconcile state via list_agents, get_agent_detail, and task(op=list) if a cursor mismatch or restart gap occurs. A timeout does not stop work.",
                input_schema_for::<WaitInput>(),
            )?,
        })
    }
}

struct WaitCursorGapError {
    source: any_agent::thread::ThreadError,
}

impl std::fmt::Debug for WaitCursorGapError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("WaitCursorGapError")
            .field("source", &self.source)
            .finish()
    }
}

impl std::fmt::Display for WaitCursorGapError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "{}: cursor no longer matches the active session frontier or epoch; reconcile state with list_agents, get_agent_detail, and task(op=list), then call wait without a cursor to continue from the current frontier",
            self.source
        )
    }
}

impl std::error::Error for WaitCursorGapError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        Some(&self.source)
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
                if arguments.get("op").and_then(Value::as_str) == Some("readEvent") {
                    arguments.remove("op");
                    let request: ReadEventInput =
                        serde_json::from_value(Value::Object(arguments)).map_err(ToolError::new)?;
                    let limit = request.limit.unwrap_or(32 * 1024);
                    let original = self
                        .owner
                        .read_external_event(&request.id, context.cancellation)
                        .await
                        .map_err(ToolError::new)?;
                    let text = serde_json::to_string(&original).map_err(ToolError::new)?;
                    let page = task_control::utf8_page(
                        &request.id,
                        &text,
                        request.cursor.unwrap_or_default(),
                        limit,
                    )?;
                    return crate::tool_json::json_output(&page);
                }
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
                let timeout = request.timeout_ms.unwrap_or(60_000);
                if !(1..=300_000).contains(&timeout) {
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
                    .map_err(|error| {
                        if matches!(error, any_agent::thread::ThreadError::InvalidEventCursor) {
                            ToolError::new(WaitCursorGapError { source: error })
                        } else {
                            ToolError::new(error)
                        }
                    })?;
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
            prepare_binding(tools, &definition, pl_studio_mcp::JsonInput::Object, false)?
                .with_display_summary()?;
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
                    let operation_permit = if matches!(operation, Operation::Run) {
                        host.admit_acp_program(&context).await?
                    } else {
                        None
                    };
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
                    drop(operation_permit);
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
    if result.is_ok() {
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
    }
    host_result(result)
}

pub(super) async fn get_call(
    owner: &AgentHost,
    id: String,
    observer: CancellationToken,
) -> Result<HostCall, HostError> {
    use any_agent::thread::task::TaskStatus;
    let (task, delivery) = task_control::query_external_program(owner, &id, observer)
        .await
        .map_err(task_query_error)?;
    let failure = task_control::task_failure(&task, delivery.as_ref());
    let original = delivery.map(|delivery| host_result(Ok(delivery.output)));
    let state = match task.status {
        TaskStatus::Queued | TaskStatus::Running | TaskStatus::Cancelling => HostCallState::Pending,
        TaskStatus::Succeeded => original.map_or(
            HostCallState::Failed(HostError::ResultUnavailable),
            HostCallState::Complete,
        ),
        TaskStatus::Cancelled => HostCallState::Cancelled {
            partial_result: original.map(|mut original| {
                original.is_error = true;
                original
            }),
        },
        TaskStatus::Failed | TaskStatus::TimedOut | TaskStatus::Interrupted => {
            match (failure, original) {
                (Some(failure), Some(mut original)) => {
                    original.is_error = true;
                    HostCallState::ExecutionFailed {
                        status: serde_json::to_value(task.status)
                            .ok()
                            .and_then(|value| value.as_str().map(str::to_owned))
                            .ok_or(HostError::ResultUnavailable)?,
                        diagnostic: Box::new(failure),
                        original,
                    }
                }
                _ => HostCallState::Failed(HostError::ResultUnavailable),
            }
        }
    };
    let time = |ms: Option<u64>| {
        pl_studio_protocol::time::format_utc_rfc3339(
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

#[cfg(test)]
mod tests {
    use super::*;
    use any_agent::{
        control::{ProgramTiming, register_run_code},
        thread::ThreadError,
        tool::opaque::{CallContext, Registration},
    };
    use pl_agent_tool::ToolHandle;

    struct InterruptedProgram(ToolDefinition);

    impl Tool for InterruptedProgram {
        type Input = OpaquePayload;
        type Context = CallContext;
        type Output = ToolOutput;
        type Error = ToolError;

        fn definition(&self) -> &ToolDefinition {
            &self.0
        }

        async fn execute(&self, _: OpaquePayload, _: CallContext) -> Result<ToolOutput, ToolError> {
            Err(ToolError::new(ThreadError::TaskInterrupted)
                .with_output(ToolOutput::json(json!({"partial": "retained"}))))
        }
    }

    #[tokio::test]
    async fn interrupted_program_keeps_the_typed_failure_and_author_data() -> Result<()> {
        let owner = AgentHost::start_external("interrupted-program".into())?;
        let definition = ToolDefinition::text("run_code", "Interrupt with partial output")?;
        owner
            .register_tools(vec![register_run_code(
                Registration::prepare("run_code".into(), definition.clone(), false)?
                    .attach(ToolHandle::new(InterruptedProgram(definition))),
                |_| {
                    Ok(ProgramTiming {
                        wake_interval: None,
                        timeout: None,
                    })
                },
            )?])
            .await?;
        let receipt = owner
            .submit_external(
                ExternalProgram {
                    input: OpaquePayload::text("interrupted"),
                    client_request_id: None,
                    prompt_id: None,
                },
                CancellationToken::new(),
            )
            .await?;
        let original = owner
            .wait_task(&receipt.id, CancellationToken::new())
            .await?;
        assert_eq!(original.output.data(), Some(&json!({"partial":"retained"})));
        let call = get_call(&owner, receipt.id, CancellationToken::new()).await?;
        let HostCallState::ExecutionFailed {
            status,
            diagnostic,
            original,
            ..
        } = call.state
        else {
            anyhow::bail!("expected a failed Program query");
        };
        assert_eq!(status, "interrupted");
        assert_eq!(diagnostic.code, "interrupted");
        assert!(original.is_error);
        assert_eq!(original.result.data(), Some(&json!({"partial":"retained"})));
        owner.close().await?;
        Ok(())
    }

    #[tokio::test]
    async fn anywork_wait_accepts_300s_timeout_and_guides_cursor_recovery() -> Result<()> {
        let wait_def = Operation::Wait.definition()?;
        assert_eq!(
            input_schema_for::<WaitInput>()["properties"]["timeoutMs"]["maximum"],
            300_000
        );
        let owner = AgentHost::start_external("wait-300s-and-gap".into())?;
        let tool = ProgramControl {
            operation: Operation::Wait,
            definition: wait_def,
            owner: owner.clone(),
        };
        let reject = tool
            .execute(
                OpaquePayload::new(
                    "application/json",
                    1,
                    json!({"timeoutMs": 300_001}).to_string(),
                )?,
                Input {
                    cancellation: CancellationToken::new(),
                    prompt_id: None,
                },
            )
            .await
            .expect_err("timeoutMs above 300_000 must be rejected");
        assert_eq!(
            reject.to_string(),
            any_agent::thread::ThreadError::InvalidWaitTimeout.to_string()
        );

        let mismatch = tool
            .execute(
                OpaquePayload::new(
                    "application/json",
                    1,
                    json!({"cursor": "stale:0", "timeoutMs": 100}).to_string(),
                )?,
                Input {
                    cancellation: CancellationToken::new(),
                    prompt_id: None,
                },
            )
            .await
            .expect_err("stale cursor must return cursor recovery guidance");
        let text = mismatch.to_string();
        assert!(
            text.contains("list_agents")
                && text.contains("get_agent_detail")
                && text.contains("task(op=list)"),
            "missing cursor recovery guidance: {text}"
        );

        owner
            .send_message(any_agent::thread::inbox::ThreadMessage {
                id: "acp-child-report:1".into(),
                source_id: "agent:child-1".into(),
                kind: any_agent::context::AgentMessageKind::Report,
                payload: OpaquePayload::text(r#"{"agentId":"worker-1","summary":"done"}"#),
                context: vec![any_agent::context::ContextContent::Text {
                    text: r#"{"agentId":"worker-1","summary":"done"}"#.into(),
                }],
            })
            .await?;
        let delivered = tool
            .execute(
                OpaquePayload::new(
                    "application/json",
                    1,
                    json!({"timeoutMs": 300_000}).to_string(),
                )?,
                Input {
                    cancellation: CancellationToken::new(),
                    prompt_id: None,
                },
            )
            .await?;
        let batch = delivered.data().context("wait output JSON")?;
        assert_eq!(batch["events"].as_array().map(Vec::len), Some(1));
        assert_eq!(batch["events"][0]["messageId"], "acp-child-report:1");
        owner.close().await?;
        Ok(())
    }
}

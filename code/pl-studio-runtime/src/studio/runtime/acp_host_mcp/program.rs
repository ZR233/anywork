//! Ordinary Host MCP control replies over the instance's AgentHost.
use super::{
    program_response::{self, Program, Reason, Response},
    *,
};
use any_agent::{
    context::OpaquePayload,
    control::{discover_tools, task_control},
    thread::{
        AgentHost, ThreadError,
        external::ExternalProgram,
        observe::{JoinCondition, Observation, ObservationReason, ObserveRequest, ObserveTarget},
    },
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

const MAX_OBSERVATION_MS: u64 = 86_400_000;
const MAX_OBSERVATION_TARGETS: usize = 64;

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, Deserialize, schemars::JsonSchema)]
#[serde(rename_all = "camelCase")]
enum RunMode {
    #[default]
    Auto,
    Detach,
}

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, Deserialize, schemars::JsonSchema)]
#[serde(rename_all = "camelCase")]
enum WaitMode {
    #[default]
    Observe,
    Park,
}

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, Deserialize, schemars::JsonSchema)]
#[serde(rename_all = "camelCase")]
enum Until {
    #[default]
    Any,
    All,
}

#[derive(Deserialize, schemars::JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct RunInput {
    input: String,
    #[schemars(length(min = 1, max = 128), regex(pattern = r"^[A-Za-z0-9._:-]+$"))]
    client_request_id: Option<String>,
    #[serde(default)]
    mode: RunMode,
    cursor: Option<String>,
    #[schemars(range(min = 1, max = "MAX_OBSERVATION_MS"))]
    timeout_ms: Option<u64>,
}

#[derive(Deserialize, schemars::JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct WaitInput {
    #[serde(default)]
    mode: WaitMode,
    #[serde(default)]
    until: Until,
    #[serde(default)]
    task_ids: Vec<String>,
    #[serde(default)]
    run_refs: Vec<String>,
    cursor: Option<String>,
    #[schemars(range(min = 1, max = "MAX_OBSERVATION_MS"))]
    timeout_ms: Option<u64>,
}

impl WaitInput {
    fn validate_targets(&mut self) -> Result<(), ToolError> {
        self.task_ids.sort_unstable();
        self.task_ids.dedup();
        self.run_refs.sort_unstable();
        self.run_refs.dedup();
        let count = self.task_ids.len() + self.run_refs.len();
        if count > MAX_OBSERVATION_TARGETS
            || (count == 0 && (self.mode == WaitMode::Park || self.until == Until::All))
        {
            return Err(ToolError::new(std::io::Error::new(
                std::io::ErrorKind::InvalidInput,
                "wait accepts at most 64 distinct targets; all and park require at least one target",
            )));
        }
        Ok(())
    }
}

fn observation_deadline(
    started: tokio::time::Instant,
    timeout_ms: Option<u64>,
) -> Result<Option<tokio::time::Instant>, ToolError> {
    timeout_ms
        .map(|ms| {
            (1..=MAX_OBSERVATION_MS)
                .contains(&ms)
                .then(|| started.checked_add(Duration::from_millis(ms)))
                .flatten()
                .ok_or_else(|| ToolError::new(any_agent::thread::ThreadError::InvalidWaitTimeout))
        })
        .transpose()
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
                    "{}\n\nUse a stable unique clientRequestId for side effects; reuse the same ID and source after a lost response. Pass the last received cursor. Set timeoutMs only for a genuine observation deadline; it does not stop the Program.\n\n{}",
                    const {
                        pl_agent_tool::checked_tool_description(
                            "Run Lua and return its result by default. Detach only to overlap independent work, not because of expected duration.",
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
                "Observe actionable events or wait for exact Program and child targets.\n\nFor a detached Program, observe its exact taskId; use until=all with exact taskIds or accepted runRefs to join parallel work. Send the last received cursor to acknowledge its batch. Use mode=park only when a known or observed client hard timeout prevents sustained observation or the task explicitly requires ending this prompt and resuming from a host event, not merely for expected duration. When parked, end the prompt normally without claiming the task is complete. Set timeoutMs only for a genuine observation deadline; it does not stop work.",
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
    started: tokio::time::Instant,
    host: Option<Arc<StudioAgentHost>>,
    agent_call: Option<AgentCallContext>,
}

pub(super) fn observation_error(source: ThreadError) -> ToolError {
    if matches!(
        source,
        ThreadError::InvalidEventCursor | ThreadError::StaleEventCursor { .. }
    ) {
        ToolError::new(WaitCursorGapError { source })
    } else {
        ToolError::new(source)
    }
}

async fn before_deadline<T>(
    deadline: Option<tokio::time::Instant>,
    operation: impl std::future::Future<Output = Result<T, ToolError>>,
) -> Result<T, ToolError> {
    match deadline {
        Some(deadline) => tokio::time::timeout_at(deadline, operation)
            .await
            .map_err(|_| observation_error(ThreadError::EventObservationTimeout))?,
        None => operation.await,
    }
}

pub(super) async fn acp_run_for_call(
    host: &StudioAgentHost,
    deadline: Option<tokio::time::Instant>,
    cancellation: &CancellationToken,
) -> Result<Option<pl_acp::session::RunId>, ToolError> {
    tokio::select! {
        biased;
        () = cancellation.cancelled() => Err(observation_error(ThreadError::Cancelled)),
        () = async {
            match deadline {
                Some(end) => tokio::time::sleep_until(end).await,
                None => std::future::pending().await,
            }
        } => Err(observation_error(ThreadError::EventObservationTimeout)),
        result = host.acp_host_run() => result.map_err(ToolError::new),
    }
}

pub(super) fn response(observation: Observation, reason: Reason) -> Response {
    let settled_targets = observation
        .settled
        .into_iter()
        .map(|target| match target.target {
            ObserveTarget::Task(id) => {
                json!({"taskId": id, "status": target.status})
            }
            ObserveTarget::WakeKey(key) => json!({
                "runRef": key, "status": target.status, "reportRef": target.reference,
            }),
        })
        .collect();
    let target_states = observation
        .targets
        .into_iter()
        .map(|state| {
            let mut status = match state.target {
                ObserveTarget::Task(id) => json!({"taskId": id}),
                ObserveTarget::WakeKey(key) => json!({"runRef": key}),
            };
            status["status"] = json!(state.status);
            status["settled"] = json!(state.settled);
            status
        })
        .collect();
    Response {
        reason,
        events: observation.batch.events,
        cursor: observation.batch.cursor,
        has_more: observation.batch.has_more,
        settled_targets,
        target_states,
        program: None,
        park: None,
    }
}

pub(super) fn observed_reason(observation: &Observation) -> Option<Reason> {
    match observation.reason {
        ObservationReason::Condition => Some(Reason::ConditionMet),
        ObservationReason::Actionable | ObservationReason::Replay => Some(Reason::ActionableEvent),
        ObservationReason::Deadline => Some(Reason::ObservationDeadline),
        ObservationReason::Idle => Some(Reason::Idle),
        ObservationReason::Pending => None,
    }
}

fn final_reason(observation: &Observation) -> Result<Reason, ToolError> {
    observed_reason(observation).ok_or_else(|| {
        ToolError::new(std::io::Error::other(
            "waiting observation unexpectedly returned without a result",
        ))
    })
}

fn task_status(owner: &AgentHost, id: &str) -> Option<any_agent::thread::task::TaskStatus> {
    let snapshot = owner.snapshot_shared();
    snapshot
        .tasks
        .get(id)
        .or_else(|| snapshot.terminal_tasks.iter().find(|task| task.id == id))
        .map(|task| task.status)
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
                let deadline = observation_deadline(context.started, request.timeout_ms)?;
                let prompt_id = if let Some(host) = &context.host {
                    acp_run_for_call(host, deadline, &context.cancellation)
                        .await?
                        .map(|run| format!("acp:{}:{}", run.instance, run.sequence))
                } else {
                    None
                };
                let admission = before_deadline(deadline, async {
                    // #836 fences only the short submission. Holding this permit
                    // across observation would delay close and owner shutdown.
                    let _operation = match (&context.host, &context.agent_call) {
                        (Some(host), Some(call)) => {
                            host.admit_acp_program(call).await.map_err(ToolError::new)?
                        }
                        _ => None,
                    };
                    self.owner
                        .admit_external_program(
                            ExternalProgram {
                                input,
                                client_request_id: request.client_request_id,
                                prompt_id,
                            },
                            request.cursor,
                            context.cancellation.clone(),
                        )
                        .await
                        .map_err(observation_error)
                })
                .await?;

                let receipt = admission.task;
                if request.mode == RunMode::Detach {
                    return Response::receipt(
                        Reason::Detached,
                        admission.confirmed_cursor,
                        receipt.id,
                        receipt.status,
                    )
                    .into_output(Vec::new());
                }

                let query = ObserveRequest::new(JoinCondition::Any)
                    .with_targets(vec![ObserveTarget::Task(receipt.id.clone())])
                    .with_deadline(deadline);
                let observed = match self
                    .owner
                    .observe_join(query, context.cancellation.clone())
                    .await
                {
                    Ok(observed) => observed,
                    Err(ThreadError::EventObservationTimeout) => {
                        let status =
                            task_status(&self.owner, &receipt.id).unwrap_or(receipt.status);
                        return Response::receipt(
                            Reason::ObservationDeadline,
                            admission.confirmed_cursor,
                            receipt.id,
                            status,
                        )
                        .into_output(Vec::new());
                    }
                    Err(error) => return Err(observation_error(error)),
                };
                let reason = final_reason(&observed)?;
                let observed_status = observed
                    .targets
                    .iter()
                    .find(|target| target.target == ObserveTarget::Task(receipt.id.clone()));
                let ready = observed_status.is_some_and(|target| target.settled);
                let status = observed_status
                    .and_then(|target| target.status)
                    .or_else(|| task_status(&self.owner, &receipt.id))
                    .unwrap_or(receipt.status);
                let mut response = response(observed, reason);
                response.target_states.clear();
                response.settled_targets.clear();
                let (result, media) = if ready {
                    let result = program_response::original_program_result(
                        &self.owner,
                        &receipt.id,
                        status,
                        context.cancellation,
                    );
                    if let Some(deadline) = deadline {
                        match tokio::time::timeout_at(deadline, result).await {
                            Ok(result) => result?,
                            Err(_) => {
                                response.reason = Reason::ObservationDeadline;
                                (None, Vec::new())
                            }
                        }
                    } else {
                        result.await?
                    }
                } else {
                    (None, Vec::new())
                };
                response.program = Some(Program {
                    id: receipt.id,
                    status,
                    result,
                });
                response.into_output(media)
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
                let mut request: WaitInput = input.decode()?;
                let deadline = observation_deadline(context.started, request.timeout_ms)?;
                request.validate_targets()?;
                let query = ObserveRequest::new(match request.until {
                    Until::Any => JoinCondition::Any,
                    Until::All => JoinCondition::All,
                })
                .with_targets(
                    request
                        .task_ids
                        .into_iter()
                        .map(ObserveTarget::Task)
                        .chain(request.run_refs.into_iter().map(ObserveTarget::WakeKey))
                        .collect(),
                )
                .with_cursor(request.cursor)
                .with_deadline(deadline);
                if request.mode == WaitMode::Park {
                    let Some(host) = context.host else {
                        return Err(ToolError::new(ThreadError::InvalidDriver));
                    };
                    return super::program_park::register(
                        &self.owner,
                        &host,
                        query,
                        context.cancellation,
                    )
                    .await?
                    .into_output(Vec::new());
                }
                let observed = self
                    .owner
                    .observe_join(query, context.cancellation)
                    .await
                    .map_err(observation_error)?;
                let reason = final_reason(&observed)?;
                response(observed, reason).into_output(Vec::new())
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
                    let started = tokio::time::Instant::now();
                    let cancellation = context.cancellation.clone();
                    let result = handle
                        .execute(
                            payload,
                            Input {
                                cancellation: cancellation.clone(),
                                started,
                                host: Some(host.clone()),
                                agent_call: Some(context),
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
    async fn auto_returns_original_result_and_piggyback_ack_deduplicates_submission() -> Result<()>
    {
        #[derive(Clone)]
        struct ProgramFixture(ToolDefinition, Arc<AtomicU64>);

        impl Tool for ProgramFixture {
            type Input = OpaquePayload;
            type Context = CallContext;
            type Output = ToolOutput;
            type Error = ToolError;

            fn definition(&self) -> &ToolDefinition {
                &self.0
            }

            async fn execute(
                &self,
                _: OpaquePayload,
                _: CallContext,
            ) -> Result<ToolOutput, ToolError> {
                self.1.fetch_add(1, Ordering::SeqCst);
                Ok(ToolOutput::json(json!(42)))
            }
        }

        let owner = AgentHost::start_external("auto-program".into())?;
        let definition = ToolDefinition::text("run_code", "Returns a fixed value")?;
        let count = Arc::new(AtomicU64::new(0));
        owner
            .register_tools(vec![register_run_code(
                Registration::prepare("run_code".into(), definition.clone(), false)?
                    .attach(ToolHandle::new(ProgramFixture(definition, count.clone()))),
                |_| {
                    Ok(ProgramTiming {
                        wake: Default::default(),
                        timeout: None,
                    })
                },
            )?])
            .await?;
        let control = ProgramControl {
            operation: Operation::Run,
            definition: Operation::Run.definition()?,
            owner: owner.clone(),
        };
        let context = || Input {
            cancellation: CancellationToken::new(),
            started: tokio::time::Instant::now(),
            host: None,
            agent_call: None,
        };
        let payload = |value: Value| OpaquePayload::new("application/json", 1, value.to_string());
        let request = json!({"input":"return 42", "clientRequestId":"auto-42"});
        let first = control
            .execute(payload(request.clone())?, context())
            .await?;
        let first = first.data().context("auto result data")?;
        assert_eq!(first["reason"], "conditionMet");
        assert_eq!(first["status"], "succeeded");
        assert_eq!(first["result"]["data"], 42);
        assert_eq!(first["events"].as_array().map(Vec::len), Some(1));
        assert_eq!(first["events"][0]["id"], first["id"]);
        assert_eq!(count.load(Ordering::SeqCst), 1);

        let mut retry = request.clone();
        retry["mode"] = json!("detach");
        retry["cursor"] = first["cursor"].clone();
        let retry = control.execute(payload(retry)?, context()).await?;
        let retry = retry.data().context("detach result data")?;
        assert_eq!(retry["id"], first["id"]);
        assert_eq!(retry["events"], json!([]));
        assert_eq!(count.load(Ordering::SeqCst), 1);

        let bogus = json!({"input":"other input", "clientRequestId":"new-key", "cursor":"bad"});
        let error = control
            .execute(payload(bogus)?, context())
            .await
            .expect_err("stale cursor");
        assert!(error.to_string().contains("cursor"));
        assert_eq!(count.load(Ordering::SeqCst), 1);

        let mut conflict = request;
        conflict["input"] = json!("return 0");
        assert!(
            control
                .execute(payload(conflict)?, context())
                .await
                .is_err()
        );
        assert_eq!(count.load(Ordering::SeqCst), 1);
        owner.close().await?;
        Ok(())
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
                        wake: Default::default(),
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
    async fn anywork_wait_accepts_explicit_day_deadline_and_guides_cursor_recovery() -> Result<()> {
        let wait_def = Operation::Wait.definition()?;
        assert_eq!(
            input_schema_for::<WaitInput>()["properties"]["timeoutMs"]["maximum"],
            MAX_OBSERVATION_MS
        );
        let owner = AgentHost::start_external("wait-day-and-gap".into())?;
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
                    json!({"timeoutMs": MAX_OBSERVATION_MS + 1}).to_string(),
                )?,
                Input {
                    cancellation: CancellationToken::new(),
                    started: tokio::time::Instant::now(),
                    host: None,
                    agent_call: None,
                },
            )
            .await
            .expect_err("timeoutMs above MAX_OBSERVATION_MS must be rejected");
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
                    started: tokio::time::Instant::now(),
                    host: None,
                    agent_call: None,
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
                    json!({"timeoutMs": MAX_OBSERVATION_MS}).to_string(),
                )?,
                Input {
                    cancellation: CancellationToken::new(),
                    started: tokio::time::Instant::now(),
                    host: None,
                    agent_call: None,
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

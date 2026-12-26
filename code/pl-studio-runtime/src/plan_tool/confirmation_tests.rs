use crate::plan_tool::state::AgentSessionPlanOptions;
use crate::plan_tool::*;
use any_agent::{
    context::{ContextContent, OpaquePayload},
    model::{
        DynModelSession, ModelError, ModelRequest, ModelSession, ModelStepOutput, ModelToolCall,
        ModelTurnAction, PreparedModelCall,
    },
    thread::{
        AgentHost, ModelStepLimit, TurnInput, TurnState, extensions::ExtensionMutation,
        interactions::InteractionState, task::TaskStatus,
    },
};
use anyhow::Context;
use futures::FutureExt;
use serde_json::json;
use std::{sync::Arc, time::Duration};

const TURN: &str = "planning-turn";
const PROGRESS: &str = "调查完成，接下来提交计划。";
const DOCUMENT: &str = "# 修复计划\n\n确认根因、实施修复并验证。";

struct PlanningModel {
    requests: usize,
}

impl ModelSession for PlanningModel {
    async fn prepare(&mut self, request: ModelRequest) -> Result<PreparedModelCall, ModelError> {
        self.requests += 1;
        let step = self.requests;
        assert!(step <= 2, "plan submission must suspend for confirmation");
        let (call_id, tool_id, arguments) = if step == 1 {
            // A Native Turn needs work that can wake the next Step alongside the progress text.
            (
                "discover-plan",
                "api",
                json!({"full":true,"ids":[TOOL_PLAN_TRANSITION]}),
            )
        } else {
            assert!(request.context.records.iter().any(|record| {
                record.content.contains(&ContextContent::Text {
                    text: Arc::from(PROGRESS),
                })
            }));
            (
                "transition-plan",
                "run_code",
                json!(format!(
                    "--! wake_ms=-1\nreturn tools.plan_transition{{targetState='awaitingConfirmation', expectedRevision=0, content={}}}",
                    pl_provider_fixture::lua_string(DOCUMENT)
                )),
            )
        };
        Ok(PreparedModelCall::new(async move {
            Ok(ModelStepOutput {
                turn_action: ModelTurnAction::Continue,
                attempt_id: request.attempt_id,
                base_context_revision: request.context.revision,
                content: if step == 1 {
                    vec![ContextContent::Text {
                        text: Arc::from(PROGRESS),
                    }]
                } else {
                    Vec::new()
                },
                tool_calls: vec![ModelToolCall {
                    call_id: call_id.into(),
                    tool_id: tool_id.into(),
                    arguments: if let Some(source) = arguments.as_str() {
                        OpaquePayload::text(source.to_owned())
                    } else {
                        OpaquePayload::new("application/json", 1, arguments.to_string()).unwrap()
                    },
                    presentation_contract: None,
                    rejection: None,
                }],
                private_context: None,
                usage: Default::default(),
            })
        }))
    }

    async fn close(&mut self) -> Result<(), ModelError> {
        Ok(())
    }
}

#[tokio::test]
async fn planning_progress_continues_to_real_plan_confirmation() -> anyhow::Result<()> {
    let thread = AgentHost::start(
        "planning-thread".into(),
        DynModelSession::new(PlanningModel { requests: 0 }),
    )?;
    let mut tools =
        plan_registrations(AgentSessionPlanOptions::default().with_confirmation_interaction(true))?;
    tools.extend([
        pl_tool::lua::LuaTool::new().registration()?,
        crate::agent_host::tools::discovery()?,
        pl_tool::task_control::register()?,
        pl_tool::return_control_now::register()?,
        pl_tool::wait::register()?,
    ]);
    thread.register_tools(tools).await?;
    thread
        .mutate_extensions(vec![ExtensionMutation::Put {
            id: PLAN_EXTENSION.into(),
            expected_revision: None,
            payload: encode_plan_state(&Default::default())?,
        }])
        .await?;
    let mut updates = thread.subscribe();
    let snapshot = tokio::time::timeout(Duration::from_secs(5), async {
        let run = thread.run_turn(TurnInput {
            turn_id: TURN.into(),
            attempt_prefix: "planning-attempt".into(),
            content: vec![ContextContent::Text {
                text: Arc::from("修复并提 PR"),
            }],
            max_model_steps: ModelStepLimit::Limited(3.try_into().unwrap()),
            cancellation: Default::default(),
        });
        tokio::pin!(run);
        loop {
            tokio::select! {
                biased;
                result = &mut run => anyhow::bail!("Turn ended before Plan confirmation: {result:?}"),
                update = updates.next() => {
                    let snapshot = update.context("owner closed before Plan confirmation")?;
                    if !snapshot.interactions.is_empty() {
                        return Ok(snapshot);
                    }
                }
            }
        }
    })
    .await
    .context("waiting for Plan confirmation");
    let closed = thread.close().await;
    let snapshot = snapshot??;
    closed?;
    assert_eq!(
        snapshot
            .attempt_ids
            .values()
            .filter(|id| *id == TURN)
            .count(),
        2
    );
    assert_eq!(snapshot.turns[0].turn_id, TURN);
    assert_eq!(snapshot.turns[0].state, TurnState::Running);
    let program = &snapshot.tasks["task:transition-plan"];
    assert_eq!(program.status, TaskStatus::Running);
    assert_eq!(program.turn_id, TURN);
    let plan = decode_plan_state(&snapshot.extensions[PLAN_EXTENSION].payload)?;
    assert_eq!(plan.plan.state, PlanState::AwaitingConfirmation);
    assert_eq!(snapshot.interactions.len(), 1);
    let pending = &snapshot.interactions[plan.pending_interaction_id.as_ref().unwrap()];
    assert_eq!(pending.state, InteractionState::Pending);
    assert_eq!(pending.request.turn_id, TURN);
    let document = plan.plan.document.context("pending Plan document")?;
    assert_eq!(document.content, DOCUMENT);
    let identity = pl_studio_session::plan_confirmation::document_identity(pending)?;
    assert_eq!(
        identity.content_hash,
        any_agent::context::content_hash(DOCUMENT.as_bytes())
    );
    Ok(())
}

/// The business barriers are controlled; run_code, Lua, Plan and the Owner are real.
struct ConfirmationBarrier {
    definition: pl_agent_tool::ToolDefinition,
    entered: Arc<tokio::sync::Notify>,
    release: Arc<tokio::sync::Notify>,
    resumed_entered: Arc<tokio::sync::Notify>,
    resumed_release: Arc<tokio::sync::Notify>,
}

impl pl_agent_tool::Tool for ConfirmationBarrier {
    type Input = OpaquePayload;
    type Context = any_agent::tool::opaque::CallContext;
    type Output = any_agent::tool::ToolOutput;
    type Error = any_agent::tool::opaque::ToolError;

    fn definition(&self) -> &pl_agent_tool::ToolDefinition {
        &self.definition
    }

    async fn execute(
        &self,
        input: Self::Input,
        context: Self::Context,
    ) -> Result<Self::Output, Self::Error> {
        let input: serde_json::Value = serde_json::from_str(input.content())
            .map_err(any_agent::tool::opaque::ToolError::new)?;
        let (entered, release) = match input["stage"].as_str() {
            Some("background") => (&self.entered, &self.release),
            Some("resumed") => (&self.resumed_entered, &self.resumed_release),
            _ => {
                return Err(any_agent::tool::opaque::ToolError::new(
                    std::io::Error::other("unknown confirmation barrier stage"),
                ));
            }
        };
        entered.notify_one();
        tokio::select! {
            _ = release.notified() => Ok(any_agent::tool::ToolOutput::json(json!({"stage":input["stage"], "completed":true}))),
            _ = context.cancellation.cancelled() => Err(any_agent::tool::opaque::ToolError::new(any_agent::thread::ThreadError::Cancelled)),
        }
    }
}

struct ConfirmationStep {
    request: ModelRequest,
    respond: tokio::sync::oneshot::Sender<Vec<ModelToolCall>>,
}

struct ConfirmationModel(tokio::sync::mpsc::UnboundedSender<ConfirmationStep>);

impl ModelSession for ConfirmationModel {
    async fn prepare(&mut self, request: ModelRequest) -> Result<PreparedModelCall, ModelError> {
        let (respond, response) = tokio::sync::oneshot::channel();
        let attempt_id = request.attempt_id.clone();
        let base_context_revision = request.context.revision;
        self.0.send(ConfirmationStep { request, respond }).unwrap();
        Ok(PreparedModelCall::new(async move {
            let tool_calls = response.await.expect("test model response");
            Ok(ModelStepOutput {
                turn_action: if tool_calls.is_empty() {
                    ModelTurnAction::Finish
                } else {
                    ModelTurnAction::Continue
                },
                attempt_id,
                base_context_revision,
                content: vec![],
                tool_calls,
                private_context: None,
                usage: Default::default(),
            })
        }))
    }

    async fn close(&mut self) -> Result<(), ModelError> {
        Ok(())
    }
}

fn confirmation_call(id: &str, tool_id: &str, arguments: serde_json::Value) -> ModelToolCall {
    let arguments = match arguments {
        serde_json::Value::String(source) => OpaquePayload::new("text/plain", 1, source),
        arguments => OpaquePayload::new("application/json", 1, arguments.to_string()),
    }
    .unwrap();
    ModelToolCall {
        call_id: id.into(),
        tool_id: tool_id.into(),
        arguments,
        presentation_contract: None,
        rejection: None,
    }
}

async fn confirmation_snapshot(
    thread: &AgentHost,
    predicate: impl Fn(&any_agent::thread::ThreadSnapshot) -> bool,
) -> anyhow::Result<any_agent::thread::ThreadSnapshot> {
    let mut updates = thread.subscribe();
    tokio::time::timeout(Duration::from_secs(5), async {
        let snapshot = thread.snapshot();
        if predicate(&snapshot) {
            return Ok(snapshot);
        }
        loop {
            let snapshot = updates.next().await.context("confirmation owner closed")?;
            if predicate(&snapshot) {
                return Ok(snapshot);
            }
        }
    })
    .await
    .context("confirmation owner publication")?
}

#[tokio::test]
async fn plan_confirmation_parks_deadline_and_background_until_user_decision() -> anyhow::Result<()>
{
    use any_agent::thread::interactions::{InteractionResolution, InteractionResponse};
    use pl_agent_tool::{Tool, ToolHandle};

    const TIMEOUT_MS: u64 = 30_000;
    let (sender, mut steps) = tokio::sync::mpsc::unbounded_channel();
    let thread = AgentHost::start(
        "confirmation-deadline-thread".into(),
        DynModelSession::new(ConfirmationModel(sender)),
    )?;
    let entered = Arc::new(tokio::sync::Notify::new());
    let release = Arc::new(tokio::sync::Notify::new());
    let resumed_entered = Arc::new(tokio::sync::Notify::new());
    let resumed_release = Arc::new(tokio::sync::Notify::new());
    let barrier = ConfirmationBarrier {
        definition: pl_agent_tool::ToolDefinition::json(
            "confirmation_background",
            "Controlled background completion",
            json!({"type":"object", "properties":{"stage":{"type":"string","enum":["background","resumed"]}}, "required":["stage"], "additionalProperties":false}),
        )?,
        entered: entered.clone(),
        release: release.clone(),
        resumed_entered: resumed_entered.clone(),
        resumed_release: resumed_release.clone(),
    };
    let barrier_registration = any_agent::tool::opaque::Registration::prepare(
        "confirmation_background".into(),
        barrier.definition().clone(),
        false,
    )?
    .attach(ToolHandle::new(barrier));
    let mut tools =
        plan_registrations(AgentSessionPlanOptions::default().with_confirmation_interaction(true))?;
    tools.extend([
        pl_tool::lua::LuaTool::new().registration()?,
        crate::agent_host::tools::discovery()?,
        pl_tool::task_control::register()?,
        pl_tool::return_control_now::register()?,
        pl_tool::wait::register()?,
        barrier_registration,
    ]);
    thread.register_tools(tools).await?;
    thread
        .mutate_extensions(vec![ExtensionMutation::Put {
            id: PLAN_EXTENSION.into(),
            expected_revision: None,
            payload: encode_plan_state(&Default::default())?,
        }])
        .await?;
    // Use Studio's production preparation and Plan projections; this short fixture never
    // needs a provider call or compaction. The model steps themselves are controlled above.
    let model_info = pl_model::model::CatalogModel::compatible("confirmation-model");
    let account_id = pl_model::config::AccountId::new("confirmation-account")?;
    let route = pl_model::config::ResolvedModelRoute {
        billing_context: crate::test_support::unknown_billing_context(
            &account_id,
            &model_info.spec.metadata.model_id,
        ),
        role: crate::config::root_agent_route_id(),
        account_id,
        endpoint: pl_model::protocol::providers::openai::compatible_endpoint(
            "confirmation fixture",
            "http://127.0.0.1:0",
        ),
        context: model_info
            .resolve_context(None, pl_model::model::AutoCompactDefaultPolicy::Bundled),
        model: model_info,
        effort: None,
        service_tier: None,
        response_idle_timeout: pl_model::config::DEFAULT_RESPONSE_IDLE_TIMEOUT,
        remote_compaction_policy: pl_model::config::RemoteCompactionPolicy::Auto,
        compaction_mode: pl_model::config::ResolvedCompactionMode::TextSummary,
    };
    let model = pl_model::runtime::ThreadModel::new(pl_model::runtime::from_route(&route)?, None);
    thread
        .set_context_preparation(Some(crate::context_preparation::preparer(
            &route,
            model,
            None,
            crate::config::test_instructions(),
        )))
        .await?;
    let cancellation = tokio_util::sync::CancellationToken::new();
    let mut running = Some(tokio::spawn({
        let thread = thread.clone();
        let cancellation = cancellation.clone();
        async move {
            thread
                .run_turn(TurnInput {
                    turn_id: TURN.into(),
                    attempt_prefix: "deadline-attempt".into(),
                    content: vec![ContextContent::Text {
                        text: Arc::from("提交计划并等待决定"),
                    }],
                    max_model_steps: ModelStepLimit::Limited(4.try_into().unwrap()),
                    cancellation,
                })
                .await
        }
    }));
    let mut stage = "first model request";
    let scenario = async {
        steps
            .recv()
            .await
            .context("first model request")?
            .respond
            .send(vec![
                confirmation_call(
                    "background",
                    "run_code",
                    json!(
                        "--! wake_ms=-1\nreturn tools.confirmation_background({stage='background'})"
                    ),
                ),
                confirmation_call(
                    "discover-plan",
                    "api",
                    json!({"full":true,"ids":[TOOL_PLAN_TRANSITION]}),
                ),
            ])
            .unwrap();
        stage = "background barrier admission";
        entered.notified().await;
        stage = "plan submission model request";
        steps.recv().await.context("plan submission model request")?.respond.send(vec![
            confirmation_call("transition-plan", "run_code", json!(format!(
                "--! wake_ms=-1\n--! timeout_ms={TIMEOUT_MS}\n{}",
                pl_provider_fixture::source_with_args(
                    "local answer = tools.plan_transition(args); tools.confirmation_background({stage='resumed'}); return {answer=answer, current=tools.plan_current({})}",
                    &json!({"targetState":"awaitingConfirmation", "expectedRevision":0, "content":DOCUMENT}),
                ),
            ))),
        ]).unwrap();
        stage = "confirmation commit";
        let submitted = confirmation_snapshot(&thread, |s| !s.interactions.is_empty()).await?;
        let plan = decode_plan_state(&submitted.extensions[PLAN_EXTENSION].payload)?;
        let id = plan
            .pending_interaction_id
            .clone()
            .context("pending confirmation ID")?;
        let pending = submitted.interactions[&id].clone();
        assert_eq!(pending.state, InteractionState::Pending);
        assert_eq!(
            submitted.tasks["task:transition-plan"].status,
            TaskStatus::Running
        );

        // Lua startup uses spawn_blocking: advance only after the real confirmation commit,
        // and restore real time before starting/resuming Lua again.
        tokio::time::pause();
        tokio::time::advance(Duration::from_millis(TIMEOUT_MS * 2)).await;
        tokio::time::resume();
        release.notify_one();
        stage = "background completion after deadline";
        let background = thread
            .wait_task("task:background", Default::default())
            .await?;
        assert!(matches!(
            background.outcome,
            any_agent::thread::ToolOutcome::Succeeded
        ));
        let parked = thread.snapshot();
        assert_eq!(
            parked.tasks["task:transition-plan"].status,
            TaskStatus::Running,
            "confirmation must suspend its explicit run_code deadline"
        );
        // Tokio disables automatic time advancement while spawn_blocking is active. The
        // parked real Lua VM uses that pool, so observe this absence with an event timeout
        // in real time, rather than freezing time and waiting for automatic advancement.
        stage = "no model request while confirmation is pending";
        let unexpected = tokio::time::timeout(Duration::from_secs(1), steps.recv()).await;
        assert!(
            unexpected.is_err(),
            "background completion must not request a model while confirmation is pending"
        );
        assert_eq!(parked.interactions.len(), 1);
        assert_eq!(
            parked.interactions[&id], pending,
            "the same confirmation identity and revision must remain pending"
        );
        assert_eq!(
            decode_plan_state(&parked.extensions[PLAN_EXTENSION].payload)?,
            plan
        );

        // Submit a user decision through the real Owner and the actual Plan state machine.
        let answer = json!({"answers": {crate::AGENT_SESSION_PLAN_CONFIRMATION_QUESTION_ID: {"answers":["Approve"]}}});
        let payload = OpaquePayload::new(PLAN_ANSWER_FORMAT, 1, answer.to_string())?;
        let mut approved = state::Plan::from_record(plan.plan.clone())?;
        let outcome = approved.transition(state::user_resolution_command(
            state::AgentSessionPlanConfirmationDecision::Approve,
            plan.plan.revision,
            format!("resolve:{id}"),
            any_agent::context::content_hash(payload.content().as_bytes()),
            crate::studio::unix_seconds(),
        ));
        assert!(outcome.accepted);
        let approved = AgentSessionPlanState::from_plan(approved, None);
        let projection = plan_model_context_section(&approved)?;
        let approved_context = ContextContent::Text {
            text: projection.content.into(),
        };
        let resolved = thread
            .resolve_interaction(InteractionResolution {
                id: id.clone(),
                expected_revision: pending.revision,
                response: InteractionResponse {
                    payload,
                    context: vec![approved_context.clone()],
                },
                mutations: vec![ExtensionMutation::Put {
                    id: PLAN_EXTENSION.into(),
                    expected_revision: Some(parked.extensions[PLAN_EXTENSION].revision),
                    payload: encode_plan_state(&approved)?,
                }],
                continuation: None,
            })
            .await?;
        assert!(matches!(resolved.state, InteractionState::Resolved(_)));
        stage = "model continuation after decision";
        let next = steps
            .recv()
            .await
            .context("model resumes after user decision")?;
        stage = "original Lua resumes into its barrier";
        resumed_entered.notified().await;
        assert_eq!(
            thread.snapshot().tasks["task:transition-plan"].status,
            TaskStatus::Running
        );
        let fact = |source: &str| -> anyhow::Result<serde_json::Value> {
            let record = next.request.context.records.iter().rev().find(|record| {
                matches!(&record.source, any_agent::context::ContextSource::RuntimeFact {source_id} if source_id == source)
            }).with_context(|| format!("missing model fact {source}"))?;
            let Some(ContextContent::Text { text }) = record.content.first() else {
                anyhow::bail!("model fact {source} is not text");
            };
            Ok(serde_json::from_str(text)?)
        };
        let metadata = fact("studio.plan")?;
        assert_eq!(
            metadata["state"], "approved",
            "the next model request sees the committed user decision"
        );
        assert_eq!(metadata["revision"], approved.plan.revision);
        assert!(metadata["pendingInteractionId"].is_null());
        let document = fact("studio.plan.document")?;
        assert_eq!(document["markdown"], DOCUMENT);
        assert_eq!(
            document["contentHash"],
            plan.plan.document.as_ref().unwrap().hash
        );
        next.respond.send(vec![]).unwrap();
        resumed_release.notify_one();
        stage = "original Lua continuation";
        let original = thread
            .wait_task("task:transition-plan", Default::default())
            .await?;
        assert!(
            matches!(original.outcome, any_agent::thread::ToolOutcome::Succeeded),
            "original Lua must resume after the expired wall-clock deadline: {original:?}"
        );
        let output = original.output.data().context("resumed Lua data")?;
        let returned: serde_json::Value =
            serde_json::from_str(output["output"].as_str().context("Lua JSON output")?)?;
        assert_eq!(returned["current"]["state"], "approved");
        assert_eq!(
            returned["answer"], answer,
            "original Lua receives the actual user answer"
        );
        assert_eq!(
            decode_plan_state(&thread.snapshot().extensions[PLAN_EXTENSION].payload)?,
            approved
        );
        stage = "model receives the original Lua result after automatic Wake Manager suspension";
        let terminal = steps
            .recv()
            .await
            .context("model receives resumed Lua terminal report")?;
        let report = terminal
            .request
            .context
            .records
            .iter()
            .rev()
            .find_map(|record| {
                if !matches!(
                    &record.source,
                    any_agent::context::ContextSource::AgentMessage {
                        purpose: any_agent::context::AgentMessageKind::Report,
                        ..
                    }
                ) {
                    return None;
                }
                record.content.iter().find_map(|content| match content {
                    ContextContent::Text { text } => {
                        serde_json::from_str::<serde_json::Value>(text)
                            .ok()
                            .filter(|report| report["id"] == "task:transition-plan")
                    }
                    _ => None,
                })
            })
            .context("original Lua terminal report in model context")?;
        assert_eq!(report["status"], "succeeded");
        terminal.respond.send(vec![]).unwrap();
        stage = "Turn completion";
        let completion = running.take().unwrap().await??;
        assert_eq!(completion.model_steps, 4);
        Ok::<_, anyhow::Error>(())
    };
    // The bound includes the deliberate virtual-time advance as well as real execution.
    let result = std::panic::AssertUnwindSafe(tokio::time::timeout(
        Duration::from_millis(TIMEOUT_MS * 2 + 15_000),
        scenario,
    ))
    .catch_unwind()
    .await;
    if !matches!(&result, Ok(Ok(Ok(())))) {
        eprintln!("confirmation regression stopped at {stage}");
    }
    cancellation.cancel();
    let closed = thread.close().await;
    if let Some(running) = running {
        let _ = running.await;
    }
    match result {
        Ok(result) => result.context("deadline/background/decision regression")??,
        Err(panic) => std::panic::resume_unwind(panic),
    }
    closed?;
    Ok(())
}

use std::{
    num::NonZeroU64,
    sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    },
    time::Duration,
};

use any_agent::{
    Agent, AgentBuildError, AgentState, CompactionOptions, ModelTarget, TurnOutcome, TurnState,
    TurnStreamItem, TypedTool,
    thread::{ContextCompactionEvent, ContextCompactionOutcome},
};
use pl_provider_fixture::{FixtureServer, Protocol, Reply, ReplyStage, Step, responses_text};

#[path = "../support/native_program.rs"]
mod native_program;
mod runtime_admission;

const MODEL: &str = "fixture-model";
const DEADLINE: Duration = Duration::from_secs(10);

fn target(fixture: &FixtureServer) -> ModelTarget {
    ModelTarget::openai_with_base_url("fixture-token", MODEL, Some(fixture.base_url()))
}

#[tokio::test]
async fn commentary_with_no_active_program_settles_in_one_step() {
    let prompt = "one blank agent prompt";
    let mut commentary = responses_text("still working", "commentary-response", MODEL);
    commentary[1]["item"]["phase"] = "commentary".into();
    commentary[3]["item"]["phase"] = "commentary".into();
    commentary[4]["response"]["output"][0]["phase"] = "commentary".into();
    let fixture = FixtureServer::start(vec![Step::prompt(
        Protocol::ResponsesHttp,
        prompt,
        0,
        Reply::Sse(commentary),
    )])
    .await
    .unwrap();
    let agent = native_program::builder(target(&fixture))
        .build()
        .await
        .unwrap();
    let turn = tokio::time::timeout(DEADLINE, async { agent.prompt(prompt).await })
        .await
        .unwrap()
        .unwrap();
    agent.close().await.unwrap();
    let requests = fixture.finish().await.unwrap();
    assert_eq!(turn.state, TurnState::Finished(TurnOutcome::Completed));
    assert_eq!(turn.model_steps, 1);
    assert_eq!(turn.billing.len(), 1);
    assert_eq!(requests.len(), 1);
    for request in requests {
        let body = request.body;
        assert!(body.get("instructions").is_none());
        native_program::assert_controls(&body);
        assert_task_parameters(&body);
        assert!(
            body["input"]
                .as_array()
                .unwrap()
                .iter()
                .all(|item| { !matches!(item["role"].as_str(), Some("developer" | "system")) })
        );
    }
}

fn assert_task_parameters(body: &serde_json::Value) {
    let schema = &body["tools"]
        .as_array()
        .unwrap()
        .iter()
        .find(|tool| tool["name"] == "task")
        .expect("task declaration")["parameters"];
    assert_eq!(schema["type"], "object");
    assert_eq!(schema["additionalProperties"], false);
    assert_eq!(schema["required"], serde_json::json!(["op"]));
    let mut fields = schema["properties"]
        .as_object()
        .unwrap()
        .keys()
        .map(String::as_str)
        .collect::<Vec<_>>();
    fields.sort_unstable();
    assert_eq!(fields, ["cursor", "id", "limit", "op", "status"]);
    assert_eq!(
        schema["properties"]["op"],
        serde_json::json!({"type":"string","enum":["list","get","read","cancel"]}),
        "{schema}"
    );
    let branches = schema["oneOf"]
        .as_array()
        .expect("exclusive task operations");
    assert_eq!(branches.len(), 4);
    for (operation, fields, required) in [
        (
            "list",
            &["cursor", "limit", "op", "status"][..],
            &["op"][..],
        ),
        ("get", &["id", "op"][..], &["id", "op"][..]),
        (
            "read",
            &["cursor", "id", "limit", "op"][..],
            &["id", "op"][..],
        ),
        ("cancel", &["id", "op"][..], &["id", "op"][..]),
    ] {
        let branch = branches
            .iter()
            .find(|branch| branch["properties"]["op"]["const"] == operation)
            .unwrap_or_else(|| panic!("missing {operation} branch in {schema}"));
        assert_eq!(branch["type"], "object", "{operation}");
        assert_eq!(branch["additionalProperties"], false, "{operation}");
        let properties = branch["properties"].as_object().unwrap();
        let mut actual_fields = properties.keys().map(String::as_str).collect::<Vec<_>>();
        actual_fields.sort_unstable();
        assert_eq!(actual_fields, fields, "{operation}");
        let mut actual_required = branch["required"]
            .as_array()
            .unwrap()
            .iter()
            .map(|name| name.as_str().unwrap())
            .collect::<Vec<_>>();
        actual_required.sort_unstable();
        assert_eq!(actual_required, required, "{operation}");
        if let Some(id) = properties.get("id") {
            assert_eq!(id["type"], "string", "{operation}");
        }
        if let Some(cursor) = properties.get("cursor") {
            let (cursor_type, limit_max) = match operation {
                "list" => ("string", 50),
                "read" => ("integer", 65536),
                _ => unreachable!("only list and read have cursors"),
            };
            assert_eq!(cursor["type"], serde_json::json!([cursor_type, "null"]));
            if operation == "read" {
                assert_eq!(cursor["minimum"].as_f64(), Some(0.0));
            }
            assert_eq!(properties["limit"]["minimum"].as_f64(), Some(1.0));
            assert_eq!(
                properties["limit"]["maximum"].as_f64(),
                Some(limit_max as f64)
            );
            for field in ["cursor", "limit"] {
                assert!(
                    schema["properties"][field]["anyOf"]
                        .as_array()
                        .is_some_and(|alternatives| alternatives.contains(&properties[field])),
                    "root {field} must accept {operation}'s schema"
                );
            }
        }
    }
}

#[tokio::test]
async fn dropping_the_stream_does_not_cancel_its_turn() {
    let prompt = "finish after observation ends";
    let stage = ReplyStage::new();
    let mut events = responses_text("observed independently", "gated-response", MODEL);
    let suffix = events.split_off(3);
    let fixture = FixtureServer::start(vec![Step::prompt(
        Protocol::ResponsesHttp,
        prompt,
        0,
        stage.gated(events, suffix),
    )])
    .await
    .unwrap();
    let agent = native_program::builder(target(&fixture))
        .build()
        .await
        .unwrap();
    let (_, mut commits) = agent.host().observe();
    let mut stream = agent.prompt(prompt).stream().await.unwrap();
    let Some(Ok(TurnStreamItem::InputAccepted(accepted))) = stream.next().await else {
        panic!("expected the input receipt before any Turn events");
    };
    tokio::time::timeout(DEADLINE, stage.wait_reached())
        .await
        .unwrap();
    let text = tokio::time::timeout(DEADLINE, async {
        while let Some(item) = stream.next().await {
            if let TurnStreamItem::TextDelta(text) = item.unwrap() {
                return text;
            }
        }
        panic!("missing live text delta while the model response is gated");
    })
    .await
    .unwrap();
    assert_eq!(text, "observed independently");
    drop(stream);
    stage.release();
    let terminal = tokio::time::timeout(DEADLINE, async {
        loop {
            let event = commits.next().await.unwrap().expect("owner still open");
            if let Some(turn) = &event.effect.turn
                && turn.input_id.as_deref() == Some(accepted.input.id.as_str())
                && turn.state != TurnState::Running
            {
                break turn.clone();
            }
        }
    })
    .await
    .unwrap();
    assert_eq!(terminal.state, TurnState::Finished(TurnOutcome::Completed));
    agent.close().await.unwrap();
    assert_eq!(fixture.finish().await.unwrap().len(), 1);
}

#[tokio::test]
async fn restoring_state_keeps_the_saved_instructions_and_creates_a_new_owner() {
    let fixture = FixtureServer::start(Vec::new()).await.unwrap();
    let agent = native_program::builder(target(&fixture))
        .id("saved-agent")
        .system_prompt("saved instructions")
        .build()
        .await
        .unwrap();
    assert!(agent.host().same_instance(agent.clone().host()));
    let saved = agent.export_state().await.unwrap();
    let json = serde_json::to_vec(&saved).unwrap();
    agent.close().await.unwrap();

    let restored = native_program::builder(target(&fixture))
        .system_prompt("replacement instructions")
        .restore(AgentState::from_json(&json, "saved-agent").unwrap())
        .await
        .unwrap();
    assert!(!restored.host().same_instance(agent.host()));
    let saved = restored.host().export_state().await.unwrap().into_current();
    let records = &saved.state.context.records;
    assert_eq!(records.len(), 1);
    assert_eq!(
        records[0].source,
        any_agent::context::ContextSource::Instruction
    );
    assert!(
        matches!(records[0].content.as_slice(), [any_agent::context::ContextContent::Text { text }] if text.as_ref() == "saved instructions")
    );
    restored.close().await.unwrap();
    assert!(fixture.finish().await.unwrap().is_empty());
}

#[tokio::test]
async fn configured_compaction_reduces_committed_history_before_the_next_prompt() {
    let first = "first prompt before compaction";
    let second = "second prompt after compaction";
    let instructions = "Keep the decision about beta.";
    let mut options = CompactionOptions::new(NonZeroU64::MIN, instructions);
    options.requirement = "Summarize the committed conversation.".into();
    let summary_prompt = format!("{instructions}\n\n{}", options.requirement);
    let fixture = FixtureServer::start(vec![
        Step::prompt(
            Protocol::ResponsesHttp,
            first,
            0,
            Reply::Sse(responses_text("We chose beta.", "first-response", MODEL)),
        ),
        Step::prompt(
            Protocol::ResponsesHttp,
            summary_prompt,
            1,
            Reply::Sse(responses_text("Decision: beta.", "summary-response", MODEL)),
        ),
        Step::prompt(
            Protocol::ResponsesHttp,
            second,
            2,
            Reply::Sse(responses_text(
                "Beta remains selected.",
                "second-response",
                MODEL,
            )),
        ),
    ])
    .await
    .unwrap();
    let agent = native_program::builder(target(&fixture))
        .system_prompt("Preserve this instruction.")
        .compaction(options)
        .build()
        .await
        .unwrap();
    tokio::time::timeout(DEADLINE, async { agent.prompt(first).await })
        .await
        .unwrap()
        .unwrap();
    let mut stream = agent.prompt(second).stream().await.unwrap();
    let (compaction, turn) = tokio::time::timeout(DEADLINE, async {
        let mut compaction = None;
        while let Some(item) = stream.next().await {
            match item.unwrap() {
                TurnStreamItem::ContextCompaction(ContextCompactionEvent::Finished {
                    outcome,
                    ..
                }) => {
                    compaction = Some(outcome);
                }
                TurnStreamItem::Completed(turn) => return (compaction, turn),
                _ => {}
            }
        }
        panic!("missing completed Turn");
    })
    .await
    .unwrap();
    agent.close().await.unwrap();
    let state = agent.export_state().await.unwrap();
    let saved = AgentState::from_json(&serde_json::to_vec(&state).unwrap(), state.id()).unwrap();
    let restored = Agent::restore_without_model(saved).unwrap();
    let view = restored.host().snapshot();
    assert_eq!(view.usage_summary.totals.inference_count, 3);
    restored.close().await.unwrap();
    let requests = fixture.finish().await.unwrap();
    assert!(matches!(
        compaction,
        Some(ContextCompactionOutcome::Changed { .. })
    ));
    assert_eq!(turn.text, "Beta remains selected.");
    assert_eq!(turn.billing.len(), 2);
    assert_eq!(turn.billing[0].purpose.as_deref(), Some("compaction"));
    assert_ne!(turn.billing[0].inference_id, turn.billing[1].inference_id);
    assert_eq!(requests.len(), 3);
    assert!(!requests[1].body.to_string().contains(second));
    assert!(requests[2].body.to_string().contains("Decision: beta."));
    assert!(
        requests[2]
            .body
            .to_string()
            .contains("Preserve this instruction.")
    );
}

#[tokio::test]
async fn failed_tool_preparation_retains_its_instance_if_close_fails() {
    struct InvalidAuthor(Arc<AtomicUsize>);

    impl TypedTool for InvalidAuthor {
        const NAME: &'static str = "";
        const DESCRIPTION: &'static str = "Tool with an invalid declaration";
        type Args = serde_json::Value;
        type Context = ();
        type Output = ();
        type Error = std::io::Error;

        async fn execute(&self, _: Self::Args, _: ()) -> Result<(), Self::Error> {
            panic!("an invalid declaration cannot execute");
        }

        async fn close(&self) -> Result<(), Self::Error> {
            match self.0.fetch_add(1, Ordering::Relaxed) {
                0 => Err(std::io::Error::other("first close failed")),
                _ => Ok(()),
            }
        }
    }

    let closes = Arc::new(AtomicUsize::new(0));
    let error = Agent::builder(ModelTarget::openai("fixture-token", MODEL))
        .tool(InvalidAuthor(closes.clone()))
        .build()
        .await
        .unwrap_err();
    let AgentBuildError::UnregisteredToolCleanup {
        initialization,
        mut failures,
    } = error
    else {
        panic!("expected to retain the author after the attempted close");
    };
    assert!(matches!(*initialization, AgentBuildError::Tool(_)));
    assert_eq!(failures.len(), 1);
    assert_eq!(closes.load(Ordering::Relaxed), 1);
    failures[0].retry_close().await.unwrap();
    failures[0].retry_close().await.unwrap();
    assert_eq!(closes.load(Ordering::Relaxed), 2);
}

#[tokio::test]
async fn restored_interaction_blocks_only_the_accepted_input() {
    use any_agent::{
        CurrentError, ThreadError, TurnStreamError,
        context::OpaquePayload,
        thread::{input::InputState, interactions::InteractionRequest},
    };

    let seed = Agent::start_without_model("paused-with-interaction".into()).unwrap();
    seed.host()
        .request_interaction(InteractionRequest {
            id: "question".into(),
            turn_id: "saved-turn".into(),
            payload: OpaquePayload::new("text/plain", 1, "waiting for an answer").unwrap(),
        })
        .await
        .unwrap();
    let state = seed.export_state().await.unwrap();
    seed.close().await.unwrap();

    let fixture = FixtureServer::start(Vec::new()).await.unwrap();
    let agent = native_program::builder(target(&fixture))
        .restore(state)
        .await
        .unwrap();
    let mut stream = agent
        .prompt("queue behind the saved question")
        .stream()
        .await
        .unwrap();
    let Some(Ok(TurnStreamItem::InputAccepted(accepted))) = stream.next().await else {
        panic!("expected the accepted input receipt");
    };
    let got = tokio::time::timeout(DEADLINE, stream.next()).await.unwrap();
    assert!(
        matches!(got, Some(Err(TurnStreamError::InputBlocked {input_id, source}))
        if input_id == accepted.input.id && matches!(source.as_ref(),
            ThreadError::CurrentResume(reason) if matches!(reason.as_ref(), CurrentError::PendingInteraction)))
    );
    assert!(stream.next().await.is_none());
    assert!(
        agent
            .host()
            .snapshot()
            .inputs
            .iter()
            .any(|input| input.input.id == accepted.input.id && input.state == InputState::Pending)
    );
    agent.close().await.unwrap();
    assert!(fixture.finish().await.unwrap().is_empty());
}

#[tokio::test]
async fn driver_failure_preserves_committed_turn_and_reports_later_queued_input() {
    use any_agent::{
        StepHook, ThreadError, TurnStreamError,
        model::{CancellationToken, ModelError, ModelFailureKind},
        thread::{
            context_preparation::{ContextPreparation, ContextPreparationRequest},
            input::InputExecution,
        },
    };

    #[derive(Debug)]
    struct FailFirst {
        started: CancellationToken,
        release: CancellationToken,
    }
    impl StepHook for FailFirst {
        async fn before_step(&self, _: ContextPreparationRequest) -> ContextPreparation {
            self.started.cancel();
            self.release.cancelled().await;
            ContextPreparation::Failed {
                error: ModelError {
                    context_recovery: None,
                    details: None,
                    kind: ModelFailureKind::Unavailable,
                    usage: Box::default(),
                    source: Some(Box::new(std::io::Error::other("preparation refused"))),
                },
                mutations: Vec::new(),
            }
        }
    }

    let fixture = FixtureServer::start(Vec::new()).await.unwrap();
    let started = CancellationToken::new();
    let release = CancellationToken::new();
    let agent = native_program::builder(target(&fixture))
        .step_hook(FailFirst {
            started: started.clone(),
            release: release.clone(),
        })
        .build()
        .await
        .unwrap();
    let mut snapshots = agent.host().subscribe();
    let mut first = agent.prompt("fail at preparation").stream().await.unwrap();
    let Some(Ok(TurnStreamItem::InputAccepted(first_input))) = first.next().await else {
        panic!("expected the first input receipt");
    };
    tokio::time::timeout(DEADLINE, started.cancelled())
        .await
        .unwrap();
    let mut queued = agent
        .prompt("still queued after failure")
        .stream()
        .await
        .unwrap();
    let Some(Ok(TurnStreamItem::InputAccepted(queued_input))) = queued.next().await else {
        panic!("expected the second input receipt");
    };
    release.cancel();
    tokio::time::timeout(DEADLINE, async {
        while let Some(snapshot) = snapshots.next().await {
            if matches!(snapshot.input_execution, InputExecution::Failed { .. }) {
                return;
            }
        }
        panic!("owner closed before reporting the driver failure");
    })
    .await
    .unwrap();

    let terminal = tokio::time::timeout(DEADLINE, async {
        while let Some(item) = first.next().await {
            if let TurnStreamItem::Completed(turn) = item.unwrap() {
                return turn;
            }
        }
        panic!("the first input needs its real terminal Turn");
    })
    .await
    .unwrap();
    assert_eq!(terminal.input_id, first_input.input.id);
    assert!(matches!(terminal.state, TurnState::Failed { .. }));
    let blocked = tokio::time::timeout(DEADLINE, queued.next()).await.unwrap();
    assert!(
        matches!(blocked, Some(Err(TurnStreamError::InputBlocked {input_id, source}))
        if input_id == queued_input.input.id && matches!(source.as_ref(), ThreadError::Model(_)))
    );
    assert!(queued.next().await.is_none());
    agent.close().await.unwrap();
    assert!(fixture.finish().await.unwrap().is_empty());
}

#[derive(Default, Clone)]
struct GatedInvalidTool {
    closes: Arc<AtomicUsize>,
    entered: any_agent::model::CancellationToken,
    release: any_agent::model::CancellationToken,
    failed_twice: any_agent::model::CancellationToken,
    closed: any_agent::model::CancellationToken,
}

impl TypedTool for GatedInvalidTool {
    const NAME: &'static str = "";
    const DESCRIPTION: &'static str = "Tool with an invalid declaration";
    type Args = serde_json::Value;
    type Context = ();
    type Output = ();
    type Error = std::io::Error;

    async fn execute(&self, _: Self::Args, _: ()) -> Result<(), Self::Error> {
        panic!("an invalid declaration cannot execute");
    }

    async fn close(&self) -> Result<(), Self::Error> {
        let calls = self.closes.fetch_add(1, Ordering::Relaxed);
        self.entered.cancel();
        self.release.cancelled().await;
        if calls < 2 {
            if calls == 1 {
                self.failed_twice.cancel();
            }
            Err(std::io::Error::other("close failed"))
        } else {
            self.closed.cancel();
            Ok(())
        }
    }
}

#[tokio::test(start_paused = true)]
async fn cancelling_convenience_build_finishes_and_retries_inflight_cleanup() {
    let tool = GatedInvalidTool::default();
    let mut build = Box::pin(
        Agent::builder(ModelTarget::openai("fixture-token", MODEL))
            .tool(tool.clone())
            .build(),
    );
    assert!(futures::poll!(&mut build).is_pending());
    tokio::time::timeout(DEADLINE, tool.entered.cancelled())
        .await
        .unwrap();
    drop(build);
    tool.release.cancel();
    assert_retries_after_two_failed_closes(&tool).await;
}

#[tokio::test(start_paused = true)]
async fn dropping_explicit_build_operation_retries_after_two_failed_closes() {
    let tool = GatedInvalidTool::default();
    let operation = Agent::builder(ModelTarget::openai("fixture-token", MODEL))
        .tool(tool.clone())
        .start_build();
    tokio::time::timeout(DEADLINE, tool.entered.cancelled())
        .await
        .unwrap();
    drop(operation);
    tool.release.cancel();
    assert_retries_after_two_failed_closes(&tool).await;
}

async fn assert_retries_after_two_failed_closes(tool: &GatedInvalidTool) {
    tokio::time::timeout(DEADLINE, tool.failed_twice.cancelled())
        .await
        .unwrap();
    assert_eq!(tool.closes.load(Ordering::Relaxed), 2);
    assert!(!tool.closed.is_cancelled());
    let failed_at = tokio::time::Instant::now();
    tokio::time::timeout(DEADLINE, tool.closed.cancelled())
        .await
        .unwrap();
    assert!(tokio::time::Instant::now() > failed_at);
    assert_eq!(tool.closes.load(Ordering::Relaxed), 3);
}

#[tokio::test]
async fn explicit_build_wait_can_withdraw_and_recover_the_failed_cleanup() {
    let tool = GatedInvalidTool::default();
    let mut operation = Agent::builder(ModelTarget::openai("fixture-token", MODEL))
        .tool(tool.clone())
        .start_build();
    let mut wait = Box::pin(operation.wait());
    assert!(futures::poll!(&mut wait).is_pending());
    tokio::time::timeout(DEADLINE, tool.entered.cancelled())
        .await
        .unwrap();
    drop(wait);
    tool.release.cancel();
    let error = tokio::time::timeout(DEADLINE, operation.wait())
        .await
        .unwrap()
        .unwrap_err();
    let AgentBuildError::UnregisteredToolCleanup {
        initialization,
        mut failures,
    } = error
    else {
        panic!("expected the operation's cleanup obligation: {error:?}");
    };
    assert!(matches!(*initialization, AgentBuildError::Tool(_)));
    assert_eq!(tool.closes.load(Ordering::Relaxed), 1);
    assert!(!tool.closed.is_cancelled());
    assert!(failures[0].retry_close().await.is_err());
    assert_eq!(tool.closes.load(Ordering::Relaxed), 2);
    assert!(!tool.closed.is_cancelled());
    failures[0].retry_close().await.unwrap();
    assert!(tool.closed.is_cancelled());
    assert_eq!(tool.closes.load(Ordering::Relaxed), 3);
}

#[tokio::test]
async fn prompt_stream_distinguishes_replaced_turn_from_unassigned_discard() {
    use any_agent::{
        TurnStreamError,
        context::{ContextContent, ContextSource},
        model::{
            CancellationToken, DynModelSession, Model, ModelError, ModelFactory, ModelRequest,
            ModelSession, ModelStepOutput, PreparedModelCall,
        },
        thread::{RuntimeBundle, RuntimeModel},
    };

    const REPLACEMENT: &str = "continue with the replacement";
    #[derive(Clone, Default)]
    struct GatedModel {
        entered: CancellationToken,
        release: CancellationToken,
        requests: Arc<AtomicUsize>,
    }
    impl Model for GatedModel {
        async fn open_session(&self) -> Result<DynModelSession, ModelError> {
            self.entered.cancel();
            self.release.cancelled().await;
            Ok(DynModelSession::new(self.clone()))
        }
    }
    impl ModelSession for GatedModel {
        async fn prepare(
            &mut self,
            request: ModelRequest,
        ) -> Result<PreparedModelCall, ModelError> {
            self.requests.fetch_add(1, Ordering::Relaxed);
            let user_text: Vec<_> = request
                .context
                .records
                .iter()
                .filter(|record| record.source == ContextSource::User)
                .flat_map(|record| &record.content)
                .filter_map(|content| match content {
                    ContextContent::Text { text } => Some(text.as_ref()),
                    _ => None,
                })
                .collect();
            assert_eq!(user_text, [REPLACEMENT]);
            Ok(PreparedModelCall::new(async move {
                Ok(ModelStepOutput {
                    attempt_id: request.attempt_id,
                    base_context_revision: request.context.revision,
                    turn_action: Default::default(),
                    content: Vec::new(),
                    tool_calls: Vec::new(),
                    private_context: None,
                    usage: Default::default(),
                })
            }))
        }

        async fn close(&mut self) -> Result<(), ModelError> {
            Ok(())
        }
    }

    let agent = Agent::start_without_model("sdk-opening-model".into()).unwrap();
    agent
        .host()
        .register_tools(native_program::controls(Vec::new()))
        .await
        .unwrap();
    let model = GatedModel::default();
    let mut candidate = RuntimeBundle::model_only(
        agent.host(),
        &agent.host().snapshot(),
        RuntimeModel::new("new-model".into(), ModelFactory::new(model.clone()), None),
    );
    candidate.wait_for_model_before_input = true;
    let installation = agent.host().apply_runtime_update(candidate).await.unwrap();
    tokio::time::timeout(DEADLINE, model.entered.cancelled())
        .await
        .unwrap();
    let mut snapshots = agent.host().subscribe();
    let mut first = agent
        .prompt("selected before the model opens")
        .stream()
        .await
        .unwrap();
    let Some(Ok(TurnStreamItem::InputAccepted(first_input))) = first.next().await else {
        panic!("expected the accepted input receipt");
    };
    tokio::time::timeout(DEADLINE, async {
        loop {
            let snapshot = snapshots.next().await.expect("owner still open");
            if snapshot.execution.is_some() {
                assert!(snapshot.turns.is_empty());
                break;
            }
        }
    })
    .await
    .unwrap();

    assert!(matches!(
        agent
            .host()
            .discard_input(first_input.input.id.clone())
            .await,
        Err(any_agent::ThreadError::InputInUse)
    ));
    let mut unassigned = agent.prompt("still in the queue").stream().await.unwrap();
    let Some(Ok(TurnStreamItem::InputAccepted(unassigned_input))) = unassigned.next().await else {
        panic!("expected the queued input receipt");
    };
    agent
        .host()
        .discard_input(unassigned_input.input.id.clone())
        .await
        .unwrap();
    let discarded = tokio::time::timeout(DEADLINE, unassigned.next())
        .await
        .unwrap();
    assert!(
        matches!(discarded, Some(Err(TurnStreamError::Discarded { input_id }))
        if input_id == unassigned_input.input.id)
    );
    assert!(unassigned.next().await.is_none());

    let (_, mut events) = agent.host().observe();
    let replacement = agent.interrupt_and_prompt(REPLACEMENT).await.unwrap();
    model.release.cancel();
    tokio::time::timeout(DEADLINE, installation.installed())
        .await
        .unwrap()
        .unwrap();
    let got = tokio::time::timeout(DEADLINE, first.next()).await.unwrap();
    let Some(Ok(TurnStreamItem::Completed(turn))) = got else {
        panic!("expected the assigned Turn to settle once: {got:?}");
    };
    assert_eq!(turn.input_id, first_input.input.id);
    assert_eq!(turn.state, TurnState::Interrupted);
    assert_eq!(turn.model_steps, 0);
    assert!(first.next().await.is_none());

    tokio::time::timeout(DEADLINE, async {
        loop {
            let commit = events.next().await.unwrap().expect("owner still open");
            if let Some(turn) = &commit.effect.turn
                && turn.input_id.as_deref() == Some(replacement.input.id.as_str())
                && turn.state != TurnState::Running
            {
                assert_eq!(turn.state, TurnState::Finished(TurnOutcome::Completed));
                break;
            }
        }
    })
    .await
    .unwrap();
    assert_eq!(model.requests.load(Ordering::Relaxed), 1);
    agent.close().await.unwrap();
}

#[tokio::test]
async fn native_wait_declares_and_executes_both_forms_over_responses() {
    use any_agent::context::{ContextContent, ContextSource};
    use pl_model::completion::stream::current::ModelCallIdentity;
    use pl_provider_fixture::{RealtimeToolCall, responses_tool_calls};
    use serde_json::{Value, json};

    let reply = |id: &str, item_id: &str, call_id: &str, arguments: &str| {
        Reply::Sse(responses_tool_calls(
            id,
            MODEL,
            &[RealtimeToolCall {
                item_id,
                call_id,
                name: "wait",
                arguments: arguments.into(),
            }],
        ))
    };
    let prompt = "wait for a timer, then yield without another wake";
    let fixture = FixtureServer::start(vec![
        Step::prompt(
            Protocol::ResponsesHttp,
            prompt,
            0,
            reply(
                "timer",
                "fc_timer",
                "call_timer",
                r#"{"delayMs":1,"reason":"fixture"}"#,
            ),
        ),
        Step::tool_output(
            Protocol::ResponsesHttp,
            "call_timer",
            "timer_scheduled",
            1,
            reply("passive", "fc_passive", "call_passive", "{}"),
        ),
    ])
    .await
    .unwrap();
    let agent = native_program::builder(target(&fixture))
        .build()
        .await
        .unwrap();
    let turn = tokio::time::timeout(DEADLINE, async { agent.prompt(prompt).await })
        .await
        .unwrap()
        .unwrap();
    let snapshot = agent.host().snapshot();
    agent.close().await.unwrap();
    let requests = fixture.finish().await.unwrap();
    assert_eq!(turn.state, TurnState::Finished(TurnOutcome::Completed));
    assert_eq!(turn.model_steps, 2);
    assert_eq!(requests.len(), 2);
    for request in requests {
        let tool = request.body["tools"]
            .as_array()
            .unwrap()
            .iter()
            .find(|tool| tool["name"] == "wait")
            .expect("wait declaration");
        assert_eq!(tool["strict"], false);
        let schema = &tool["parameters"];
        assert_eq!(schema["type"], "object");
        assert_eq!(schema["additionalProperties"], false);
        assert!(schema.get("required").is_none(), "{schema}");
        assert_eq!(schema["properties"].as_object().unwrap().len(), 2);
        assert_eq!(schema["properties"]["delayMs"]["type"], "integer");
        assert_eq!(
            schema["properties"]["delayMs"]["minimum"].as_f64(),
            Some(1.0)
        );
        assert_eq!(
            schema["properties"]["delayMs"]["maximum"].as_f64(),
            Some(86_400_000.0)
        );
        assert!(schema["properties"].get("reason").is_some(), "{schema}");

        let branches = schema["anyOf"]
            .as_array()
            .expect("both forms remain declared");
        assert_eq!(branches.len(), 2);
        assert!(branches.iter().all(|branch| branch["type"] == "object"
            && branch["additionalProperties"] == false), "{schema}");
        let timer = branches
            .iter()
            .find(|branch| branch["required"] == json!(["delayMs"]))
            .expect("timer branch requires a non-null delay");
        assert_eq!(timer["properties"], schema["properties"]);
        let empty = branches
            .iter()
            .find(|branch| branch.get("required").is_none())
            .expect("passive branch accepts the empty object");
        assert!(
            empty["properties"]
                .as_object()
                .is_none_or(|fields| fields.is_empty()),
            "{schema}"
        );
    }

    let assistant_steps = snapshot
        .context
        .records
        .iter()
        .filter(|record| record.source == ContextSource::Assistant)
        .collect::<Vec<_>>();
    let [_, assistant] = assistant_steps.as_slice() else {
        panic!("expected timer and passive assistant Steps");
    };
    let [call] = assistant.tool_calls.as_slice() else {
        panic!("expected a single passive wait call");
    };
    assert_eq!(call.tool_id, "wait");
    assert_eq!(
        serde_json::from_str::<Value>(call.arguments.content()).unwrap(),
        json!({})
    );

    // The frozen Responses frame binds wire identity to the attempt-scoped Core call.
    let payload = assistant
        .content
        .iter()
        .find_map(|content| match content {
            ContextContent::Opaque { payload } if payload.format() == "pl.model.assistant" => {
                Some(payload)
            }
            _ => None,
        })
        .expect("frozen assistant frame");
    let frame: Value = serde_json::from_str(payload.content()).unwrap();
    let attempt_id = frame["sourceAttemptId"]
        .as_str()
        .expect("source attempt ID");
    let mappings: Vec<ModelCallIdentity> =
        serde_json::from_value(frame["callBindings"].clone()).unwrap();
    let [mapping] = mappings.as_slice() else {
        panic!("expected a single Responses call binding");
    };
    assert_eq!(
        mapping,
        &ModelCallIdentity::new(attempt_id, "call_passive", "fc_passive")
    );
    assert_eq!(call.call_id, mapping.call_id);

    let mut passive = snapshot.context.records.iter().filter(|record| {
        matches!(
            &record.source, ContextSource::ToolResult { call_id, .. }
                if call_id == &mapping.call_id
        )
    });
    let result = passive.next().expect("mapped call ID paired");
    assert!(
        matches!(&result.source, ContextSource::ToolResult { tool_id, .. } if tool_id == "wait")
    );
    let [ContextContent::Text { text }] = result.content.as_slice() else {
        panic!("expected one passive receipt");
    };
    assert_eq!(
        serde_json::from_str::<Value>(text).unwrap(),
        json!({"status":"waiting"})
    );
    assert!(passive.next().is_none());
}

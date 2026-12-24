use any_agent::{
    context::{ContextContent, OpaquePayload},
    model::{ModelFactory, ModelRecoveryPhase},
    thread::{AgentHost, ModelStepLimit, TurnInput},
    tool::{
        ToolOutput,
        opaque::{CallContext, Registration, ToolError},
    },
};
use pl_agent_tool::{Tool, ToolDefinition, ToolHandle};
use pl_model::{
    model::{ModelDefinition, ModelTransportProfile},
    runtime::ModelRuntime,
};
use pl_provider_fixture::{FixtureServer, Protocol, Reply, Step, WebSocketAction, responses_text};
use pretty_assertions::assert_eq;
use serde_json::json;
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio_util::sync::CancellationToken;

fn runtime(fixture: &FixtureServer) -> ModelRuntime {
    runtime_with_profile(fixture, ModelTransportProfile::responses_websocket())
}

fn runtime_with_profile(fixture: &FixtureServer, profile: ModelTransportProfile) -> ModelRuntime {
    let mut model = ModelDefinition::compatible("recovery-model");
    model.extra.binding.set_transport(profile);
    pl_model::runtime::new_with_account_id(
        "fixture",
        pl_model::protocol::providers::openai::endpoint(Some(fixture.base_url())),
        model,
    )
    .unwrap()
}

fn temporary_error() -> serde_json::Value {
    json!({"type":"error","error":{"code":"server_error","message":"temporary failure","retry_after_ms":1}})
}

/// An unfinished preview, without the independent member admission in `interrupted_text`.
fn unfinished_text_prefix(text: &str) -> Vec<serde_json::Value> {
    vec![
        json!({"type":"response.created","response":{"id":"interrupted","model":"recovery-model"}}),
        json!({"type":"response.output_item.added","item":{"id":"message-1","type":"message","role":"assistant","content":[]}}),
        json!({"type":"response.output_text.delta","item_id":"message-1","delta":text}),
    ]
}

#[tokio::test]
async fn completed_presentation_item_does_not_prevent_safe_recovery() {
    for (protocol, profile) in [
        (
            Protocol::ResponsesHttp,
            ModelTransportProfile::responses_http(),
        ),
        (
            Protocol::ResponsesWebSocket,
            ModelTransportProfile::responses_websocket(),
        ),
    ] {
        for (terminal, expected_message) in [
            (temporary_error(), "temporary failure"),
            (
                json!({"type":"error","error":{"code":"upstream_error","message":"Upstream request failed"}}),
                "Upstream request failed",
            ),
            (
                json!({"type":"error","code":"upstream_error","message":"Upstream request failed"}),
                "Upstream request failed",
            ),
            (
                json!({"type":"response.failed","response":{"error":{"code":"upstream_error","message":"Upstream request failed"}}}),
                "Upstream request failed",
            ),
            (
                json!({"type":"response.failed","response":{"status":"failed","status_code":"503","error":{"code":"unrecognized_failure","message":"status code failure"}}}),
                "status code failure",
            ),
        ] {
            let reply = |events| match protocol {
                Protocol::ResponsesHttp => Reply::Sse(events),
                _ => Reply::WebSocket(events),
            };
            let mut interrupted =
                responses_text("discarded attempt", "interrupted", "recovery-model");
            interrupted.pop();
            interrupted.push(terminal);
            let fixture = FixtureServer::start(vec![
                Step::prompt(protocol, "recover", 0, reply(interrupted)),
                Step::prompt(
                    protocol,
                    "recover",
                    1,
                    reply(responses_text(
                        "successful attempt",
                        "recovered",
                        "recovery-model",
                    )),
                ),
            ])
            .await
            .unwrap();
            let session = ModelFactory::new(pl_model::runtime::ThreadModel::new(
                runtime_with_profile(&fixture, profile.clone()),
                None,
            ))
            .open_session()
            .await
            .unwrap();
            let thread = crate::support::start("recovery-thread".into(), session)
                .await
                .unwrap();
            let result = thread.run_turn(turn("recover", "recover-turn", 1)).await;
            let effects = thread.effects().await.unwrap();
            thread.close().await.unwrap();
            assert_eq!(result.unwrap().model_steps, 1);
            let output = effects
                .iter()
                .find_map(
                    |effect| match effect.attempt.as_ref().map(|attempt| &attempt.outcome) {
                        Some(any_agent::thread::AttemptOutcome::Committed(output)) => Some(output),
                        _ => None,
                    },
                )
                .unwrap();
            let response = pl_model::runtime::model_response_receipt(output)
                .unwrap()
                .unwrap()
                .response;
            let admitted = effects
                .iter()
                .flat_map(|effect| effect.model_members.iter())
                .collect::<Vec<_>>();
            assert_eq!(admitted.len(), 2);
            for (generation, member) in admitted.iter().enumerate() {
                assert_eq!(member.generation, generation as u32);
                let receipt = pl_model::runtime::model_member_receipt(member).unwrap();
                assert_eq!(
                    receipt.state,
                    pl_model::runtime::ModelMemberState::Completed
                );
                assert_eq!(
                    receipt.item.parts[0].text,
                    if generation == 0 {
                        "discarded attempt"
                    } else {
                        "successful attempt"
                    }
                );
            }
            assert_eq!(response.content.as_deref(), Some("successful attempt"));
            let replay = serde_json::to_string(response.replay.as_ref().unwrap()).unwrap();
            assert!(replay.contains("successful attempt"));
            assert!(!replay.contains("discarded attempt"));
            assert_eq!(response.orchestration.transport_attempts, 2);
            assert_eq!(response.observation.generation, 1);
            assert_eq!(response.observation.failed.len(), 1);
            let discarded = &response.observation.failed[0];
            assert_eq!(discarded.generation, 0);
            assert!(
                discarded.message.contains(expected_message),
                "the provider failure is decoded instead of treated as EOF"
            );
            assert_eq!(
                discarded
                    .parts
                    .iter()
                    .map(|part| part.text())
                    .collect::<String>(),
                "discarded attempt"
            );
            assert_eq!(
                response.observation.recovery.as_ref().unwrap().phase,
                any_agent::model::ModelRecoveryPhase::Recovered
            );
            let persisted: pl_model::completion::CompletionResponse =
                serde_json::from_str(&serde_json::to_string(&response).unwrap()).unwrap();
            assert_eq!(
                persisted.observation.failed[0]
                    .parts
                    .iter()
                    .map(|part| part.text())
                    .collect::<String>(),
                "discarded attempt"
            );
            let records = fixture.finish().await.unwrap();
            assert_eq!(records.len(), 2);
            assert_eq!(
                records[1].body["previous_response_id"],
                serde_json::Value::Null
            );
            assert_eq!(records[0].body["input"], records[1].body["input"]);
        }
    }
}

async fn billed_retry_fixture() -> FixtureServer {
    let mut success = responses_text("recovered", "after-billed", "recovery-model");
    success.last_mut().unwrap()["response"]["usage"] =
        json!({"input_tokens":5,"output_tokens":3,"total_tokens":8});
    FixtureServer::start(vec![
        Step::prompt(
            Protocol::ResponsesWebSocket,
            "billed retry",
            0,
            Reply::WebSocket(vec![
                json!({"type":"response.created","response":{"id":"billed","model":"recovery-model"}}),
                json!({"type":"response.failed","response":{"id":"billed","model":"reported-model","usage":{"input_tokens":11,"output_tokens":3,"total_tokens":14},"error":{"code":"upstream_error","message":"billed failure","retry_after_ms":1}}}),
            ]),
        ),
        Step::prompt(
            Protocol::ResponsesWebSocket,
            "billed retry",
            1,
            Reply::WebSocket(success),
        ),
    ])
    .await
    .unwrap()
}

#[tokio::test]
async fn native_websocket_retry_publishes_two_attempts_for_one_domain_request() {
    use any_agent::thread::AttemptOutcome;

    let fixture = billed_retry_fixture().await;
    let thread = thread(&fixture).await;
    let mut domain = thread.subscribe_events();
    let mut live_signal = thread.subscribe_api_live_signal().unwrap();
    live_signal.mark_current();
    let outcome = thread
        .run_turn(turn("billed retry", "billed", 1))
        .await
        .unwrap();
    assert_eq!(outcome.model_steps, 1);

    // Foreground ApiLiveCut must have observed transitions and cleared synchronously on turn end.
    assert!(live_signal.changed().await.is_ok());
    let final_cut = thread.api_live_cut();
    assert_eq!(final_cut.runtime_epoch, thread.observation_epoch());
    assert!(final_cut.revision > 0);
    assert!(final_cut.sample.is_none());

    let mut saw_commit_signal = false;
    while let Ok(batch) = domain.receiver.try_recv() {
        if batch.commit_updated || batch.is_resync_required() {
            saw_commit_signal = true;
        }
    }
    assert!(
        saw_commit_signal,
        "domain stream must signal commit_updated or resync_required"
    );

    let effects = thread.effects().await.unwrap();
    let commits: Vec<_> = effects
        .iter()
        .filter_map(|commit| {
            let attempt = commit.attempt.as_ref()?;
            let AttemptOutcome::Committed(output) = &attempt.outcome else {
                return None;
            };
            Some(
                pl_model::runtime::model_response_receipt(output)
                    .unwrap()
                    .unwrap(),
            )
        })
        .collect();
    assert_eq!(commits.len(), 1);
    assert_eq!(commits[0].response.content.as_deref(), Some("recovered"));
    assert_eq!(commits[0].response.accounting.usage.total_tokens, Some(8));
    assert_eq!(commits[0].response.orchestration.transport_attempts, 2);
    assert_eq!(commits[0].response.observation.failed.len(), 1);

    let mut summary = thread.snapshot().usage_summary.clone();
    assert_eq!(summary.totals.inference_count, 2);
    assert_eq!(summary.totals.prompt_tokens, 16);
    assert_eq!(summary.totals.completion_tokens, 6);
    assert_eq!(summary.totals.total_tokens, 22);
    assert_eq!(summary.context.tokens, 8);
    assert_eq!(
        summary.context.latest_call.as_ref().unwrap().source.call_id,
        "billed:0"
    );
    let failed = summary
        .diagnostics
        .recent_gaps
        .iter()
        .find(|entry| entry.source.outcome == any_agent::usage::UsageOutcome::Failed)
        .unwrap();
    assert_eq!(
        failed.source.call_id,
        pl_model::runtime::model_sub_attempt_id("billed:0", 0)
    );
    assert_eq!(failed.usage.total_tokens, Some(14));
    let state = thread.export_state().await.unwrap();
    let state =
        any_agent::AgentState::from_json(&serde_json::to_vec(&state).unwrap(), state.id()).unwrap();
    thread.close().await.unwrap();
    let restored = any_agent::Agent::restore_without_model(state).unwrap();
    summary.applied_sequence = 0;
    assert_eq!(restored.host().snapshot().usage_summary, summary);
    restored.close().await.unwrap();
    assert_eq!(fixture.finish().await.unwrap().len(), 2);
}

async fn thread(fixture: &FixtureServer) -> AgentHost {
    let session = ModelFactory::new(pl_model::runtime::ThreadModel::new(runtime(fixture), None))
        .open_session()
        .await
        .unwrap();
    crate::support::start("recovery-thread".into(), session)
        .await
        .unwrap()
}

fn turn(prompt: &str, id: &str, steps: u32) -> TurnInput {
    TurnInput {
        turn_id: id.into(),
        attempt_prefix: id.into(),
        content: vec![ContextContent::Text {
            text: Arc::from(prompt),
        }],
        max_model_steps: ModelStepLimit::Limited(steps.try_into().unwrap()),
        cancellation: CancellationToken::new(),
    }
}

#[tokio::test]
async fn commentary_ends_while_opaque_reasoning_continues_on_the_same_connection() {
    let reached = CancellationToken::new();
    let release = CancellationToken::new();
    let message = json!({"type":"message","id":"progress","role":"assistant","phase":"commentary",
        "status":"completed","content":[{"type":"output_text","text":"checking"}]});
    let mut actions = vec![
        WebSocketAction::Event(
            json!({"type":"response.created","response":{"id":"ongoing","model":"recovery-model"}}),
        ),
        WebSocketAction::Event(json!({"type":"response.output_item.added","output_index":0,
            "item":{"id":"progress","type":"message","role":"assistant","phase":"commentary","content":[]}})),
        WebSocketAction::Event(
            json!({"type":"response.output_text.delta","item_id":"progress",
            "output_index":0,"content_index":0,"delta":"checking"}),
        ),
        WebSocketAction::Event(
            json!({"type":"response.output_item.done","output_index":0,"item":message}),
        ),
    ];
    let mut output = vec![message];
    for index in 1..=3 {
        let item = json!({"type":"reasoning","id":format!("hidden-{index}"),"summary":[],
            "content":[], "encrypted_content":format!("opaque-{index}")});
        actions.push(WebSocketAction::Event(
            json!({"type":"response.output_item.done",
            "output_index":index,"item":item}),
        ));
        output.push(item);
    }
    actions.push(WebSocketAction::Barrier {
        reached: reached.clone(),
        release: release.clone(),
    });
    actions.push(WebSocketAction::Event(json!({"type":"response.completed",
        "response":{"id":"ongoing","model":"recovery-model","output":output}})));
    let fixture = FixtureServer::start(vec![Step::prompt(
        Protocol::ResponsesWebSocket,
        "progress",
        0,
        Reply::WebSocketScript(actions),
    )])
    .await
    .unwrap();
    let thread = thread(&fixture).await;
    let mut subscription = thread.subscribe();
    let running = tokio::spawn({
        let thread = thread.clone();
        async move { thread.run_turn(turn("progress", "progress-turn", 1)).await }
    });
    let (progress, effects) = tokio::time::timeout(Duration::from_secs(10), async {
        reached.cancelled().await;
        loop {
            let snapshot = subscription.next().await.unwrap();
            let effects = thread.effects().await.unwrap();
            if let Some(active) = &snapshot.model_progress
                && active.progress.parts().iter().any(|part| part.has_ended())
                && effects
                    .iter()
                    .any(|effect| !effect.model_members.is_empty())
            {
                break (active.progress.clone(), effects);
            }
        }
    })
    .await
    .unwrap();
    release.cancel();
    let result = tokio::time::timeout(Duration::from_secs(10), running)
        .await
        .unwrap()
        .unwrap();
    thread.close().await.unwrap();
    assert_eq!(fixture.finish().await.unwrap().len(), 1);
    assert_eq!(result.unwrap().model_steps, 1);
    assert_eq!(progress.streaming_parts().count(), 0);
    assert_eq!(progress.parts().len(), 1);
    assert_eq!(progress.parts()[0].text(), "checking");
    assert_eq!(
        effects
            .iter()
            .map(|effect| effect.model_members.len())
            .sum::<usize>(),
        1
    );
}

#[tokio::test]
async fn websocket_burst_after_reliable_member_completes_without_replay() {
    let reached = CancellationToken::new();
    let release = CancellationToken::new();
    let chunks = (0..96)
        .map(|i| format!("正文片段-{i:02}；"))
        .collect::<Vec<_>>();
    let expected = chunks.concat();
    let chunks = chunks.iter().map(String::as_str).collect::<Vec<_>>();
    let frames = pl_provider_fixture::responses_reasoning_text(
        &["already admitted reasoning"],
        &chunks,
        "burst-response",
        "recovery-model",
    );
    let mut actions = frames[..4]
        .iter()
        .cloned()
        .map(WebSocketAction::Event)
        .collect::<Vec<_>>();
    actions.push(WebSocketAction::Barrier {
        reached: reached.clone(),
        release: release.clone(),
    });
    actions.extend(frames[4..].iter().cloned().map(WebSocketAction::Event));
    let fixture = FixtureServer::start(vec![Step::prompt(
        Protocol::ResponsesWebSocket,
        "burst after reasoning",
        0,
        Reply::WebSocketScript(actions),
    )])
    .await
    .unwrap();
    let thread = thread(&fixture).await;
    let mut subscription = thread.subscribe();
    let running = tokio::spawn({
        let thread = thread.clone();
        async move {
            thread
                .run_turn(turn("burst after reasoning", "burst-turn", 1))
                .await
        }
    });
    tokio::time::timeout(Duration::from_secs(10), async {
        reached.cancelled().await;
        loop {
            let effects = thread.effects().await.unwrap();
            if effects
                .iter()
                .map(|effect| effect.model_members.len())
                .sum::<usize>()
                == 1
            {
                break;
            }
            subscription.next().await.unwrap();
        }
    })
    .await
    .expect("Core admitted reasoning while the provider was held before its burst");
    // The original owner is running and replies to admissions. There is no SQLite,
    // GUI, slow observer or consumer gate that could account for a stalled stream.
    release.cancel();
    let result = tokio::time::timeout(Duration::from_secs(10), running)
        .await
        .unwrap()
        .unwrap();
    let effects = thread.effects().await.unwrap();
    thread.close().await.unwrap();
    let records = fixture.finish().await.unwrap();
    result.expect("a healthy burst must finish without discarding a reliable member");
    assert_eq!(records.len(), 1, "no retry, reconnect or HTTP fallback");
    assert!(records[0].accepted);
    let output = effects
        .iter()
        .find_map(
            |effect| match effect.attempt.as_ref().map(|attempt| &attempt.outcome) {
                Some(any_agent::thread::AttemptOutcome::Committed(output)) => Some(output),
                _ => None,
            },
        )
        .expect("committed original attempt");
    let receipt = pl_model::runtime::model_response_receipt(output)
        .unwrap()
        .unwrap();
    assert_eq!(receipt.response.content.as_deref(), Some(expected.as_str()));
    assert_eq!(receipt.response.orchestration.transport_attempts, 1);
    assert_eq!(receipt.response.observation.generation, 0);
    assert!(receipt.response.observation.failed.is_empty());
    assert_eq!(
        effects
            .iter()
            .map(|effect| effect.model_members.len())
            .sum::<usize>(),
        2
    );
}

#[tokio::test]
async fn thread_slow_observer_and_final_receipt_keep_failed_generation_without_polluting_input() {
    let mut events = unfinished_text_prefix("discarded secret fragment");
    events.push(temporary_error());
    let fixture = FixtureServer::start(vec![
        Step::prompt(
            Protocol::ResponsesWebSocket,
            "thread recover",
            0,
            Reply::WebSocket(events),
        ),
        Step::prompt(
            Protocol::ResponsesWebSocket,
            "thread recover",
            1,
            Reply::WebSocket(responses_text("canonical answer", "ok", "recovery-model")),
        ),
        Step::prompt(
            Protocol::ResponsesWebSocket,
            "followup",
            2,
            Reply::WebSocket(responses_text("next answer", "next", "recovery-model")),
        ),
    ])
    .await
    .unwrap();
    let thread = thread(&fixture).await;
    // Deliberately do not consume progress frames: final receipt is authoritative even when watch
    // has coalesced the complete failure/retry/success sequence away from a slow subscriber.
    let result = thread
        .run_turn(turn("thread recover", "first-turn", 1))
        .await
        .unwrap();
    assert_eq!(result.model_steps, 1);
    let effects = thread.effects().await.unwrap();
    assert_eq!(
        effects
            .iter()
            .filter(|effect| matches!(
                effect.attempt.as_ref().map(|attempt| &attempt.outcome),
                Some(any_agent::thread::AttemptOutcome::Running)
            ))
            .count(),
        1
    );
    let output = effects
        .iter()
        .find_map(
            |effect| match effect.attempt.as_ref().map(|attempt| &attempt.outcome) {
                Some(any_agent::thread::AttemptOutcome::Committed(output)) => Some(output),
                _ => None,
            },
        )
        .unwrap();
    let receipt = pl_model::runtime::model_response_receipt(output)
        .unwrap()
        .unwrap();
    assert_eq!(receipt.response.observation.generation, 1);
    assert_eq!(
        receipt.response.observation.failed[0]
            .parts
            .iter()
            .map(|part| part.text())
            .collect::<String>(),
        "discarded secret fragment"
    );
    assert_eq!(
        receipt
            .response
            .observation
            .recovery
            .as_ref()
            .unwrap()
            .phase,
        ModelRecoveryPhase::Recovered
    );
    thread
        .run_turn(turn("followup", "second-turn", 1))
        .await
        .unwrap();
    thread.close().await.unwrap();
    let records = fixture.finish().await.unwrap();
    assert_eq!(records.len(), 3);
    assert!(
        !records[2]
            .body
            .to_string()
            .contains("discarded secret fragment")
    );
    // The failed observation is not in history; healthy continuation may send only the new input.
    assert_eq!(records[2].body["previous_response_id"], "ok");
}

#[tokio::test]
async fn thread_http_fallback_survives_physical_reset_after_failed_turn() {
    let fixture = FixtureServer::start(vec![
        Step::prompt(
            Protocol::ResponsesWebSocket,
            "failed turn",
            0,
            Reply::WebSocketScript(vec![WebSocketAction::Disconnect]),
        ),
        Step::prompt(
            Protocol::ResponsesWebSocket,
            "failed turn",
            1,
            Reply::WebSocketScript(vec![WebSocketAction::Disconnect]),
        ),
        Step::prompt(
            Protocol::ResponsesHttp,
            "failed turn",
            2,
            Reply::HttpError {
                status: 400,
                code: "invalid_request_error".into(),
                message: "cannot recover this request".into(),
            },
        ),
        Step::prompt(
            Protocol::ResponsesHttp,
            "next turn",
            3,
            Reply::Sse(responses_text("resumed", "resumed", "recovery-model")),
        ),
    ])
    .await
    .unwrap();
    let thread = thread(&fixture).await;
    assert!(
        thread
            .run_turn(turn("failed turn", "failed-turn", 1))
            .await
            .is_err()
    );
    thread
        .run_turn(turn("next turn", "next-turn", 1))
        .await
        .unwrap();
    thread.close().await.unwrap();
    assert_eq!(
        fixture
            .finish()
            .await
            .unwrap()
            .iter()
            .map(|record| record.method.as_str())
            .collect::<Vec<_>>(),
        ["WS", "WS", "POST", "POST"]
    );
}

#[derive(Debug)]
struct RecordingLookup {
    calls: Arc<Mutex<Vec<(String, String)>>>,
    definition: ToolDefinition,
}

impl Tool for RecordingLookup {
    type Input = OpaquePayload;
    type Context = CallContext;
    type Output = ToolOutput;
    type Error = ToolError;

    fn definition(&self) -> &ToolDefinition {
        &self.definition
    }

    async fn execute(
        &self,
        input: OpaquePayload,
        context: CallContext,
    ) -> Result<ToolOutput, ToolError> {
        self.calls
            .lock()
            .unwrap()
            .push((context.call_id, input.content().to_owned()));
        Ok(ToolOutput::text(input.content().to_owned()))
    }
}

fn tool_events(call_id: &str, argument: &str) -> Vec<serde_json::Value> {
    pl_provider_fixture::responses_tool_calls(
        "tool-response",
        "recovery-model",
        &[pl_provider_fixture::RealtimeToolCall {
            item_id: "same-tool-item",
            call_id,
            name: "run_code",
            arguments: json!({"term":argument}).to_string(),
        }],
    )
}

#[tokio::test]
async fn retry_never_executes_discarded_tool_call_or_reexecutes_preceding_result() {
    let previous = r#"{"term":"preceding argument"}"#;
    let successful = r#"{"term":"successful argument"}"#;
    let mut interrupted = tool_events("second-call", "discarded argument");
    interrupted.pop();
    interrupted.push(
        json!({"type":"response.output_item.done","output_index":1,"item":{
            "id":"reasoning-before-reconnect","type":"reasoning",
            "summary":[{"type":"summary_text","text":"reasoning already admitted"}]
        }}),
    );
    let mut actions = interrupted
        .into_iter()
        .map(WebSocketAction::Event)
        .collect::<Vec<_>>();
    actions.push(WebSocketAction::Disconnect);
    let fixture = FixtureServer::start(vec![
        Step::prompt(
            Protocol::ResponsesWebSocket,
            "tools",
            0,
            Reply::WebSocket(tool_events("first-call", "preceding argument")),
        ),
        super::program_completion_step(
            Protocol::ResponsesWebSocket,
            previous,
            1,
            Reply::WebSocketScript(actions),
        ),
        super::program_completion_step(
            Protocol::ResponsesWebSocket,
            previous,
            2,
            Reply::WebSocket(tool_events("second-call", "successful argument")),
        ),
        super::program_completion_step(
            Protocol::ResponsesWebSocket,
            successful,
            3,
            Reply::WebSocket(responses_text("tools finished", "final", "recovery-model")),
        ),
    ])
    .await
    .unwrap();
    let thread = thread(&fixture).await;
    let calls = Arc::new(Mutex::new(Vec::new()));
    let definition = ToolDefinition::json(
        "run_code",
        "Lookup",
        json!({"type":"object","properties":{"term":{"type":"string"}}}),
    )
    .unwrap();
    thread
        .register_tools(crate::native_program::controls(vec![
            any_agent::control::register_run_code(
                Registration::prepare("run_code".into(), definition.clone(), false)
                    .unwrap()
                    .attach(ToolHandle::new(RecordingLookup {
                        calls: calls.clone(),
                        definition,
                    })),
                |_| {
                    Ok(any_agent::control::ProgramTiming {
                        wake: Default::default(),
                        timeout: None,
                    })
                },
            )
            .unwrap(),
        ]))
        .await
        .unwrap();
    let completed = thread
        .run_turn(turn("tools", "tools-turn", 3))
        .await
        .unwrap_or_else(|error| panic!("{error}; trace: {:?}", fixture.recorded()));
    assert_eq!(completed.model_steps, 3);
    let calls = calls.lock().unwrap().clone();
    assert_eq!(calls.len(), 2);
    let accepted_calls = thread
        .snapshot()
        .context
        .records
        .iter()
        .flat_map(|record| record.tool_calls.iter().map(|call| call.call_id.clone()))
        .collect::<Vec<_>>();
    assert_eq!(
        calls.iter().map(|call| call.0.clone()).collect::<Vec<_>>(),
        accepted_calls
    );
    assert!(calls[1].1.contains("successful argument"));
    assert!(
        !calls
            .iter()
            .any(|(_, input)| input.contains("discarded argument"))
    );
    thread.close().await.unwrap();
    let records = fixture.finish().await.unwrap();
    assert_eq!(records.len(), 4);
    super::assert_program_completion(&records[1].body, "first-call", previous);
    super::assert_program_completion(&records[2].body, "first-call", previous);
    super::assert_program_completion(&records[3].body, "second-call", successful);
    assert_eq!(records[1].body["previous_response_id"], "tool-response");
    assert!(records[2].body.get("previous_response_id").is_none());
    // Healthy continuation sends only the new tool result. Recovery must instead
    // send its full frozen prefix, including the preceding native call unchanged.
    let prior_call = tool_events("first-call", "preceding argument")
        .into_iter()
        .find(|event| event["type"] == "response.output_item.done")
        .unwrap()["item"]
        .clone();
    let mut frozen = records[0].body["input"].as_array().unwrap().clone();
    frozen.push(prior_call);
    frozen.extend(records[1].body["input"].as_array().unwrap().iter().cloned());
    assert_eq!(records[2].body["input"], json!(frozen));
    assert!(!records[3].body.to_string().contains("discarded argument"));
}

#[tokio::test]
async fn controlled_websocket_idle_is_300_seconds_and_ping_does_not_extend_it() {
    let reached = CancellationToken::new();
    let release = CancellationToken::new();
    let mut actions = unfinished_text_prefix("idle fragment")
        .into_iter()
        .map(WebSocketAction::Event)
        .collect::<Vec<_>>();
    actions.push(WebSocketAction::Barrier {
        reached: reached.clone(),
        release: release.clone(),
    });
    actions.push(WebSocketAction::Ping);
    actions.push(WebSocketAction::Barrier {
        reached: CancellationToken::new(),
        release: CancellationToken::new(),
    });
    let fixture = FixtureServer::start(vec![
        Step::prompt(
            Protocol::ResponsesWebSocket,
            "idle",
            0,
            Reply::WebSocketScript(actions),
        ),
        Step::prompt(
            Protocol::ResponsesWebSocket,
            "idle",
            1,
            Reply::WebSocket(responses_text(
                "recovered after idle",
                "recovered",
                "recovery-model",
            )),
        ),
    ])
    .await
    .unwrap();
    let thread = thread(&fixture).await;
    let mut subscription = thread.subscribe();
    let invocation = thread.run_turn(turn("idle", "idle-turn", 1));
    tokio::pin!(invocation);
    tokio::time::timeout(Duration::from_secs(10), async {
        loop {
            tokio::select! {
                _ = &mut invocation => panic!("idle request ended too early"),
                snapshot = subscription.next() => {
                    if snapshot.unwrap().model_progress.as_ref().is_some_and(|active| !active.progress.parts().is_empty()) { break; }
                }
            }
        }
    }).await.unwrap();
    reached.cancelled().await;
    tokio::time::pause();
    tokio::time::advance(Duration::from_secs(180)).await;
    assert_eq!(
        fixture.recorded().len(),
        1,
        "HTTP's shorter collector deadline must not terminate WS"
    );
    release.cancel();
    tokio::time::advance(Duration::from_secs(119)).await;
    assert_eq!(fixture.recorded().len(), 1);
    tokio::time::advance(Duration::from_secs(1)).await;
    // Resume real time for loopback I/O. The response deadline itself was exercised virtually.
    tokio::time::resume();
    let completed = tokio::time::timeout(Duration::from_secs(5), invocation)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(completed.model_steps, 1);
    thread.close().await.unwrap();
    assert_eq!(fixture.finish().await.unwrap().len(), 2);
}

#[tokio::test]
async fn completed_or_partial_reasoning_is_display_only_when_a_safe_retry_succeeds() {
    for completed in [false, true] {
        let reached = CancellationToken::new();
        let release = CancellationToken::new();
        let mut events = vec![
            json!({"type":"response.created","response":{"id":"reasoning-failed","model":"recovery-model"}}),
            json!({"type":"response.output_item.added","output_index":0,"item":{"id":"reasoning-item","type":"reasoning","summary":[]}}),
            json!({"type":"response.reasoning_summary_text.delta","item_id":"reasoning-item","output_index":0,"summary_index":0,"delta":"abandoned reasoning"}),
        ];
        if completed {
            events.push(json!({"type":"response.output_item.done","output_index":0,"item":{"id":"reasoning-item","type":"reasoning","summary":[{"type":"summary_text","text":"abandoned reasoning"}]}}));
        }
        let mut actions = events
            .into_iter()
            .map(WebSocketAction::Event)
            .collect::<Vec<_>>();
        actions.push(WebSocketAction::Barrier {
            reached: reached.clone(),
            release: release.clone(),
        });
        if completed {
            actions.push(WebSocketAction::Event(json!({
                "type":"error","status":400,"error":{
                    "code":"websocket_connection_limit_reached",
                    "message":"Responses websocket connection limit reached (60 minutes). Create a new websocket connection to continue."
                }
            })));
        } else {
            actions.push(WebSocketAction::Disconnect);
        }
        let fixture = FixtureServer::start(vec![
            Step::prompt(
                Protocol::ResponsesWebSocket,
                "reasoning",
                0,
                Reply::WebSocketScript(actions),
            ),
            Step::prompt(
                Protocol::ResponsesWebSocket,
                "reasoning",
                1,
                Reply::WebSocket(responses_text(
                    "successful answer",
                    "successful",
                    "recovery-model",
                )),
            ),
        ])
        .await
        .unwrap();
        let thread = thread(&fixture).await;
        let mut subscription = thread.subscribe();
        let running = tokio::spawn({
            let thread = thread.clone();
            async move {
                thread
                    .run_turn(turn("reasoning", "reasoning-turn", 1))
                    .await
            }
        });
        tokio::time::timeout(Duration::from_secs(10), async {
            reached.cancelled().await;
            while completed
                && !thread.effects().await.unwrap().iter().any(|effect| {
                    effect
                        .model_members
                        .iter()
                        .any(|member| member.generation == 0)
                })
            {
                subscription.next().await.unwrap();
            }
        })
        .await
        .expect("the real Thread must admit the complete member before connection expiry");
        release.cancel();
        let result = tokio::time::timeout(Duration::from_secs(10), running)
            .await
            .unwrap()
            .unwrap();
        let effects = thread.effects().await.unwrap();
        thread.close().await.unwrap();
        let records = fixture.finish().await;
        assert_eq!(
            result
                .expect("ordinary content must not prevent reconnect")
                .model_steps,
            1
        );
        let output = effects
            .iter()
            .find_map(
                |effect| match effect.attempt.as_ref().map(|attempt| &attempt.outcome) {
                    Some(any_agent::thread::AttemptOutcome::Committed(output)) => Some(output),
                    _ => None,
                },
            )
            .unwrap();
        let response = pl_model::runtime::model_response_receipt(output)
            .unwrap()
            .unwrap()
            .response;
        assert_eq!(response.content.as_deref(), Some("successful answer"));
        assert!(
            response
                .reasoning_content
                .as_ref()
                .is_none_or(String::is_empty)
        );
        assert_eq!(response.orchestration.transport_attempts, 2);
        assert_eq!(response.observation.generation, 1);
        assert_eq!(response.observation.failed.len(), 1);
        let connections = effects
            .iter()
            .flat_map(|effect| effect.model_connection_events.iter())
            .collect::<Vec<_>>();
        assert_eq!(connections.len(), 2, "completed={completed}");
        assert_eq!(
            connections[0].kind,
            any_agent::model::ModelConnectionEventKind::Disconnected
        );
        assert_eq!(
            connections[1].kind,
            any_agent::model::ModelConnectionEventKind::Reconnected
        );
        assert_eq!(
            response.observation.failed[0]
                .parts
                .iter()
                .map(|part| part.text())
                .collect::<String>(),
            "abandoned reasoning"
        );
        if completed {
            let receipt: pl_model::runtime::ModelSubAttemptReceipt =
                serde_json::from_str(response.settlements[0].content()).unwrap();
            assert_eq!(
                receipt.provider_failure.unwrap().code.as_deref(),
                Some("websocket_connection_limit_reached")
            );
        }
        let admitted = effects
            .iter()
            .flat_map(|effect| effect.model_members.iter())
            .filter(|member| member.generation == 0)
            .collect::<Vec<_>>();
        assert_eq!(admitted.len(), usize::from(completed));
        if let Some(member) = admitted.first() {
            let receipt = pl_model::runtime::model_member_receipt(member).unwrap();
            assert_eq!(
                receipt.state,
                pl_model::runtime::ModelMemberState::Completed
            );
            assert_eq!(receipt.item.parts[0].text, "abandoned reasoning");
        }
        let records = records.unwrap();
        assert_eq!(records.len(), 2);
        assert!(records.iter().all(|record| record.accepted));
        assert!(records[1].body.get("previous_response_id").is_none());
        assert_eq!(records[0].body["input"], records[1].body["input"]);
    }
}

#[tokio::test]
async fn cancellation_during_read_or_backoff_keeps_receipt_and_next_turn_uses_fresh_connection() {
    for backoff in [false, true] {
        let mut actions = unfinished_text_prefix("cancelled fragment")
            .into_iter()
            .map(WebSocketAction::Event)
            .collect::<Vec<_>>();
        if backoff {
            actions.push(WebSocketAction::Event(json!({"type":"error","error":{"code":"server_error","message":"wait before retry","retry_after_ms":30000}})));
        } else {
            actions.push(WebSocketAction::Barrier {
                reached: CancellationToken::new(),
                release: CancellationToken::new(),
            });
        }
        let fixture = FixtureServer::start(vec![
            Step::prompt(
                Protocol::ResponsesWebSocket,
                "cancel",
                0,
                Reply::WebSocketScript(actions),
            ),
            Step::prompt(
                Protocol::ResponsesWebSocket,
                "after cancel",
                1,
                Reply::WebSocket(responses_text("next turn works", "next", "recovery-model")),
            ),
        ])
        .await
        .unwrap();
        let thread = thread(&fixture).await;
        let mut subscription = thread.subscribe();
        let input = turn("cancel", "cancel-turn", 1);
        let token = input.cancellation.clone();
        let mut runner = tokio::spawn({
            let thread = thread.clone();
            async move { thread.run_turn(input).await }
        });
        tokio::time::timeout(Duration::from_secs(10), async {
            loop {
                let snapshot = tokio::select! {
                    result = &mut runner => {
                        panic!("invocation ended before cancellation stage (backoff={backoff}): {result:?}");
                    }
                    snapshot = subscription.next() => snapshot.unwrap(),
                };
                if snapshot.model_progress.as_ref().is_some_and(|active| {
                    if backoff {
                        active
                            .progress
                            .observation()
                            .recovery
                            .as_ref()
                            .is_some_and(|recovery| recovery.phase == ModelRecoveryPhase::Waiting)
                    } else {
                        !active.progress.parts().is_empty()
                    }
                }) {
                    break;
                }
            }
        })
        .await
        .unwrap();
        token.cancel();
        let result = tokio::time::timeout(Duration::from_secs(5), runner)
            .await
            .unwrap()
            .unwrap();
        assert!(matches!(
            result,
            Err(any_agent::thread::ThreadError::Cancelled)
        ));
        assert_eq!(
            fixture.recorded().len(),
            1,
            "cancellation must not send a retry"
        );
        let effects = thread.effects().await.unwrap();
        let error = effects
            .iter()
            .find_map(
                |effect| match effect.attempt.as_ref().map(|attempt| &attempt.outcome) {
                    Some(any_agent::thread::AttemptOutcome::Cancelled { result: Err(error) }) => {
                        Some(error)
                    }
                    _ => None,
                },
            )
            .unwrap();
        let receipt = pl_model::runtime::model_failure_receipt(error)
            .unwrap()
            .unwrap();
        let timing = receipt.timing.expect("cancelled transport timing retained");
        assert_eq!(
            timing.first_output_source,
            pl_protocol::FirstOutputSource::Incremental
        );
        assert_eq!(
            timing.ttft_millis.unwrap() + timing.decode_millis.unwrap(),
            timing.response_millis
        );
        let progress = receipt.partial_progress.unwrap();
        if backoff {
            assert!(
                receipt.presentation_items.is_empty(),
                "retired provider parts must exist only in the failed generation, not also in the unsent current generation"
            );
            assert!(progress.parts().is_empty());
            assert_eq!(
                progress.observation().recovery.as_ref().unwrap().phase,
                ModelRecoveryPhase::Cancelled
            );
            assert_eq!(
                progress.observation().failed[0]
                    .parts
                    .iter()
                    .map(|part| part.text())
                    .collect::<String>(),
                "cancelled fragment"
            );
        } else {
            assert_eq!(
                progress
                    .parts()
                    .iter()
                    .map(|part| part.text())
                    .collect::<String>(),
                "cancelled fragment"
            );
        }
        thread
            .run_turn(turn("after cancel", "next-turn", 1))
            .await
            .unwrap();
        tokio::time::timeout(Duration::from_secs(5), thread.close())
            .await
            .unwrap()
            .unwrap();
        let records = fixture.finish().await.unwrap();
        assert_eq!(records.len(), 2);
        assert!(records[1].body.get("previous_response_id").is_none());
        assert!(!records[1].body.to_string().contains("cancelled fragment"));
    }
}

#[tokio::test]
async fn request_token_cancels_websocket_first_content_and_backoff_and_isolates_late_frames() {
    use super::http_lifecycle::cancellable_request;
    use any_agent::model::{ModelFailureKind, ModelStreamSender};
    use std::{future::Future, task::Poll};

    for backoff in [false, true] {
        let reached = CancellationToken::new();
        let release = CancellationToken::new();
        let next_reached = CancellationToken::new();
        let next_release = CancellationToken::new();
        let mut old_events = responses_text("obsolete WS answer", "obsolete-ws", "recovery-model");
        let mut actions = vec![WebSocketAction::Event(old_events.remove(0))];
        if backoff {
            actions.push(WebSocketAction::Event(json!({
                "type":"error",
                "error":{"code":"server_error","message":"wait before retry","retry_after_ms":30000}
            })));
        } else {
            actions.push(WebSocketAction::Barrier {
                reached: reached.clone(),
                release: release.clone(),
            });
            // The old server response is withheld until the next request is on the wire.
            // Closing the cancelled connection is valid isolation; reusing it must never
            // let these delayed frames or their response ID become the next response.
            actions.extend(old_events.into_iter().map(WebSocketAction::Event));
        }
        let mut next_actions = vec![WebSocketAction::Barrier {
            reached: next_reached.clone(),
            release: next_release.clone(),
        }];
        next_actions.extend(
            responses_text("fresh WS answer", "fresh-ws", "recovery-model")
                .into_iter()
                .map(WebSocketAction::Event),
        );
        let fixture = FixtureServer::start(vec![
            Step::prompt(
                Protocol::ResponsesWebSocket,
                "original request",
                0,
                Reply::WebSocketScript(actions),
            ),
            Step::prompt(
                Protocol::ResponsesWebSocket,
                "replacement request",
                1,
                Reply::WebSocketScript(next_actions),
            ),
        ])
        .await
        .unwrap();
        let mut session =
            ModelFactory::new(pl_model::runtime::ThreadModel::new(runtime(&fixture), None))
                .open_session()
                .await
                .unwrap();
        let token = CancellationToken::new();
        let stream = ModelStreamSender::detached(1024 * 1024);
        let mut request = cancellable_request(&["original request"], "old-ws", token.clone());
        request.stream = Some(stream.clone());
        let call = session.prepare(request).await.unwrap();
        let invocation = call.execute();
        tokio::pin!(invocation);
        tokio::time::timeout(Duration::from_secs(5), async {
            if backoff {
                futures::future::poll_fn(|cx| {
                    if let Poll::Ready(result) = invocation.as_mut().poll(cx) {
                        panic!("WS call ended before backoff: {result:?}");
                    }
                    if stream.latest().observation().recovery.as_ref().is_some_and(
                        |recovery| recovery.phase == ModelRecoveryPhase::Waiting,
                    ) {
                        Poll::Ready(())
                    } else {
                        Poll::Pending
                    }
                })
                .await;
            } else {
                tokio::select! {
                    result = &mut invocation => panic!("WS call ended before first content: {result:?}"),
                    () = reached.cancelled() => {},
                }
            }
        })
        .await
        .unwrap();
        assert!(stream.latest().parts().is_empty());
        tokio::time::pause();
        token.cancel();
        let error = tokio::time::timeout(Duration::from_secs(1), &mut invocation)
            .await
            .expect("request cancellation must not wait for retry/first content")
            .unwrap_err();
        assert_eq!(error.kind, ModelFailureKind::Cancelled);
        tokio::time::advance(Duration::from_secs(60)).await;
        tokio::time::resume();
        assert_eq!(fixture.recorded().len(), 1, "old request must not retry");

        let next_stream = ModelStreamSender::detached(1024 * 1024);
        let mut request = cancellable_request(
            &["original request", "replacement request"],
            "next-ws",
            CancellationToken::new(),
        );
        request.stream = Some(next_stream.clone());
        let next = session.prepare(request).await.unwrap().execute();
        tokio::pin!(next);
        tokio::time::timeout(Duration::from_secs(5), async {
            tokio::select! {
                result = &mut next => panic!("next WS call ended before its gate: {result:?}"),
                () = next_reached.cancelled() => {},
            }
        })
        .await
        .unwrap();
        release.cancel();
        next_release.cancel();
        let output = tokio::time::timeout(Duration::from_secs(5), &mut next)
            .await
            .unwrap()
            .unwrap();
        let receipt = pl_model::runtime::model_response_receipt(&output)
            .unwrap()
            .unwrap();
        assert_eq!(receipt.response.content.as_deref(), Some("fresh WS answer"));
        assert_eq!(receipt.response.orchestration.transport_attempts, 1);
        assert!(receipt.response.observation.failed.is_empty());
        assert!(!serde_json::to_string(&output).unwrap().contains("obsolete"));
        assert!(
            next_stream
                .latest()
                .parts()
                .iter()
                .all(|part| !part.text().contains("obsolete"))
        );
        session.close().await.unwrap();
        let records = fixture.finish().await.unwrap();
        assert_eq!(records.len(), 2);
        assert!(records.iter().all(|record| record.accepted));
        assert_eq!(records[1].body["type"], "response.create");
        assert_eq!(records[1].body["model"], "recovery-model");
        assert!(records[1].body.get("previous_response_id").is_none());
        assert_eq!(
            records[1].body["input"],
            json!([
                {"type":"message","role":"developer","content":[{"type":"input_text","text":"Call at most one tool in each model response. Wait for its result before making another tool call."}]},
                {"type":"message","role":"user","content":[{"type":"input_text","text":"original request"}]},
                {"type":"message","role":"user","content":[{"type":"input_text","text":"replacement request"}]},
            ])
        );
    }
}

#[tokio::test]
async fn controlled_http_idle_defaults_to_300_seconds() {
    let fixture = FixtureServer::start(vec![
        Step::prompt(
            Protocol::ResponsesHttp,
            "http idle",
            0,
            Reply::HangingSse(unfinished_text_prefix("HTTP partial")),
        ),
        Step::prompt(
            Protocol::ResponsesHttp,
            "http idle",
            1,
            Reply::Sse(responses_text("HTTP success", "http-ok", "recovery-model")),
        ),
    ])
    .await
    .unwrap();
    let session = ModelFactory::new(pl_model::runtime::ThreadModel::new(
        runtime_with_profile(&fixture, ModelTransportProfile::responses_http()),
        None,
    ))
    .open_session()
    .await
    .unwrap();
    let thread = crate::support::start("http-idle-thread".into(), session)
        .await
        .unwrap();
    let mut subscription = thread.subscribe();
    let invocation = thread.run_turn(turn("http idle", "http-idle-turn", 1));
    tokio::pin!(invocation);
    tokio::time::timeout(Duration::from_secs(10), async {
        loop { tokio::select! {
            _ = &mut invocation => panic!("HTTP idle ended too early"),
            snapshot = subscription.next() => if snapshot.unwrap().model_progress.as_ref().is_some_and(|active| !active.progress.parts().is_empty()) { break; },
        } }
    }).await.unwrap();
    tokio::time::pause();
    tokio::time::advance(Duration::from_secs(299)).await;
    assert_eq!(fixture.recorded().len(), 1);
    tokio::time::advance(Duration::from_secs(1)).await;
    tokio::time::resume();
    let result = tokio::time::timeout(Duration::from_secs(5), invocation)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(result.model_steps, 1);
    thread.close().await.unwrap();
    assert_eq!(fixture.finish().await.unwrap().len(), 2);
}

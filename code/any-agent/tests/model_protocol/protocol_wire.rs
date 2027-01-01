use any_agent::{
    context::{ContextContent, ContextSource, OpaquePayload},
    model::ModelFactory,
    thread::{
        AttemptOutcome, ModelStepLimit, TurnInput, TurnOutcome,
        input::{InputPurpose, ThreadInput},
    },
};
use pl_model::{
    completion::AttachmentModality,
    model::{CatalogModel, CostValue, ModelTransportProfile},
    protocol::PromptCacheDialect,
    runtime::CancellationToken,
};
use pl_provider_fixture::protocol::chat;
use pl_provider_fixture::protocol::responses as response_wire;
use pl_provider_fixture::{FixtureServer, Protocol, Reply, Step, responses_text};
use pretty_assertions::assert_eq;
use serde_json::{Value, json};
use std::sync::Arc;

fn assert_frozen_tool_bindings(
    content: &[ContextContent],
    calls: &[any_agent::model::ModelToolCall],
) {
    let mut frames = 0;
    for content in content {
        if let ContextContent::Opaque { payload } = content
            && payload.format() == "pl.model.assistant"
        {
            frames += 1;
            let frame: Value = serde_json::from_str(payload.content()).unwrap();
            let bindings: Vec<any_agent::model::ModelToolCall> =
                serde_json::from_value(frame["bindings"].clone()).unwrap();
            assert_eq!(bindings, calls);
        }
    }
    if !calls.is_empty() {
        assert_eq!(frames, 1, "tool calls require their same-source frame");
    }
}

fn model(model_id: &str, profile: ModelTransportProfile) -> CatalogModel {
    let mut model = CatalogModel::compatible(model_id);
    model.spec.binding.set_transport(profile);
    model
}

fn tiny_png() -> Vec<u8> {
    let mut image = std::io::Cursor::new(Vec::new());
    image::DynamicImage::new_rgb8(1, 1)
        .write_to(&mut image, image::ImageFormat::Png)
        .unwrap();
    image.into_inner()
}

#[tokio::test]
async fn provider_reported_usage_is_committed_to_core_effects() {
    use any_agent::thread::AgentCommittedEvent;
    use pl_model::completion::InferenceAttemptOutcome;
    use pl_model::runtime::{model_response_receipt, model_saved_sub_attempt_receipt};

    let failed = json!({
        "type": "response.failed",
        "response": {
            "id": "unmeasured-attempt",
            "status": "failed",
            "error": {"code": "upstream_error", "message": "transient", "retry_after_ms": 1}
        }
    });
    let mut events = responses_text("cross-crate answer", "thread-response", "core-fixture");
    events.last_mut().unwrap()["response"]["usage"]["total_tokens"] = json!(16);
    let fixture = FixtureServer::start(vec![
        Step::prompt(
            Protocol::ResponsesHttp,
            "cross-crate request",
            0,
            Reply::Sse(vec![failed]),
        ),
        Step::prompt(
            Protocol::ResponsesHttp,
            "cross-crate request",
            1,
            Reply::Sse(events),
        ),
    ])
    .await
    .unwrap();
    let runtime = pl_model::runtime::new_with_account_id(
        "fixture",
        pl_model::protocol::providers::openai::compatible_endpoint("fixture", fixture.base_url()),
        model("core-fixture", ModelTransportProfile::responses_http()),
    )
    .unwrap();
    let session = ModelFactory::new(pl_model::runtime::ThreadModel::new(runtime, None))
        .open_session()
        .await
        .unwrap();
    let thread = crate::support::start("fixture-thread".into(), session)
        .await
        .unwrap();
    thread
        .run_turn(TurnInput {
            turn_id: "wire-turn".into(),
            attempt_prefix: "wire-attempt".into(),
            content: vec![ContextContent::Text {
                text: Arc::from("cross-crate request"),
            }],
            max_model_steps: ModelStepLimit::Limited(1.try_into().unwrap()),
            cancellation: Default::default(),
        })
        .await
        .unwrap();
    let effects = thread.effects().await.unwrap();
    let effect = effects
        .iter()
        .find(|effect| {
            matches!(
                effect.attempt.as_ref().map(|attempt| &attempt.outcome),
                Some(AttemptOutcome::Committed(_))
            )
        })
        .unwrap();
    let attempt = effect.attempt.as_ref().unwrap();
    let AttemptOutcome::Committed(output) = &attempt.outcome else {
        unreachable!()
    };
    assert_eq!(output.usage.total_tokens, Some(16));
    let billing = any_agent::thread::model_committed_sub_attempt_billing(attempt)
        .unwrap()
        .unwrap();
    assert_eq!(billing.accounting.usage.total_tokens, Some(16));
    assert!(billing.attempt.as_ref().unwrap().usage_is_terminal);
    let event = AgentCommittedEvent {
        effect: effect.clone(),
    };
    let original = model_response_receipt(output).unwrap().unwrap();
    let expected: Vec<_> = original
        .response
        .settlements
        .iter()
        .map(|payload| model_saved_sub_attempt_receipt(payload).unwrap().billing)
        .collect();
    let records = event.billing().unwrap();
    assert_eq!(records, expected);
    let [first, last] = records.as_slice() else {
        panic!("expected one failed generation and one successful generation");
    };
    assert_eq!(first.attempt.as_ref().unwrap().generation, 0);
    assert_eq!(
        first.attempt.as_ref().unwrap().outcome,
        InferenceAttemptOutcome::Failed
    );
    assert_eq!(first.accounting.usage, Default::default());
    assert_eq!(last.attempt.as_ref().unwrap().generation, 1);
    assert_eq!(*last, billing);

    let mut changed_binding = event.clone();
    let frozen = attempt.request_metadata.as_ref().unwrap();
    let mut metadata: Value = serde_json::from_str(frozen.content()).unwrap();
    metadata["binding"]["accountId"] = json!("another-account");
    let changed = Arc::make_mut(&mut changed_binding.effect)
        .attempt
        .as_mut()
        .unwrap();
    changed.request_metadata =
        Some(OpaquePayload::new(frozen.format(), frozen.version(), metadata.to_string()).unwrap());
    let error = changed_binding.billing().unwrap_err();
    assert_eq!(
        error.kind,
        any_agent::model::ModelFailureKind::UnsupportedContent
    );
    assert!(error.to_string().contains("frozen request binding"));

    let mut changed_usage = event.clone();
    let attempt = Arc::make_mut(&mut changed_usage.effect)
        .attempt
        .as_mut()
        .unwrap();
    let AttemptOutcome::Committed(output) = &mut attempt.outcome else {
        unreachable!()
    };
    output.usage.total_tokens = Some(17);
    assert!(
        changed_usage
            .billing()
            .unwrap_err()
            .to_string()
            .contains("committed response")
    );

    let mut changed_terminal = event;
    let attempt = Arc::make_mut(&mut changed_terminal.effect)
        .attempt
        .as_mut()
        .unwrap();
    let AttemptOutcome::Committed(output) = &mut attempt.outcome else {
        unreachable!()
    };
    let frame = output
        .content
        .iter_mut()
        .find_map(|content| match content {
            ContextContent::Opaque { payload } if payload.format() == "pl.model.assistant" => {
                Some(payload)
            }
            _ => None,
        })
        .unwrap();
    let mut decoded: Value = serde_json::from_str(frame.content()).unwrap();
    assert_eq!(decoded["receipt"]["response"]["usageIsTerminal"], true);
    decoded["receipt"]["response"]["usageIsTerminal"] = json!(false);
    *frame = OpaquePayload::new(frame.format(), frame.version(), decoded.to_string()).unwrap();
    assert!(
        changed_terminal
            .billing()
            .unwrap_err()
            .to_string()
            .contains("committed response")
    );
    thread.close().await.unwrap();
    fixture.finish().await.unwrap();
}

#[tokio::test]
async fn commentary_only_settles_without_retry_and_replays_on_a_new_prompt() {
    for (protocol, profile) in [
        (
            Protocol::ResponsesHttp,
            ModelTransportProfile::responses_http(),
        ),
        (
            Protocol::ResponsesWebSocket,
            ModelTransportProfile::responses_websocket(),
        ),
        (
            Protocol::Chat,
            ModelTransportProfile::chat_completions_http(),
        ),
    ] {
        let commentary = json!({"id":"planning-progress","type":"message","role":"assistant","phase":"commentary","status":"completed","content":[{"type":"output_text","text":"调查完成，接下来提交计划。","annotations":[]}]});
        let first = if protocol == Protocol::Chat {
            chat::reasoning_text(
                "<commentary>调查完成，接下来提交计划。</commentary>",
                "planning-fixture",
            )
        } else {
            vec![
                json!({"type":"response.completed","response":{"id":"planning-progress-response","output":[commentary.clone()],"usage":{"input_tokens":10,"output_tokens":3}}}),
            ]
        };
        let wrap = |events| {
            if protocol == Protocol::ResponsesWebSocket {
                Reply::WebSocket(events)
            } else {
                Reply::Sse(events)
            }
        };
        let fixture = FixtureServer::start(vec![
            Step::prompt(protocol, "plan the task", 0, wrap(first)),
            Step::prompt(
                protocol,
                "continue the task",
                1,
                wrap(if protocol == Protocol::Chat {
                    chat::reasoning_text("final answer", "planning-fixture")
                } else {
                    responses_text(
                        "final answer",
                        "planning-final-response",
                        "planning-fixture",
                    )
                }),
            ),
        ])
        .await
        .unwrap();
        let runtime = pl_model::runtime::new_with_account_id(
            "fixture",
            pl_model::protocol::providers::openai::compatible_endpoint(
                "fixture",
                fixture.base_url(),
            ),
            model("planning-fixture", profile.clone()),
        )
        .unwrap();
        let session = ModelFactory::new(pl_model::runtime::ThreadModel::new(runtime, None))
            .open_session()
            .await
            .unwrap();
        let thread = crate::support::start("planning-thread".into(), session)
            .await
            .unwrap();
        let completion = thread
            .run_turn(TurnInput {
                turn_id: "planning-turn".into(),
                attempt_prefix: "planning-attempt".into(),
                content: vec![ContextContent::Text {
                    text: Arc::from("plan the task"),
                }],
                max_model_steps: ModelStepLimit::Limited(2.try_into().unwrap()),
                cancellation: Default::default(),
            })
            .await
            .unwrap();
        assert_eq!(completion.model_steps, 1);
        assert_eq!(completion.outcome, TurnOutcome::Completed);
        assert!(thread.snapshot().continuation.is_none());
        let effects = thread.effects().await.unwrap();
        assert!(effects.iter().any(|effect| matches!(
            effect.attempt.as_ref().map(|attempt| &attempt.outcome),
            Some(AttemptOutcome::Committed(output))
                if output.turn_action == any_agent::model::ModelTurnAction::Continue
        )));
        let continued = thread
            .run_turn(replay_turn("continue the task", Default::default()))
            .await
            .unwrap();
        assert_eq!(continued.model_steps, 1);
        thread.close().await.unwrap();
        let requests = fixture.finish().await.unwrap();
        assert_eq!(requests.len(), 2);
        if protocol == Protocol::Chat {
            let messages = requests[1].body["messages"].as_array().unwrap();
            assert_eq!(
                messages
                    .iter()
                    .filter(|message| message["role"] == "user")
                    .count(),
                2
            );
            assert_eq!(
                messages
                    .iter()
                    .find(|message| message["role"] == "assistant")
                    .unwrap()["content"],
                "<commentary>调查完成，接下来提交计划。</commentary>"
            );
        } else if protocol == Protocol::ResponsesHttp {
            assert!(
                requests[1].body["input"]
                    .as_array()
                    .unwrap()
                    .contains(&commentary)
            );
        } else {
            assert_eq!(
                requests[1].body["previous_response_id"],
                "planning-progress-response"
            );
        }
    }
}

#[tokio::test]
async fn thread_replays_all_assistant_output_without_losing_progress_or_wire_identity() {
    for (protocol, profile) in [
        (
            Protocol::ResponsesHttp,
            ModelTransportProfile::responses_http(),
        ),
        (
            Protocol::ResponsesWebSocket,
            ModelTransportProfile::responses_websocket(),
        ),
        (
            Protocol::Chat,
            ModelTransportProfile::chat_completions_http(),
        ),
    ] {
        let output = vec![
            json!({"id":"progress","type":"message","role":"assistant","phase":"commentary","content":[{"type":"output_text","text":"Already inspected. ","annotations":[]}],"status":"completed"}),
            json!({"id":"reason","type":"reasoning","summary":[],"encrypted_content":"frozen-reasoning"}),
            json!({"id":"answer","type":"message","role":"assistant","phase":"final_answer","content":[{"type":"output_text","text":"Continue next.","annotations":[]}],"status":"completed"}),
        ];
        let raw_chat = "<commentary>Already inspected. </commentary><final>Continue next.</final>";
        let first = if protocol == Protocol::Chat {
            chat::reasoning_text(raw_chat, "replay-fixture")
        } else {
            let mut events = vec![response_wire::created("replay-1", None)];
            for (index, item) in output.iter().enumerate() {
                events.push(
                    json!({"type":"response.output_item.added","output_index":index,"item":item}),
                );
                events.push(
                    json!({"type":"response.output_item.done","output_index":index,"item":item}),
                );
            }
            events.push(response_wire::completed(
                "replay-1",
                None,
                Some(&output),
                Some(response_wire::Usage::new(10, 3)),
            ));
            events
        };
        let wrap = |events| {
            if protocol == Protocol::ResponsesWebSocket {
                Reply::WebSocket(events)
            } else {
                Reply::Sse(events)
            }
        };
        let second = if protocol == Protocol::Chat {
            chat::reasoning_text("done", "replay-fixture")
        } else {
            responses_text("done", "replay-2", "replay-fixture")
        };
        let fixture = FixtureServer::start(vec![
            Step::prompt(protocol, "inspect", 0, wrap(first)),
            Step::prompt(protocol, "continue", 1, wrap(second)),
            Step::prompt(
                protocol,
                "resume",
                2,
                wrap(if protocol == Protocol::Chat {
                    chat::reasoning_text("resumed", "replay-fixture")
                } else {
                    responses_text("resumed", "replay-3", "replay-fixture")
                }),
            ),
            Step::prompt(
                protocol,
                "resume again",
                3,
                wrap(if protocol == Protocol::Chat {
                    chat::reasoning_text("resumed again", "replay-fixture")
                } else {
                    responses_text("resumed again", "replay-4", "replay-fixture")
                }),
            ),
        ])
        .await
        .unwrap();
        let mut replay_model = model("replay-fixture", profile);
        if let pl_model::model::ProtocolModel::ChatCompletions(options) =
            &mut replay_model.spec.binding.request.protocol
        {
            options.interleaved = Some(pl_model::model::ReasoningInterleaved {
                field: pl_model::model::reasoning_fields::REASONING_CONTENT,
            });
        }
        let runtime = pl_model::runtime::new_with_account_id(
            "fixture",
            pl_model::protocol::providers::openai::compatible_endpoint(
                "fixture",
                fixture.base_url(),
            ),
            replay_model,
        )
        .unwrap();
        let factory = ModelFactory::new(pl_model::runtime::ThreadModel::new(runtime, None));
        let session = factory.open_session().await.unwrap();
        let thread = crate::support::start("replay-thread".into(), session)
            .await
            .unwrap();
        for (index, prompt) in ["inspect", "continue"].iter().enumerate() {
            thread
                .run_turn(TurnInput {
                    turn_id: format!("replay-turn-{index}"),
                    attempt_prefix: format!("replay-attempt-{index}"),
                    content: vec![ContextContent::Text {
                        text: Arc::from(*prompt),
                    }],
                    max_model_steps: ModelStepLimit::Limited(1.try_into().unwrap()),
                    cancellation: Default::default(),
                })
                .await
                .unwrap();
        }
        let before = thread.snapshot().context;
        let current = thread
            .capture_current(tokio_util::sync::CancellationToken::new())
            .await
            .unwrap();
        let saved = serde_json::to_vec(&current).unwrap();
        thread.close().await.unwrap();
        let restored = crate::support::restore_current(
            serde_json::from_slice(&saved).unwrap(),
            Some(factory.open_session().await.unwrap()),
        )
        .await
        .unwrap();
        assert_eq!(restored.snapshot().context, before);
        for (index, prompt) in ["resume", "resume again"].iter().enumerate() {
            if index == 0 {
                restored
                    .submit_input(
                        ThreadInput {
                            id: format!("restored-input-{index}"),
                            purpose: InputPurpose::Message,
                            payload: OpaquePayload::text(*prompt),
                            context: vec![ContextContent::Text {
                                text: Arc::from(*prompt),
                            }],
                        },
                        None,
                    )
                    .await
                    .unwrap();
                restored
                    .resume_current(
                        format!("restored-turn-{index}"),
                        ModelStepLimit::Limited(1.try_into().unwrap()),
                        Default::default(),
                    )
                    .await
                    .unwrap();
            } else {
                restored
                    .run_turn(TurnInput {
                        turn_id: format!("restored-turn-{index}"),
                        attempt_prefix: format!("restored-attempt-{index}"),
                        content: vec![ContextContent::Text {
                            text: Arc::from(*prompt),
                        }],
                        max_model_steps: ModelStepLimit::Limited(1.try_into().unwrap()),
                        cancellation: Default::default(),
                    })
                    .await
                    .unwrap();
            }
        }
        restored.close().await.unwrap();
        let requests = fixture.finish().await.unwrap();
        assert_eq!(requests.len(), 4);
        assert!(requests[2].body.get("previous_response_id").is_none());
        if protocol == Protocol::Chat {
            let previous = requests[1].body["messages"].as_array().unwrap();
            assert_eq!(
                &requests[2].body["messages"].as_array().unwrap()[..previous.len()],
                previous
            );
        } else {
            assert_eq!(requests[2].body["input"].as_array().unwrap()[1..4], output);
            if protocol == Protocol::ResponsesWebSocket {
                assert_eq!(requests[3].body["previous_response_id"], "replay-3");
                assert_eq!(requests[3].body["input"].as_array().unwrap().len(), 1);
            } else {
                let previous = requests[1].body["input"].as_array().unwrap();
                assert_eq!(
                    &requests[2].body["input"].as_array().unwrap()[..previous.len()],
                    previous
                );
            }
        }
        if protocol == Protocol::Chat {
            assert_eq!(
                requests[1].body["messages"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .find(|message| message["role"] == "assistant")
                    .unwrap()["content"],
                raw_chat
            );
            assert_eq!(
                requests[1].body["messages"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .find(|message| message["role"] == "assistant")
                    .unwrap()["reasoning_content"],
                "thinking "
            );
        } else if protocol == Protocol::ResponsesWebSocket {
            assert_eq!(requests[1].body["previous_response_id"], "replay-1");
            assert_eq!(requests[1].body["input"].as_array().unwrap().len(), 1);
        } else {
            assert_eq!(requests[1].body["input"].as_array().unwrap()[1..4], output);
        }
    }
}

#[tokio::test]
async fn restored_cross_provider_history_projects_text_without_mutating_private_records() {
    let output = vec![
        json!({"id":"source-reason","type":"reasoning","summary":[],"encrypted_content":"source-encrypted","status":"completed"}),
        json!({"id":"source-message","type":"message","role":"assistant","phase":"final_answer","status":"completed","content":[{"type":"output_text","text":"Provider A answer.","annotations":[]}]}),
    ];
    let mut source_events = vec![response_wire::created("source-response", None)];
    for (index, item) in output.iter().enumerate() {
        source_events
            .push(json!({"type":"response.output_item.added","output_index":index,"item":item}));
        source_events
            .push(json!({"type":"response.output_item.done","output_index":index,"item":item}));
    }
    source_events.push(response_wire::completed(
        "source-response",
        None,
        Some(&output),
        Some(response_wire::Usage::new(5, 2)),
    ));
    let source = FixtureServer::start(vec![Step::prompt(
        Protocol::ResponsesHttp,
        "first",
        0,
        Reply::Sse(source_events),
    )])
    .await
    .unwrap();
    let source_runtime = pl_model::runtime::new_with_account_id(
        "fixture",
        pl_model::protocol::providers::openai::compatible_endpoint("provider-a", source.base_url()),
        model("provider-a", ModelTransportProfile::responses_http()),
    )
    .unwrap();
    let source_factory =
        ModelFactory::new(pl_model::runtime::ThreadModel::new(source_runtime, None));
    let thread = crate::support::start_current(
        "cross-provider-thread".into(),
        Some(source_factory.open_session().await.unwrap()),
    )
    .await
    .unwrap();
    thread
        .run_turn(TurnInput {
            turn_id: "cross-turn-0".into(),
            attempt_prefix: "cross-attempt-0".into(),
            content: vec![ContextContent::Text {
                text: Arc::from("first"),
            }],
            max_model_steps: ModelStepLimit::Limited(1.try_into().unwrap()),
            cancellation: Default::default(),
        })
        .await
        .unwrap();
    let saved = thread.capture_current(Default::default()).await.unwrap();
    thread.close().await.unwrap();

    assert_eq!(source.finish().await.unwrap().len(), 1);
    let target = FixtureServer::start(vec![Step::prompt(
        Protocol::ResponsesHttp,
        "first",
        0,
        Reply::Sse(responses_text("continued", "target-response", "provider-b")),
    )])
    .await
    .unwrap();
    let target_runtime = pl_model::runtime::new_with_account_id(
        "fixture",
        pl_model::protocol::providers::openai::compatible_endpoint("provider-b", target.base_url()),
        model("provider-b", ModelTransportProfile::responses_http()),
    )
    .unwrap();
    let target_factory =
        ModelFactory::new(pl_model::runtime::ThreadModel::new(target_runtime, None));
    let restored =
        crate::support::restore_current(saved, Some(source_factory.open_session().await.unwrap()))
            .await
            .unwrap();
    let update = any_agent::thread::RuntimeBundle::model_only(
        &restored,
        &restored.snapshot(),
        any_agent::thread::RuntimeModel::new("new-provider".into(), target_factory, None),
    );
    restored
        .apply_runtime_update(update)
        .await
        .unwrap()
        .installed()
        .await
        .unwrap();
    let before = restored.capture_current(Default::default()).await.unwrap();
    assert!(before.state.private_context.is_some());
    restored
        .resume_current(
            "cross-turn-1".into(),
            ModelStepLimit::Limited(1.try_into().unwrap()),
            Default::default(),
        )
        .await
        .unwrap();
    let after = restored.capture_current(Default::default()).await.unwrap();
    assert!(after.state.context.records.len() > before.state.context.records.len());
    assert!(
        after
            .state
            .context
            .records
            .iter()
            .take(before.state.context.records.len())
            .eq(before.state.context.records.iter())
    );
    assert!(
        serde_json::to_string(&after.state.context)
            .unwrap()
            .contains("source-encrypted")
    );
    restored.close().await.unwrap();
    let requests = target.finish().await.unwrap();
    assert_eq!(requests.len(), 1);
    let body = requests[0].body.to_string();
    assert!(body.contains("Provider A answer."));
    assert!(!body.contains("source-encrypted"));
    assert!(!body.contains("source-reason"));
}

#[tokio::test]
async fn restored_current_uses_new_model_configuration_for_plain_text_history() {
    let server = FixtureServer::start(vec![
        Step::prompt(
            Protocol::ResponsesHttp,
            "first",
            0,
            Reply::Sse(responses_text(
                "first answer",
                "source-response",
                "source-model",
            )),
        ),
        Step::prompt(
            Protocol::ResponsesHttp,
            "first",
            1,
            Reply::Sse(responses_text(
                "new answer",
                "target-response",
                "target-model",
            )),
        ),
    ])
    .await
    .unwrap();
    let endpoint =
        pl_model::protocol::providers::openai::compatible_endpoint("fixture", server.base_url());
    let mut source_model = model("source-model", ModelTransportProfile::responses_http());
    source_model.spec.max_output_tokens = Some(123);
    if let pl_model::model::ProtocolModel::Responses(options) =
        &mut source_model.spec.binding.request.protocol
    {
        options.max_tokens_field = pl_model::model::ResponsesMaxTokensField::MaxOutputTokens;
    }
    let source = ModelFactory::new(pl_model::runtime::ThreadModel::new(
        pl_model::runtime::new_with_account_id("fixture", endpoint.clone(), source_model).unwrap(),
        None,
    ));
    let thread = crate::support::start_current(
        "new-configuration".into(),
        Some(source.open_session().await.unwrap()),
    )
    .await
    .unwrap();
    thread
        .run_turn(TurnInput {
            turn_id: "first-turn".into(),
            attempt_prefix: "unused".into(),
            content: vec![ContextContent::Text {
                text: Arc::from("first"),
            }],
            max_model_steps: ModelStepLimit::Limited(1.try_into().unwrap()),
            cancellation: Default::default(),
        })
        .await
        .unwrap();
    let saved = thread.capture_current(Default::default()).await.unwrap();
    thread.close().await.unwrap();
    let mut target_model = model("target-model", ModelTransportProfile::responses_http());
    target_model.spec.max_output_tokens = Some(456);
    if let pl_model::model::ProtocolModel::Responses(options) =
        &mut target_model.spec.binding.request.protocol
    {
        options.max_tokens_field = pl_model::model::ResponsesMaxTokensField::MaxOutputTokens;
    }
    let target = ModelFactory::new(pl_model::runtime::ThreadModel::new(
        pl_model::runtime::new_with_account_id("fixture", endpoint, target_model).unwrap(),
        None,
    ));
    let restored =
        crate::support::restore_current(saved, Some(target.open_session().await.unwrap()))
            .await
            .unwrap();
    assert_eq!(server.recorded().len(), 1, "loading stays paused");
    restored
        .resume_current(
            "continued".into(),
            ModelStepLimit::Limited(1.try_into().unwrap()),
            Default::default(),
        )
        .await
        .unwrap();
    restored.close().await.unwrap();
    let requests = server.finish().await.unwrap();
    assert_eq!(requests[0].body["model"], "source-model");
    assert_eq!(requests[0].body["max_output_tokens"], 123);
    assert_eq!(requests[1].body["model"], "target-model");
    assert_eq!(requests[1].body["max_output_tokens"], 456);
    assert!(requests[1].body.to_string().contains("first answer"));
}

/// 同一账号和兼容族均不能授权向不同模型传递私有推理。
#[tokio::test]
async fn same_account_model_switch_never_replays_foreign_reasoning_even_with_shared_family() {
    let output = vec![
        json!({"id":"source-reason","type":"reasoning","summary":[],"encrypted_content":"source-encrypted","status":"completed"}),
        json!({"id":"source-message","type":"message","role":"assistant","status":"completed","content":[{"type":"output_text","text":"Source answer.","annotations":[]}]}),
    ];
    let mut events = vec![response_wire::created("source-response", None)];
    for (index, item) in output.iter().enumerate() {
        events.push(json!({"type":"response.output_item.added","output_index":index,"item":item}));
        events.push(json!({"type":"response.output_item.done","output_index":index,"item":item}));
    }
    events.push(response_wire::completed(
        "source-response",
        None,
        Some(&output),
        Some(response_wire::Usage::new(5, 2)),
    ));
    for (source_family, target_family) in [
        (None, None),
        (Some("native-family"), None),
        (Some("native-family"), Some("other-family")),
        (Some("native-family"), Some("native-family")),
        (Some(""), Some("")),
    ] {
        let steps = vec![
            Step::prompt(
                Protocol::ResponsesHttp,
                "first",
                0,
                Reply::Sse(events.clone()),
            ),
            Step::prompt(
                Protocol::ResponsesHttp,
                "second",
                1,
                Reply::Sse(responses_text("done", "target-response", "target-model")),
            ),
        ];
        let server = FixtureServer::start(steps).await.unwrap();
        let endpoint = pl_model::protocol::providers::openai::compatible_endpoint(
            "same-account",
            server.base_url(),
        );
        let mut source_model = model("source-model", ModelTransportProfile::responses_http());
        source_model.spec.capabilities.native_context_family = source_family.map(str::to_owned);
        let source = ModelFactory::new(pl_model::runtime::ThreadModel::new(
            pl_model::runtime::new_with_account_id("fixture", endpoint.clone(), source_model)
                .unwrap(),
            None,
        ));
        let thread = crate::support::start(
            "model-switch-thread".into(),
            source.open_session().await.unwrap(),
        )
        .await
        .unwrap();
        thread
            .run_turn(TurnInput {
                turn_id: "source-turn".into(),
                attempt_prefix: "source-attempt".into(),
                content: vec![ContextContent::Text {
                    text: Arc::from("first"),
                }],
                max_model_steps: ModelStepLimit::Limited(1.try_into().unwrap()),
                cancellation: Default::default(),
            })
            .await
            .unwrap();
        let saved = serde_json::to_vec(
            &thread
                .capture_current(tokio_util::sync::CancellationToken::new())
                .await
                .unwrap(),
        )
        .unwrap();
        thread.close().await.unwrap();
        let mut target_model = model("target-model", ModelTransportProfile::responses_http());
        target_model.spec.capabilities.native_context_family = target_family.map(str::to_owned);
        let target = ModelFactory::new(pl_model::runtime::ThreadModel::new(
            pl_model::runtime::new_with_account_id("fixture", endpoint, target_model).unwrap(),
            None,
        ));
        let restored = crate::support::restore_current(
            serde_json::from_slice(&saved).unwrap(),
            Some(target.open_session().await.unwrap()),
        )
        .await
        .unwrap();
        let before = restored.snapshot().context;
        restored
            .submit_input(
                ThreadInput {
                    id: "target-input".into(),
                    purpose: InputPurpose::Message,
                    payload: OpaquePayload::text("second"),
                    context: vec![ContextContent::Text {
                        text: Arc::from("second"),
                    }],
                },
                None,
            )
            .await
            .unwrap();
        let result = restored
            .resume_current(
                "target-turn".into(),
                ModelStepLimit::Limited(1.try_into().unwrap()),
                Default::default(),
            )
            .await;
        result.unwrap();
        assert!(
            restored
                .snapshot()
                .context
                .records
                .iter()
                .take(before.records.len())
                .eq(before.records.iter())
        );
        restored.close().await.unwrap();
        let requests = server.finish().await.unwrap();
        let input = requests[1].body["input"].as_array().unwrap();
        assert!(!input.iter().any(|item| item["type"] == "reasoning"));
        assert!(!requests[1].body.to_string().contains("source-encrypted"));
        let assistant = input
            .iter()
            .find(|item| item["type"] == "message" && item["role"] == "assistant")
            .unwrap();
        assert_eq!(assistant["content"][0]["text"], "Source answer.");
    }
}

#[derive(Debug)]
struct ReplayTool {
    count: Arc<std::sync::atomic::AtomicUsize>,
    definition: pl_agent_tool::ToolDefinition,
}

impl pl_agent_tool::Tool for ReplayTool {
    type Input = any_agent::context::OpaquePayload;
    type Context = any_agent::tool::opaque::CallContext;
    type Output = any_agent::tool::ToolOutput;
    type Error = any_agent::tool::opaque::ToolError;

    fn definition(&self) -> &pl_agent_tool::ToolDefinition {
        &self.definition
    }

    async fn execute(
        &self,
        input: any_agent::context::OpaquePayload,
        _: any_agent::tool::opaque::CallContext,
    ) -> Result<any_agent::tool::ToolOutput, any_agent::tool::opaque::ToolError> {
        assert_eq!(
            serde_json::from_str::<Value>(input.content()).unwrap(),
            serde_json::from_str::<Value>(&pl_provider_fixture::replay_tool_arguments()).unwrap()
        );
        self.count
            .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        Ok(any_agent::tool::ToolOutput::from_data(
            json!({"authorValue":"replay-tool-program-value"}),
            vec![ContextContent::Text {
                text: Arc::from("replay-tool-marker"),
            }],
        )
        .with_details(json!({"private":"replay-tool-details-marker"})))
    }
}

fn replay_registration(
    count: &Arc<std::sync::atomic::AtomicUsize>,
) -> any_agent::tool::opaque::Registration {
    let definition = pl_agent_tool::ToolDefinition::json(
        "run_code",
        "Return a recorded marker",
        json!({"type":"object","properties":{"command":{"type":"string"}},"required":["command"]}),
    )
    .unwrap();
    bind_replay_program(count, definition)
}

fn bind_replay_program(
    count: &Arc<std::sync::atomic::AtomicUsize>,
    definition: any_agent::ToolDefinition,
) -> any_agent::tool::opaque::Registration {
    let prepared = any_agent::tool::opaque::Registration::prepare(
        "run_code".into(),
        definition.clone(),
        false,
    )
    .unwrap();
    any_agent::control::register_run_code(
        prepared.attach(any_agent::tool::opaque::RuntimeTool::new(ReplayTool {
            count: count.clone(),
            definition,
        })),
        |_| {
            Ok(any_agent::control::ProgramTiming {
                wake: Default::default(),
                timeout: None,
            })
        },
    )
    .unwrap()
}

fn replay_turn(prompt: &str, cancellation: CancellationToken) -> TurnInput {
    TurnInput {
        turn_id: prompt.into(),
        attempt_prefix: prompt.into(),
        content: vec![ContextContent::Text {
            text: Arc::from(prompt),
        }],
        max_model_steps: ModelStepLimit::Limited(2.try_into().unwrap()),
        cancellation,
    }
}

#[tokio::test]
async fn bundled_astra_preserves_medium_and_replays_tool_history_without_token_limits() {
    use pl_model::{
        completion::ReasoningConfig,
        config::{ModelCatalogId, builtin_model_catalog},
        model::{ProtocolModel, ResponsesMaxTokensField},
        protocol::ConnectionMode,
        runtime::ThreadModel,
    };
    use std::sync::atomic::{AtomicUsize, Ordering};

    const MODEL: &str = "gpt-6.3-astra";
    const PROMPT: &str = "Look up a value";
    const RESPONSE_ID: &str = "resp_astra_tool";
    const CALL_ID: &str = "call_astra";
    const RESULT: &str = "replay-tool-marker";

    let astra = builtin_model_catalog(&ModelCatalogId::new("openai").unwrap())
        .unwrap()
        .models
        .into_iter()
        .find(|model| model.spec.metadata.model_id == MODEL)
        .expect("Astra must come from the bundled OpenAI catalog");
    assert_eq!(astra.spec.max_output_tokens, Some(128_000));
    assert!(matches!(
        &astra.spec.binding.request.protocol,
        ProtocolModel::Responses(options)
            if options.max_tokens_field == ResponsesMaxTokensField::Omit
    ));
    let effort = astra.default_effort();
    assert_eq!(effort.as_deref(), Some("medium"));

    let output = [
        json!({"type":"reasoning","id":"rs_astra","summary":[],"encrypted_content":"synthetic-astra-reasoning"}),
        json!({"type":"message","id":"msg_astra","role":"assistant","phase":"commentary",
            "content":[{"type":"output_text","text":"Looking it up.","annotations":[]}]}),
        json!({"type":"function_call","id":"fc_astra","call_id":CALL_ID,"name":"run_code",
            "arguments":pl_provider_fixture::replay_tool_arguments()}),
    ];
    let mut events = vec![response_wire::created(RESPONSE_ID, Some(MODEL))];
    for (index, item) in output.iter().enumerate() {
        for event in ["response.output_item.added", "response.output_item.done"] {
            events.push(json!({"type":event,"output_index":index,"item":item}));
        }
    }
    events.push(response_wire::completed(
        RESPONSE_ID,
        Some(MODEL),
        Some(&output),
        Some(response_wire::Usage::new(10, 3)),
    ));

    for (protocol, mode) in [
        (Protocol::ResponsesHttp, ConnectionMode::Http),
        (Protocol::ResponsesWebSocket, ConnectionMode::WebSocket),
    ] {
        let reply = |events| match mode {
            ConnectionMode::Http => Reply::Sse(events),
            ConnectionMode::WebSocket => Reply::WebSocket(events),
        };
        let fixture = FixtureServer::start(vec![
            Step::prompt(protocol, PROMPT, 0, reply(events.clone())),
            super::program_completion_step(
                protocol,
                RESULT,
                1,
                reply(responses_text("Lookup complete.", "resp_astra_done", MODEL)),
            ),
        ])
        .await
        .unwrap();
        let mut model = astra.clone();
        assert!(
            model
                .spec
                .binding
                .supported_connection_modes
                .contains(&mode)
        );
        model.spec.binding.default_connection_mode = mode;
        let runtime = pl_model::runtime::new_with_account_id(
            "fixture",
            pl_model::protocol::providers::openai::endpoint(Some(fixture.base_url())),
            model,
        )
        .unwrap();
        let session = ModelFactory::new(ThreadModel::new(
            runtime,
            Some(ReasoningConfig {
                effort: effort.clone(),
                summary: None,
            }),
        ))
        .open_session()
        .await
        .unwrap();
        let thread = crate::support::start("astra-wire".into(), session)
            .await
            .unwrap();
        let executions = Arc::new(AtomicUsize::new(0));
        thread
            .register_tools(crate::native_program::controls(vec![replay_registration(
                &executions,
            )]))
            .await
            .unwrap();
        let turn = thread
            .run_turn(replay_turn(PROMPT, Default::default()))
            .await
            .unwrap();
        assert_eq!(turn.outcome, TurnOutcome::Completed, "{mode:?}");
        assert_eq!(turn.model_steps, 2, "{mode:?}");
        thread.close().await.unwrap();
        assert_eq!(executions.load(Ordering::Relaxed), 1, "{mode:?}");

        let requests = fixture.finish().await.unwrap();
        let [first, followup] = requests.as_slice() else {
            panic!("expected the initial and post-tool {mode:?} requests");
        };
        for request in [first, followup] {
            assert_eq!(request.body["model"], MODEL);
            assert_eq!(request.body["reasoning"]["effort"], "medium");
            for key in ["max_output_tokens", "max_tokens", "max_completion_tokens"] {
                assert!(
                    request.body.get(key).is_none(),
                    "{mode:?} unexpectedly sent {key}"
                );
            }
        }
        assert!(first.body.get("previous_response_id").is_none());
        let initial = first.body["input"].as_array().unwrap();
        let next = followup.body["input"].as_array().unwrap();
        match mode {
            ConnectionMode::Http => {
                assert!(followup.body.get("previous_response_id").is_none());
                let appended = next
                    .strip_prefix(initial.as_slice())
                    .expect("HTTP keeps the initial input");
                let [reasoning, commentary, call, _, _] = appended else {
                    panic!(
                        "HTTP must append each native item, receipt and result once: {appended:?}"
                    );
                };
                assert_eq!([reasoning, commentary, call], output.each_ref());
            }
            ConnectionMode::WebSocket => {
                assert_eq!(followup.body["previous_response_id"], RESPONSE_ID);
                assert_eq!(
                    next.len(),
                    2,
                    "the WS delta contains only the receipt and report"
                );
            }
        }
        super::assert_program_completion(&followup.body, CALL_ID, RESULT);
    }
}

#[tokio::test]
async fn program_output_schema_is_omitted_and_replayed_without_reexecution() {
    use pl_provider_fixture::RealtimeToolCall;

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
        let call = RealtimeToolCall {
            item_id: "schema-item",
            call_id: "schema-call",
            name: "run_code",
            arguments: pl_provider_fixture::replay_tool_arguments(),
        };
        let fixture = FixtureServer::start(vec![
            Step::prompt(
                protocol,
                "schema tool",
                0,
                correction_tool_reply(protocol, "schema-response", &[call]),
            ),
            super::program_completion_step(
                protocol,
                "replay-tool-marker",
                1,
                correction_text_reply(protocol, "schema-done", "completed"),
            ),
            Step::prompt(
                protocol,
                "resume schema history",
                2,
                correction_text_reply(protocol, "schema-resumed", "resumed"),
            ),
        ])
        .await
        .unwrap();
        let runtime = pl_model::runtime::new_with_account_id(
            "fixture",
            pl_model::protocol::providers::openai::endpoint(Some(fixture.base_url())),
            model("fixture-model", profile),
        )
        .unwrap();
        let session = ModelFactory::new(pl_model::runtime::ThreadModel::new(runtime, None))
            .open_session()
            .await
            .unwrap();
        let thread = crate::support::start("schema-output".into(), session)
            .await
            .unwrap();
        let count = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let definition =
            pl_agent_tool::ToolDefinition::json("run_code", "Read data", json!({"type":"object"}))
                .unwrap()
                .with_output_schema(json!({
                    "type":"object","additionalProperties":false,
                    "properties":{"authorValue":{"type":"string"}},"required":["authorValue"]
                }))
                .unwrap();
        let registration = bind_replay_program(&count, definition);
        thread
            .register_tools(crate::native_program::controls(vec![registration]))
            .await
            .unwrap();

        let first = thread
            .run_turn(replay_turn("schema tool", Default::default()))
            .await
            .unwrap_or_else(|error| {
                panic!("{protocol:?}: {error}; trace: {:?}", fixture.recorded())
            });
        assert_eq!(first.outcome, TurnOutcome::Completed, "{protocol:?}");
        let state = thread.snapshot();
        assert_eq!(
            state
                .context
                .records
                .iter()
                .filter(|record| matches!(record.source, ContextSource::ToolResult { .. }))
                .count(),
            1
        );
        let effects = thread.effects().await.unwrap();
        let terminal = effects
            .iter()
            .flat_map(|effect| effect.deliveries.iter())
            .find(|delivery| {
                matches!(
                    delivery.target,
                    any_agent::thread::ToolDeliveryTarget::Inbox { .. }
                )
            })
            .unwrap();
        assert_eq!(
            terminal.output.data(),
            Some(&json!({"authorValue":"replay-tool-program-value"}))
        );
        let resumed = thread
            .run_turn(replay_turn("resume schema history", Default::default()))
            .await
            .unwrap();
        assert_eq!(resumed.outcome, TurnOutcome::Completed, "{protocol:?}");
        thread.close().await.unwrap();
        assert_eq!(count.load(std::sync::atomic::Ordering::Relaxed), 1);

        let records = fixture.finish().await.unwrap();
        let declaration = records[0].body["tools"]
            .as_array()
            .unwrap()
            .iter()
            .find(|tool| tool["name"] == "run_code")
            .expect("the provider received the Program input declaration");
        assert_eq!(declaration["parameters"]["type"], "object");
        assert!(!declaration.to_string().contains("authorValue"));
        assert!(declaration.get("output_schema").is_none());
        assert!(declaration.get("outputSchema").is_none());
        for request in if protocol == Protocol::ResponsesHttp {
            &records[1..3]
        } else {
            &records[1..2]
        } {
            super::assert_program_completion(&request.body, "schema-call", "replay-tool-marker");
            let body = request.body.to_string();
            assert!(!body.contains("replay-tool-program-value"));
            assert!(!body.contains("replay-tool-details-marker"));
        }
    }
}

#[tokio::test]
async fn unknown_provider_call_pairs_with_a_failure_and_preserves_its_sibling() {
    use any_agent::model::ModelToolCallRejection;
    use pl_provider_fixture::RealtimeToolCall;
    // The shared Responses fixture resolves absent declarations before emitting the script.
    // Chat emits the literal tool calls, including the deliberately unknown name.
    let protocol = Protocol::Chat;
    let profile = ModelTransportProfile::chat_completions_http();
    let calls = [
        RealtimeToolCall {
            item_id: "unknown-item",
            call_id: "bad-call",
            name: "unknown-tool",
            arguments: pl_provider_fixture::replay_tool_arguments(),
        },
        RealtimeToolCall {
            item_id: "program-item",
            call_id: "good-call",
            name: "task",
            arguments: r#"{"op":"list"}"#.into(),
        },
    ];
    let server = FixtureServer::start(vec![
        Step::prompt(
            protocol,
            "mixed tool calls",
            0,
            correction_tool_reply(protocol, "mixed", &calls),
        ),
        Step::tool_output(
            protocol,
            "good-call",
            "tasks",
            1,
            correction_text_reply(protocol, "done", "finished"),
        ),
    ])
    .await
    .unwrap();
    let session = ModelFactory::new(pl_model::runtime::ThreadModel::new(
        pl_model::runtime::new_with_account_id(
            "fixture",
            pl_model::protocol::providers::openai::compatible_endpoint(
                "fixture",
                server.base_url(),
            ),
            model("fixture-model", profile),
        )
        .unwrap(),
        None,
    ))
    .open_session()
    .await
    .unwrap();
    let count = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let thread = crate::support::start("unknown-tool".into(), session)
        .await
        .unwrap();
    thread
        .register_tools(crate::native_program::controls(vec![replay_registration(
            &count,
        )]))
        .await
        .unwrap();
    let completion = thread
        .run_turn(replay_turn("mixed tool calls", Default::default()))
        .await
        .unwrap();
    assert_eq!(completion.model_steps, 2);
    assert_eq!(completion.outcome, TurnOutcome::Completed);
    assert_eq!(count.load(std::sync::atomic::Ordering::Relaxed), 0);
    let effects = thread.effects().await.unwrap();
    let output = effects
        .iter()
        .find_map(|effect| match &effect.attempt.as_ref()?.outcome {
            AttemptOutcome::Committed(output) if !output.tool_calls.is_empty() => Some(output),
            _ => None,
        })
        .unwrap();
    assert!(output.tool_calls.iter().any(|call| call.rejection
        == Some(ModelToolCallRejection::UnknownTool {
            name: "unknown-tool".into()
        })));
    assert_frozen_tool_bindings(&output.content, &output.tool_calls);
    let receipt = pl_model::runtime::model_response_receipt(output)
        .unwrap()
        .unwrap();
    assert_eq!(receipt.response.tool_calls[0].call_id, "bad-call");
    assert_eq!(
        receipt.response.tool_calls[0].payload_text(),
        pl_provider_fixture::replay_tool_arguments()
    );
    thread.close().await.unwrap();
    let requests = server.finish().await.unwrap();
    let failure = pl_provider_fixture::observed_tool_output(&requests[1].body, "bad-call").unwrap();
    let failure: Value = serde_json::from_str(&failure).unwrap();
    assert_eq!(failure["error"]["code"], "permission_denied");
    assert_eq!(failure["notStarted"], true);
    let sibling =
        pl_provider_fixture::observed_tool_output(&requests[1].body, "good-call").unwrap();
    assert_eq!(
        serde_json::from_str::<Value>(&sibling).unwrap()["tasks"],
        json!([])
    );
}

fn correction_tool_reply(
    protocol: Protocol,
    id: &str,
    calls: &[pl_provider_fixture::RealtimeToolCall<'_>],
) -> Reply {
    if protocol == Protocol::Chat {
        let tool_calls = calls
            .iter()
            .map(|call| chat::ToolCall {
                id: call.call_id,
                name: call.name,
                arguments: &call.arguments,
            })
            .collect();
        Reply::Sse(vec![
            chat::chunk(
                id,
                None,
                None,
                &chat::Answer {
                    content: Some("uncommitted planning"),
                    tool_calls,
                    ..Default::default()
                },
            ),
            chat::finish(id, None, None, chat::Finish::ToolCalls),
            chat::usage_chunk(id, None, chat::Usage::new(11, 3)),
        ])
    } else {
        let events = pl_provider_fixture::responses_text_and_tool_calls(
            "uncommitted planning",
            id,
            "fixture-model",
            calls,
        );
        if protocol == Protocol::ResponsesWebSocket {
            Reply::WebSocket(events)
        } else {
            Reply::Sse(events)
        }
    }
}

fn correction_text_reply(protocol: Protocol, text: &str, id: &str) -> Reply {
    match protocol {
        Protocol::Chat => Reply::Sse(chat::reasoning_text(text, "fixture-model")),
        Protocol::ResponsesWebSocket => Reply::WebSocket(responses_text(text, id, "fixture-model")),
        Protocol::ResponsesHttp => Reply::Sse(responses_text(text, id, "fixture-model")),
        Protocol::Files | Protocol::Models | Protocol::Gemini(_) => {
            panic!("expected OpenAI inference")
        }
    }
}

#[tokio::test]
async fn thread_custom_fallback_rejection_keeps_conversion_reason_and_raw_protocol_material() {
    use any_agent::{model::ModelToolCallRejection, thread::StepInput};
    for (protocol, profile) in [
        (
            Protocol::ResponsesHttp,
            ModelTransportProfile::responses_http(),
        ),
        (
            Protocol::Chat,
            ModelTransportProfile::chat_completions_http(),
        ),
    ] {
        let raw = " { \"input\":17, \"precise\":9007199254740993 } ";
        let server = FixtureServer::start(vec![
            Step::prompt(
                protocol,
                "invalid custom input",
                0,
                correction_tool_reply(
                    protocol,
                    "rejected",
                    &[pl_provider_fixture::RealtimeToolCall {
                        item_id: "custom-item",
                        call_id: "custom-call",
                        name: "run_code",
                        arguments: raw.into(),
                    }],
                ),
            ),
            Step::prompt(
                protocol,
                "after rejection",
                1,
                correction_text_reply(protocol, "done", "done"),
            ),
        ])
        .await
        .unwrap();
        let mut info = model("fixture-model", profile);
        info.spec.capabilities.tools.custom_tools = false;
        let session = ModelFactory::new(pl_model::runtime::ThreadModel::new(
            pl_model::runtime::new_with_account_id(
                "fixture",
                pl_model::protocol::providers::openai::compatible_endpoint(
                    "fixture",
                    server.base_url(),
                ),
                info,
            )
            .unwrap(),
            None,
        ))
        .open_session()
        .await
        .unwrap();
        let count = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let thread = crate::support::start("invalid-custom".into(), session)
            .await
            .unwrap();
        let definition = pl_agent_tool::ToolDefinition::grammar(
            "run_code",
            "Fixture grammar",
            "lark",
            "start: WORD",
        )
        .unwrap();
        thread
            .register_tools(crate::native_program::controls(vec![
                bind_replay_program(&count, definition).with_presentation_contract(
                    any_agent::model::ToolPresentationContract::new("fixture.run_code@1"),
                ),
            ]))
            .await
            .unwrap();
        let output = thread
            .step(StepInput {
                turn_id: "rejection".into(),
                attempt_id: "rejected-attempt".into(),
                content: vec![ContextContent::Text {
                    text: Arc::from("invalid custom input"),
                }],
                cancellation: Default::default(),
            })
            .await
            .unwrap();
        let call = &output.tool_calls[0];
        assert_ne!(
            call.call_id, "custom-call",
            "Core identity is attempt scoped"
        );
        assert_eq!(call.tool_id, "run_code");
        assert_eq!(
            serde_json::from_str::<Value>(call.arguments.content()).unwrap(),
            serde_json::from_str::<Value>(raw).unwrap()
        );
        assert_eq!(call.arguments.format(), "application/json");
        assert_eq!(
            call.presentation_contract,
            Some(any_agent::model::ToolPresentationContract::new(
                "fixture.run_code@1",
            ))
        );
        assert_frozen_tool_bindings(&output.content, &output.tool_calls);
        let Some(ModelToolCallRejection::InvalidArguments { name, reason }) = &call.rejection
        else {
            panic!("lost conversion failure")
        };
        assert_eq!(name, "run_code");
        assert!(
            reason.contains("invalid type") && reason.contains("expected a string"),
            "lost source: {reason}"
        );
        let receipt = pl_model::runtime::model_response_receipt(&output)
            .unwrap()
            .unwrap();
        assert_eq!(
            serde_json::from_str::<Value>(&receipt.response.tool_calls[0].payload_text()).unwrap(),
            serde_json::from_str::<Value>(raw).unwrap()
        );
        assert_eq!(receipt.response.tool_calls[0].call_id, "custom-call");
        assert!(output.usage.output_tokens.is_some());
        thread
            .run_turn(replay_turn("after rejection", Default::default()))
            .await
            .unwrap();
        assert_eq!(count.load(std::sync::atomic::Ordering::Relaxed), 0);
        thread.close().await.unwrap();
        let requests = server.finish().await.unwrap();
        assert_eq!(requests[0].body["tools"][0]["type"], "function");
        let body = &requests[1].body;
        let result = if protocol == Protocol::Chat {
            body["messages"]
                .as_array()
                .unwrap()
                .iter()
                .find(|item| item["tool_call_id"] == "custom-call")
                .and_then(|item| item["content"].as_str())
                .map(std::borrow::Cow::Borrowed)
        } else {
            body["input"]
                .as_array()
                .unwrap()
                .iter()
                .find(|item| {
                    item["call_id"] == "custom-call" && item["type"] == "function_call_output"
                })
                .and_then(|item| pl_provider_fixture::responses_output_text(&item["output"]))
        }
        .expect("provider received the original call's paired rejection");
        assert_eq!(
            serde_json::from_str::<Value>(&result).unwrap()["error"]["code"],
            "invalid_argument"
        );
        assert!(requests[1].body.get("previous_response_id").is_none());
    }
}

fn replay_checkpoint_steps(protocol: Protocol, label: &str, base: usize) -> Vec<Step> {
    use pl_provider_fixture::RealtimeToolCall;

    let first = format!("{label}-tool-first");
    let last = format!("{label}-tool-resume");
    let call = |id: &str| {
        let calls = [RealtimeToolCall {
            item_id: id,
            call_id: id,
            name: "run_code",
            arguments: pl_provider_fixture::replay_tool_arguments(),
        }];
        correction_tool_reply(protocol, &format!("response-{id}"), &calls)
    };
    let completed =
        |step, reply| super::program_completion_step(protocol, "replay-tool-marker", step, reply);
    let failed = if protocol == Protocol::Chat {
        Reply::HangingSse(vec![chat::chunk(
            "unfinished",
            None,
            None,
            &chat::Answer {
                content: Some("<commentary>unfinished replay note</commentary>"),
                ..Default::default()
            },
        )])
    } else {
        let mut events = responses_text("unfinished replay note", "unfinished", "fixture-model");
        events.pop();
        events.push(response_wire::failed(
            None,
            "invalid_request_error",
            "fixture stream failed",
        ));
        if protocol == Protocol::ResponsesWebSocket {
            Reply::WebSocket(events)
        } else {
            Reply::Sse(events)
        }
    };
    vec![
        Step::prompt(
            protocol,
            format!("Replay inspect {label}"),
            base,
            call(&first),
        ),
        completed(
            base + 1,
            correction_text_reply(protocol, "original outcome", "original-final"),
        ),
        Step::prompt(
            protocol,
            format!("Replay continue {label}"),
            base + 2,
            correction_text_reply(protocol, "confirmed follow-up", "follow-up"),
        ),
        Step::prompt(protocol, format!("Replay failed {label}"), base + 3, failed),
        Step::prompt(
            protocol,
            format!("Replay resume {label}"),
            base + 4,
            call(&last),
        ),
        completed(
            base + 5,
            correction_text_reply(protocol, "restored outcome", "restored-final"),
        ),
    ]
}

#[tokio::test]
async fn tool_replay_survives_checkpoint_without_reexecuting_tools_or_failed_output() {
    let fixture = FixtureServer::start(
        [
            (Protocol::ResponsesHttp, "http"),
            (Protocol::ResponsesWebSocket, "ws"),
            (Protocol::Chat, "chat"),
        ]
        .into_iter()
        .enumerate()
        .flat_map(|(index, (protocol, label))| replay_checkpoint_steps(protocol, label, index * 6))
        .collect(),
    )
    .await
    .unwrap();
    for (label, protocol, profile) in [
        (
            "http",
            Protocol::ResponsesHttp,
            ModelTransportProfile::responses_http(),
        ),
        (
            "ws",
            Protocol::ResponsesWebSocket,
            ModelTransportProfile::responses_websocket(),
        ),
        (
            "chat",
            Protocol::Chat,
            ModelTransportProfile::chat_completions_http(),
        ),
    ] {
        let mut fixture_model = model("fixture-model", profile);
        if let pl_model::model::ProtocolModel::ChatCompletions(options) =
            &mut fixture_model.spec.binding.request.protocol
        {
            options.interleaved = Some(pl_model::model::ReasoningInterleaved {
                field: pl_model::model::reasoning_fields::REASONING_CONTENT,
            });
        }
        let mut endpoint = pl_model::protocol::providers::openai::compatible_endpoint(
            "fixture",
            fixture.base_url(),
        );
        endpoint.service_capabilities.prompt_cache.dialect = PromptCacheDialect::ExplicitKey;
        let runtime = pl_model::runtime::new_with_account_id("fixture", endpoint, fixture_model)
            .unwrap()
            .with_billing_policy(pl_model::model::BillingPolicy::NoCharge);
        let factory = ModelFactory::new(pl_model::runtime::ThreadModel::new(runtime, None));
        let count = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let contract = any_agent::model::ToolPresentationContract::new(match label {
            "http" => "future.vendor.contract@未知",
            "ws" => "generic@1",
            "chat" => "builtin.run_code@1",
            _ => unreachable!(),
        });
        let thread = crate::support::start(label.into(), factory.open_session().await.unwrap())
            .await
            .unwrap();
        thread
            .register_tools(crate::native_program::controls(vec![
                replay_registration(&count).with_presentation_contract(contract.clone()),
            ]))
            .await
            .unwrap();
        for action in ["inspect", "continue"] {
            assert_eq!(
                thread
                    .run_turn(replay_turn(
                        &format!("Replay {action} {label}"),
                        Default::default()
                    ))
                    .await
                    .unwrap_or_else(|error| panic!(
                        "{label}/{action}: {error}; diagnostics: {:?}",
                        fixture
                            .recorded()
                            .iter()
                            .filter_map(|request| request.diagnostic.clone())
                            .collect::<Vec<_>>()
                    ))
                    .outcome,
                TurnOutcome::Completed
            );
        }
        assert_eq!(count.load(std::sync::atomic::Ordering::Relaxed), 1);
        for record in thread.snapshot().context.records.iter() {
            assert_frozen_tool_bindings(&record.content, &record.tool_calls);
            for call in &record.tool_calls {
                assert_eq!(call.presentation_contract.as_ref(), Some(&contract));
            }
        }
        let responses = thread
            .snapshot()
            .context
            .records
            .iter()
            .flat_map(|record| record.content.iter())
            .filter_map(|content| match content {
                ContextContent::Opaque { payload } if payload.format() == "pl.model.assistant" => {
                    assert_eq!(
                        payload.version(),
                        8,
                        "the current frame retains source attempt and timing provenance"
                    );
                    let frame: Value = serde_json::from_str(payload.content()).unwrap();
                    Some(
                        serde_json::from_value::<pl_model::completion::CompletionResponse>(
                            frame["receipt"]["response"].clone(),
                        )
                        .unwrap(),
                    )
                }
                _ => None,
            })
            .collect::<Vec<_>>();
        assert!(!responses.is_empty());
        assert!(responses.iter().all(|response| matches!(
            response.accounting.costs.actual.value,
            CostValue::Zero {
                reason: pl_model::model::ZeroCostReason::NoCharge,
                ..
            }
        )));
        let token = CancellationToken::new();
        let failed = replay_turn(&format!("Replay failed {label}"), token.clone());
        if protocol == Protocol::Chat {
            let active = thread.clone();
            let call = tokio::spawn(async move { active.run_turn(failed).await });
            tokio::time::timeout(std::time::Duration::from_secs(5), async {
                loop {
                    if thread
                        .snapshot()
                        .model_progress
                        .as_ref()
                        .is_some_and(|progress| {
                            progress
                                .progress
                                .parts()
                                .iter()
                                .any(|part| part.text().contains("unfinished replay note"))
                        })
                    {
                        break;
                    }
                    tokio::task::yield_now().await;
                }
            })
            .await
            .unwrap();
            token.cancel();
            assert!(call.await.unwrap().is_err());
        } else {
            assert!(thread.run_turn(failed).await.is_err());
        }
        let before = thread.snapshot().context;
        assert!(
            !serde_json::to_string(&before)
                .unwrap()
                .contains("unfinished replay note")
        );
        let current = serde_json::to_vec(
            &thread
                .capture_current(tokio_util::sync::CancellationToken::new())
                .await
                .unwrap(),
        )
        .unwrap();
        thread.close().await.unwrap();
        let restored = crate::support::restore_current(
            serde_json::from_slice(&current).unwrap(),
            Some(factory.open_session().await.unwrap()),
        )
        .await
        .unwrap();
        restored
            .register_tools(crate::native_program::controls(vec![replay_registration(
                &count,
            )]))
            .await
            .unwrap();
        assert_eq!(restored.snapshot().context, before);
        for record in restored.snapshot().context.records.iter() {
            assert_frozen_tool_bindings(&record.content, &record.tool_calls);
            for call in &record.tool_calls {
                assert_eq!(call.presentation_contract.as_ref(), Some(&contract));
            }
        }
        let prompt = format!("Replay resume {label}");
        restored
            .submit_input(
                ThreadInput {
                    id: format!("replay-input-{label}"),
                    purpose: InputPurpose::Message,
                    payload: OpaquePayload::text(prompt.as_str()),
                    context: vec![ContextContent::Text {
                        text: Arc::from(prompt.as_str()),
                    }],
                },
                None,
            )
            .await
            .unwrap();
        let mut turn = replay_turn(&prompt, Default::default());
        turn.content.clear();
        let result = restored
            .resume_current(turn.turn_id, turn.max_model_steps, turn.cancellation)
            .await
            .unwrap();
        assert_eq!(result.outcome, TurnOutcome::Completed);
        assert_eq!(count.load(std::sync::atomic::Ordering::Relaxed), 2);
        let saved = serde_json::to_vec(
            &restored
                .capture_current(tokio_util::sync::CancellationToken::new())
                .await
                .unwrap(),
        )
        .unwrap();
        let final_context = restored.snapshot().context;
        restored.close().await.unwrap();
        let recheck =
            crate::support::restore_current(serde_json::from_slice(&saved).unwrap(), None)
                .await
                .unwrap();
        assert_eq!(recheck.snapshot().context, final_context);
        assert_eq!(count.load(std::sync::atomic::Ordering::Relaxed), 2);
        recheck.close().await.unwrap();
    }
    let requests = fixture.finish().await.unwrap();
    assert_eq!(requests.len(), 18);
    assert!(requests.iter().all(|request| request.accepted));
    for group in requests.as_chunks::<6>().0 {
        if group[0].path == "/v1/chat/completions" {
            assert!(
                group
                    .iter()
                    .all(|r| r.body.get("prompt_cache_key").is_none())
            );
        } else {
            let key = group[0].body["prompt_cache_key"].as_str().unwrap();
            assert!(
                group.iter().all(|r| r.body["prompt_cache_key"] == key),
                "retry and cold resume must preserve the Thread cache scope"
            );
        }
    }
    assert_ne!(
        requests[0].body["prompt_cache_key"],
        requests[6].body["prompt_cache_key"]
    );
    for group in requests.as_chunks::<6>().0 {
        let before = &group[4].body;
        assert!(before.get("previous_response_id").is_none());
        let label = match group[0].path.as_str() {
            "/v1/chat/completions" => "chat",
            _ if group[0].method == "WS" => "ws",
            _ => "http",
        };
        let first_call = format!("{label}-tool-first");
        super::assert_program_completion(&group[1].body, &first_call, "replay-tool-marker");
        super::assert_program_completion(before, &first_call, "replay-tool-marker");
        super::assert_program_completion(
            &group[5].body,
            &format!("{label}-tool-resume"),
            "replay-tool-marker",
        );
        assert!(!before.to_string().contains("unfinished replay note"));
    }
    for request in &requests {
        let wire = request.body.to_string();
        for metadata in [
            "presentationContract",
            "presentation_contract",
            "future.vendor.contract@未知",
            "generic@1",
            "builtin.exec@2",
        ] {
            assert!(
                !wire.contains(metadata),
                "host metadata leaked into provider wire"
            );
        }
    }
}

#[tokio::test]
async fn instruction_snapshots_use_only_jointly_declared_endpoint_and_model_semantics() {
    use any_agent::context::ContextRecord;
    use any_agent::thread::{ContextReplacementReason, ReplaceContext};
    use pl_model::protocol::HistoryInstructionRole;
    for (model_support, endpoint_support, append) in [
        (false, false, false),
        (true, false, false),
        (false, true, false),
        (true, true, true),
    ] {
        let fixture = FixtureServer::start(vec![
            Step::prompt(
                Protocol::ResponsesHttp,
                "snapshot-probe",
                0,
                Reply::Sse(responses_text("first", "first", "snapshot-model")),
            ),
            Step::prompt(
                Protocol::ResponsesHttp,
                "snapshot-probe",
                1,
                Reply::Sse(responses_text("second", "second", "snapshot-model")),
            ),
        ])
        .await
        .unwrap();
        let mut endpoint = pl_model::protocol::providers::openai::compatible_endpoint(
            "fixture",
            fixture.base_url(),
        );
        endpoint.service_capabilities.history_instruction_role = if endpoint_support {
            HistoryInstructionRole::Developer
        } else {
            HistoryInstructionRole::None
        };
        let mut info = model("snapshot-model", ModelTransportProfile::responses_http());
        info.spec.capabilities.instruction_snapshot_overrides = model_support;
        let session = ModelFactory::new(pl_model::runtime::ThreadModel::new(
            pl_model::runtime::new_with_account_id("fixture", endpoint, info).unwrap(),
            None,
        ))
        .open_session()
        .await
        .unwrap();
        let thread = crate::support::start("snapshot-thread".into(), session)
            .await
            .unwrap();
        let tool_count = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        thread
            .register_tools(crate::native_program::controls(vec![replay_registration(
                &tool_count,
            )]))
            .await
            .unwrap();
        let base = ContextRecord {
            tool_data: Default::default(),
            id: "initial-instructions".into(),
            turn_id: None,
            source: ContextSource::Instruction,
            content: vec![ContextContent::Text {
                text: "initial authority".into(),
            }],
            tool_calls: vec![],
        };
        thread
            .replace_context(ReplaceContext {
                expected_revision: 0,
                reason: ContextReplacementReason::Rebuild,
                records: vec![base],
            })
            .await
            .unwrap();
        for index in 0..2 {
            if index == 1 {
                let state = thread.snapshot();
                let mut records = state.context.records.to_vec();
                records.push(ContextRecord {
                    tool_data: Default::default(),
                    id: "instruction-revision".into(),
                    turn_id: None,
                    source: ContextSource::InstructionSnapshot {
                        revision: 1,
                        content_hash: any_agent::context::content_hash(b"new complete authority"),
                        replaces: None,
                    },
                    content: vec![ContextContent::Text {
                        text: "new complete authority".into(),
                    }],
                    tool_calls: vec![],
                });
                thread
                    .replace_context(ReplaceContext {
                        expected_revision: state.context.revision,
                        reason: ContextReplacementReason::Rebuild,
                        records,
                    })
                    .await
                    .unwrap();
            }
            thread
                .run_turn(TurnInput {
                    turn_id: format!("turn-{index}"),
                    attempt_prefix: format!("attempt-{index}"),
                    content: vec![ContextContent::Text {
                        text: "snapshot-probe".into(),
                    }],
                    max_model_steps: ModelStepLimit::Limited(1.try_into().unwrap()),
                    cancellation: Default::default(),
                })
                .await
                .unwrap();
        }
        thread.close().await.unwrap();
        let records = fixture.finish().await.unwrap();
        let first_input = records[0].body["input"].as_array().unwrap();
        let input = records[1].body["input"].as_array().unwrap();
        let leading = &input[0];
        assert_eq!(first_input[0]["role"], "developer");
        assert_eq!(leading["role"], "developer");
        for request in &records {
            crate::native_program::assert_controls(&request.body);
        }
        if append {
            assert_eq!(
                first_input[0], input[0],
                "the complete leading developer item must remain byte-for-byte stable"
            );
            assert!(input[..first_input.len()].starts_with(first_input));
            assert!(
                first_input
                    .iter()
                    .all(|item| !item.to_string().contains("new complete authority"))
            );
            input[first_input.len()..]
                .iter()
                .find(|item| {
                    item["role"] == "developer"
                        && item.to_string().contains("new complete authority")
                })
                .expect("new authority must be in the appended full snapshot");
        } else {
            assert!(leading.to_string().contains("new complete authority"));
            assert!(!leading.to_string().contains("initial authority"));
        }
    }
}

#[tokio::test]
async fn compaction_keeps_recent_execution_proof_without_reexecuting_the_tool() {
    use any_agent::{
        context::{ContextRecord, ContextSnapshot},
        model::{ModelRequest, ModelToolDeclaration, ToolCallMode},
        thread::{ContextReplacementReason, ReplaceContext},
    };
    use pl_model::runtime::{ThreadCompactionOptions, ThreadCompactionStrategy, ThreadModel};
    let calls = [pl_provider_fixture::RealtimeToolCall {
        item_id: "proof-output",
        call_id: "proof-call",
        name: "run_code",
        arguments: pl_provider_fixture::replay_tool_arguments(),
    }];
    let fixture = FixtureServer::start(vec![
        Step::prompt(
            Protocol::ResponsesHttp,
            "proof-task",
            0,
            Reply::Sse(pl_provider_fixture::responses_tool_calls(
                "proof-response",
                "proof-model",
                &calls,
            )),
        ),
        Step::tool_output(
            Protocol::ResponsesHttp,
            "proof-call",
            "replay-tool-marker",
            1,
            Reply::Sse(responses_text("done", "proof-final", "proof-model")),
        ),
        Step::prompt(
            Protocol::ResponsesHttp,
            "summarize proof\n\nsummary requirement",
            2,
            Reply::Sse(responses_text(
                "summary omits the execution proof",
                "proof-summary",
                "proof-model",
            )),
        ),
        Step::prompt(
            Protocol::ResponsesHttp,
            "resume-proof",
            3,
            Reply::Sse(responses_text(
                "already completed",
                "proof-resume",
                "proof-model",
            )),
        ),
    ])
    .await
    .unwrap();
    let source = ThreadModel::new(
        pl_model::runtime::new_with_account_id(
            "fixture",
            pl_model::protocol::providers::openai::compatible_endpoint("proof", fixture.base_url()),
            model("proof-model", ModelTransportProfile::responses_http()),
        )
        .unwrap(),
        None,
    );
    let factory = ModelFactory::new(source.clone());
    let thread =
        crate::support::start("proof-thread".into(), factory.open_session().await.unwrap())
            .await
            .unwrap();
    let count = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    thread
        .register_tools(crate::native_program::controls(vec![replay_registration(
            &count,
        )]))
        .await
        .unwrap();
    let definition = pl_agent_tool::ToolDefinition::json(
        "run_code",
        "Return a recorded marker",
        json!({"type":"object","properties":{"command":{"type":"string"}},"required":["command"]}),
    )
    .unwrap();
    thread
        .replace_context(ReplaceContext {
            expected_revision: 0,
            reason: ContextReplacementReason::Rebuild,
            records: vec![ContextRecord {
                tool_data: Default::default(),
                id: "delegated-task".into(),
                turn_id: None,
                source: ContextSource::AgentMessage {
                    source_id: "parent".into(),
                    purpose: any_agent::context::AgentMessageKind::Task,
                },
                content: vec![ContextContent::Text {
                    text: "explicit private task input".into(),
                }],
                tool_calls: vec![],
            }],
        })
        .await
        .unwrap();
    thread
        .run_turn(replay_turn("proof-task", Default::default()))
        .await
        .unwrap();
    let state = thread.snapshot();
    let proof_call_id = state
        .context
        .records
        .iter()
        .flat_map(|record| &record.tool_calls)
        .find(|call| call.tool_id == "run_code")
        .unwrap()
        .call_id
        .clone();
    assert_ne!(
        proof_call_id, "proof-call",
        "Core identity is attempt scoped"
    );
    let compacted = source
        .compact(
            ModelRequest {
                cache_scope_id: pl_model_types::model::CacheScopeId::for_thread("proof-thread"),
                thread_id: "proof-thread".into(),
                turn_id: "proof-task".into(),
                attempt_id: "proof-compaction".into(),
                context: state.context.clone(),
                tools: vec![ModelToolDeclaration {
                    presentation_contract: None,
                    tool_id: "run_code".into(),
                    definition,
                    allow_programmatic: false,
                }]
                .into(),
                tool_call_mode: ToolCallMode::Sequential,
                solo_tool_ids: Default::default(),
                committed_private_context: None,
                resources: None,
                cancellation: Default::default(),
                stream: None,
            },
            ThreadCompactionOptions {
                strategy: ThreadCompactionStrategy::TextSummary,
                instructions: "summarize proof".into(),
                requirement: "summary requirement".into(),
                summary_prefix: "summary".into(),
                max_output_tokens: None,
            },
        )
        .await
        .unwrap();
    let reduced = ContextSnapshot {
        revision: state.context.revision + 1,
        records: compacted.replacement.records.clone().into(),
    };
    assert_eq!(
        compacted.timing.unwrap().first_output_source,
        pl_protocol::FirstOutputSource::Incremental
    );
    assert!(
        reduced
            .records
            .iter()
            .any(|record| record.id == "delegated-task")
    );
    assert!(reduced.records.iter().any(|record| {
        record
            .tool_calls
            .iter()
            .any(|call| call.call_id == proof_call_id)
    }));
    assert!(reduced.records.iter().any(|record| matches!(&record.source, ContextSource::ToolResult { call_id, .. } if call_id == &proof_call_id)));
    thread.replace_context(compacted.replacement).await.unwrap();
    thread
        .run_turn(replay_turn("resume-proof", Default::default()))
        .await
        .unwrap();
    thread.close().await.unwrap();
    assert_eq!(count.load(std::sync::atomic::Ordering::Relaxed), 1);
    let records = fixture.finish().await.unwrap();
    let input = records[3].body["input"].as_array().unwrap();
    assert!(
        input
            .iter()
            .any(|item| item["type"] == "function_call" && item["call_id"] == "proof-call")
    );
    let output = input
        .iter()
        .find(|item| item["type"] == "function_call_output" && item["call_id"] == "proof-call")
        .unwrap();
    let receipt: Value = serde_json::from_str(
        &pl_provider_fixture::responses_output_text(&output["output"]).unwrap(),
    )
    .unwrap();
    assert_eq!(
        receipt,
        json!({"id": format!("task:{proof_call_id}"), "status": "running"})
    );
}

#[tokio::test]
async fn provider_context_overflow_is_typed_and_keeps_the_original_receipt() {
    for (protocol, transport, reply) in [
        (
            Protocol::ResponsesHttp,
            ModelTransportProfile::responses_http(),
            Reply::HttpError {
                status: 400,
                code: "context_length_exceeded".into(),
                message: "input exceeds context window".into(),
            },
        ),
        (
            Protocol::ResponsesWebSocket,
            ModelTransportProfile::responses_websocket(),
            Reply::WebSocket(vec![
                json!({"type":"error","status":400,"error":{"code":"context_length_exceeded","message":"input exceeds context window"}}),
            ]),
        ),
    ] {
        let fixture =
            FixtureServer::start(vec![Step::prompt(protocol, "oversized input", 0, reply)])
                .await
                .unwrap();
        let runtime = pl_model::runtime::new_with_account_id(
            "fixture",
            pl_model::protocol::providers::openai::endpoint(Some(fixture.base_url())),
            model("capacity-model", transport),
        )
        .unwrap()
        .with_billing_policy(pl_model::model::BillingPolicy::NoCharge);
        let session = ModelFactory::new(pl_model::runtime::ThreadModel::new(runtime, None))
            .open_session()
            .await
            .unwrap();
        let thread = crate::support::start("capacity-error".into(), session)
            .await
            .unwrap();
        let error = thread
            .run_turn(replay_turn("oversized input", CancellationToken::new()))
            .await
            .unwrap_err();
        let any_agent::thread::ThreadError::ModelRepair { primary, repair } = error else {
            panic!("expected model and repair errors on {protocol:?}, got {error:?}");
        };
        let decoded = pl_model::runtime::model_failure_receipt(&primary);
        assert_eq!(
            primary.kind,
            any_agent::model::ModelFailureKind::ContextLimit,
            "original failure on {protocol:?}: {primary:?}; decoded receipt: {decoded:?}"
        );
        assert!(
            matches!(
                repair.as_ref(),
                any_agent::thread::ThreadError::InvalidContext
            ),
            "the fixture has no context repair hook on {protocol:?}: {repair:?}"
        );
        assert!(primary.context_recovery.is_some());
        assert_eq!(
            primary.details.as_ref().unwrap().version(),
            8,
            "per-attempt settlement provenance requires the current failure receipt version"
        );
        let receipt = decoded.unwrap().unwrap();
        assert!(matches!(
            receipt.accounting.costs.actual.value,
            CostValue::Zero {
                reason: pl_model::model::ZeroCostReason::NoCharge,
                ..
            }
        ));
        let effects = thread.effects().await.unwrap();
        let effect = effects
            .iter()
            .find(|effect| {
                matches!(
                    effect.attempt.as_ref().map(|attempt| &attempt.outcome),
                    Some(AttemptOutcome::Failed(_))
                )
            })
            .unwrap();
        let records = any_agent::thread::AgentCommittedEvent {
            effect: effect.clone(),
        }
        .billing()
        .unwrap();
        let original = pl_model::runtime::model_saved_sub_attempt_receipt(
            receipt.settlements.first().unwrap(),
        )
        .unwrap();
        assert_eq!(
            original.billing.attempt.as_ref().unwrap().outcome,
            pl_model::completion::InferenceAttemptOutcome::Failed
        );
        assert_eq!(original.billing.accounting.usage, Default::default());
        assert_eq!(records, [original.billing]);
        let failure = receipt.provider_failure.unwrap();
        assert_eq!(failure.kind, pl_protocol::ProviderFailureKind::ContextLimit);
        assert_eq!(failure.code.as_deref(), Some("context_length_exceeded"));
        assert_eq!(failure.http_status, Some(400));
        assert_eq!(primary.usage.input_tokens, None);
        assert!(thread.snapshot().model_execution.is_none());
        thread.close().await.unwrap();
        let records = fixture.finish().await.unwrap();
        assert_eq!(
            records.len(),
            1,
            "failed repair must not resend {protocol:?}"
        );
        assert!(
            records[0].accepted,
            "the original oversized request was received"
        );
    }
}

#[tokio::test]
async fn native_preview_counts_unreported_tail_and_validates_the_observed_prefix() {
    use any_agent::thread::context_preparation::PreviousContextUsage;
    use any_agent::{
        context::{ContextRecord, ContextSnapshot},
        model::{ModelRequest, ToolCallMode},
    };
    use pl_model::runtime::ThreadModel;
    #[derive(Debug)]
    struct PreviewImage(Arc<[u8]>);
    impl any_agent::context::ResourceReader for PreviewImage {
        async fn read(
            &self,
            _: any_agent::context::ResourceReference,
            _: CancellationToken,
        ) -> Result<Arc<[u8]>, any_agent::context::ResourceReadError> {
            Ok(self.0.clone())
        }
    }
    let checkpoint_item = json!({"type":"compaction","encrypted_content":"capacity-native"});
    let fixture = FixtureServer::start(vec![
        Step::prompt(
            Protocol::ResponsesHttp,
            "old-input",
            0,
            Reply::Sse(responses_text(
                "retained output",
                "capacity-output",
                "capacity-model",
            )),
        ),
        Step::prompt(
            Protocol::ResponsesHttp,
            "old-input",
            1,
            Reply::Sse(vec![
                response_wire::done(None, &checkpoint_item),
                response_wire::completed(
                    "capacity-compaction",
                    None,
                    Some(&[checkpoint_item]),
                    None,
                ),
            ]),
        ),
        Step::prompt(
            Protocol::ResponsesHttp,
            "measured-input",
            2,
            Reply::Sse(responses_text(
                "retained output",
                "measured-output",
                "capacity-model",
            )),
        ),
    ])
    .await
    .unwrap();
    let mut endpoint =
        pl_model::protocol::providers::openai::compatible_endpoint("capacity", fixture.base_url());
    endpoint.service_capabilities.remote_compaction = true;
    endpoint.service_capabilities.prompt_cache.dialect = PromptCacheDialect::ExplicitKey;
    let mut info = model("capacity-model", ModelTransportProfile::responses_http());
    info.spec
        .capabilities
        .input
        .push(pl_model::model::ModelInputCapability::media(
            pl_model::model::ModelModality::Image,
            vec![pl_model::model::ModelInputSource::Local],
        ));
    info.spec
        .binding
        .request
        .media
        .push(pl_model::model::ModelMediaInputProfile {
            modality: pl_model::model::ModelModality::Image,
            wire: pl_model::model::MediaWireFormat::ResponsesInputImage,
            first_send: vec![pl_model::model::MediaRepresentation::DataUrl],
            replay: vec![pl_model::model::MediaRepresentation::DataUrl],
        });
    let source = ThreadModel::new(
        pl_model::runtime::new_with_account_id("fixture", endpoint, info).unwrap(),
        None,
    );
    let mut session = ModelFactory::new(source.clone())
        .open_session()
        .await
        .unwrap();
    let mut request = ModelRequest {
        cache_scope_id: pl_model_types::model::CacheScopeId::for_thread("capacity-thread"),
        thread_id: "capacity-thread".into(),
        turn_id: "old-turn".into(),
        attempt_id: "old-attempt".into(),
        context: ContextSnapshot {
            revision: 1,
            records: vec![ContextRecord {
                tool_data: Default::default(),
                id: "old-input".into(),
                turn_id: Some("old-turn".into()),
                source: ContextSource::User,
                content: vec![ContextContent::Text {
                    text: "old-input".into(),
                }],
                tool_calls: vec![],
            }]
            .into(),
        },
        tools: Default::default(),
        tool_call_mode: ToolCallMode::Sequential,
        solo_tool_ids: Default::default(),
        committed_private_context: None,
        resources: None,
        cancellation: Default::default(),
        stream: None,
    };
    let call = session.prepare(request.clone()).await.unwrap();
    call.execute().await.unwrap();
    session.close().await.unwrap();
    let mut compact_request = request.clone();
    compact_request.thread_id = "branch-compacting".into();
    let mut compacted = source
        .compact(
            compact_request,
            pl_model::runtime::ThreadCompactionOptions {
                strategy: pl_model::runtime::ThreadCompactionStrategy::PreferNative,
                instructions: "compact".into(),
                requirement: "compact".into(),
                summary_prefix: "summary".into(),
                max_output_tokens: None,
            },
        )
        .await
        .unwrap();
    // Obtain an actual core prefix/tool-plan proof after installing a native checkpoint.
    let thread = crate::support::start(
        "capacity-thread".into(),
        ModelFactory::new(source.clone())
            .open_session()
            .await
            .unwrap(),
    )
    .await
    .unwrap();
    compacted.replacement.expected_revision = 0;
    thread.replace_context(compacted.replacement).await.unwrap();
    thread
        .run_turn(replay_turn("measured-input", CancellationToken::new()))
        .await
        .unwrap();
    let state = thread.snapshot();
    let mut previous = PreviousContextUsage {
        usage: state.last_attempt_usage.clone().unwrap(),
        origin: state.last_attempt_usage_origin.clone().unwrap(),
    };
    let mut records = state.context.records.to_vec();
    request.tool_call_mode = ToolCallMode::Parallel;
    let mut tools = crate::native_program::controls(Vec::new());
    tools.sort_by(|left, right| left.tool_id().cmp(right.tool_id()));
    request.tools = tools
        .iter()
        .map(|tool| tool.declaration().clone())
        .collect::<Vec<_>>()
        .into();
    thread.close().await.unwrap();
    records.push(ContextRecord {
        tool_data: Default::default(),
        id: "new-input".into(),
        turn_id: Some("new-turn".into()),
        source: ContextSource::User,
        content: vec![ContextContent::Text {
            text: "01234567".into(),
        }],
        tool_calls: vec![],
    });
    request.context.records = records.into();
    assert!(
        source
            .estimate_input(&request, None)
            .await
            .unwrap()
            .unwrap()
            .tokens
            > 0
    );
    assert_eq!(
        source
            .estimate_input(&request, Some(&previous))
            .await
            .unwrap()
            .unwrap()
            .tokens,
        18
    );
    assert_eq!(
        source
            .estimate_input(&request, Some(&previous))
            .await
            .unwrap()
            .unwrap()
            .accuracy,
        any_agent::model::EstimateAccuracy::Approximate
    );
    previous.usage.output_tokens = None;
    previous.usage.total_tokens = None;
    assert_eq!(
        source
            .estimate_input(&request, Some(&previous))
            .await
            .unwrap()
            .unwrap()
            .tokens,
        13
    );
    // A retained resource descriptor must not erase the measured prefix's capacity signal.
    let mut records = request.context.records.to_vec();
    records
        .last_mut()
        .unwrap()
        .content
        .push(ContextContent::Resource {
            reference: any_agent::context::ResourceReference::new(
                "new-resource".into(),
                16,
                "image/png".into(),
            )
            .unwrap(),
        });
    request.context.records = records.into();
    assert!(
        source
            .estimate_input(&request, Some(&previous))
            .await
            .unwrap()
            .unwrap()
            .tokens
            >= 11
    );
    let bytes = tiny_png();
    let reference = any_agent::context::ResourceReference::new(
        "new-image".into(),
        bytes.len() as u64,
        "image/png".into(),
    )
    .unwrap();
    request.resources = Some(any_agent::context::ResourceAccess::new(PreviewImage(
        bytes.into(),
    )));
    let mut records = request.context.records.to_vec();
    records
        .last_mut()
        .unwrap()
        .content
        .push(pl_model::runtime::attachment_content(reference, AttachmentModality::Image).unwrap());
    request.context.records = records.into();
    assert!(
        source
            .estimate_input(&request, Some(&previous))
            .await
            .unwrap()
            .unwrap()
            .tokens
            >= 11
    );
    previous.origin.binding.route_identity = Some("another-route".into());
    let recomputed = source
        .estimate_input(&request, None)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(
        recomputed.accuracy,
        any_agent::model::EstimateAccuracy::LowerBound
    );
    assert_eq!(
        source
            .estimate_input(&request, Some(&previous))
            .await
            .unwrap(),
        Some(recomputed)
    );
    let requests = fixture.finish().await.unwrap();
    let key = requests[0].body["prompt_cache_key"].as_str().unwrap();
    assert_eq!(requests[1].body["prompt_cache_key"], key);
}

#[tokio::test]
async fn conversation_fork_inherits_only_history_and_selected_cache_affinity() {
    use any_agent::thread::context_preparation::{
        ContextPreparation, ContextPreparationHook, ContextPreparationRequest, ContextPreparer,
    };
    use any_agent::{AgentState, ForkCachePolicy};
    #[derive(Debug)]
    struct ObserveScope(Arc<std::sync::OnceLock<(String, any_agent::model::CacheScopeId)>>);
    impl ContextPreparationHook for ObserveScope {
        async fn before_step(&self, request: ContextPreparationRequest) -> ContextPreparation {
            self.0
                .set((request.model.thread_id, request.model.cache_scope_id))
                .unwrap();
            ContextPreparation::Unchanged
        }
    }
    let fixture = FixtureServer::start(
        ["parent", "shared", "resumed", "grandchild", "independent"]
            .into_iter()
            .enumerate()
            .map(|(index, prompt)| {
                Step::prompt(
                    Protocol::ResponsesHttp,
                    prompt,
                    index,
                    Reply::Sse(responses_text(
                        "answer",
                        &format!("response-{index}"),
                        "fixture-model",
                    )),
                )
            })
            .collect(),
    )
    .await
    .unwrap();
    let mut endpoint =
        pl_model::protocol::providers::openai::compatible_endpoint("fixture", fixture.base_url());
    endpoint.service_capabilities.prompt_cache.dialect = PromptCacheDialect::ExplicitKey;
    let runtime = pl_model::runtime::new_with_account_id(
        "fixture",
        endpoint,
        model("fixture-model", ModelTransportProfile::responses_http()),
    )
    .unwrap();
    let factory = ModelFactory::new(pl_model::runtime::ThreadModel::new(runtime, None));
    let parent =
        crate::support::start_current("root".into(), Some(factory.open_session().await.unwrap()))
            .await
            .unwrap();
    parent
        .run_turn(replay_turn("parent", CancellationToken::new()))
        .await
        .unwrap();
    let saved = parent.export_state().await.unwrap();
    parent.close().await.unwrap();
    let original = saved.clone().into_current();
    assert!(!original.state.context.records.is_empty());
    assert!(
        saved
            .fork_conversation("root".into(), ForkCachePolicy::Inherit)
            .is_err()
    );
    let shared = saved
        .fork_conversation("branch".into(), ForkCachePolicy::Inherit)
        .unwrap();
    let branch = shared.clone().into_current();
    assert_eq!(branch.state.context, original.state.context);
    assert!(branch.state.last_attempt_usage.is_none());
    assert!(branch.state.private_context.is_none());
    let run = async |state: AgentState, prompt: &str| {
        let bytes = serde_json::to_vec(&state).unwrap();
        let current = AgentState::from_json(&bytes, state.id())
            .unwrap()
            .into_current();
        let expected = (state.id().to_owned(), current.cache_scope_id());
        let host =
            crate::support::restore_current(current, Some(factory.open_session().await.unwrap()))
                .await
                .unwrap();
        let observed = Arc::new(std::sync::OnceLock::new());
        host.set_context_preparation(Some(ContextPreparer::new(ObserveScope(observed.clone()))))
            .await
            .unwrap();
        let turn = replay_turn(prompt, CancellationToken::new());
        host.submit_input(
            ThreadInput {
                id: format!("input-{prompt}"),
                purpose: InputPurpose::Message,
                payload: OpaquePayload::text(prompt),
                context: turn.content,
            },
            None,
        )
        .await
        .unwrap();
        let result = host
            .resume_current(turn.turn_id, turn.max_model_steps, turn.cancellation)
            .await
            .unwrap();
        assert_eq!(result.outcome, TurnOutcome::Completed);
        assert_eq!(observed.get(), Some(&expected));
        let after = host.export_state().await.unwrap();
        assert_eq!(after.id(), state.id());
        host.close().await.unwrap();
        after
    };
    let after = run(shared, "shared").await;
    let grandchild = after
        .fork_conversation("leaf".into(), ForkCachePolicy::Inherit)
        .unwrap();
    run(after, "resumed").await;
    run(grandchild, "grandchild").await;
    run(
        saved
            .fork_conversation("separate".into(), ForkCachePolicy::Independent)
            .unwrap(),
        "independent",
    )
    .await;
    let requests = fixture.finish().await.unwrap();
    assert_eq!(requests.len(), 5);
    let key = requests[0].body["prompt_cache_key"].as_str().unwrap();
    for request in &requests[1..4] {
        assert_eq!(request.body["prompt_cache_key"], key);
    }
    assert_ne!(requests[4].body["prompt_cache_key"].as_str().unwrap(), key);
    let inputs = |i: usize| requests[i].body["input"].as_array().unwrap();
    assert!(inputs(1).starts_with(inputs(0)));
    assert_eq!(
        inputs(1)[..inputs(1).len() - 1],
        inputs(4)[..inputs(4).len() - 1]
    );
    assert!(inputs(2).starts_with(inputs(1)));
    assert!(inputs(3).starts_with(inputs(1)));
}

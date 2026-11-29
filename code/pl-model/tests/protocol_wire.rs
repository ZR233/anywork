use pl_core::{
    context::{ContextContent, ContextSource, OpaquePayload},
    model::ModelFactory,
    thread::{
        AttemptOutcome, ModelStepLimit, ThreadHandle, TurnInput, TurnOutcome,
        current::CurrentError,
        input::{InputPurpose, ThreadInput},
    },
};
use pl_model::completion::ModelTextChannel;
use pl_model::completion::{ToolCallCaller, ToolResultRecord};
use pl_model::model::PricingOutcome;
use pl_model::{
    completion::{
        AttachmentInput, AttachmentModality, AttachmentSource, CompletionPresentationItemKind,
        CompletionPresentationPartKind, CompletionRequest, CompletionTraceContext, ContentPart,
        HostedWebSearchOptions, Message, MessageContent, MessageRole, ModelContextItem,
        ReasoningConfig, ReasoningSummary, ToolCallKind, ToolSpec,
    },
    config::builtin_account_catalog,
    model::{ModelDefinition, ModelParameter, ModelTransportProfile, default_models, wire_set_one},
    protocol::{ApplyPatchToolType, PromptCacheDialect, ToolWirePolicy},
    runtime::{CancellationToken, ModelInvocationContext, ModelSession, PromptCacheScope},
};
use pl_provider_fixture::{
    FixtureServer, GUI_PROMPT, Protocol, Reply, RequestMatch, Step, gui_script, responses_text,
};
use pretty_assertions::assert_eq;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::sync::Arc;

fn user(text: &str) -> Message {
    Message {
        presentation: Default::default(),
        role: MessageRole::User,
        content: MessageContent::text(text),
        reasoning_content: None,
        tool_calls: None,
        tool_result: None,
        metadata: Default::default(),
    }
}

fn assert_frozen_tool_bindings(
    content: &[ContextContent],
    calls: &[pl_core::model::ModelToolCall],
) {
    let mut frames = 0;
    for content in content {
        if let ContextContent::Opaque { payload } = content
            && payload.format() == "pl.model.assistant"
        {
            frames += 1;
            let frame: Value = serde_json::from_str(payload.content()).unwrap();
            let bindings: Vec<pl_core::model::ModelToolCall> =
                serde_json::from_value(frame["bindings"].clone()).unwrap();
            assert_eq!(bindings, calls);
        }
    }
    if !calls.is_empty() {
        assert_eq!(frames, 1, "tool calls require their same-source frame");
    }
}

#[test]
fn selectable_models_still_reject_unsupported_tools_before_io() {
    let mut model = ModelDefinition::compatible("selectable-text-model");
    model.extra.capabilities.tools.function_calling = false;
    let runtime = pl_model::runtime::new_with_account_id(
        "fixture",
        pl_model::protocol::providers::openai::compatible_endpoint("fixture", "http://127.0.0.1:1"),
        model,
    )
    .unwrap();
    let request = CompletionRequest::builder()
        .messages(vec![user("hello")])
        .build();
    assert!(runtime.prepare_request(request).is_ok());
    let request = CompletionRequest::builder()
        .messages(vec![user("hello")])
        .tools(vec![pl_model::completion::tool_definition_to_spec(
            &pl_agent_tool::ToolDefinition::json("lookup", "Lookup", json!({"type":"object"}))
                .unwrap(),
            pl_model::completion::ToolCallPolicy::DirectOnly,
        )])
        .build();
    assert!(
        matches!(runtime.prepare_request(request), Err(pl_protocol::PureError::ConfigError(message)) if message == "model selectable-text-model does not support function calling")
    );
}

#[test]
fn retained_media_is_validated_before_model_admission() {
    use pl_core::context::ResourceReference;
    use pl_model::model::{
        MediaRepresentation, MediaWireFormat, ModelInputCapability, ModelInputSource,
        ModelMediaInputProfile, ModelModality,
    };
    use pl_model::runtime::{attachment_content, validate_attachment_content};
    let content = attachment_content(
        ResourceReference::new(
            "retained-image".into(),
            format!("sha256:{}", "0".repeat(64)),
            16,
            "image/png".into(),
        )
        .unwrap(),
        AttachmentModality::Image,
    )
    .unwrap();
    let ContextContent::Media { payload } = &content else {
        panic!("attachment author must classify media explicitly");
    };
    let opaque = ContextContent::Opaque {
        payload: payload.clone(),
    };
    let mut model = ModelDefinition::compatible("media-admission");
    assert!(validate_attachment_content([&content], &model).is_err());
    validate_attachment_content([&opaque], &model).unwrap();
    let mut capability =
        ModelInputCapability::media(ModelModality::Image, vec![ModelInputSource::Local]);
    capability.limits.max_count = Some(1);
    model.extra.capabilities.input.push(capability);
    model
        .extra
        .binding
        .request
        .media
        .push(ModelMediaInputProfile {
            modality: ModelModality::Image,
            wire: MediaWireFormat::ChatImageUrl,
            first_send: vec![MediaRepresentation::DataUrl],
            replay: vec![MediaRepresentation::DataUrl],
        });
    validate_attachment_content([&content], &model).unwrap();
    // One historical reference plus the new input counts twice even with shared bytes.
    assert!(validate_attachment_content([&content, &content], &model).is_err());
    model.extra.binding.request.media[0].replay = vec![MediaRepresentation::RemoteUrl];
    assert!(validate_attachment_content([&content], &model).is_err());
}

#[tokio::test]
async fn context_preview_includes_frozen_hosted_solo_tools_and_pending_input() {
    use pl_core::{
        context::{ContextRecord, ContextSnapshot},
        model::{ModelRequest, ModelToolDeclaration, ToolCallMode},
    };
    use pl_model::runtime::{HostedTool, ThreadModel};
    let mut endpoint =
        pl_model::protocol::providers::openai::compatible_endpoint("preview", "http://127.0.0.1:1");
    endpoint.service_capabilities.web_search.hosted_responses = true;
    let mut info = model("preview-model", ModelTransportProfile::responses_http());
    info.extra.capabilities.web_search = true;
    let plain = ThreadModel::new(
        pl_model::runtime::new_with_account_id("preview", endpoint, info).unwrap(),
        None,
    );
    let hosted = plain.clone().with_hosted_tools(vec![HostedTool::WebSearch(
        HostedWebSearchOptions::OpenAi {
            external_web_access: false,
            indexed_web_access: None,
            filters: None,
            user_location: None,
            search_context_size: None,
            search_content_types: None,
        },
    )]);
    let mut request = ModelRequest {
        thread_id: "preview-thread".into(),
        turn_id: "pending-turn".into(),
        attempt_id: "preview-attempt".into(),
        context: ContextSnapshot {
            revision: 2,
            records: vec![ContextRecord {
                tool_data: Default::default(),
                id: "retained".into(),
                turn_id: None,
                source: ContextSource::User,
                content: vec![ContextContent::Text {
                    text: "retained task".into(),
                }],
                tool_calls: vec![],
            }]
            .into(),
        },
        tools: vec![ModelToolDeclaration {
            presentation_contract: None,
            tool_id: "edit".into(),
            declaration: pl_model::runtime::thread_tool_declaration(
                &pl_model::completion::tool_definition_to_spec(
                    &pl_agent_tool::ToolDefinition::json(
                        "edit",
                        "Edit a document",
                        json!({"type":"object"}),
                    )
                    .unwrap(),
                    pl_model::completion::ToolCallPolicy::DirectOnly,
                ),
            )
            .unwrap(),
        }]
        .into(),
        tool_call_mode: ToolCallMode::Parallel,
        solo_tool_ids: Default::default(),
        committed_private_context: None,
        resources: None,
        cancellation: Default::default(),
        progress: None,
        members: None,
    };
    let base = plain.estimate_input(&request, None).await.unwrap().unwrap();
    let with_hosted = hosted
        .estimate_input(&request, None)
        .await
        .unwrap()
        .unwrap();
    assert!(with_hosted.tokens > base.tokens);
    request.solo_tool_ids = vec!["edit".into()].into();
    let with_solo = hosted
        .estimate_input(&request, None)
        .await
        .unwrap()
        .unwrap();
    assert!(with_solo.tokens > with_hosted.tokens);
    let mut records = request.context.records.to_vec();
    records.push(ContextRecord {
        tool_data: Default::default(),
        id: "pending-input".into(),
        turn_id: Some("pending-turn".into()),
        source: ContextSource::User,
        content: vec![ContextContent::Text {
            text: "pending material ".repeat(100).into(),
        }],
        tool_calls: vec![],
    });
    request.context.records = records.into();
    let preview = hosted
        .estimate_input(&request, None)
        .await
        .unwrap()
        .unwrap();
    assert!(preview.tokens > with_solo.tokens);
    let mut session = ModelFactory::new(hosted).open_session().await.unwrap();
    let prepared = session.prepare(request).await.unwrap();
    assert_eq!(prepared.input_estimate(), Some(preview));
    // Preparation/preview must not perform provider I/O; this endpoint cannot accept requests.
    drop(prepared);
    session.close().await.unwrap();
}

fn request(prompt: &str) -> CompletionRequest {
    CompletionRequest::builder()
        .messages(vec![user(prompt)])
        .build()
}

fn model(model_id: &str, profile: ModelTransportProfile) -> ModelDefinition {
    let mut model = ModelDefinition::compatible(model_id);
    model.extra.binding.set_transport(profile);
    model
}

fn tiered_model(model_id: &str, profile: ModelTransportProfile, tier: &str) -> ModelDefinition {
    let mut model = model(model_id, profile);
    model.extra.parameters.push(ModelParameter {
        name: "service_tier".into(),
        label: None,
        default: None,
        candidates: vec![tier.into()],
        candidate_display_names: Default::default(),
        wire: [(tier.into(), wire_set_one("service_tier", tier))].into(),
    });
    model
}

fn custom_tool_model() -> ModelDefinition {
    let mut info = model(
        "custom-tool-fixture",
        ModelTransportProfile::responses_http(),
    );
    info.extra.capabilities.tools.custom_tools = true;
    info.extra.capabilities.tools.freeform_tools = true;
    info
}

fn apply_patch_declaration() -> ToolSpec {
    pl_model::completion::tool_definition_to_spec(&pl_agent_tool::ToolDefinition::grammar(
        "apply_patch",
        "The `apply_patch` tool can be used to edit files. This is a FREEFORM tool, so do not wrap the patch in JSON.",
        "lark",
        r#"start: "*** Begin Patch\n" "*** Add File: notes.txt\n" "+hello\n" "*** End Patch""#,
    ).unwrap(), pl_model::completion::ToolCallPolicy::DirectOnly)
}

/// Reconstruct the pre-migration (HEAD) native checkpoint binding from the frozen current one.
fn head_native_binding(current: &Value) -> Value {
    let adapter = match current["protocol"].as_str().expect("vendor protocol") {
        "open_ai" => "openAi",
        "deep_seek" => "deepSeek",
        "zhipu" => "zhipu",
        "mi_mo" => "miMo",
        "xai" => "xai",
        "open_ai_compatible" => "openAiCompatible",
        other => panic!("unexpected protocol {other}"),
    };
    json!({
        "providerInstanceId": current["accountId"],
        "requestedModel": current["modelId"],
        "adapter": adapter,
        "protocol": current["wireApi"],
        "isolation": current["isolation"],
        "purpose": current["purpose"],
        "contextWindow": current["contextWindow"],
        "maxContextWindow": current["maxContextWindow"],
        "autoCompactLimit": current["autoCompactLimit"],
    })
}

fn bundled(model_id: &str) -> ModelDefinition {
    default_models()
        .unwrap()
        .into_iter()
        .find(|model| model.base.slug == model_id)
        .unwrap()
}

async fn complete(
    fixture: &FixtureServer,
    model: ModelDefinition,
    request: CompletionRequest,
    session: ModelSession,
) -> pl_model::completion::CompletionResponse {
    let runtime = pl_model::runtime::new_with_account_id(
        "fixture",
        pl_model::protocol::providers::openai::compatible_endpoint("fixture", fixture.base_url()),
        model,
    )
    .unwrap();
    runtime
        .complete(request, ModelInvocationContext::in_memory(session))
        .await
        .unwrap()
}

fn chat_events(text: &str, model: &str) -> Vec<Value> {
    vec![
        json!({"id":"chat-1","model":model,"choices":[{"delta":{"reasoning_content":"thinking "},"finish_reason":null}]}),
        json!({"id":"chat-1","model":model,"choices":[{"delta":{"content":text},"finish_reason":null}]}),
        json!({"id":"chat-1","model":model,"choices":[{"delta":{},"finish_reason":"stop"}]}),
        json!({"id":"chat-1","model":model,"choices":[],"usage":{"prompt_tokens":17,"completion_tokens":7,"total_tokens":24,"prompt_tokens_details":{"cached_tokens":3},"completion_tokens_details":{"reasoning_tokens":2}}}),
    ]
}

fn image_request(prompt: &str, bytes: Vec<u8>) -> CompletionRequest {
    attachment_request(
        prompt,
        bytes,
        AttachmentModality::Image,
        "tiny.png",
        "image/png",
    )
}

fn attachment_request(
    prompt: &str,
    bytes: Vec<u8>,
    modality: AttachmentModality,
    name: &str,
    mime: &str,
) -> CompletionRequest {
    let message = Message {
        content: MessageContent::new(vec![
            ContentPart::Text {
                text: prompt.into(),
            },
            ContentPart::Attachment {
                attachment_id: "image-1".into(),
                modality,
                media_type: mime.into(),
                filename: Some(name.into()),
            },
        ]),
        ..user("")
    };
    CompletionRequest::builder()
        .messages(vec![message])
        .attachments(vec![AttachmentInput {
            attachment_id: "image-1".into(),
            modality,
            media_type: mime.into(),
            filename: Some(name.into()),
            source: AttachmentSource::Bytes {
                bytes: Arc::from(bytes),
            },
        }])
        .build()
}

fn tiny_png() -> Vec<u8> {
    let mut image = std::io::Cursor::new(Vec::new());
    image::DynamicImage::new_rgb8(1, 1)
        .write_to(&mut image, image::ImageFormat::Png)
        .unwrap();
    image.into_inner()
}

#[tokio::test]
async fn responses_files_use_native_file_parts_and_preserve_the_reliable_bytes() {
    use base64::Engine;
    use pl_model::model::{MediaRepresentation, MediaWireFormat, ModelModality};
    for (protocol, transport) in [
        (
            Protocol::ResponsesHttp,
            ModelTransportProfile::responses_http(),
        ),
        (
            Protocol::ResponsesWebSocket,
            ModelTransportProfile::responses_websocket(),
        ),
    ] {
        let events = responses_text("file received", "file-response", "gpt-6.1-terra");
        let reply = if protocol == Protocol::ResponsesWebSocket {
            Reply::WebSocket(events)
        } else {
            Reply::Sse(events)
        };
        let fixture =
            FixtureServer::start(vec![Step::prompt(protocol, "read retained file", 0, reply)])
                .await
                .unwrap();
        let mut info = bundled("gpt-6.1-terra");
        info.extra.binding.set_transport(transport);
        assert!(
            info.extra
                .capabilities
                .supports_input_modality(ModelModality::File)
        );
        assert!(info.extra.binding.request.media.iter().any(|media| {
            media.modality == ModelModality::File
                && media.wire == MediaWireFormat::ResponsesInputFile
                && media.first_send.contains(&MediaRepresentation::DataUrl)
                && media.replay.contains(&MediaRepresentation::DataUrl)
        }));
        let bytes = "中文文件正文-PR138".as_bytes();
        let request = CompletionRequest::builder()
            .messages(vec![Message {
                content: MessageContent::new(vec![
                    ContentPart::Text {
                        text: "read retained file".into(),
                    },
                    ContentPart::Attachment {
                        attachment_id: "file-1".into(),
                        modality: AttachmentModality::File,
                        media_type: "text/plain".into(),
                        filename: Some("证据.txt".into()),
                    },
                ]),
                ..user("")
            }])
            .attachments(vec![AttachmentInput {
                attachment_id: "file-1".into(),
                modality: AttachmentModality::File,
                media_type: "text/plain".into(),
                filename: Some("证据.txt".into()),
                source: AttachmentSource::Bytes {
                    bytes: Arc::from(bytes),
                },
            }])
            .build();
        let response = complete(&fixture, info, request, ModelSession::default()).await;
        assert_eq!(response.content.as_deref(), Some("file received"));
        let requests = fixture.finish().await.unwrap();
        let part = &requests[0].body["input"][0]["content"][1];
        assert_eq!(part["type"], "input_file");
        assert_eq!(part["filename"], "证据.txt");
        let encoded = part["file_data"]
            .as_str()
            .unwrap()
            .strip_prefix("data:text/plain;base64,")
            .unwrap();
        assert_eq!(
            base64::engine::general_purpose::STANDARD
                .decode(encoded)
                .unwrap(),
            bytes
        );
        assert!(part.get("image_url").is_none());
        assert!(part.get("file_id").is_none());
    }
}

#[tokio::test]
async fn provider_reported_usage_is_committed_to_core_effects() {
    let mut events = responses_text("cross-crate answer", "thread-response", "core-fixture");
    events.last_mut().unwrap()["response"]["usage"]["total_tokens"] = json!(16);
    let fixture = FixtureServer::start(vec![Step::prompt(
        Protocol::ResponsesHttp,
        "cross-crate request",
        0,
        Reply::Sse(events),
    )])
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
    let thread = ThreadHandle::start("fixture-thread".into(), session).unwrap();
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
    assert!(effects.iter().any(|effect| {
        matches!(
            effect.attempt.as_ref().map(|attempt| &attempt.outcome),
            Some(AttemptOutcome::Committed(output)) if output.usage.total_tokens == Some(16)
        )
    }));
    thread.close().await.unwrap();
    fixture.finish().await.unwrap();
}

#[tokio::test]
async fn commentary_only_responses_continue_until_final_or_step_limit() {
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
        for limit in [1, 2] {
            let commentary = json!({"id":"planning-progress","type":"message","role":"assistant","phase":"commentary","status":"completed","content":[{"type":"output_text","text":"调查完成，接下来提交计划。","annotations":[]}]});
            let first = if protocol == Protocol::Chat {
                chat_events(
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
            let mut script = vec![Step::prompt(protocol, "plan the task", 0, wrap(first))];
            if limit == 2 {
                let mut next = Step::prompt(
                    protocol,
                    "plan the task",
                    1,
                    wrap(if protocol == Protocol::Chat {
                        chat_events("final answer", "planning-fixture")
                    } else {
                        responses_text(
                            "final answer",
                            "planning-final-response",
                            "planning-fixture",
                        )
                    }),
                );
                if protocol == Protocol::ResponsesWebSocket {
                    next.request = RequestMatch::EmptyContinuation {
                        previous_response_id: "planning-progress-response".into(),
                        step: 1,
                    };
                }
                script.push(next);
            }
            let fixture = FixtureServer::start(script).await.unwrap();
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
            let thread = ThreadHandle::start("planning-thread".into(), session).unwrap();
            let completion = thread
                .run_turn(TurnInput {
                    turn_id: "planning-turn".into(),
                    attempt_prefix: "planning-attempt".into(),
                    content: vec![ContextContent::Text {
                        text: Arc::from("plan the task"),
                    }],
                    max_model_steps: ModelStepLimit::Limited(limit.try_into().unwrap()),
                    cancellation: Default::default(),
                })
                .await
                .unwrap();
            assert_eq!(completion.model_steps, limit);
            assert_eq!(
                completion.outcome,
                if limit == 1 {
                    TurnOutcome::StepLimit
                } else {
                    TurnOutcome::Completed
                }
            );
            if limit == 1 {
                assert!(thread.snapshot().continuation.is_some());
            }
            let effects = thread.effects().await.unwrap();
            assert!(effects.iter().any(|effect| matches!(
                effect.attempt.as_ref().map(|attempt| &attempt.outcome),
                Some(AttemptOutcome::Committed(output))
                    if output.turn_action == pl_core::model::ModelTurnAction::Continue
            )));
            thread.close().await.unwrap();
            let requests = fixture.finish().await.unwrap();
            assert_eq!(requests.len(), limit as usize);
            if limit == 2 {
                if protocol == Protocol::Chat {
                    let messages = requests[1].body["messages"].as_array().unwrap();
                    assert_eq!(
                        messages
                            .iter()
                            .filter(|message| message["role"] == "user")
                            .count(),
                        1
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
            chat_events(raw_chat, "replay-fixture")
        } else {
            let mut events = vec![json!({"type":"response.created","response":{"id":"replay-1"}})];
            for (index, item) in output.iter().enumerate() {
                events.push(
                    json!({"type":"response.output_item.added","output_index":index,"item":item}),
                );
                events.push(
                    json!({"type":"response.output_item.done","output_index":index,"item":item}),
                );
            }
            events.push(json!({"type":"response.completed","response":{"id":"replay-1","output":output,"usage":{"input_tokens":10,"output_tokens":3}}}));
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
            chat_events("done", "replay-fixture")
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
                    chat_events("resumed", "replay-fixture")
                } else {
                    responses_text("resumed", "replay-3", "replay-fixture")
                }),
            ),
            Step::prompt(
                protocol,
                "resume again",
                3,
                wrap(if protocol == Protocol::Chat {
                    chat_events("resumed again", "replay-fixture")
                } else {
                    responses_text("resumed again", "replay-4", "replay-fixture")
                }),
            ),
        ])
        .await
        .unwrap();
        let mut replay_model = model("replay-fixture", profile);
        replay_model.extra.capabilities.interleaved = Some(pl_model::model::ReasoningInterleaved {
            field: pl_model::model::reasoning_fields::REASONING_CONTENT,
        });
        let runtime = pl_model::runtime::new_with_account_id(
            "fixture",
            pl_model::protocol::providers::openai::compatible_endpoint(
                "fixture",
                fixture.base_url(),
            ),
            replay_model,
        )
        .unwrap();
        let factory = ModelFactory::new(
            pl_model::runtime::ThreadModel::new(runtime, None).with_in_memory_settlement(),
        );
        let session = factory.open_session().await.unwrap();
        let thread = ThreadHandle::start("replay-thread".into(), session).unwrap();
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
        let restored = ThreadHandle::restore_current(
            serde_json::from_slice(&saved).unwrap(),
            Some(factory.open_session().await.unwrap()),
        )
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
async fn restored_cross_provider_native_reasoning_fails_before_send_without_losing_context() {
    let output = vec![
        json!({"id":"source-reason","type":"reasoning","summary":[],"encrypted_content":"source-encrypted","status":"completed"}),
        json!({"id":"source-message","type":"message","role":"assistant","phase":"final_answer","status":"completed","content":[{"type":"output_text","text":"Provider A answer.","annotations":[]}]}),
    ];
    let mut source_events =
        vec![json!({"type":"response.created","response":{"id":"source-response"}})];
    for (index, item) in output.iter().enumerate() {
        source_events
            .push(json!({"type":"response.output_item.added","output_index":index,"item":item}));
        source_events
            .push(json!({"type":"response.output_item.done","output_index":index,"item":item}));
    }
    source_events.push(json!({"type":"response.completed","response":{"id":"source-response","output":output,"usage":{"input_tokens":5,"output_tokens":2}}}));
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
    let source_factory = ModelFactory::new(
        pl_model::runtime::ThreadModel::new(source_runtime, None).with_in_memory_settlement(),
    );
    let thread = ThreadHandle::start_current(
        "cross-provider-thread".into(),
        Some(source_factory.open_session().await.unwrap()),
    )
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
    let target = FixtureServer::start(vec![]).await.unwrap();
    let target_runtime = pl_model::runtime::new_with_account_id(
        "fixture",
        pl_model::protocol::providers::openai::compatible_endpoint("provider-b", target.base_url()),
        model("provider-b", ModelTransportProfile::responses_http()),
    )
    .unwrap();
    let target_factory =
        ModelFactory::new(pl_model::runtime::ThreadModel::new(target_runtime, None));
    let restored =
        ThreadHandle::restore_current(saved, Some(source_factory.open_session().await.unwrap()))
            .unwrap();
    let update = pl_core::thread::RuntimeBundle::model_only(
        &restored,
        &restored.snapshot(),
        pl_core::thread::RuntimeModel::new("new-provider".into(), target_factory, None),
    );
    restored
        .install_runtime_bundle(update)
        .await
        .unwrap()
        .installed()
        .await
        .unwrap();
    let before = restored.capture_current(Default::default()).await.unwrap();
    assert!(before.state.private_context.is_some());
    let error = restored
        .resume_current(
            "cross-turn-1".into(),
            ModelStepLimit::Limited(1.try_into().unwrap()),
            Default::default(),
        )
        .await
        .unwrap_err();
    assert!(
        matches!(error, pl_core::thread::current::CurrentError::Owner(ref error)
        if matches!(error.as_ref(), pl_core::thread::ThreadError::Model(model)
            if model.kind == pl_core::model::ModelFailureKind::IncompatibleContext))
    );
    let after = restored.capture_current(Default::default()).await.unwrap();
    assert_eq!(
        serde_json::to_value(&after.state.context).unwrap(),
        serde_json::to_value(&before.state.context).unwrap()
    );
    assert_eq!(after.state.private_context, before.state.private_context);
    restored.close().await.unwrap();
    assert!(target.finish().await.unwrap().is_empty());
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
    source_model.extra.max_output_tokens = Some(123);
    if let pl_model::model::ModelProtocolOptions::Responses(options) =
        &mut source_model.extra.binding.request.protocol
    {
        options.max_tokens_field = pl_model::model::ResponsesMaxTokensField::MaxOutputTokens;
    }
    let source = ModelFactory::new(
        pl_model::runtime::ThreadModel::new(
            pl_model::runtime::new_with_account_id("fixture", endpoint.clone(), source_model)
                .unwrap(),
            None,
        )
        .with_in_memory_settlement(),
    );
    let thread = ThreadHandle::start_current(
        "new-configuration".into(),
        Some(source.open_session().await.unwrap()),
    )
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
    target_model.extra.max_output_tokens = Some(456);
    if let pl_model::model::ModelProtocolOptions::Responses(options) =
        &mut target_model.extra.binding.request.protocol
    {
        options.max_tokens_field = pl_model::model::ResponsesMaxTokensField::MaxOutputTokens;
    }
    let target = ModelFactory::new(
        pl_model::runtime::ThreadModel::new(
            pl_model::runtime::new_with_account_id("fixture", endpoint, target_model).unwrap(),
            None,
        )
        .with_in_memory_settlement(),
    );
    let restored =
        ThreadHandle::restore_current(saved, Some(target.open_session().await.unwrap())).unwrap();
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

/// 同一账户不能代替目标模型的原生材料适用性声明；不兼容时保留原始材料并拒绝发送。
#[tokio::test]
async fn same_account_model_switch_requires_explicit_native_reasoning_compatibility() {
    let output = vec![
        json!({"id":"source-reason","type":"reasoning","summary":[],"encrypted_content":"source-encrypted","status":"completed"}),
        json!({"id":"source-message","type":"message","role":"assistant","status":"completed","content":[{"type":"output_text","text":"Source answer.","annotations":[]}]}),
    ];
    let mut events = vec![json!({"type":"response.created","response":{"id":"source-response"}})];
    for (index, item) in output.iter().enumerate() {
        events.push(json!({"type":"response.output_item.added","output_index":index,"item":item}));
        events.push(json!({"type":"response.output_item.done","output_index":index,"item":item}));
    }
    events.push(json!({"type":"response.completed","response":{"id":"source-response","output":output,"usage":{"input_tokens":5,"output_tokens":2}}}));
    for (source_family, target_family, replay_reasoning) in [
        (None, None, false),
        (Some("native-family"), None, false),
        (Some("native-family"), Some("other-family"), false),
        (Some("native-family"), Some("native-family"), true),
        (Some(""), Some(""), false),
    ] {
        let mut steps = vec![Step::prompt(
            Protocol::ResponsesHttp,
            "first",
            0,
            Reply::Sse(events.clone()),
        )];
        if replay_reasoning {
            steps.push(Step::prompt(
                Protocol::ResponsesHttp,
                "second",
                1,
                Reply::Sse(responses_text("done", "target-response", "target-model")),
            ));
        }
        let server = FixtureServer::start(steps).await.unwrap();
        let endpoint = pl_model::protocol::providers::openai::compatible_endpoint(
            "same-account",
            server.base_url(),
        );
        let mut source_model = model("source-model", ModelTransportProfile::responses_http());
        source_model.extra.capabilities.native_context_family = source_family.map(str::to_owned);
        let source = ModelFactory::new(pl_model::runtime::ThreadModel::new(
            pl_model::runtime::new_with_account_id("fixture", endpoint.clone(), source_model)
                .unwrap(),
            None,
        ));
        let thread = ThreadHandle::start(
            "model-switch-thread".into(),
            source.open_session().await.unwrap(),
        )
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
        target_model.extra.capabilities.native_context_family = target_family.map(str::to_owned);
        let target = ModelFactory::new(
            pl_model::runtime::ThreadModel::new(
                pl_model::runtime::new_with_account_id("fixture", endpoint, target_model).unwrap(),
                None,
            )
            .with_in_memory_settlement(),
        );
        let restored = ThreadHandle::restore_current(
            serde_json::from_slice(&saved).unwrap(),
            Some(target.open_session().await.unwrap()),
        )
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
        if !replay_reasoning {
            assert!(matches!(result, Err(CurrentError::Owner(ref error))
                if matches!(error.as_ref(), pl_core::thread::ThreadError::Model(model_err)
                if model_err.kind == pl_core::model::ModelFailureKind::IncompatibleContext)));
            assert_eq!(restored.snapshot().context, before);
            restored.close().await.unwrap();
            assert_eq!(server.finish().await.unwrap().len(), 1);
            continue;
        }
        result.unwrap();
        restored.close().await.unwrap();
        let requests = server.finish().await.unwrap();
        let input = requests[1].body["input"].as_array().unwrap();
        assert_eq!(
            input.iter().any(|item| item["type"] == "reasoning"),
            replay_reasoning
        );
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
    type Input = pl_core::context::OpaquePayload;
    type Context = pl_core::tool::opaque::CallContext;
    type Output = pl_core::tool::ToolOutput;
    type Error = pl_core::tool::opaque::ToolError;

    fn definition(&self) -> &pl_agent_tool::ToolDefinition {
        &self.definition
    }

    async fn execute(
        &self,
        input: pl_core::context::OpaquePayload,
        _: pl_core::tool::opaque::CallContext,
    ) -> Result<pl_core::tool::ToolOutput, pl_core::tool::opaque::ToolError> {
        assert_eq!(
            input.content(),
            pl_provider_fixture::replay_tool_arguments()
        );
        self.count
            .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        Ok(pl_core::tool::ToolOutput::from_data(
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
) -> pl_core::tool::opaque::Registration {
    let definition = pl_agent_tool::ToolDefinition::json(
        "exec",
        "Return a recorded marker",
        json!({"type":"object","properties":{"command":{"type":"string"}},"required":["command"]}),
    )
    .unwrap();
    let spec = pl_model::completion::tool_definition_to_spec(
        &definition,
        pl_model::completion::ToolCallPolicy::DirectOnly,
    );
    pl_core::tool::opaque::Registration::prepare(
        "exec".into(),
        pl_model::runtime::thread_tool_declaration(&spec).unwrap(),
    )
    .unwrap()
    .attach(pl_agent_tool::ToolHandle::new(ReplayTool {
        count: count.clone(),
        definition,
    }))
    .foreground_coexisting()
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
async fn direct_tool_schema_is_omitted_and_replayed_without_reexecution() {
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
            name: "exec",
            arguments: pl_provider_fixture::replay_tool_arguments(),
        };
        let fixture = FixtureServer::start(vec![
            Step::prompt(
                protocol,
                "schema tool",
                0,
                correction_tool_reply(protocol, "schema-response", &[call]),
            ),
            Step::tool_output(
                protocol,
                "schema-call",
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
        let thread = ThreadHandle::start("schema-output".into(), session).unwrap();
        let count = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let definition =
            pl_agent_tool::ToolDefinition::json("exec", "Read data", json!({"type":"object"}))
                .unwrap()
                .with_output_schema(json!({
                    "type":"object","additionalProperties":false,
                    "properties":{"authorValue":{"type":"string"}},"required":["authorValue"]
                }))
                .unwrap();
        let spec = pl_model::completion::tool_definition_to_spec(
            &definition,
            pl_model::completion::ToolCallPolicy::DirectOnly,
        );
        let registration = pl_core::tool::opaque::Registration::prepare(
            "exec".into(),
            pl_model::runtime::thread_tool_declaration(&spec).unwrap(),
        )
        .unwrap()
        .attach(pl_agent_tool::ToolHandle::new(ReplayTool {
            count: count.clone(),
            definition,
        }))
        .foreground_coexisting();
        thread.register_tools(vec![registration]).await.unwrap();

        let first = thread
            .run_turn(replay_turn("schema tool", Default::default()))
            .await
            .unwrap();
        assert_eq!(first.outcome, TurnOutcome::Completed, "{protocol:?}");
        let state = thread.snapshot();
        let result = state
            .context
            .records
            .iter()
            .find(|record| matches!(record.source, ContextSource::ToolResult { .. }))
            .unwrap();
        assert_eq!(
            result.tool_data.as_value(),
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
        for request in if protocol == Protocol::ResponsesHttp {
            &records[1..3]
        } else {
            &records[1..2]
        } {
            let output = request.body["input"]
                .as_array()
                .unwrap()
                .iter()
                .find(|item| {
                    item["type"] == "function_call_output" && item["call_id"] == "schema-call"
                })
                .unwrap();
            assert_eq!(
                output,
                &json!({
                    "type":"function_call_output", "call_id":"schema-call",
                    "output":[{"type":"input_text", "text":"replay-tool-marker"}]
                })
            );
            let body = request.body.to_string();
            assert!(!body.contains("replay-tool-program-value"));
            assert!(!body.contains("replay-tool-details-marker"));
        }
    }
}

#[tokio::test]
async fn responses_functions_keep_optional_role_specific_arguments() {
    for (protocol, transport) in [
        (
            Protocol::ResponsesHttp,
            ModelTransportProfile::responses_http(),
        ),
        (
            Protocol::ResponsesWebSocket,
            ModelTransportProfile::responses_websocket(),
        ),
    ] {
        let fixture = FixtureServer::start(vec![Step::prompt(
            protocol,
            "optional feedback",
            0,
            correction_text_reply(protocol, "ready", "feedback-response"),
        )])
        .await
        .unwrap();
        let mut info = bundled("gpt-6.2-sol");
        info.extra.binding.set_transport(transport);
        let runtime = pl_model::runtime::new_with_account_id(
            "fixture",
            pl_model::protocol::providers::openai::endpoint(Some(fixture.base_url())),
            info,
        )
        .unwrap();
        let schema = json!({
            "type":"object",
            "properties":{
                "profileId":{"type":"string","enum":["executor","reviewer"]},
                "reviewFeedback":{"type":"string","enum":["toExecutor"]}
            },
            "required":["profileId"],
            "additionalProperties":false,
            "oneOf":[
                {"properties":{"profileId":{"const":"executor"},"reviewFeedback":false}},
                {"properties":{"profileId":{"const":"reviewer"}}}
            ]
        });
        let definition =
            pl_agent_tool::ToolDefinition::json("spawn_agent", "Create child", schema).unwrap();
        let request = CompletionRequest::builder()
            .messages(vec![user("optional feedback")])
            .tools(vec![pl_model::completion::tool_definition_to_spec(
                &definition,
                pl_model::completion::ToolCallPolicy::DirectOnly,
            )])
            .build();
        runtime
            .complete(
                request,
                ModelInvocationContext::in_memory(Default::default()),
            )
            .await
            .unwrap();
        let records = fixture.finish().await.unwrap();
        let tool = &records[0].body["tools"][0];

        assert_eq!(tool["parameters"]["required"], json!(["profileId"]));
        let executor = &tool["parameters"]["oneOf"][0];
        assert!(executor["properties"].get("reviewFeedback").is_none());
        assert_eq!(executor["additionalProperties"], false);
    }
}

#[tokio::test]
async fn responses_routes_author_data_only_to_hosted_result_carriers() {
    use pl_model::completion::{ToolCallPolicy, ToolCallRecord};
    let fixture = FixtureServer::start(
        ["projection-done", "replay-done"]
            .into_iter()
            .enumerate()
            .map(|(step, id)| {
                Step::prompt(
                    Protocol::ResponsesHttp,
                    "project outputs",
                    step,
                    Reply::Sse(responses_text("done", id, "gpt-6-luna")),
                )
            })
            .collect(),
    )
    .await
    .unwrap();
    let mut endpoint = pl_model::protocol::providers::openai::endpoint(Some(fixture.base_url()));
    endpoint
        .service_capabilities
        .responses_tools
        .programmatic_tool_calling = true;
    let mut info = bundled("gpt-6-luna");
    info.extra
        .binding
        .set_transport(ModelTransportProfile::responses_http());
    let runtime = pl_model::runtime::new_with_account_id("fixture", endpoint, info).unwrap();
    let object = json!({
        "type":"object", "additionalProperties":false,
        "properties":{"value":{"type":"integer"}}, "required":["value"]
    });
    let business_failure = json!({
        "type":"object", "additionalProperties":false,
        "properties":{"error":{"type":"string"}}, "required":["error"]
    });
    let array = json!({
        "$schema":"https://json-schema.org/draft/2020-12/schema",
        "$defs":{"element":{"type":"integer"}},
        "type":"array", "items":{"$ref":"#/$defs/element"}
    });
    let schema_string = json!({"type":"string"});
    let schema_null = json!({"type":"null"});
    let empty_object = json!({"type":"object", "additionalProperties":false});
    let cases = [
        (
            ("object", "object"),
            Some(&object),
            Some(json!({"value":7})),
            true,
            "{\"value\":99}",
            json!({"data":{"value":7}}),
        ),
        (
            ("object_direct", "object"),
            Some(&object),
            Some(json!({"value":71})),
            false,
            "direct preview of object",
            Value::Null,
        ),
        (
            ("business_error", "business_error"),
            Some(&business_failure),
            Some(json!({"error":"tool failed"})),
            true,
            "diagnostics only",
            json!({"data":{"error":"tool failed"}}),
        ),
        (
            ("array", "array"),
            Some(&array),
            Some(json!([1, 2])),
            true,
            "[]",
            json!({"data":[1,2]}),
        ),
        (
            ("empty_array", "empty_array"),
            Some(&array),
            Some(json!([])),
            true,
            "[1,2]",
            json!({"data":[]}),
        ),
        (
            ("empty_object", "empty_object"),
            Some(&empty_object),
            Some(json!({})),
            true,
            "content",
            json!({"data":{}}),
        ),
        (
            ("null", "null"),
            Some(&schema_null),
            Some(Value::Null),
            true,
            "not null",
            json!({"data":null}),
        ),
        (
            ("string", "string"),
            Some(&schema_string),
            Some(json!("[1,2]")),
            true,
            "[3,4]",
            json!({"data":"[1,2]"}),
        ),
        (
            ("empty_string", "empty_string"),
            Some(&schema_string),
            Some(json!("")),
            true,
            "content",
            json!({"data":""}),
        ),
        (
            ("legacy", "legacy"),
            Some(&object),
            None,
            true,
            "{\"value\":7}",
            json!({"error":{"code":"tool_data_unavailable","message":"{\"value\":7}"}}),
        ),
        (
            ("direct", "direct"),
            None,
            Some(json!({"secret":"program value"})),
            false,
            "plain model content",
            Value::Null,
        ),
    ];
    let mut tools = vec![ToolSpec::ProgrammaticToolCalling];
    let mut assistant = user("");
    assistant.role = MessageRole::Assistant;
    let mut calls = Vec::new();
    let mut outputs = Vec::new();
    for ((case, name), schema, data, program, text, _) in &cases {
        if case == name {
            let mut definition =
                pl_agent_tool::ToolDefinition::json(*name, "lookup", json!({"type":"object"}))
                    .unwrap();
            if let Some(schema) = schema {
                definition = definition.with_output_schema((*schema).clone()).unwrap();
            }
            // A requested programmatic policy alone must never synthesize a declaration.
            tools.push(pl_model::completion::tool_definition_to_spec(
                &definition,
                ToolCallPolicy::DirectAndProgrammatic,
            ));
        }
        calls.push(ToolCallRecord {
            item_id: format!("item-{case}"),
            call_id: format!("call-{case}"),
            name: (*name).into(),
            kind: ToolCallKind::Function,
            arguments: json!({}),
            caller: program.then(|| ToolCallCaller::Program {
                caller_id: "program-1".into(),
            }),
        });
        let mut output = user(text);
        output.role = MessageRole::Tool;
        output.tool_result = Some(ToolResultRecord {
            item_id: format!("item-{case}"),
            call_id: format!("call-{case}"),
            name: (*name).into(),
            kind: ToolCallKind::Function,
            data: data.clone(),
        });
        // Exercise the persisted model shape as well as the live codec, especially Some(Null).
        let restored: Message =
            serde_json::from_value(serde_json::to_value(&output).unwrap()).unwrap();
        assert_eq!(restored, output);
        outputs.push(restored);
    }
    assistant.tool_calls = Some(calls);
    let mut messages = vec![user("project outputs"), assistant];
    messages.extend(outputs);
    let request = CompletionRequest::builder()
        .messages(messages)
        .tools(tools)
        .build();
    runtime
        .complete(
            request.clone(),
            ModelInvocationContext::in_memory(Default::default()),
        )
        .await
        .unwrap();
    let replay = CompletionRequest::builder()
        .input(serde_json::from_value(serde_json::to_value(&request.input).unwrap()).unwrap())
        .build();
    runtime
        .complete(
            replay,
            ModelInvocationContext::in_memory(Default::default()),
        )
        .await
        .unwrap();
    let records = fixture.finish().await.unwrap();
    let body = &records[0].body;
    let replayed = &records[1].body;
    // The replay has no current tools, so the prior call identities alone determine the input.
    assert_eq!(replayed["input"], body["input"]);
    assert!(replayed.get("tools").is_none());
    let declarations = body["tools"].as_array().unwrap();
    let outputs = body["input"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|item| item["type"] == "function_call_output")
        .collect::<Vec<_>>();
    assert_eq!(outputs.len(), cases.len());
    for (((case, name), schema, _, program, text, expected), output) in cases.iter().zip(outputs) {
        assert_eq!(output["call_id"], format!("call-{case}"));
        let declaration = declarations
            .iter()
            .find(|tool| tool["name"] == *name)
            .unwrap();
        if let Some(schema) = schema {
            let wire_schema = &declaration["output_schema"];
            assert_eq!(wire_schema["type"], "object");
            assert_eq!(wire_schema["additionalProperties"], false);
            assert_eq!(
                wire_schema["oneOf"],
                json!([{"required":["data"]},{"required":["error"]}])
            );
            let mut embedded = wire_schema["properties"]["data"].clone();
            let embedded_fields = embedded.as_object_mut().unwrap();
            let id = embedded_fields.remove("$id").unwrap();
            assert!(id.as_str().unwrap().starts_with("https://anywork.invalid/"));
            assert_eq!(
                wire_schema["$schema"],
                "https://json-schema.org/draft/2020-12/schema"
            );
            assert_eq!(embedded_fields["$schema"], wire_schema["$schema"]);
            if schema.get("$schema").is_none() {
                embedded_fields.remove("$schema");
            }
            assert_eq!(&embedded, *schema);
        } else {
            assert!(declaration.get("allowed_callers").is_none());
            assert!(declaration.get("output_schema").is_none());
        }
        if *program {
            assert_eq!(
                serde_json::from_str::<Value>(output["output"].as_str().unwrap()).unwrap(),
                *expected
            );
            assert_eq!(
                output["caller"],
                json!({"type":"program","caller_id":"program-1"})
            );
        } else {
            assert_eq!(
                output,
                &json!({
                    "type":"function_call_output", "call_id":format!("call-{case}"),
                    "output":[{"type":"input_text", "text":text}]
                })
            );
            assert!(output.get("caller").is_none());
        }
    }
}

#[tokio::test]
async fn unknown_tool_batch_is_corrected_without_replaying_rejected_calls() {
    use pl_core::model::ModelToolCallRejection;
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
        (
            Protocol::Chat,
            ModelTransportProfile::chat_completions_http(),
        ),
    ] {
        let calls = |name, call_id| RealtimeToolCall {
            item_id: if call_id == "good-call" {
                "good-item"
            } else {
                call_id
            },
            call_id,
            name,
            arguments: pl_provider_fixture::replay_tool_arguments(),
        };
        let correction_prefix = "No tools in this batch were executed. This batch produced no tool side effects. Rejection: model tool call ";
        let correction_suffix = " was rejected: unknown tool name \"internal-exec\". Generate a corrected response using the committed results. Select tool names exactly from the declarations in this request and follow their function parameter schemas or custom input formats. Do not repeat completed tool calls.";
        let server = FixtureServer::start(vec![
            Step::prompt(
                protocol,
                "correct unknown tool",
                0,
                correction_tool_reply(
                    protocol,
                    "rejected",
                    &[
                        calls("internal-exec", "bad-call"),
                        calls("exec", "unexecuted-call"),
                    ],
                ),
            ),
            Step {
                protocol,
                request: RequestMatch::PromptIdentity {
                    prefix: correction_prefix.into(),
                    suffix: correction_suffix.into(),
                    step: 1,
                },
                reply: correction_tool_reply(protocol, "corrected", &[calls("exec", "good-call")]),
                optional: false,
            },
            Step {
                protocol,
                request: RequestMatch::ToolOutput {
                    call_id: "good-call".into(),
                    marker: "replay-tool-marker".into(),
                    step: 2,
                },
                reply: correction_text_reply(protocol, "done", "finished"),
                optional: false,
            },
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
        let thread = ThreadHandle::start("unknown-tool".into(), session).unwrap();
        let definition =
            pl_agent_tool::ToolDefinition::json("exec", "Execute", json!({"type":"object"}))
                .unwrap();
        let hidden_definition =
            pl_agent_tool::ToolDefinition::json("hidden-wire", "Hidden", json!({"type":"object"}))
                .unwrap();
        let spec = pl_model::completion::tool_definition_to_spec(
            &definition,
            pl_model::completion::ToolCallPolicy::DirectOnly,
        );
        let hidden = pl_model::completion::tool_definition_to_spec(
            &hidden_definition,
            pl_model::completion::ToolCallPolicy::DirectOnly,
        );
        thread
            .register_tools(vec![
                pl_core::tool::opaque::Registration::prepare(
                    "internal-exec".into(),
                    pl_model::runtime::thread_tool_declaration(&spec).unwrap(),
                )
                .unwrap()
                .attach(pl_agent_tool::ToolHandle::new(ReplayTool {
                    count: count.clone(),
                    definition,
                }))
                .foreground_coexisting(),
                pl_core::tool::opaque::Registration::prepare(
                    "hidden-internal".into(),
                    pl_model::runtime::thread_tool_declaration(&hidden).unwrap(),
                )
                .unwrap()
                .attach(pl_agent_tool::ToolHandle::new(ReplayTool {
                    count: count.clone(),
                    definition: hidden_definition,
                }))
                .foreground_coexisting(),
            ])
            .await
            .unwrap();
        thread
            .set_context_preparation(Some(
                pl_core::thread::context_preparation::ContextPreparer::new(HideToolOnCorrection),
            ))
            .await
            .unwrap();
        let mut input = replay_turn("correct unknown tool", Default::default());
        input.max_model_steps = ModelStepLimit::Limited(3.try_into().unwrap());
        let completion = thread.run_turn(input).await.unwrap();
        assert_eq!(completion.model_steps, 3);
        assert_eq!(completion.outcome, TurnOutcome::Completed);
        assert_eq!(count.load(std::sync::atomic::Ordering::Relaxed), 1);
        let effects = thread.effects().await.unwrap();
        let output = effects
            .iter()
            .filter_map(|e| e.attempt.as_ref())
            .find_map(|a| {
                if let AttemptOutcome::Rejected { output, .. } = &a.outcome {
                    Some(output)
                } else {
                    None
                }
            })
            .unwrap();
        let rejected_call = output
            .tool_calls
            .iter()
            .find(|call| {
                matches!(
                    call.rejection,
                    Some(ModelToolCallRejection::UnknownTool { .. })
                )
            })
            .unwrap();
        assert!(!thread.snapshot().context.records.iter().any(|record| {
            record.tool_calls.iter().any(|call| {
                output
                    .tool_calls
                    .iter()
                    .any(|rejected| rejected.call_id == call.call_id)
            })
        }));
        assert_eq!(
            rejected_call.rejection,
            Some(ModelToolCallRejection::UnknownTool {
                name: "internal-exec".into()
            })
        );
        assert_eq!(rejected_call.tool_id, "");
        assert_eq!(rejected_call.presentation_contract, None);
        assert_eq!(
            rejected_call.arguments.content(),
            pl_provider_fixture::replay_tool_arguments()
        );
        let valid_call = output
            .tool_calls
            .iter()
            .find(|call| call.rejection.is_none())
            .unwrap();
        assert_eq!(valid_call.tool_id, "internal-exec");
        assert_eq!(valid_call.rejection, None);
        assert_eq!(
            valid_call.presentation_contract,
            Some(pl_core::model::ToolPresentationContract::generic())
        );
        assert_frozen_tool_bindings(&output.content, &output.tool_calls);
        let receipt = pl_model::runtime::model_response_receipt(output)
            .unwrap()
            .unwrap();
        let raw_call = receipt
            .response
            .tool_calls
            .iter()
            .find(|call| call.call_id == "bad-call")
            .unwrap();
        assert_eq!(raw_call.name, "internal-exec");
        assert!(output.usage.input_tokens.is_some());
        let stored: pl_core::model::ModelStepOutput =
            serde_json::from_str(&serde_json::to_string(output).unwrap()).unwrap();
        assert_eq!(stored.tool_calls, output.tool_calls);
        assert_eq!(
            pl_model::runtime::model_response_receipt(&stored)
                .unwrap()
                .unwrap()
                .response
                .tool_calls[0]
                .payload_text(),
            pl_provider_fixture::replay_tool_arguments()
        );
        let accepted = effects
            .iter()
            .filter_map(|e| e.attempt.as_ref())
            .find_map(|a| {
                if let AttemptOutcome::Committed(output) = &a.outcome
                    && !output.tool_calls.is_empty()
                {
                    return Some(output);
                }
                None
            })
            .unwrap();
        let receipt = pl_model::runtime::model_response_receipt(accepted)
            .unwrap()
            .unwrap();
        let accepted_call = &receipt.response.tool_calls[0];
        assert_eq!(accepted_call.name, "exec");
        assert_eq!(accepted_call.call_id, "good-call");
        assert_eq!(
            accepted_call.id,
            if protocol == Protocol::Chat {
                "good-call"
            } else {
                "good-item"
            }
        );
        thread.close().await.unwrap();
        let requests = server.finish().await.unwrap();
        let messages = requests[1]
            .body
            .get("input")
            .or_else(|| requests[1].body.get("messages"))
            .unwrap()
            .as_array()
            .unwrap();
        let content = &messages
            .iter()
            .rev()
            .find(|item| item["role"] == "user")
            .unwrap()["content"];
        let actual_correction = content
            .as_str()
            .or_else(|| content.as_array()?.last()?.get("text")?.as_str())
            .unwrap();
        assert_eq!(
            actual_correction,
            format!(
                "{correction_prefix}{}{correction_suffix}",
                rejected_call.call_id
            )
        );
        let correction = requests[1].body.to_string();
        assert!(!correction.contains("\"previous_response_id\""));
        assert!(!correction.contains("\"function_call\""));
        assert!(!correction.contains("uncommitted planning"));
        assert!(!correction.contains("hidden-wire"));
        assert_eq!(requests[0].body["tools"].as_array().unwrap().len(), 2);
        assert_eq!(requests[1].body["tools"].as_array().unwrap().len(), 1);
        let declaration = if protocol == Protocol::Chat {
            &requests[1].body["tools"][0]["function"]
        } else {
            &requests[1].body["tools"][0]
        };
        assert_eq!(declaration["name"], "exec");
        assert_eq!(declaration["parameters"]["type"], "object");
        if protocol == Protocol::Chat {
            let messages = requests[2].body["messages"].as_array().unwrap();
            assert!(
                messages
                    .iter()
                    .any(|item| item["tool_calls"][0]["id"] == "good-call"
                        && item["tool_calls"][0]["function"]["name"] == "exec")
            );
            assert!(
                messages
                    .iter()
                    .any(|item| item["tool_call_id"] == "good-call")
            );
        } else if protocol == Protocol::ResponsesWebSocket {
            assert_eq!(requests[2].body["previous_response_id"], "corrected");
            assert_eq!(
                requests[2].body["input"],
                json!([{
                    "type":"function_call_output", "call_id":"good-call",
                    "output":[{"type":"input_text", "text":"replay-tool-marker"}],
                }])
            );
        } else {
            let paired = requests[2].body["input"].as_array().unwrap();
            assert!(
                paired.iter().any(|item| item["id"] == "good-item"
                    && item["call_id"] == "good-call"
                    && item["name"] == "exec"),
                "{protocol:?}: {}",
                requests[2].body
            );
        }
        assert!(!requests[2].body.to_string().contains("unexecuted-call"));
    }
}

#[derive(Debug)]
struct HideToolOnCorrection;
impl pl_core::thread::context_preparation::ContextPreparationHook for HideToolOnCorrection {
    async fn before_step(
        &self,
        request: pl_core::thread::context_preparation::ContextPreparationRequest,
    ) -> pl_core::thread::context_preparation::ContextPreparation {
        let correcting = request.model.context.records.iter().any(|record| {
            record.source
                == ContextSource::Runtime {
                    source_id: "model-output-correction".into(),
                }
        });
        pl_core::thread::context_preparation::ContextPreparation::Prepared {
            inputs: Default::default(),
            instruction_binding: None,
            rejected_mutations: vec![],
            replacement: None,
            facts: vec![],
            mutations: vec![],
            excluded_tool_ids: if correcting {
                vec!["hidden-internal".into()]
            } else {
                vec![]
            },
        }
    }
}

fn correction_tool_reply(
    protocol: Protocol,
    id: &str,
    calls: &[pl_provider_fixture::RealtimeToolCall<'_>],
) -> Reply {
    if protocol == Protocol::Chat {
        let calls = calls
            .iter()
            .enumerate()
            .map(|(index, call)| {
                json!({
                    "index": index, "id": call.call_id, "type":"function",
                    "function":{"name":call.name,"arguments":call.arguments},
                })
            })
            .collect::<Vec<_>>();
        Reply::Sse(vec![
            json!({"id":id,"choices":[{"delta":{"content":"uncommitted planning","tool_calls":calls},"finish_reason":null}]}),
            json!({"id":id,"choices":[{"delta":{},"finish_reason":"tool_calls"}]}),
            json!({"id":id,"choices":[],"usage":{"prompt_tokens":11,"completion_tokens":3,"total_tokens":14}}),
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
        Protocol::Chat => Reply::Sse(chat_events(text, "fixture-model")),
        Protocol::ResponsesWebSocket => Reply::WebSocket(responses_text(text, id, "fixture-model")),
        Protocol::ResponsesHttp => Reply::Sse(responses_text(text, id, "fixture-model")),
        Protocol::Files => panic!("file uploads are not model completions"),
    }
}

#[tokio::test]
async fn thread_custom_fallback_rejection_keeps_conversion_reason_and_raw_protocol_material() {
    use pl_core::{
        model::ModelToolCallRejection,
        thread::{ModelOutputViolation, StepInput, ThreadError},
    };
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
                        name: "apply_patch",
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
        info.extra.capabilities.tools.custom_tools = false;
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
        let thread = ThreadHandle::start("invalid-custom".into(), session).unwrap();
        let definition =
            pl_agent_tool::ToolDefinition::grammar("apply_patch", "Patch", "lark", "start: WORD")
                .unwrap();
        let spec = pl_model::completion::tool_definition_to_spec(
            &definition,
            pl_model::completion::ToolCallPolicy::DirectOnly,
        );
        thread
            .register_tools(vec![
                pl_core::tool::opaque::Registration::prepare(
                    "stable-patch".into(),
                    pl_model::runtime::thread_tool_declaration(&spec).unwrap(),
                )
                .unwrap()
                .attach(pl_agent_tool::ToolHandle::new(ReplayTool {
                    count: count.clone(),
                    definition,
                }))
                .with_presentation_contract(pl_core::model::ToolPresentationContract::new(
                    "builtin.apply_patch@1",
                ))
                .foreground_coexisting(),
            ])
            .await
            .unwrap();
        assert!(matches!(
            thread
                .step(StepInput {
                    turn_id: "rejection".into(),
                    attempt_id: "rejected-attempt".into(),
                    content: vec![ContextContent::Text {
                        text: Arc::from("invalid custom input")
                    }],
                    cancellation: Default::default(),
                })
                .await,
            Err(ThreadError::ModelOutput(
                ModelOutputViolation::ToolCallRejected {
                    rejection: ModelToolCallRejection::InvalidArguments { .. },
                    ..
                }
            ))
        ));
        let effects = thread.effects().await.unwrap();
        let output = effects
            .iter()
            .filter_map(|e| e.attempt.as_ref())
            .find_map(|a| {
                if let AttemptOutcome::Rejected { output, .. } = &a.outcome {
                    Some(output)
                } else {
                    None
                }
            })
            .unwrap();
        let call = &output.tool_calls[0];
        assert_ne!(
            call.call_id, "custom-call",
            "Core identity is attempt scoped"
        );
        assert_eq!(call.tool_id, "stable-patch");
        assert_eq!(call.arguments.content(), raw);
        assert_eq!(call.arguments.format(), "application/json");
        assert_eq!(
            call.presentation_contract,
            Some(pl_core::model::ToolPresentationContract::new(
                "builtin.apply_patch@1",
            ))
        );
        assert_frozen_tool_bindings(&output.content, &output.tool_calls);
        let Some(ModelToolCallRejection::InvalidArguments { name, reason }) = &call.rejection
        else {
            panic!("lost conversion failure")
        };
        assert_eq!(name, "apply_patch");
        assert!(
            reason.contains("invalid type") && reason.contains("expected a string"),
            "lost source: {reason}"
        );
        let receipt = pl_model::runtime::model_response_receipt(output)
            .unwrap()
            .unwrap();
        assert_eq!(receipt.response.tool_calls[0].payload_text(), raw);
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
        assert!(!requests[1].body.to_string().contains("custom-call"));
        assert!(requests[1].body.get("previous_response_id").is_none());
    }
}

#[tokio::test]
async fn tool_replay_survives_checkpoint_without_reexecuting_tools_or_failed_output() {
    let fixture = FixtureServer::start(pl_provider_fixture::gui_context_replay_recovery_script())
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
        fixture_model.extra.capabilities.interleaved =
            Some(pl_model::model::ReasoningInterleaved {
                field: pl_model::model::reasoning_fields::REASONING_CONTENT,
            });
        let mut endpoint = pl_model::protocol::providers::openai::compatible_endpoint(
            "fixture",
            fixture.base_url(),
        );
        endpoint.service_capabilities.prompt_cache.dialect = PromptCacheDialect::ExplicitKey;
        let runtime = pl_model::runtime::new_with_account_id("fixture", endpoint, fixture_model)
            .unwrap()
            .with_pricing_mode(pl_model::model::PricingMode::NoCharge);
        let factory = ModelFactory::new(
            pl_model::runtime::ThreadModel::new(runtime, None).with_in_memory_settlement(),
        );
        let count = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let contract = pl_core::model::ToolPresentationContract::new(match label {
            "http" => "future.vendor.contract@未知",
            "ws" => "generic@1",
            "chat" => "builtin.exec@2",
            _ => unreachable!(),
        });
        let thread =
            ThreadHandle::start(label.into(), factory.open_session().await.unwrap()).unwrap();
        thread
            .register_tools(vec![
                replay_registration(&count).with_presentation_contract(contract.clone()),
            ])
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
                    .unwrap()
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
                        7,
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
        assert!(
            responses
                .iter()
                .all(|response| response.accounting.pricing == PricingOutcome::NoCharge)
        );
        assert!(
            responses.iter().any(|response| {
                response.presentation_items.iter().any(|item| {
                    matches!(item.kind,
                    pl_model::completion::CompletionPresentationItemKind::Text(channel)
                    if channel.as_str() == "commentary")
                        && item
                            .parts
                            .iter()
                            .any(|part| part.text == format!("replay progress {label} first"))
                })
            }),
            "{label} lost completed commentary presentation"
        );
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
        let restored = ThreadHandle::restore_current(
            serde_json::from_slice(&current).unwrap(),
            Some(factory.open_session().await.unwrap()),
        )
        .unwrap();
        restored
            .register_tools(vec![replay_registration(&count)])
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
            ThreadHandle::restore_current(serde_json::from_slice(&saved).unwrap(), None).unwrap();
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
async fn auxiliary_requests_keep_frozen_replay_and_mutated_input_is_rejected() {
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
        let raw = format!(
            "<commentary>{}</commentary><final>done</final>",
            "P".repeat(4096)
        );
        let output = pl_provider_fixture::replay_output("aux-source", "frozen answer", None);
        let mut native_events =
            vec![json!({"type":"response.created","response":{"id":"aux-source"}})];
        for (index, item) in output.iter().enumerate() {
            native_events.push(
                json!({"type":"response.output_item.added","output_index":index,"item":item}),
            );
            native_events
                .push(json!({"type":"response.output_item.done","output_index":index,"item":item}));
        }
        native_events.push(
            json!({"type":"response.completed","response":{"id":"aux-source","output":output}}),
        );
        let mut steps = vec![
            Step::prompt(
                protocol,
                "question",
                0,
                Reply::Sse(if protocol == Protocol::Chat {
                    chat_events(&raw, "fixture-model")
                } else {
                    native_events
                }),
            ),
            Step::prompt(
                protocol,
                "Summarize recorded facts\n\nsummarize",
                1,
                Reply::Sse(if protocol == Protocol::Chat {
                    chat_events("summary", "fixture-model")
                } else {
                    responses_text("summary", "aux-summary", "fixture-model")
                }),
            ),
        ];
        if protocol == Protocol::ResponsesHttp {
            let checkpoint = json!({"type":"compaction","encrypted_content":"retained-checkpoint"});
            steps.push(Step::prompt(protocol, "question", 2, Reply::Sse(vec![json!({"type":"response.output_item.done","item":checkpoint}), json!({"type":"response.completed","response":{"id":"aux-compaction","output":[checkpoint]}})])));
        }
        let fixture = FixtureServer::start(steps).await.unwrap();
        let mut endpoint = pl_model::protocol::providers::openai::compatible_endpoint(
            "fixture",
            fixture.base_url(),
        );
        endpoint.service_capabilities.remote_compaction = true;
        let runtime = pl_model::runtime::new_with_account_id(
            "fixture",
            endpoint,
            model("fixture-model", profile),
        )
        .unwrap();
        let first = runtime
            .complete(
                request("question"),
                ModelInvocationContext::in_memory(Default::default()),
            )
            .await
            .unwrap();
        let mut prefix = request("question");
        prefix.system_prompt = Some(pl_model::completion::SystemPrompt::new(
            "Original authoritative instructions",
        ));
        prefix.append_response(&first).unwrap();
        if protocol == Protocol::Chat {
            assert!(pl_model::completion::estimate_text_input_tokens(&prefix).unwrap() >= 1024);
        } else {
            assert!(pl_model::completion::estimate_text_input_tokens(&prefix).is_none());
            let mut changed = prefix.clone();
            if let ModelContextItem::Message { message } = changed.input.last_mut().unwrap() {
                message.content = MessageContent::text("changed");
            } else {
                panic!("assistant semantic projection missing");
            }
            assert!(
                runtime
                    .complete(
                        changed,
                        ModelInvocationContext::in_memory(Default::default())
                    )
                    .await
                    .is_err()
            );
        }
        let summary = runtime
            .summarize(
                pl_model::runtime::TextSummaryRequest {
                    instructions: "Summarize recorded facts",
                    prefix: prefix.clone(),
                    requirement: "summarize",
                    max_output_tokens: None,
                    empty_summary_error: "empty summary",
                },
                ModelInvocationContext::in_memory(Default::default()),
            )
            .await
            .unwrap();
        assert_eq!(summary.text, "summary");
        assert_eq!(
            summary.timing.unwrap().first_output_source,
            pl_protocol::FirstOutputSource::Incremental
        );
        let records = fixture.recorded();
        let body = &records[1].body;
        if protocol == Protocol::Chat {
            assert_eq!(
                body["messages"][0]["content"],
                "Original authoritative instructions"
            );
        } else {
            let leading = &body["input"].as_array().unwrap()[0];
            assert_eq!(leading["role"], "developer");
            assert!(
                leading
                    .to_string()
                    .contains("Original authoritative instructions")
            );
        }
        assert!(body.to_string().contains("Summarize recorded facts"));
        if protocol == Protocol::ResponsesHttp {
            let compacted = runtime
                .compaction()
                .unwrap()
                .checkpoint(
                    prefix,
                    ModelInvocationContext::in_memory(Default::default()),
                )
                .await
                .unwrap();
            assert!(
                matches!(compacted.item, ModelContextItem::Compaction { encrypted_content } if encrypted_content == "retained-checkpoint")
            );
        }
        let requests = fixture.finish().await.unwrap();
        if protocol == Protocol::Chat {
            assert_eq!(requests[1].body["messages"][2]["content"], raw);
        } else {
            assert_eq!(requests[1].body["input"].as_array().unwrap()[2..4], output);
            assert_eq!(requests[2].body["input"].as_array().unwrap()[2..4], output);
        }
    }
}

#[tokio::test]
async fn terminal_replay_completes_missing_items_and_rejects_conflicting_authority() {
    let mut output = pl_provider_fixture::replay_output(
        "terminal-only",
        "terminal answer",
        Some(&pl_provider_fixture::RealtimeToolCall {
            item_id: "terminal-call",
            call_id: "terminal-call",
            name: "lookup",
            arguments: "{  \"key\" : \"value\" }".into(),
        }),
    );
    output.push(json!({"id":"terminal-call-second","type":"function_call","name":"lookup","call_id":"terminal-call-second","arguments":"{ \"key\" : \"second\" }","status":"completed"}));
    let fixture = FixtureServer::start(vec![
        Step::prompt(Protocol::ResponsesHttp, "terminal-only", 0, Reply::Sse(vec![
            json!({"type":"response.output_item.done","output_index":3,"item":output[3]}),
            json!({"type":"response.output_item.done","output_index":2,"item":output[2]}),
            json!({"type":"response.completed","response":{"id":"terminal-only","output":output,"usage":{"input_tokens":20,"output_tokens":5}}}),
        ])),
        Step::prompt(Protocol::ResponsesHttp, "terminal-only", 1,
            Reply::Sse(responses_text("complete", "terminal-next", "fixture-model")))
            .with_replay(pl_provider_fixture::ReplayExpectation { history: output.clone(), previous_response_id: None }),
    ]).await.unwrap();
    let runtime = pl_model::runtime::new_with_account_id(
        "fixture",
        pl_model::protocol::providers::openai::compatible_endpoint("fixture", fixture.base_url()),
        model("fixture-model", ModelTransportProfile::responses_http()),
    )
    .unwrap();
    let response = runtime
        .complete(
            request("terminal-only"),
            ModelInvocationContext::in_memory(Default::default()),
        )
        .await
        .unwrap();
    assert_eq!(response.tool_calls.len(), 2);
    assert_eq!(response.tool_calls[0].call_id, "terminal-call");
    assert_eq!(response.tool_calls[1].call_id, "terminal-call-second");
    let mut prefix = request("terminal-only");
    prefix.append_response(&response).unwrap();
    for call in &response.tool_calls {
        prefix.input.push(ModelContextItem::from(Message {
            role: MessageRole::Tool,
            content: MessageContent::text(format!("result for {}", call.call_id)),
            tool_result: Some(ToolResultRecord {
                data: None,
                item_id: call.id.clone(),
                call_id: call.call_id.clone(),
                name: call.name.clone(),
                kind: call.kind(),
            }),
            ..user("")
        }));
    }
    runtime
        .complete(
            prefix,
            ModelInvocationContext::in_memory(Default::default()),
        )
        .await
        .unwrap();
    assert!(
        serde_json::to_string(&response.replay)
            .unwrap()
            .contains("terminal answer")
    );
    let requests = fixture.finish().await.unwrap();
    let input = requests[1].body["input"].as_array().unwrap();
    let results = input
        .iter()
        .filter(|item| item["type"] == "function_call_output")
        .collect::<Vec<_>>();
    assert_eq!(results.len(), 2);
    assert_eq!(results[0]["call_id"], "terminal-call");
    assert_eq!(results[1]["call_id"], "terminal-call-second");
    for (kind, mutated) in [
        (
            "role",
            json!({"id":"bad","type":"message","role":"system","content":[{"type":"output_text","text":"elevated"}]}),
        ),
        (
            "tool-result",
            json!({"id":"bad","type":"function_call_output","call_id":"fabricated","output":"fabricated"}),
        ),
        (
            "conflict",
            json!({"id":"bad","type":"message","role":"assistant","content":[{"type":"output_text","text":"changed"}]}),
        ),
    ] {
        let initial = json!({"id":"bad","type":"message","role":"assistant","content":[{"type":"output_text","text":"original"}]});
        let events = vec![
            json!({"type":"response.output_item.done","output_index":0,"item":initial}),
            json!({"type":"response.completed","response":{"id":"rejected","output":[mutated],"usage":{"input_tokens":20,"output_tokens":5}}}),
        ];
        let fixture = FixtureServer::start(vec![Step::prompt(
            Protocol::ResponsesHttp,
            kind,
            0,
            Reply::Sse(events),
        )])
        .await
        .unwrap();
        let runtime = pl_model::runtime::new_with_account_id(
            "fixture",
            pl_model::protocol::providers::openai::compatible_endpoint(
                "fixture",
                fixture.base_url(),
            ),
            model("fixture-model", ModelTransportProfile::responses_http()),
        )
        .unwrap();
        assert!(
            runtime
                .complete(
                    request(kind),
                    ModelInvocationContext::in_memory(Default::default())
                )
                .await
                .is_err(),
            "{kind}"
        );
        fixture.finish().await.unwrap();
    }
}

/// 原生 reasoning item 的 output-only `status` 不能发送到严格 Responses 输入；保留其余
/// 原生字段与 function_call 身份。来源兼容性由带来源绑定的 Thread 帧单独验证。
#[tokio::test]
async fn responses_replay_strips_output_only_status_for_strict_input() {
    let output = vec![
        json!({"id":"source-reason","type":"reasoning","summary":[],"content":[{"type":"reasoning_text","text":"plan the search"}],"encrypted_content":"source-encrypted","status":"completed"}),
        json!({"id":"source-call","type":"function_call","name":"lookup","call_id":"source-call","arguments":"{\"key\":\"rust\"}","status":"completed"}),
        json!({"id":"source-message","type":"message","role":"assistant","phase":"final_answer","status":"completed","content":[{"type":"output_text","text":"Found the docs.","annotations":[]}]}),
    ];
    let mut source_events =
        vec![json!({"type":"response.created","response":{"id":"source-response"}})];
    for (index, item) in output.iter().enumerate() {
        source_events
            .push(json!({"type":"response.output_item.added","output_index":index,"item":item}));
        source_events
            .push(json!({"type":"response.output_item.done","output_index":index,"item":item}));
    }
    source_events.push(json!({"type":"response.completed","response":{"id":"source-response","output":output,"usage":{"input_tokens":9,"output_tokens":4}}}));
    let source = FixtureServer::start(vec![Step::prompt(
        Protocol::ResponsesHttp,
        "cross provider",
        0,
        Reply::Sse(source_events),
    )])
    .await
    .unwrap();
    let source_runtime = pl_model::runtime::new_with_account_id(
        "fixture",
        pl_model::protocol::providers::openai::compatible_endpoint("source", source.base_url()),
        model("source-model", ModelTransportProfile::responses_http()),
    )
    .unwrap();
    let response = source_runtime
        .complete(
            request("cross provider"),
            ModelInvocationContext::in_memory(Default::default()),
        )
        .await
        .unwrap();
    assert_eq!(response.tool_calls.len(), 1);

    let mut prefix = request("cross provider");
    prefix.append_response(&response).unwrap();
    for call in &response.tool_calls {
        prefix.input.push(ModelContextItem::from(Message {
            role: MessageRole::Tool,
            content: MessageContent::text(format!("docs for {}", call.call_id)),
            tool_result: Some(ToolResultRecord {
                data: None,
                item_id: call.id.clone(),
                call_id: call.call_id.clone(),
                name: call.name.clone(),
                kind: call.kind(),
            }),
            ..user("")
        }));
    }

    // 严格网关的期望输入：原生 reasoning 去掉 output-only `status`，其余事实（reasoning 身份、
    // 加密内容、function_call 身份）保持不变。
    let expected = output
        .iter()
        .map(|item| {
            let mut item = item.clone();
            if item["type"] == "reasoning" {
                item.as_object_mut().unwrap().remove("status");
            }
            item
        })
        .collect::<Vec<_>>();
    let target = FixtureServer::start(vec![
        Step::prompt(
            Protocol::ResponsesHttp,
            "cross provider",
            0,
            Reply::Sse(responses_text("done", "target-response", "target-model")),
        )
        .with_replay(pl_provider_fixture::ReplayExpectation {
            history: expected,
            previous_response_id: None,
        }),
    ])
    .await
    .unwrap();
    let target_runtime = pl_model::runtime::new_with_account_id(
        "fixture",
        pl_model::protocol::providers::openai::compatible_endpoint("target", target.base_url()),
        model("target-model", ModelTransportProfile::responses_http()),
    )
    .unwrap();
    target_runtime
        .complete(
            prefix,
            ModelInvocationContext::in_memory(Default::default()),
        )
        .await
        .unwrap();

    let records = target.finish().await.unwrap();
    let input = records[0].body["input"].as_array().unwrap();
    let reasoning = input
        .iter()
        .find(|item| item["type"] == "reasoning")
        .expect("replayed reasoning item");
    assert!(reasoning.get("status").is_none());
    assert_eq!(reasoning["id"], "source-reason");
    assert_eq!(reasoning["encrypted_content"], "source-encrypted");
    let call = input
        .iter()
        .find(|item| item["type"] == "function_call")
        .expect("replayed function call");
    assert_eq!(call["call_id"], "source-call");
    assert_eq!(call["name"], "lookup");
}

#[tokio::test]
async fn gui_fixture_accepts_either_order_of_main_and_optional_title_requests() {
    let title = match &gui_script()[0].request {
        RequestMatch::Prompt { text, .. } => text.clone(),
        _ => unreachable!(),
    };
    for (first, second) in [(GUI_PROMPT, title.as_str()), (title.as_str(), GUI_PROMPT)] {
        let fixture = FixtureServer::start(gui_script()).await.unwrap();
        let model = model("fixture-model", ModelTransportProfile::responses_http());
        complete(
            &fixture,
            model.clone(),
            request(first),
            ModelSession::default(),
        )
        .await;
        complete(&fixture, model, request(second), ModelSession::default()).await;
        let requests = fixture.finish().await.unwrap();
        assert_eq!(requests.len(), 2);
        assert!(requests.iter().all(|request| request.accepted));
    }
}

#[tokio::test]
async fn mixed_provider_events_preserve_identity_order_and_content() {
    let fixture = FixtureServer::start(vec![Step::prompt(
        Protocol::ResponsesHttp,
        "paced stress wire",
        0,
        Reply::PacedSse {
            events: 8,
            tokens_per_second: 5_000,
        },
    )])
    .await
    .unwrap();
    let runtime = pl_model::runtime::new_with_account_id(
        "fixture",
        pl_model::protocol::providers::openai::compatible_endpoint("fixture", fixture.base_url()),
        model("fixture-model", ModelTransportProfile::responses_http()),
    )
    .unwrap();

    let result = runtime
        .complete(
            request("paced stress wire"),
            ModelInvocationContext::in_memory(ModelSession::default()).with_trace_metadata(
                CompletionTraceContext {
                    session_id: "paced-session".into(),
                    turn_id: "paced-turn".into(),
                    inference_id: "paced-inference".into(),
                },
            ),
        )
        .await
        .unwrap();
    assert_eq!(result.accounting.usage.output_tokens, Some(8));
    assert_eq!(result.presentation_items.len(), 8);
    assert_eq!(
        result
            .content
            .as_deref()
            .unwrap_or_default()
            .matches("answer-")
            .count(),
        2
    );
    assert_eq!(
        result
            .reasoning_content
            .as_deref()
            .unwrap_or_default()
            .matches("thought-")
            .count(),
        2
    );
    for (index, item) in result.presentation_items.iter().enumerate() {
        assert_eq!(item.provider_item_id, format!("stress-item-{index}"));

        assert_eq!(
            item.parts[0].text,
            format!(
                "{}-{index} ",
                ["answer", "comment", "note", "thought"][index % 4]
            )
        );
    }
    assert_eq!(
        result.presentation_items[0].kind,
        CompletionPresentationItemKind::Text(ModelTextChannel::Final)
    );
    assert_eq!(
        result.presentation_items[1].kind,
        CompletionPresentationItemKind::Text(ModelTextChannel::Commentary)
    );
    assert_eq!(
        result.presentation_items[2].kind,
        CompletionPresentationItemKind::Reasoning
    );
    assert_eq!(
        result.presentation_items[2].parts[0].kind,
        CompletionPresentationPartKind::SummaryText
    );
    assert_eq!(
        result.presentation_items[3].parts[0].kind,
        CompletionPresentationPartKind::ReasoningText
    );
    fixture.finish().await.unwrap();
}

#[tokio::test]
async fn metadata_only_stream_keeps_total_response_time_without_a_first_token() {
    let fixture = FixtureServer::start(vec![Step::prompt(
        Protocol::ResponsesHttp,
        "metadata only stream",
        0,
        Reply::Sse(vec![
                json!({"type":"response.created","response":{"id":"metadata-only","model":"fixture-model"}}),
                json!({"type":"response.output_item.added","output_index":0,"item":{"id":"metadata-item","type":"message","role":"assistant","content":[]}}),
                json!({"type":"response.completed","response":{"id":"metadata-only","model":"fixture-model","usage":{"input_tokens":4,"output_tokens":6}}}),
            ]),
    )])
    .await
    .unwrap();
    let result = complete(
        &fixture,
        model("fixture-model", ModelTransportProfile::responses_http()),
        request("metadata only stream"),
        ModelSession::default(),
    )
    .await;
    let timing = result
        .timing
        .expect("a normalized terminal event still yields the total response window");
    assert_eq!(
        timing.first_output_source,
        pl_protocol::FirstOutputSource::Unobserved
    );
    assert_eq!(
        timing.ttft_millis, None,
        "metadata is not a first output increment"
    );
    assert_eq!(
        timing.decode_millis, None,
        "the first-token-to-terminal window is unknown without a first token"
    );

    assert_eq!(result.accounting.usage.output_tokens, Some(6));

    fixture.finish().await.unwrap();
}

#[tokio::test]
async fn complete_tool_items_and_terminal_backfill_observe_first_output() {
    for (terminal_only, incremental) in [(false, false), (true, false), (false, true)] {
        let item = json!({
            "type":"function_call", "id":"tool-item", "call_id":"tool-call",
            "name":"query", "arguments":"{\"q\":1}"
        });
        let mut events = vec![
            json!({"type":"response.created","response":{"id":"tool-timing","model":"fixture-model"}}),
            json!({"type":"response.output_item.added","output_index":0,"item":{
                "type":"function_call", "id":"tool-item","call_id":"tool-call","name":"query","arguments":""
            }}),
        ];
        if incremental {
            events.push(json!({"type":"response.function_call_arguments.delta",
                "item_id":"tool-item","output_index":0,"delta":"{\"q\":1}"}));
        }
        if !terminal_only {
            events.push(json!({"type":"response.output_item.done","output_index":0,"item":item}));
        }
        events.push(json!({"type":"response.completed","response":{
            "id":"tool-timing","model":"fixture-model","output":[item],
            "usage":{"input_tokens":4,"output_tokens":6}
        }}));
        let fixture = FixtureServer::start(vec![Step::prompt(
            Protocol::ResponsesHttp,
            "complete tool timing",
            0,
            Reply::Sse(events),
        )])
        .await
        .unwrap();
        let result = complete(
            &fixture,
            model("fixture-model", ModelTransportProfile::responses_http()),
            request("complete tool timing"),
            ModelSession::default(),
        )
        .await;
        assert_eq!(result.tool_calls.len(), 1);
        let timing = result.timing.unwrap();
        assert_eq!(
            timing.first_output_source,
            if incremental {
                pl_protocol::FirstOutputSource::Incremental
            } else {
                pl_protocol::FirstOutputSource::CompletedToolInput
            }
        );
        assert_eq!(
            timing.ttft_millis.unwrap() + timing.decode_millis.unwrap(),
            timing.response_millis
        );
        fixture.finish().await.unwrap();
    }
}

#[tokio::test]
async fn untrustworthy_usage_never_becomes_a_throughput_sample() {
    let fixture = FixtureServer::start(vec![
        Step::prompt(
            Protocol::ResponsesHttp,
            "invalid usage stream",
            0,
            Reply::Sse(vec![
                json!({"type":"response.created","response":{"id":"invalid-usage","model":"fixture-model"}}),
                json!({"type":"response.output_item.added","output_index":0,"item":{"id":"invalid-item","type":"message","role":"assistant","content":[]}}),
                json!({"type":"response.output_text.delta","output_index":0,"item_id":"invalid-item","content_index":0,"delta":"partial"}),
                json!({"type":"response.completed","response":{"id":"invalid-usage","model":"fixture-model","usage":{"input_tokens":1,"output_tokens":2,"total_tokens":9}}}),
                ]),
        ),
        Step::prompt(
            Protocol::ResponsesHttp,
            "missing output stream",
            1,
            Reply::Sse(vec![
                json!({"type":"response.created","response":{"id":"missing-output","model":"fixture-model"}}),
                json!({"type":"response.output_item.added","output_index":0,"item":{"id":"missing-item","type":"message","role":"assistant","content":[]}}),
                json!({"type":"response.output_text.delta","output_index":0,"item_id":"missing-item","content_index":0,"delta":"partial"}),
                json!({"type":"response.completed","response":{"id":"missing-output","model":"fixture-model","usage":{"input_tokens":4}}}),
                ]),
        ),
    ])
    .await
    .unwrap();
    let invalid = complete(
        &fixture,
        model("fixture-model", ModelTransportProfile::responses_http()),
        request("invalid usage stream"),
        ModelSession::default(),
    )
    .await;
    let timing = invalid
        .timing
        .expect("the timing window does not depend on usage validity");
    assert!(timing.ttft_millis.is_some());
    assert_eq!(
        pl_model::model::usage::throughput_output_tokens(timing, &invalid.accounting.usage),
        None,
        "an invalid usage report cannot produce throughput"
    );

    let missing = complete(
        &fixture,
        model("fixture-model", ModelTransportProfile::responses_http()),
        request("missing output stream"),
        ModelSession::default(),
    )
    .await;
    let timing = missing
        .timing
        .expect("a missing output count still keeps the response window");

    assert_eq!(
        pl_model::model::usage::throughput_output_tokens(timing, &missing.accounting.usage),
        None,
        "a missing output count is not a zero-token sample"
    );
    fixture.finish().await.unwrap();
}

#[tokio::test]
async fn responses_message_parts_retain_distinct_provider_identity_and_content() {
    for websocket in [false, true] {
        let item = json!({"id":"message-a","type":"message","role":"assistant","content":[
            {"type":"refusal","refusal":""},
            {"id":"part-a","type":"output_text","text":"first "},
            {"id":"part-b","type":"output_text","text":"second"}
        ]});
        let first = json!({"type":"response.content_part.added","item_id":"message-a",
            "output_index":0,"content_index":1,"part":{"type":"output_text","text":""}});
        let second = json!({"type":"response.content_part.added","output_index":0,
            "content_index":2,"part":{"type":"output_text","text":"second"}});
        let events = vec![
            json!({"type":"response.created","response":{"id":"parts-response","model":"parts-model"}}),
            json!({"type":"response.output_item.added","output_index":0,"item":{"id":"message-a","type":"message","role":"assistant","content":[]}}),
            json!({"type":"response.content_part.added","item_id":"message-a","output_index":0,
                "content_index":0,"part":{"type":"refusal","refusal":""}}),
            first.clone(),
            first,
            second.clone(),
            second,
            json!({"type":"response.output_text.delta","item_id":"message-a","content_index":1,"delta":"first "}),
            json!({"type":"response.output_text.delta","item_id":"message-a","content_index":2,"delta":"second"}),
            json!({"type":"response.content_part.done","item_id":"message-a","output_index":0,
                "content_index":2,"part":{"type":"output_text","text":"second"}}),
            json!({"type":"response.output_item.done","output_index":0,"item":item}),
            json!({"type":"response.completed","response":{"id":"parts-response","model":"parts-model",
                "output":[item],"usage":{"input_tokens":1,"output_tokens":2}}}),
        ];
        let (protocol, profile, reply) = if websocket {
            (
                Protocol::ResponsesWebSocket,
                ModelTransportProfile::responses_websocket(),
                Reply::WebSocket(events),
            )
        } else {
            (
                Protocol::ResponsesHttp,
                ModelTransportProfile::responses_http(),
                Reply::Sse(events),
            )
        };
        let fixture = FixtureServer::start(vec![Step::prompt(protocol, "two parts", 0, reply)])
            .await
            .unwrap();
        let runtime = pl_model::runtime::new_with_account_id(
            "fixture",
            pl_model::protocol::providers::openai::compatible_endpoint(
                "fixture",
                fixture.base_url(),
            ),
            model("parts-model", profile),
        )
        .unwrap();
        let session = ModelSession::default();

        let result = runtime
            .complete(
                request("two parts"),
                ModelInvocationContext::in_memory(session.clone()).with_trace_metadata(
                    CompletionTraceContext {
                        session_id: "parts-session".into(),
                        turn_id: "parts-turn".into(),
                        inference_id: "parts-inference".into(),
                    },
                ),
            )
            .await
            .unwrap();
        assert_eq!(result.content.as_deref(), Some("first second"));
        assert_eq!(result.presentation_items.len(), 1);
        let item = &result.presentation_items[0];
        assert_eq!(item.provider_item_id, "message-a");
        assert_eq!(item.output_index, Some(0));
        assert_eq!(
            item.parts
                .iter()
                .map(|part| (part.content_index, part.provider_part_id.as_deref()))
                .collect::<Vec<_>>(),
            vec![(1, Some("part-a")), (2, Some("part-b"))]
        );
        assert_eq!(
            item.parts
                .iter()
                .map(|part| part.text.as_str())
                .collect::<Vec<_>>(),
            ["first ", "second"]
        );
        session.close().await.unwrap();
        assert_eq!(fixture.finish().await.unwrap().len(), 1);
    }
}

#[tokio::test]
async fn responses_content_part_added_rejects_invalid_parts_without_losing_prefix() {
    for (label, field, value) in [
        ("missing part", "part", Value::Null),
        ("non-object part", "part", json!([])),
        ("missing type", "part", json!({"text":""})),
        ("invalid type", "part", json!({"type":42,"text":""})),
        ("missing text", "part", json!({"type":"output_text"})),
        (
            "invalid text",
            "part",
            json!({"type":"output_text","text":42}),
        ),
        (
            "null text",
            "part",
            json!({"type":"output_text","text":null}),
        ),
        ("missing item identity", "item_id", Value::Null),
        ("empty item identity", "item_id", json!("")),
        ("missing output index", "output_index", Value::Null),
        ("missing content index", "content_index", Value::Null),
        ("negative content index", "content_index", json!(-1)),
        (
            "overflowing content index",
            "content_index",
            json!(u64::from(u32::MAX) + 1),
        ),
    ] {
        let mut invalid = json!({
            "type":"response.content_part.added","item_id":"invalid-item",
            "output_index":9,"content_index":1,"part":{"type":"output_text","text":""}
        });
        invalid[field] = value;
        let fixture = FixtureServer::start(vec![Step::prompt(
            Protocol::ResponsesHttp,
            "invalid part",
            0,
            Reply::Sse(vec![
                json!({"type":"response.created","response":{"id":"invalid-part-response","model":"parts-model"}}),
                json!({"type":"response.output_item.added","output_index":0,
                    "item":{"id":"retained","type":"message","role":"assistant","content":[]}}),
                json!({"type":"response.output_text.delta","item_id":"retained",
                    "content_index":0,"delta":"retained prefix"}),
                invalid,
            ]),
        )])
        .await
        .unwrap();
        let runtime = pl_model::runtime::new_with_account_id(
            "fixture",
            pl_model::protocol::providers::openai::compatible_endpoint(
                "fixture",
                fixture.base_url(),
            ),
            model("parts-model", ModelTransportProfile::responses_http()),
        )
        .unwrap();
        let session = ModelSession::default();
        let failure = runtime
            .complete(
                request("invalid part"),
                ModelInvocationContext::in_memory(session.clone()),
            )
            .await
            .expect_err(label);
        assert_eq!(
            failure
                .source
                .provider_failure_ref()
                .unwrap()
                .code
                .as_deref(),
            Some("invalid_response"),
            "{label}"
        );
        let progress = failure
            .partial_progress
            .expect("accepted prefix is retained");
        assert_eq!(progress.parts().len(), 1, "{label}: no fabricated part");
        assert_eq!(progress.parts()[0].text(), "retained prefix", "{label}");
        session.close().await.unwrap();
        assert_eq!(
            fixture.finish().await.unwrap().len(),
            1,
            "{label}: no retry"
        );
    }
}

#[tokio::test]
async fn responses_empty_content_part_start_keeps_content_timing_unobserved() {
    let fixture = FixtureServer::start(vec![Step::prompt(
        Protocol::ResponsesHttp,
        "empty text part",
        0,
        Reply::Sse(vec![
                json!({"type":"response.created","response":{"id":"empty-part-response","model":"parts-model"}}),
                json!({"type":"response.output_item.added","output_index":0,
                    "item":{"id":"empty-part","type":"message","role":"assistant","content":[]}}),
                json!({"type":"response.content_part.added","output_index":0,"item_id":"empty-part",
                    "content_index":0,"part":{"type":"output_text","text":""}}),
                json!({"type":"response.output_item.done","output_index":0,
                    "item":{"id":"empty-part","type":"message","role":"assistant",
                        "content":[{"type":"output_text","text":""}]}}),
                json!({"type":"response.completed","response":{"id":"empty-part-response",
                    "model":"parts-model","usage":{"input_tokens":1,"output_tokens":0}}}),
            ]),
    )])
    .await
    .unwrap();
    let result = complete(
        &fixture,
        model("parts-model", ModelTransportProfile::responses_http()),
        request("empty text part"),
        ModelSession::default(),
    )
    .await;
    assert!(result.content.as_deref().unwrap_or_default().is_empty());
    assert_eq!(result.presentation_items.len(), 1);
    assert!(result.presentation_items[0].parts[0].text.is_empty());
    let timing = result.timing.unwrap();
    assert_eq!(
        timing.first_output_source,
        pl_protocol::FirstOutputSource::Unobserved
    );
    assert_eq!(timing.ttft_millis, None);
    assert_eq!(timing.decode_millis, None);
    assert_eq!(
        pl_model::model::usage::throughput_output_tokens(timing, &result.accounting.usage),
        None
    );
    assert_eq!(fixture.finish().await.unwrap().len(), 1);
}

#[tokio::test]
#[ignore = "两万项流式规模检查，由 Rust Scale Checks 定时或手动运行"]
async fn full_gui_stress_stream_reaches_model_public_api_without_loss() {
    let fixture = FixtureServer::start(vec![Step::prompt(
        Protocol::ResponsesHttp,
        "full paced stress wire",
        0,
        Reply::PacedSse {
            events: pl_provider_fixture::STRESS_EVENT_COUNT,
            tokens_per_second: pl_provider_fixture::STRESS_TOKENS_PER_SECOND,
        },
    )])
    .await
    .unwrap();
    let result = complete(
        &fixture,
        model("fixture-model", ModelTransportProfile::responses_http()),
        request("full paced stress wire"),
        ModelSession::default(),
    )
    .await;
    assert_eq!(result.accounting.usage.output_tokens, Some(20_000));
    assert_eq!(result.presentation_items.len(), 20_000);
    assert_eq!(
        result.presentation_items[19_999].provider_item_id,
        "stress-item-19999"
    );
    assert_eq!(result.presentation_items[19_999].output_index, Some(19_999));
    assert_eq!(
        result
            .content
            .as_deref()
            .unwrap_or_default()
            .matches("answer-")
            .count(),
        5_000
    );
    assert_eq!(
        result
            .reasoning_content
            .as_deref()
            .unwrap_or_default()
            .matches("thought-")
            .count(),
        5_000
    );
    let report = fixture.shutdown().await.unwrap();
    report.verify().unwrap();
    let stress = report.stress.unwrap();
    assert_eq!(stress.emitted_events, 20_000);
    assert!(stress.finished_unix_millis.is_some());
    assert!(stress.elapsed_millis >= 3_800);
}

#[tokio::test]
async fn responses_http_preserves_text_reasoning_and_reported_usage() {
    let mut events = responses_text("answer", "response-1", "gpt-fixture");
    events.insert(
        1,
        json!({"type":"response.reasoning_text.delta","item_id":"reason-1","delta":"considering"}),
    );
    events.insert(2, json!({"type":"response.reasoning_summary_text.delta","item_id":"reason-1","summary_index":0,"delta":"brief thought"}));
    let fixture = FixtureServer::start(vec![Step::prompt(
        Protocol::ResponsesHttp,
        "question",
        0,
        Reply::Sse(events),
    )])
    .await
    .unwrap();
    let model = model("gpt-fixture", ModelTransportProfile::responses_http());
    let result = complete(
        &fixture,
        model,
        request("question"),
        ModelSession::default(),
    )
    .await;
    assert_eq!(result.content.as_deref(), Some("answer"));
    assert_eq!(result.reasoning_content.as_deref(), Some("considering"));
    assert_eq!(result.response_id.as_deref(), Some("response-1"));
    assert_eq!(result.accounting.usage.input_tokens, Some(11));
    assert_eq!(result.accounting.usage.output_tokens, Some(5));
    assert_eq!(result.accounting.usage.cache_read_tokens, Some(2));
    assert_eq!(result.accounting.usage.reasoning_tokens, Some(1));
    let records = fixture.finish().await.unwrap();
    assert_eq!(records[0].body["model"], "gpt-fixture");
    assert_eq!(records[0].body["store"], false);
    assert_eq!(records[0].body["stream"], true);
}

#[tokio::test]
async fn websocket_keeps_session_connection_and_continuation_scoped_to_it() {
    let fixture = FixtureServer::start(vec![
        Step::prompt(
            Protocol::ResponsesWebSocket,
            "first",
            0,
            Reply::WebSocket(responses_text("one", "ws-1", "ws-fixture")),
        ),
        Step::prompt(
            Protocol::ResponsesWebSocket,
            "second",
            1,
            Reply::WebSocket(responses_text("two", "ws-2", "ws-fixture")),
        ),
    ])
    .await
    .unwrap();
    let session = ModelSession::default();
    let model = tiered_model(
        "ws-fixture",
        ModelTransportProfile::responses_websocket(),
        "priority",
    );
    let runtime = pl_model::runtime::new_with_account_id(
        "fixture",
        pl_model::protocol::providers::openai::compatible_endpoint("fixture", fixture.base_url()),
        model,
    )
    .unwrap();
    let mut first_input = request("first");
    first_input.service_tier = Some("priority".into());
    let first = runtime
        .complete(
            first_input.clone(),
            ModelInvocationContext::in_memory(session.clone()),
        )
        .await
        .unwrap();
    assert_eq!(first.content.as_deref(), Some("one"));
    let mut second_input = first_input;
    second_input.append_response(&first).unwrap();
    second_input.input.push(user("second").into());
    let second = runtime
        .complete(
            second_input,
            ModelInvocationContext::in_memory(session.clone()),
        )
        .await
        .unwrap();
    assert_eq!(second.content.as_deref(), Some("two"));
    session.close().await.unwrap();
    let records = fixture.finish().await.unwrap();
    assert_eq!(records.len(), 2);
    assert_eq!(records[0].body["type"], "response.create");
    assert_eq!(records[0].body["service_tier"], "priority");
    assert_eq!(records[1].body["type"], "response.create");
    assert_eq!(records[1].body["service_tier"], "priority");
    assert_eq!(records[1].body["store"], false);
    assert_eq!(records[1].body["previous_response_id"], "ws-1");
    assert_eq!(records[1].body["input"].as_array().unwrap().len(), 1);
    assert_eq!(records[1].body["input"][0]["content"][0]["text"], "second");
}

#[tokio::test]
async fn chat_consumes_separate_usage_chunk_and_reasoning_content() {
    let fixture = FixtureServer::start(vec![Step::prompt(
        Protocol::Chat,
        "chat request",
        0,
        Reply::Sse(chat_events("chat answer", "chat-fixture")),
    )])
    .await
    .unwrap();
    let mut selected = request("chat request");
    selected.service_tier = Some("regional-priority".into());
    let result = complete(
        &fixture,
        tiered_model(
            "chat-fixture",
            ModelTransportProfile::chat_completions_http(),
            "regional-priority",
        ),
        selected,
        ModelSession::default(),
    )
    .await;
    assert_eq!(result.content.as_deref(), Some("chat answer"));
    assert_eq!(result.reasoning_content.as_deref(), Some("thinking "));
    assert_eq!(result.accounting.usage.total_tokens, Some(24));
    assert_eq!(result.accounting.usage.cache_read_tokens, Some(3));
    assert_eq!(result.accounting.usage.reasoning_tokens, Some(2));
    let records = fixture.finish().await.unwrap();
    assert_eq!(records[0].body["stream_options"]["include_usage"], true);
    assert_eq!(records[0].body["service_tier"], "regional-priority");
    assert_eq!(records[0].path, "/v1/chat/completions");
}

#[tokio::test]
async fn responses_function_call_has_stable_item_and_call_id() {
    let events = vec![
        json!({"type":"response.created","response":{"id":"tools-1","model":"tools-fixture"}}),
        json!({"type":"response.output_item.added","item":{"id":"item-7","type":"function_call","name":"lookup"}}),
        json!({"type":"response.function_call_arguments.delta","item_id":"item-7","call_id":"call-7","delta":"{\"term\":\"rust\"}"}),
        json!({"type":"response.output_item.done","item":{"id":"item-7","call_id":"call-7","type":"function_call","name":"lookup","arguments":"{\"term\":\"rust\"}"}}),
        json!({"type":"response.completed","response":{"id":"tools-1","model":"tools-fixture","usage":{"input_tokens":8,"output_tokens":4}}}),
    ];
    let fixture = FixtureServer::start(vec![Step::prompt(
        Protocol::ResponsesHttp,
        "find it",
        0,
        Reply::Sse(events),
    )])
    .await
    .unwrap();
    let call = complete(
        &fixture,
        model("tools-fixture", ModelTransportProfile::responses_http()),
        CompletionRequest::builder()
            .messages(vec![user("find it")])
            .tools(vec![pl_model::completion::tool_definition_to_spec(
                &pl_agent_tool::ToolDefinition::json(
                    "lookup",
                    "Look up term",
                    json!({"type":"object","properties":{"term":{"type":"string"}}}),
                )
                .unwrap(),
                pl_model::completion::ToolCallPolicy::DirectOnly,
            )])
            .build(),
        ModelSession::default(),
    )
    .await;
    assert_eq!(call.tool_calls.len(), 1);
    assert_eq!(call.tool_calls[0].id, "item-7");
    assert_eq!(call.tool_calls[0].call_id, "call-7");
    assert_eq!(call.tool_calls[0].name, "lookup");
    assert_eq!(
        call.tool_calls[0].history_record().arguments,
        json!("{\"term\":\"rust\"}")
    );
    let records = fixture.finish().await.unwrap();
    assert_eq!(records[0].body["tools"][0]["name"], "lookup");
}

#[tokio::test]
async fn zhipu_responses_repairs_bare_wait_enums_in_stream_and_terminal_replay() {
    let arguments =
        r#"{"kind":task,"mode":all,"refs":[{"callIndex":0},{"callIndex":1}],"timeoutMs":115000}"#;
    let repaired = r#"{"kind":"task","mode":"all","refs":[{"callIndex":0},{"callIndex":1}],"timeoutMs":115000}"#;
    let item = json!({
        "id":"item-w", "call_id":"call-w", "type":"function_call",
        "name":"wait", "arguments":arguments
    });
    let events = vec![
        json!({"type":"response.created","response":{"id":"wait-1","model":"glm-5.4"}}),
        json!({"type":"response.output_item.added","output_index":0,"item":{
            "id":"item-w","call_id":"call-w","type":"function_call","name":"wait","arguments":""
        }}),
        json!({"type":"response.function_call_arguments.delta","item_id":"item-w","output_index":0,"delta":arguments}),
        json!({"type":"response.function_call_arguments.done","item_id":"item-w","output_index":0,"name":"wait","arguments":arguments}),
        json!({"type":"response.output_item.done","output_index":0,"item":item}),
        json!({"type":"response.completed","response":{
            "id":"wait-1","model":"glm-5.4","output":[item],
            "usage":{"input_tokens":8,"output_tokens":4}
        }}),
    ];
    let fixture = FixtureServer::start(vec![Step::prompt(
        Protocol::ResponsesHttp,
        "wait for both tasks",
        0,
        Reply::Sse(events),
    )])
    .await
    .unwrap();
    let mut endpoint =
        pl_model::protocol::providers::glm::coding_plan_endpoint(Some(fixture.base_url()));
    endpoint.bearer_token = Some("local-only".into());
    let runtime = pl_model::runtime::new_with_account_id(
        "fixture",
        endpoint,
        model("glm-5.4", ModelTransportProfile::responses_http()),
    )
    .unwrap();
    let reply = runtime
        .complete(
            CompletionRequest::builder()
                .messages(vec![user("wait for both tasks")])
                .tools(vec![pl_model::completion::tool_definition_to_spec(
                    &pl_agent_tool::ToolDefinition::json("wait", "Wait", json!({"type":"object"}))
                        .unwrap(),
                    pl_model::completion::ToolCallPolicy::DirectOnly,
                )])
                .build(),
            ModelInvocationContext::in_memory(Default::default()),
        )
        .await
        .unwrap();
    assert_eq!(reply.tool_calls.len(), 1);
    assert_eq!(reply.tool_calls[0].call_id, "call-w");
    assert_eq!(
        reply.tool_calls[0].history_record().arguments,
        json!(repaired)
    );
    assert_eq!(fixture.finish().await.unwrap()[0].path, "/v1/responses");
}

#[tokio::test]
async fn apply_patch_freeform_declares_custom_grammar_for_native_responses() {
    use pl_core::{
        context::{ContextRecord, ContextSnapshot},
        model::{ModelRequest, ModelToolDeclaration, ToolCallMode},
    };
    use pl_model::runtime::{ThreadModel, model_response_receipt, thread_tool_declaration};
    let patch = "*** Begin Patch\n*** Add File: notes.txt\n+hello\n*** End Patch";
    let events = vec![
        json!({"type":"response.created","response":{"id":"custom-1"}}),
        json!({"type":"response.output_item.added","item":{"id":"custom-item","call_id":"custom-call","type":"custom_tool_call","name":"apply_patch"}}),
        json!({"type":"response.custom_tool_call_input.delta","item_id":"custom-item","call_id":"custom-call","delta":patch}),
        json!({"type":"response.output_item.done","item":{"id":"custom-item","call_id":"custom-call","type":"custom_tool_call","name":"apply_patch","input":patch,"caller":{"type":"program","caller_id":"program-1"}}}),
        json!({"type":"response.completed","response":{"id":"custom-1","usage":{"input_tokens":8,"output_tokens":4}}}),
    ];
    let fixture = FixtureServer::start(vec![Step::prompt(
        Protocol::ResponsesHttp,
        "patch it",
        0,
        Reply::Sse(events),
    )])
    .await
    .unwrap();
    let mut endpoint = pl_model::protocol::providers::openai::endpoint(Some(fixture.base_url()));
    endpoint.apply_patch_tool_type = Some(ApplyPatchToolType::Freeform);
    let runtime =
        pl_model::runtime::new_with_account_id("fixture", endpoint, custom_tool_model()).unwrap();
    let mut session =
        ModelFactory::new(ThreadModel::new(runtime, None).with_in_memory_settlement())
            .open_session()
            .await
            .unwrap();
    let prepared = session
        .prepare(ModelRequest {
            thread_id: "patch-thread".into(),
            turn_id: "patch-turn".into(),
            attempt_id: "patch-attempt".into(),
            context: ContextSnapshot {
                revision: 1,
                records: vec![ContextRecord {
                    tool_data: Default::default(),
                    id: "patch-input".into(),
                    turn_id: Some("patch-turn".into()),
                    source: ContextSource::User,
                    content: vec![ContextContent::Text {
                        text: "patch it".into(),
                    }],
                    tool_calls: vec![],
                }]
                .into(),
            },
            tools: vec![ModelToolDeclaration {
                presentation_contract: Some(pl_core::model::ToolPresentationContract::new(
                    "builtin.apply_patch@1",
                )),
                tool_id: "patch-executor".into(),
                declaration: thread_tool_declaration(&apply_patch_declaration()).unwrap(),
            }]
            .into(),
            tool_call_mode: ToolCallMode::Parallel,
            solo_tool_ids: Default::default(),
            committed_private_context: None,
            resources: None,
            cancellation: Default::default(),
            progress: None,
            members: None,
        })
        .await
        .unwrap();
    let output = prepared.execute().await.unwrap();
    session.close().await.unwrap();
    assert_eq!(output.tool_calls.len(), 1);
    assert_eq!(output.tool_calls[0].tool_id, "patch-executor");
    assert_eq!(output.tool_calls[0].arguments.format(), "text/plain");
    assert_eq!(output.tool_calls[0].arguments.content(), patch);
    assert_eq!(
        output.tool_calls[0].presentation_contract,
        Some(pl_core::model::ToolPresentationContract::new(
            "builtin.apply_patch@1",
        ))
    );
    assert_frozen_tool_bindings(&output.content, &output.tool_calls);
    // A pre-field frame has no evidence, not a contract inferred from its name or shape.
    let mut legacy_output = output.clone();
    legacy_output.tool_calls[0].presentation_contract = None;
    for content in &mut legacy_output.content {
        if let ContextContent::Opaque { payload } = content
            && payload.format() == "pl.model.assistant"
        {
            let mut frame: Value = serde_json::from_str(payload.content()).unwrap();
            frame["bindings"][0]
                .as_object_mut()
                .unwrap()
                .remove("presentationContract");
            *payload = pl_core::context::OpaquePayload::new(
                payload.format(),
                payload.version(),
                frame.to_string(),
            )
            .unwrap();
        }
    }
    assert!(model_response_receipt(&legacy_output).unwrap().is_some());
    legacy_output.tool_calls[0].presentation_contract =
        Some(pl_core::model::ToolPresentationContract::generic());
    assert!(model_response_receipt(&legacy_output).is_err());
    let result = model_response_receipt(&output).unwrap().unwrap().response;
    assert_eq!(result.tool_calls.len(), 1);
    let call = &result.tool_calls[0];
    assert_eq!(call.id, "custom-item");
    assert_eq!(call.call_id, "custom-call");
    assert_eq!(call.kind(), ToolCallKind::Custom);
    assert_eq!(call.payload_text(), patch);
    assert_eq!(
        call.caller,
        Some(ToolCallCaller::Program {
            caller_id: "program-1".into()
        })
    );
    let records = fixture.finish().await.unwrap();
    let tool = &records[0].body["tools"][0];
    assert!(!tool.to_string().contains("presentationContract"));
    assert!(!tool.to_string().contains("presentation_contract"));
    assert!(!tool.to_string().contains("builtin.apply_patch@1"));
    assert_eq!(tool["type"], "custom");
    assert_eq!(tool["name"], "apply_patch");
    let description = tool["description"].as_str().unwrap();
    assert_eq!(description, apply_patch_declaration().description());
    assert!(description.contains("FREEFORM"));
    assert!(description.contains("do not wrap the patch in JSON"));
    assert_eq!(tool["format"]["type"], "grammar");
    assert_eq!(tool["format"]["syntax"], "lark");
    assert!(
        tool["format"]["definition"]
            .as_str()
            .unwrap()
            .contains("*** Begin Patch")
    );
}

#[tokio::test]
async fn apply_patch_falls_back_to_function_without_freeform_tool_type() {
    let fixture = FixtureServer::start(vec![Step::prompt(
        Protocol::ResponsesHttp,
        "patch fallback",
        0,
        Reply::Sse(responses_text("ready", "fallback-1", "custom-tool-fixture")),
    )])
    .await
    .unwrap();
    let mut endpoint = pl_model::protocol::providers::openai::endpoint(Some(fixture.base_url()));
    endpoint.apply_patch_tool_type = None;
    let runtime =
        pl_model::runtime::new_with_account_id("fixture", endpoint, custom_tool_model()).unwrap();
    let lookup_schema = json!({
        "$schema": "https://json-schema.org/draft/2020-12/schema",
        "title": "Lookup by name or id",
        "anyOf": [
            {
                "type":"object",
                "properties":{"name":{"type":"string"}},
                "additionalProperties":true
            },
            {
                "type":"object",
                "properties":{"id":{"type":"integer"}},
                "additionalProperties":false
            }
        ]
    });
    let lookup_definition =
        pl_agent_tool::ToolDefinition::json("lookup", "Look up a symbol", lookup_schema.clone())
            .unwrap();
    runtime
        .complete(
            CompletionRequest::builder()
                .messages(vec![user("patch fallback")])
                .tools(vec![
                    apply_patch_declaration(),
                    pl_model::completion::tool_definition_to_spec(
                        &pl_agent_tool::ToolDefinition::grammar(
                            "query",
                            "Query",
                            "lark",
                            "start: WORD",
                        )
                        .unwrap(),
                        pl_model::completion::ToolCallPolicy::DirectOnly,
                    ),
                    pl_model::completion::tool_definition_to_spec(
                        &lookup_definition,
                        pl_model::completion::ToolCallPolicy::DirectOnly,
                    ),
                ])
                .build(),
            ModelInvocationContext::in_memory(Default::default()),
        )
        .await
        .unwrap();
    let records = fixture.finish().await.unwrap();
    let tools = records[0].body["tools"].as_array().unwrap();
    let patch = tools
        .iter()
        .find(|tool| tool["name"] == "apply_patch")
        .unwrap();
    assert_eq!(patch["type"], "function");
    let description = patch["description"].as_str().unwrap().to_ascii_lowercase();
    assert!(description.contains("required `input` string"));
    assert!(!description.contains("freeform"));
    assert!(!description.contains("do not wrap the patch in json"));
    assert_eq!(patch["parameters"]["required"], json!(["input"]));
    assert_eq!(patch["parameters"]["properties"]["input"]["type"], "string");
    assert!(
        patch["parameters"]["properties"]["input"]["description"]
            .as_str()
            .unwrap()
            .contains("*** Begin Patch")
    );
    let query = tools.iter().find(|tool| tool["name"] == "query").unwrap();
    assert_eq!(query["type"], "custom");
    assert_eq!(query["format"]["type"], "grammar");
    let lookup = tools.iter().find(|tool| tool["name"] == "lookup").unwrap();
    assert_eq!(lookup["type"], "function");
    assert_eq!(lookup["parameters"]["type"], "object");
    assert_eq!(lookup["parameters"]["anyOf"], lookup_schema["anyOf"]);
    assert!(lookup["parameters"].get("title").is_none());
    assert!(lookup["parameters"].get("$schema").is_none());
    assert!(lookup["parameters"].get("additionalProperties").is_none());
    assert_eq!(
        lookup_definition.input(),
        &pl_agent_tool::InputFormat::JsonSchema(lookup_schema)
    );
}

#[tokio::test]
async fn apply_patch_falls_back_to_function_on_non_native_endpoint() {
    let fixture = FixtureServer::start(vec![Step::prompt(
        Protocol::ResponsesHttp,
        "patch fallback",
        0,
        Reply::Sse(responses_text("ready", "fallback-1", "custom-tool-fixture")),
    )])
    .await
    .unwrap();
    let mut endpoint = pl_model::protocol::providers::openai::endpoint(Some(fixture.base_url()));
    endpoint.tool_wire_policy = ToolWirePolicy::FunctionFallback;
    endpoint.apply_patch_tool_type = Some(ApplyPatchToolType::Freeform);
    let runtime =
        pl_model::runtime::new_with_account_id("fixture", endpoint, custom_tool_model()).unwrap();
    runtime
        .complete(
            CompletionRequest::builder()
                .messages(vec![user("patch fallback")])
                .tools(vec![apply_patch_declaration()])
                .build(),
            ModelInvocationContext::in_memory(Default::default()),
        )
        .await
        .unwrap();
    let records = fixture.finish().await.unwrap();
    let patch = &records[0].body["tools"][0];
    assert_eq!(patch["name"], "apply_patch");
    assert_eq!(patch["type"], "function");
    let description = patch["description"].as_str().unwrap().to_ascii_lowercase();
    assert!(description.contains("required `input` string"));
    assert!(!description.contains("freeform"));
    assert!(!description.contains("do not wrap the patch in json"));
    assert_eq!(patch["parameters"]["required"], json!(["input"]));
    assert_eq!(patch["parameters"]["properties"]["input"]["type"], "string");
}

#[tokio::test]
async fn apply_patch_falls_back_to_function_without_required_model_capabilities() {
    for (custom_tools, freeform_tools) in [(false, true), (true, false)] {
        let fixture = FixtureServer::start(vec![Step::prompt(
            Protocol::ResponsesHttp,
            "patch fallback",
            0,
            Reply::Sse(responses_text("ready", "fallback-1", "custom-tool-fixture")),
        )])
        .await
        .unwrap();
        let mut endpoint =
            pl_model::protocol::providers::openai::endpoint(Some(fixture.base_url()));
        endpoint.apply_patch_tool_type = Some(ApplyPatchToolType::Freeform);
        let mut info = custom_tool_model();
        info.extra.capabilities.tools.custom_tools = custom_tools;
        info.extra.capabilities.tools.freeform_tools = freeform_tools;
        let runtime = pl_model::runtime::new_with_account_id("fixture", endpoint, info).unwrap();
        runtime
            .complete(
                CompletionRequest::builder()
                    .messages(vec![user("patch fallback")])
                    .tools(vec![apply_patch_declaration()])
                    .build(),
                ModelInvocationContext::in_memory(Default::default()),
            )
            .await
            .unwrap();
        let records = fixture.finish().await.unwrap();
        let patch = &records[0].body["tools"][0];
        assert_eq!(patch["type"], "function");
        assert_eq!(patch["parameters"]["required"], json!(["input"]));
        assert_eq!(patch["parameters"]["properties"]["input"]["type"], "string");
    }
}

#[tokio::test]
async fn xai_responses_preserves_effort_cache_scope_and_function_schema() {
    let mut info = model("xai-fixture", ModelTransportProfile::responses_http());
    info.extra.capabilities.reasoning = true;
    info.extra.parameters.push(
        serde_json::from_value(json!({
            "name":"effort",
            "candidates":["high"],
            "wire":{"high":{"set":[{"path":"reasoning.effort","value":"high"}]}}
        }))
        .unwrap(),
    );
    let fixture = FixtureServer::start(vec![Step::prompt(
        Protocol::ResponsesHttp,
        "review the change",
        0,
        Reply::Sse(responses_text("reviewed", "xai-1", "xai-fixture")),
    )])
    .await
    .unwrap();
    let mut endpoint = pl_model::protocol::providers::xai::endpoint(Some(fixture.base_url()));
    endpoint.service_capabilities.prompt_cache.dialect = PromptCacheDialect::ExplicitKey;
    let runtime = pl_model::runtime::new_with_account_id("fixture", endpoint, info).unwrap();
    let reply = runtime
        .complete(
            CompletionRequest::builder()
                .messages(vec![user("review the change")])
                .tools(vec![
                    pl_model::completion::tool_definition_to_spec(
                        &pl_agent_tool::ToolDefinition::json(
                            "lookup",
                            "Look up a symbol",
                            json!({"type":"object","additionalProperties":false,
                                "properties":{"name":{"type":"string"}, "free":true,
                                    "flag":{"type":"boolean","default":false,"enum":[true,false]}},
                                "oneOf":[{"type":"object","properties":{"forbidden":false,
                                    "nested":{"type":"array","items":{"type":"object","properties":{"blocked":false}}}}}]}),
                        )
                        .unwrap(),
                        pl_model::completion::ToolCallPolicy::DirectOnly,
                    ),
                    pl_model::completion::tool_definition_to_spec(
                        &pl_agent_tool::ToolDefinition::grammar(
                            "apply_patch",
                            "Apply patch",
                            "lark",
                            "start: WORD",
                        )
                        .unwrap(),
                        pl_model::completion::ToolCallPolicy::DirectOnly,
                    ),
                ])
                .reasoning(Some(ReasoningConfig {
                    effort: Some("high".into()),
                    summary: None,
                }))
                .build(),
            ModelInvocationContext::in_memory(Default::default())
                .with_prompt_cache_scope(PromptCacheScope::thread("xai-session")),
        )
        .await
        .unwrap();
    assert_eq!(reply.content.as_deref(), Some("reviewed"));
    let records = fixture.finish().await.unwrap();
    assert_eq!(records[0].path, "/v1/responses");
    assert_eq!(records[0].body["model"], "xai-fixture");
    assert_eq!(records[0].body["reasoning"]["effort"], "high");
    assert!(records[0].body["prompt_cache_key"].as_str().is_some());
    assert!(records[0].body.get("store") == Some(&json!(false)));
    let tools = records[0].body["tools"].as_array().unwrap();
    assert!(tools.iter().all(|tool| tool["type"] == "function"));
    assert!(tools.iter().all(|tool| tool["type"] != "web_search"));
    let schema = &tools.iter().find(|tool| tool["name"] == "lookup").unwrap()["parameters"];
    assert_eq!(schema["properties"]["free"], json!({}));
    assert_eq!(
        schema["oneOf"][0]["properties"]["forbidden"],
        json!({"not":{}})
    );
    assert_eq!(
        schema["oneOf"][0]["properties"]["nested"]["items"]["properties"]["blocked"],
        json!({"not":{}})
    );
    assert_eq!(schema["additionalProperties"], false);
    assert!(schema["properties"]["flag"].get("default").is_none());
    assert_eq!(schema["properties"]["flag"]["enum"], json!([true, false]));
}

#[tokio::test]
async fn attempt_scoped_calls_replay_original_ids_for_responses_and_chat() {
    use base64::Engine;
    use pl_core::{
        context::{
            ContextRecord, ContextSnapshot, ResourceAccess, ResourceReadError, ResourceReader,
            ResourceReference,
        },
        model::{ModelRequest, ModelToolDeclaration, ToolCallMode},
    };
    use pl_model::{
        model::{
            MediaRepresentation, MediaWireFormat, ModelInputCapability, ModelInputSource,
            ModelMediaInputProfile, ModelModality,
        },
        runtime::{
            ThreadModel, attachment_content, model_response_receipt, thread_tool_declaration,
        },
    };

    #[derive(Debug)]
    struct RetainedImage(Arc<[u8]>);
    impl ResourceReader for RetainedImage {
        async fn read(
            &self,
            reference: ResourceReference,
            _: CancellationToken,
        ) -> Result<Arc<[u8]>, ResourceReadError> {
            assert_eq!(reference.id(), "lookup-image");
            Ok(self.0.clone())
        }
    }

    let png = tiny_png();
    let image_url = format!(
        "data:image/png;base64,{}",
        base64::engine::general_purpose::STANDARD.encode(&png)
    );
    let image = attachment_content(
        ResourceReference::new(
            "lookup-image".into(),
            pl_core::context::content_hash(&png),
            png.len() as u64,
            "image/png".into(),
        )
        .unwrap(),
        AttachmentModality::Image,
    )
    .unwrap();
    let resources = ResourceAccess::new(RetainedImage(png.into()));

    for (protocol, transport) in [
        (
            Protocol::ResponsesHttp,
            ModelTransportProfile::responses_http(),
        ),
        (
            Protocol::Chat,
            ModelTransportProfile::chat_completions_http(),
        ),
    ] {
        let responses = matches!(protocol, Protocol::ResponsesHttp);
        let tool_reply = |index: usize| {
            if responses {
                let item = json!({"id":format!("provider-item-{index}"),"type":"function_call",
                    "call_id":"call_0","name":"lookup","arguments":format!("{{\"q\":{index}}}"),
                    "status":"completed","signature":format!("signature-{index}"),
                    "future":{"preserve":index},"caller":{"type":"program","caller_id":format!("program-{index}")}});
                let native = json!({"id":format!("reasoning-{index}"),"type":"reasoning",
                    "summary":[],"encrypted_content":format!("cipher-{index}"),"signature":format!("reasoning-signature-{index}")});
                Reply::Sse(vec![
                    json!({"type":"response.output_item.done","output_index":0,"item":native}),
                    json!({"type":"response.output_item.done","output_index":1,"item":item}),
                    json!({"type":"response.completed","response":{"id":format!("response-{index}"),"output":[native,item]}}),
                ])
            } else {
                Reply::Sse(vec![
                    json!({"id":format!("chat-{index}"),"choices":[{"delta":{"tool_calls":[{"index":0,"id":"call_0","type":"function","function":{"name":"lookup","arguments":format!("{{\"q\":{index}}}")}}]},"finish_reason":null}]}),
                    json!({"id":format!("chat-{index}"),"choices":[{"delta":{},"finish_reason":"tool_calls"}]}),
                ])
            }
        };
        let media_prompt = "Image from view_image call call_0: lookup-image";
        let fixture = FixtureServer::start(vec![
            Step::prompt(protocol, "repeated identity", 0, tool_reply(1)),
            Step::prompt(protocol, media_prompt, 1, tool_reply(2)),
            Step::prompt(
                protocol,
                media_prompt,
                2,
                Reply::Sse(if responses {
                    responses_text("done", "last-response", "identity-model")
                } else {
                    chat_events("done", "identity-model")
                }),
            ),
        ])
        .await
        .unwrap();
        let mut info = model("identity-model", transport);
        info.extra
            .capabilities
            .input
            .push(ModelInputCapability::media(
                ModelModality::Image,
                vec![ModelInputSource::Local],
            ));
        info.extra
            .binding
            .request
            .media
            .push(ModelMediaInputProfile {
                modality: ModelModality::Image,
                wire: if responses {
                    MediaWireFormat::ResponsesInputImage
                } else {
                    MediaWireFormat::ChatImageUrl
                },
                first_send: vec![MediaRepresentation::DataUrl],
                replay: vec![MediaRepresentation::DataUrl],
            });
        let runtime = pl_model::runtime::new_with_account_id(
            "fixture",
            pl_model::protocol::providers::openai::compatible_endpoint(
                "fixture",
                fixture.base_url(),
            ),
            info,
        )
        .unwrap();
        let mut session =
            ModelFactory::new(ThreadModel::new(runtime, None).with_in_memory_settlement())
                .open_session()
                .await
                .unwrap();
        let declaration = pl_model::completion::tool_definition_to_spec(
            &pl_agent_tool::ToolDefinition::json(
                "lookup",
                "lookup",
                json!({"type":"object","properties":{"q":{"type":"integer"}},"required":["q"]}),
            )
            .unwrap(),
            pl_model::completion::ToolCallPolicy::DirectOnly,
        );
        let tools: Arc<[ModelToolDeclaration]> = vec![ModelToolDeclaration {
            tool_id: "lookup-executor".into(),
            declaration: thread_tool_declaration(&declaration).unwrap(),
            presentation_contract: None,
        }]
        .into();
        let mut records = vec![ContextRecord {
            tool_data: Default::default(),
            id: "user-input".into(),
            turn_id: Some("turn".into()),
            source: ContextSource::User,
            content: vec![ContextContent::Text {
                text: "repeated identity".into(),
            }],
            tool_calls: vec![],
        }];
        let mut internal_ids = Vec::new();
        for (index, attempt) in [
            "00000000-0000-4000-8000-000000000001",
            "00000000-0000-4000-8000-000000000002",
            "00000000-0000-4000-8000-000000000003",
        ]
        .iter()
        .enumerate()
        {
            let output = session
                .prepare(ModelRequest {
                    thread_id: "identity-thread".into(),
                    turn_id: "turn".into(),
                    attempt_id: (*attempt).into(),
                    context: ContextSnapshot {
                        revision: index as u64,
                        records: records.clone().into(),
                    },
                    tools: tools.clone(),
                    tool_call_mode: ToolCallMode::Parallel,
                    solo_tool_ids: Default::default(),
                    committed_private_context: None,
                    resources: Some(resources.clone()),
                    cancellation: Default::default(),
                    progress: None,
                    members: None,
                })
                .await
                .unwrap()
                .execute()
                .await
                .unwrap();
            if index == 2 {
                break;
            }
            assert_frozen_tool_bindings(&output.content, &output.tool_calls);
            assert_eq!(output.tool_calls.len(), 1);
            let internal_id = output.tool_calls[0].call_id.clone();
            assert_ne!(internal_id, "call_0");
            assert!(
                !internal_ids.contains(&internal_id),
                "different attempts must not alias provider call_0"
            );
            let receipt = model_response_receipt(&output).unwrap().unwrap();
            assert_eq!(receipt.response.tool_calls[0].call_id, "call_0");
            let payload = output
                .content
                .iter()
                .find_map(|content| match content {
                    ContextContent::Opaque { payload }
                        if payload.format() == "pl.model.assistant" =>
                    {
                        Some(payload)
                    }
                    _ => None,
                })
                .unwrap();
            assert_eq!(payload.version(), 7);
            let frame: Value = serde_json::from_str(payload.content()).unwrap();
            assert_eq!(frame["sourceAttemptId"], *attempt);
            assert_eq!(frame["callBindings"][0]["providerCallId"], "call_0");
            assert_eq!(frame["callBindings"][0]["callId"], internal_id);
            for mutation in [
                "missing-source",
                "source",
                "attempt",
                "core",
                "provider",
                "item",
                "arguments",
                "mapping-missing",
            ] {
                let mut frame = frame.clone();
                match mutation {
                    "missing-source" => {
                        frame.as_object_mut().unwrap().remove("sourceAttemptId");
                    }
                    "source" => frame["sourceAttemptId"] = json!("another-attempt"),
                    "attempt" => frame["callBindings"][0]["attemptId"] = json!("another-attempt"),
                    "core" => frame["callBindings"][0]["callId"] = json!("substituted"),
                    "provider" => frame["callBindings"][0]["providerCallId"] = json!("substituted"),
                    "item" => frame["callBindings"][0]["providerItemId"] = json!("substituted"),
                    "arguments" => {
                        frame["bindings"][0]["arguments"]["content"] = json!("{\"q\":999}")
                    }
                    "mapping-missing" => frame["callBindings"] = json!([]),
                    _ => unreachable!(),
                }
                let mut changed = output.clone();
                for content in &mut changed.content {
                    if let ContextContent::Opaque { payload } = content
                        && payload.format() == "pl.model.assistant"
                    {
                        *payload = pl_core::context::OpaquePayload::new(
                            payload.format(),
                            payload.version(),
                            frame.to_string(),
                        )
                        .unwrap();
                    }
                }
                assert!(
                    model_response_receipt(&changed).is_err(),
                    "accepted frame mutation: {mutation}"
                );
            }
            let mut changed = output.clone();
            changed.attempt_id = "another-output-source".into();
            assert!(model_response_receipt(&changed).is_err());
            let mut changed = output.clone();
            changed.tool_calls[0].call_id = "another-envelope-call".into();
            assert!(model_response_receipt(&changed).is_err());
            let mut changed = output.clone();
            let mut substituted = frame.clone();
            substituted["bindings"][0]["callId"] = json!("substituted-with-identical-arguments");
            changed.tool_calls[0].call_id = "substituted-with-identical-arguments".into();
            for content in &mut changed.content {
                if let ContextContent::Opaque { payload } = content
                    && payload.format() == "pl.model.assistant"
                {
                    *payload = pl_core::context::OpaquePayload::new(
                        payload.format(),
                        6,
                        substituted.to_string(),
                    )
                    .unwrap();
                }
            }
            assert!(
                model_response_receipt(&changed).is_err(),
                "matching parameters and a substituted outer envelope cannot replace the source binding"
            );
            assert_eq!(
                receipt.response.tool_calls[0].id,
                if responses {
                    format!("provider-item-{}", index + 1)
                } else {
                    "call_0".into()
                }
            );
            records.push(ContextRecord {
                tool_data: Default::default(),
                id: format!("{attempt}:output"),
                turn_id: Some("turn".into()),
                source: ContextSource::Assistant,
                content: output.content,
                tool_calls: output.tool_calls,
            });
            records.push(ContextRecord {
                tool_data: if index == 0 {
                    pl_agent_tool::ToolData::Value(json!({"value":7}))
                } else {
                    Default::default()
                },
                id: format!("result-{index}"),
                turn_id: Some("turn".into()),
                source: ContextSource::ToolResult {
                    call_id: internal_id.clone(),
                    tool_id: "lookup-executor".into(),
                },
                content: vec![ContextContent::Text {
                    text: format!("result-{}", index + 1).into(),
                }],
                tool_calls: vec![],
            });
            if index == 0 {
                records.last_mut().unwrap().content.push(image.clone());
            }
            records = serde_json::from_slice(&serde_json::to_vec(&records).unwrap()).unwrap();
            for mutation in ["record-source", "result-reference"] {
                let mut invalid_records = records.clone();
                let length = invalid_records.len();
                if mutation == "record-source" {
                    invalid_records[length - 2].id = "another-source:output".into();
                } else {
                    invalid_records[length - 1].source = ContextSource::ToolResult {
                        call_id: "call_0".into(),
                        tool_id: "lookup-executor".into(),
                    };
                }
                let invalid = ModelRequest {
                    thread_id: "identity-thread".into(),
                    turn_id: "turn".into(),
                    attempt_id: "next-identity-check".into(),
                    context: ContextSnapshot {
                        revision: index as u64 + 1,
                        records: invalid_records.into(),
                    },
                    tools: tools.clone(),
                    tool_call_mode: ToolCallMode::Parallel,
                    solo_tool_ids: Default::default(),
                    committed_private_context: None,
                    resources: Some(resources.clone()),
                    cancellation: Default::default(),
                    progress: None,
                    members: None,
                };
                assert!(
                    session.prepare(invalid).await.is_err(),
                    "accepted current context mutation: {mutation}"
                );
            }
            internal_ids.push(internal_id);
        }
        session.close().await.unwrap();
        assert_eq!(internal_ids.len(), 2);
        let captured = fixture.finish().await.unwrap();
        let body = &captured[2].body;
        if responses {
            let input = body["input"].as_array().unwrap();
            let result_position = input
                .iter()
                .position(|item| item["type"] == "function_call_output")
                .unwrap();
            assert_eq!(input[result_position + 1]["role"], "user");
            assert_eq!(
                input[result_position + 1]["content"][1]["type"],
                "input_image"
            );
            assert_eq!(
                input[result_position + 1]["content"][1]["image_url"],
                image_url
            );
            assert_eq!(
                input
                    .iter()
                    .filter_map(|item| item["content"].as_array())
                    .flatten()
                    .filter(|part| part["type"] == "input_image")
                    .count(),
                1
            );
            assert_eq!(
                input
                    .iter()
                    .filter(|item| item["type"] == "reasoning")
                    .count(),
                2,
                "each raw replay span includes a native non-message position before its call"
            );
            let calls = input
                .iter()
                .filter(|item| item["type"] == "function_call")
                .collect::<Vec<_>>();
            let results = input
                .iter()
                .filter(|item| item["type"] == "function_call_output")
                .collect::<Vec<_>>();
            assert_eq!(calls.len(), 2);
            assert_eq!(results.len(), 2);
            for index in 0..2 {
                assert_eq!(calls[index]["call_id"], "call_0");
                assert_eq!(calls[index]["id"], format!("provider-item-{}", index + 1));
                assert_eq!(
                    calls[index]["signature"],
                    format!("signature-{}", index + 1)
                );
                assert_eq!(calls[index]["future"], json!({"preserve": index + 1}));
                assert_eq!(results[index]["call_id"], "call_0");
                let output: Value =
                    serde_json::from_str(results[index]["output"].as_str().unwrap()).unwrap();
                let expected = if index == 0 {
                    json!({"data":{"value":7}})
                } else {
                    json!({"error":{"code":"tool_data_unavailable","message":"result-2"}})
                };
                assert_eq!(output, expected);
                assert_eq!(
                    results[index]["caller"]["caller_id"],
                    format!("program-{}", index + 1)
                );
            }
        } else {
            let messages = body["messages"].as_array().unwrap();
            let result_position = messages
                .iter()
                .position(|message| message["role"] == "tool")
                .unwrap();
            assert_eq!(messages[result_position + 1]["role"], "user");
            assert_eq!(
                messages[result_position + 1]["content"][1]["type"],
                "image_url"
            );
            assert_eq!(
                messages[result_position + 1]["content"][1]["image_url"]["url"],
                image_url
            );
            let calls = messages
                .iter()
                .filter_map(|message| message["tool_calls"].as_array())
                .flatten()
                .collect::<Vec<_>>();
            let results = messages
                .iter()
                .filter(|message| message["role"] == "tool")
                .collect::<Vec<_>>();
            assert_eq!(calls.len(), 2);
            assert_eq!(results.len(), 2);
            for index in 0..2 {
                assert_eq!(calls[index]["id"], "call_0");
                assert_eq!(results[index]["tool_call_id"], "call_0");
                assert_eq!(results[index]["content"], format!("result-{}", index + 1));
            }
        }
        for internal_id in internal_ids {
            assert!(
                !body.to_string().contains(&internal_id),
                "Core's namespace must never leak into provider replay"
            );
        }
    }
}

#[tokio::test]
async fn chat_stream_tool_plan_preserves_numeric_provider_order_across_chunks() {
    let events = [
        (10, "dependent"),
        (2, "wait"),
        (0, "background"),
        (1, "background"),
    ]
    .into_iter()
    .map(|(index, name)| {
        json!({
            "id":"chat-plan",
            "choices":[{"delta":{"tool_calls":[{
                "index":index,"id":format!("call-{index}"),"type":"function",
                "function":{"name":name,"arguments":"{}"}
            }]},"finish_reason":null}]
        })
    })
    .chain([json!({"id":"chat-plan","choices":[{"delta":{},"finish_reason":"tool_calls"}]})])
    .collect();
    let fixture = FixtureServer::start(vec![Step::prompt(
        Protocol::Chat,
        "ordered plan",
        0,
        Reply::Sse(events),
    )])
    .await
    .unwrap();
    let tools = ["background", "wait", "dependent"]
        .into_iter()
        .map(|name| {
            pl_model::completion::tool_definition_to_spec(
                &pl_agent_tool::ToolDefinition::json(
                    name,
                    "Plan operation",
                    json!({"type":"object"}),
                )
                .unwrap(),
                pl_model::completion::ToolCallPolicy::DirectOnly,
            )
        })
        .collect::<Vec<_>>();
    let response = complete(
        &fixture,
        model("chat-plan", ModelTransportProfile::chat_completions_http()),
        CompletionRequest::builder()
            .messages(vec![user("ordered plan")])
            .tools(tools)
            .build(),
        Default::default(),
    )
    .await;
    assert_eq!(
        response
            .tool_calls
            .iter()
            .map(|call| call.call_id.as_str())
            .collect::<Vec<_>>(),
        ["call-0", "call-1", "call-2", "call-10"],
    );
    fixture.finish().await.unwrap();
}

#[tokio::test]
async fn chat_tool_result_replays_the_provider_item_id_on_the_next_step() {
    let tool_events = vec![
        json!({"id":"chat-tool-1","choices":[{"delta":{"tool_calls":[{"index":0,"id":"chat-call-1","type":"function","function":{"name":"lookup","arguments":"{\"term\":\"rust\"}"}}]},"finish_reason":null}]}),
        json!({"id":"chat-tool-1","choices":[{"delta":{},"finish_reason":"tool_calls"}]}),
        json!({"id":"chat-tool-1","choices":[],"usage":{"prompt_tokens":9,"completion_tokens":3,"total_tokens":12}}),
    ];
    let fixture = FixtureServer::start(vec![
        Step::prompt(Protocol::Chat, "lookup", 0, Reply::Sse(tool_events)),
        Step::prompt(
            Protocol::Chat,
            "lookup",
            1,
            Reply::Sse(chat_events("found", "chat-tools")),
        ),
    ])
    .await
    .unwrap();
    let runtime = pl_model::runtime::new_with_account_id(
        "fixture",
        pl_model::protocol::providers::openai::compatible_endpoint("fixture", fixture.base_url()),
        model("chat-tools", ModelTransportProfile::chat_completions_http()),
    )
    .unwrap();
    let tools = vec![pl_model::completion::tool_definition_to_spec(
        &pl_agent_tool::ToolDefinition::json("lookup", "Look up term", json!({"type":"object"}))
            .unwrap(),
        pl_model::completion::ToolCallPolicy::DirectOnly,
    )];
    let first = runtime
        .complete(
            CompletionRequest::builder()
                .messages(vec![user("lookup")])
                .tools(tools.clone())
                .build(),
            ModelInvocationContext::in_memory(Default::default()),
        )
        .await
        .unwrap();
    assert_eq!(first.tool_calls.len(), 1);
    assert_eq!(first.tool_calls[0].id, "chat-call-1");
    assert_eq!(first.tool_calls[0].call_id, "chat-call-1");
    assert_eq!(first.accounting.usage.total_tokens, Some(12));
    let tool_result = Message {
        role: MessageRole::Tool,
        content: MessageContent::text("entry found"),
        tool_result: Some(ToolResultRecord {
            data: None,
            item_id: first.tool_calls[0].id.clone(),
            call_id: first.tool_calls[0].call_id.clone(),
            name: "lookup".into(),
            kind: ToolCallKind::Function,
        }),
        ..user("")
    };
    let previous_call = Message {
        role: MessageRole::Assistant,
        content: MessageContent::text(""),
        tool_calls: Some(vec![first.tool_calls[0].history_record()]),
        ..user("")
    };
    let second = runtime
        .complete(
            CompletionRequest::builder()
                .messages(vec![user("lookup"), previous_call, tool_result])
                .tools(tools)
                .build(),
            ModelInvocationContext::in_memory(Default::default()),
        )
        .await
        .unwrap();
    assert_eq!(second.content.as_deref(), Some("found"));
    let records = fixture.finish().await.unwrap();
    assert_eq!(
        records[1].body["messages"][1]["tool_calls"][0]["id"],
        "chat-call-1"
    );
    assert_eq!(
        records[1].body["messages"][2]["tool_call_id"],
        "chat-call-1"
    );
    assert_eq!(records[1].body["messages"][2]["content"], "entry found");
}

#[tokio::test]
async fn deepseek_and_zhipu_use_their_declared_protocol_and_effort_wire() {
    let deepseek = FixtureServer::start(vec![Step::prompt(
        Protocol::ResponsesHttp,
        "deep prompt",
        0,
        Reply::Sse(responses_text("deep answer", "deep-1", "deepseek-v4-pro")),
    )])
    .await
    .unwrap();
    let mut endpoint = pl_model::protocol::providers::deepseek::endpoint(Some(deepseek.base_url()));
    endpoint.bearer_token = Some("local-only".into());
    let runtime =
        pl_model::runtime::new_with_account_id("fixture", endpoint, bundled("deepseek-v4-pro"))
            .unwrap();
    let reply = runtime
        .complete(
            CompletionRequest::builder()
                .messages(vec![user("deep prompt")])
                .reasoning(Some(ReasoningConfig {
                    effort: Some("high".into()),
                    summary: None,
                }))
                .build(),
            ModelInvocationContext::in_memory(Default::default()),
        )
        .await
        .unwrap();
    assert_eq!(reply.content.as_deref(), Some("deep answer"));
    let deep_records = deepseek.finish().await.unwrap();
    assert_eq!(deep_records[0].path, "/v1/responses");
    assert_eq!(deep_records[0].body["thinking"]["type"], "enabled");
    assert_eq!(deep_records[0].body["reasoning_effort"], "high");

    let zhipu = FixtureServer::start(vec![Step::prompt(
        Protocol::Chat,
        "zhipu prompt",
        0,
        Reply::Sse(chat_events("zhipu answer", "glm-5.3")),
    )])
    .await
    .unwrap();
    let mut endpoint = pl_model::protocol::providers::glm::endpoint(Some(zhipu.base_url()));
    endpoint.bearer_token = Some("local-only".into());
    let runtime =
        pl_model::runtime::new_with_account_id("fixture", endpoint, bundled("glm-5.3")).unwrap();
    let reply = runtime
        .complete(
            CompletionRequest::builder()
                .messages(vec![user("zhipu prompt")])
                .reasoning(Some(ReasoningConfig {
                    effort: Some("high".into()),
                    summary: Some(ReasoningSummary::Disabled),
                }))
                .build(),
            ModelInvocationContext::in_memory(Default::default()),
        )
        .await
        .unwrap();
    assert_eq!(reply.content.as_deref(), Some("zhipu answer"));
    let zhipu_records = zhipu.finish().await.unwrap();
    assert_eq!(zhipu_records[0].path, "/v1/chat/completions");
    assert_eq!(zhipu_records[0].body["thinking"]["type"], "enabled");
    assert_eq!(zhipu_records[0].body["reasoning_effort"], "high");
    assert_eq!(zhipu_records[0].body["tool_stream"], true);
}

#[tokio::test]
async fn cancellation_unwinds_a_stalled_sse_without_fabricating_usage() {
    let fixture = FixtureServer::start(vec![Step::prompt(
        Protocol::ResponsesHttp,
        "cancel prompt",
        0,
        Reply::HangingSse(vec![
            json!({"type":"response.created","response":{"id":"cancel-1"}}),
            json!({"type":"response.output_text.delta","item_id":"message-1","delta":"partial"}),
        ]),
    )])
    .await
    .unwrap();
    let runtime = pl_model::runtime::new_with_account_id(
        "fixture",
        pl_model::protocol::providers::openai::compatible_endpoint("fixture", fixture.base_url()),
        model("cancel-fixture", ModelTransportProfile::responses_http()),
    )
    .unwrap();
    let token = CancellationToken::new();
    let invocation = ModelInvocationContext::in_memory(Default::default())
        .with_cancellation(Some(token.clone()));
    let task =
        tokio::spawn(async move { runtime.complete(request("cancel prompt"), invocation).await });
    tokio::time::timeout(std::time::Duration::from_secs(2), async {
        while fixture.recorded().is_empty() {
            tokio::task::yield_now().await;
        }
    })
    .await
    .unwrap();
    token.cancel();
    let failure = task.await.unwrap().unwrap_err();
    assert!(failure.is_cancelled());
    assert_eq!(failure.accounting.usage.input_tokens, None);
    fixture.finish().await.unwrap();
}

#[tokio::test]
async fn failed_stream_retains_every_received_item_beyond_the_live_window() {
    let events = std::iter::once(json!({
        "type": "response.created",
        "response": { "id": "partial-response", "model": "fixture-model" },
    }))
    .chain((0..150).map(|index| {
        json!({
            "type": "response.output_item.done",
            "output_index": index,
            "item": {
                "id": format!("partial-item-{index}"),
                "type": "message",
                "role": "assistant",
                "phase": "final_answer",
                "content": [{"type": "output_text", "text": format!("part-{index}")}],
            },
        })
    }))
    .collect();
    // Plain completed items are safe to replay. The interrupted observation must
    // survive a later permanent failure, not be mistaken for the final result.
    let fixture = FixtureServer::start(vec![
        Step::prompt(
            Protocol::ResponsesHttp,
            "incomplete items",
            0,
            Reply::Sse(events),
        ),
        Step::prompt(
            Protocol::ResponsesHttp,
            "incomplete items",
            1,
            Reply::HttpError {
                status: 401,
                code: "invalid_api_key".into(),
                message: "recovery rejected".into(),
            },
        ),
    ])
    .await
    .unwrap();
    let runtime = pl_model::runtime::new_with_account_id(
        "fixture",
        pl_model::protocol::providers::openai::compatible_endpoint("fixture", fixture.base_url()),
        model("fixture-model", ModelTransportProfile::responses_http()),
    )
    .unwrap();
    let failure = runtime
        .complete(
            request("incomplete items"),
            ModelInvocationContext::in_memory(ModelSession::default()),
        )
        .await
        .unwrap_err();
    assert_eq!(
        failure
            .source
            .provider_failure_ref()
            .unwrap()
            .code
            .as_deref(),
        Some("invalid_api_key")
    );
    assert!(failure.presentation_items.is_empty());
    let progress = failure.partial_progress.unwrap();
    assert_eq!(progress.observation().generation, 1);
    assert_eq!(progress.observation().failed.len(), 1);
    assert_eq!(
        progress.observation().recovery.unwrap().phase,
        pl_core::model::ModelRecoveryPhase::Failed
    );
    let retained = &progress.observation().failed[0].parts;
    assert_eq!(retained.len(), 150);
    for (index, part) in retained.iter().enumerate() {
        let pl_core::model::ObservedPartIdentity::Provider(identity) = part.identity() else {
            panic!("received provider item must retain its original identity");
        };
        assert_eq!(identity.item_id.as_ref(), format!("partial-item-{index}"));
        assert_eq!(part.text(), format!("part-{index}"));
    }
    let records = fixture.finish().await.unwrap();
    assert_eq!(records.len(), 2);
    assert_eq!(records[0].body["input"], records[1].body["input"]);
}

#[tokio::test]
async fn provider_error_is_permanent_and_unknown_prompt_is_rejected() {
    // Business failures may use HTTP 200 and JSON even for stream requests.
    // They must retain the reason and stop after one request, not masquerade
    // as an empty SSE stream and exhaust the transport retry budget.
    for (reply, code, status, kind, message) in [
        (
            Reply::Json(json!({"error":{"code":1000,"message":"unrecognized business code"}})),
            "1000",
            200,
            pl_protocol::ProviderFailureKind::Unknown,
            "unrecognized business code",
        ),
        (
            Reply::Json(
                json!({"error":{"code":"invalid_api_key","message":"credential rejected"}}),
            ),
            "invalid_api_key",
            200,
            pl_protocol::ProviderFailureKind::Unknown,
            "credential rejected",
        ),
        (
            Reply::HttpError {
                status: 400,
                code: "invalid_request_error".into(),
                message: "bad field".into(),
            },
            "invalid_request_error",
            400,
            pl_protocol::ProviderFailureKind::InvalidRequest,
            "bad field",
        ),
    ] {
        let fixture =
            FixtureServer::start(vec![Step::prompt(Protocol::Chat, "bad request", 0, reply)])
                .await
                .unwrap();
        let runtime = pl_model::runtime::new_with_account_id(
            "fixture",
            pl_model::protocol::providers::openai::compatible_endpoint(
                "fixture",
                fixture.base_url(),
            ),
            model(
                "error-fixture",
                ModelTransportProfile::chat_completions_http(),
            ),
        )
        .unwrap();
        let failure = runtime
            .complete(
                request("bad request"),
                ModelInvocationContext::in_memory(Default::default()),
            )
            .await
            .unwrap_err();
        assert!(!failure.is_cancelled());
        assert!(failure.to_string().contains(message), "{failure}");
        let pl_protocol::PureError::Provider(error) = failure.source.as_ref() else {
            panic!("expected a classified provider failure: {failure}");
        };
        assert_eq!(error.code.as_deref(), Some(code));
        assert_eq!(error.http_status, Some(status));
        assert_eq!(error.kind, kind);
        assert_eq!(error.retry, pl_protocol::RetryDisposition::Permanent);
        let records = fixture.finish().await.unwrap();
        assert_eq!(records.len(), 1);
    }

    let fixture = FixtureServer::start(vec![Step::prompt(
        Protocol::Chat,
        "expected",
        0,
        Reply::Sse(chat_events("never", "error-fixture")),
    )])
    .await
    .unwrap();
    let runtime = pl_model::runtime::new_with_account_id(
        "fixture",
        pl_model::protocol::providers::openai::compatible_endpoint("fixture", fixture.base_url()),
        model(
            "error-fixture",
            ModelTransportProfile::chat_completions_http(),
        ),
    )
    .unwrap();
    assert!(
        runtime
            .complete(
                request("unexpected"),
                ModelInvocationContext::in_memory(Default::default())
            )
            .await
            .is_err()
    );
    let report = fixture.shutdown().await.unwrap();
    assert_eq!(report.requests.len(), 1);
    assert!(!report.requests[0].accepted);
    assert!(report.verify().is_err());
}

#[tokio::test]
async fn openai_hosted_search_and_native_custom_programmatic_tools_use_responses_wire() {
    let search = json!({"type":"web_search_call","id":"search-1","status":"completed","action":{"type":"search","query":"rust release"},"results":[]});
    let mut events = responses_text("result", "search-1", "gpt-6-luna");
    events.insert(1, json!({"type":"response.output_item.added","item":{"type":"web_search_call","id":"search-1","action":{"type":"search","query":"rust release"}}}));
    events.insert(
        2,
        json!({"type":"response.output_item.done","item":search.clone()}),
    );
    let fixture = FixtureServer::start(vec![Step::prompt(
        Protocol::ResponsesHttp,
        "search it",
        0,
        Reply::Sse(events),
    )])
    .await
    .unwrap();
    let mut endpoint = pl_model::protocol::providers::openai::endpoint(Some(fixture.base_url()));
    endpoint.service_capabilities.web_search.hosted_responses = true;
    endpoint
        .service_capabilities
        .responses_tools
        .programmatic_tool_calling = true;
    let mut info = bundled("gpt-6-luna");
    info.extra
        .binding
        .set_transport(ModelTransportProfile::responses_http());
    let runtime = pl_model::runtime::new_with_account_id("fixture", endpoint, info).unwrap();
    let tools = vec![
        ToolSpec::WebSearch {
            options: HostedWebSearchOptions::OpenAi {
                external_web_access: false,
                indexed_web_access: None,
                filters: None,
                user_location: None,
                search_context_size: None,
                search_content_types: None,
            },
        },
        pl_model::completion::tool_definition_to_spec(
            &pl_agent_tool::ToolDefinition::grammar(
                "apply_patch",
                "Patch source",
                "lark",
                "start: WORD",
            )
            .unwrap(),
            pl_model::completion::ToolCallPolicy::DirectOnly,
        ),
        ToolSpec::ProgrammaticToolCalling,
        pl_model::completion::tool_definition_to_spec(
            &pl_agent_tool::ToolDefinition::json("lookup", "Look up", json!({"type":"object"}))
                .unwrap()
                .with_output_schema(json!({"type":"string"}))
                .unwrap(),
            pl_model::completion::ToolCallPolicy::DirectAndProgrammatic,
        ),
    ];
    let result = runtime
        .complete(
            CompletionRequest::builder()
                .messages(vec![user("search it")])
                .tools(tools)
                .build(),
            ModelInvocationContext::in_memory(Default::default()),
        )
        .await
        .unwrap();
    assert_eq!(result.content.as_deref(), Some("result"));
    assert_eq!(result.responses_context_items.len(), 1);
    assert_eq!(result.responses_context_items[0].value, search);
    let records = fixture.finish().await.unwrap();
    let types: Vec<_> = records[0].body["tools"]
        .as_array()
        .unwrap()
        .iter()
        .map(|tool| tool["type"].as_str().unwrap())
        .collect();
    assert_eq!(
        types,
        vec![
            "custom",
            "function",
            "programmatic_tool_calling",
            "web_search"
        ]
    );
    assert_eq!(records[0].body["tools"][0]["format"]["type"], "grammar");
    assert_eq!(
        records[0].body["tools"][1]["allowed_callers"],
        json!(["direct", "programmatic"])
    );
    assert_eq!(records[0].body["tools"][3]["external_web_access"], false);
}

#[tokio::test]
async fn explicitly_enabled_deepseek_hosted_search_has_its_own_minimal_wire_dialect() {
    let fixture = FixtureServer::start(vec![Step::prompt(
        Protocol::ResponsesHttp,
        "native search",
        0,
        Reply::Sse(responses_text(
            "native result",
            "search-2",
            "deepseek-v4-pro",
        )),
    )])
    .await
    .unwrap();
    let endpoint = pl_model::protocol::providers::deepseek::endpoint(Some(fixture.base_url()));
    let mut model = bundled("deepseek-v4-pro");
    model.extra.capabilities.web_search = true;
    let runtime = pl_model::runtime::new_with_account_id("fixture", endpoint, model).unwrap();
    let result = runtime
        .complete(
            CompletionRequest::builder()
                .messages(vec![user("native search")])
                .tools(vec![ToolSpec::WebSearch {
                    options: HostedWebSearchOptions::Bare,
                }])
                .build(),
            ModelInvocationContext::in_memory(Default::default()),
        )
        .await
        .unwrap();
    assert_eq!(result.content.as_deref(), Some("native result"));
    let records = fixture.finish().await.unwrap();
    assert_eq!(records[0].body["tools"], json!([{"type":"web_search"}]));
}

#[tokio::test]
async fn coding_plan_uses_responses_http_and_model_effort_not_chat_thinking() {
    let preset = builtin_account_catalog()
        .unwrap()
        .templates
        .into_iter()
        .find(|item| item.id.as_str() == "zhipu-coding-plan")
        .unwrap();
    let model = preset
        .account
        .effective_models(None)
        .unwrap()
        .into_iter()
        .find(|model| model.base.slug == "glm-5.3")
        .unwrap();
    let fixture = FixtureServer::start(vec![Step::prompt(
        Protocol::ResponsesHttp,
        "coding prompt",
        0,
        Reply::Sse(responses_text("code", "coding-1", "glm-5.3")),
    )])
    .await
    .unwrap();
    let runtime = pl_model::runtime::new_with_account_id(
        "fixture",
        pl_model::protocol::providers::glm::coding_plan_endpoint(Some(fixture.base_url())),
        model,
    )
    .unwrap();
    let result = runtime
        .complete(
            CompletionRequest::builder()
                .messages(vec![user("coding prompt")])
                .reasoning(Some(ReasoningConfig {
                    effort: Some("high".into()),
                    summary: None,
                }))
                .build(),
            ModelInvocationContext::in_memory(Default::default()),
        )
        .await
        .unwrap();
    assert_eq!(result.content.as_deref(), Some("code"));
    let records = fixture.finish().await.unwrap();
    assert_eq!(records[0].body["reasoning"]["effort"], "high");
    assert!(records[0].body.get("thinking").is_none());
}

#[tokio::test]
async fn openai_image_is_sent_as_replayable_input_image_and_cache_usage_is_billed() {
    let bytes = tiny_png();
    let mut events = responses_text("a pixel", "image-1", "gpt-6-luna");
    events.last_mut().unwrap()["response"]["usage"]["input_tokens_details"]["cache_write_tokens"] =
        json!(3);
    let fixture = FixtureServer::start(vec![Step::prompt(
        Protocol::ResponsesHttp,
        "describe",
        0,
        Reply::Sse(events),
    )])
    .await
    .unwrap();
    let mut endpoint = pl_model::protocol::providers::openai::endpoint(Some(fixture.base_url()));
    endpoint.service_capabilities.prompt_cache.dialect = PromptCacheDialect::ExplicitKey;
    let mut info = bundled("gpt-6-luna");
    info.extra
        .binding
        .set_transport(ModelTransportProfile::responses_http());
    let runtime = pl_model::runtime::new_with_account_id("fixture", endpoint, info).unwrap();
    let result = runtime
        .complete(
            image_request("describe", bytes.clone()),
            ModelInvocationContext::in_memory(Default::default())
                .with_prompt_cache_scope(PromptCacheScope::thread("stable-key")),
        )
        .await
        .unwrap();
    assert_eq!(result.content.as_deref(), Some("a pixel"));
    assert_eq!(result.accounting.usage.cache_read_tokens, Some(2));
    assert_eq!(result.accounting.usage.cache_write_tokens, Some(3));
    assert!(
        matches!(result.accounting.pricing, PricingOutcome::Estimated { .. }),
        "{:?}",
        result.accounting.pricing
    );
    let records = fixture.finish().await.unwrap();
    assert!(records[0].body["prompt_cache_key"].as_str().is_some());
    let image_url = records[0].body["input"][0]["content"][1]["image_url"]
        .as_str()
        .unwrap();
    let encoded = image_url.strip_prefix("data:image/png;base64,").unwrap();
    use base64::Engine;
    assert_eq!(
        base64::engine::general_purpose::STANDARD
            .decode(encoded)
            .unwrap(),
        bytes
    );
}

#[tokio::test]
async fn deepseek_file_upload_precedes_responses_and_sends_only_file_reference() {
    for (bytes, modality, name, mime, purpose) in [
        (
            tiny_png(),
            AttachmentModality::Image,
            "tiny.png",
            "image/png",
            "user_data",
        ),
        (
            b"%PDF-1.4\nfixture".to_vec(),
            AttachmentModality::File,
            "check.pdf",
            "application/pdf",
            "text_recognition",
        ),
    ] {
        let fixture = FixtureServer::start(vec![
            Step::exact(
                Protocol::Files,
                json!({
                    "purpose":purpose, "expires_after[anchor]":"created_at", "expires_after[seconds]":"86400",
                    "file":{"filename":name,"mime_type":mime,"sha256":hex::encode(Sha256::digest(&bytes)),"purpose_precedes_file":true}
                }),
                Reply::Json(json!({"id":"file-fixture"})),
            ),
            Step::prompt(
                Protocol::ResponsesHttp,
                "inspect",
                1,
                Reply::Sse(responses_text("uploaded", "deep-file", "deepseek-flash")),
            ),
        ])
        .await
        .unwrap();
        let mut endpoint =
            pl_model::protocol::providers::deepseek::endpoint(Some(fixture.base_url()));
        endpoint.service_capabilities.files =
            pl_model_openai_deepseek::upload::FILE_UPLOAD.id.clone();
        let runtime =
            pl_model::runtime::new_with_account_id("fixture", endpoint, bundled("deepseek-flash"))
                .unwrap();
        let result = runtime
            .complete(
                attachment_request("inspect", bytes, modality, name, mime),
                ModelInvocationContext::in_memory(Default::default()),
            )
            .await
            .unwrap();
        assert_eq!(result.content.as_deref(), Some("uploaded"));
        let records = fixture.finish().await.unwrap();
        assert_eq!(records[0].path, "/v1/files");
        assert_eq!(
            records[1].body["input"][0]["content"][1]["file_id"],
            "file-fixture"
        );
    }
}

#[tokio::test]
async fn attachment_preparation_and_inference_share_retry_budget_and_keep_successful_upload() {
    let bytes = tiny_png();
    let upload = json!({
        "purpose":"user_data", "expires_after[anchor]":"created_at", "expires_after[seconds]":"86400",
        "file":{"filename":"tiny.png","mime_type":"image/png","sha256":hex::encode(Sha256::digest(&bytes)),"purpose_precedes_file":true}
    });
    let temporary_error = |status, code: &str| Reply::HttpErrorWithRetryAfter {
        status,
        code: code.into(),
        message: "temporary failure".into(),
        retry_after_ms: 0,
    };
    let mut steps = (0..4)
        .map(|_| {
            Step::exact(
                Protocol::Files,
                upload.clone(),
                temporary_error(429, "rate_limit_error"),
            )
        })
        .collect::<Vec<_>>();
    steps.push(Step::exact(
        Protocol::Files,
        upload,
        Reply::Json(json!({"id":"file-once"})),
    ));
    for step in 5..7 {
        steps.push(Step::prompt(
            Protocol::ResponsesHttp,
            "inspect",
            step,
            temporary_error(503, "server_error"),
        ));
    }
    steps.push(Step::prompt(
        Protocol::ResponsesHttp,
        "next",
        7,
        Reply::Sse(responses_text("recovered", "next", "deepseek-flash")),
    ));
    let fixture = FixtureServer::start(steps).await.unwrap();
    let mut endpoint = pl_model::protocol::providers::deepseek::endpoint(Some(fixture.base_url()));
    endpoint.service_capabilities.files = pl_model_openai_deepseek::upload::FILE_UPLOAD.id.clone();
    let runtime =
        pl_model::runtime::new_with_account_id("fixture", endpoint, bundled("deepseek-flash"))
            .unwrap();
    let session = ModelSession::default();
    let failure = runtime
        .complete(
            image_request("inspect", bytes.clone()),
            ModelInvocationContext::in_memory(session.clone()),
        )
        .await
        .unwrap_err();
    assert!(
        failure
            .source
            .provider_failure_ref()
            .unwrap()
            .retry
            .is_retryable()
    );
    let recovery = failure
        .partial_progress
        .as_ref()
        .unwrap()
        .observation()
        .recovery
        .unwrap();
    assert_eq!(
        recovery.phase,
        pl_core::model::ModelRecoveryPhase::Exhausted
    );
    assert_eq!(recovery.retry, 5);
    let next = runtime
        .complete(
            image_request("next", bytes),
            ModelInvocationContext::in_memory(session.clone()),
        )
        .await
        .unwrap();
    assert_eq!(next.content.as_deref(), Some("recovered"));
    assert_eq!(next.orchestration.transport_attempts, 1);
    session.close().await.unwrap();
    let records = fixture.finish().await.unwrap();
    assert_eq!(records.len(), 8);
    assert_eq!(
        records
            .iter()
            .filter(|r| r.path.ends_with("/files"))
            .count(),
        5
    );
    for record in &records[5..] {
        assert_eq!(
            record.body["input"][0]["content"][1]["file_id"],
            "file-once"
        );
    }
}

#[tokio::test]
async fn native_compaction_returns_checkpoint_and_retains_reported_usage() {
    let checkpoint = json!({"type":"compaction","encrypted_content":"fixture-checkpoint"});
    let events = vec![
        json!({"type":"response.created","response":{"id":"compact-1"}}),
        json!({"type":"response.output_item.done","item":checkpoint}),
        json!({"type":"response.completed","response":{"id":"compact-1","usage":{"input_tokens":20,"output_tokens":3}}}),
    ];
    let fixture = FixtureServer::start(vec![
        Step::prompt(
            Protocol::ResponsesHttp,
            "compact",
            0,
            Reply::Sse(responses_text("ready", "main-1", "custom-tool-fixture")),
        ),
        Step::prompt(Protocol::ResponsesHttp, "compact", 1, Reply::Sse(events)),
    ])
    .await
    .unwrap();
    let mut endpoint = pl_model::protocol::providers::openai::endpoint(Some(fixture.base_url()));
    endpoint.service_capabilities.remote_compaction = true;
    endpoint.apply_patch_tool_type = None;
    let runtime =
        pl_model::runtime::new_with_account_id("fixture", endpoint, custom_tool_model()).unwrap();
    let prefix = CompletionRequest::builder()
        .messages(vec![user("compact")])
        .tools(vec![
            apply_patch_declaration(),
            pl_model::completion::tool_definition_to_spec(
                &pl_agent_tool::ToolDefinition::grammar("query", "Query", "lark", "start: WORD")
                    .unwrap(),
                pl_model::completion::ToolCallPolicy::DirectOnly,
            ),
        ])
        .build();
    runtime
        .complete(
            prefix.clone(),
            ModelInvocationContext::in_memory(Default::default())
                .with_prompt_cache_scope(PromptCacheScope::thread("compact-thread")),
        )
        .await
        .unwrap();
    let compacted = runtime
        .compaction()
        .unwrap()
        .checkpoint(
            prefix,
            ModelInvocationContext::in_memory(Default::default())
                .with_prompt_cache_scope(PromptCacheScope::thread("compact-thread")),
        )
        .await
        .unwrap();
    assert!(
        matches!(compacted.item, ModelContextItem::Compaction { encrypted_content } if encrypted_content == "fixture-checkpoint")
    );
    assert_eq!(compacted.accounting.usage.input_tokens, Some(20));
    let timing = compacted
        .timing
        .expect("native compaction keeps executor timing");
    assert_eq!(
        timing.first_output_source,
        pl_protocol::FirstOutputSource::Unobserved
    );
    assert_eq!(timing.ttft_millis, None);
    let records = fixture.finish().await.unwrap();
    assert_eq!(records.len(), 2);
    assert_eq!(
        records[0].body["prompt_cache_key"],
        records[1].body["prompt_cache_key"]
    );
    assert_eq!(records[0].body["tools"], records[1].body["tools"]);
    let tools = records[1].body["tools"].as_array().unwrap();
    let patch = tools
        .iter()
        .find(|tool| tool["name"] == "apply_patch")
        .unwrap();
    assert_eq!(patch["type"], "function");
    assert_eq!(patch["parameters"]["required"], json!(["input"]));
    assert_eq!(patch["parameters"]["properties"]["input"]["type"], "string");
    let query = tools.iter().find(|tool| tool["name"] == "query").unwrap();
    assert_eq!(query["type"], "custom");
    assert_eq!(
        records[1].body["input"].as_array().unwrap().last().unwrap()["type"],
        "compaction_trigger"
    );
}

#[tokio::test]
async fn transient_provider_error_retries_one_logical_request_without_double_counting() {
    let fixture = FixtureServer::start(vec![
        Step::prompt(
            Protocol::Chat,
            "retry",
            0,
            Reply::HttpErrorWithRetryAfter {
                status: 429,
                code: "rate_limit_exceeded".into(),
                message: "try again".into(),
                retry_after_ms: 0,
            },
        ),
        Step::prompt(
            Protocol::Chat,
            "retry",
            1,
            Reply::Sse(chat_events("recovered", "retry-model")),
        ),
    ])
    .await
    .unwrap();
    let result = complete(
        &fixture,
        model(
            "retry-model",
            ModelTransportProfile::chat_completions_http(),
        ),
        request("retry"),
        ModelSession::default(),
    )
    .await;
    assert_eq!(result.content.as_deref(), Some("recovered"));
    assert_eq!(result.accounting.usage.total_tokens, Some(24));
    assert_eq!(fixture.finish().await.unwrap().len(), 2);
}

#[tokio::test]
async fn empty_native_checkpoint_is_rejected_before_commit_and_keeps_usage() {
    let fixture = FixtureServer::start(vec![Step::prompt(Protocol::ResponsesHttp, "empty-native", 0,
        Reply::Sse(vec![json!({"type":"response.output_item.done","item":{"type":"compaction","encrypted_content":" "}}),
        json!({"type":"response.completed","response":{"id":"empty","usage":{"input_tokens":31,"output_tokens":2}}})]))]).await.unwrap();
    let mut endpoint =
        pl_model::protocol::providers::openai::compatible_endpoint("fixture", fixture.base_url());
    endpoint.service_capabilities.remote_compaction = true;
    let runtime = pl_model::runtime::new_with_account_id(
        "fixture",
        endpoint,
        model("origin-model", ModelTransportProfile::responses_http()),
    )
    .unwrap();
    let failure = runtime
        .compaction()
        .unwrap()
        .checkpoint(
            request("empty-native"),
            ModelInvocationContext::in_memory(Default::default()),
        )
        .await
        .unwrap_err();
    assert_eq!(failure.accounting.usage.input_tokens, Some(31));
    assert!(failure.to_string().contains("empty checkpoint"));
    fixture.finish().await.unwrap();
}

#[tokio::test]
async fn native_checkpoint_replay_requires_bound_origin_and_explicit_model_family() {
    use pl_core::{
        context::{ContextRecord, ContextSnapshot, OpaquePayload},
        model::{ModelRequest, ToolCallMode},
    };
    use pl_model::runtime::{
        ThreadCompactionOptions, ThreadCompactionStrategy, ThreadModel, migrate_legacy_compaction,
    };
    let fixture = FixtureServer::start(vec![Step::prompt(Protocol::ResponsesHttp, "native-origin", 0,
        Reply::Sse(vec![json!({"type":"response.output_item.done","item":{"type":"compaction","encrypted_content":"origin-bound-material"}}),
        json!({"type":"response.completed","response":{"id":"origin","usage":{"input_tokens":20,"output_tokens":2}}})]))]).await.unwrap();
    let mut endpoint =
        pl_model::protocol::providers::openai::compatible_endpoint("fixture", fixture.base_url());
    endpoint.service_capabilities.remote_compaction = true;
    let mut info = model("source-model", ModelTransportProfile::responses_http());
    info.extra.capabilities.native_context_family = Some("explicit-fixture-family".into());
    let source = ThreadModel::new(
        pl_model::runtime::new_with_account_id("source", endpoint.clone(), info.clone()).unwrap(),
        None,
    )
    .with_in_memory_settlement();
    let result = source
        .compact(
            ModelRequest {
                thread_id: "origin-thread".into(),
                turn_id: "origin-turn".into(),
                attempt_id: "origin-attempt".into(),
                context: ContextSnapshot {
                    revision: 1,
                    records: vec![ContextRecord {
                        tool_data: Default::default(),
                        id: "input".into(),
                        turn_id: Some("origin-turn".into()),
                        source: ContextSource::User,
                        content: vec![ContextContent::Text {
                            text: "native-origin".into(),
                        }],
                        tool_calls: vec![],
                    }]
                    .into(),
                },
                tools: Default::default(),
                tool_call_mode: ToolCallMode::Parallel,
                solo_tool_ids: Default::default(),
                committed_private_context: None,
                resources: Default::default(),
                cancellation: Default::default(),
                progress: None,
                members: None,
            },
            ThreadCompactionOptions {
                strategy: ThreadCompactionStrategy::PreferNative,
                instructions: "compact".into(),
                requirement: "compact".into(),
                summary_prefix: "summary".into(),
                max_output_tokens: None,
            },
        )
        .await
        .unwrap();
    let context = ContextSnapshot {
        revision: 2,
        records: result.replacement.records.into(),
    };
    source.validate_context_origin(&context).unwrap();
    // The producer writes only the current checkpoint version.
    let ContextContent::Opaque { payload } = &context.records[0].content[0] else {
        panic!("native material missing")
    };
    assert_eq!(payload.version(), 4);
    let written: Value = serde_json::from_str(payload.content()).unwrap();
    assert_eq!(written["timing"]["firstOutputSource"], "unobserved");
    assert_eq!(written["item"]["encryptedContent"], "origin-bound-material");
    assert_eq!(written["compatibilityFamily"], "explicit-fixture-family");
    let written_bytes = payload.content().to_owned();

    // Real HEAD version 2 shape: old binding fields, same frozen isolation/capacities/item.
    let head_binding = head_native_binding(&written["binding"]);
    let legacy_content = json!({
        "binding": head_binding,
        "compatibilityFamily": written["compatibilityFamily"].clone(),
        "item": written["item"].clone(),
    })
    .to_string();
    let legacy_payload = OpaquePayload::new("pl.model.compaction", 2, legacy_content.clone())
        .expect("legacy payload is valid");
    let mut legacy_context = ContextSnapshot {
        revision: 3,
        records: vec![ContextRecord {
            tool_data: Default::default(),
            id: "compaction:origin-attempt".into(),
            turn_id: None,
            source: ContextSource::Runtime {
                source_id: "model.compaction".into(),
            },
            content: vec![ContextContent::Opaque {
                payload: legacy_payload,
            }],
            tool_calls: vec![],
        }]
        .into(),
    };
    assert!(source.validate_context_origin(&legacy_context).is_err());
    let ContextContent::Opaque { payload } =
        &mut std::sync::Arc::make_mut(&mut legacy_context.records)[0].content[0]
    else {
        panic!("legacy native payload")
    };
    *payload = pl_model::runtime::migration::migrate_payload(payload)
        .unwrap()
        .unwrap();
    // Explicit migration produces the only format accepted by normal request preparation.
    let before = legacy_context.records[0].content.clone();
    source.validate_context_origin(&legacy_context).unwrap();
    assert_eq!(legacy_context.records[0].content, before);
    // The prepare path (not only validate) consumes the upgraded checkpoint.
    source
        .estimate_input(
            &ModelRequest {
                thread_id: "origin-thread".into(),
                turn_id: "origin-turn".into(),
                attempt_id: "replay-attempt".into(),
                context: legacy_context.clone(),
                tools: Default::default(),
                tool_call_mode: ToolCallMode::Parallel,
                solo_tool_ids: Default::default(),
                committed_private_context: None,
                resources: Default::default(),
                cancellation: Default::default(),
                progress: None,
                members: None,
            },
            None,
        )
        .await
        .unwrap();
    let mut vendor_endpoint = endpoint.clone();
    vendor_endpoint.protocol = pl_model::protocol::providers::deepseek::ID;
    let vendor = ThreadModel::new(
        pl_model::runtime::new_with_account_id("source", vendor_endpoint, info.clone()).unwrap(),
        None,
    );
    assert!(vendor.validate_context_origin(&legacy_context).is_err());
    let mut wire_info = info.clone();
    wire_info
        .extra
        .binding
        .set_transport(ModelTransportProfile::chat_completions_http());
    let wire = ThreadModel::new(
        pl_model::runtime::new_with_account_id("source", endpoint.clone(), wire_info).unwrap(),
        None,
    );
    assert!(wire.validate_context_origin(&legacy_context).is_err());
    // Future producer versions are rejected, not silently treated as current.
    let future_context = ContextSnapshot {
        revision: 4,
        records: vec![ContextRecord {
            tool_data: Default::default(),
            id: "compaction:origin-attempt".into(),
            turn_id: None,
            source: ContextSource::Runtime {
                source_id: "model.compaction".into(),
            },
            content: vec![ContextContent::Opaque {
                payload: OpaquePayload::new("pl.model.compaction", 5, written_bytes)
                    .expect("future payload is valid"),
            }],
            tool_calls: vec![],
        }]
        .into(),
    };
    assert!(source.validate_context_origin(&future_context).is_err());
    let other_account = ThreadModel::new(
        pl_model::runtime::new_with_account_id("other-account", endpoint.clone(), info.clone())
            .unwrap(),
        None,
    );
    assert!(other_account.validate_context_origin(&context).is_err());
    info.base.slug = "target-model".into();
    info.extra.capabilities.native_context_family = None;
    let unproven = ThreadModel::new(
        pl_model::runtime::new_with_account_id("source", endpoint.clone(), info.clone()).unwrap(),
        None,
    );
    assert!(unproven.validate_context_origin(&context).is_err());
    info.extra.capabilities.native_context_family = Some("explicit-fixture-family".into());
    let explicit = ThreadModel::new(
        pl_model::runtime::new_with_account_id("source", endpoint, info).unwrap(),
        None,
    );
    explicit.validate_context_origin(&context).unwrap();
    // A mismatched family with a different target model stays rejected; the matching
    // explicit family above is the only cross-model allowance.
    let mut mismatched = serde_json::from_str::<Value>(&legacy_content).unwrap();
    mismatched["compatibilityFamily"] = json!("other-family");
    let mismatched_context = ContextSnapshot {
        revision: 3,
        records: vec![ContextRecord {
            tool_data: Default::default(),
            id: "compaction:origin-attempt".into(),
            turn_id: None,
            source: ContextSource::Runtime {
                source_id: "model.compaction".into(),
            },
            content: vec![ContextContent::Opaque {
                payload: pl_model::runtime::migration::migrate_payload(
                    &OpaquePayload::new("pl.model.compaction", 2, mismatched.to_string())
                        .expect("mismatched payload is valid"),
                )
                .unwrap()
                .unwrap(),
            }],
            tool_calls: vec![],
        }]
        .into(),
    };
    assert!(
        explicit
            .validate_context_origin(&mismatched_context)
            .is_err()
    );
    // The same explicit family allows the migrated legacy record to replay.
    explicit.validate_context_origin(&legacy_context).unwrap();
    let mut duplicate = context.clone();
    let mut records = duplicate.records.to_vec();
    let mut second = records[0].clone();
    second.id = "second-native".into();
    records.push(second);
    duplicate.records = records.into();
    assert!(source.validate_context_origin(&duplicate).is_err());
    let mut old = context.clone();
    let records = Arc::make_mut(&mut old.records);
    let record = &mut records[0];
    let ContextContent::Opaque { payload } = &record.content[0] else {
        panic!("native material missing")
    };
    let item = serde_json::from_str::<Value>(payload.content()).unwrap()["item"].clone();
    record.content = vec![ContextContent::Opaque {
        payload: OpaquePayload::new("pl.model.compaction", 1, item.to_string()).unwrap(),
    }];
    assert!(!migrate_legacy_compaction(record, "wrong-receipt", result.binding.clone()).unwrap());
    assert!(migrate_legacy_compaction(record, "origin-attempt", result.binding).unwrap());
    let ContextContent::Opaque { payload } = &record.content[0] else {
        panic!("migrated material missing")
    };
    assert_eq!(payload.version(), 4);
    let upgraded: Value = serde_json::from_str(payload.content()).unwrap();
    assert_eq!(
        upgraded["item"]["encryptedContent"],
        "origin-bound-material"
    );
    source.validate_context_origin(&old).unwrap();
    fixture.finish().await.unwrap();
}

#[tokio::test]
async fn instruction_snapshots_use_only_jointly_declared_endpoint_and_model_semantics() {
    use pl_core::context::ContextRecord;
    use pl_core::thread::{ContextReplacementReason, ReplaceContext};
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
        info.extra.capabilities.instruction_snapshot_overrides = model_support;
        let session = ModelFactory::new(pl_model::runtime::ThreadModel::new(
            pl_model::runtime::new_with_account_id("fixture", endpoint, info).unwrap(),
            None,
        ))
        .open_session()
        .await
        .unwrap();
        let thread = ThreadHandle::start("snapshot-thread".into(), session).unwrap();
        let tool_count = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        thread
            .register_tools(vec![replay_registration(&tool_count).foreground()])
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
                        content_hash: pl_core::context::content_hash(b"new complete authority"),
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
        assert!(
            records[1].body["tools"]
                .to_string()
                .contains("This tool must be the only tool call in its model response")
        );
        if append {
            assert_eq!(
                first_input[0], input[0],
                "the complete leading developer item must remain byte-for-byte stable"
            );
            assert!(
                first_input[0]
                    .to_string()
                    .contains("Call at most one tool in each model response")
            );
            assert!(input[..first_input.len()].starts_with(first_input));
            assert!(
                first_input
                    .iter()
                    .all(|item| !item.to_string().contains("new complete authority"))
            );
            let appended = input[first_input.len()..]
                .iter()
                .find(|item| {
                    item["role"] == "developer"
                        && item.to_string().contains("new complete authority")
                })
                .expect("new authority must be in the appended full snapshot");
            assert!(
                appended
                    .to_string()
                    .contains("Call at most one tool in each model response")
            );
        } else {
            assert!(leading.to_string().contains("new complete authority"));
            assert!(!leading.to_string().contains("initial authority"));
        }
    }
}

#[tokio::test]
async fn instruction_snapshot_revision_and_hash_are_validated_before_admission() {
    use pl_core::{
        context::{ContextRecord, ContextSnapshot},
        model::{ModelRequest, ToolCallMode},
    };
    use pl_model::runtime::ThreadModel;
    let factory = ModelFactory::new(ThreadModel::new(
        pl_model::runtime::new_with_account_id(
            "fixture",
            pl_model::protocol::providers::openai::compatible_endpoint(
                "fixture",
                "http://127.0.0.1:1",
            ),
            model("snapshot-model", ModelTransportProfile::responses_http()),
        )
        .unwrap(),
        None,
    ));
    let mut session = factory.open_session().await.unwrap();
    let snapshot = |revision: u64, content_hash: String, replaces: Option<String>| ContextRecord {
        tool_data: Default::default(),
        id: format!("snapshot-{revision}"),
        turn_id: None,
        source: ContextSource::InstructionSnapshot {
            revision,
            content_hash,
            replaces,
        },
        content: vec![ContextContent::Text {
            text: "current authority".into(),
        }],
        tool_calls: vec![],
    };
    let hash = pl_core::context::content_hash(b"current authority");
    let request = |records: Vec<ContextRecord>| ModelRequest {
        thread_id: "snapshot-thread".into(),
        turn_id: "turn".into(),
        attempt_id: "attempt".into(),
        context: ContextSnapshot {
            revision: 1,
            records: records.into(),
        },
        tools: Default::default(),
        tool_call_mode: ToolCallMode::Sequential,
        solo_tool_ids: Default::default(),
        committed_private_context: None,
        resources: None,
        cancellation: Default::default(),
        progress: None,
        members: None,
    };
    for (label, records) in [
        (
            "hash mismatch",
            vec![snapshot(1, "not-the-body-hash".into(), None)],
        ),
        ("revision zero", vec![snapshot(0, hash.clone(), None)]),
        (
            "predecessor mismatch",
            vec![
                snapshot(1, hash.clone(), None),
                snapshot(2, hash.clone(), Some("not-the-first-hash".into())),
            ],
        ),
    ] {
        assert!(session.prepare(request(records)).await.is_err(), "{label}");
    }
    session.close().await.unwrap();
}

#[tokio::test]
async fn appended_full_snapshot_keeps_tool_scheduling_rules_and_stable_prefix() {
    use pl_core::{
        context::{ContextRecord, ContextSnapshot},
        model::{ModelRequest, ToolCallMode},
    };
    use pl_model::protocol::HistoryInstructionRole;
    use pl_model::runtime::ThreadModel;
    let fixture = FixtureServer::start(vec![Step::prompt(
        Protocol::ResponsesHttp,
        "probe",
        0,
        Reply::Sse(responses_text("done", "answer", "snapshot-model")),
    )])
    .await
    .unwrap();
    let mut endpoint =
        pl_model::protocol::providers::openai::compatible_endpoint("fixture", fixture.base_url());
    endpoint.service_capabilities.history_instruction_role = HistoryInstructionRole::Developer;
    let mut info = model("snapshot-model", ModelTransportProfile::responses_http());
    info.extra.capabilities.instruction_snapshot_overrides = true;
    let factory = ModelFactory::new(
        ThreadModel::new(
            pl_model::runtime::new_with_account_id("fixture", endpoint, info).unwrap(),
            None,
        )
        .with_in_memory_settlement(),
    );
    let mut session = factory.open_session().await.unwrap();
    let initial = "initial authority";
    let updated = "new complete authority";
    let call = session
        .prepare(ModelRequest {
            thread_id: "snapshot-thread".into(),
            turn_id: "turn".into(),
            attempt_id: "attempt".into(),
            context: ContextSnapshot {
                revision: 1,
                records: vec![
                    ContextRecord {
                        tool_data: Default::default(),
                        id: "instruction".into(),
                        turn_id: None,
                        source: ContextSource::Instruction,
                        content: vec![ContextContent::Text {
                            text: initial.into(),
                        }],
                        tool_calls: vec![],
                    },
                    ContextRecord {
                        tool_data: Default::default(),
                        id: "input".into(),
                        turn_id: Some("turn".into()),
                        source: ContextSource::User,
                        content: vec![ContextContent::Text {
                            text: "probe".into(),
                        }],
                        tool_calls: vec![],
                    },
                    ContextRecord {
                        tool_data: Default::default(),
                        id: "snapshot".into(),
                        turn_id: None,
                        source: ContextSource::InstructionSnapshot {
                            revision: 1,
                            content_hash: pl_core::context::content_hash(updated.as_bytes()),
                            replaces: None,
                        },
                        content: vec![ContextContent::Text {
                            text: updated.into(),
                        }],
                        tool_calls: vec![],
                    },
                ]
                .into(),
            },
            tools: Default::default(),
            tool_call_mode: ToolCallMode::Sequential,
            solo_tool_ids: Default::default(),
            committed_private_context: None,
            resources: None,
            cancellation: Default::default(),
            progress: None,
            members: None,
        })
        .await
        .unwrap();
    call.execute().await.unwrap();
    session.close().await.unwrap();
    let records = fixture.finish().await.unwrap();
    let input = records[0].body["input"].as_array().unwrap();
    // The stable leading prefix keeps the original authority and the current tool rule.
    assert!(input[0].to_string().contains(initial));
    assert!(input[0].to_string().contains("Call at most one tool"));
    // The appended full snapshot carries the new authority and the same tool rule, so a full
    // replacement cannot silently drop the sequential/solo scheduling constraint.
    let appended = input
        .iter()
        .find(|item| item.to_string().contains(updated))
        .expect("appended full snapshot missing");
    assert!(appended.to_string().contains("Call at most one tool"));
    assert!(appended.to_string().contains(updated));
}

#[tokio::test]
async fn deepseek_responses_replaces_instruction_prefix_instead_of_appending() {
    use pl_core::{
        context::{ContextRecord, ContextSnapshot},
        model::{ModelRequest, ToolCallMode},
    };
    use pl_model::runtime::ThreadModel;
    let fixture = FixtureServer::start(vec![Step::prompt(
        Protocol::ResponsesHttp,
        "probe",
        0,
        Reply::Sse(responses_text("done", "answer", "deepseek-flash")),
    )])
    .await
    .unwrap();
    let factory = ModelFactory::new(
        ThreadModel::new(
            pl_model::runtime::new_with_account_id(
                "fixture",
                pl_model::protocol::providers::deepseek::endpoint(Some(fixture.base_url())),
                bundled("deepseek-flash"),
            )
            .unwrap(),
            None,
        )
        .with_in_memory_settlement(),
    );
    let mut session = factory.open_session().await.unwrap();
    let updated = "new complete authority";
    let call = session
        .prepare(ModelRequest {
            thread_id: "deepseek-thread".into(),
            turn_id: "turn".into(),
            attempt_id: "attempt".into(),
            context: ContextSnapshot {
                revision: 1,
                records: vec![
                    ContextRecord {
                        tool_data: Default::default(),
                        id: "instruction".into(),
                        turn_id: None,
                        source: ContextSource::Instruction,
                        content: vec![ContextContent::Text {
                            text: "initial authority".into(),
                        }],
                        tool_calls: vec![],
                    },
                    ContextRecord {
                        tool_data: Default::default(),
                        id: "input".into(),
                        turn_id: Some("turn".into()),
                        source: ContextSource::User,
                        content: vec![ContextContent::Text {
                            text: "probe".into(),
                        }],
                        tool_calls: vec![],
                    },
                    ContextRecord {
                        tool_data: Default::default(),
                        id: "snapshot".into(),
                        turn_id: None,
                        source: ContextSource::InstructionSnapshot {
                            revision: 1,
                            content_hash: pl_core::context::content_hash(updated.as_bytes()),
                            replaces: None,
                        },
                        content: vec![ContextContent::Text {
                            text: updated.into(),
                        }],
                        tool_calls: vec![],
                    },
                ]
                .into(),
            },
            tools: Default::default(),
            tool_call_mode: ToolCallMode::Parallel,
            solo_tool_ids: Default::default(),
            committed_private_context: None,
            resources: None,
            cancellation: Default::default(),
            progress: None,
            members: None,
        })
        .await
        .unwrap();
    call.execute().await.unwrap();
    session.close().await.unwrap();
    let records = fixture.finish().await.unwrap();
    let input = records[0].body["input"].as_array().unwrap();
    // Safe ReplacePrefix keeps only the latest authority in the leading system message.
    assert!(input[0].to_string().contains(updated));
    assert!(!input[0].to_string().contains("initial authority"));
    // No appended full snapshot: exactly one system-role instruction message is sent.
    assert_eq!(
        input.iter().filter(|item| item["role"] == "system").count(),
        1
    );
}

#[tokio::test]
async fn reserved_top_level_instructions_channel_is_rejected_before_network() {
    use pl_model::completion::SystemPrompt;
    for with_system_prompt in [true, false] {
        let fixture = FixtureServer::start(vec![]).await.unwrap();
        let mut info = model("role-model", ModelTransportProfile::responses_http());
        info.extra
            .binding
            .request
            .body
            .insert("instructions".into(), json!("sneaky"));
        let runtime = pl_model::runtime::new_with_account_id(
            "fixture",
            pl_model::protocol::providers::openai::compatible_endpoint(
                "fixture",
                fixture.base_url(),
            ),
            info,
        )
        .unwrap();
        let builder = CompletionRequest::builder().messages(vec![user("probe")]);
        let builder = if with_system_prompt {
            builder.system_prompt(SystemPrompt::new("host authority"))
        } else {
            builder
        };
        let result = runtime
            .complete(
                builder.build(),
                ModelInvocationContext::in_memory(Default::default()),
            )
            .await;
        assert!(
            result.is_err(),
            "reserved top-level `instructions` injection must be rejected (system prompt: {with_system_prompt})"
        );
        // The conflict is surfaced before any network I/O, so no request reaches the fixture.
        let records = fixture.finish().await.unwrap();
        assert!(records.is_empty());
    }
}

#[tokio::test]
async fn trusted_instructions_use_the_protocol_dispatch_role_not_the_model_name() {
    use pl_model::completion::SystemPrompt;
    // OpenAI-compatible and the actual OpenAI adapter both send Responses `developer`.
    for openai in [false, true] {
        let fixture = FixtureServer::start(vec![Step::prompt(
            Protocol::ResponsesHttp,
            "role-probe",
            0,
            Reply::Sse(responses_text("done", "role-answer", "role-model")),
        )])
        .await
        .unwrap();
        let endpoint = if openai {
            pl_model::protocol::providers::openai::endpoint(Some(fixture.base_url()))
        } else {
            pl_model::protocol::providers::openai::compatible_endpoint(
                "fixture",
                fixture.base_url(),
            )
        };
        let runtime = pl_model::runtime::new_with_account_id(
            "fixture",
            endpoint,
            model("role-model", ModelTransportProfile::responses_http()),
        )
        .unwrap();
        let result = runtime
            .complete(
                CompletionRequest::builder()
                    .system_prompt(SystemPrompt::new("host authority"))
                    .messages(vec![user("role-probe")])
                    .build(),
                ModelInvocationContext::in_memory(Default::default()),
            )
            .await;
        result.unwrap();
        let records = fixture.finish().await.unwrap();
        let input = records[0].body["input"].as_array().unwrap();
        assert_eq!(input[0]["role"], "developer");
        assert!(input[0].to_string().contains("host authority"));
    }
    // DeepSeek Responses sends `system`.
    {
        let fixture = FixtureServer::start(vec![Step::prompt(
            Protocol::ResponsesHttp,
            "role-probe",
            0,
            Reply::Sse(responses_text("done", "role-answer", "role-model")),
        )])
        .await
        .unwrap();
        let runtime = pl_model::runtime::new_with_account_id(
            "fixture",
            pl_model::protocol::providers::deepseek::endpoint(Some(fixture.base_url())),
            model("role-model", ModelTransportProfile::responses_http()),
        )
        .unwrap();
        runtime
            .complete(
                CompletionRequest::builder()
                    .system_prompt(SystemPrompt::new("host authority"))
                    .messages(vec![user("role-probe")])
                    .build(),
                ModelInvocationContext::in_memory(Default::default()),
            )
            .await
            .unwrap();
        let records = fixture.finish().await.unwrap();
        let input = records[0].body["input"].as_array().unwrap();
        assert_eq!(input[0]["role"], "system");
        assert!(input[0].to_string().contains("host authority"));
    }
    // Chat Completions sends a leading `system` message.
    {
        let fixture = FixtureServer::start(vec![Step::prompt(
            Protocol::Chat,
            "role-probe",
            0,
            Reply::Sse(chat_events("done", "role-model")),
        )])
        .await
        .unwrap();
        let runtime = pl_model::runtime::new_with_account_id(
            "fixture",
            pl_model::protocol::providers::openai::compatible_endpoint(
                "fixture",
                fixture.base_url(),
            ),
            model("role-model", ModelTransportProfile::chat_completions_http()),
        )
        .unwrap();
        runtime
            .complete(
                CompletionRequest::builder()
                    .system_prompt(SystemPrompt::new("host authority"))
                    .messages(vec![user("role-probe")])
                    .build(),
                ModelInvocationContext::in_memory(Default::default()),
            )
            .await
            .unwrap();
        let records = fixture.finish().await.unwrap();
        let messages = records[0].body["messages"].as_array().unwrap();
        assert_eq!(messages[0]["role"], "system");
        assert_eq!(messages[0]["content"], "host authority");
    }
}

#[tokio::test]
async fn chat_reasoning_replay_uses_target_capability_and_rejects_untyped_details() {
    use pl_model::model::ReasoningInterleaved;
    for field in [
        None,
        Some(pl_model::model::reasoning_fields::REASONING_CONTENT),
        Some(pl_model::model::reasoning_fields::REASONING),
        Some(pl_model::model::reasoning_fields::REASONING_DETAILS),
    ] {
        let rejected = field == Some(pl_model::model::reasoning_fields::REASONING_DETAILS);
        let fixture = FixtureServer::start(if rejected {
            vec![]
        } else {
            vec![Step::prompt(
                Protocol::Chat,
                "target-probe",
                0,
                Reply::Sse(chat_events("done", "target-model")),
            )]
        })
        .await
        .unwrap();
        let mut info = model(
            "target-model",
            ModelTransportProfile::chat_completions_http(),
        );
        info.extra.capabilities.interleaved =
            field.clone().map(|field| ReasoningInterleaved { field });
        let runtime = pl_model::runtime::new_with_account_id(
            "fixture",
            pl_model::protocol::providers::openai::compatible_endpoint(
                "target",
                fixture.base_url(),
            ),
            info,
        )
        .unwrap();
        let assistant = Message {
            role: MessageRole::Assistant,
            reasoning_content: Some("retained reasoning".into()),
            ..user("previous answer")
        };
        let result = runtime
            .complete(
                CompletionRequest::builder()
                    .messages(vec![assistant, user("target-probe")])
                    .build(),
                ModelInvocationContext::in_memory(Default::default()),
            )
            .await;
        let records = fixture.finish().await.unwrap();
        if rejected {
            assert!(result.is_err());
            assert!(records.is_empty());
            continue;
        }
        result.unwrap();
        let message = records[0].body["messages"]
            .as_array()
            .unwrap()
            .iter()
            .find(|message| message["role"] == "assistant")
            .unwrap();
        assert_eq!(
            message.get("reasoning_content").and_then(Value::as_str),
            (field == Some(pl_model::model::reasoning_fields::REASONING_CONTENT))
                .then_some("retained reasoning")
        );
        assert_eq!(
            message.get("reasoning").and_then(Value::as_str),
            (field == Some(pl_model::model::reasoning_fields::REASONING))
                .then_some("retained reasoning")
        );
        assert!(message.get("reasoning_details").is_none());
    }
}

#[tokio::test]
async fn stable_cache_hint_keeps_diagnostics_separate_from_changed_instructions() {
    use pl_core::context::{ContextRecord, ContextSnapshot};
    use pl_core::model::{ModelRequest, ToolCallMode};
    use pl_model::runtime::PromptPrefixChangedReason;
    use pl_model::runtime::{ThreadModel, model_request_receipt};
    let fixture = FixtureServer::start(vec![
        Step::prompt(
            Protocol::ResponsesHttp,
            "cache-probe",
            0,
            Reply::Sse(responses_text("first", "cache-1", "cache-model")),
        ),
        Step::prompt(
            Protocol::ResponsesHttp,
            "cache-probe",
            1,
            Reply::Sse(responses_text("second", "cache-2", "cache-model")),
        ),
    ])
    .await
    .unwrap();
    let mut endpoint =
        pl_model::protocol::providers::openai::compatible_endpoint("cache", fixture.base_url());
    endpoint.service_capabilities.prompt_cache.dialect = PromptCacheDialect::ExplicitKey;
    let factory = ModelFactory::new(
        ThreadModel::new(
            pl_model::runtime::new_with_account_id(
                "fixture",
                endpoint,
                model("cache-model", ModelTransportProfile::responses_http()),
            )
            .unwrap(),
            None,
        )
        .with_in_memory_settlement(),
    );
    let mut session = factory.open_session().await.unwrap();
    let mut prompts = Vec::new();
    for index in 0..2 {
        let call = session
            .prepare(ModelRequest {
                thread_id: "stable-thread".into(),
                turn_id: format!("turn-{index}"),
                attempt_id: format!("attempt-{index}"),
                context: ContextSnapshot {
                    revision: index + 1,
                    records: vec![
                        ContextRecord {
                            tool_data: Default::default(),
                            id: "instructions".into(),
                            turn_id: None,
                            source: ContextSource::Instruction,
                            content: vec![ContextContent::Text {
                                text: format!("complete authority {index}").into(),
                            }],
                            tool_calls: vec![],
                        },
                        ContextRecord {
                            tool_data: Default::default(),
                            id: format!("input-{index}"),
                            turn_id: Some(format!("turn-{index}")),
                            source: ContextSource::User,
                            content: vec![ContextContent::Text {
                                text: "cache-probe".into(),
                            }],
                            tool_calls: vec![],
                        },
                    ]
                    .into(),
                },
                tools: Default::default(),
                tool_call_mode: ToolCallMode::Sequential,
                solo_tool_ids: Default::default(),
                committed_private_context: None,
                resources: None,
                cancellation: Default::default(),
                progress: None,
                members: None,
            })
            .await
            .unwrap();
        prompts.push(
            model_request_receipt(call.request_metadata().unwrap())
                .unwrap()
                .prompt
                .unwrap(),
        );
        call.execute().await.unwrap();
    }
    session.close().await.unwrap();
    let records = fixture.finish().await.unwrap();
    assert!(records[0].body["prompt_cache_key"].as_str().is_some());
    assert_eq!(
        records[0].body["prompt_cache_key"],
        records[1].body["prompt_cache_key"]
    );
    assert_ne!(prompts[0].fixed_prefix_hash, prompts[1].fixed_prefix_hash);
    assert_eq!(
        prompts[1].prefix_changed_reason,
        PromptPrefixChangedReason::FixedPrefixChanged
    );
    assert_eq!(prompts[1].generation, prompts[0].generation + 1);
}

#[tokio::test]
async fn compaction_keeps_recent_execution_proof_without_reexecuting_the_tool() {
    use pl_core::{
        context::{ContextRecord, ContextSnapshot},
        model::{ModelRequest, ModelToolDeclaration, ToolCallMode},
        thread::{ContextReplacementReason, ReplaceContext},
    };
    use pl_model::runtime::{ThreadCompactionOptions, ThreadCompactionStrategy, ThreadModel};
    let call = json!({"type":"function_call","id":"proof-output","call_id":"proof-call","name":"exec","arguments":pl_provider_fixture::replay_tool_arguments()});
    let fixture = FixtureServer::start(vec![
        Step::prompt(Protocol::ResponsesHttp, "proof-task", 0, Reply::Sse(vec![json!({"type":"response.output_item.done","item":call}),json!({"type":"response.completed","response":{"id":"proof-response","output":[call]}})])),
        Step::prompt(Protocol::ResponsesHttp, "proof-task", 1, Reply::Sse(responses_text("done", "proof-final", "proof-model"))),
        Step::prompt(Protocol::ResponsesHttp, "summarize proof\n\nsummary requirement", 2, Reply::Sse(responses_text("summary omits the execution proof", "proof-summary", "proof-model"))),
        Step::prompt(Protocol::ResponsesHttp, "resume-proof", 3, Reply::Sse(responses_text("already completed", "proof-resume", "proof-model"))),
    ]).await.unwrap();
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
        ThreadHandle::start("proof-thread".into(), factory.open_session().await.unwrap()).unwrap();
    let count = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    thread
        .register_tools(vec![replay_registration(&count)])
        .await
        .unwrap();
    let spec = pl_model::completion::tool_definition_to_spec(&pl_agent_tool::ToolDefinition::json(
        "exec",
        "Return a recorded marker",
        json!({"type":"object","properties":{"command":{"type":"string"}},"required":["command"]}),
    ).unwrap(), pl_model::completion::ToolCallPolicy::DirectOnly);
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
                    purpose: pl_core::context::AgentMessageKind::Task,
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
        .find(|call| call.tool_id == "exec")
        .unwrap()
        .call_id
        .clone();
    assert_ne!(
        proof_call_id, "proof-call",
        "Core identity is attempt scoped"
    );
    let compacted = source
        .with_in_memory_settlement()
        .compact(
            ModelRequest {
                thread_id: "proof-thread".into(),
                turn_id: "proof-task".into(),
                attempt_id: "proof-compaction".into(),
                context: state.context.clone(),
                tools: vec![ModelToolDeclaration {
                    presentation_contract: None,
                    tool_id: "exec".into(),
                    declaration: pl_model::runtime::thread_tool_declaration(&spec).unwrap(),
                }]
                .into(),
                tool_call_mode: ToolCallMode::Sequential,
                solo_tool_ids: Default::default(),
                committed_private_context: None,
                resources: None,
                cancellation: Default::default(),
                progress: None,
                members: None,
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
    assert!(
        input
            .iter()
            .any(|item| item["type"] == "function_call_output"
                && item["call_id"] == "proof-call"
                && item["output"] == json!([{"type":"input_text", "text":"replay-tool-marker"}]))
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
        .with_pricing_mode(pl_model::model::PricingMode::NoCharge);
        let session = ModelFactory::new(pl_model::runtime::ThreadModel::new(runtime, None))
            .open_session()
            .await
            .unwrap();
        let thread = ThreadHandle::start("capacity-error".into(), session).unwrap();
        let error = thread
            .run_turn(replay_turn("oversized input", CancellationToken::new()))
            .await
            .unwrap_err();
        let pl_core::thread::ThreadError::ModelRepair { primary, repair } = error else {
            panic!("expected model and repair errors on {protocol:?}, got {error:?}");
        };
        let decoded = pl_model::runtime::model_failure_receipt(&primary);
        assert_eq!(
            primary.kind,
            pl_core::model::ModelFailureKind::ContextLimit,
            "original failure on {protocol:?}: {primary:?}; decoded receipt: {decoded:?}"
        );
        assert!(
            matches!(
                repair.as_ref(),
                pl_core::thread::ThreadError::InvalidContext
            ),
            "the fixture has no context repair hook on {protocol:?}: {repair:?}"
        );
        assert!(primary.context_recovery.is_some());
        assert_eq!(
            primary.details.as_ref().unwrap().version(),
            7,
            "per-attempt settlement provenance requires the current failure receipt version"
        );
        let receipt = decoded.unwrap().unwrap();
        assert_eq!(receipt.accounting.pricing, PricingOutcome::NoCharge);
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
async fn native_capacity_preview_keeps_measured_lower_bound_and_requires_bound_prior_usage() {
    use pl_core::thread::context_preparation::PreviousContextUsage;
    use pl_core::{
        context::{ContextRecord, ContextSnapshot},
        model::{ModelRequest, ToolCallMode},
    };
    use pl_model::runtime::ThreadModel;
    #[derive(Debug)]
    struct PreviewImage(Arc<[u8]>);
    impl pl_core::context::ResourceReader for PreviewImage {
        async fn read(
            &self,
            _: pl_core::context::ResourceReference,
            _: CancellationToken,
        ) -> Result<Arc<[u8]>, pl_core::context::ResourceReadError> {
            Ok(self.0.clone())
        }
    }
    let checkpoint_item = json!({"type":"compaction","encrypted_content":"capacity-native"});
    let fixture = FixtureServer::start(vec![
        Step::prompt(Protocol::ResponsesHttp, "old-input", 0, Reply::Sse(responses_text("retained output", "capacity-output", "capacity-model"))),
        Step::prompt(Protocol::ResponsesHttp, "old-input", 1, Reply::Sse(vec![json!({"type":"response.output_item.done","item":checkpoint_item}), json!({"type":"response.completed","response":{"id":"capacity-compaction","output":[checkpoint_item]}})])),
        Step::prompt(Protocol::ResponsesHttp, "measured-input", 2, Reply::Sse(responses_text("retained output", "measured-output", "capacity-model"))),
    ]).await.unwrap();
    let mut endpoint =
        pl_model::protocol::providers::openai::compatible_endpoint("capacity", fixture.base_url());
    endpoint.service_capabilities.remote_compaction = true;
    let mut info = model("capacity-model", ModelTransportProfile::responses_http());
    info.extra
        .capabilities
        .input
        .push(pl_model::model::ModelInputCapability::media(
            pl_model::model::ModelModality::Image,
            vec![pl_model::model::ModelInputSource::Local],
        ));
    info.extra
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
    )
    .with_in_memory_settlement();
    let mut session = ModelFactory::new(source.clone())
        .open_session()
        .await
        .unwrap();
    let mut request = ModelRequest {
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
        progress: None,
        members: None,
    };
    let call = session.prepare(request.clone()).await.unwrap();
    call.execute().await.unwrap();
    session.close().await.unwrap();
    let mut compacted = source
        .compact(
            request.clone(),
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
    let thread = ThreadHandle::start(
        "capacity-thread".into(),
        ModelFactory::new(source.clone())
            .open_session()
            .await
            .unwrap(),
    )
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
            .is_none()
    );
    assert_eq!(
        source
            .estimate_input(&request, Some(&previous))
            .await
            .unwrap()
            .unwrap()
            .tokens,
        16
    );
    assert_eq!(
        source
            .estimate_input(&request, Some(&previous))
            .await
            .unwrap()
            .unwrap()
            .accuracy,
        pl_core::model::EstimateAccuracy::LowerBound
    );
    previous.usage.output_tokens = None;
    assert_eq!(
        source
            .estimate_input(&request, Some(&previous))
            .await
            .unwrap()
            .unwrap()
            .tokens,
        11
    );
    // A retained resource descriptor must not erase the measured prefix's capacity signal.
    Arc::make_mut(&mut request.context.records)
        .last_mut()
        .unwrap()
        .content
        .push(ContextContent::Resource {
            reference: pl_core::context::ResourceReference::new(
                "new-resource".into(),
                format!("sha256:{}", "0".repeat(64)),
                16,
                "image/png".into(),
            )
            .unwrap(),
        });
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
    let reference = pl_core::context::ResourceReference::new(
        "new-image".into(),
        pl_core::context::content_hash(&bytes),
        bytes.len() as u64,
        "image/png".into(),
    )
    .unwrap();
    request.resources = Some(pl_core::context::ResourceAccess::new(PreviewImage(
        bytes.into(),
    )));
    Arc::make_mut(&mut request.context.records)
        .last_mut()
        .unwrap()
        .content
        .push(pl_model::runtime::attachment_content(reference, AttachmentModality::Image).unwrap());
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
    assert!(
        source
            .estimate_input(&request, Some(&previous))
            .await
            .unwrap()
            .is_none()
    );
    fixture.finish().await.unwrap();
}

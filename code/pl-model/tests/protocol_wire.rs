use pl_model::completion::ModelTextChannel;
use pl_model::completion::{ToolCallCaller, ToolResultRecord};
use pl_model::model::{CostUnknownReason, CostValue};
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
use pl_model_types::{
    context::{ContextContent, ContextSource},
    model::ModelFactory,
};
use pl_provider_fixture::{
    FixtureServer, GUI_PROMPT, Protocol, Reply, RequestMatch, Step, gui_script, responses_text,
};
use pretty_assertions::assert_eq;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::sync::Arc;

#[path = "integration/history_projection.rs"]
mod history_projection;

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
    calls: &[pl_model_types::model::ModelToolCall],
) {
    let mut frames = 0;
    for content in content {
        if let ContextContent::Opaque { payload } = content
            && payload.format() == "pl.model.assistant"
        {
            frames += 1;
            let frame: Value = serde_json::from_str(payload.content()).unwrap();
            let bindings: Vec<pl_model_types::model::ModelToolCall> =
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
fn retained_media_is_negotiated_before_model_admission() {
    use pl_model::attachment_delivery::{FileFacts, Phase, negotiate};
    use pl_model::files::ProtocolFiles;
    use pl_model::model::{
        MediaRepresentation, MediaWireFormat, ModelInputCapability, ModelInputSource,
        ModelMediaInputProfile, ModelModality,
    };
    let facts = FileFacts {
        slot: 0,
        source_id: "retained-image".into(),
        phase: Phase::Replay,
        modality: AttachmentModality::Image,
        media_type: Some("image/png".into()),
        bytes: Some(16),
        dimensions: None,
        has_safe_url: false,
        may_disclose_location: false,
        has_readable_location: false,
    };
    let endpoint =
        pl_model::protocol::providers::openai::compatible_endpoint("fixture", "http://127.0.0.1:1");
    let mut model = ModelDefinition::compatible("media-admission");
    let files = pl_model_openai_wire::files::OpenAiFiles::new();
    let check = |model: &ModelDefinition, facts: &[FileFacts]| {
        let methods = files.bind(&endpoint, model).unwrap();
        negotiate(facts, &methods, &[])
    };
    assert!(check(&model, std::slice::from_ref(&facts)).is_err());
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
    assert!(check(&model, std::slice::from_ref(&facts)).is_ok());
    let mut repeated = facts.clone();
    repeated.slot = 1;
    // Each occurrence consumes a slot, even when both refer to the same retained bytes.
    assert!(check(&model, &[facts.clone(), repeated]).is_err());
    model.extra.binding.request.media[0].replay = vec![MediaRepresentation::RemoteUrl];
    assert!(check(&model, std::slice::from_ref(&facts)).is_err());
}

#[tokio::test]
async fn context_preview_includes_frozen_hosted_solo_tools_and_pending_input() {
    use pl_model::runtime::{HostedTool, ThreadModel};
    use pl_model_types::{
        context::{ContextRecord, ContextSnapshot},
        model::{ModelRequest, ModelToolDeclaration, ToolCallMode},
    };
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
        cache_scope_id: pl_model_types::model::CacheScopeId::for_thread("preview-thread"),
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
            tool_id: "local.edit".into(),
            definition: pl_agent_tool::ToolDefinition::json(
                "edit",
                "Edit a document",
                json!({"type":"object"}),
            )
            .unwrap(),
            allow_programmatic: false,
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
    request.solo_tool_ids = vec!["local.edit".into()].into();
    let with_solo = hosted
        .estimate_input(&request, None)
        .await
        .unwrap()
        .unwrap();
    assert!(with_solo.tokens > with_hosted.tokens);
    request.context.records.push(ContextRecord {
        tool_data: Default::default(),
        id: "pending-input".into(),
        turn_id: Some("pending-turn".into()),
        source: ContextSource::User,
        content: vec![ContextContent::Text {
            text: "pending material ".repeat(100).into(),
        }],
        tool_calls: vec![],
    });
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

fn apply_patch_definition() -> pl_agent_tool::ToolDefinition {
    pl_agent_tool::ToolDefinition::grammar(
        "apply_patch",
        "The `apply_patch` tool can be used to edit files. This is a FREEFORM tool, so do not wrap the patch in JSON.",
        "lark",
        r#"start: "*** Begin Patch\n" "*** Add File: notes.txt\n" "+hello\n" "*** End Patch""#,
    )
    .unwrap()
}

fn apply_patch_declaration() -> ToolSpec {
    pl_model::completion::tool_definition_to_spec(
        &apply_patch_definition(),
        pl_model::completion::ToolCallPolicy::DirectOnly,
    )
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
        .complete(request, ModelInvocationContext::new(session))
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
async fn responses_audio_uses_inline_bytes_on_http_and_websocket() {
    use pl_model_wire::{
        config::ModelCatalogDiscovery, discovery::models, generic_catalog::rich_record,
    };
    for (protocol, transport, mime, format) in [
        (
            Protocol::ResponsesHttp,
            ModelTransportProfile::responses_http(),
            "audio/mpeg",
            "mp3",
        ),
        (
            Protocol::ResponsesWebSocket,
            ModelTransportProfile::responses_websocket(),
            "audio/wav",
            "wav",
        ),
    ] {
        let record = rich_record(json!({
            "slug":"gpt-6.3-astra", "input_modalities":["text","image","audio"]
        }))
        .unwrap();
        let model = models(
            vec![record],
            &ModelCatalogDiscovery { transport },
            pl_model_openai::adapter::ADAPTER.discovery,
            None,
            &[],
        )
        .unwrap()
        .remove(0);
        let events = responses_text("heard", "audio-response", "gpt-6.3-astra");
        let reply = if protocol == Protocol::ResponsesWebSocket {
            Reply::WebSocket(events)
        } else {
            Reply::Sse(events)
        };
        let fixture = FixtureServer::start(vec![Step::prompt(protocol, "listen", 0, reply)])
            .await
            .unwrap();
        let request = attachment_request(
            "listen",
            vec![0, 1, 255],
            AttachmentModality::File,
            &format!("clip.{format}"),
            mime,
        );
        complete(&fixture, model, request, ModelSession::default()).await;
        let requests = fixture.finish().await.unwrap();
        assert_eq!(
            requests[0].body["input"][0]["content"][1],
            json!({
                "type":"input_audio", "audio_url":format!("data:{mime};base64,AAH/")
            })
        );
    }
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
            .complete(request, ModelInvocationContext::new(Default::default()))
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
            ModelInvocationContext::new(Default::default()),
        )
        .await
        .unwrap();
    let replay = CompletionRequest::builder()
        .input(serde_json::from_value(serde_json::to_value(&request.input).unwrap()).unwrap())
        .build();
    runtime
        .complete(replay, ModelInvocationContext::new(Default::default()))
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

fn correction_text_reply(protocol: Protocol, text: &str, id: &str) -> Reply {
    match protocol {
        Protocol::Chat => Reply::Sse(chat_events(text, "fixture-model")),
        Protocol::ResponsesWebSocket => Reply::WebSocket(responses_text(text, id, "fixture-model")),
        Protocol::ResponsesHttp => Reply::Sse(responses_text(text, id, "fixture-model")),
        Protocol::Files => panic!("file uploads are not model completions"),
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
                ModelInvocationContext::new(Default::default()),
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
                    .complete(changed, ModelInvocationContext::new(Default::default()))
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
                ModelInvocationContext::new(Default::default()),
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
                .checkpoint(prefix, ModelInvocationContext::new(Default::default()))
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
            ModelInvocationContext::new(Default::default()),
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
        .complete(prefix, ModelInvocationContext::new(Default::default()))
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
                    ModelInvocationContext::new(Default::default())
                )
                .await
                .is_err(),
            "{kind}"
        );
        fixture.finish().await.unwrap();
    }
}

#[tokio::test]
async fn responses_replay_preserves_reasoning_and_calls_without_output_metadata() {
    let expected = vec![
        json!({"id":"source-reason","type":"reasoning","summary":[],"content":[{"type":"reasoning_text","text":"plan the search"}],"encrypted_content":"source-encrypted"}),
        json!({"id":"source-call","type":"function_call","name":"lookup","call_id":"source-call","arguments":"{\"key\":\"rust\"}","status":"completed"}),
        json!({"id":"source-message","type":"message","role":"assistant","phase":"final_answer","status":"completed","content":[{"type":"output_text","text":"Found the docs.","annotations":[]}]}),
    ];
    let mut output = expected.clone();
    output[0]["status"] = json!("completed");
    output[2]["encrypted_content"] = json!("redundant");
    output[1]["encrypted_content"] = json!("opaque-call".repeat(8192));
    output[2]["content"][0]["annotations"] =
        json!([{"type":"url_citation","title":"title".repeat(8192)}]);
    output[2]["content"][0]["logprobs"] = json!([{"token":"token".repeat(8192)}]);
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
            ModelInvocationContext::new(Default::default()),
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

    let Some(pl_model::completion::AssistantReplay::Responses { output: original }) =
        &response.replay
    else {
        panic!("expected native response");
    };
    assert!(original == &output);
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
        .complete(prefix, ModelInvocationContext::new(Default::default()))
        .await
        .unwrap();

    let records = target.finish().await.unwrap();
    let input = records[0].body["input"].as_array().unwrap();
    assert!(serde_json::to_vec(&records[0].body).unwrap().len() < 4096);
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
            ModelInvocationContext::new(ModelSession::default()).with_trace_metadata(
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
                ModelInvocationContext::new(session.clone()).with_trace_metadata(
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
                ModelInvocationContext::new(session.clone()),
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
            ModelInvocationContext::new(session.clone()),
        )
        .await
        .unwrap();
    assert_eq!(first.content.as_deref(), Some("one"));
    let mut second_input = first_input;
    second_input.append_response(&first).unwrap();
    second_input.input.push(user("second").into());
    let second = runtime
        .complete(second_input, ModelInvocationContext::new(session.clone()))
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
async fn zhipu_responses_decodes_stringified_array_from_frozen_schema_on_stream_and_replay() {
    let model_id = "glm-5.3-flash";
    let tool = "choose_resources";
    let arguments = r#"{"targets":"[\"show_files\"]"}"#;
    let repaired = r#"{"targets":["show_files"]}"#;
    let item = json!({
        "id":"item-w", "call_id":"call-w", "type":"function_call",
        "name":tool, "arguments":arguments
    });
    let events = vec![
        json!({"type":"response.created","response":{"id":"tool-repair-1","model":model_id}}),
        json!({"type":"response.output_item.added","output_index":0,"item":{
            "id":"item-w","call_id":"call-w","type":"function_call","name":tool,"arguments":""
        }}),
        json!({"type":"response.function_call_arguments.delta","item_id":"item-w","output_index":0,"delta":arguments}),
        json!({"type":"response.function_call_arguments.done","item_id":"item-w","output_index":0,"name":tool,"arguments":arguments}),
        json!({"type":"response.output_item.done","output_index":0,"item":item}),
        json!({"type":"response.completed","response":{
            "id":"tool-repair-1","model":model_id,"output":[item],
            "usage":{"input_tokens":8,"output_tokens":4}
        }}),
    ];
    let fixture = FixtureServer::start(vec![Step::prompt(
        Protocol::ResponsesHttp,
        "use the selected tool",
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
        model(model_id, ModelTransportProfile::responses_http()),
    )
    .unwrap();
    // The Native fixture expects the full control surface, even for a discovery-only response.
    let tools = [
        (
            tool,
            "Select tools by ID",
            json!({
                "type":"object",
                "properties":{"targets":{"type":"array","items":{"type":"string"}}},
                "required":["targets"]
            }),
        ),
        ("run_code", "Run a program", json!({"type":"object"})),
        ("task", "Manage tasks", json!({"type":"object"})),
    ]
    .into_iter()
    .map(|(name, description, schema)| {
        pl_model::completion::tool_definition_to_spec(
            &pl_agent_tool::ToolDefinition::json(name, description, schema).unwrap(),
            pl_model::completion::ToolCallPolicy::DirectOnly,
        )
    })
    .collect();
    let reply = runtime
        .complete(
            CompletionRequest::builder()
                .messages(vec![user("use the selected tool")])
                .tools(tools)
                .build(),
            ModelInvocationContext::new(Default::default()),
        )
        .await
        .unwrap();
    assert_eq!(reply.tool_calls.len(), 1);
    assert_eq!(reply.tool_calls[0].call_id, "call-w");
    assert_eq!(reply.tool_calls[0].name, tool);
    assert_eq!(
        reply.tool_calls[0].history_record().arguments,
        json!(repaired)
    );
    assert_eq!(fixture.finish().await.unwrap()[0].path, "/v1/responses");
}

#[tokio::test]
async fn apply_patch_freeform_declares_custom_grammar_for_native_responses() {
    use pl_model::runtime::{ThreadModel, model_response_receipt};
    use pl_model_types::{
        context::{ContextRecord, ContextSnapshot},
        model::{ModelRequest, ModelToolDeclaration, ToolCallMode},
    };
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
    let mut session = ModelFactory::new(ThreadModel::new(runtime, None))
        .open_session()
        .await
        .unwrap();
    let prepared = session
        .prepare(ModelRequest {
            cache_scope_id: pl_model_types::model::CacheScopeId::for_thread("patch-thread"),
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
                presentation_contract: Some(pl_model_types::model::ToolPresentationContract::new(
                    "builtin.apply_patch@1",
                )),
                tool_id: "patch-executor".into(),
                definition: apply_patch_definition(),
                allow_programmatic: false,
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
        Some(pl_model_types::model::ToolPresentationContract::new(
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
            *payload = pl_model_types::context::OpaquePayload::new(
                payload.format(),
                payload.version(),
                frame.to_string(),
            )
            .unwrap();
        }
    }
    assert!(model_response_receipt(&legacy_output).unwrap().is_some());
    legacy_output.tool_calls[0].presentation_contract =
        Some(pl_model_types::model::ToolPresentationContract::generic());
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
            ModelInvocationContext::new(Default::default()),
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
    assert_eq!(
        patch["description"],
        "Apply one patch to create, update, move or delete files."
    );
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
            ModelInvocationContext::new(Default::default()),
        )
        .await
        .unwrap();
    let records = fixture.finish().await.unwrap();
    let patch = &records[0].body["tools"][0];
    assert_eq!(patch["name"], "apply_patch");
    assert_eq!(patch["type"], "function");
    assert_eq!(
        patch["description"],
        "Apply one patch to create, update, move or delete files."
    );
    assert_eq!(patch["parameters"]["required"], json!(["input"]));
    assert_eq!(patch["parameters"]["properties"]["input"]["type"], "string");
    assert!(
        patch["parameters"]["properties"]["input"]["description"]
            .as_str()
            .unwrap()
            .contains("*** Domain: <domain>")
    );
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
                ModelInvocationContext::new(Default::default()),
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
            ModelInvocationContext::new(Default::default())
                .with_prompt_cache_scope(PromptCacheScope::conversation(pl_model::runtime::CacheScopeId::for_thread("xai-session"))),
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
    use pl_model::{
        model::{
            MediaRepresentation, MediaWireFormat, ModelInputCapability, ModelInputSource,
            ModelMediaInputProfile, ModelModality,
        },
        runtime::{ThreadModel, attachment_content, model_response_receipt},
    };
    use pl_model_types::{
        context::{
            ContextRecord, ContextSnapshot, ResourceAccess, ResourceReadError, ResourceReader,
            ResourceReference,
        },
        model::{ModelRequest, ModelToolDeclaration, ToolCallMode},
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
        ResourceReference::new("lookup-image".into(), png.len() as u64, "image/png".into())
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
        let mut session = ModelFactory::new(ThreadModel::new(runtime, None))
            .open_session()
            .await
            .unwrap();
        let definition = pl_agent_tool::ToolDefinition::json(
            "lookup",
            "lookup",
            json!({"type":"object","properties":{"q":{"type":"integer"}},"required":["q"]}),
        )
        .unwrap();
        let tools: Arc<[ModelToolDeclaration]> = vec![ModelToolDeclaration {
            tool_id: "lookup-executor".into(),
            definition,
            allow_programmatic: false,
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
                    cache_scope_id: pl_model_types::model::CacheScopeId::for_thread(
                        "identity-thread",
                    ),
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
            assert_eq!(payload.version(), 8);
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
                        *payload = pl_model_types::context::OpaquePayload::new(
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
                    *payload = pl_model_types::context::OpaquePayload::new(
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
                    cache_scope_id: pl_model_types::model::CacheScopeId::for_thread(
                        "identity-thread",
                    ),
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
            ModelInvocationContext::new(Default::default()),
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
            ModelInvocationContext::new(Default::default()),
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
            ModelInvocationContext::new(Default::default()),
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
            ModelInvocationContext::new(Default::default()),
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
    let invocation =
        ModelInvocationContext::new(Default::default()).with_cancellation(Some(token.clone()));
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
            ModelInvocationContext::new(ModelSession::default()),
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
        progress.observation().recovery.as_ref().unwrap().phase,
        pl_model_types::model::ModelRecoveryPhase::Failed
    );
    let retained = &progress.observation().failed[0].parts;
    assert_eq!(retained.len(), 150);
    for (index, part) in retained.iter().enumerate() {
        let pl_model_types::model::ObservedPartIdentity::Provider(identity) = part.identity()
        else {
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
                ModelInvocationContext::new(Default::default()),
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
                ModelInvocationContext::new(Default::default())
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
            ModelInvocationContext::new(Default::default()),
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
            ModelInvocationContext::new(Default::default()),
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
            ModelInvocationContext::new(Default::default()),
        )
        .await
        .unwrap();
    assert_eq!(result.content.as_deref(), Some("code"));
    let records = fixture.finish().await.unwrap();
    assert_eq!(records[0].body["reasoning"]["effort"], "high");
    assert!(records[0].body.get("thinking").is_none());
}

#[tokio::test]
async fn openai_image_is_replayable_and_records_cache_usage_without_write_price() {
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
            ModelInvocationContext::new(Default::default()).with_prompt_cache_scope(
                PromptCacheScope::conversation(pl_model::runtime::CacheScopeId::for_thread(
                    "stable-key",
                )),
            ),
        )
        .await
        .unwrap();
    assert_eq!(result.content.as_deref(), Some("a pixel"));
    assert_eq!(result.accounting.usage.cache_read_tokens, Some(2));
    assert_eq!(result.accounting.usage.cache_write_tokens, Some(3));
    assert_eq!(
        result.accounting.costs.standard.value,
        CostValue::Unknown {
            reason: CostUnknownReason::MissingPrice
        }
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
                ModelInvocationContext::new(Default::default()),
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
            ModelInvocationContext::new(session.clone()),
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
        .as_ref()
        .unwrap();
    assert_eq!(
        recovery.phase,
        pl_model_types::model::ModelRecoveryPhase::Exhausted
    );
    assert_eq!(recovery.retry, 5);
    let next = runtime
        .complete(
            image_request("next", bytes),
            ModelInvocationContext::new(session.clone()),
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
            ModelInvocationContext::new(Default::default()).with_prompt_cache_scope(
                PromptCacheScope::conversation(pl_model::runtime::CacheScopeId::for_thread(
                    "compact-thread",
                )),
            ),
        )
        .await
        .unwrap();
    let compacted = runtime
        .compaction()
        .unwrap()
        .checkpoint(
            prefix,
            ModelInvocationContext::new(Default::default()).with_prompt_cache_scope(
                PromptCacheScope::conversation(pl_model::runtime::CacheScopeId::for_thread(
                    "compact-thread",
                )),
            ),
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
async fn enabled_policy_emits_native_request_when_service_has_no_default_declaration() {
    use pl_model::config::{
        AccountConfig, AccountId, AgentModelConfig, AgentRoleId, ModelRouteConfig,
        RemoteCompactionPolicy, ResolvedCompactionMode,
    };

    let fixture = FixtureServer::start(vec![Step::prompt(
        Protocol::ResponsesHttp,
        "enabled-native",
        0,
        Reply::Sse(vec![
            json!({"type":"response.output_item.done","item":{"type":"compaction","encrypted_content":"enabled-checkpoint"}}),
            json!({"type":"response.completed","response":{"id":"enabled","usage":{"input_tokens":11,"output_tokens":2}}}),
        ]),
    )])
    .await
    .unwrap();
    let mut info = ModelDefinition::compatible("enabled-model");
    info.extra
        .binding
        .set_transport(ModelTransportProfile::responses_http());
    let account = AccountConfig::from_explicit_models(
        pl_model::protocol::providers::openai::compatible_endpoint("fixture", fixture.base_url()),
        vec![info],
    );
    assert!(!account.service_capabilities().unwrap().remote_compaction);
    let account_id = AccountId::new("fixture").unwrap();
    let mut account = account;
    account.remote_compaction_policy = RemoteCompactionPolicy::Enabled;
    let config = AgentModelConfig {
        accounts: [(account_id.clone(), account)].into_iter().collect(),
        routes: Default::default(),
    };
    let route = config
        .resolve_route(
            AgentRoleId::new("main").unwrap(),
            &ModelRouteConfig {
                account_id,
                model_id: "enabled-model".into(),
                effort: None,
            },
        )
        .unwrap();
    assert_eq!(
        route.compaction_mode,
        ResolvedCompactionMode::NativeRemoteV2
    );
    assert!(!route.endpoint.service_capabilities.remote_compaction);
    let runtime = pl_model::runtime::from_route(&route).unwrap();
    let result = runtime
        .compaction()
        .expect("enabled account policy admits native Responses compaction")
        .checkpoint(
            CompletionRequest::builder()
                .messages(vec![user("enabled-native")])
                .build(),
            ModelInvocationContext::new(Default::default()),
        )
        .await
        .unwrap();
    assert!(
        matches!(result.item, ModelContextItem::Compaction { encrypted_content } if encrypted_content == "enabled-checkpoint")
    );
    assert_eq!(result.accounting.usage.input_tokens, Some(11));
    let requests = fixture.finish().await.unwrap();
    assert_eq!(requests.len(), 1);
    assert_eq!(
        requests[0].body["input"]
            .as_array()
            .unwrap()
            .last()
            .unwrap()["type"],
        "compaction_trigger"
    );
}

#[tokio::test]
async fn disabled_policy_uses_text_summary_even_when_service_declares_native_support() {
    use pl_model::config::{
        AccountConfig, AccountId, AgentModelConfig, AgentRoleId, ModelRouteConfig,
        RemoteCompactionPolicy, ResolvedCompactionMode,
    };
    use pl_model::runtime::{ThreadCompactionOptions, ThreadCompactionStrategy, ThreadModel};
    use pl_model_types::{
        context::{ContextRecord, ContextSnapshot},
        model::{ModelRequest, ToolCallMode},
    };

    let fixture = FixtureServer::start(vec![Step::prompt(
        Protocol::ResponsesHttp,
        "请根据以上完整上下文生成压缩摘要。",
        0,
        Reply::Sse(responses_text(
            "text summary result",
            "summary-1",
            "disabled-model",
        )),
    )])
    .await
    .unwrap();
    let info = model("disabled-model", ModelTransportProfile::responses_http());
    let mut endpoint =
        pl_model::protocol::providers::openai::compatible_endpoint("fixture", fixture.base_url());
    endpoint.service_capabilities.remote_compaction = true;
    let mut account = AccountConfig::from_explicit_models(endpoint, vec![info]);
    account.remote_compaction_policy = RemoteCompactionPolicy::Disabled;
    let account_id = AccountId::new("fixture").unwrap();
    let config = AgentModelConfig {
        accounts: [(account_id.clone(), account)].into_iter().collect(),
        routes: Default::default(),
    };
    let route = config
        .resolve_route(
            AgentRoleId::new("main").unwrap(),
            &ModelRouteConfig {
                account_id,
                model_id: "disabled-model".into(),
                effort: None,
            },
        )
        .unwrap();
    assert_eq!(route.compaction_mode, ResolvedCompactionMode::TextSummary);
    assert!(route.endpoint.service_capabilities.remote_compaction);
    let model = ThreadModel::new(pl_model::runtime::from_route(&route).unwrap(), None);
    let result = model
        .compact(
            ModelRequest {
                cache_scope_id: pl_model_types::model::CacheScopeId::for_thread("disabled-thread"),
                thread_id: "disabled-thread".into(),
                turn_id: "disabled-turn".into(),
                attempt_id: "disabled-attempt".into(),
                context: ContextSnapshot {
                    revision: 3,
                    records: vec![ContextRecord {
                        tool_data: Default::default(),
                        id: "user-record".into(),
                        turn_id: Some("disabled-turn".into()),
                        source: ContextSource::User,
                        content: vec![ContextContent::Text {
                            text: "disabled-text retain me".into(),
                        }],
                        tool_calls: vec![],
                    }]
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
            },
            ThreadCompactionOptions {
                strategy: ThreadCompactionStrategy::PreferNative,
                instructions: "summarize faithfully".into(),
                requirement: "请根据以上完整上下文生成压缩摘要。".into(),
                summary_prefix: "Summary".into(),
                max_output_tokens: None,
            },
        )
        .await
        .unwrap();
    assert_eq!(result.implementation, ThreadCompactionStrategy::TextSummary);
    assert!(result.replacement.records.iter().any(|record| {
        record.content.iter().any(|content| match content {
            ContextContent::Text { text } => text.contains("text summary result"),
            _ => false,
        })
    }));
    let requests = fixture.finish().await.unwrap();
    assert_eq!(requests.len(), 1);
    assert!(!requests[0].body.to_string().contains("compaction_trigger"));
}

#[tokio::test]
async fn codex_oauth_auto_native_checkpoint_replays_after_policy_is_disabled() {
    use pl_model::config::{
        AccountAuthenticationMethod, AccountId, AgentModelConfig, AgentRoleId, ModelRouteConfig,
        RemoteCompactionPolicy,
    };
    use pl_model::runtime::{ThreadCompactionOptions, ThreadCompactionStrategy, ThreadModel};
    use pl_model_types::{
        context::{ContextRecord, ContextSnapshot},
        model::{ModelRequest, ModelToolDeclaration, ToolCallMode},
    };

    // Use only the registered Codex identity metadata. No session, token, or account service is
    // opened; the real Codex resource is validated before the route is redirected to localhost.
    let codex_identity = serde_json::from_value(json!({
        "issuer":"https://auth.openai.com",
        "subject":"fixture-subject",
        "clientId":pl_model_auth::chatgpt::CODEX_CLIENT_ID,
        "email":null,
        "planUsageEnabled":true,
        "codex":{"accountId":"fixture-workspace","planType":null}
    }))
    .unwrap();
    let mut account = builtin_account_catalog()
        .unwrap()
        .templates
        .into_iter()
        .find(|template| template.id.as_str() == "openai")
        .unwrap()
        .account;
    account.authentication = AccountAuthenticationMethod::ChatGpt;
    account.chatgpt_account = Some(codex_identity);
    account.base_url = pl_model_auth::chatgpt::CODEX_RESOURCE.into();
    account.remote_compaction_policy = RemoteCompactionPolicy::Auto;
    let selected_model = account
        .effective_catalog(None)
        .unwrap()
        .into_iter()
        .find(|entry| {
            entry.model.extra.binding.transport.protocol == pl_model::protocol::WireApi::Responses
                && entry.model.extra.capabilities.tools.function_calling
        })
        .expect("Codex catalog has a function-capable Responses model")
        .model;
    let model_id = selected_model.base.slug.clone();
    let fixture = FixtureServer::start(vec![
        Step::prompt(
            Protocol::ResponsesHttp,
            "codex-fixture-task",
            0,
            Reply::Sse(vec![
                json!({"type":"response.created","response":{"id":"codex-normal","model":model_id}}),
                json!({"type":"response.output_item.added","item":{"id":"codex-lookup-item","type":"function_call","name":"lookup"}}),
                json!({"type":"response.function_call_arguments.delta","item_id":"codex-lookup-item","call_id":"codex-provider-call","delta":"{\"query\":\"fixture\"}"}),
                json!({"type":"response.output_item.done","item":{"id":"codex-lookup-item","call_id":"codex-provider-call","type":"function_call","name":"lookup","arguments":"{\"query\":\"fixture\"}"}}),
                json!({"type":"response.completed","response":{"id":"codex-normal","model":model_id,"usage":{"input_tokens":8,"output_tokens":2}}}),
            ]),
        ),
        Step::prompt(
            Protocol::ResponsesHttp,
            "codex-fixture-task",
            1,
            Reply::Sse(vec![
                json!({"type":"response.output_item.done","item":{"type":"compaction","encrypted_content":"codex-opaque-checkpoint"}}),
                json!({"type":"response.completed","response":{"id":"codex-native","usage":{"input_tokens":19,"output_tokens":3}}}),
            ]),
        ),
        Step::prompt(
            Protocol::ResponsesHttp,
            "codex-fixture-task",
            2,
            Reply::Sse(responses_text(
                "continued from checkpoint",
                "codex-replay",
                &model_id,
            )),
        ),
    ])
    .await
    .unwrap();

    let account_id = AccountId::new("codex-fixture").unwrap();
    let role = AgentRoleId::new("main").unwrap();
    let route_config = ModelRouteConfig {
        account_id: account_id.clone(),
        model_id: model_id.clone(),
        effort: None,
    };
    let resolve = |account| {
        let config = AgentModelConfig {
            accounts: [(account_id.clone(), account)].into_iter().collect(),
            routes: Default::default(),
        };
        let mut route = config.resolve_route(role.clone(), &route_config).unwrap();
        route.endpoint.base_url = fixture.base_url();
        route
    };

    let auto_route = resolve(account.clone());
    assert_eq!(
        auto_route.remote_compaction_policy,
        RemoteCompactionPolicy::Auto
    );
    assert_eq!(
        auto_route.compaction_mode,
        pl_model::config::ResolvedCompactionMode::NativeRemoteV2
    );
    assert!(auto_route.endpoint.service_capabilities.remote_compaction);
    let auto_model = ThreadModel::new(pl_model::runtime::from_route(&auto_route).unwrap(), None);
    let auto_identity = auto_model.route_identity();

    let records = vec![ContextRecord {
        tool_data: Default::default(),
        id: "codex-user-task".into(),
        turn_id: Some("codex-turn".into()),
        source: ContextSource::User,
        content: vec![ContextContent::Text {
            text: "codex-fixture-task".into(),
        }],
        tool_calls: vec![],
    }];
    let make_request = |revision, records: Vec<ContextRecord>, attempt: &str| {
        ModelRequest {
        cache_scope_id: pl_model_types::model::CacheScopeId::for_thread("codex-thread"),
        thread_id: "codex-thread".into(),
        turn_id: "codex-turn".into(),
        attempt_id: attempt.into(),
        context: ContextSnapshot {
            revision,
            records: records.into(),
        },
        tools: vec![ModelToolDeclaration {
            tool_id: "lookup".into(),
            definition: pl_agent_tool::ToolDefinition::json(
                "lookup",
                "Look up fixture data",
                json!({"type":"object","properties":{"query":{"type":"string"}},"required":["query"]}),
            )
            .unwrap(),
            allow_programmatic: false,
            presentation_contract: None,
        }]
        .into(),
        tool_call_mode: ToolCallMode::Parallel,
        solo_tool_ids: Default::default(),
        committed_private_context: None,
        resources: None,
        cancellation: Default::default(),
        progress: None,
        members: None,
    }
    };

    let mut auto_session = ModelFactory::new(auto_model.clone())
        .open_session()
        .await
        .unwrap();
    let normal_output = auto_session
        .prepare(make_request(1, records.clone(), "codex-normal-attempt"))
        .await
        .unwrap()
        .execute()
        .await
        .unwrap();
    auto_session.close().await.unwrap();
    let (call_id, tool_id) = normal_output
        .tool_calls
        .first()
        .map(|call| (call.call_id.clone(), call.tool_id.clone()))
        .expect("fixture response contains a local lookup call");
    assert_eq!(tool_id, "lookup");
    let mut records = records;
    records.push(ContextRecord {
        tool_data: Default::default(),
        id: "codex-normal-attempt:output".into(),
        turn_id: Some("codex-turn".into()),
        source: ContextSource::Assistant,
        content: normal_output.content,
        tool_calls: normal_output.tool_calls,
    });
    records.push(ContextRecord {
        tool_data: Default::default(),
        id: "codex-tool-result".into(),
        turn_id: Some("codex-turn".into()),
        source: ContextSource::ToolResult { call_id, tool_id },
        content: vec![ContextContent::Text {
            text: "tool-result-fixture".into(),
        }],
        tool_calls: vec![],
    });
    let compacted = auto_model
        .compact(
            make_request(1, records, "codex-compaction-attempt"),
            ThreadCompactionOptions {
                strategy: ThreadCompactionStrategy::PreferNative,
                instructions: "preserve the task".into(),
                requirement: "Summarize the complete context.".into(),
                summary_prefix: "Summary".into(),
                max_output_tokens: None,
            },
        )
        .await
        .unwrap();
    assert_eq!(
        compacted.implementation,
        ThreadCompactionStrategy::PreferNative
    );
    assert!(compacted.replacement.records.iter().any(|record| {
        record.content.iter().any(|content| {
            matches!(
                content,
                ContextContent::Opaque { payload }
                    if payload.format() == "pl.model.compaction"
                        && payload.content().contains("codex-opaque-checkpoint")
            )
        })
    }));

    account.remote_compaction_policy = RemoteCompactionPolicy::Disabled;
    let disabled_route = resolve(account);
    assert_eq!(
        disabled_route.compaction_mode,
        pl_model::config::ResolvedCompactionMode::TextSummary
    );
    let disabled_model = ThreadModel::new(
        pl_model::runtime::from_route(&disabled_route).unwrap(),
        None,
    );
    assert_eq!(disabled_model.route_identity(), auto_identity);
    let mut disabled_session = ModelFactory::new(disabled_model)
        .open_session()
        .await
        .unwrap();
    disabled_session
        .prepare(make_request(
            compacted.replacement.expected_revision + 1,
            compacted.replacement.records.to_vec(),
            "codex-replay-attempt",
        ))
        .await
        .unwrap()
        .execute()
        .await
        .unwrap();
    disabled_session.close().await.unwrap();

    let requests = fixture.finish().await.unwrap();
    assert_eq!(requests.len(), 3);
    for request in &requests[1..] {
        let input = request.body["input"].as_array().unwrap();
        assert!(input.iter().any(|item| item["type"] == "function_call"));
        assert!(input.iter().any(|item| {
            item["type"] == "function_call_output"
                && item["output"][0]["text"] == "tool-result-fixture"
        }));
    }
    assert!(
        requests[0].body["tools"]
            .as_array()
            .unwrap()
            .iter()
            .any(|tool| tool["name"] == "lookup")
    );
    assert!(
        requests[0].body["input"]
            .as_array()
            .unwrap()
            .iter()
            .all(|item| item["type"] != "compaction_trigger")
    );
    assert!(
        requests[1].body["input"]
            .as_array()
            .unwrap()
            .iter()
            .any(|item| item["type"] == "compaction_trigger")
    );
    assert!(
        requests[2].body["input"]
            .as_array()
            .unwrap()
            .iter()
            .any(|item| item["type"] == "compaction")
    );
    assert!(
        requests[2].body["input"]
            .as_array()
            .unwrap()
            .iter()
            .all(|item| item["type"] != "compaction_trigger")
    );
    assert!(
        requests[2]
            .body
            .to_string()
            .contains("codex-opaque-checkpoint")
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
            ModelInvocationContext::new(Default::default()),
        )
        .await
        .unwrap_err();
    assert_eq!(failure.accounting.usage.input_tokens, Some(31));
    assert!(failure.to_string().contains("empty checkpoint"));
    fixture.finish().await.unwrap();
}

#[tokio::test]
async fn native_checkpoint_replay_requires_exact_origin_even_with_explicit_model_family() {
    use pl_model::runtime::{
        ThreadCompactionOptions, ThreadCompactionStrategy, ThreadModel, migrate_legacy_compaction,
    };
    use pl_model_types::{
        context::{ContextRecord, ContextSnapshot, OpaquePayload},
        model::{ModelRequest, ToolCallMode},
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
    );
    let result = source
        .compact(
            ModelRequest {
                cache_scope_id: pl_model_types::model::CacheScopeId::for_thread("origin-thread"),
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
    assert_eq!(payload.version(), 5);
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
    let mut migrated = legacy_context.records[0].clone();
    let ContextContent::Opaque { payload } = &mut migrated.content[0] else {
        panic!("legacy native payload")
    };
    *payload = pl_model::runtime::migration::migrate_payload(payload)
        .unwrap()
        .unwrap();
    legacy_context.records = [migrated].into();
    // Explicit migration produces the only format accepted by normal request preparation.
    let before = legacy_context.records[0].content.clone();
    source.validate_context_origin(&legacy_context).unwrap();
    assert_eq!(legacy_context.records[0].content, before);
    // The prepare path (not only validate) consumes the upgraded checkpoint.
    source
        .estimate_input(
            &ModelRequest {
                cache_scope_id: pl_model_types::model::CacheScopeId::for_thread("origin-thread"),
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
                payload: OpaquePayload::new("pl.model.compaction", 6, written_bytes)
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
    assert!(explicit.validate_context_origin(&context).is_err());
    // No family declaration can grant access to another model's checkpoint.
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
    assert!(explicit.validate_context_origin(&legacy_context).is_err());
    source.validate_context_origin(&mismatched_context).unwrap();
    let mut duplicate = context.clone();
    duplicate.records.push(ContextRecord {
        id: "second-native".into(),
        ..context.records[0].clone()
    });
    assert!(source.validate_context_origin(&duplicate).is_err());
    let mut old = context.clone();
    let mut records = old.records.to_vec();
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
    assert_eq!(payload.version(), 5);
    let upgraded: Value = serde_json::from_str(payload.content()).unwrap();
    assert_eq!(
        upgraded["item"]["encryptedContent"],
        "origin-bound-material"
    );
    old.records = records.into();
    source.validate_context_origin(&old).unwrap();
    fixture.finish().await.unwrap();
}

#[tokio::test]
async fn instruction_snapshot_revision_and_hash_are_validated_before_admission() {
    use pl_model::runtime::ThreadModel;
    use pl_model_types::{
        context::{ContextRecord, ContextSnapshot},
        model::{ModelRequest, ToolCallMode},
    };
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
    let hash = pl_model_types::context::content_hash(b"current authority");
    let request = |records: Vec<ContextRecord>| ModelRequest {
        cache_scope_id: pl_model_types::model::CacheScopeId::for_thread("snapshot-thread"),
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
    use pl_model::protocol::HistoryInstructionRole;
    use pl_model::runtime::ThreadModel;
    use pl_model_types::{
        context::{ContextRecord, ContextSnapshot},
        model::{ModelRequest, ToolCallMode},
    };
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
    let factory = ModelFactory::new(ThreadModel::new(
        pl_model::runtime::new_with_account_id("fixture", endpoint, info).unwrap(),
        None,
    ));
    let mut session = factory.open_session().await.unwrap();
    let initial = "initial authority";
    let updated = "new complete authority";
    let call = session
        .prepare(ModelRequest {
            cache_scope_id: pl_model_types::model::CacheScopeId::for_thread("snapshot-thread"),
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
                            content_hash: pl_model_types::context::content_hash(updated.as_bytes()),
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
    use pl_model::runtime::ThreadModel;
    use pl_model_types::{
        context::{ContextRecord, ContextSnapshot},
        model::{ModelRequest, ToolCallMode},
    };
    let fixture = FixtureServer::start(vec![Step::prompt(
        Protocol::ResponsesHttp,
        "probe",
        0,
        Reply::Sse(responses_text("done", "answer", "deepseek-flash")),
    )])
    .await
    .unwrap();
    let factory = ModelFactory::new(ThreadModel::new(
        pl_model::runtime::new_with_account_id(
            "fixture",
            pl_model::protocol::providers::deepseek::endpoint(Some(fixture.base_url())),
            bundled("deepseek-flash"),
        )
        .unwrap(),
        None,
    ));
    let mut session = factory.open_session().await.unwrap();
    let updated = "new complete authority";
    let call = session
        .prepare(ModelRequest {
            cache_scope_id: pl_model_types::model::CacheScopeId::for_thread("deepseek-thread"),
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
                            content_hash: pl_model_types::context::content_hash(updated.as_bytes()),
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
    assert!(
        records[0].body.get("prompt_cache_key").is_none(),
        "DeepSeek uses implicit prefix caching even with a conversation scope"
    );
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
                ModelInvocationContext::new(Default::default()),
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
                ModelInvocationContext::new(Default::default()),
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
                ModelInvocationContext::new(Default::default()),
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
                ModelInvocationContext::new(Default::default()),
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
                ModelInvocationContext::new(Default::default()),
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
    use pl_model::runtime::PromptPrefixChangedReason;
    use pl_model::runtime::{ThreadModel, model_request_receipt};
    use pl_model_types::context::{ContextRecord, ContextSnapshot};
    use pl_model_types::model::{ModelRequest, ToolCallMode};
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
    let endpoint =
        pl_model::protocol::providers::openai::compatible_endpoint("cache", fixture.base_url());
    let factory = ModelFactory::new(ThreadModel::new(
        pl_model::runtime::new_with_account_id(
            "fixture",
            endpoint,
            model("cache-model", ModelTransportProfile::responses_http()),
        )
        .unwrap(),
        None,
    ));
    let mut session = factory.open_session().await.unwrap();
    let mut prompts = Vec::new();
    for index in 0..2 {
        let call = session
            .prepare(ModelRequest {
                cache_scope_id: pl_model_types::model::CacheScopeId::for_thread("stable-thread"),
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

#[derive(Debug)]
struct StreamingPdf {
    bytes: Arc<[u8]>,
    opens: Arc<std::sync::atomic::AtomicUsize>,
    start_reading: Option<Arc<tokio::sync::Notify>>,
}

impl pl_model_types::context::ResourceReader for StreamingPdf {
    async fn read(
        &self,
        _: pl_model_types::context::ResourceReference,
        _: tokio_util::sync::CancellationToken,
    ) -> Result<Arc<[u8]>, pl_model_types::context::ResourceReadError> {
        panic!("file delivery must use the stream lease")
    }

    async fn open_stream(
        &self,
        reference: pl_model_types::context::ResourceReference,
        _: tokio_util::sync::CancellationToken,
    ) -> Result<pl_model_types::context::VerifiedSource, pl_model_types::context::ResourceReadError>
    {
        self.opens.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        if self.bytes.len() as u64 != reference.byte_len() {
            return Err(pl_model_types::context::ResourceError::LengthMismatch.into());
        }
        let reader = StreamingPdfReader {
            data: std::io::Cursor::new(self.bytes.clone()),
            ready: self
                .start_reading
                .clone()
                .map(|ready| Box::pin(ready.notified_owned())),
        };
        Ok(pl_model_types::context::VerifiedSource::from_verified_reader(reference, reader))
    }
}

struct StreamingPdfReader {
    data: std::io::Cursor<Arc<[u8]>>,
    ready: Option<std::pin::Pin<Box<tokio::sync::futures::OwnedNotified>>>,
}

impl tokio::io::AsyncRead for StreamingPdfReader {
    fn poll_read(
        mut self: std::pin::Pin<&mut Self>,
        cx: &mut std::task::Context<'_>,
        buf: &mut tokio::io::ReadBuf<'_>,
    ) -> std::task::Poll<std::io::Result<()>> {
        if let Some(ready) = &mut self.ready {
            std::task::ready!(ready.as_mut().poll(cx));
            self.ready = None;
        }
        std::pin::Pin::new(&mut self.data).poll_read(cx, buf)
    }
}

#[tokio::test]
async fn deepseek_streams_selected_upload_and_only_inlines_after_confirmed_unavailability() {
    use std::sync::atomic::{AtomicUsize, Ordering};
    let bytes: Arc<[u8]> = Arc::from(b"%PDF-1.4\nstream fixture".as_slice());
    for (status, inline) in [(200, false), (404, true), (503, false)] {
        let upload = json!({
            "purpose":"text_recognition", "expires_after[anchor]":"created_at", "expires_after[seconds]":"86400",
            "file":{"filename":"stream.pdf","mime_type":"application/pdf","sha256":hex::encode(Sha256::digest(&bytes)),"purpose_precedes_file":true}
        });
        let reply = if status == 200 {
            Reply::Json(json!({"id":"streamed-file"}))
        } else {
            Reply::HttpError {
                status,
                code: "fixture_error".into(),
                message: "fixture upload outcome".into(),
            }
        };
        let mut steps = vec![Step::exact(Protocol::Files, upload, reply)];
        if status != 503 {
            steps.push(Step::prompt(
                Protocol::ResponsesHttp,
                "inspect stream",
                1,
                Reply::Sse(responses_text("ok", "stream", "deepseek-flash")),
            ));
        }
        let fixture = FixtureServer::start(steps).await.unwrap();
        let mut proxy = tokio::task::JoinSet::new();
        let mut base_url = reqwest::Url::parse(&fixture.base_url()).unwrap();
        let start_reading = if status == 200 {
            // The source becomes readable only as the Files request connects. Eager buffering
            // or Base64 encoding before sending it would block.
            let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
            let upstream = base_url.socket_addrs(|| None).unwrap()[0];
            base_url
                .set_port(Some(listener.local_addr().unwrap().port()))
                .unwrap();
            let gate = Arc::new(tokio::sync::Notify::new());
            let ready = gate.clone();
            proxy.spawn(async move {
                let mut connections = tokio::task::JoinSet::new();
                loop {
                    let (mut incoming, _) = listener.accept().await.unwrap();
                    ready.notify_one();
                    connections.spawn(async move {
                        let mut outgoing = tokio::net::TcpStream::connect(upstream).await.unwrap();
                        tokio::io::copy_bidirectional(&mut incoming, &mut outgoing).await
                    });
                }
            });
            Some(gate)
        } else {
            None
        };
        let mut endpoint =
            pl_model::protocol::providers::deepseek::endpoint(Some(base_url.to_string()));
        endpoint.service_capabilities.files =
            pl_model_openai_deepseek::upload::FILE_UPLOAD.id.clone();
        let runtime =
            pl_model::runtime::new_with_account_id("fixture", endpoint, bundled("deepseek-flash"))
                .unwrap();
        let opens = Arc::new(AtomicUsize::new(0));
        let mut request = attachment_request(
            "inspect stream",
            Vec::new(),
            AttachmentModality::File,
            "stream.pdf",
            "application/pdf",
        );
        let reference = pl_model_types::context::ResourceReference::new(
            "pdf-fixture".into(),
            bytes.len() as u64,
            "application/pdf".into(),
        )
        .unwrap();
        request.attachments[0].source = AttachmentSource::Resource {
            reference,
            access: pl_model_types::context::ResourceAccess::new(StreamingPdf {
                bytes: bytes.clone(),
                opens: opens.clone(),
                start_reading,
            }),
        };
        let result = tokio::time::timeout(
            std::time::Duration::from_secs(15),
            runtime.complete(request, ModelInvocationContext::new(Default::default())),
        )
        .await
        .expect("file bytes must be streamed by Files before inference");
        let records = fixture.finish().await.unwrap();
        proxy.shutdown().await;
        assert_eq!(opens.load(Ordering::SeqCst), if inline { 2 } else { 1 });
        if status == 503 {
            assert_eq!(
                result
                    .unwrap_err()
                    .source
                    .provider_failure_ref()
                    .unwrap()
                    .http_status,
                Some(503)
            );
            assert_eq!(records.len(), 1);
        } else {
            assert!(result.is_ok(), "{:?}", result.err());
            let part = &records[1].body["input"][0]["content"][1];
            if inline {
                assert_eq!(
                    part["file_data"],
                    "data:application/pdf;base64,JVBERi0xLjQKc3RyZWFtIGZpeHR1cmU="
                );
            } else {
                assert_eq!(
                    part,
                    &json!({"type":"input_file", "file_id":"streamed-file"})
                );
            }
        }
    }
}

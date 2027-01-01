//! Exercise the actual Thread receipt, projection, estimate, summary and outbound HTTP paths.
use super::model;
use pl_model::{
    completion::AttachmentModality,
    model::{ModelTransportProfile, ReasoningInterleaved, reasoning_fields},
    protocol::{HistoryInstructionRole, providers::openai},
    runtime::{
        ThreadCompactionOptions, ThreadCompactionStrategy, ThreadModel, attachment_content,
        location_attachment_content, new_with_account_id,
    },
};
use pl_model_types::{
    context::{
        ContextContent, ContextRecord, ContextSnapshot, ContextSource, OpaquePayload,
        ResourceReference, content_hash,
    },
    model::{
        CacheScopeId, ModelFactory, ModelRequest, ModelStepOutput, ModelToolDeclaration,
        ToolCallMode,
    },
};
use pl_provider_fixture::protocol::chat;
use pl_provider_fixture::protocol::responses as response_wire;
use pl_provider_fixture::{FixtureServer, Protocol, Reply, Step, responses_text};
use serde_json::json;

fn text(value: &str) -> ContextContent {
    ContextContent::Text { text: value.into() }
}

fn user(id: &str) -> ContextRecord {
    ContextRecord {
        id: id.into(),
        turn_id: Some("turn".into()),
        source: ContextSource::User,
        content: vec![text(id)],
        tool_calls: vec![],
        tool_data: Default::default(),
    }
}

fn request() -> ModelRequest {
    let mut request = ModelRequest {
        cache_scope_id: CacheScopeId::for_thread("projection"),
        thread_id: "projection".into(),
        turn_id: "turn".into(),
        attempt_id: "first".into(),
        context: Default::default(),
        tools: [
            pl_agent_tool::ToolDefinition::json(
                "lookup",
                "lookup",
                json!({"type":"object","properties":{"q":{"type":"integer"}}}),
            )
            .unwrap(),
            pl_agent_tool::ToolDefinition::text("edit", "edit text").unwrap(),
        ]
        .map(|definition| ModelToolDeclaration {
            tool_id: definition.name().to_owned(),
            definition,
            allow_programmatic: false,
            presentation_contract: None,
        })
        .into(),
        tool_call_mode: ToolCallMode::Parallel,
        solo_tool_ids: Default::default(),
        committed_private_context: None,
        resources: None,
        cancellation: Default::default(),
        stream: None,
    };
    request.context.records.push(user("start"));
    request
}

async fn run(model: &ThreadModel, request: &ModelRequest, attempt: &str) -> ContextRecord {
    let mut session = ModelFactory::new(model.clone())
        .open_session()
        .await
        .unwrap();
    let ModelStepOutput {
        content,
        tool_calls,
        ..
    } = session
        .prepare(ModelRequest {
            attempt_id: attempt.into(),
            ..request.clone()
        })
        .await
        .unwrap()
        .execute()
        .await
        .unwrap();
    session.close().await.unwrap();
    assert!(tool_calls.iter().all(|call| call.rejection.is_none()));
    ContextRecord {
        id: format!("{attempt}:output"),
        turn_id: Some("turn".into()),
        source: ContextSource::Assistant,
        content,
        tool_calls,
        tool_data: Default::default(),
    }
}

fn source_reply() -> Reply {
    let output = [
        json!({"type":"reasoning","id":"rs_source","encrypted_content":"private-state",
         "summary":[{"type":"summary_text","text":"private-summary"}]}),
        json!({"type":"message","role":"assistant","id":"msg_source","phase":"commentary",
         "content":[{"type":"output_text","text":"public plan","annotations":[]}]}),
        json!({"type":"function_call","id":"fc_1","call_id":"call/a","name":"lookup",
         "arguments":"{\"q\":1}","signature":"private-signature","status":"completed",
         "caller":{"type":"program","caller_id":"private-caller"}}),
        json!({"type":"custom_tool_call","id":"ctc_2","call_id":"call+a","name":"edit",
         "input":"edit text","status":"completed"}),
    ];
    Reply::Sse(vec![response_wire::completed(
        "first-response",
        None,
        Some(&output),
        None,
    )])
}

fn responses(fixture: &FixtureServer, id: &str) -> ThreadModel {
    let mut info = model(id, ModelTransportProfile::responses_http());
    info.spec.capabilities.native_context_family = Some("same-family".into());
    info.spec.capabilities.instruction_snapshot_overrides = true;
    let mut endpoint = openai::compatible_endpoint("fixture", fixture.base_url());
    if id == "source" {
        endpoint.tool_wire_policy = pl_model::protocol::ToolWirePolicy::NativeCustomTools;
        info.spec.capabilities.tools.custom_tools = true;
        info.spec.capabilities.tools.freeform_tools = true;
    }
    endpoint.service_capabilities.history_instruction_role = HistoryInstructionRole::Developer;
    ThreadModel::new(
        new_with_account_id("account", endpoint, info).unwrap(),
        None,
    )
}

#[tokio::test]
async fn mixed_history_projects_each_frame_and_switching_back_recovers_native_replay() {
    let fixture = FixtureServer::start(vec![
        Step::prompt(Protocol::ResponsesHttp, "start", 0, source_reply()),
        Step::prompt(
            Protocol::Chat,
            "continue",
            1,
            Reply::Sse(chat::reasoning_text("public answer", "chat")),
        ),
        Step::prompt(
            Protocol::ResponsesHttp,
            "continue",
            2,
            Reply::Sse(responses_text("done", "last", "source")),
        ),
        Step::prompt(
            Protocol::Chat,
            "continue",
            3,
            Reply::Sse(chat::reasoning_text("done", "chat")),
        ),
        Step::prompt(
            Protocol::Chat,
            "continue",
            4,
            Reply::Sse(chat::reasoning_text("done", "chat")),
        ),
    ])
    .await
    .unwrap();
    let source = responses(&fixture, "source");
    let chat = |account: &str| {
        let mut info = model("chat", ModelTransportProfile::chat_completions_http());
        if let pl_model::model::ProtocolModel::ChatCompletions(options) =
            &mut info.spec.binding.request.protocol
        {
            options.interleaved = Some(ReasoningInterleaved {
                field: reasoning_fields::REASONING_CONTENT,
            });
        }
        ThreadModel::new(
            new_with_account_id(
                account,
                openai::compatible_endpoint("fixture", fixture.base_url()),
                info,
            )
            .unwrap(),
            None,
        )
    };
    let target = chat("account");
    let mut history = request();
    let first = run(&source, &history, "first").await;
    assert_eq!(first.tool_calls.len(), 2);
    let failed = ContextRecord {
        source: ContextSource::Assistant,
        content: vec![
            text("private-partial-output"),
            ContextContent::Opaque {
                payload: OpaquePayload::new("pl.model.failure-diagnostic", 1, "aborted").unwrap(),
            },
        ],
        ..user("aborted")
    };
    let result = ContextRecord {
        source: ContextSource::ToolResult {
            call_id: first.tool_calls[0].call_id.clone(),
            tool_id: first.tool_calls[0].tool_id.clone(),
        },
        ..user("tool answer")
    };
    // A partial call in an otherwise well-formed envelope invalidates its entire batch,
    // including any results. Neither its private output nor synthetic errors are input.
    let mut incomplete = first.clone();
    let payload = incomplete
        .content
        .iter_mut()
        .find_map(|part| match part {
            ContextContent::Opaque { payload } => Some(payload),
            _ => None,
        })
        .unwrap();
    let mut frame: serde_json::Value = serde_json::from_str(payload.content()).unwrap();
    frame["receipt"]["response"]["replay"]["output"][2]["status"] = json!("incomplete");
    *payload = OpaquePayload::new(payload.format(), payload.version(), frame.to_string()).unwrap();
    let mut interrupted = history.clone();
    interrupted
        .context
        .records
        .extend([incomplete, result.clone()]);
    assert_eq!(
        target
            .estimate_input(&interrupted, None)
            .await
            .unwrap()
            .unwrap()
            .tokens,
        target
            .estimate_input(&history, None)
            .await
            .unwrap()
            .unwrap()
            .tokens,
    );
    history
        .context
        .records
        .extend([failed, first, result, user("continue")]);
    assert!(history.context.validate_complete().is_err());
    assert!(
        target
            .estimate_input(&history, None)
            .await
            .unwrap()
            .is_some()
    );
    let next = run(&target, &history, "next").await;
    history.context.records.push(next);
    let original = history.context.clone();
    run(&source, &history, "back").await;
    run(&target, &history, "same-chat").await;
    run(&chat("other-account"), &history, "other-chat").await;
    assert_eq!(history.context, original);
    let captured = fixture.finish().await.unwrap();
    let messages = &captured[1].body["messages"];
    assert!(!messages.to_string().contains("private-"));
    assert_eq!(messages[1]["content"], "public plan");
    let calls = &messages[1]["tool_calls"];
    assert_eq!(calls[0]["id"], "call_a_fc_1");
    assert_eq!(calls[1]["id"], "call_a_ctc_2");
    assert_eq!(
        calls[1]["function"]["arguments"],
        r#"{"input":"edit text"}"#
    );
    assert_eq!(
        messages[2],
        json!({"role":"tool","tool_call_id":"call_a_fc_1","content":"tool answer"})
    );
    assert_eq!(
        messages[3],
        json!({"role":"tool","tool_call_id":"call_a_ctc_2","content":"No result provided"})
    );
    assert_eq!(messages[4]["content"], "continue");
    let restored = captured[2].body["input"].to_string();
    for expected in [
        "private-state",
        "private-signature",
        "private-caller",
        "public answer",
    ] {
        assert!(restored.contains(expected), "{expected}: {restored}");
    }
    assert!(!restored.contains("thinking "));
    let same = &captured[3].body["messages"][5];
    assert_eq!(same["reasoning_content"], "thinking ");
    let other = &captured[4].body["messages"][5];
    assert_eq!(other["content"], "public answer");
    assert!(other.get("reasoning_content").is_none());
}

#[tokio::test]
async fn same_family_switch_defers_system_repairs_missing_results_and_downgrades_images() {
    let fixture = FixtureServer::start(vec![
        Step::prompt(Protocol::ResponsesHttp, "start", 0, source_reply()),
        Step::prompt(
            Protocol::ResponsesHttp,
            "start",
            1,
            Reply::Sse(responses_text("done", "target", "target")),
        ),
        Step::prompt(
            Protocol::ResponsesHttp,
            "compress\n\nsummarize",
            2,
            Reply::Sse(responses_text("summary", "summary", "target")),
        ),
    ])
    .await
    .unwrap();
    let source = responses(&fixture, "source");
    let target = responses(&fixture, "target");
    let mut history = request();
    let image = attachment_content(
        ResourceReference::new("image".into(), 12, "image/png".into()).unwrap(),
        AttachmentModality::Image,
    )
    .unwrap();
    let location = location_attachment_content(
        "location".into(),
        "image/png".into(),
        AttachmentModality::Image,
    )
    .unwrap();
    let mut original = user("start");
    original
        .content
        .extend([image.clone(), location, text("between"), image.clone()]);
    let first = run(&source, &history, "first").await;
    let snapshot = ContextRecord {
        source: ContextSource::InstructionSnapshot {
            revision: 1,
            content_hash: content_hash(b"updated"),
            replaces: None,
        },
        ..user("updated")
    };
    let result = ContextRecord {
        source: ContextSource::ToolResult {
            call_id: first.tool_calls[1].call_id.clone(),
            tool_id: first.tool_calls[1].tool_id.clone(),
        },
        content: vec![text("actual result"), image.clone(), image.clone()],
        ..user("result")
    };
    history.context.records = [original, first, snapshot, result].into();
    let mut with_new = history.clone();
    with_new.context.records.push(ContextRecord {
        content: vec![image],
        ..user("new")
    });
    assert!(target.estimate_input(&with_new, None).await.is_err());
    let before = history.context.clone();
    assert!(
        target
            .estimate_input(&history, None)
            .await
            .unwrap()
            .is_some()
    );
    run(&target, &history, "target").await;
    let summary = target
        .compact(
            history.clone(),
            ThreadCompactionOptions {
                strategy: ThreadCompactionStrategy::TextSummary,
                instructions: "compress".into(),
                requirement: "summarize".into(),
                summary_prefix: "kept".into(),
                max_output_tokens: None,
            },
        )
        .await
        .unwrap();
    assert_eq!(summary.binding.model_id, "target");
    let replacement = ContextSnapshot {
        revision: summary.replacement.expected_revision,
        records: summary.replacement.records.clone().into(),
    };
    replacement.validate_complete().unwrap();
    assert!(!replacement.records.contains_id("first:output"));
    assert!(!replacement.records.contains_id("result"));
    assert!(
        summary
            .replacement
            .records
            .contains(&history.context.records[0])
    );
    assert_eq!(history.context, before);
    let captured = fixture.finish().await.unwrap();
    let input = captured[1].body["input"].as_array().unwrap();
    assert_eq!(input.len(), 7);
    let user_note = "(image omitted: model does not support images)";
    assert_eq!(input[0]["content"][1]["text"], user_note);
    assert_eq!(input[0]["content"][2]["text"], "between");
    assert_eq!(input[0]["content"][3]["text"], user_note);
    assert_eq!(input[1]["content"][0]["text"], "public plan");
    assert_eq!(input[2]["call_id"], "call_a");
    assert_ne!(input[2]["call_id"], input[3]["call_id"]);
    for index in [2, 3] {
        assert_eq!(input[index]["type"], "function_call");
        assert_eq!(input[index]["call_id"], input[index + 2]["call_id"]);
        assert!(input[index].get("id").is_none());
    }
    assert_eq!(input[4]["output"][0]["text"], "No result provided");
    assert_eq!(
        input[5]["output"],
        json!([
            {"type":"input_text","text":"actual result"},
            {"type":"input_text","text":"(tool image omitted: model does not support images)"}
        ])
    );
    assert_eq!(input[6]["role"], "developer");
    assert!(input[6].to_string().contains("updated"));
    assert_eq!(
        &captured[2].body["input"].as_array().unwrap()[..input.len()],
        input.as_slice()
    );
    for request in &captured[1..] {
        assert!(!request.body.to_string().contains("private-"));
    }
}

#[tokio::test]
async fn switching_routes_reprojects_the_same_retained_user_media() {
    use pl_model::files::{
        LocationAvailability, LocationResolver,
        attachment_delivery::{FileFacts, MethodFailure},
    };
    use pl_model_types::context::{
        CancellationToken, ResourceAccess, ResourceReadError, ResourceReader,
    };
    use std::sync::Arc;

    #[derive(Debug)]
    struct Files;
    impl ResourceReader for Files {
        async fn read(
            &self,
            reference: ResourceReference,
            _: CancellationToken,
        ) -> Result<Arc<[u8]>, ResourceReadError> {
            match reference.id() {
                "photo.png" => Ok(super::tiny_png().into()),
                "clip.wav" => Ok(b"wav".as_slice().into()),
                id => panic!("unexpected read: {id}"),
            }
        }
    }
    impl LocationResolver for Files {
        fn availability(&self, _: &str) -> LocationAvailability {
            LocationAvailability {
                may_disclose: true,
                readable: true,
            }
        }
        fn resolve<'a>(
            &'a self,
            file: &'a FileFacts,
            _: CancellationToken,
        ) -> futures::future::BoxFuture<'a, Result<String, MethodFailure>> {
            Box::pin(async move { Ok(format!("uploads/{}", file.source_id)) })
        }
    }

    let fixture = FixtureServer::start(
        (0..3)
            .map(|index| {
                Step::prompt(
                    Protocol::ResponsesHttp,
                    "start",
                    index,
                    Reply::Sse(responses_text("ok", &format!("media-{index}"), "target")),
                )
            })
            .collect(),
    )
    .await
    .unwrap();
    let mut history = request();
    history.tools = Default::default();
    history.resources = Some(ResourceAccess::new(Files));
    let mut original = user("start");
    original.turn_id = Some("previous-turn".into());
    for (id, mime, len, modality) in [
        (
            "photo.png",
            "image/png",
            super::tiny_png().len() as u64,
            AttachmentModality::Image,
        ),
        ("clip.wav", "audio/wav", 3, AttachmentModality::File),
        (
            "data.zip",
            "application/zip",
            4096,
            AttachmentModality::File,
        ),
    ] {
        original.content.push(
            attachment_content(
                ResourceReference::new(id.into(), len, mime.into()).unwrap(),
                modality,
            )
            .unwrap(),
        );
    }
    history.context.records = vec![original].into();
    let before = history.context.clone();
    let text_only = model("text", ModelTransportProfile::responses_http());
    let mut audio = super::bundled("gpt-6.3-astra");
    audio
        .spec
        .binding
        .set_transport(ModelTransportProfile::responses_http());
    for (index, model) in [text_only.clone(), audio, text_only]
        .into_iter()
        .enumerate()
    {
        let endpoint = openai::compatible_endpoint("fixture", fixture.base_url());
        let runtime = new_with_account_id("account", endpoint, model)
            .unwrap()
            .with_location_resolver(Arc::new(Files));
        run(
            &ThreadModel::new(runtime, None),
            &history,
            &format!("call-{index}"),
        )
        .await;
    }
    assert_eq!(before, history.context);
    let captures = fixture.finish().await.unwrap();
    for (index, capture) in captures.iter().enumerate() {
        let request = capture.body["input"].to_string();
        assert!(request.contains("uploads/data.zip"), "{request}");
        assert_eq!(request.contains("uploads/clip.wav"), index != 1);
        assert_eq!(request.contains("uploads/photo.png"), index != 1);
        assert_eq!(request.contains("input_image"), index == 1);
        assert_eq!(request.contains("input_audio"), index == 1);
    }
}

#[tokio::test]
async fn oversized_history_feeds_each_summary_forward_and_commits_only_the_last() {
    for reject_last in [false, true] {
        let fixture = FixtureServer::start(vec![
            segment_step(
                0,
                Reply::Sse(responses_text("first summary", "segment1", "target")),
            ),
            segment_step(
                1,
                if reject_last {
                    Reply::HttpError {
                        status: 400,
                        code: "invalid_request_error".into(),
                        message: "rejected".into(),
                    }
                } else {
                    Reply::Sse(responses_text("final summary", "segment2", "target"))
                },
            ),
        ])
        .await
        .unwrap();
        let target = small_window(&fixture);
        let mut history = request();
        history.tools = Default::default();
        history.context.revision = 17;
        history.context.records = [("old", "a"), ("recent", "b")]
            .into_iter()
            .map(|(id, padding)| ContextRecord {
                turn_id: None,
                content: vec![text(&format!("{id} {}", padding.repeat(2600)))],
                ..user(id)
            })
            .collect::<Vec<_>>()
            .into();
        let original = history.context.clone();
        let result = target.compact(history.clone(), summary_options()).await;
        assert_eq!(history.context, original);
        if reject_last {
            assert!(result.is_err());
        } else {
            let replacement = result.unwrap().replacement;
            assert_eq!(replacement.expected_revision, 17);
            assert_eq!(replacement.records.len(), 1);
            assert_eq!(
                replacement.records[0].content,
                vec![text("summary\nfinal summary")]
            );
        }
        let requests = fixture.finish().await.unwrap();
        assert_eq!(requests.len(), 2);
        let first = requests[0].body["input"].to_string();
        let second = requests[1].body["input"].to_string();
        assert!(first.contains("old aaa") && !first.contains("recent bbb"));
        assert!(
            second.contains("recent bbb")
                && second.contains("first summary")
                && !second.contains("old aaa")
        );
    }
}

#[tokio::test]
async fn rejected_summary_upload_splits_and_reserves_room_for_the_carried_summary() {
    let fixture = FixtureServer::start(vec![
        segment_step(
            0,
            Reply::HttpError {
                status: 413,
                code: "invalid_request_error".into(),
                message: "upload too large".into(),
            },
        ),
        segment_step(
            1,
            Reply::Sse(responses_text("first summary", "one", "target")),
        ),
        segment_step(
            2,
            Reply::Sse(responses_text("final summary", "two", "target")),
        ),
    ])
    .await
    .unwrap();
    let mut history = request();
    history.tools = Default::default();
    history.context.records = ["first", "later"]
        .into_iter()
        .map(|id| ContextRecord {
            turn_id: None,
            content: vec![text(&format!("{id} {}", "data".repeat(375)))],
            ..user(id)
        })
        .collect::<Vec<_>>()
        .into();
    let result = small_window(&fixture)
        .compact(history, summary_options())
        .await
        .unwrap();
    assert_eq!(
        result.replacement.records[0].content,
        vec![text("summary\nfinal summary")]
    );
    let sent = fixture.finish().await.unwrap();
    assert_eq!(sent.len(), 3);
    let bodies: Vec<_> = sent
        .iter()
        .map(|request| request.body["input"].to_string())
        .collect();
    assert!(bodies[0].contains("first data") && bodies[0].contains("later data"));
    assert!(bodies[1].contains("first data") && !bodies[1].contains("later data"));
    assert!(
        !bodies[2].contains("first data")
            && bodies[2].contains("later data")
            && bodies[2].contains("first summary")
    );
}

fn segment_step(index: usize, reply: Reply) -> Step {
    Step::prompt(Protocol::ResponsesHttp, "reduce\n\nsummarize", index, reply)
}

fn small_window(fixture: &FixtureServer) -> ThreadModel {
    let mut info = model("target", ModelTransportProfile::responses_http());
    info.spec.metadata.context_window = Some(1024);
    info.spec.metadata.max_context_window = Some(1024);
    let endpoint = openai::compatible_endpoint("fixture", fixture.base_url());
    ThreadModel::new(new_with_account_id("target", endpoint, info).unwrap(), None)
}

fn summary_options() -> ThreadCompactionOptions {
    ThreadCompactionOptions {
        strategy: ThreadCompactionStrategy::TextSummary,
        instructions: "reduce".into(),
        requirement: "summarize".into(),
        summary_prefix: "summary".into(),
        max_output_tokens: Some(64),
    }
}

#[tokio::test]
async fn only_consumed_tool_results_can_be_shortened_in_a_summary_request() {
    let fixture = FixtureServer::start(vec![
        Step::prompt(Protocol::ResponsesHttp, "start", 0, source_reply()),
        segment_step(
            1,
            Reply::Sse(responses_text("first summary", "segment1", "target")),
        ),
        segment_step(
            2,
            Reply::Sse(responses_text("second summary", "segment2", "target")),
        ),
        segment_step(
            3,
            Reply::Sse(responses_text("final summary", "segment3", "target")),
        ),
    ])
    .await
    .unwrap();
    let mut history = request();
    let source = responses(&fixture, "source");
    let first = run(&source, &history, "source").await;
    let mut records = vec![first.clone()];
    for (i, call) in first.tool_calls.iter().enumerate() {
        records.push(ContextRecord {
            source: ContextSource::ToolResult {
                call_id: call.call_id.clone(),
                tool_id: call.tool_id.clone(),
            },
            content: vec![text(&format!("HEAD{i}{}TAIL{i}", "内容".repeat(1700)))],
            ..user(&format!("result{i}"))
        });
    }
    let target = small_window(&fixture);
    let mut unread = history.clone();
    unread.context.records = records.clone().into();
    let failure = target.compact(unread, summary_options()).await.unwrap_err();
    assert_eq!(
        failure.kind,
        pl_model_types::model::ModelFailureKind::LocalCapacity
    );
    records.push(ContextRecord {
        source: ContextSource::Assistant,
        ..user("consumed")
    });
    history.context.records.extend(records);
    let original = history.context.clone();
    target
        .compact(history.clone(), summary_options())
        .await
        .unwrap();
    assert_eq!(history.context, original);
    let sent = fixture.finish().await.unwrap();
    let batch = &sent[2].body["input"];
    let wire = batch.to_string();
    assert!(!wire.contains("private-state"));
    for i in 0..2 {
        assert!(wire.contains(&format!("HEAD{i}")) && wire.contains(&format!("TAIL{i}")));
    }
    assert_eq!(wire.matches("omitted for compaction").count(), 2);
    assert!(wire.contains("edit text"));
    assert!(
        batch
            .as_array()
            .unwrap()
            .iter()
            .any(|item| item["arguments"] == r#"{"q":1}"#)
    );
    assert_eq!(
        batch
            .as_array()
            .unwrap()
            .iter()
            .filter(|item| item["type"] == "function_call_output")
            .count(),
        2
    );
}

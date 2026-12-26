//! Provider progress and receipt behavior exercised through model-owned ports.
use pl_provider_fixture::protocol::responses as response_wire;
use std::time::Duration;

use pl_model::completion::{
    CompletionPresentationItem, CompletionPresentationItemKind, CompletionPresentationPart,
    CompletionPresentationPartKind, CompletionRequest, Message, MessageContent, MessageRole,
    ModelTextChannel,
};
use pl_model::model::{CatalogModel, ModelTransportProfile};
use pl_model::runtime::{ModelInvocationContext, ModelSession, model_failure_receipt};
use pl_model_types::context::{
    ContextContent, ContextRecord, ContextSnapshot, ContextSource, OpaquePayload,
};
use pl_model_types::model::presentation::PresentationPart;
use pl_model_types::model::{
    AggregateChannel, ModelError, ModelFactory, ModelFailureKind, ModelProgress, ModelRequest,
    ModelStreamSender, ToolCallMode,
};
use pl_protocol::PureError;
use pl_provider_fixture::{FixtureServer, Protocol, Reply, Step};
use serde_json::{Value, json};

fn model(model_id: &str, profile: ModelTransportProfile) -> CatalogModel {
    let mut model = CatalogModel::compatible(model_id);
    model.spec.binding.set_transport(profile);
    model
}

fn user_message(text: &str) -> Message {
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

#[tokio::test]
async fn reasoning_delta_without_any_identity_fails_instead_of_inventing_an_item() {
    for (delta, expected) in [
        (
            json!({"type":"response.reasoning_text.delta","content_index":0,"delta":"ponder"}),
            "no item id",
        ),
        (
            json!({"type":"response.reasoning_summary_text.delta","summary_index":3,"delta":"ponder"}),
            "no item id",
        ),
        (
            json!({"type":"response.reasoning_summary_text.delta","item_id":"reasoning","delta":"ponder"}),
            "no valid summary index",
        ),
        (
            json!({"type":"response.reasoning_summary_text.delta","item_id":"reasoning","summary_index":-1,"delta":"ponder"}),
            "no valid summary index",
        ),
    ] {
        let fixture = FixtureServer::start(vec![Step::prompt(
            Protocol::ResponsesHttp,
            "unidentified reasoning",
            0,
            Reply::Sse(vec![
                response_wire::created("live-stream", Some("live-fixture")),
                delta,
            ]),
        )])
        .await
        .expect("fixture starts");
        let runtime = pl_model::runtime::new_with_account_id(
            "fixture",
            pl_model::protocol::providers::openai::compatible_endpoint(
                "fixture",
                fixture.base_url(),
            ),
            model("live-fixture", ModelTransportProfile::responses_http()),
        )
        .expect("fixture endpoint is valid");
        let failure = runtime
            .complete(
                CompletionRequest::builder()
                    .messages(vec![user_message("unidentified reasoning")])
                    .build(),
                ModelInvocationContext::new(ModelSession::default()),
            )
            .await
            .expect_err("an unassociable reasoning delta fails instead of fabricating an item");
        assert!(
            failure.to_string().contains("protocol error"),
            "unexpected failure: {failure}"
        );
        assert!(
            failure.to_string().contains(expected),
            "unexpected failure: {failure}"
        );
        let _ = fixture.shutdown().await;
    }
}

fn legacy_binding() -> Value {
    json!({
        "providerInstanceId": "fixture",
        "requestedModel": "fixture-model",
        "adapter": "openAiCompatible",
        "protocol": "responses",
        "isolation": "fixture",
        "purpose": "turn",
    })
}

#[tokio::test]
async fn a_provider_failure_withdraws_the_live_pair_before_the_attempt_returns() {
    let failure_stage = pl_provider_fixture::ReplyStage::new();
    let fixture = FixtureServer::start(vec![Step::prompt(
        Protocol::Chat,
        "failed live pair",
        0,
        failure_stage.gated(vec![
                json!({"id":"chat-fail","model":"live-fixture","choices":[{"delta":{"content":"partial"},"finish_reason":null}]}),
                json!({"id":"chat-fail","model":"live-fixture","choices":[],"usage":{"prompt_tokens":1,"completion_tokens":7}}),
            ], vec![json!({"type":"error","error":{"code":"invalid_request_error","message":"provider failed mid stream"}})]),
    )])
    .await
    .expect("fixture starts");
    let runtime = pl_model::runtime::new_with_account_id(
        "fixture",
        pl_model::protocol::providers::openai::compatible_endpoint("fixture", fixture.base_url()),
        model(
            "live-fixture",
            ModelTransportProfile::chat_completions_http(),
        ),
    )
    .expect("fixture endpoint is valid");
    let sender = ModelStreamSender::detached(1 << 20);
    sender.publish(ModelProgress::live("failed-turn", "failed-attempt"));
    let request = ModelRequest {
        stream: Some(sender.clone()),
        cache_scope_id: pl_model_types::model::CacheScopeId::for_thread("failed-thread"),
        thread_id: "failed-thread".into(),
        turn_id: "failed-turn".into(),
        attempt_id: "failed-attempt".into(),
        context: ContextSnapshot {
            revision: 1,
            records: vec![ContextRecord {
                tool_data: Default::default(),
                id: "failed-input".into(),
                turn_id: Some("failed-turn".into()),
                source: ContextSource::User,
                content: vec![ContextContent::Text {
                    text: "failed live pair".into(),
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
    };
    let mut session = ModelFactory::new(pl_model::runtime::ThreadModel::new(runtime, None))
        .open_session()
        .await
        .expect("model session opens");
    let call = session
        .prepare(request)
        .await
        .expect("the fixture request prepares");
    let running = call.execute();
    tokio::pin!(running);
    // 失败之前的成对样本必须真的出现过：等到 provider 已报告输出词元并已发布响应耗时。
    tokio::time::timeout(
        Duration::from_secs(10),
        std::future::poll_fn(|cx| {
            use std::future::Future;
            use std::task::Poll;
            assert!(
                running.as_mut().poll(cx).is_pending(),
                "failure gate still holds the attempt"
            );
            if sender.latest().usage_observation().is_some_and(|usage| {
                usage.completion_tokens == Some(7) && usage.response_millis.is_some()
            }) {
                Poll::Ready(())
            } else {
                Poll::Pending
            }
        }),
    )
    .await
    .expect("the partial pair is observable before the failure");
    failure_stage.release();
    let error = tokio::time::timeout(Duration::from_secs(10), running)
        .await
        .expect("the failure arrives")
        .expect_err("the provider fails mid stream");

    let receipt = model_failure_receipt(&error)
        .expect("the receipt decodes")
        .expect("the failure carries a receipt");
    let partial = receipt
        .partial_progress
        .expect("the receipt keeps the partial observation");
    assert!(
        partial.parts().iter().any(|part| part.text() == "partial"),
        "已收到的内容必须保留"
    );
    // 失败收据只承载内容（live usage 不跨序列化边界），因此速度不可用性在同一 live 通道上确认：
    // 失败之后该代次的 pair 整组撤销，而不是「失败前词元 + 失败时钟」。
    let withdrawn = sender.latest();
    let live = withdrawn
        .usage_observation()
        .expect("the live observation identity is retained");
    assert_eq!(
        live.completion_tokens, None,
        "failure must not publish the pre-failure token count as a speed numerator"
    );
    assert_eq!(
        live.response_millis, None,
        "failure must not publish its terminal clock as a speed denominator"
    );
    assert!(
        withdrawn
            .parts()
            .iter()
            .any(|part| part.text() == "partial"),
        "撤销用量不得丢弃已收到的内容"
    );
    // 失败之后到达的在途观察也不能复活这一代次的 pair。
    sender.observe_usage(Some(9), None);
    sender.observe_response_millis(9_999);
    let latest = sender.latest();
    let live = latest
        .usage_observation()
        .expect("the live observation identity is retained");
    assert_eq!(live.completion_tokens, None);
    assert_eq!(live.response_millis, None);
    // 最终 accounting 仍保留 provider 报告的输出词元。
    assert_eq!(error.usage.output_tokens, Some(7));
    let _ = fixture.finish().await;
}

fn legacy_receipt(partial_progress: Value) -> ModelError {
    let payload = json!({
        "message": "provider failed mid stream",
        "binding": legacy_binding(),
        "accounting": serde_json::to_value(pl_model::model::InferenceAccounting::default())
            .expect("default accounting encodes"),
        "partialProgress": partial_progress,
    });
    ModelError {
        details: Some(Box::new(
            pl_model::runtime::migration::migrate_payload(
                &OpaquePayload::new(
                    "pl.model.failure",
                    1,
                    serde_json::to_string(&payload).expect("legacy receipt encodes"),
                )
                .expect("static format and version are valid"),
            )
            .expect("explicit migration succeeds")
            .expect("old payload upgraded"),
        )),
        kind: ModelFailureKind::Unavailable,
        usage: Default::default(),
        source: None,
        context_recovery: None,
    }
}

#[test]
fn legacy_failure_receipt_keeps_the_partial_text_it_had_already_received() {
    let item = CompletionPresentationItem {
        provider_item_id: "message-1".into(),
        output_index: Some(0),
        kind: CompletionPresentationItemKind::Text(ModelTextChannel::Final),
        parts: vec![CompletionPresentationPart {
            content_index: 0,
            provider_part_id: None,
            kind: CompletionPresentationPartKind::OutputText,
            text: "received answer".into(),
        }],
    };
    let error = legacy_receipt(json!({
        "content": [],
        "reasoning": null,
        "presentation": [{
            "format": "pl.model.presentation-item",
            "version": 1,
            "content": serde_json::to_string(&item).expect("item encodes"),
        }],
    }));

    let receipt = pl_model::runtime::model_failure_receipt(&error)
        .expect("a version 1 receipt is migrated, not rejected")
        .expect("the receipt is present");
    assert_eq!(receipt.message, "provider failed mid stream");
    let progress = receipt
        .partial_progress
        .expect("the migrated receipt keeps its partial observation");
    assert_eq!(
        progress
            .observed_part("message-1", PresentationPart::OutputText(0))
            .expect("the encoder's item identity is preserved")
            .text(),
        "received answer"
    );
}

#[test]
fn legacy_failure_receipt_recovers_the_channel_aggregate_body() {
    let error = legacy_receipt(json!({
        "content": [{"kind": "text", "text": "half an answer"}],
        "reasoning": {"format": "text/plain", "version": 1, "content": "half a thought"},
        "presentation": [],
    }));

    let receipt = pl_model::runtime::model_failure_receipt(&error)
        .expect("a version 1 receipt is migrated, not rejected")
        .expect("the receipt is present");
    let progress = receipt
        .partial_progress
        .expect("the migrated receipt keeps its partial observation");
    assert_eq!(
        progress
            .channel(AggregateChannel::Text)
            .expect("the received answer text is recovered")
            .text(),
        "half an answer"
    );
    assert_eq!(
        progress
            .channel(AggregateChannel::Reasoning)
            .expect("the received reasoning text is recovered")
            .text(),
        "half a thought"
    );
}

#[test]
fn unknown_failure_receipt_versions_are_still_rejected() {
    let mut error = legacy_receipt(json!({"content": [], "reasoning": null, "presentation": []}));
    error.details = Some(Box::new(
        OpaquePayload::new("pl.model.failure", 99, "{}").expect("valid payload"),
    ));
    let rejected = pl_model::runtime::model_failure_receipt(&error);
    assert!(matches!(
        rejected,
        Err(ModelError {
            kind: ModelFailureKind::UnsupportedContent,
            ..
        })
    ));
}

/// A host call without a Thread progress channel still has the same bounded output ceiling.
///
/// The invocation owns a detached observation so failed generations can survive in its receipt.
/// It shares the collector's 16 MiB ceiling across generations: an over-limit delta is refused
/// before becoming accepted content, even when no host installed a progress consumer or cold store.
#[tokio::test]
async fn a_stream_without_a_thread_progress_channel_is_still_bounded() {
    use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};

    let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .expect("listener binds");
    let base_url = format!("http://{}/v1", listener.local_addr().unwrap());
    let server = tokio::spawn(async move {
        let (mut socket, _) = listener.accept().await.expect("client connects");
        let mut request = Vec::new();
        loop {
            let mut buf = [0_u8; 4096];
            let count = socket.read(&mut buf).await.expect("reads request");
            if count == 0 {
                break;
            }
            request.extend_from_slice(&buf[..count]);
            if request.windows(4).any(|w| w == b"\r\n\r\n") {
                break;
            }
        }
        socket
            .write_all(
                b"HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nConnection: close\r\n\r\n",
            )
            .await
            .expect("writes response header");
        let head = b"data: {\"type\":\"response.created\",\"response\":{\"id\":\"live-stream\",\"model\":\"live-fixture\"}}\n\n\
data: {\"type\":\"response.output_item.added\",\"output_index\":0,\"item\":{\"id\":\"message-1\",\"type\":\"message\",\"role\":\"assistant\",\"phase\":\"final_answer\",\"content\":[]}}\n\n\
data: {\"type\":\"response.output_text.delta\",\"item_id\":\"message-1\",\"output_index\":0,\"content_index\":0,\"delta\":\"";
        let _ = socket.write_all(head).await;
        let chunk = [b'x'; 65_536];
        for _ in 0..256 {
            if socket.write_all(&chunk).await.is_err() {
                return;
            }
        }
        let _ = socket.write_all(b"x\"}\n\n").await;
    });
    let runtime = pl_model::runtime::new_with_account_id(
        "fixture",
        pl_model::protocol::providers::openai::compatible_endpoint("fixture", base_url),
        model("live-fixture", ModelTransportProfile::responses_http()),
    )
    .expect("fixture endpoint is valid");

    // No host progress sender or Thread-owned storage reservation.
    let failure = tokio::time::timeout(
        Duration::from_secs(30),
        runtime.complete(
            CompletionRequest::builder()
                .messages(vec![user_message("unbounded")])
                .build(),
            ModelInvocationContext::new(ModelSession::default()),
        ),
    )
    .await
    .expect("the output bound must not stall on an over-limit stream")
    .expect_err("an over-limit stream is refused before retention");
    assert!(
        matches!(&*failure.source, PureError::MemoryError(message) if message.contains("16777216") && message.contains("16777217") && message.contains("retained 0 bytes")),
        "the exact 16 MiB invocation ceiling refuses the first over-limit delta: {:?}",
        failure.source
    );
    server.abort();
}

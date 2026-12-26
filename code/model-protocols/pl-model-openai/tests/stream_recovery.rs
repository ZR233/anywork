//! Loopback coverage for provider terminal events and usage across retries.

use pl_model_openai::adapter::ADAPTER;
use pl_model_runtime::runtime::{ModelInvocationContext, ModelRuntime, ModelSubAttemptReceipt};
use pl_model_wire::completion::stream::{
    event::{ModelBlockContent, ModelStreamEvent, ToolInputDeltaPayload},
    replay::ReplayUpdate,
};
use pl_model_wire::completion::{
    CompletionFailure, CompletionRequest, CompletionResponse, Message, MessageContent, MessageRole,
};
use pl_model_wire::model::{CatalogModel, ModelTransportProfile};
use pl_model_wire::protocol::WireApi;
use pl_model_wire::provider_error::{
    ErrorObservedAt, ObservedRetry, ProviderErrorContext, ProviderErrorEntry, StreamFrameContext,
};
use pl_protocol::{ProviderFailureKind as Kind, ProviderFailureStage};
use serde_json::json;
use std::{cell::Cell, time::Duration};
use tokio::{
    io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader},
    net::TcpListener,
};

struct Reply<'a> {
    frames: &'a str,
    disconnect: bool,
}

async fn complete(
    transport: ModelTransportProfile,
    replies: &[Reply<'_>],
) -> Result<CompletionResponse, CompletionFailure> {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let endpoint = pl_model_openai::endpoint::endpoint(Some(format!(
        "http://{}",
        listener.local_addr().unwrap()
    )));
    let mut model = CatalogModel::compatible("fixture");
    model.spec.binding.set_transport(transport);
    let runtime = ModelRuntime::bind_with_files(
        "fixture",
        endpoint,
        model,
        ADAPTER.codec,
        ADAPTER.error_policy,
        ADAPTER.files,
    )
    .unwrap();
    let request = CompletionRequest::builder()
        .messages(vec![Message {
            role: MessageRole::User,
            content: MessageContent::text("Check this sample"),
            presentation: Default::default(),
            reasoning_content: None,
            tool_calls: None,
            tool_result: None,
            metadata: Default::default(),
        }])
        .build();

    let served = Cell::new(0);
    let server = async {
        for reply in replies {
            let (socket, _) = listener.accept().await.unwrap();
            let mut socket = BufReader::new(socket);
            let mut content_length = None;
            loop {
                let mut header = String::new();
                assert_ne!(socket.read_line(&mut header).await.unwrap(), 0);
                if header == "\r\n" {
                    break;
                }
                if let Some((name, value)) = header.split_once(':')
                    && name.eq_ignore_ascii_case("content-length")
                {
                    content_length = Some(value.trim().parse::<usize>().unwrap());
                }
            }
            let length = content_length.unwrap();
            assert!(length < 16_384);
            socket.read_exact(&mut vec![0; length]).await.unwrap();
            served.set(served.get() + 1);
            socket.write_all(b"HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nTransfer-Encoding: chunked\r\nConnection: close\r\nRetry-After-Ms: 0\r\n\r\n").await.unwrap();
            socket
                .write_all(format!("{:x}\r\n{}\r\n", reply.frames.len(), reply.frames).as_bytes())
                .await
                .unwrap();
            if !reply.disconnect {
                socket.write_all(b"0\r\n\r\n").await.unwrap();
            }
            socket.shutdown().await.unwrap();
        }
        listener.accept().await.unwrap();
        panic!("the model sent an unexpected additional request");
    };
    let result = tokio::time::timeout(Duration::from_secs(10), async {
        tokio::select! {
            biased;
            _ = server => unreachable!(),
            result = runtime.complete(request, ModelInvocationContext::new(Default::default())) => result,
        }
    })
    .await
    .expect("loopback completion finishes");
    assert_eq!(served.get(), replies.len());
    result
}

#[tokio::test]
async fn chat_output_limit_stays_primary_through_a_late_error_or_disconnect() {
    use pl_protocol::{ProviderFailure, PureError};
    use std::error::Error;

    const LIMIT: &str =
        "data: {\"id\":\"chat\",\"choices\":[{\"delta\":{},\"finish_reason\":\"length\"}]}\n\n";
    let late = format!(
        "{LIMIT}data: {{\"type\":\"error\",\"error\":{{\"code\":\"server_error\"}},\"usage\":{{\"prompt_tokens\":11}}}}\n\n"
    );
    for (tail, secondary_json) in [
        ("{invalid JSON}", true),
        ("[]", false),
        (r#"{"choices":[42]}"#, true),
        (r#"{"choices":[],"usage":{"prompt_tokens":"bad"}}"#, true),
    ] {
        let frames = format!("{LIMIT}data: {tail}\n\n");
        let failure = complete(
            ModelTransportProfile::chat_completions_http(),
            &[Reply {
                frames: &frames,
                disconnect: false,
            }],
        )
        .await
        .unwrap_err();
        let provider = failure.source.provider_failure_ref().unwrap();
        assert_eq!(provider.kind, Kind::OutputLimit, "{tail}");
        assert_eq!(provider.message, "provider stopped generation: length");
        assert!(!provider.retry.is_retryable());
        let cause = provider.source().unwrap();
        let cause = cause
            .downcast_ref::<ProviderFailure>()
            .or_else(|| cause.downcast_ref::<PureError>()?.provider_failure_ref())
            .unwrap();
        assert_eq!(cause.kind, Kind::Protocol);
        assert_eq!(
            cause
                .source()
                .is_some_and(|source| source.is::<serde_json::Error>()),
            secondary_json
        );
    }
    for (frames, disconnect, usage) in [(late.as_str(), false, Some(11)), (LIMIT, true, None)] {
        let failure = complete(
            ModelTransportProfile::chat_completions_http(),
            &[Reply { frames, disconnect }],
        )
        .await
        .unwrap_err();
        let provider = failure.source.provider_failure_ref().unwrap();
        assert_eq!(provider.kind, Kind::OutputLimit);
        assert_eq!(provider.message, "provider stopped generation: length");
        assert!(!provider.retry.is_retryable());
        assert_eq!(failure.accounting.usage.input_tokens, usage);
        assert_eq!(failure.usage_is_terminal, usage.is_some());
        assert_eq!(failure.settlements.len(), 1);
        let cause = provider.source().unwrap();
        let cause = cause
            .downcast_ref::<ProviderFailure>()
            .or_else(|| cause.downcast_ref::<PureError>()?.provider_failure_ref())
            .unwrap();
        assert_eq!(
            cause.kind,
            if disconnect {
                Kind::Transport
            } else {
                Kind::ServiceBusy
            }
        );
        if disconnect {
            assert!(
                cause
                    .source()
                    .is_some_and(|source| source.is::<reqwest::Error>())
            );
        }
    }
}

#[tokio::test]
async fn responses_intermediate_usage_survives_disconnect_and_terminal_failure() {
    const PARTIAL: &str = concat!(
        "data: {\"type\":\"response.in_progress\",\"response\":{\"id\":\"first\",\"usage\":{\"input_tokens\":7}}}\n\n",
        "data: {\"type\":\"response.in_progress\",\"response\":{\"id\":\"first\",\"usage\":{}}}\n\n",
    );
    const COMPLETE: &str = "data: {\"type\":\"response.completed\",\"response\":{\"id\":\"second\",\"status\":\"completed\"}}\n\n";
    let failed = format!(
        "{PARTIAL}data: [DONE]\n\ndata: {{\"type\":\"response.failed\",\"response\":{{\"id\":\"first\",\"status\":\"failed\",\"error\":{{\"code\":\"insufficient_quota\"}}}}}}\n\n"
    );
    let failure = complete(
        ModelTransportProfile::responses_http(),
        &[Reply {
            frames: &failed,
            disconnect: false,
        }],
    )
    .await
    .unwrap_err();
    assert_eq!(
        failure.source.provider_failure_ref().unwrap().kind,
        Kind::Quota
    );
    assert_eq!(failure.accounting.usage.input_tokens, Some(7));
    assert!(!failure.usage_is_terminal);

    let response = complete(
        ModelTransportProfile::responses_http(),
        &[
            Reply {
                frames: PARTIAL,
                disconnect: true,
            },
            Reply {
                frames: COMPLETE,
                disconnect: false,
            },
        ],
    )
    .await
    .unwrap();
    assert_eq!(response.settlements.len(), 2);
    let receipt: ModelSubAttemptReceipt =
        serde_json::from_str(response.settlements[0].content()).unwrap();
    assert_eq!(receipt.provider_failure.unwrap().kind, Kind::Transport);
    assert_eq!(receipt.billing.accounting.usage.input_tokens, Some(7));
    assert!(!receipt.billing.attempt.unwrap().usage_is_terminal);
    assert_eq!(response.accounting.usage.input_tokens, None);
    assert!(!response.usage_is_terminal);
}

#[tokio::test]
async fn failed_terminal_responses_output_is_observed_but_not_committed() {
    let text = json!({
        "id":"msg_partial","type":"message","role":"assistant","status":"completed",
        "content":[{"type":"output_text","text":"only in the failure envelope"}]
    });
    let call = json!({
        "id":"fc_partial","type":"function_call","status":"completed",
        "call_id":"call_1","name":"lookup","arguments":"{\"query\":\"fixture\"}"
    });
    let unfinished = json!({
        "id":"fc_unfinished","type":"function_call","status":"in_progress",
        "call_id":"call_2","name":"lookup","arguments":"{\"query\":"
    });
    let checkpoint = json!({
        "id":"compact_partial","type":"compaction","status":"completed","encrypted_content":"opaque"
    });
    for (terminal, code, terminal_data) in [
        (
            "failed",
            "insufficient_quota",
            ("error", json!({"code":"insufficient_quota"})),
        ),
        (
            "incomplete",
            "interrupted",
            ("incomplete_details", json!({"reason":"interrupted"})),
        ),
    ] {
        let mut response = json!({
            "id":"partial","status":terminal,"output":[text,call,unfinished,checkpoint],
            "usage":{"input_tokens":11,"output_tokens":3}
        });
        response[terminal_data.0] = terminal_data.1;
        let data = json!({"type":format!("response.{terminal}"),"response":response}).to_string();
        let context = StreamFrameContext {
            policy: ADAPTER.error_policy,
            entry: ProviderErrorEntry::Sse,
            event_name: None,
            wire_api: WireApi::Responses,
            endpoint: None,
            failure: ProviderErrorContext {
                stage: ProviderFailureStage::Stream,
                request_id: Some("req-partial"),
                http_status: None,
                observed_at: ErrorObservedAt::now(),
                header_retry: ObservedRetry::Absent,
                redact: &str::to_owned,
            },
        };
        let mut decoder = pl_model_openai_wire::OPENAI_WIRE_CODEC
            .new_stream_decoder(WireApi::Responses, &Default::default());
        let frame = decoder.decode_frame(&data, &context).unwrap();
        assert!(frame.reached_terminal);
        assert!(matches!(
            frame.events.last(),
            Some(ModelStreamEvent::Failed { failure }) if failure.code.as_deref() == Some(code)
        ));
        assert!(frame.events.iter().any(|event| matches!(
            event, ModelStreamEvent::BlockClosed {
                authoritative_content: Some(ModelBlockContent::Text(text)), ..
            } if text == "only in the failure envelope"
        )));
        assert!(frame.events.iter().any(|event| matches!(
            event, ModelStreamEvent::ToolInputCompleted {
                item_id, payload: Some(ToolInputDeltaPayload::FunctionArguments(arguments)), ..
            } if item_id == "fc_partial" && arguments == r#"{"query":"fixture"}"#
        )));
        let replayed: Vec<_> = frame
            .events
            .iter()
            .filter_map(|event| match event {
                ModelStreamEvent::Replay(ReplayUpdate::Item { item, .. }) => item["id"].as_str(),
                _ => None,
            })
            .collect();
        assert_eq!(replayed, ["msg_partial", "fc_partial", "compact_partial"]);
        assert!(frame.events.iter().all(|event| !matches!(
            event,
            ModelStreamEvent::ToolCallReady { .. }
                | ModelStreamEvent::NativeContext { .. }
                | ModelStreamEvent::Replay(ReplayUpdate::Output { .. })
                | ModelStreamEvent::Completed { .. }
        )));
        assert!(decoder.finish().is_empty());

        let frames = format!("data: {data}\n\n");
        let failure = complete(
            ModelTransportProfile::responses_http(),
            &[Reply {
                frames: &frames,
                disconnect: false,
            }],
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
            Some(code)
        );
        assert_eq!(failure.accounting.usage.input_tokens, Some(11));
        assert_eq!(failure.accounting.usage.output_tokens, Some(3));
        assert!(failure.usage_is_terminal);
        assert_eq!(failure.presentation_items.len(), 1);
        assert_eq!(
            failure.presentation_items[0].parts[0].text,
            "only in the failure envelope"
        );
    }
}

#[tokio::test]
async fn contradictory_responses_terminals_are_rejected_without_observing_output_or_resending() {
    for (event_name, payload_type, status) in [
        (None, "response.completed", json!("failed")),
        (None, "response.completed", json!(42)),
        (None, "response.failed", json!("completed")),
        (
            Some("response.completed"),
            "response.failed",
            json!("failed"),
        ),
    ] {
        let data = json!({
            "type":payload_type,
            "response":{
                "id":"wrong","status":status,
                "error":{"code":"insufficient_quota"},
                "output":[{"id":"msg_wrong","type":"message","role":"assistant","status":"completed",
                    "content":[{"type":"output_text","text":"contradictory output"}]}]
            }
        });
        let frames = match event_name {
            Some(name) => format!("event: {name}\ndata: {data}\n\n"),
            None => format!("data: {data}\n\n"),
        };
        let failure = complete(
            ModelTransportProfile::responses_http(),
            &[Reply {
                frames: &frames,
                disconnect: false,
            }],
        )
        .await
        .unwrap_err();
        let provider = failure.source.provider_failure_ref().unwrap();
        assert_eq!(provider.kind, Kind::Protocol);
        assert!(!provider.retry.is_retryable());
        assert!(failure.presentation_items.is_empty());
    }
}

#[tokio::test]
async fn responses_rejects_chat_shaped_frames_before_eof() {
    for data in [
        r#"{"choices":[{"delta":{"content":"must not become a response"},"finish_reason":"stop"}]}"#,
        r#"{"finish_reason":"stop"}"#,
        r#"{"type":"response.completed","choices":null,"response":{"id":"not-a-valid-completion"}}"#,
    ] {
        let frames = format!("data: {data}\n\n");
        let failure = complete(
            ModelTransportProfile::responses_http(),
            &[Reply {
                frames: &frames,
                disconnect: false,
            }],
        )
        .await
        .unwrap_err();
        let provider = failure.source.provider_failure_ref().unwrap();
        assert_eq!(provider.kind, Kind::Protocol, "{data}");
        assert!(!provider.retry.is_retryable());
        assert!(failure.presentation_items.is_empty());
    }
}

#[test]
fn eof_synthesizes_success_only_for_chat_with_an_observed_finish_reason() {
    for (wire_api, frame, expected_completions) in [
        (WireApi::Responses, None, 0),
        (
            WireApi::Responses,
            Some(r#"{"type":"response.in_progress","response":{"id":"still-open"}}"#),
            0,
        ),
        (
            WireApi::ChatCompletions,
            Some(r#"{"id":"chat","choices":[{"delta":{},"finish_reason":"stop"}]}"#),
            1,
        ),
    ] {
        let mut decoder = pl_model_openai_wire::OPENAI_WIRE_CODEC
            .new_stream_decoder(wire_api, &Default::default());
        if let Some(frame) = frame {
            let context = StreamFrameContext {
                policy: ADAPTER.error_policy,
                entry: ProviderErrorEntry::Sse,
                event_name: None,
                wire_api,
                endpoint: None,
                failure: ProviderErrorContext {
                    stage: ProviderFailureStage::Stream,
                    request_id: None,
                    http_status: None,
                    observed_at: ErrorObservedAt::now(),
                    header_retry: ObservedRetry::Absent,
                    redact: &str::to_owned,
                },
            };
            let decoded = decoder.decode_frame(frame, &context).unwrap();
            assert!(!decoded.reached_terminal);
            assert!(decoded.events.iter().all(|event| !matches!(
                event,
                ModelStreamEvent::Completed { .. } | ModelStreamEvent::Failed { .. }
            )));
        }
        let eof = decoder.finish();
        assert_eq!(
            eof.iter()
                .filter(|event| matches!(event, ModelStreamEvent::Completed { .. }))
                .count(),
            expected_completions
        );
        assert!(
            eof.iter()
                .all(|event| !matches!(event, ModelStreamEvent::ToolCallReady { .. }))
        );
        assert!(decoder.finish().is_empty());
    }
}

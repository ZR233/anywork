use pl_model_runtime::runtime::{ModelInvocationContext, ModelRuntime, ModelSession};
use pl_model_wire::completion::stream::event::{ModelBlockKind, ModelStreamEvent};
use pl_model_wire::{
    completion::{CompletionRequest, Message, MessageContent, MessageRole},
    model::{ModelDefinition, ModelTransportProfile},
};
use pl_provider_fixture::{FixtureServer, Protocol, Reply, Step, responses_text};
use serde_json::json;
use std::sync::Arc;
use std::time::Duration;
use tokio::io::{AsyncReadExt, AsyncWriteExt};

#[tokio::test]
async fn responses_terminal_is_required_before_committing_a_tool_batch() {
    use pl_model_runtime::runtime::{ThreadModel, model_failure_receipt};
    use pl_model_types::{
        context::{ContextContent, ContextRecord, ContextSnapshot, ContextSource},
        model::{CacheScopeId, Model, ModelRequest, ModelToolDeclaration, ToolCallMode},
    };
    use pl_provider_fixture::{RealtimeToolCall, responses_text_and_tool_calls};

    for (terminal, expected_code) in [
        ("completed", None),
        ("incomplete", Some("interrupted")),
        ("failed", Some("insufficient_quota")),
    ] {
        let mut events = responses_text_and_tool_calls(
            "observed text",
            "partial",
            "http-model",
            &[RealtimeToolCall {
                item_id: "fc_1",
                call_id: "call_1",
                name: "lookup",
                arguments: "{}".into(),
            }],
        );
        let last = events.last_mut().unwrap();
        last["type"] = json!(format!("response.{terminal}"));
        last["response"]["status"] = json!(terminal);
        if terminal == "incomplete" {
            last["response"]["incomplete_details"] = json!({"reason":"interrupted"});
        } else if terminal == "failed" {
            last["response"]["error"] = json!({"code":"insufficient_quota","message":"no quota"});
        }
        let fixture = FixtureServer::start(vec![Step::prompt(
            Protocol::ResponsesHttp,
            "continue",
            0,
            Reply::Sse(events),
        )])
        .await
        .unwrap();
        let model = ThreadModel::new(runtime(fixture.base_url(), false), None);
        let mut session = model.open_session().await.unwrap();
        let result = session
            .prepare(ModelRequest {
                stream: None,
                thread_id: "thread".into(),
                cache_scope_id: CacheScopeId::for_thread("thread"),
                turn_id: "turn".into(),
                attempt_id: "attempt".into(),
                context: ContextSnapshot {
                    revision: 1,
                    records: vec![ContextRecord {
                        id: "input".into(),
                        turn_id: Some("turn".into()),
                        source: ContextSource::User,
                        content: vec![ContextContent::Text {
                            text: "continue".into(),
                        }],
                        tool_data: Default::default(),
                        tool_calls: Vec::new(),
                    }]
                    .into(),
                },
                tools: vec![ModelToolDeclaration {
                    tool_id: "lookup-tool".into(),
                    definition: pl_agent_tool::ToolDefinition::json(
                        "lookup",
                        "Look up an item",
                        json!({"type":"object"}),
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
            })
            .await
            .unwrap()
            .execute()
            .await;
        if let Some(expected_code) = expected_code {
            // A done function item is only observation. An error exit cannot hand Core
            // the ModelStepOutput that it needs to commit an executable tool batch.
            let Err(error) = result else {
                panic!("{terminal} produced executable model output")
            };
            let receipt = model_failure_receipt(&error).unwrap().unwrap();
            assert_eq!(
                receipt.provider_failure.unwrap().code.as_deref(),
                Some(expected_code)
            );
            assert_eq!(receipt.accounting.usage.output_tokens, Some(4));
            assert!(
                receipt
                    .partial_progress
                    .unwrap()
                    .parts()
                    .iter()
                    .any(|part| part.text() == "observed text")
            );
        } else {
            let output = result.unwrap();
            assert_eq!(output.tool_calls.len(), 1);
            assert_eq!(output.tool_calls[0].tool_id, "lookup-tool");
            assert_eq!(output.usage.output_tokens, Some(4));
        }
        session.close().await.unwrap();
        assert_eq!(fixture.finish().await.unwrap().len(), 1);
    }
}

fn request() -> CompletionRequest {
    CompletionRequest::builder()
        .messages(vec![Message {
            role: MessageRole::User,
            content: MessageContent::text("continue"),
            presentation: Default::default(),
            reasoning_content: None,
            tool_calls: None,
            tool_result: None,
            metadata: Default::default(),
        }])
        .build()
}

fn runtime(base: String, native: bool) -> ModelRuntime {
    let mut endpoint = pl_model_openai::endpoint::compatible_endpoint("fixture", base);
    endpoint.service_capabilities.remote_compaction = native;
    runtime_with_endpoint(endpoint)
}

fn runtime_with_endpoint(endpoint: pl_model_wire::protocol::ProtocolEndpoint) -> ModelRuntime {
    let mut model = ModelDefinition::compatible("http-model");
    model
        .extra
        .binding
        .set_transport(ModelTransportProfile::responses_http());
    model.extra.capabilities.web_search = true;
    ModelRuntime::bind_with_files(
        "fixture",
        endpoint,
        model,
        &pl_model_openai_wire::OPENAI_WIRE_CODEC,
        pl_model_openai::adapter::COMPATIBLE_ADAPTER.error_policy,
        &pl_model_openai_wire::files::OpenAiFiles::new(),
    )
    .unwrap()
}

type Chunk = (Vec<u8>, tokio::sync::oneshot::Sender<()>);

async fn server() -> (
    String,
    tokio::sync::mpsc::Sender<Chunk>,
    tokio::task::JoinHandle<()>,
) {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}/v1", listener.local_addr().unwrap());
    let (send, mut chunks) = tokio::sync::mpsc::channel::<Chunk>(1);
    let task = tokio::spawn(async move {
        let (mut socket, _) = listener.accept().await.unwrap();
        // Small virtual-time fragments must reach the peer immediately rather
        // than waiting for TCP's wall-clock delayed-ACK/Nagle interval.
        socket.set_nodelay(true).unwrap();
        let mut request = Vec::new();
        loop {
            let mut buffer = [0; 4096];
            let count = socket.read(&mut buffer).await.unwrap();
            assert_ne!(count, 0);
            request.extend_from_slice(&buffer[..count]);
            if let Some(end) = request.windows(4).position(|w| w == b"\r\n\r\n") {
                let headers = String::from_utf8_lossy(&request[..end]).to_ascii_lowercase();
                let length = headers
                    .lines()
                    .find_map(|line| line.strip_prefix("content-length: "))
                    .unwrap()
                    .parse::<usize>()
                    .unwrap();
                if request.len() >= end + 4 + length {
                    break;
                }
            }
        }
        socket.write_all(b"HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nTransfer-Encoding: chunked\r\nConnection: close\r\n\r\n").await.unwrap();
        while let Some((bytes, ack)) = chunks.recv().await {
            socket
                .write_all(format!("{:x}\r\n", bytes.len()).as_bytes())
                .await
                .unwrap();
            socket.write_all(&bytes).await.unwrap();
            socket.write_all(b"\r\n").await.unwrap();
            socket.flush().await.unwrap();
            ack.send(()).unwrap();
        }
        socket.write_all(b"0\r\n\r\n").await.unwrap();
    });
    (base, send, task)
}

async fn send(sender: &tokio::sync::mpsc::Sender<Chunk>, bytes: Vec<u8>) {
    let (ack, received) = tokio::sync::oneshot::channel();
    sender.send((bytes, ack)).await.unwrap();
    received.await.unwrap();
}

#[tokio::test]
async fn fragmented_completion_and_native_compaction_survive_active_reads_beyond_300_seconds() {
    for native in [false, true] {
        let (base, sender, server) = server().await;
        let runtime = runtime(base, native);
        let (context, received) = observed(ModelSession::default());
        let invocation = tokio::spawn(async move {
            if native {
                let response = runtime
                    .compaction()
                    .unwrap()
                    .checkpoint(request(), context)
                    .await
                    .unwrap();
                assert!(matches!(
                    response.item,
                    pl_model_wire::completion::ModelContextItem::Compaction { .. }
                ));
            } else {
                assert_eq!(
                    runtime
                        .complete(request(), context)
                        .await
                        .unwrap()
                        .content
                        .as_deref(),
                    Some("warmfragmented")
                );
            }
        });
        let warm = responses_text("warm", "active", "http-model");
        send(
            &sender,
            warm[..3]
                .iter()
                .map(|event| format!("data: {event}\n\n"))
                .collect::<String>()
                .into_bytes(),
        )
        .await;
        tokio::time::timeout(Duration::from_secs(5), received.notified())
            .await
            .unwrap();
        for delta in ["frag", "men", "te", "d"] {
            tokio::time::pause();
            tokio::time::advance(Duration::from_secs(100)).await;
            tokio::time::resume();
            assert!(
                !invocation.is_finished(),
                "an active response exceeded its idle budget"
            );

            let event =
                json!({"type":"response.output_text.delta","item_id":"message-1","delta":delta});
            let data = format!("data: {event}\n\n").into_bytes();
            let (prefix, suffix) = data.split_at(data.len() / 2);
            send(&sender, prefix.to_vec()).await;
            send(&sender, suffix.to_vec()).await;
            tokio::time::timeout(Duration::from_secs(5), received.notified())
                .await
                .unwrap();
        }
        if native {
            let checkpoint = json!({"type":"response.output_item.done","item":{"type":"compaction","encrypted_content":"checkpoint"}});
            send(&sender, format!("data: {checkpoint}\n\n").into_bytes()).await;
        }
        let completed = if native {
            json!({"type":"response.completed","response":{"id":"active","usage":{"input_tokens":2,"output_tokens":1}}})
        } else {
            responses_text("warmfragmented", "active", "http-model")
                .pop()
                .unwrap()
        };
        send(&sender, format!("data: {completed}\n\n").into_bytes()).await;
        drop(sender);
        tokio::time::timeout(Duration::from_secs(5), invocation)
            .await
            .unwrap()
            .unwrap();
        server.await.unwrap();
    }
}

#[tokio::test]
async fn session_close_cancels_an_active_http_body_and_seals_admission() {
    let mut events = responses_text("observed", "closing", "http-model");
    events.pop();
    let fixture = FixtureServer::start(vec![Step::prompt(
        Protocol::ResponsesHttp,
        "continue",
        0,
        Reply::HangingSse(events),
    )])
    .await
    .unwrap();
    let runtime = runtime(fixture.base_url(), false);
    let session = ModelSession::default();
    let (context, received) = observed(session.clone());
    let caller_cancellation = tokio_util::sync::CancellationToken::new();
    let context = context.with_cancellation(Some(caller_cancellation.clone()));
    let invocation = tokio::spawn({
        let runtime = runtime.clone();
        async move { runtime.complete(request(), context).await }
    });
    tokio::time::timeout(Duration::from_secs(5), received.notified())
        .await
        .unwrap();
    tokio::time::timeout(Duration::from_secs(2), session.close())
        .await
        .unwrap()
        .unwrap();
    let failure = invocation.await.unwrap().unwrap_err();
    assert!(failure.is_cancelled());
    assert!(
        !caller_cancellation.is_cancelled(),
        "session close must not cancel the caller's token"
    );
    assert!(
        runtime
            .complete(request(), ModelInvocationContext::new(session))
            .await
            .is_err()
    );
    assert_eq!(fixture.finish().await.unwrap().len(), 1);
}

#[tokio::test]
async fn http_read_idle_is_bounded_and_preserves_an_unsafe_attempt_without_replay() {
    let mut events = responses_text("remote work", "idle", "http-model");
    events.pop();
    let fixture = FixtureServer::start(vec![Step::prompt(
        Protocol::ResponsesHttp,
        "continue",
        0,
        Reply::HangingSse(events),
    )])
    .await
    .unwrap();
    let runtime = runtime(fixture.base_url(), false);
    let mut input = request();
    input
        .tools
        .push(pl_model_wire::completion::ToolSpec::WebSearch {
            options: pl_model_wire::completion::HostedWebSearchOptions::OpenAi {
                external_web_access: false,
                indexed_web_access: None,
                filters: None,
                user_location: None,
                search_context_size: None,
                search_content_types: None,
            },
        });
    let (context, received) = observed(ModelSession::default());
    let invocation = tokio::spawn(async move { runtime.complete(input, context).await });
    tokio::time::timeout(Duration::from_secs(5), received.notified())
        .await
        .unwrap();
    tokio::time::pause();
    tokio::time::advance(pl_model_wire::transport::HTTP_REQUEST_TIMEOUT - Duration::from_secs(1))
        .await;
    assert!(!invocation.is_finished());
    tokio::time::advance(Duration::from_secs(2)).await;
    tokio::time::resume();
    let failure = tokio::time::timeout(Duration::from_secs(5), invocation)
        .await
        .unwrap()
        .unwrap()
        .unwrap_err();
    assert!(
        failure
            .source
            .provider_failure_ref()
            .is_some_and(
                |failure| failure.kind == pl_protocol::ProviderFailureKind::Transport
                    && failure.retry.is_retryable()
            )
    );
    assert!(!failure.is_cancelled());
    assert_eq!(fixture.finish().await.unwrap().len(), 1);
}

#[tokio::test]
async fn independent_routes_charge_the_same_run_once_per_submitted_inference() {
    use pl_model_runtime::runtime::{RunBudget, RunBudgetExceeded};
    use std::num::{NonZeroU32, NonZeroU64};

    for (budget, expected) in [
        (
            RunBudget::new(NonZeroU32::new(2), None),
            RunBudgetExceeded::Inferences,
        ),
        (
            RunBudget::new(None, None).with_max_output_tokens(NonZeroU64::new(10).unwrap()),
            RunBudgetExceeded::OutputTokens,
        ),
    ] {
        let fixture = FixtureServer::start(
            (0..2)
                .map(|index| {
                    Step::prompt(
                        Protocol::ResponsesHttp,
                        "continue",
                        index,
                        Reply::Sse(responses_text("done", "ok", "http-model")),
                    )
                })
                .collect(),
        )
        .await
        .unwrap();
        let run = || {
            let route = runtime(fixture.base_url(), false).with_run_budget(budget.clone());
            async move {
                route
                    .complete(
                        request(),
                        ModelInvocationContext::new(ModelSession::default()),
                    )
                    .await
            }
        };
        // Each response reports 5 output tokens, including its reasoning tokens.
        for _ in 0..2 {
            let response = run().await.unwrap();
            assert_eq!(response.accounting.usage.output_tokens, Some(5));
            assert_eq!(budget.exceeded(), None);
        }
        let denied = run().await.unwrap_err();
        assert!(denied.settlements.is_empty());
        assert_eq!(budget.exceeded(), Some(expected));
        assert_eq!(fixture.finish().await.unwrap().len(), 2);
    }
}

#[tokio::test]
async fn invalid_authentication_headers_do_not_settle_an_unsent_inference() {
    let fixture = FixtureServer::start(Vec::new()).await.unwrap();
    let mut endpoint =
        pl_model_openai::endpoint::compatible_endpoint("fixture", fixture.base_url());
    endpoint.bearer_token = Some("invalid\nheader".into());
    let failure = runtime_with_endpoint(endpoint)
        .complete(
            request(),
            ModelInvocationContext::new(ModelSession::default()),
        )
        .await
        .unwrap_err();
    assert_eq!(fixture.recorded().len(), 0);
    assert!(matches!(
        *failure.source,
        pl_protocol::PureError::ConfigError(_)
    ));
    assert!(
        failure.settlements.is_empty(),
        "an invalid local header never reached transport"
    );
}

#[tokio::test]
async fn cancellation_during_authentication_does_not_settle_an_unsent_inference() {
    use pl_protocol::credential::{BearerCredential, EndpointAuthorization, TokenFuture};
    struct BlockingCredential(Arc<tokio::sync::Notify>);
    impl BearerCredential for BlockingCredential {
        fn registration_id(&self) -> &str {
            "fixture-credential"
        }
        fn workspace_id(&self) -> Option<&str> {
            None
        }
        fn token<'a>(&'a self, _: &'a str) -> TokenFuture<'a> {
            Box::pin(async move {
                self.0.notify_one();
                std::future::pending().await
            })
        }
    }
    let fixture = FixtureServer::start(Vec::new()).await.unwrap();
    let entered = Arc::new(tokio::sync::Notify::new());
    let mut endpoint =
        pl_model_openai::endpoint::compatible_endpoint("fixture", fixture.base_url());
    endpoint.authorization = Some(EndpointAuthorization::new(BlockingCredential(
        entered.clone(),
    )));
    let cancellation = tokio_util::sync::CancellationToken::new();
    let context = ModelInvocationContext::new(ModelSession::default())
        .with_cancellation(Some(cancellation.clone()));
    let runtime = runtime_with_endpoint(endpoint);
    let running = tokio::spawn(async move { runtime.complete(request(), context).await });
    tokio::time::timeout(Duration::from_secs(5), entered.notified())
        .await
        .unwrap();
    cancellation.cancel();
    let failure = running.await.unwrap().unwrap_err();
    assert_eq!(fixture.recorded().len(), 0);
    assert!(failure.is_cancelled());
    assert!(
        failure.settlements.is_empty(),
        "credential acquisition never reached transport"
    );
}

#[tokio::test]
async fn completed_response_without_usage_keeps_the_sample_unknown() {
    use pl_model_types::model::ApiCallEvent;
    use pl_model_wire::completion::CompletionTraceContext;

    let mut events = responses_text("complete", "no-usage", "http-model");
    events.last_mut().unwrap()["response"]
        .as_object_mut()
        .unwrap()
        .remove("usage");
    let fixture = FixtureServer::start(vec![Step::prompt(
        Protocol::ResponsesHttp,
        "continue",
        0,
        Reply::Sse(events),
    )])
    .await
    .unwrap();
    let mut response = runtime(fixture.base_url(), false)
        .complete(
            request(),
            ModelInvocationContext::new(ModelSession::default()).with_trace_metadata(
                CompletionTraceContext {
                    session_id: "thread".into(),
                    turn_id: "turn".into(),
                    inference_id: "attempt".into(),
                },
            ),
        )
        .await
        .unwrap();
    assert_eq!(response.content.as_deref(), Some("complete"));
    assert!(!response.usage_is_terminal);
    assert_eq!(response.accounting.usage, Default::default());
    assert_eq!(response.settlements.len(), 1);
    let receipt = pl_model_runtime::runtime::model_sub_attempt_receipt(&ApiCallEvent {
        turn_id: None,
        attempt_id: "attempt".into(),
        generation: 0,
        payload: response.settlements.pop().unwrap(),
    })
    .unwrap();
    assert!(!receipt.billing.attempt.unwrap().usage_is_terminal);
    assert_eq!(receipt.billing.accounting.usage, Default::default());
    fixture.finish().await.unwrap();
}

#[tokio::test]
async fn oversized_sse_event_fails_before_unbounded_json_accumulation_or_retry() {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}/v1", listener.local_addr().unwrap());
    let server = tokio::spawn(async move {
        let (mut socket, _) = listener.accept().await.unwrap();
        let mut request = Vec::new();
        loop {
            let mut buffer = [0; 4096];
            let count = socket.read(&mut buffer).await.unwrap();
            if count == 0 {
                break;
            }
            request.extend_from_slice(&buffer[..count]);
            if request.windows(4).any(|w| w == b"\r\n\r\n") {
                break;
            }
        }
        socket
            .write_all(
                b"HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nConnection: close\r\n\r\n",
            )
            .await
            .unwrap();
        let prefix = b"data: {\"type\":\"response.output_text.delta\",\"item_id\":\"message-1\",\"delta\":\"";
        let _ = socket.write_all(prefix).await;
        let chunk = [b'X'; 65_536];
        for _ in 0..1024 {
            if socket.write_all(&chunk).await.is_err() {
                return;
            }
        }
        let _ = socket.write_all(b"\"}\n\n").await;
    });
    let failure = runtime(base, false)
        .complete(
            request(),
            ModelInvocationContext::new(ModelSession::default()),
        )
        .await
        .unwrap_err();
    let failure = failure
        .source
        .provider_failure_ref()
        .expect("oversized provider frame");
    assert_eq!(failure.kind, pl_protocol::ProviderFailureKind::Protocol);
    assert_eq!(failure.retry, pl_protocol::RetryDisposition::Permanent);
    server.abort();
    let _ = server.await;
}

fn observed(session: ModelSession) -> (ModelInvocationContext, Arc<tokio::sync::Notify>) {
    let observed = Arc::new(tokio::sync::Notify::new());
    let ready = Arc::clone(&observed);
    let context = ModelInvocationContext::new(session).with_stream_observer(move |_, event| {
        if matches!(event, ModelStreamEvent::BlockDelta { kind: ModelBlockKind::Text { .. }, delta, .. } if !delta.is_empty()) {
            ready.notify_one();
        }
    });
    (context, observed)
}

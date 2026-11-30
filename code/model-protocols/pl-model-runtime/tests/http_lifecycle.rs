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
    ModelRuntime::bind(
        "fixture",
        endpoint,
        model,
        &pl_model_openai_wire::OPENAI_WIRE_CODEC,
        pl_model_openai::adapter::COMPATIBLE_ADAPTER.error_policy,
        None,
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
    tokio::time::advance(Duration::from_secs(179)).await;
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
async fn retry_publishes_each_api_call_without_waiting_for_a_consumer() {
    use pl_core::model::{ApiCallEvent, Model};
    use pl_core::thread::{ApiCallEventSink, ThreadHandle};

    #[derive(Debug)]
    struct Sink(tokio::sync::mpsc::Sender<ApiCallEvent>);
    impl ApiCallEventSink for Sink {
        fn publish(&self, event: ApiCallEvent) {
            self.0
                .try_send(event)
                .expect("two unconsumed call events fit");
        }
    }

    let failed = json!({
        "type":"response.failed", "response":{"id":"failed", "status":"failed",
            "usage":{"input_tokens":11,"output_tokens":3,"total_tokens":14},
            "error":{"code":"upstream_error","message":"transient","retry_after_ms":1}},
    });
    let mut recovered = responses_text("recovered", "success", "http-model");
    recovered.last_mut().unwrap()["response"]["usage"] =
        json!({"input_tokens":5,"output_tokens":3,"total_tokens":8});
    let fixture = FixtureServer::start(vec![
        Step::prompt(
            Protocol::ResponsesHttp,
            "continue",
            0,
            Reply::Sse(vec![failed]),
        ),
        Step::prompt(
            Protocol::ResponsesHttp,
            "continue",
            1,
            Reply::Sse(recovered),
        ),
    ])
    .await
    .unwrap();
    let runtime = runtime(fixture.base_url(), false);
    let model = pl_model_runtime::runtime::ThreadModel::new(runtime.clone(), None);
    let owner =
        ThreadHandle::start("api-calls".into(), model.open_session().await.unwrap()).unwrap();
    let (sender, mut receiver) = tokio::sync::mpsc::channel(2);
    owner.install_api_call_sink(Arc::new(Sink(sender)));
    let port = owner.begin_auxiliary_model_call(None).await.unwrap();
    let session = ModelSession::default();
    let context = ModelInvocationContext::new(session.clone()).with_call_port("title", port);
    let response =
        tokio::time::timeout(Duration::from_secs(5), runtime.complete(request(), context))
            .await
            .unwrap()
            .unwrap();
    assert_eq!(response.content.as_deref(), Some("recovered"));
    let mut ids = Vec::new();
    for (generation, tokens) in [(0, 14), (1, 8)] {
        let event = receiver.try_recv().unwrap();
        let receipt = pl_model_runtime::runtime::model_sub_attempt_receipt(&event).unwrap();
        assert_eq!(receipt.generation, generation);
        assert_eq!(receipt.billing.accounting.usage.total_tokens, Some(tokens));
        ids.push(receipt.billing.inference_id);
    }
    assert_ne!(ids[0], ids[1]);
    session.close().await.unwrap();
    owner.close().await.unwrap();
    assert_eq!(fixture.finish().await.unwrap().len(), 2);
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
    use pl_core::model::ApiCallEvent;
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
async fn context_compaction_resumes_the_original_retry_budget() {
    use pl_core::context::{ContextContent, ContextRecord, ContextSource};
    use pl_core::model::{CancellationToken, Model};
    use pl_core::thread::{
        ContextReplacementReason, ModelStepLimit, ReplaceContext, ThreadError, ThreadHandle,
        TurnInput,
        context_preparation::{
            ContextPreparation, ContextPreparationHook, ContextPreparationRequest, ContextPreparer,
        },
    };

    #[derive(Debug)]
    struct RemoveOldInput;
    impl ContextPreparationHook for RemoveOldInput {
        async fn before_step(&self, request: ContextPreparationRequest) -> ContextPreparation {
            if !request.force_compaction {
                return ContextPreparation::Unchanged;
            }
            let records = request
                .committed_context
                .records
                .iter()
                .filter(|record| record.turn_id.is_some())
                .cloned()
                .collect();
            ContextPreparation::Prepared {
                inputs: Default::default(),
                instruction_binding: None,
                rejected_mutations: Vec::new(),
                replacement: Some(ReplaceContext {
                    expected_revision: request.committed_context.revision,
                    reason: ContextReplacementReason::Compaction,
                    records,
                }),
                facts: request.current_facts.to_vec(),
                mutations: Vec::new(),
                excluded_tool_ids: Vec::new(),
            }
        }
    }

    let fixture = FixtureServer::start((0..6).map(|index| {
        let code = if index == 4 { "context_length_exceeded" } else { "rate_limit_exceeded" };
        Step::prompt(Protocol::ResponsesHttp, "continue", index, Reply::Sse(vec![json!({
            "type": "error", "error": {"code": code, "message": code, "retry_after_ms": 0},
        })]))
    }).collect()).await.unwrap();
    let route = runtime(fixture.base_url(), false);
    let assembled = ModelRuntime::bind(
        route.account_id(),
        route.endpoint().clone(),
        route.model().clone(),
        &pl_model_openai_wire::OPENAI_WIRE_CODEC,
        pl_model_openai::adapter::ADAPTER.error_policy,
        None,
    )
    .unwrap();
    let model = pl_model_runtime::runtime::ThreadModel::new(assembled, None);
    let thread =
        ThreadHandle::start("context-budget".into(), model.open_session().await.unwrap()).unwrap();
    thread
        .replace_context(ReplaceContext {
            expected_revision: 0,
            reason: ContextReplacementReason::Rebuild,
            records: vec![ContextRecord {
                tool_data: Default::default(),
                id: "old-input".into(),
                turn_id: None,
                source: ContextSource::User,
                content: vec![ContextContent::Text {
                    text: "old context ".repeat(200).into(),
                }],
                tool_calls: Vec::new(),
            }],
        })
        .await
        .unwrap();
    thread
        .set_context_preparation(Some(ContextPreparer::new(RemoveOldInput)))
        .await
        .unwrap();
    let result = tokio::time::timeout(
        Duration::from_secs(10),
        thread.run_turn(TurnInput {
            turn_id: "context-turn".into(),
            attempt_prefix: "context-attempt".into(),
            content: vec![ContextContent::Text {
                text: "continue".into(),
            }],
            max_model_steps: ModelStepLimit::Limited(3.try_into().unwrap()),
            cancellation: CancellationToken::new(),
        }),
    )
    .await
    .unwrap()
    .unwrap_err();
    let ThreadError::Model(error) = result else {
        panic!("unexpected result: {result:?}");
    };
    let receipt = pl_model_runtime::runtime::model_failure_receipt(&error)
        .unwrap()
        .unwrap();
    assert_eq!(
        receipt.recovery_stop,
        Some(pl_model_runtime::runtime::ModelRecoveryStopReason::BudgetExhausted)
    );
    assert_eq!(receipt.retry_count, Some(5));
    assert_eq!(fixture.finish().await.unwrap().len(), 6);
    thread.close().await.unwrap();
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

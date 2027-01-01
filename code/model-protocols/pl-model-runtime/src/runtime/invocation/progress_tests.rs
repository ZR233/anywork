use crate::runtime::{ModelInvocationContext, ModelRuntime, ModelSession};
use codex_socket::{WebSocketStream, tungstenite::Message as WsMessage};
use futures::{SinkExt, StreamExt};
use pl_model_types::model::{
    ModelMemberError, ModelMemberObservation, ModelMemberObserver, ModelStreamSender,
};
use pl_model_wire::completion::stream::event::ModelStreamEvent;
use pl_model_wire::completion::{
    CompletionFailure, CompletionRequest, CompletionResponse, Message, MessageContent, MessageRole,
};
use pl_model_wire::config::{
    AccountId, AgentRoleId, RemoteCompactionPolicy, ResolvedCompactionMode, ResolvedModelRoute,
};
use pl_model_wire::model::{
    BillingContext, BillingPolicy, CanonicalModelId, CatalogModel, ModelTransportProfile,
};
use pl_provider_fixture::protocol::responses as wire;
use pl_provider_fixture::responses_text;
use serde_json::{Value, json};
use std::{sync::Arc, time::Duration};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::{Notify, mpsc};

#[tokio::test]
async fn first_progress_deadline_includes_waiting_for_http_headers() {
    for explicit in [None, Some(15), Some(300), Some(600)] {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base = format!("http://{}/v1", listener.local_addr().unwrap());
        let (sent, received) = tokio::sync::oneshot::channel();
        let server = tokio::spawn(async move {
            let mut socket = accept_http(&listener).await;
            sent.send(()).unwrap();
            let mut bytes = [0; 1];
            let _ = socket.read(&mut bytes).await;
        });
        let runtime = runtime(base, false, explicit);
        let mut invocation = tokio::spawn(async move {
            runtime
                .complete(
                    request(),
                    ModelInvocationContext::new(ModelSession::default()),
                )
                .await
        });
        received.await.unwrap();
        let budget = explicit.unwrap_or(120);
        tick(budget - 1).await;
        assert!(
            !invocation.is_finished(),
            "first budget expired too early: {explicit:?}"
        );
        tick(2).await;
        let outcome = tokio::time::timeout(Duration::from_millis(100), &mut invocation).await;
        invocation.abort();
        server.abort();
        let failure = outcome
            .expect("no HTTP headers: first progress must time out at the configured deadline")
            .unwrap()
            .unwrap_err();
        assert_timeout(
            &failure,
            pl_protocol::ProviderFailureStage::Request,
            "header deadline",
        );
    }
}

#[tokio::test]
async fn first_progress_timeout_before_any_sse_event_preserves_the_http_request_id() {
    let harness = Harness::start(false, None, None).await;
    // Let the loopback HTTP head reach the client without delivering a model frame.
    tokio::time::sleep(Duration::from_millis(5)).await;
    tick(121).await;
    harness.failure("first progress timeout").await;
}

#[tokio::test]
async fn keepalives_and_empty_states_do_not_renew_first_or_subsequent_progress() {
    for websocket in [false, true] {
        for progressed in [false, true] {
            let mut harness = Harness::start(websocket, None, None).await;
            harness.warm(progressed).await;
            let budget = if progressed || websocket { 300 } else { 120 };
            for _ in 0..2 {
                tick(budget / 3).await;
                harness.peer.keepalive().await;
                harness
                    .send(wire::created("active", Some("progress-model")))
                    .await;
                harness
                    .until(|event| matches!(event, ModelStreamEvent::ResponseStarted { .. }))
                    .await;
                harness
                    .send(wire::text_delta("message-1", None, None, ""))
                    .await;
                harness.until(|event| matches!(event, ModelStreamEvent::BlockDelta { delta, .. } if delta.is_empty())).await;
                assert!(
                    !harness.invocation.is_finished(),
                    "empty event changed the budget"
                );
            }
            tick(budget / 3 + 1).await;
            harness
                .failure(if progressed {
                    "idle timeout"
                } else {
                    "first progress timeout"
                })
                .await;
        }
    }
}

#[tokio::test]
async fn response_headers_do_not_start_a_fresh_first_progress_budget() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}/v1", listener.local_addr().unwrap());
    let runtime = runtime(base, false, None);
    let mut invocation = tokio::spawn(async move {
        runtime
            .complete(
                request(),
                ModelInvocationContext::new(ModelSession::default()),
            )
            .await
    });
    let mut socket = accept_http(&listener).await;
    tick(100).await;
    assert!(!invocation.is_finished());
    http_headers(&mut socket).await;
    let mut peer = Peer::Http(socket);
    peer.send(
        json!({"type":"response.created","response":{"id":"active","model":"progress-model"}}),
    )
    .await;
    tokio::time::sleep(Duration::from_millis(5)).await;
    tick(21).await;
    let failure = tokio::time::timeout(Duration::from_millis(100), &mut invocation).await;
    invocation.abort();
    assert_timeout(
        &failure
            .expect("response headers must not reset the first budget")
            .unwrap()
            .unwrap_err(),
        pl_protocol::ProviderFailureStage::Stream,
        "first progress timeout",
    );
}

#[tokio::test]
async fn slow_progress_has_no_total_limit_but_stalls_use_the_subsequent_budget() {
    for websocket in [false, true] {
        for explicit in [None, Some(15), Some(300), Some(600)] {
            let mut harness = Harness::start(websocket, explicit, None).await;
            harness.warm(true).await;
            let budget = explicit.unwrap_or(300);
            for _ in 0..4 {
                tick(budget - 1).await;
                assert!(
                    !harness.invocation.is_finished(),
                    "slow active stream timed out: {explicit:?}"
                );
                harness
                    .send(wire::text_delta("message-1", None, None, "more"))
                    .await;
                harness.until(|event| matches!(event, ModelStreamEvent::BlockDelta { delta, .. } if delta == "more")).await;
            }
            tick(budget - 1).await;
            assert!(!harness.invocation.is_finished());
            tick(2).await;
            harness.failure("idle").await;
        }
    }
}

#[tokio::test]
async fn explicit_account_values_override_the_first_stream_budget_including_300() {
    for websocket in [false, true] {
        for explicit in [15, 300, 600] {
            let mut harness = Harness::start(websocket, Some(explicit), None).await;
            harness.warm(false).await;
            tick(explicit - 1).await;
            assert!(
                !harness.invocation.is_finished(),
                "explicit {explicit} lost before first progress"
            );
            tick(2).await;
            harness.failure("first").await;
        }
    }
}

#[tokio::test]
async fn reasoning_and_tool_argument_deltas_renew_progress() {
    for websocket in [false, true] {
        for tool in [false, true] {
            let mut harness = Harness::start(websocket, None, None).await;
            harness.warm(false).await;
            for _ in 0..4 {
                tick(100).await;
                let event = if tool {
                    json!({"type":"response.function_call_arguments.delta","item_id":"tool-1","call_id":"call-1","delta":"x"})
                } else {
                    json!({"type":"response.reasoning_text.delta","item_id":"reason-1","content_index":0,"delta":"thinking"})
                };
                harness.send(event).await;
                harness
                    .until(|event| event.first_output_source().is_some())
                    .await;
                assert!(!harness.invocation.is_finished());
            }
            tick(301).await;
            harness.failure("idle").await;
        }
    }
}

#[tokio::test]
async fn local_reliable_member_backpressure_does_not_consume_remote_budget() {
    for websocket in [false, true] {
        let gate = BlockingAdmission::default();
        let sender = ModelStreamSender::detached(16 * 1024 * 1024).with_member_observer(
            gate.clone(),
            None,
            None,
        );
        let mut harness = Harness::start(websocket, None, Some(sender)).await;
        harness.warm(true).await;
        tokio::time::timeout(Duration::from_secs(1), gate.entered.notified())
            .await
            .unwrap();
        tick(1000).await;
        assert!(
            !harness.invocation.is_finished(),
            "local admission was treated as remote idle"
        );
        gate.release.notify_one();
        harness
            .send(wire::text_delta("message-1", None, None, "after"))
            .await;
        harness.until(|event| matches!(event, ModelStreamEvent::BlockDelta { delta, .. } if delta == "after")).await;
        let events = responses_text("warmafter", "active", "progress-model");
        for event in events.into_iter().skip(3) {
            harness.send(event).await;
        }
        let result = tokio::time::timeout(Duration::from_secs(1), &mut harness.invocation)
            .await
            .unwrap()
            .unwrap()
            .unwrap();
        assert_eq!(result.content.as_deref(), Some("warmafter"));
        harness.session.close().await.unwrap();
    }
}

#[tokio::test]
async fn partial_sse_bytes_do_not_count_as_first_progress() {
    let mut harness = Harness::start(false, None, None).await;
    harness.warm(false).await;
    tick(60).await;
    let Peer::Http(socket) = &mut harness.peer else {
        unreachable!()
    };
    socket.write_all(b"data: {").await.unwrap();
    tokio::time::sleep(Duration::from_millis(5)).await;
    tick(59).await;
    let Peer::Http(socket) = &mut harness.peer else {
        unreachable!()
    };
    socket.write_all(b"\\\"type\\\":").await.unwrap();
    tokio::time::sleep(Duration::from_millis(5)).await;
    assert!(!harness.invocation.is_finished());
    tick(2).await;
    harness.failure("first progress timeout").await;
}

#[tokio::test]
async fn terminal_without_text_satisfies_the_first_progress_deadline() {
    for websocket in [false, true] {
        let mut harness = Harness::start(websocket, None, None).await;
        harness.warm(false).await;
        tick(119).await;
        for event in responses_text("", "active", "progress-model")
            .into_iter()
            .skip(2)
        {
            harness.send(event).await;
        }
        let result = tokio::time::timeout(Duration::from_secs(1), &mut harness.invocation)
            .await
            .unwrap()
            .unwrap()
            .unwrap();
        assert!(result.content.as_deref().is_none_or(str::is_empty));
        harness.session.close().await.unwrap();
    }
}

#[derive(Debug, Default, Clone)]
struct BlockingAdmission {
    entered: Arc<Notify>,
    release: Arc<Notify>,
}

impl ModelMemberObserver for BlockingAdmission {
    fn admit<'a>(
        &'a self,
        observation: ModelMemberObservation,
        _: Option<&'a tokio_util::sync::CancellationToken>,
    ) -> futures::future::BoxFuture<'a, Result<(), ModelMemberError>> {
        Box::pin(async move {
            if matches!(observation, ModelMemberObservation::ContentAvailable { .. }) {
                self.entered.notify_one();
                self.release.notified().await;
            }
            Ok(())
        })
    }
}

struct Harness {
    peer: Peer,
    invocation: tokio::task::JoinHandle<Result<CompletionResponse, CompletionFailure>>,
    observed: mpsc::UnboundedReceiver<ModelStreamEvent>,
    session: ModelSession,
}

impl Harness {
    async fn start(
        websocket: bool,
        explicit: Option<u64>,
        members: Option<ModelStreamSender>,
    ) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base = format!("http://{}/v1", listener.local_addr().unwrap());
        let runtime = runtime(base, websocket, explicit);
        let session = ModelSession::default();
        let (send, observed) = mpsc::unbounded_channel();
        let context = ModelInvocationContext::new(session.clone())
            .with_stream(members)
            .with_stream_observer(move |_, event| {
                let _ = send.send(event.clone());
            });
        let invocation = tokio::spawn(async move { runtime.complete(request(), context).await });
        let peer = if websocket {
            let (socket, _) = listener.accept().await.unwrap();
            socket.set_nodelay(true).unwrap();
            let mut socket = codex_socket::accept_async(socket).await.unwrap();
            let message = socket.next().await.unwrap().unwrap();
            assert!(message.to_text().unwrap().contains("response.create"));
            Peer::WebSocket(Box::new(socket))
        } else {
            let mut socket = accept_http(&listener).await;
            http_headers(&mut socket).await;
            Peer::Http(socket)
        };
        Self {
            peer,
            invocation,
            observed,
            session,
        }
    }

    async fn warm(&mut self, progressed: bool) {
        let count = if progressed { 3 } else { 2 };
        for event in responses_text("warm", "active", "progress-model")
            .into_iter()
            .take(count)
        {
            self.send(event).await;
        }
        self.until(|event| {
            if progressed {
                event.first_output_source().is_some()
            } else {
                matches!(event, ModelStreamEvent::ResponseStarted { .. })
            }
        })
        .await;
    }

    async fn send(&mut self, event: Value) {
        self.peer.send(event).await;
    }

    async fn until(&mut self, predicate: impl Fn(&ModelStreamEvent) -> bool) {
        tokio::time::timeout(Duration::from_secs(1), async {
            while let Some(event) = self.observed.recv().await {
                if predicate(&event) {
                    return;
                }
            }
            panic!(
                "stream ended before observing expected event: {:?}",
                (&mut self.invocation).await
            );
        })
        .await
        .unwrap();
    }

    async fn failure(mut self, phase: &str) {
        let failure = tokio::time::timeout(Duration::from_millis(100), &mut self.invocation).await;
        self.invocation.abort();
        let failure = failure
            .expect("remote stall did not time out")
            .unwrap()
            .unwrap_err();
        assert_timeout(&failure, pl_protocol::ProviderFailureStage::Stream, phase);
        if matches!(self.peer, Peer::Http(_)) {
            assert_eq!(
                failure
                    .source
                    .provider_failure_ref()
                    .unwrap()
                    .context
                    .request_id
                    .as_deref(),
                Some("req-progress")
            );
        }
        self.session.close().await.unwrap();
    }
}

enum Peer {
    Http(TcpStream),
    WebSocket(Box<WebSocketStream<TcpStream>>),
}

impl Peer {
    async fn send(&mut self, event: Value) {
        match self {
            Self::Http(socket) => socket
                .write_all(format!("data: {event}\n\n").as_bytes())
                .await
                .unwrap(),
            Self::WebSocket(socket) => socket
                .send(WsMessage::Text(event.to_string().into()))
                .await
                .unwrap(),
        }
    }

    async fn keepalive(&mut self) {
        match self {
            Self::Http(socket) => socket.write_all(b": keepalive\n\ndata:\n\n").await.unwrap(),
            Self::WebSocket(socket) => socket
                .send(WsMessage::Ping(Vec::new().into()))
                .await
                .unwrap(),
        }
    }
}

async fn accept_http(listener: &TcpListener) -> TcpStream {
    let (mut socket, _) = listener.accept().await.unwrap();
    socket.set_nodelay(true).unwrap();
    let mut request = Vec::new();
    loop {
        let mut bytes = [0; 4096];
        let count = socket.read(&mut bytes).await.unwrap();
        assert_ne!(count, 0);
        request.extend_from_slice(&bytes[..count]);
        if let Some(end) = request.windows(4).position(|w| w == b"\r\n\r\n") {
            let headers = String::from_utf8_lossy(&request[..end]).to_ascii_lowercase();
            let length: usize = headers
                .lines()
                .find_map(|line| line.strip_prefix("content-length: "))
                .unwrap()
                .parse()
                .unwrap();
            if request.len() >= end + 4 + length {
                break;
            }
        }
    }
    socket
}

async fn http_headers(socket: &mut TcpStream) {
    socket.write_all(b"HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nX-Request-ID: req-progress\r\nConnection: close\r\n\r\n").await.unwrap();
}

async fn tick(seconds: u64) {
    tokio::time::pause();
    tokio::time::advance(Duration::from_secs(seconds)).await;
    tokio::time::resume();
    // Allow loopback I/O and the invocation owner to run without auto-advancing
    // unrelated retry/protection timers while the runtime is paused.
    tokio::time::sleep(Duration::from_millis(5)).await;
}

fn assert_timeout(
    failure: &CompletionFailure,
    stage: pl_protocol::ProviderFailureStage,
    phase: &str,
) {
    let failure = failure.source.provider_failure_ref().unwrap();
    assert!(
        pl_model_wire::provider_error::is_timeout_failure(failure),
        "{failure:?}"
    );
    assert_eq!(failure.context.stage, stage);
    assert!(failure.message.contains(phase), "{failure:?}");
}

fn runtime(base: String, websocket: bool, explicit: Option<u64>) -> ModelRuntime {
    let endpoint = pl_model_openai::endpoint::compatible_endpoint("fixture", base);
    let mut model = CatalogModel::compatible("progress-model");
    model.spec.binding.set_transport(if websocket {
        ModelTransportProfile::responses_websocket()
    } else {
        ModelTransportProfile::responses_http()
    });
    model.spec.capabilities.web_search = true;
    let route = ResolvedModelRoute {
        billing_context: BillingContext {
            account_id: AccountId::new("fixture").unwrap(),
            account_model_id: None,
            model_identity: CanonicalModelId::new("fixture", "progress-model").unwrap(),
            started_at: 0,
            service_tier: None,
            standard_tariffs: vec![],
            billing_policy: BillingPolicy::Unknown,
        },
        account_id: AccountId::new("fixture").unwrap(),
        role: AgentRoleId::new("main").unwrap(),
        endpoint,
        context: model.resolve_context(
            None,
            pl_model_wire::model::AutoCompactDefaultPolicy::Bundled,
        ),
        model,
        effort: None,
        service_tier: None,
        response_idle_timeout: explicit.map(Duration::from_secs),
        remote_compaction_policy: RemoteCompactionPolicy::Auto,
        compaction_mode: ResolvedCompactionMode::TextSummary,
    };
    ModelRuntime::bind_route_with_files(
        route,
        &pl_model_openai_wire::OPENAI_WIRE_CODEC,
        pl_model_openai::adapter::COMPATIBLE_ADAPTER.error_policy,
        &pl_model_openai_wire::files::OpenAiFiles::new(),
    )
    .unwrap()
}

fn request() -> CompletionRequest {
    let mut request = CompletionRequest::builder()
        .messages(vec![Message {
            role: MessageRole::User,
            content: MessageContent::text("continue"),
            presentation: Default::default(),
            reasoning_content: None,
            tool_calls: None,
            tool_result: None,
            metadata: Default::default(),
        }])
        .build();
    // A hosted operation must never be replayed just to obtain a timeout receipt.
    request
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
    request
}

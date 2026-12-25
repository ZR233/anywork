use super::sse_framing::read_request;
use futures::{SinkExt, StreamExt};
use pl_model::{
    completion::{CompletionRequest, Message, MessageContent, MessageRole},
    model::{ModelDefinition, ModelTransportProfile},
    runtime::{ModelInvocationContext, ModelRuntime, ModelSession},
};
use pl_protocol::{ProviderFailureKind, ProviderFailureStage, ProviderRecovery};
use pl_provider_fixture::{FixtureServer, Protocol, Reply, Step, WebSocketAction, responses_text};
use pretty_assertions::assert_eq;
use serde_json::{Value, json};
use std::time::Duration;
use tokio::io::AsyncWriteExt;
use tokio::net::{TcpListener, TcpStream};
use tokio_tungstenite::{WebSocketStream, tungstenite::Message as WsMessage};
use tokio_util::sync::CancellationToken;

fn request(prompt: &str) -> CompletionRequest {
    CompletionRequest::builder()
        .messages(vec![Message {
            role: MessageRole::User,
            content: MessageContent::text(prompt),
            presentation: Default::default(),
            reasoning_content: None,
            tool_calls: None,
            tool_result: None,
            metadata: Default::default(),
        }])
        .build()
}

fn runtime(fixture: &FixtureServer) -> ModelRuntime {
    runtime_with_profile(fixture, ModelTransportProfile::responses_websocket())
}

fn runtime_with_profile(fixture: &FixtureServer, profile: ModelTransportProfile) -> ModelRuntime {
    loopback_runtime(fixture.base_url(), profile)
}

fn loopback_runtime(base: String, profile: ModelTransportProfile) -> ModelRuntime {
    let mut model = ModelDefinition::compatible("recovery-model");
    model.extra.binding.set_transport(profile);
    pl_model::runtime::new_with_account_id(
        "fixture",
        pl_model::protocol::providers::openai::endpoint(Some(base)),
        model,
    )
    .unwrap()
}

async fn accept_websocket(listener: &TcpListener) -> WebSocketStream<TcpStream> {
    let (socket, _) = listener.accept().await.unwrap();
    tokio_tungstenite::accept_async(socket).await.unwrap()
}

async fn websocket_request(socket: &mut WebSocketStream<TcpStream>) -> Value {
    let message = socket.next().await.unwrap().unwrap();
    serde_json::from_str(message.to_text().unwrap()).unwrap()
}

async fn websocket_events(
    socket: &mut WebSocketStream<TcpStream>,
    events: impl IntoIterator<Item = Value>,
) {
    for event in events {
        socket
            .send(WsMessage::Text(event.to_string().into()))
            .await
            .unwrap();
    }
}

async fn http_text(socket: &mut TcpStream, text: &str) {
    let body: String = responses_text(text, "http", "recovery-model")
        .into_iter()
        .map(|event| format!("data: {event}\n\n"))
        .collect();
    socket
        .write_all(
            format!(
                "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                body.len()
            )
            .as_bytes(),
        )
        .await
        .unwrap();
}

// An invalid RSV bit on an otherwise complete text frame. This goes through the
// real WS wire parser, unlike a fixture RawText event (valid WS, invalid JSON).
const INVALID_WIRE_FRAME: &[u8] = b"\xc1\x06secret";
// Announce a 128 MiB frame without allocating/sending its payload.
const OVER_CAPACITY_FRAME: &[u8] = b"\x81\x7f\x00\x00\x00\x00\x08\x00\x00\x00";

async fn assert_websocket_retired(socket: &mut WebSocketStream<TcpStream>) {
    use tokio_tungstenite::tungstenite::{Error, error::ProtocolError};
    let end = socket.next().await;
    assert!(
        matches!(
            &end,
            None | Some(Ok(WsMessage::Close(_)))
                | Some(Err(Error::Protocol(
                    ProtocolError::ResetWithoutClosingHandshake
                )))
        ) || matches!(&end, Some(Err(Error::Io(error))) if error.kind() == std::io::ErrorKind::ConnectionReset),
        "failed socket was not retired: {end:?}"
    );
}

#[tokio::test]
async fn invalid_wire_frame_recovers_full_input_and_switches_only_when_http_is_declared() {
    for supports_http in [true, false] {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base = format!("http://{}/v1", listener.local_addr().unwrap());
        let mut profile = ModelTransportProfile::responses_websocket();
        if !supports_http {
            profile.supported_connection_modes =
                vec![pl_model::protocol::ConnectionMode::WebSocket];
        }
        let server = async {
            let mut socket = accept_websocket(&listener).await;
            let first = websocket_request(&mut socket).await;
            let prefix = responses_text("one", "ws-first", "recovery-model");
            websocket_events(&mut socket, prefix).await;
            let second = websocket_request(&mut socket).await;
            assert_eq!(second["previous_response_id"], "ws-first");
            assert_eq!(second["input"].as_array().unwrap().len(), 1);
            websocket_events(&mut socket, interrupted_text("discard this output")).await;
            socket
                .get_mut()
                .write_all(INVALID_WIRE_FRAME)
                .await
                .unwrap();
            assert_websocket_retired(&mut socket).await;
            let replay = if supports_http {
                let (mut http, body) = read_request(&listener).await;
                http_text(&mut http, "recovered").await;
                let (mut next, _) = read_request(&listener).await;
                http_text(&mut next, "still HTTP").await;
                serde_json::from_slice::<Value>(&body).unwrap()
            } else {
                let mut replacement = accept_websocket(&listener).await;
                let replay = websocket_request(&mut replacement).await;
                websocket_events(
                    &mut replacement,
                    responses_text("recovered", "ws-new", "recovery-model"),
                )
                .await;
                // Keep the replacement alive until explicit session close.
                assert_websocket_retired(&mut replacement).await;
                replay
            };
            assert!(replay.get("previous_response_id").is_none());
            let input = replay["input"].as_array().unwrap();
            assert_eq!(input.len(), 3);
            assert_eq!(input[0], first["input"][0]);
            assert_eq!(input[1]["role"], "assistant");
            assert_eq!(input[1]["content"][0]["text"], "one");
            assert_eq!(input[2], second["input"][0]);
        };
        let client = async {
            let runtime = loopback_runtime(base, profile);
            let session = ModelSession::default();
            let first = runtime
                .complete(
                    request("first"),
                    ModelInvocationContext::new(session.clone()),
                )
                .await
                .unwrap();
            let mut next = request("first");
            next.append_response(&first).unwrap();
            next.input.extend(request("second").input);
            let recovered = runtime
                .complete(next, ModelInvocationContext::new(session.clone()))
                .await
                .unwrap();
            assert_eq!(recovered.content.as_deref(), Some("recovered"));
            assert_eq!(recovered.orchestration.transport_attempts, 2);
            assert_eq!(
                recovered.orchestration.http_fallbacks,
                u64::from(supports_http)
            );
            let [failed] = recovered.observation.failed.as_slice() else {
                panic!("expected exactly one discarded generation");
            };
            assert_eq!(
                failed
                    .parts
                    .iter()
                    .map(|part| part.text())
                    .collect::<String>(),
                "discard this output"
            );
            let decision =
                pl_model::runtime::model_recovery_decision(failed.recovery.as_ref().unwrap())
                    .unwrap();
            assert_eq!(decision.retry, 1);
            assert_eq!(decision.failure_kind, ProviderFailureKind::Transport);
            assert!(failed.message.contains("nonzero reserved bits"));
            assert!(!failed.message.contains("secret"));
            if supports_http {
                assert_eq!(decision.recovery, ProviderRecovery::HttpFallback);
                assert_eq!(decision.effective_wait_millis, 0);
                let next = runtime
                    .complete(
                        request("next"),
                        ModelInvocationContext::new(session.clone()),
                    )
                    .await
                    .unwrap();
                assert_eq!(next.content.as_deref(), Some("still HTTP"));
                assert_eq!(next.orchestration.transport_attempts, 1);
            } else {
                assert_eq!(decision.recovery, ProviderRecovery::None);
            }
            session.close().await.unwrap();
        };
        tokio::time::timeout(Duration::from_secs(5), async {
            tokio::join!(server, client)
        })
        .await
        .unwrap();
    }
}

#[tokio::test]
async fn wire_frame_recovery_does_not_replay_hosted_work_or_capacity_rejections() {
    for hosted in [true, false] {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base = format!("http://{}/v1", listener.local_addr().unwrap());
        let server = async {
            let mut socket = accept_websocket(&listener).await;
            let original = websocket_request(&mut socket).await;
            assert_eq!(original["input"][0]["content"][0]["text"], "fault");
            websocket_events(&mut socket, interrupted_text("partial")).await;
            let frame = if hosted {
                INVALID_WIRE_FRAME
            } else {
                OVER_CAPACITY_FRAME
            };
            socket.get_mut().write_all(frame).await.unwrap();
            assert_websocket_retired(&mut socket).await;
            if hosted {
                let (mut socket, body) = read_request(&listener).await;
                let next: Value = serde_json::from_slice(&body).unwrap();
                assert_eq!(next["input"][0]["content"][0]["text"], "next");
                http_text(&mut socket, "next succeeds").await;
            }
        };
        let client = async {
            let endpoint = pl_model::protocol::providers::openai::endpoint(Some(base));
            let mut model = ModelDefinition::compatible("recovery-model");
            model
                .extra
                .binding
                .set_transport(ModelTransportProfile::responses_websocket());
            model.extra.capabilities.tools.programmatic_tool_calling = true;
            let runtime =
                pl_model::runtime::new_with_account_id("fixture", endpoint, model).unwrap();
            let session = ModelSession::default();
            let mut input = request("fault");
            if hosted {
                input.tools = vec![pl_model::completion::ToolSpec::ProgrammaticToolCalling];
            }
            let error = runtime
                .complete(input, ModelInvocationContext::new(session.clone()))
                .await
                .unwrap_err();
            assert_eq!(
                error.source.provider_failure_ref().unwrap().kind,
                if hosted {
                    ProviderFailureKind::Transport
                } else {
                    ProviderFailureKind::Protocol
                }
            );
            let progress = error.partial_progress.unwrap();
            assert_eq!(progress.observation().generation, 0);
            assert!(progress.observation().failed.is_empty());
            assert_eq!(
                progress
                    .parts()
                    .iter()
                    .map(|part| part.text())
                    .collect::<String>(),
                "partial"
            );
            if hosted {
                let next = runtime
                    .complete(
                        request("next"),
                        ModelInvocationContext::new(session.clone()),
                    )
                    .await
                    .unwrap();
                assert_eq!(next.content.as_deref(), Some("next succeeds"));
            }
            session.close().await.unwrap();
        };
        tokio::time::timeout(Duration::from_secs(5), async {
            tokio::join!(server, client)
        })
        .await
        .unwrap();
    }
}

#[tokio::test]
async fn http_request_timeouts_wait_on_the_shared_budget_and_cancel_during_backoff() {
    use std::sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    };
    use tokio::time::{Instant, advance, pause, resume, timeout};

    const ROUTE_WAIT: Duration = Duration::from_millis(600);
    for cancel in [false, true] {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let admissions = Arc::new(AtomicUsize::new(0));
        let runtime = loopback_runtime(
            format!("http://{}/v1", listener.local_addr().unwrap()),
            ModelTransportProfile::responses_http(),
        )
        .with_request_admission(Arc::new({
            let admissions = admissions.clone();
            move || {
                admissions.fetch_add(1, Ordering::Relaxed);
                Ok(())
            }
        }));
        let session = ModelSession::default();
        let cancellation = CancellationToken::new();
        let client = runtime.complete(
            request("stalled HTTP"),
            ModelInvocationContext::new(session.clone())
                .with_cancellation(Some(cancellation.clone())),
        );
        tokio::pin!(client);
        let mut frozen_input = None;
        let mut rate_limit_sent_at = None;
        let attempts = if cancel { 1 } else { 6 };
        let mut result = None;
        for attempt in 0..attempts {
            // Let actual TCP I/O run normally; pause only once the request has arrived.
            let (mut socket, body) = timeout(Duration::from_secs(5), async {
                tokio::select! {
                    request = read_request(&listener) => request,
                    outcome = &mut client => panic!("completed before request {attempt}: {outcome:?}"),
                }
            })
            .await
            .unwrap();
            assert_eq!(&body, &*frozen_input.get_or_insert_with(|| body.clone()));
            if let Some(sent_at) = rate_limit_sent_at.take() {
                assert!(
                    Instant::now() >= sent_at + ROUTE_WAIT,
                    "retried before Retry-After"
                );
            }
            if !cancel && attempt == 0 {
                let body =
                    r#"{"error":{"code":"route_rate_limit_exceeded","message":"route busy"}}"#;
                rate_limit_sent_at = Some(Instant::now());
                socket
                    .write_all(
                        format!(
                            "HTTP/1.1 429 Too Many Requests\r\nContent-Type: application/json\r\nretry-after-ms: {}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                            ROUTE_WAIT.as_millis(),
                            body.len()
                        )
                        .as_bytes(),
                    )
                    .await
                    .unwrap();
                continue;
            }
            let before_retry = admissions.load(Ordering::Relaxed);
            pause();
            advance(pl_model_wire::transport::HTTP_REQUEST_TIMEOUT + Duration::from_secs(1)).await;
            if !cancel && attempt == attempts - 1 {
                result = Some(timeout(Duration::from_secs(1), &mut client).await.unwrap());
                resume();
                break;
            }
            assert!(futures::poll!(&mut client).is_pending());
            advance(Duration::from_secs(2)).await;
            assert!(futures::poll!(&mut client).is_pending());
            assert_eq!(admissions.load(Ordering::Relaxed), before_retry);
            if cancel {
                cancellation.cancel();
                result = Some(timeout(Duration::from_secs(1), &mut client).await.unwrap());
                assert_eq!(admissions.load(Ordering::Relaxed), before_retry);
            } else {
                advance(Duration::from_secs(70)).await;
            }
            resume();
        }
        let error = result.unwrap().unwrap_err();
        assert_eq!(error.is_cancelled(), cancel);
        let failure = error.source.provider_failure_ref().unwrap();
        assert_eq!(failure.kind, ProviderFailureKind::Transport);
        assert_eq!(failure.context.stage, ProviderFailureStage::Request);
        assert!(!failure.message.contains("connect=true"));
        let progress = error.partial_progress.unwrap();
        let failed = &progress.observation().failed;
        let expected_seconds: &[u64] = if cancel { &[5] } else { &[10, 20, 40, 60] };
        assert_eq!(failed.len(), expected_seconds.len() + usize::from(!cancel));
        let mut decisions = failed.iter().map(|failed| {
            pl_model::runtime::model_recovery_decision(failed.recovery.as_ref().unwrap()).unwrap()
        });
        if !cancel {
            let route_limit = decisions.next().unwrap();
            assert_eq!(route_limit.retry, 1);
            assert_eq!(route_limit.failure_kind, ProviderFailureKind::RateLimit);
            let failure = route_limit.provider_failure.unwrap();
            assert_eq!(failure.code.as_deref(), Some("route_rate_limit_exceeded"));
            assert_eq!(failure.retry.retry_after_ms(), Some(600));
        }
        for (index, (decision, seconds)) in decisions.zip(expected_seconds).enumerate() {
            assert_eq!(decision.retry, index as u32 + if cancel { 1 } else { 2 });
            assert_eq!(decision.failure_kind, ProviderFailureKind::Transport);
            assert!(
                ((seconds * 900)..=(seconds * 1100)).contains(&decision.effective_wait_millis),
                "{decision:?}"
            );
        }
        session.close().await.unwrap();
    }
}

#[tokio::test]
async fn route_timeout_controls_http_and_websocket_stream_idle_and_retry_delay() {
    use pl_model::config::{
        AccountConfig, AccountId, AgentModelConfig, AgentRoleId, ModelRouteConfig,
    };
    use std::sync::Arc;
    use std::sync::atomic::{AtomicBool, Ordering};
    use tokio::time::{advance, pause, resume, timeout};

    for (websocket, disconnect) in [(false, false), (true, false), (false, true)] {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let endpoint = pl_model::protocol::providers::openai::endpoint(Some(format!(
            "http://{}/v1",
            listener.local_addr().unwrap(),
        )));
        let mut model = ModelDefinition::compatible("recovery-model");
        model.extra.binding.set_transport(if websocket {
            ModelTransportProfile::responses_websocket()
        } else {
            ModelTransportProfile::responses_http()
        });
        let account_id = AccountId::new("fixture").unwrap();
        let mut account = AccountConfig::from_explicit_models(endpoint, vec![model]);
        account.response_idle_timeout_secs = Some(15);
        let config = AgentModelConfig {
            accounts: [(account_id.clone(), account)].into(),
            ..Default::default()
        };
        let mut route = config
            .resolve_route(
                AgentRoleId::new("main").unwrap(),
                &ModelRouteConfig {
                    account_id,
                    model_id: "recovery-model".into(),
                    effort: None,
                },
            )
            .unwrap();
        assert_eq!(route.response_idle_timeout, Duration::from_secs(15));
        // Only the frozen test route uses a sub-second value, outside the persisted range.
        route.response_idle_timeout = Duration::from_millis(200);
        let runtime = pl_model::runtime::from_route(&route).unwrap();
        let session = ModelSession::default();
        let cancellation = CancellationToken::new();
        let received = Arc::new(AtomicBool::new(false));
        let created =
            json!({"type":"response.created","response":{"id":"fixture","model":"recovery-model"}});
        let client = runtime.complete(
            request("response idle"),
            ModelInvocationContext::new(session.clone())
                .with_cancellation(Some(cancellation.clone()))
                .with_stream_observer({
                    let received = Arc::clone(&received);
                    move |_, _| received.store(true, Ordering::Relaxed)
                }),
        );
        tokio::pin!(client);
        let (mut http, _ws) = timeout(Duration::from_secs(3), async {
            tokio::select! {
                socket = async {
                    if websocket {
                        let mut socket = accept_websocket(&listener).await;
                        websocket_request(&mut socket).await;
                        websocket_events(&mut socket, [created.clone()]).await;
                        (None, Some(socket))
                    } else {
                        let (mut socket, _) = read_request(&listener).await;
                        let reply = format!("HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nContent-Length: 200\r\n\r\ndata: {created}\n\n");
                        socket.write_all(reply.as_bytes()).await.unwrap();
                        (Some(socket), None)
                    }
                } => socket,
                outcome = &mut client => panic!("stream never opened: {outcome:?}"),
            }
        }).await.unwrap();
        // Begin the timeout observation only after the client has processed a real event.
        timeout(
            Duration::from_secs(1),
            futures::future::poll_fn(|cx| {
                use std::future::Future;
                use std::task::Poll;
                assert!(client.as_mut().poll(cx).is_pending());
                if received.load(Ordering::Relaxed) {
                    Poll::Ready(())
                } else {
                    Poll::Pending
                }
            }),
        )
        .await
        .unwrap();
        if disconnect {
            http.as_mut().unwrap().shutdown().await.unwrap();
            assert!(
                timeout(Duration::from_millis(100), &mut client)
                    .await
                    .is_err()
            );
        } else {
            pause();
            advance(Duration::from_millis(250)).await;
            assert!(futures::poll!(&mut client).is_pending());
            resume();
        }
        cancellation.cancel();
        let failure = client.await.unwrap_err();
        assert!(failure.is_cancelled());
        let progress = failure.partial_progress.expect("first attempt recovery");
        let attempt = &progress.observation().failed[0];
        let decision =
            pl_model::runtime::model_recovery_decision(attempt.recovery.as_ref().unwrap()).unwrap();
        let detail = decision.provider_failure.as_ref().unwrap();
        assert_eq!(detail.context.stage, ProviderFailureStage::Stream);
        let expected = if disconnect { 180..=220 } else { 4500..=5500 };
        assert!(
            expected.contains(&decision.effective_wait_millis),
            "{decision:?}"
        );
        session.close().await.unwrap();
    }
}

fn temporary_error() -> serde_json::Value {
    json!({"type":"error","error":{"code":"server_error","message":"temporary failure","retry_after_ms":1}})
}

fn interrupted_text(text: &str) -> Vec<serde_json::Value> {
    let mut events = responses_text(text, "interrupted", "recovery-model");
    events.pop();
    events
}

#[tokio::test]
async fn declared_remote_tools_with_response_events_are_not_replayed() {
    for tool in [
        pl_model::completion::ToolSpec::ProgrammaticToolCalling,
        pl_model::completion::ToolSpec::WebSearch {
            options: pl_model::completion::HostedWebSearchOptions::OpenAi {
                external_web_access: false,
                indexed_web_access: None,
                filters: None,
                user_location: None,
                search_context_size: None,
                search_content_types: None,
            },
        },
    ] {
        let mut actions = interrupted_text("remote work already started")
            .into_iter()
            .map(WebSocketAction::Event)
            .collect::<Vec<_>>();
        actions.push(WebSocketAction::Disconnect);
        let fixture = FixtureServer::start(vec![
            Step::prompt(
                Protocol::ResponsesWebSocket,
                "remote",
                0,
                Reply::WebSocketScript(actions),
            ),
            Step::prompt(
                Protocol::ResponsesHttp,
                "next turn",
                1,
                Reply::Sse(responses_text("next turn works", "next", "recovery-model")),
            ),
        ])
        .await
        .unwrap();
        let session = ModelSession::default();
        let mut input = request("remote");
        input.tools = vec![tool];
        let mut model = ModelDefinition::compatible("recovery-model");
        model
            .extra
            .binding
            .set_transport(ModelTransportProfile::responses_websocket());
        model.extra.capabilities.web_search = true;
        model.extra.capabilities.tools.programmatic_tool_calling = true;
        let runtime = pl_model::runtime::new_with_account_id(
            "fixture",
            pl_model::protocol::providers::openai::endpoint(Some(fixture.base_url())),
            model,
        )
        .unwrap();
        let failure = runtime
            .complete(input, ModelInvocationContext::new(session.clone()))
            .await
            .unwrap_err();
        assert_eq!(
            failure.source.provider_failure_ref().unwrap().kind,
            pl_protocol::ProviderFailureKind::Transport,
            "{failure:?}"
        );
        assert!(
            failure
                .source
                .provider_failure_ref()
                .unwrap()
                .retry
                .is_retryable()
        );
        assert_eq!(
            pl_model::model::usage::analyze(&failure.accounting.usage).status,
            pl_model_types::usage::UsageStatus::Missing
        );
        let progress = failure.partial_progress.unwrap();
        assert_eq!(progress.observation().generation, 0);
        assert!(progress.observation().failed.is_empty());
        assert_eq!(
            progress
                .parts()
                .iter()
                .map(|part| part.text())
                .collect::<String>(),
            "remote work already started"
        );
        let next = runtime
            .complete(
                request("next turn"),
                ModelInvocationContext::new(session.clone()),
            )
            .await
            .unwrap();
        assert_eq!(next.content.as_deref(), Some("next turn works"));
        session.close().await.unwrap();
        assert_eq!(fixture.finish().await.unwrap().len(), 2);
    }
}

#[tokio::test]
async fn cancellation_during_handshake_releases_admission_and_close_reaps_the_next_socket() {
    use futures::{SinkExt, StreamExt};
    use tokio::io::AsyncReadExt;
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let (reached_tx, reached_rx) = tokio::sync::oneshot::channel();
    let (released_tx, released_rx) = tokio::sync::oneshot::channel();
    let server = tokio::spawn(async move {
        // Do not finish this first handshake: cancel only after its request really arrived.
        let (mut pending, _) = listener.accept().await.unwrap();
        let mut handshake = Vec::new();
        let mut bytes = [0_u8; 1024];
        while !handshake.windows(4).any(|part| part == b"\r\n\r\n") {
            let read = pending.read(&mut bytes).await.unwrap();
            assert!(read > 0);
            handshake.extend_from_slice(&bytes[..read]);
        }
        reached_tx.send(()).unwrap();
        match pending.read(&mut bytes).await {
            Ok(read) => assert_eq!(read, 0, "cancelled handshake kept sending"),
            Err(error) => assert!(matches!(
                error.kind(),
                std::io::ErrorKind::ConnectionReset | std::io::ErrorKind::ConnectionAborted
            )),
        }
        released_tx.send(()).unwrap();
        let (socket, _) = listener.accept().await.unwrap();
        let mut socket = tokio_tungstenite::accept_async(socket).await.unwrap();
        let wire = socket.next().await.unwrap().unwrap();
        assert!(wire.is_text());
        let input: serde_json::Value = serde_json::from_str(wire.to_text().unwrap()).unwrap();
        assert!(input["previous_response_id"].is_null());
        for event in responses_text("next handshake succeeded", "next", "recovery-model") {
            socket
                .send(tokio_tungstenite::tungstenite::Message::Text(
                    event.to_string().into(),
                ))
                .await
                .unwrap();
        }
        // Explicit session close must stop the idle pump and release its actual peer socket.
        assert!(!matches!(
            socket.next().await,
            Some(Ok(tokio_tungstenite::tungstenite::Message::Text(_)))
        ));
    });
    let mut model = ModelDefinition::compatible("recovery-model");
    model
        .extra
        .binding
        .set_transport(ModelTransportProfile::responses_websocket());
    let runtime = pl_model::runtime::new_with_account_id(
        "fixture",
        pl_model::protocol::providers::openai::endpoint(Some(format!("http://{address}/v1"))),
        model,
    )
    .unwrap();
    let session = ModelSession::default();
    let cancel = CancellationToken::new();
    let context =
        ModelInvocationContext::new(session.clone()).with_cancellation(Some(cancel.clone()));
    let first = tokio::spawn({
        let runtime = runtime.clone();
        async move {
            runtime
                .complete(request("handshake cancelled"), context)
                .await
        }
    });
    tokio::time::timeout(Duration::from_secs(5), reached_rx)
        .await
        .unwrap()
        .unwrap();
    cancel.cancel();
    assert!(first.await.unwrap().unwrap_err().is_cancelled());
    tokio::time::timeout(Duration::from_secs(5), released_rx)
        .await
        .unwrap()
        .unwrap();
    let next = tokio::time::timeout(
        Duration::from_secs(5),
        runtime.complete(
            request("next"),
            ModelInvocationContext::new(session.clone()),
        ),
    )
    .await
    .unwrap()
    .unwrap();
    assert_eq!(next.content.as_deref(), Some("next handshake succeeded"));
    assert_eq!(next.orchestration.transport_attempts, 1);
    tokio::time::timeout(Duration::from_secs(5), session.close())
        .await
        .unwrap()
        .unwrap();
    tokio::time::timeout(Duration::from_secs(5), server)
        .await
        .unwrap()
        .unwrap();
    assert!(
        runtime
            .complete(request("sealed"), ModelInvocationContext::new(session))
            .await
            .is_err()
    );
}

#[tokio::test]
async fn two_websocket_failures_fall_back_to_responses_http_and_stay_there() {
    let fixture = FixtureServer::start(vec![
        Step::prompt(
            Protocol::ResponsesWebSocket,
            "fallback",
            0,
            Reply::WebSocketScript(vec![WebSocketAction::Disconnect]),
        ),
        Step::prompt(
            Protocol::ResponsesWebSocket,
            "fallback",
            1,
            Reply::WebSocketScript(vec![WebSocketAction::Disconnect]),
        ),
        Step::prompt(
            Protocol::ResponsesHttp,
            "fallback",
            2,
            Reply::Sse(responses_text("HTTP recovered", "http-1", "recovery-model")),
        ),
        Step::prompt(
            Protocol::ResponsesHttp,
            "next",
            3,
            Reply::Sse(responses_text("still HTTP", "http-2", "recovery-model")),
        ),
    ])
    .await
    .unwrap();
    let runtime = runtime(&fixture);
    let session = ModelSession::default();
    let response = runtime
        .complete(
            request("fallback"),
            ModelInvocationContext::new(session.clone()),
        )
        .await
        .unwrap();
    assert_eq!(response.orchestration.transport_attempts, 3);
    assert_eq!(response.orchestration.http_fallbacks, 1);
    assert_eq!(response.observation.failed.len(), 2);
    let next = runtime
        .complete(
            request("next"),
            ModelInvocationContext::new(session.clone()),
        )
        .await
        .unwrap();
    assert_eq!(next.content.as_deref(), Some("still HTTP"));
    assert_eq!(next.orchestration.transport_attempts, 1);
    session.close().await.unwrap();
    let records = fixture.finish().await.unwrap();
    assert_eq!(
        records
            .iter()
            .map(|record| record.method.as_str())
            .collect::<Vec<_>>(),
        ["WS", "WS", "POST", "POST"]
    );
    assert!(records.iter().all(|record| record.path == "/v1/responses"));
    assert_eq!(records[0].body["input"], records[2].body["input"]);
}

#[tokio::test]
async fn upgrade_required_falls_back_immediately_only_when_http_is_declared() {
    for supports_http in [true, false] {
        let mut steps = vec![Step::exact(
            Protocol::ResponsesWebSocket,
            serde_json::Value::Null,
            Reply::WebSocketHandshake { status: 426 },
        )];
        if supports_http {
            steps.push(Step::prompt(
                Protocol::ResponsesHttp,
                "upgrade",
                1,
                Reply::Sse(responses_text("HTTP", "http", "recovery-model")),
            ));
        }
        let fixture = FixtureServer::start(steps).await.unwrap();
        let mut profile = ModelTransportProfile::responses_websocket();
        if !supports_http {
            profile.supported_connection_modes =
                vec![pl_model::protocol::ConnectionMode::WebSocket];
        }
        let session = ModelSession::default();
        let result = runtime_with_profile(&fixture, profile)
            .complete(
                request("upgrade"),
                ModelInvocationContext::new(session.clone()),
            )
            .await;
        session.close().await.unwrap();
        if supports_http {
            let response = result.unwrap();
            assert_eq!(response.orchestration.transport_attempts, 2);
            assert_eq!(response.content.as_deref(), Some("HTTP"));
        } else {
            let error = result.unwrap_err();
            assert_eq!(
                error.source.provider_failure_ref().unwrap().http_status,
                Some(426)
            );
        }
        assert_eq!(
            fixture.finish().await.unwrap().len(),
            if supports_http { 2 } else { 1 }
        );
    }
}

#[tokio::test]
async fn official_responses_http_retries_unstructured_502() {
    let fixture = FixtureServer::start(vec![
        Step::prompt(
            Protocol::ResponsesHttp,
            "recover",
            0,
            Reply::JsonStatus {
                status: 502,
                body: json!({"message":"Bad Gateway"}),
            },
        ),
        Step::prompt(
            Protocol::ResponsesHttp,
            "recover",
            1,
            Reply::Sse(responses_text("recovered", "http", "recovery-model")),
        ),
    ])
    .await
    .unwrap();
    let runtime = runtime_with_profile(&fixture, ModelTransportProfile::responses_http());
    assert_gateway_recovery(fixture, runtime, ["POST", "POST"]).await;
}

#[tokio::test]
async fn compatible_chat_http_retries_unstructured_502() {
    let fixture = FixtureServer::start(vec![
        Step::prompt(
            Protocol::Chat,
            "recover",
            0,
            Reply::JsonStatus {
                status: 502,
                body: json!({"message":"Bad Gateway"}),
            },
        ),
        Step::prompt(
            Protocol::Chat,
            "recover",
            1,
            Reply::Sse(vec![
                json!({"id":"chat","choices":[{"delta":{"content":"recovered"},"finish_reason":"stop"}]}),
            ]),
        ),
    ])
    .await
    .unwrap();
    let mut model = ModelDefinition::compatible("recovery-model");
    model
        .extra
        .binding
        .set_transport(ModelTransportProfile::chat_completions_http());
    let runtime = pl_model::runtime::new_with_account_id(
        "fixture",
        pl_model::protocol::providers::openai::compatible_endpoint("fixture", fixture.base_url()),
        model,
    )
    .unwrap();
    assert_gateway_recovery(fixture, runtime, ["POST", "POST"]).await;
}

#[tokio::test]
async fn official_responses_websocket_retries_502_handshake() {
    let fixture = FixtureServer::start(vec![
        Step::exact(
            Protocol::ResponsesWebSocket,
            serde_json::Value::Null,
            Reply::WebSocketHandshake { status: 502 },
        ),
        Step::prompt(
            Protocol::ResponsesWebSocket,
            "recover",
            1,
            Reply::WebSocket(responses_text("recovered", "ws", "recovery-model")),
        ),
    ])
    .await
    .unwrap();
    let runtime = runtime(&fixture);
    assert_gateway_recovery(fixture, runtime, ["GET", "WS"]).await;
}

async fn assert_gateway_recovery(
    fixture: FixtureServer,
    runtime: ModelRuntime,
    expected_methods: [&str; 2],
) {
    let session = ModelSession::default();
    let result = runtime
        .complete(
            request("recover"),
            ModelInvocationContext::new(session.clone()),
        )
        .await;
    session.close().await.unwrap();
    let response = result.unwrap();
    assert_eq!(response.content.as_deref(), Some("recovered"));
    assert_eq!(response.orchestration.transport_attempts, 2);
    let records = fixture.finish().await.unwrap();
    assert_eq!(
        records
            .iter()
            .map(|record| record.method.as_str())
            .collect::<Vec<_>>(),
        expected_methods,
    );
}

#[tokio::test]
async fn websocket_only_budget_exhaustion_keeps_last_typed_cause_and_failed_observations() {
    let fixture = FixtureServer::start(
        (0..6)
            .map(|step| {
                let mut events = interrupted_text(&format!("failed {step}"));
                events.push(temporary_error());
                Step::prompt(
                    Protocol::ResponsesWebSocket,
                    "exhaust",
                    step,
                    Reply::WebSocket(events),
                )
            })
            .collect(),
    )
    .await
    .unwrap();
    let mut profile = ModelTransportProfile::responses_websocket();
    profile.supported_connection_modes = vec![pl_model::protocol::ConnectionMode::WebSocket];
    let session = ModelSession::default();
    let failure = runtime_with_profile(&fixture, profile)
        .complete(
            request("exhaust"),
            ModelInvocationContext::new(session.clone()),
        )
        .await
        .unwrap_err();
    session.close().await.unwrap();
    let typed = failure.source.provider_failure_ref().unwrap();
    assert_eq!(typed.code.as_deref(), Some("server_error"));
    assert_eq!(typed.retry.retry_after_ms(), Some(1));
    let progress = failure.partial_progress.unwrap();
    assert_eq!(progress.observation().generation, 5);
    assert_eq!(progress.observation().failed.len(), 5);
    assert_eq!(
        progress
            .parts()
            .iter()
            .map(|part| part.text())
            .collect::<String>(),
        "failed 5"
    );
    assert_eq!(
        progress.observation().recovery.as_ref().unwrap().phase,
        pl_model_types::model::ModelRecoveryPhase::Exhausted
    );
    assert_eq!(fixture.finish().await.unwrap().len(), 6);
}

#[tokio::test]
async fn close_and_abrupt_eof_replay_plain_output_but_protocol_and_auth_errors_do_not() {
    for (fault, retry) in [
        (WebSocketAction::Disconnect, true),
        (
            WebSocketAction::Close {
                code: 1011,
                reason: "temporary".into(),
            },
            true,
        ),
        (
            WebSocketAction::Close {
                code: 1008,
                reason: "permission".into(),
            },
            false,
        ),
        (WebSocketAction::RawText("not-json".into()), false),
        (
            WebSocketAction::Event(
                json!({"type":"error","error":{"code":"invalid_api_key","status":401,"message":"response invalid: authentication failed"}}),
            ),
            false,
        ),
        (
            WebSocketAction::Event(
                json!({"type":"error","error":{"code":"invalid_request_error","message":"invalid response input"}}),
            ),
            false,
        ),
        (
            WebSocketAction::Event(
                json!({"type":"error","error":{"code":"unrecognized_failure","message":"Upstream request failed"}}),
            ),
            false,
        ),
        (
            WebSocketAction::Event(
                json!({"type":"error","error":{"code":"upstream_error","status":401,"message":"authentication failed"}}),
            ),
            false,
        ),
        (
            WebSocketAction::Event(
                json!({"type":"error","error":{"code":"upstream_error","status":403,"message":"permission denied"}}),
            ),
            false,
        ),
        (
            WebSocketAction::Event(
                json!({"type":"error","error":{"code":"upstream_error","status":400,"message":"invalid input"}}),
            ),
            false,
        ),
    ] {
        let mut actions = interrupted_text("old output")
            .into_iter()
            .map(WebSocketAction::Event)
            .collect::<Vec<_>>();
        actions.push(fault);
        let mut steps = vec![Step::prompt(
            Protocol::ResponsesWebSocket,
            "fault",
            0,
            Reply::WebSocketScript(actions),
        )];
        if retry {
            steps.push(Step::prompt(
                Protocol::ResponsesWebSocket,
                "fault",
                1,
                Reply::WebSocket(responses_text("new output", "new", "recovery-model")),
            ));
        }
        let fixture = FixtureServer::start(steps).await.unwrap();
        let session = ModelSession::default();
        let result = runtime(&fixture)
            .complete(
                request("fault"),
                ModelInvocationContext::new(session.clone()),
            )
            .await;
        session.close().await.unwrap();
        if retry {
            let response = result.unwrap();
            assert_eq!(response.content.as_deref(), Some("new output"));
            assert_eq!(
                response.observation.failed[0]
                    .parts
                    .iter()
                    .map(|part| part.text())
                    .collect::<String>(),
                "old output"
            );
        } else {
            let failure = result.unwrap_err();
            assert!(
                !failure
                    .source
                    .provider_failure_ref()
                    .unwrap()
                    .retry
                    .is_retryable()
            );
        }
        assert_eq!(
            fixture.finish().await.unwrap().len(),
            if retry { 2 } else { 1 }
        );
    }
}

#[tokio::test]
async fn invalid_previous_id_after_response_metadata_recovers_with_full_frozen_history() {
    let fixture = FixtureServer::start(vec![
        Step::prompt(Protocol::ResponsesWebSocket, "first", 0, Reply::WebSocket(responses_text("one", "ws-first", "recovery-model"))),
        Step::prompt(Protocol::ResponsesWebSocket, "second", 1, Reply::WebSocket(vec![
            json!({"type":"response.created","response":{"id":"metadata-before-error","model":"recovery-model"}}),
            json!({"type":"error","error":{"code":"previous_response_not_found","message":"missing previous id"}}),
        ])),
        Step::prompt(Protocol::ResponsesWebSocket, "second", 2, Reply::WebSocket(responses_text("two", "ws-second", "recovery-model"))),
    ]).await.unwrap();
    let runtime = runtime(&fixture);
    let session = ModelSession::default();
    let first = runtime
        .complete(
            request("first"),
            ModelInvocationContext::new(session.clone()),
        )
        .await
        .unwrap();
    let mut second_request = request("first");
    second_request.append_response(&first).unwrap();
    second_request.input.extend(request("second").input);
    let response = runtime
        .complete(second_request, ModelInvocationContext::new(session.clone()))
        .await
        .unwrap();
    session.close().await.unwrap();
    assert_eq!(response.orchestration.continuation_invalid, 1);
    assert_eq!(response.content.as_deref(), Some("two"));
    let records = fixture.finish().await.unwrap();
    assert_eq!(records[1].body["previous_response_id"], "ws-first");
    assert_eq!(records[1].body["input"].as_array().unwrap().len(), 1);
    assert!(records[2].body.get("previous_response_id").is_none());
    assert_eq!(records[2].body["input"].as_array().unwrap().len(), 3);
    let pl_model::completion::AssistantReplay::Responses { output } = first.replay.unwrap() else {
        panic!("Responses request must retain native replay");
    };
    assert_eq!(records[2].body["input"][1], output[0]);
    assert_eq!(records[2].body["input"][2], records[1].body["input"][0]);
}

#[tokio::test]
async fn websocket_permanent_failure_preserves_usage_and_does_not_replay() {
    let fixture = FixtureServer::start(vec![Step::prompt(
        Protocol::ResponsesWebSocket, "billed", 0, Reply::WebSocket(vec![
            json!({"type":"response.created","response":{"id":"billed","model":"recovery-model"}}),
            json!({"type":"response.failed","response":{"id":"billed","model":"reported-model","usage":{"input_tokens":11,"output_tokens":3},"error":{"code":"insufficient_quota","message":"billed failure"}}}),
        ]),
    )]).await.unwrap();
    let session = ModelSession::default();
    let result = runtime(&fixture)
        .complete(
            request("billed"),
            ModelInvocationContext::new(session.clone()),
        )
        .await;
    session.close().await.unwrap();
    let failure = result.unwrap_err();
    assert_eq!(failure.accounting.usage.input_tokens, Some(11));
    assert_eq!(failure.accounting.usage.output_tokens, Some(3));
    assert_eq!(
        failure
            .model_observation()
            .unwrap()
            .reported_model
            .as_deref(),
        Some("reported-model")
    );
    assert_eq!(fixture.finish().await.unwrap().len(), 1);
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
async fn websocket_retry_after_usage_keeps_both_settlements_and_success_usage_separate() {
    let fixture = billed_retry_fixture().await;
    let session = ModelSession::default();
    let response = runtime(&fixture)
        .complete(
            request("billed retry"),
            ModelInvocationContext::new(session.clone()),
        )
        .await
        .unwrap();
    session.close().await.unwrap();
    assert_eq!(response.content.as_deref(), Some("recovered"));
    assert_eq!(response.accounting.usage.input_tokens, Some(5));
    assert_eq!(response.accounting.usage.total_tokens, Some(8));
    let settlements = response
        .settlements
        .iter()
        .map(|payload| {
            serde_json::from_str::<pl_model::runtime::ModelSubAttemptReceipt>(payload.content())
                .unwrap()
        })
        .collect::<Vec<_>>();
    assert_eq!(settlements.len(), 2);
    assert_eq!(
        settlements[0].billing.accounting.usage.input_tokens,
        Some(11)
    );
    assert_eq!(
        settlements[0].billing.accounting.usage.total_tokens,
        Some(14)
    );
    assert_eq!(
        settlements[1].billing.accounting.usage.total_tokens,
        Some(8)
    );
    assert_eq!(
        settlements[0].logical_request_id,
        settlements[1].logical_request_id
    );
    assert_ne!(
        settlements[0].billing.inference_id,
        settlements[1].billing.inference_id
    );
    assert_eq!(
        settlements[0]
            .provider_failure
            .as_ref()
            .unwrap()
            .code
            .as_deref(),
        Some("upstream_error")
    );
    assert_eq!(fixture.finish().await.unwrap().len(), 2);
}

#[tokio::test]
async fn invalid_continuation_replays_native_phase_reasoning_and_output_fields_without_candidates()
{
    let output = vec![
        json!({"id":"original-reason","type":"reasoning","summary":[],"encrypted_content":"frozen-reasoning"}),
        json!({"id":"original-commentary","type":"message","role":"assistant","phase":"commentary","status":"completed","content":[{"type":"output_text","text":"original commentary","annotations":[]}]}),
        json!({"id":"original-final","type":"message","role":"assistant","phase":"final_answer","status":"completed","content":[{"type":"output_text","text":"original final","annotations":[]}]}),
    ];
    let mut raw = output.clone();
    raw[0]["status"] = json!("completed");
    raw[2]["content"][0]["logprobs"] = json!([{"token":"x".repeat(128 * 1024)}]);
    let first_events = raw.iter().enumerate().map(|(index, item)| json!({"type":"response.output_item.done","output_index":index,"item":item}))
        .chain([json!({"type":"response.completed","response":{"id":"native-first","model":"recovery-model","output":raw,"usage":{"input_tokens":11,"output_tokens":3}}})]).collect();
    let mut candidate = interrupted_text("discarded native candidate");
    candidate.push(json!({"type":"error","error":{"code":"invalid_previous_response_id","message":"expired continuation"}}));
    let fixture = FixtureServer::start(vec![
        Step::prompt(
            Protocol::ResponsesWebSocket,
            "native first",
            0,
            Reply::WebSocket(first_events),
        ),
        Step::prompt(
            Protocol::ResponsesWebSocket,
            "native second",
            1,
            Reply::WebSocket(candidate),
        ),
        Step::prompt(
            Protocol::ResponsesWebSocket,
            "native second",
            2,
            Reply::WebSocket(responses_text(
                "native success",
                "native-second",
                "recovery-model",
            )),
        ),
    ])
    .await
    .unwrap();
    let runtime = runtime(&fixture);
    let session = ModelSession::default();
    let first = runtime
        .complete(
            request("native first"),
            ModelInvocationContext::new(session.clone()),
        )
        .await
        .unwrap();
    let mut next = request("native first");
    next.append_response(&first).unwrap();
    next.input.extend(request("native second").input);
    let response = runtime
        .complete(next, ModelInvocationContext::new(session.clone()))
        .await
        .unwrap();
    assert_eq!(response.orchestration.continuation_invalid, 1);
    assert_eq!(
        response.observation.failed[0]
            .parts
            .iter()
            .map(|part| part.text())
            .collect::<String>(),
        "discarded native candidate"
    );
    let success_replay = serde_json::to_string(response.replay.as_ref().unwrap()).unwrap();
    assert!(success_replay.contains("native success"));
    assert!(!success_replay.contains("discarded native candidate"));
    session.close().await.unwrap();
    let records = fixture.finish().await.unwrap();
    assert_eq!(records.len(), 3);
    assert_eq!(records[1].body["previous_response_id"], "native-first");
    let mut frozen = records[0].body["input"].as_array().unwrap().clone();
    assert_eq!(records[1].body["input"].as_array().unwrap().len(), 1);
    frozen.extend(output);
    frozen.extend(records[1].body["input"].as_array().unwrap().iter().cloned());
    assert_eq!(records[2].body["input"], json!(frozen));
    assert!(records[2].body.get("previous_response_id").is_none());
    assert!(
        !records[2]
            .body
            .to_string()
            .contains("discarded native candidate")
    );
}

#[tokio::test]
async fn websocket_affinity_matches_body_and_reconnects_when_scope_changes() {
    use pl_model::runtime::{CacheScopeId, PromptCacheScope};
    use tokio_tungstenite::tungstenite::handshake::server::{Request, Response};

    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let runtime = loopback_runtime(
        format!("http://{}", listener.local_addr().unwrap()),
        ModelTransportProfile::responses_websocket(),
    );
    let session = ModelSession::default();
    let client = async {
        for thread in ["first", "second"] {
            runtime
                .complete(
                    request("hello"),
                    ModelInvocationContext::new(session.clone()).with_prompt_cache_scope(
                        PromptCacheScope::conversation(CacheScopeId::for_thread(thread)),
                    ),
                )
                .await
                .unwrap();
        }
    };
    let server = async {
        let mut sockets = Vec::new();
        let mut previous = None;
        for _ in 0..2 {
            let (socket, _) = listener.accept().await.unwrap();
            let mut key = String::new();
            #[expect(
                clippy::result_large_err,
                reason = "tungstenite fixes the handshake callback error type"
            )]
            let mut ws =
                tokio_tungstenite::accept_hdr_async(socket, |req: &Request, response: Response| {
                    key = req.headers()["session-id"].to_str().unwrap().to_owned();
                    assert_eq!(req.headers()["x-client-request-id"], key);
                    Ok(response)
                })
                .await
                .unwrap();
            let body = websocket_request(&mut ws).await;
            assert_eq!(body["prompt_cache_key"], key);
            assert_ne!(previous.as_ref(), Some(&key));
            previous = Some(key);
            websocket_events(&mut ws, responses_text("done", "reply", "recovery-model")).await;
            sockets.push(ws);
        }
    };
    tokio::time::timeout(Duration::from_secs(10), async {
        tokio::join!(client, server);
    })
    .await
    .unwrap();
    session.close().await.unwrap();
}

#[tokio::test]
async fn websocket_scope_change_discards_continuation_even_without_cache_headers() {
    assert_independent_continuations(("fixture", Some("parent")), ("fixture", Some("branch")))
        .await;
}

#[tokio::test]
async fn websocket_account_change_discards_unscoped_continuation() {
    assert_independent_continuations(("first", None), ("second", None)).await;
}

async fn assert_independent_continuations(
    first_owner: (&str, Option<&str>),
    second_owner: (&str, Option<&str>),
) {
    use pl_model::runtime::{CacheScopeId, PromptCacheScope};

    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let mut endpoint = pl_model::protocol::providers::openai::endpoint(Some(format!(
        "http://{}",
        listener.local_addr().unwrap()
    )));
    endpoint.service_capabilities.prompt_cache.dialect =
        pl_model::protocol::PromptCacheDialect::None;
    let mut model = ModelDefinition::compatible("recovery-model");
    model
        .extra
        .binding
        .set_transport(ModelTransportProfile::responses_websocket());
    let session = ModelSession::default();
    let binding = |(account, thread): (&str, Option<&str>)| {
        let runtime =
            pl_model::runtime::new_with_account_id(account, endpoint.clone(), model.clone())
                .unwrap();
        let mut context = ModelInvocationContext::new(session.clone());
        if let Some(thread) = thread {
            context = context.with_prompt_cache_scope(PromptCacheScope::conversation(
                CacheScopeId::for_thread(thread),
            ));
        }
        (runtime, context)
    };
    let (parent, parent_context) = binding(first_owner);
    let (branch, branch_context) = binding(second_owner);
    let client = async {
        let mut history = request("first");
        let first = parent
            .complete(history.clone(), parent_context)
            .await
            .unwrap();
        history.append_response(&first).unwrap();
        history.input.extend(request("second").input);
        branch.complete(history, branch_context).await.unwrap();
    };
    let server = async {
        let mut parent = accept_websocket(&listener).await;
        let first = websocket_request(&mut parent).await;
        assert!(first.get("prompt_cache_key").is_none());
        websocket_events(
            &mut parent,
            responses_text("one", "parent-response", "recovery-model"),
        )
        .await;
        assert_websocket_retired(&mut parent).await;
        let mut branch = accept_websocket(&listener).await;
        let second = websocket_request(&mut branch).await;
        assert!(second.get("prompt_cache_key").is_none());
        assert!(second.get("previous_response_id").is_none());
        assert!(second["input"].as_array().unwrap().len() > 1);
        websocket_events(
            &mut branch,
            responses_text("done", "branch-response", "recovery-model"),
        )
        .await;
    };
    tokio::time::timeout(Duration::from_secs(10), async {
        tokio::join!(client, server);
    })
    .await
    .unwrap();
    session.close().await.unwrap();
}

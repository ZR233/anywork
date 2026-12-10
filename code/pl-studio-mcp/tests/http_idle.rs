//! Streamable HTTP idle-lifecycle regression for the host MCP service.
//!
//! The pinned rmcp revision (rust-sdk 14ebd2dd, carrying #1535 and #1598)
//! must keep sessions that hold an unanswered call or a subscribed client,
//! and reap them once those streams settle. The tests rebuild the production
//! HTTP assembly (`HostMcpService` behind `StreamableHttpService` on a
//! loopback listener with JSON responses) and shorten the windows in test
//! code instead of adding production switches:
//!
//! - a `tools/call` that outlives the idle window returns exactly one
//!   complete result; the session is reaped after it settles (#1509/#1535);
//! - an open standalone GET SSE stream keeps the session alive across the
//!   idle window; dropping it reaps the session (#1598);
//! - a raw-socket client disconnect during a pending call cancels the
//!   transport observation while the host-owned call settles, then the
//!   session is reaped;
//! - graceful shutdown joins the listener task.

use std::{net::Ipv4Addr, sync::Arc, sync::atomic::Ordering, time::Duration};

use axum::Router;
use pl_studio_mcp::HostMcpService;
use rmcp::transport::streamable_http_server::{
    StreamableHttpServerConfig, StreamableHttpService,
    session::{SessionManager, local::LocalSessionManager},
};
use serde_json::{Value, json};
use support::{Backend, TIMEOUT};
use tokio_util::sync::CancellationToken;

mod support;

/// Short idle window. Every long phase below intentionally crosses it; the
/// production default (300s) is what the pin fixes, so the tests only prove
/// the lifecycle with a scaled window.
const KEEP_ALIVE: Duration = Duration::from_millis(300);

struct TestServer {
    url: String,
    address: std::net::SocketAddr,
    backend: Backend,
    sessions: Arc<LocalSessionManager>,
    server_ct: CancellationToken,
    join: tokio::task::JoinHandle<()>,
}

/// Reproduces the production HTTP assembly from the runtime host MCP setup:
/// loopback listener, `nest_service("/mcp")`, JSON responses, and a
/// cancellation token wired to graceful shutdown. No bearer layer: transport
/// authentication is unrelated to the idle lifecycle under test.
async fn spawn_server() -> TestServer {
    let backend = Backend::default();
    let mut session_manager = LocalSessionManager::default();
    session_manager.session_config.keep_alive = Some(KEEP_ALIVE);
    let sessions = Arc::new(session_manager);
    let server_ct = CancellationToken::new();
    let handler = HostMcpService::new(backend.clone());
    let config = StreamableHttpServerConfig::default()
        .with_json_response(true)
        // The production default is 15s. Hyper only observes a dropped
        // connection on its next write, so the shortened interval lets the
        // disconnect scenario fail fast while exercising the same mechanism.
        .with_sse_keep_alive(Some(Duration::from_millis(100)))
        .with_cancellation_token(server_ct.child_token());
    let service = StreamableHttpService::new(move || Ok(handler.clone()), sessions.clone(), config);
    let app = Router::new().nest_service("/mcp", service);
    let listener = tokio::net::TcpListener::bind((Ipv4Addr::LOCALHOST, 0))
        .await
        .expect("bind loopback listener");
    let address = listener.local_addr().expect("listener address");
    let shutdown = server_ct.clone();
    let join = tokio::spawn(async move {
        axum::serve(listener, app)
            .with_graceful_shutdown(async move { shutdown.cancelled_owned().await })
            .await
            .expect("graceful shutdown");
    });
    TestServer {
        url: format!("http://{address}/mcp"),
        address,
        backend,
        sessions,
        server_ct,
        join,
    }
}

fn client() -> reqwest::Client {
    reqwest::Client::builder().build().expect("http client")
}

async fn post_json(
    client: &reqwest::Client,
    url: &str,
    session: Option<&str>,
    body: Value,
) -> reqwest::Response {
    let mut request = client
        .post(url)
        .header("Content-Type", "application/json")
        .header("Accept", "application/json, text/event-stream");
    if let Some(session) = session {
        request = request
            .header("mcp-session-id", session)
            .header("Mcp-Protocol-Version", "2025-06-18");
    }
    request.body(body.to_string()).send().await.expect("post")
}

async fn initialize(client: &reqwest::Client, url: &str) -> String {
    let response = post_json(
        client,
        url,
        None,
        json!({
            "jsonrpc":"2.0","id":0,"method":"initialize",
            "params":{
                "protocolVersion":"2025-06-18",
                "capabilities":{},
                "clientInfo":{"name":"pl-studio-mcp-http-idle","version":"0.0"}
            }
        }),
    )
    .await;
    assert_eq!(response.status(), 200, "initialize must succeed");
    let session_id = response
        .headers()
        .get("mcp-session-id")
        .expect("session id header")
        .to_str()
        .expect("opaque session id")
        .to_string();
    let response = post_json(
        client,
        url,
        Some(&session_id),
        json!({"jsonrpc":"2.0","method":"notifications/initialized"}),
    )
    .await;
    assert!(
        response.status().is_success(),
        "initialized notification must be accepted"
    );
    session_id
}

async fn session_alive(sessions: &LocalSessionManager, session_id: &str) -> bool {
    sessions
        .has_session(&Arc::from(session_id))
        .await
        .expect("session store reachable")
}

async fn wait_reaped(sessions: &LocalSessionManager, session_id: &str) {
    let started = std::time::Instant::now();
    while session_alive(sessions, session_id).await {
        assert!(
            started.elapsed() < TIMEOUT,
            "session should be reaped once its streams settle"
        );
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
}

async fn shutdown(server: TestServer) {
    server.server_ct.cancel();
    tokio::time::timeout(TIMEOUT, server.join)
        .await
        .expect("listener shutdown within timeout")
        .expect("listener task joins cleanly");
}

#[tokio::test]
async fn long_call_outlives_idle_window_and_returns_exactly_once() {
    let server = spawn_server().await;
    let client = client();
    let session_id = initialize(&client, &server.url).await;
    assert!(session_alive(&server.sessions, &session_id).await);

    let call_task = tokio::spawn({
        let client = client.clone();
        let url = server.url.clone();
        let session_id = session_id.clone();
        async move {
            post_json(
                &client,
                &url,
                Some(&session_id),
                json!({
                    "jsonrpc":"2.0","id":1,"method":"tools/call",
                    "params":{
                        "name":"anywork_fixture_echo",
                        "arguments":{"delayMs":1200}
                    }
                }),
            )
            .await
        }
    });
    let started = std::time::Instant::now();
    while server.backend.0.active.load(Ordering::SeqCst) == 0 {
        assert!(started.elapsed() < TIMEOUT, "host call must be accepted");
        tokio::time::sleep(Duration::from_millis(10)).await;
    }

    // The idle window elapses while the call is unanswered; the session and
    // the pending request must both survive it.
    tokio::time::sleep(KEEP_ALIVE * 2).await;
    assert!(
        session_alive(&server.sessions, &session_id).await,
        "an unanswered host call must keep the session across the idle window"
    );

    let response = tokio::time::timeout(TIMEOUT, call_task)
        .await
        .expect("long call finishes")
        .expect("call task joins");
    assert_eq!(response.status(), 200, "tools/call must return a result");
    // In legacy session mode the reply is a request-wise SSE stream; the
    // single terminal message must be its only non-empty data payload.
    let text = response.text().await.expect("response body");
    let payloads: Vec<&str> = text
        .lines()
        .filter_map(|line| line.strip_prefix("data: "))
        .filter(|payload| !payload.trim().is_empty())
        .collect();
    assert_eq!(payloads.len(), 1, "exactly one SSE message: {text:?}");
    let body: Value = serde_json::from_str(payloads[0]).expect("sse message is json");
    assert_eq!(body["id"], 1, "exactly one response, matching the request");
    assert_eq!(
        body["result"]["structuredContent"]["sequence"], 0,
        "exactly one delayed execution, with the first sequence"
    );
    assert_eq!(body["result"]["structuredContent"]["delayMs"], 1200);
    assert_eq!(
        server.backend.0.calls.load(Ordering::SeqCst),
        1,
        "the idle lifecycle must not replay the host call"
    );

    // The settled session is reaped on its next idle sweep.
    tokio::time::sleep(KEEP_ALIVE * 2).await;
    wait_reaped(&server.sessions, &session_id).await;

    shutdown(server).await;
}

#[tokio::test]
async fn standalone_sse_keeps_session_across_idle_window_then_reaps() {
    let server = spawn_server().await;
    let client = client();
    let session_id = initialize(&client, &server.url).await;

    let stream = client
        .get(&server.url)
        .header("Accept", "text/event-stream")
        .header("mcp-session-id", &session_id)
        .header("Mcp-Protocol-Version", "2025-06-18")
        .send()
        .await
        .expect("standalone GET succeeds");
    assert_eq!(stream.status(), 200, "standalone SSE must open");

    // Silence for several idle windows: the subscribed stream keeps the
    // session alive (#1598).
    tokio::time::sleep(KEEP_ALIVE * 3).await;
    assert!(
        session_alive(&server.sessions, &session_id).await,
        "an open standalone stream must keep the session across the idle window"
    );

    // Once the stream disconnects and nothing else stays active, the session
    // settles within the idle window.
    drop(stream);
    wait_reaped(&server.sessions, &session_id).await;

    shutdown(server).await;
}

#[tokio::test]
async fn client_disconnect_cancels_observation_and_session_settles() {
    let server = spawn_server().await;
    let client = client();
    let session_id = initialize(&client, &server.url).await;

    // Drive the pending call over a raw socket so the disconnect is a real,
    // immediate TCP FIN instead of a pooled client connection that lingers.
    let body = json!({
        "jsonrpc":"2.0","id":2,"method":"tools/call",
        "params":{
            "name":"anywork_fixture_echo",
            "arguments":{"wait":true}
        }
    })
    .to_string();
    let mut socket = tokio::net::TcpStream::connect(server.address)
        .await
        .expect("connect");
    let request = format!(
        "POST /mcp HTTP/1.1\r\n\
         Host: {}\r\n\
         Content-Type: application/json\r\n\
         Accept: application/json, text/event-stream\r\n\
         mcp-session-id: {}\r\n\
         Mcp-Protocol-Version: 2025-06-18\r\n\
         Content-Length: {}\r\n\
         \r\n\
         {}",
        server.address,
        session_id,
        body.len(),
        body,
    );
    use tokio::io::AsyncWriteExt;
    socket
        .write_all(request.as_bytes())
        .await
        .expect("send call");

    let started = std::time::Instant::now();
    let observation = loop {
        let token = server.backend.0.wait_token.lock().unwrap().clone();
        if let Some(token) = token {
            break token;
        }
        assert!(started.elapsed() < TIMEOUT, "host call must be pending");
        tokio::time::sleep(Duration::from_millis(10)).await;
    };

    // Hard client disconnect while the call is pending: dropping the socket
    // closes the TCP connection immediately.
    drop(socket);

    // The transport observation is cancelled cooperatively...
    tokio::time::timeout(TIMEOUT, observation.cancelled())
        .await
        .expect("disconnect must cancel the pending observation");
    while server.backend.0.active.load(Ordering::SeqCst) != 0 {
        server.backend.0.ended.notified().await;
    }
    // ...the abandoned call is not re-run...
    assert_eq!(
        server.backend.0.calls.load(Ordering::SeqCst),
        1,
        "a disconnected observation must not re-run the call"
    );
    // ...and the session without streams settles within the idle window.
    wait_reaped(&server.sessions, &session_id).await;

    shutdown(server).await;
}

#[tokio::test]
async fn graceful_shutdown_joins_listener_with_live_session() {
    let server = spawn_server().await;
    let client = client();
    let session_id = initialize(&client, &server.url).await;
    assert!(session_alive(&server.sessions, &session_id).await);

    shutdown(server).await;
}

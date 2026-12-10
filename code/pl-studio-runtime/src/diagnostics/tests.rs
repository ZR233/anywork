use std::sync::{Arc, Mutex};
use std::time::Duration;

use anyhow::{Context, Result, ensure};
use pl_studio_mcp::{
    HostCall, HostCallOutcome, HostCatalog, HostError, HostInvocation, HostMcpService, HostResult,
    HostTool, HostTools,
};
use rmcp::{
    ServiceExt,
    transport::streamable_http_server::{
        StreamableHttpServerConfig, StreamableHttpService, session::local::LocalSessionManager,
    },
};
use serde_json::{Value, json};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio_util::sync::CancellationToken;
use tracing_subscriber::prelude::*;

#[derive(Clone, Default)]
pub(crate) struct DiagnosticCapture(Arc<Mutex<Vec<u8>>>);

impl<'writer> tracing_subscriber::fmt::MakeWriter<'writer> for DiagnosticCapture {
    type Writer = tracing_subscriber::fmt::writer::MutexGuardWriter<'writer, Vec<u8>>;

    fn make_writer(&'writer self) -> Self::Writer {
        tracing_subscriber::fmt::MakeWriter::make_writer(self.0.as_ref())
    }
}

impl DiagnosticCapture {
    pub(crate) fn install(&self, directives: &str) -> tracing::subscriber::DefaultGuard {
        tracing::subscriber::set_default(self.subscriber(directives).with(
            tracing_subscriber::filter::filter_fn(super::allow_studio_diagnostic),
        ))
    }

    fn subscriber(&self, directives: &str) -> impl tracing::Subscriber + Send + Sync + 'static {
        tracing_subscriber::fmt()
            .with_env_filter(tracing_subscriber::EnvFilter::new(directives))
            .with_ansi(false)
            .without_time()
            .with_writer(self.clone())
            .finish()
    }

    pub(crate) fn text(&self) -> Result<String> {
        Ok(String::from_utf8(self.0.lock().unwrap().clone())?)
    }
}

const SECRET: &str = "synthetic-mcp-status-answer-572ea7";
const STATUS: &str = "anywork_interaction_status";
const QUERY: &str = "anywork_get_tool_task";

#[derive(Clone)]
struct Host;

impl HostTools for Host {
    async fn catalog(&self) -> Result<HostCatalog, HostError> {
        Ok([STATUS, QUERY]
            .into_iter()
            .map(|tool| HostTool {
                tool_id: tool.into(),
                description: "Synthetic interaction result".into(),
                input_schema: serde_json::Map::from_iter([("type".into(), json!("object"))]),
                output_schema: None,
            })
            .collect())
    }

    async fn invoke(
        &self,
        request: HostInvocation,
        _: CancellationToken,
    ) -> Result<HostCallOutcome, HostError> {
        assert!(matches!(request.tool_id.as_str(), STATUS | QUERY));
        Ok(HostCallOutcome::Direct(HostResult::json(
            json!({
                "interactionId":"diagnostics-question", "kind":"question", "status":"resolved",
                "decision":"answered", "answers":{"token":{"answers":[SECRET]}}
            }),
            false,
        )))
    }

    async fn get_call(&self, _: String, _: CancellationToken) -> Result<HostCall, HostError> {
        Err(HostError::InvalidRequest)
    }

    async fn cancel_call(&self, _: String, _: CancellationToken) -> Result<(), HostError> {
        Err(HostError::InvalidRequest)
    }
}

fn initialize() -> Value {
    json!({
        "jsonrpc": "2.0", "id": 1, "method": "initialize",
        "params": {
            "protocolVersion": "2025-03-26", "capabilities": {},
            "clientInfo": {"name": "diagnostics-fixture", "version": "1"}
        }
    })
}

fn initialized() -> Value {
    json!({"jsonrpc": "2.0", "method": "notifications/initialized"})
}

fn call(tool: &str) -> Value {
    json!({"jsonrpc": "2.0", "id": 2, "method": "tools/call", "params": {"name": tool}})
}

async fn exercise_http(json_response: bool, tool: &str) -> Result<String> {
    let cancellation = CancellationToken::new();
    let mut config = StreamableHttpServerConfig::default();
    config.cancellation_token = cancellation.clone();
    config.json_response = json_response;
    let service = StreamableHttpService::new(
        || Ok(HostMcpService::new(Host)),
        Arc::new(LocalSessionManager::default()),
        config,
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
    let url = format!("http://{}/mcp", listener.local_addr()?);
    let stopped = cancellation.clone();
    let server = tokio::spawn(async move {
        axum::serve(listener, axum::Router::new().nest_service("/mcp", service))
            .with_graceful_shutdown(stopped.cancelled_owned())
            .await
    });
    let result = async {
        let client = reqwest::Client::builder()
            .no_proxy()
            .timeout(Duration::from_secs(5))
            .build()?;
        let post = |body: Value| {
            client
                .post(&url)
                .header("accept", "application/json, text/event-stream")
                .json(&body)
        };
        let response = post(initialize()).send().await?.error_for_status()?;
        let session_id = response
            .headers()
            .get("mcp-session-id")
            .context("stateful MCP session ID")?
            .clone();
        response.bytes().await?;
        let request = |body: Value| {
            post(body)
                .header("mcp-session-id", session_id.clone())
                .header("mcp-protocol-version", "2025-03-26")
        };
        request(initialized()).send().await?.error_for_status()?;
        let response = request(call(tool)).send().await?.error_for_status()?;
        Ok(response.text().await?)
    }
    .await;
    cancellation.cancel();
    tokio::time::timeout(Duration::from_secs(5), server).await???;
    result
}

async fn exercise_stdio_codec(tool: &str) -> Result<String> {
    // The binary's stdio pipes use this same official codec and HostMcpService.
    let (server, peer) = tokio::io::duplex(8192);
    let (reader, mut writer) = tokio::io::split(peer);
    let mut reader = BufReader::new(reader);
    let child = tokio::spawn(async move {
        HostMcpService::new(Host)
            .serve(server)
            .await?
            .waiting()
            .await?;
        Ok::<_, anyhow::Error>(())
    });
    writer
        .write_all(format!("{}\n", initialize()).as_bytes())
        .await?;
    let mut response = String::new();
    reader.read_line(&mut response).await?;
    ensure!(serde_json::from_str::<Value>(&response)?["id"] == 1);
    writer
        .write_all(format!("{}\n{}\n", initialized(), call(tool)).as_bytes())
        .await?;
    response.clear();
    reader.read_line(&mut response).await?;
    ensure!(serde_json::from_str::<Value>(&response)?["id"] == 2);
    writer.shutdown().await?;
    tokio::time::timeout(Duration::from_secs(5), child).await???;
    Ok(response)
}

#[tokio::test]
async fn mcp_response_is_private_in_diagnostics_with_debug_and_trace() -> Result<()> {
    // The pinned SDK emits response metadata at debug and the raw payload at trace.
    // Confirm the probe reaches that real payload event before checking Studio filtering.
    let unfiltered = DiagnosticCapture::default();
    {
        let _subscriber =
            tracing::subscriber::set_default(unfiltered.subscriber("debug,rmcp::service=trace"));
        ensure!(exercise_http(true, QUERY).await?.contains(SECRET));
    }
    ensure!(
        unfiltered.text()?.contains(SECRET),
        "baseline must reach rmcp's raw response log"
    );

    for (directives, json_response, tool) in [
        ("debug,rmcp::service=debug", true, STATUS),
        ("trace,rmcp=trace", false, QUERY),
    ] {
        let filtered = DiagnosticCapture::default();
        let _subscriber = filtered.install(directives);
        let http = exercise_http(json_response, tool).await?;
        let stdio =
            tokio::time::timeout(Duration::from_secs(5), exercise_stdio_codec(tool)).await??;
        ensure!(http.contains(SECRET) && stdio.contains(SECRET));
        let log = filtered.text()?;
        ensure!(
            !log.contains(SECRET),
            "MCP response reached Studio diagnostics at {directives}"
        );
        ensure!(
            log.contains("create new session"),
            "safe SDK diagnostics must remain"
        );
    }
    Ok(())
}

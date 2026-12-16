//! Gated loopback MCP protocol fixture. Tests cross the real create/input and shutdown boundaries.
use super::*;
use crate::ThreadMcpLifecycleKind as Lifecycle;
use crate::config::{ConfigPaths, ConfigStore};
use crate::studio::runtime::discovery_fixture::{self, Discovery, Probe};
use crate::studio::runtime::thread_service::test_support::{options, request};
use anyhow::Context;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio_util::sync::CancellationToken;

#[derive(Clone)]
struct Gate {
    reached: CancellationToken,
    release: CancellationToken,
    handshakes: Arc<AtomicUsize>,
    disconnected: Arc<AtomicUsize>,
}

struct Server {
    url: String,
    gate: Gate,
    stop: CancellationToken,
    task: tokio::task::JoinHandle<Result<()>>,
}

impl Server {
    async fn new(failure: &'static str) -> Result<Self> {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
        let url = format!("http://{}/mcp", listener.local_addr()?);
        let gate = Gate {
            reached: CancellationToken::new(),
            release: CancellationToken::new(),
            handshakes: Arc::new(AtomicUsize::new(0)),
            disconnected: Arc::new(AtomicUsize::new(0)),
        };
        let stop = CancellationToken::new();
        let stopping = stop.clone();
        let controls = gate.clone();
        let task = tokio::spawn(async move {
            let mut requests = tokio::task::JoinSet::new();
            loop {
                tokio::select! {
                    () = stopping.cancelled() => break,
                    accepted = listener.accept() => {
                        let socket = accepted?.0;
                        requests.spawn(serve_request(socket, controls.clone(), failure));
                    }
                    result = requests.join_next(), if !requests.is_empty() => { result.unwrap()??; }
                }
            }
            // Do not abort handlers or release gates on shutdown. Production must physically
            // disconnect any blocked request before this fixture can finish.
            while let Some(result) = requests.join_next().await {
                result??;
            }
            Ok(())
        });
        Ok(Self {
            url,
            gate,
            stop,
            task,
        })
    }

    async fn close(self) -> Result<()> {
        self.stop.cancel();
        tokio::time::timeout(Duration::from_secs(3), self.task).await???;
        Ok(())
    }
}

async fn read_request(
    socket: &mut tokio::net::TcpStream,
) -> Result<Option<(String, serde_json::Value)>> {
    let mut bytes = Vec::new();
    let (end, length) = loop {
        let mut buffer = [0; 4096];
        let count = socket.read(&mut buffer).await?;
        if count == 0 {
            return Ok(None);
        }
        bytes.extend_from_slice(&buffer[..count]);
        anyhow::ensure!(bytes.len() <= 1024 * 1024, "fixture request too large");
        if let Some(end) = bytes.windows(4).position(|window| window == b"\r\n\r\n") {
            let header = std::str::from_utf8(&bytes[..end])?;
            let length = header
                .lines()
                .find_map(|line| {
                    let (name, value) = line.split_once(':')?;
                    name.eq_ignore_ascii_case("content-length")
                        .then(|| value.trim().parse::<usize>())
                })
                .transpose()?
                .unwrap_or(0);
            break (end + 4, length);
        }
    };
    while bytes.len() < end + length {
        let mut buffer = [0; 4096];
        let count = socket.read(&mut buffer).await?;
        anyhow::ensure!(count > 0, "fixture body ended early");
        bytes.extend_from_slice(&buffer[..count]);
    }
    let message: serde_json::Value = if length == 0 {
        serde_json::Value::Null
    } else {
        serde_json::from_slice(&bytes[end..end + length])?
    };
    let http_method = std::str::from_utf8(&bytes[..end])?
        .split_whitespace()
        .next()
        .context("HTTP method")?
        .to_owned();
    Ok(Some((http_method, message)))
}

async fn serve_request(mut socket: tokio::net::TcpStream, gate: Gate, failure: &str) -> Result<()> {
    let Some((http_method, message)) = read_request(&mut socket).await? else {
        return Ok(());
    };
    let method = message["method"].as_str().unwrap_or("");

    if method == "initialize" {
        gate.handshakes.fetch_add(1, Ordering::SeqCst);
        gate.reached.cancel();
        let mut byte = [0];
        tokio::select! {
            biased;
            read = socket.read(&mut byte) => {
                anyhow::ensure!(read? == 0, "unexpected pipelined fixture request");
                gate.disconnected.fetch_add(1, Ordering::SeqCst);
                return Ok(());
            }
            () = gate.release.cancelled() => {}
        }
    }
    let id = message["id"].clone();
    let body = match method {
        // Exercise the official legacy fallback; the owner behavior is protocol-independent.
        "server/discover" => serde_json::json!({"jsonrpc":"2.0","id":id,
        "error":{"code":-32601,"message":"fixture uses initialize"}}),
        "initialize" if failure == "handshake" => {
            serde_json::json!({"jsonrpc":"2.0","id":id,
        "error":{"code":-32603,"message":"fixture handshake failure"}})
        }
        "initialize" => serde_json::json!({"jsonrpc":"2.0","id":id,"result":{
        "protocolVersion":"2025-11-25","capabilities":{"tools":{}},
        "serverInfo":{"name":"gated-fixture","version":"1"}}}),
        "tools/list" if failure == "list" => {
            serde_json::json!({"jsonrpc":"2.0","id":id,
        "error":{"code":-32603,"message":"fixture list failure"}})
        }
        "tools/list" => serde_json::json!({"jsonrpc":"2.0","id":id,"result":{
        "tools":[{"name":"probe","description":"isolated probe",
            "inputSchema":{"type":"object","properties":{}}}]}}),
        _ => serde_json::Value::Null,
    };
    let (status, body) = if body.is_null() {
        (
            if http_method == "GET" {
                "405 Method Not Allowed"
            } else if http_method == "DELETE" {
                "200 OK"
            } else {
                "202 Accepted"
            },
            String::new(),
        )
    } else {
        ("200 OK", body.to_string())
    };
    let session = if method == "initialize" {
        "Mcp-Session-Id: fixture-session\r\n"
    } else {
        ""
    };
    let response = format!(
        "HTTP/1.1 {status}\r\n{session}Content-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
        body.len()
    );
    socket.write_all(response.as_bytes()).await?;
    socket.shutdown().await?;
    Ok(())
}

struct Environment {
    _temp: tempfile::TempDir,
    provider: Mutex<Option<pl_provider_fixture::FixtureServer>>,
    home: std::path::PathBuf,
    project_id: String,
    runtime: StudioRuntime,
    prompt_sequence: AtomicUsize,
}
impl Environment {
    async fn new(servers: &[(&str, &Server, bool, &str)]) -> Result<Self> {
        let temp = tempfile::tempdir()?;
        let home = temp.path().join("home");
        let provider = pl_provider_fixture::FixtureServer::start(vec![
            pl_provider_fixture::Step::prompt(
                pl_provider_fixture::Protocol::ResponsesHttp,
                "hello",
                0,
                pl_provider_fixture::Reply::Sse(pl_provider_fixture::responses_text(
                    "done",
                    "initial",
                    "standalone-model",
                )),
            )
            .optional(),
            pl_provider_fixture::Step::prompt(
                pl_provider_fixture::Protocol::ResponsesHttp,
                "hello second",
                1,
                pl_provider_fixture::Reply::Sse(pl_provider_fixture::responses_text(
                    "done",
                    "second",
                    "standalone-model",
                )),
            )
            .optional(),
        ])
        .await?;
        let store = ConfigStore::new(
            ConfigPaths::from_config_dir(&home),
            crate::config::test_config_environment(),
        );
        let mut config = discovery_fixture::configuration(&provider)
            .context("prepare MCP fixture configuration")?;
        config.skills.enabled = false;
        store
            .save(&config)
            .context("save MCP fixture configuration")?;
        let directory = store.paths().mcp_host_dir();
        tokio::fs::create_dir_all(&directory).await?;
        for (id, server, required, extra) in servers {
            tokio::fs::write(
                directory.join(format!("{id}.toml")),
                document(id, server, *required, extra),
            )
            .await?;
        }
        let runtime = StudioRuntime::initialize(options(&home)).await?;
        let workspace = temp.path().join("workspace");
        tokio::fs::create_dir(&workspace).await?;
        let project_id = runtime.open_project(&workspace).await?.id;
        Ok(Self {
            _temp: temp,
            provider: Mutex::new(Some(provider)),
            home,
            project_id,
            runtime,
            prompt_sequence: AtomicUsize::new(0),
        })
    }
    async fn create(&self) -> Result<crate::StudioStartNewThreadResponse> {
        let mut request = request(crate::ThreadWorkspaceMode::Local);
        let prompt_index = self.prompt_sequence.fetch_add(1, Ordering::Relaxed);
        request.input.input_id = format!("standalone-start-{prompt_index}");
        if prompt_index == 1 {
            request.input.text = "hello second".into();
        }
        self.runtime
            .create_thread_command(self.project_id.clone(), request, None)
            .await
    }

    async fn discover(
        &self,
        thread: &any_agent::thread::AgentHost,
        ids: &[&str],
    ) -> Result<Discovery> {
        let mut snapshots = thread.subscribe();
        tokio::time::timeout(Duration::from_secs(5), async {
            while let Some(snapshot) = snapshots.next().await {
                use any_agent::thread::input::InputState;
                if let any_agent::thread::input::InputExecution::Failed { error } =
                    &snapshot.input_execution
                {
                    return Err(anyhow::Error::new(error.clone()));
                }
                if snapshot.execution.is_none()
                    && snapshot
                        .inputs
                        .iter()
                        .all(|input| input.state != InputState::Pending)
                {
                    return Ok(());
                }
            }
            anyhow::bail!("Thread closed before its submitted input settled")
        })
        .await
        .context("initial MCP fixture input did not settle")??;
        let probe = Probe::queue(
            self.provider
                .lock()
                .unwrap()
                .as_mut()
                .context("fixture provider")?,
            ids,
        );
        probe.run(thread).await
    }

    async fn shutdown(&self) -> Result<()> {
        let result = self.runtime.shutdown_runtime().await;
        let provider = self.provider.lock().unwrap().take();
        if let Some(provider) = provider {
            provider.finish().await?;
        }
        result?;
        Ok(())
    }
}
fn document(id: &str, server: &Server, required: bool, extra: &str) -> String {
    format!(
        "schema_version = 1\nid = \"{id}\"\nkind = \"server\"\ntransport = \"streamableHttp\"\nurl = \"{}\"\nrequired = {required}\n{extra}",
        server.url
    )
}
async fn wait_state(
    runtime: &StudioRuntime,
    id: &str,
    server: &str,
    state: Lifecycle,
) -> Result<()> {
    let observation = runtime
        .mcp()
        .observe_thread(id.to_owned(), Default::default())?;
    while let Some(frame) = observation.next().await? {
        if frame
            .value
            .servers
            .iter()
            .any(|entry| entry.id == server && entry.lifecycle == state)
        {
            return Ok(());
        }
    }
    anyhow::bail!("Thread MCP observation closed before {server} reached {state:?}")
}

fn tool_id(server: &str) -> String {
    format!("mcp__{server}__probe")
}
async fn wait_tool(
    env: &Environment,
    thread: &any_agent::thread::AgentHost,
    id: String,
) -> Result<()> {
    let mut snapshots = thread.subscribe();
    let mut recovery = env.runtime.lifecycle.recovery.subscribe();
    let mut checked_revision = None;

    loop {
        let revision = thread.snapshot().runtime_bundle.revision;
        if checked_revision != Some(revision) {
            checked_revision = Some(revision);
            if env.discover(thread, &[&id]).await?.found(&id) {
                return Ok(());
            }
        }
        let issues = env.runtime.recovery_issues();
        if let Some(issue) = issues
            .iter()
            .find(|issue| issue.category == crate::studio::StudioRecoveryIssueCategory::ToolCatalog)
        {
            anyhow::bail!("{}", issue.message);
        }
        tokio::select! {
            snapshot = snapshots.next() => { snapshot.context("Thread closed before MCP tool refresh")?; }
            changed = recovery.changed() => { changed?; }
        }
    }
}

#[tokio::test]
async fn optional_preparation_accepts_before_handshake_then_refreshes_and_reports_failure()
-> Result<()> {
    tokio::time::timeout(Duration::from_secs(20), async {
        let good = Server::new("").await?;
        let failed = Server::new("list").await?;
        let env = Environment::new(&[
            ("optional", &good, false, "startup_timeout_secs = 60\n"),
            ("failed", &failed, false, "startup_timeout_secs = 60\n"),
        ])
        .await?;
        let response = env.create().await?;
        good.gate.reached.cancelled().await;
        failed.gate.reached.cancelled().await;
        assert!(!good.gate.release.is_cancelled());
        assert!(
            response.submission.cursor > 0,
            "input accepted while both handshakes are held"
        );

        let thread = env.runtime.ensure_thread_owner(&response.thread.id).await?;

        let optional = tool_id("optional");
        assert!(!env.discover(&thread, &[&optional]).await?.found(&optional));

        let initial = env.runtime.mcp().read_thread(&response.thread.id).await?;
        assert!(
            initial
                .servers
                .iter()
                .all(|entry| entry.lifecycle == Lifecycle::Connecting)
        );
        good.gate.release.cancel();
        failed.gate.release.cancel();
        wait_state(
            &env.runtime,
            &response.thread.id,
            "optional",
            Lifecycle::Available,
        )
        .await?;
        wait_state(
            &env.runtime,
            &response.thread.id,
            "failed",
            Lifecycle::Unavailable,
        )
        .await?;
        wait_tool(&env, &thread, optional).await?;

        assert!(
            env.runtime
                .mcp()
                .read_thread(&response.thread.id)
                .await?
                .generation
                > initial.generation
        );
        env.shutdown().await?;

        good.close().await?;

        failed.close().await?;
        Ok::<_, anyhow::Error>(())
    })
    .await?
}

#[tokio::test]
async fn mixed_preparation_waits_only_required_and_reuses_its_ready_connection() -> Result<()> {
    tokio::time::timeout(Duration::from_secs(20), async {
        let required = Server::new("").await?;
        let optional = Server::new("").await?;
        let env = Environment::new(&[
            ("required", &required, true, "startup_timeout_secs = 60\n"),
            ("optional", &optional, false, "startup_timeout_secs = 60\n"),
        ])
        .await?;
        let creating = env.create();
        tokio::pin!(creating);
        tokio::select! {
            () = required.gate.reached.cancelled() => {}
            result = &mut creating => panic!("required handshake was bypassed: {result:?}"),
        }
        assert!(futures::poll!(&mut creating).is_pending());
        required.gate.release.cancel();

        let response = creating.await?;

        optional.gate.reached.cancelled().await;
        assert!(!optional.gate.release.is_cancelled());
        assert!(response.submission.cursor > 0);
        let thread = env.runtime.ensure_thread_owner(&response.thread.id).await?;
        let required_id = tool_id("required");
        let optional_id = tool_id("optional");
        let initial = env.discover(&thread, &[&required_id, &optional_id]).await?;
        assert!(initial.found(&required_id));
        assert!(!initial.found(&optional_id));
        optional.gate.release.cancel();
        wait_tool(&env, &thread, optional_id).await?;
        assert_eq!(required.gate.handshakes.load(Ordering::SeqCst), 1);
        env.shutdown().await?;
        required.close().await?;
        optional.close().await?;
        Ok::<_, anyhow::Error>(())
    })
    .await?
}

async fn check_rejected_required_preparation(failure: &'static str, extra: &str) -> Result<()> {
    tokio::time::timeout(Duration::from_secs(30), async {
        let server = Server::new(failure).await?;
        if failure != "timeout" {
            server.gate.release.cancel();
        }
        let env = Environment::new(&[("required", &server, true, extra)]).await?;
        let draft = env.runtime.sessions().get_or_create_session_draft().await?;
        let request = request(crate::ThreadWorkspaceMode::Local);
        let error = env
            .runtime
            .create_thread_command(env.project_id.clone(), request.clone(), None)
            .await
            .expect_err("enabled required failure must reject creation");
        assert!(
            format!("{error:#}").contains("required MCP server"),
            "{error:#}"
        );
        let mut rows = env
            .runtime
            .store
            .list_threads_for_project(&env.project_id)
            .await?;
        let thread = rows
            .pop()
            .context("published root after first-input rejection")?;
        assert!(rows.is_empty());
        assert_eq!(thread.visibility, crate::studio::ThreadVisibility::Active);
        let recovered = env
            .runtime
            .sessions()
            .read_session_retry_input(crate::ThreadId::new(&thread.id)?)
            .await?
            .context("direct start retained its original input")?;
        assert_eq!(recovered.content.text, request.input.text);
        assert_eq!(
            env.runtime
                .sessions()
                .get_or_create_session_draft()
                .await?
                .identity,
            draft.identity
        );
        assert!(
            env.runtime
                .create_thread_command(env.project_id.clone(), request, None)
                .await
                .is_err()
        );
        assert_eq!(
            env.runtime
                .store
                .list_threads_for_project(&env.project_id)
                .await?
                .len(),
            1
        );
        assert!(
            env.runtime
                .session_commands
                .domain
                .table()
                .observed_threads()
                .is_empty()
        );
        env.shutdown().await?;
        server.close().await
    })
    .await
    .with_context(|| format!("required MCP {failure} case did not settle"))?
}

#[tokio::test]
async fn required_handshake_failure_keeps_explicit_retry() -> Result<()> {
    check_rejected_required_preparation("handshake", "startup_timeout_secs = 2\n").await
}

#[tokio::test]
async fn required_tool_list_failure_keeps_explicit_retry() -> Result<()> {
    check_rejected_required_preparation("list", "startup_timeout_secs = 2\n").await
}

#[tokio::test]
async fn required_timeout_keeps_explicit_retry() -> Result<()> {
    check_rejected_required_preparation("timeout", "startup_timeout_secs = 1\n").await
}

#[tokio::test]
async fn required_missing_credential_keeps_explicit_retry() -> Result<()> {
    check_rejected_required_preparation(
        "credential",
        "bearer_token_env_var = \"ANYWORK_ISOLATED_MCP_MISSING_CREDENTIAL_6802B2ED\"\n",
    )
    .await
}

#[tokio::test]
async fn first_draft_mcp_rejection_keeps_the_published_session_and_saved_input() -> Result<()> {
    let server = Server::new("credential").await?;
    let env = Environment::new(&[(
        "required",
        &server,
        true,
        "bearer_token_env_var = \"ANYWORK_ISOLATED_MCP_MISSING_CREDENTIAL_6802B2ED\"\n",
    )])
    .await?;
    let initial = env.runtime.sessions().get_or_create_session_draft().await?;
    let draft = env
        .runtime
        .sessions()
        .save_session_draft(
            initial.identity.thread_id,
            initial.revision,
            crate::SessionDraftContent {
                workspace_id: Some(env.project_id.clone()),
                text: "hello".into(),
                backend: crate::DraftBackend::Native {
                    route: Some(request(crate::ThreadWorkspaceMode::Local).route),
                    service_tier: None,
                },
                ..Default::default()
            },
        )
        .await?;
    let thread_id = &draft.identity.thread_id;
    let expected = crate::DraftStartRequest {
        thread_id: thread_id.clone(),
        expected_revision: draft.revision,
        operation_id: "first-draft-required-mcp".into(),
        workspace_id: env.project_id.clone(),
    };
    let state = env
        .runtime
        .submit_session_draft(expected.clone(), None)
        .await?;
    let crate::DraftStartState::NativeNeedsInput { thread, .. } = &state else {
        anyhow::bail!("the rejected input was not retained: {state:?}");
    };
    assert_eq!(thread.id, thread_id.as_str());
    assert_eq!(thread.visibility, crate::studio::ThreadVisibility::Active);
    assert_eq!(
        env.runtime.read_draft_start(expected.clone()).await?,
        Some(state)
    );
    let saved = env
        .runtime
        .sessions()
        .read_session_retry_input(thread_id.clone())
        .await?
        .context("the published composer can recover the frozen input")?;
    assert_eq!(saved.identity, draft.identity);
    assert_eq!(saved.content.text, "hello");
    assert_eq!(saved.active_start.as_ref(), Some(&expected));
    env.shutdown().await?;
    let reopened = StudioRuntime::initialize(options(&env.home)).await?;
    assert!(
        reopened
            .sessions()
            .read_session_retry_input(thread_id.clone())
            .await?
            .is_some()
    );
    reopened
        .discard_session_retry_input(thread_id.clone(), expected.operation_id)
        .await?;
    reopened.shutdown_runtime().await?;
    let reopened = StudioRuntime::initialize(options(&env.home)).await?;
    assert!(
        reopened
            .sessions()
            .read_session_retry_input(thread_id.clone())
            .await?
            .is_none()
    );
    reopened.shutdown_runtime().await?;
    server.close().await
}

#[tokio::test]
async fn disabled_required_server_accepts_creation_without_starting() -> Result<()> {
    tokio::time::timeout(Duration::from_secs(30), async {
        let server = Server::new("disabled").await?;
        server.gate.release.cancel();
        let env = Environment::new(&[("required", &server, true, "enabled = false\n")]).await?;
        env.create().await?;
        assert_eq!(server.gate.handshakes.load(Ordering::SeqCst), 0);
        env.shutdown().await?;
        server.close().await
    })
    .await
    .context("disabled required MCP case did not settle")?
}

#[tokio::test]
async fn invalid_reconnect_preserves_pending_optional_preparation() -> Result<()> {
    tokio::time::timeout(Duration::from_secs(20), async {
        for failure in ["", "list"] {
            let server = Server::new(failure).await?;
            let env =
                Environment::new(&[("optional", &server, false, "startup_timeout_secs = 60\n")])
                    .await?;
            let response = env.create().await?;
            server.gate.reached.cancelled().await;
            let thread = env.runtime.ensure_thread_owner(&response.thread.id).await?;
            // The actor's initial directory is installed and answers discovery while the
            // optional handshake remains held. A rejected command must not fence that owner.
            let optional = tool_id("optional");
            assert!(!env.discover(&thread, &[&optional]).await?.found(&optional));
            let before = env.runtime.mcp().read_thread(&response.thread.id).await?;
            assert_eq!(before.servers[0].lifecycle, Lifecycle::Connecting);

            let rejected = tokio::time::timeout(
                Duration::from_secs(2),
                env.runtime
                    .mcp()
                    .reconnect_thread(crate::ReconnectThreadMcpRequest {
                        thread_id: response.thread.id.clone(),
                        server_id: Some("missing".into()),
                    }),
            )
            .await
            .context("invalid reconnect waited for the unrelated optional handshake")?
            .expect_err("a missing reconnect target must be rejected");
            let public = rejected
                .downcast_ref::<crate::StudioError>()
                .context("invalid reconnect must preserve its public error classification")?;
            assert_eq!(public.code, crate::StudioErrorCode::InvalidArgument);
            assert!(rejected.to_string().contains("not enabled"), "{rejected:#}");
            assert!(!server.gate.release.is_cancelled());
            assert_eq!(
                env.runtime.mcp().read_thread(&response.thread.id).await?,
                before,
                "rejection must not mutate the existing preparation projection"
            );

            server.gate.release.cancel();
            let expected = if failure.is_empty() {
                Lifecycle::Available
            } else {
                Lifecycle::Unavailable
            };
            wait_state(&env.runtime, &response.thread.id, "optional", expected).await?;
            if failure.is_empty() {
                wait_tool(&env, &thread, optional).await?;
            }
            assert_eq!(server.gate.handshakes.load(Ordering::SeqCst), 1);
            env.shutdown().await?;
            server.close().await?;
        }
        Ok::<_, anyhow::Error>(())
    })
    .await?
}

#[tokio::test]
async fn pending_preparation_is_joined_on_configuration_reconnect_and_shutdown() -> Result<()> {
    tokio::time::timeout(Duration::from_secs(30), async {
        for action in [
            "configuration",
            "reconnect",
            "changed-failed-reconnect",
            "shutdown",
        ] {
            let server = Server::new("").await?;
            let replacement = if action == "changed-failed-reconnect" {
                let server = Server::new("list").await?;
                server.gate.release.cancel();
                Some(server)
            } else {
                None
            };
            let env =
                Environment::new(&[("optional", &server, false, "startup_timeout_secs = 60\n")])
                    .await?;
            let response = env.create().await?;
            server.gate.reached.cancelled().await;
            if action == "shutdown" {
                env.shutdown().await?;
                assert!(server.gate.disconnected.load(Ordering::SeqCst) > 0);
            } else if action.ends_with("reconnect") {
                if let Some(replacement) = &replacement {
                    let directory = ConfigPaths::from_config_dir(&env.home).mcp_host_dir();
                    tokio::fs::write(
                        directory.join("optional.toml"),
                        document("optional", replacement, false, ""),
                    )
                    .await?;
                    // Freeze the legitimate interval between catalog commit and per-owner
                    // reconciliation. Explicit reconnect must not present the old endpoint's
                    // ready lease as readiness of this newly committed, failing endpoint.
                    env.runtime
                        .config_runtime
                        .reload_mcp_catalog(&McpScope::Host)?;
                }
                let reconnecting =
                    env.runtime
                        .mcp()
                        .reconnect_thread(crate::ReconnectThreadMcpRequest {
                            thread_id: response.thread.id.clone(),
                            server_id: None,
                        });
                tokio::pin!(reconnecting);
                assert!(futures::poll!(&mut reconnecting).is_pending());
                server.gate.release.cancel();
                let result = reconnecting.await;
                if let Some(replacement) = &replacement {
                    assert!(result.is_err());
                    let state = env.runtime.mcp().read_thread(&response.thread.id).await?;
                    assert_eq!(state.servers[0].endpoint_summary, replacement.url);
                    assert_eq!(state.servers[0].lifecycle, Lifecycle::Unavailable);
                } else {
                    assert_eq!(result?.servers[0].lifecycle, Lifecycle::Available);
                    assert_eq!(server.gate.handshakes.load(Ordering::SeqCst), 2);
                }
                env.shutdown().await?;
            } else {
                let directory = ConfigPaths::from_config_dir(&env.home).mcp_host_dir();
                tokio::fs::write(
                    directory.join("optional.toml"),
                    document("optional", &server, false, "enabled = false\n"),
                )
                .await?;
                env.runtime.mcp().reload_catalog(&McpScope::Host).await?;
                server.gate.release.cancel();
                assert_eq!(server.gate.handshakes.load(Ordering::SeqCst), 1);
                let state = env.runtime.mcp().read_thread(&response.thread.id).await?;
                assert!(
                    state
                        .servers
                        .iter()
                        .all(|entry| entry.lifecycle != Lifecycle::Available)
                );
                env.shutdown().await?;
                let closed = env.runtime.mcp().read_thread(&response.thread.id).await?;
                assert!(
                    closed.servers.is_empty(),
                    "no late producer publication after close"
                );
            }
            server.close().await?;
            if let Some(replacement) = replacement {
                replacement.close().await?;
            }
        }
        Ok::<_, anyhow::Error>(())
    })
    .await?
}

#[tokio::test]
async fn zhipu_builtins_are_omitted_from_threads_and_tools_without_enabled_account() -> Result<()> {
    tokio::time::timeout(Duration::from_secs(20), async {
        let custom = Server::new("").await?;
        custom.gate.release.cancel();
        let env = Environment::new(&[("local_ok", &custom, false, "startup_timeout_secs = 60\n")])
            .await?;

        // Seed all 4 Zhipu built-ins (enabled = true in TOML) into Host catalog.
        let paths = ConfigPaths::from_config_dir(&env.home);
        for doc in crate::config::McpFileV1::default_host_builtins() {
            let filename = crate::config::canonical_mcp_filename(&doc.id)?;
            tokio::fs::write(paths.mcp_host_dir().join(filename), doc.encode()?).await?;
        }
        env.runtime.mcp().reload_catalog(&McpScope::Host).await?;

        // Without any Zhipu account, catalog marks all 4 built-ins as MissingPrereq.
        let catalog = env.runtime.mcp().read_catalog(&McpScope::Host)?;
        for id in crate::config::builtin_mcp_server_ids() {
            let entry = catalog
                .entries
                .iter()
                .find(|item| item.id == id)
                .with_context(|| format!("missing builtin catalog entry {id}"))?;
            assert!(entry.built_in);
            assert_eq!(
                entry.config_status,
                crate::McpConfigStatusKind::MissingPrereq
            );
        }

        // Opening a Thread includes only local_ok and omits all zhipu_* servers & tools.
        let response = env.create().await?;
        wait_state(
            &env.runtime,
            &response.thread.id,
            "local_ok",
            Lifecycle::Available,
        )
        .await?;
        let thread_state = env.runtime.mcp().read_thread(&response.thread.id).await?;
        assert_eq!(
            thread_state
                .servers
                .iter()
                .map(|entry| entry.id.as_str())
                .collect::<Vec<_>>(),
            vec!["local_ok"]
        );
        let thread = env.runtime.ensure_thread_owner(&response.thread.id).await?;
        wait_tool(&env, &thread, tool_id("local_ok")).await?;
        let zhipu_probe_ids = [
            "mcp__zhipu_search__webSearchPrime",
            "mcp__zhipu_reader__webReader",
            "mcp__zhipu_zread__search_doc",
            "mcp__zhipu_vision__analyze_image",
        ];
        let discovery = env.discover(&thread, &zhipu_probe_ids).await?;
        for id in zhipu_probe_ids {
            assert!(
                !discovery.found(id),
                "unavailable builtin tool {id} must not be registered"
            );
        }

        // Adding a disabled zhipu-coding-plan account (with saved built-ins toggled off so
        // re-enabling does not hit external network) still keeps catalog/account lifecycle wired.
        for id in crate::config::builtin_mcp_server_ids() {
            let doc = crate::config::McpFileV1::new_builtin(id, false, None);
            let filename = crate::config::canonical_mcp_filename(id)?;
            tokio::fs::write(paths.mcp_host_dir().join(filename), doc.encode()?).await?;
        }
        env.runtime.mcp().reload_catalog(&McpScope::Host).await?;

        let revision = env.runtime.settings().read()?.config.revision;
        let created = env
            .runtime
            .accounts()
            .create(crate::CreateAccountRequest {
                operation_id: "create-zhipu-plan".to_owned(),
                expected_revision: revision,
                account: crate::AccountSettingsUpdate {
                    account_id: "zhipu-plan".to_owned(),
                    authentication: Default::default(),
                    remote_compaction_policy: None,
                    template_id: Some("zhipu-coding-plan".to_owned()),
                    protocol: "zhipu-openai".to_owned(),
                    name: "Zhipu Coding Plan".to_owned(),
                    base_url: "https://open.bigmodel.cn/api/coding/paas/v4".to_owned(),
                    secret: crate::AccountSecretUpdate::Replace {
                        value: "test-zhipu-token".to_owned(),
                    },
                    initial_billing_policy: None,
                    custom_models: Vec::new(),
                    model_connection_modes: Vec::new(),
                    model_auto_compact_limits: Vec::new(),
                },
            })
            .await?;
        let catalog = env.runtime.mcp().read_catalog(&McpScope::Host)?;
        for id in crate::config::builtin_mcp_server_ids() {
            assert_eq!(
                catalog
                    .entries
                    .iter()
                    .find(|item| item.id == id)
                    .unwrap()
                    .config_status,
                crate::McpConfigStatusKind::Disabled
            );
        }
        assert!(
            env.runtime
                .config_runtime
                .take_pending_mcp_reconcile_scopes()
                .is_empty()
        );

        // Disabling the account immediately flips built-ins back to MissingPrereq and drains reconcile.
        let disabled = env
            .runtime
            .accounts()
            .patch(crate::PatchAccountRequest {
                operation_id: "disable-zhipu-plan".to_owned(),
                expected_revision: created.snapshot.config.revision,
                account_id: "zhipu-plan".to_owned(),
                enabled: Some(false),
                authentication: Default::default(),
                remote_compaction_policy: None,
                name: Default::default(),
                base_url: Default::default(),
                template_id: Default::default(),
                protocol: Default::default(),
                secret: crate::AccountSecretUpdate::Preserve,
                custom_models: Default::default(),
            })
            .await?;
        let catalog = env.runtime.mcp().read_catalog(&McpScope::Host)?;
        for id in crate::config::builtin_mcp_server_ids() {
            assert_eq!(
                catalog
                    .entries
                    .iter()
                    .find(|item| item.id == id)
                    .unwrap()
                    .config_status,
                crate::McpConfigStatusKind::MissingPrereq
            );
        }
        assert!(
            env.runtime
                .config_runtime
                .take_pending_mcp_reconcile_scopes()
                .is_empty()
        );

        // Re-enabling then removing the account returns to MissingPrereq with zero zhipu_* in thread.
        let reenabled = env
            .runtime
            .accounts()
            .patch(crate::PatchAccountRequest {
                operation_id: "reenable-zhipu-plan".to_owned(),
                expected_revision: disabled.snapshot.config.revision,
                account_id: "zhipu-plan".to_owned(),
                enabled: Some(true),
                authentication: Default::default(),
                remote_compaction_policy: None,
                name: Default::default(),
                base_url: Default::default(),
                template_id: Default::default(),
                protocol: Default::default(),
                secret: crate::AccountSecretUpdate::Preserve,
                custom_models: Default::default(),
            })
            .await?;
        env.runtime
            .accounts()
            .remove(crate::RemoveAccountRequest {
                operation_id: "remove-zhipu-plan".to_owned(),
                expected_revision: reenabled.snapshot.config.revision,
                account_id: "zhipu-plan".to_owned(),
                replacement_account_id: None,
            })
            .await?;
        let catalog = env.runtime.mcp().read_catalog(&McpScope::Host)?;
        for id in crate::config::builtin_mcp_server_ids() {
            assert_eq!(
                catalog
                    .entries
                    .iter()
                    .find(|item| item.id == id)
                    .unwrap()
                    .config_status,
                crate::McpConfigStatusKind::MissingPrereq
            );
        }
        assert!(
            env.runtime
                .config_runtime
                .take_pending_mcp_reconcile_scopes()
                .is_empty()
        );
        let thread_state = env.runtime.mcp().read_thread(&response.thread.id).await?;
        assert_eq!(
            thread_state
                .servers
                .iter()
                .map(|entry| entry.id.as_str())
                .collect::<Vec<_>>(),
            vec!["local_ok"]
        );

        env.shutdown().await?;
        custom.close().await?;
        Ok::<_, anyhow::Error>(())
    })
    .await?
}

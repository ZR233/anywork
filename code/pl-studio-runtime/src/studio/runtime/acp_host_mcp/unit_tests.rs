//! Unit tests for ACP Host MCP.

use std::sync::{Arc, atomic::Ordering};

use anyhow::{Context, Result, ensure};
use pl_acp::session::schema;
use pl_studio_mcp::{HostCallOutcome, HostInvocation, HostTools};
use reqwest::{Client, header};
use serde_json::{Value, json};
use tokio_util::sync::CancellationToken;

use crate::acp_transport_fixture::AcpTransportFixture as Fixture;

use super::{HostMcp, StudioAgentHost, workspace_instructions};
use crate::studio::runtime::acp_workspace_tools::WorkspaceTools;
use crate::studio::thread_factory::PreparedAcpWorkspace;
use pl_tool::{
    command::WorkspaceExecutionBinding,
    environment::{ExecutionEnvironment, ExecutionOs, ShellDialect},
    remote::{SshServerProfile, SshWorkspaceBinding},
    workspace::{AgentWorkspace, SessionFiles, ToolWorkspace},
};
use std::{path::PathBuf, time::Duration};

impl HostMcp {
    async fn start_with_workflow(
        host: StudioAgentHost,
        caller: crate::AgentId,
        domain_closed: CancellationToken,
        is_root: bool,
        frontend: Option<&std::path::Path>,
        workflow_plan: Option<Arc<crate::studio::runtime::acp_business::AcpWorkflowPlanOwner>>,
    ) -> Result<(Self, schema::McpServer)> {
        Self::start_fixture(
            host,
            caller,
            domain_closed,
            is_root,
            frontend,
            None,
            workflow_plan,
        )
        .await
    }

    async fn start_bound(
        host: StudioAgentHost,
        caller: crate::AgentId,
        domain_closed: CancellationToken,
        is_root: bool,
        frontend: Option<&std::path::Path>,
        workspace: Option<Arc<WorkspaceTools>>,
    ) -> Result<(Self, schema::McpServer)> {
        Self::start_fixture(
            host,
            caller,
            domain_closed,
            is_root,
            frontend,
            workspace,
            None,
        )
        .await
    }

    async fn start_fixture(
        host: StudioAgentHost,
        caller: crate::AgentId,
        domain_closed: CancellationToken,
        is_root: bool,
        frontend: Option<&std::path::Path>,
        workspace: Option<Arc<WorkspaceTools>>,
        workflow_plan: Option<Arc<crate::studio::runtime::acp_business::AcpWorkflowPlanOwner>>,
    ) -> Result<(Self, schema::McpServer)> {
        let mut service = Self::pending(
            host,
            caller,
            domain_closed,
            crate::config::test_instructions(),
            pl_bus::Bus::new(),
        );
        match service
            .launch(is_root, frontend, workspace, workflow_plan, None, None)
            .await
        {
            Ok(definition) => Ok((service, definition)),
            Err(error) => {
                service
                    .close()
                    .await
                    .context("failed to reclaim rejected MCP transport")?;
                service
                    .close_tools()
                    .await
                    .context("failed to reclaim rejected MCP tools")?;
                Err(error)
            }
        }
    }
}

#[derive(Clone)]
struct HttpMcp {
    client: Client,
    url: String,
    bearer: String,
    session_id: Option<String>,
    modern: bool,
    task_capability: bool,
    next_id: u64,
}

impl HttpMcp {
    fn from_definition(definition: schema::McpServer) -> Result<Self> {
        let schema::McpServer::Http(server) = definition else {
            anyhow::bail!("Host MCP did not provide an HTTP server definition");
        };
        let bearer = server
            .headers
            .iter()
            .find(|item| item.name.eq_ignore_ascii_case("authorization"))
            .and_then(|item| item.value.strip_prefix("Bearer "))
            .context("Host MCP bearer header is missing")?
            .to_owned();
        Ok(Self {
            client: Client::new(),
            url: server.url,
            bearer,
            session_id: None,
            modern: false,
            task_capability: false,
            next_id: 1,
        })
    }

    async fn post(&self, mut body: Value, bearer: Option<&str>) -> Result<reqwest::Response> {
        let mut request = self
            .client
            .post(&self.url)
            .header(header::CONTENT_TYPE, "application/json")
            .header(header::ACCEPT, "application/json, text/event-stream");
        if let Some(bearer) = bearer {
            request = request.bearer_auth(bearer);
        }
        if !self.modern
            && let Some(session_id) = &self.session_id
        {
            request = request.header("mcp-session-id", session_id);
        }
        if self.modern {
            use rmcp::model::{
                ClientCapabilities, Implementation, ProtocolVersion, RequestMetaObject,
            };
            let version = ProtocolVersion::V_2026_07_28;
            let method = body["method"].as_str().context("MCP method")?;
            request = request
                .header("mcp-protocol-version", version.as_str())
                .header("mcp-method", method);
            let name_field = match method {
                "tasks/get" | "tasks/update" | "tasks/cancel" => "taskId",
                _ => "name",
            };
            if let Some(name) = body["params"][name_field].as_str() {
                request = request.header("mcp-name", name);
            }
            let capabilities = if self.task_capability {
                ClientCapabilities::builder().enable_tasks().build()
            } else {
                ClientCapabilities::default()
            };
            body["params"]["_meta"] =
                serde_json::to_value(RequestMetaObject::with_client_context(
                    version,
                    Implementation::default(),
                    capabilities,
                ))?;
        }
        Ok(request.json(&body).send().await?)
    }

    async fn rpc_result(
        response: reqwest::Response,
        expected_id: u64,
        operation: &str,
    ) -> Result<Value> {
        let status = response.status();
        let content_type = response
            .headers()
            .get(header::CONTENT_TYPE)
            .and_then(|value| value.to_str().ok())
            .unwrap_or("<missing>")
            .to_owned();
        let body = response.bytes().await?;
        ensure!(
            status.is_success(),
            "MCP {operation} request {expected_id} failed with HTTP status {status}: {}",
            String::from_utf8_lossy(&body[..body.len().min(512)])
        );
        if content_type.starts_with("application/json") {
            return serde_json::from_slice(&body)
                .with_context(|| format!("decode MCP {operation} JSON response"));
        }
        ensure!(
            content_type.starts_with("text/event-stream"),
            "MCP {operation} returned unsupported content type {content_type}"
        );
        let body = std::str::from_utf8(&body)
            .with_context(|| format!("decode MCP {operation} event stream as UTF-8"))?;
        for line in body.lines() {
            let Some(data) = line.strip_prefix("data:") else {
                continue;
            };
            let Ok(message) = serde_json::from_str::<Value>(data.trim()) else {
                continue;
            };
            if message["id"] == expected_id {
                return Ok(message);
            }
        }
        anyhow::bail!("MCP {operation} event stream omitted response id {expected_id}")
    }

    async fn initialize(&mut self) -> Result<()> {
        self.session_id = None;
        let id = self.next_id;
        let response = self
            .post(
                json!({
                    "jsonrpc": "2.0",
                    "id": id,
                    "method": "initialize",
                    "params": {
                        "protocolVersion": "2025-03-26",
                        "capabilities": {},
                        "clientInfo": {"name": "host-mcp-integration-test", "version": "1"}
                    }
                }),
                Some(&self.bearer),
            )
            .await?;
        self.session_id = response
            .headers()
            .get("mcp-session-id")
            .map(|value| value.to_str().map(str::to_owned))
            .transpose()?;
        let result = Self::rpc_result(response, id, "initialize").await?;
        ensure!(
            result["result"]["protocolVersion"].is_string(),
            "MCP initialize response is missing protocolVersion"
        );
        self.next_id += 1;
        let response = self
            .post(
                json!({"jsonrpc": "2.0", "method": "notifications/initialized"}),
                Some(&self.bearer),
            )
            .await?;
        ensure!(
            response.status().is_success(),
            "MCP initialized notification failed with HTTP status {}",
            response.status()
        );
        Ok(())
    }

    async fn request(&mut self, method: &str, params: Value) -> Result<Value> {
        let id = self.next_id;
        self.next_id += 1;
        let response = self
            .post(
                json!({"jsonrpc": "2.0", "id": id, "method": method, "params": params}),
                Some(&self.bearer),
            )
            .await?;
        let result = Self::rpc_result(response, id, method).await?;
        ensure!(result["id"] == id, "MCP response id did not match request");
        Ok(result)
    }

    async fn discard_tool_response(&mut self, name: &str, arguments: Value) -> Result<()> {
        let id = self.next_id;
        self.next_id += 1;
        let response = self
            .post(
                json!({
                    "jsonrpc":"2.0", "id":id, "method":"tools/call",
                    "params":{"name":name,"arguments":arguments}
                }),
                Some(&self.bearer),
            )
            .await?;
        ensure!(
            response.status().is_success(),
            "MCP request did not reach the service"
        );
        // Read the finite HTTP response and discard its undecoded frame. The caller
        // gets no receipt or identity, even though the original host has replied.
        ensure!(
            !response.bytes().await?.is_empty(),
            "no original reply to discard"
        );
        Ok(())
    }

    async fn tool(&mut self, name: &str, arguments: Value) -> Result<Value> {
        let response = self
            .request("tools/call", json!({"name":name,"arguments":arguments}))
            .await?;
        ensure!(
            response["error"].is_null(),
            "MCP protocol failure: {response}"
        );
        ensure!(
            response["result"]["isError"] != true,
            "MCP tool failed: {response}"
        );
        Ok(response["result"]["structuredContent"].clone())
    }
}

struct SshWorkspaceMcp<'a> {
    fixture: &'a Fixture,
    root: PathBuf,
    target: crate::AcpSessionTarget,
    host: StudioAgentHost,
    caller: crate::AgentId,
    cancellation: CancellationToken,
    binding: PreparedAcpWorkspace,
    config: crate::config::StudioConfig,
    services: &'a mut Vec<(HostMcp, Arc<WorkspaceTools>)>,
}

impl SshWorkspaceMcp<'_> {
    fn transfer_binding(&self) -> Result<PreparedAcpWorkspace> {
        use crate::studio::{
            transfer::{Remote, TransferBinding},
            worktree::worktree_lease::{WorkspaceEndpoint, WorkspaceIdentity},
        };
        let mut binding = self.binding.clone();
        let remote = binding.remote.as_ref().context("test SSH binding")?;
        binding.transfer = Some(TransferBinding {
            store: self.fixture.runtime.store.clone(),
            thread_id: self.target.thread_id.clone(),
            workspace: binding.workspace.clone(),
            identity: WorkspaceIdentity::canonical(
                WorkspaceEndpoint::from_profile(Some(&remote.profile)),
                self.root.to_str().context("business root")?.into(),
            )?,
            host: pl_remote_helper::Executor::local()?,
            shutdown: self.cancellation.clone(),
            remote: Remote::Test {
                executor: Arc::new(tokio::sync::RwLock::new(
                    self.binding.execution.executor().clone(),
                )),
                drop_checkpoint_ack: None,
                cancel_after_bind: None,
                host_root: self
                    .fixture
                    .runtime
                    .store
                    .product()
                    .paths()
                    .home()
                    .join("transfer-host"),
            },
        });
        Ok(binding)
    }

    async fn authorize_transfer_source(&self, path: &std::path::Path) -> Result<String> {
        use crate::studio::store::attachment::authority::FileVersion;
        let path = tokio::fs::canonicalize(path).await?;
        let file = tokio::fs::File::open(&path).await?;
        let version = FileVersion::read(&file).await?;
        let filename = path
            .file_name()
            .and_then(|name| name.to_str())
            .context("filename")?
            .into();
        let authorization = crate::HostAttachmentAuthorization::new(
            &self.target.session_id,
            &self.target.thread_id,
            "attachment-transfer-test",
            path,
            filename,
            &version,
        )?;
        let id = authorization.authorization_id.clone();
        let _publication = self
            .fixture
            .runtime
            .store
            .record_attachments(&self.target.thread_id, Vec::new(), vec![authorization])
            .await?;
        Ok(id)
    }

    async fn start(&mut self, config: &crate::config::StudioConfig) -> Result<HttpMcp> {
        let tools = WorkspaceTools::new(self.binding.clone(), config);
        let (service, definition) = HostMcp::start_bound(
            self.host.clone(),
            self.caller.clone(),
            self.cancellation.clone(),
            true,
            None,
            Some(tools.clone()),
        )
        .await?;
        self.services.push((service, tools));
        let mut peer = HttpMcp::from_definition(definition)?;
        peer.initialize().await?;
        Ok(peer)
    }

    async fn start_default(&mut self) -> Result<HttpMcp> {
        self.start(&self.config.clone()).await
    }
}

#[tokio::test]
async fn native_transfer_uses_the_thread_factory_registration_and_authoritative_result()
-> Result<()> {
    use any_agent::{
        context::ContextContent,
        model::{
            DynModelSession, ModelError, ModelRequest, ModelSession, ModelStepOutput,
            ModelToolCall, PreparedModelCall,
        },
        thread::{AgentHost, ModelStepLimit, ToolOutcome, TurnInput, TurnOutcome, task::TaskKind},
    };
    struct TransferModel(Option<Value>);
    impl ModelSession for TransferModel {
        async fn prepare(
            &mut self,
            request: ModelRequest,
        ) -> Result<PreparedModelCall, ModelError> {
            let mut tools: Vec<_> = request
                .tools
                .iter()
                .map(|tool| tool.tool_id.as_str())
                .collect();
            tools.sort_unstable();
            assert_eq!(
                tools,
                ["api", "return_control_now", "run_code", "task", "wait"]
            );
            let (tool_calls, content) = match self.0.take() {
                Some(args) => (
                    vec![ModelToolCall {
                        call_id: "transfer-program".into(),
                        tool_id: "run_code".into(),
                        arguments: any_agent::context::OpaquePayload::text(format!(
                            "--! wake_ms=-1\n{}",
                            pl_provider_fixture::source_with_args(
                                "return tools.transfer_file(args)",
                                &args
                            )
                        )),
                        presentation_contract: None,
                        rejection: None,
                    }],
                    vec![],
                ),
                None => (
                    vec![],
                    vec![ContextContent::Text {
                        text: "Transfer finished".into(),
                    }],
                ),
            };
            Ok(PreparedModelCall::new(async move {
                Ok(ModelStepOutput {
                    attempt_id: request.attempt_id,
                    base_context_revision: request.context.revision,
                    tool_calls,
                    content,
                    turn_action: Default::default(),
                    private_context: None,
                    usage: Default::default(),
                })
            }))
        }
        async fn close(&mut self) -> Result<(), ModelError> {
            Ok(())
        }
    }
    with_ssh_workspace(|h| {
        Box::pin(async move {
            let source = h.fixture.home.path().join("native-source.txt");
            let bytes = b"native catalog transfer";
            tokio::fs::write(&source, bytes).await?;
            let id = h.authorize_transfer_source(&source).await?;
            let binding = h
                .transfer_binding()?
                .transfer
                .context("Native transfer binding")?;
            let mut registrations = Vec::new();
            crate::studio::thread_factory::bind_native_transfer(
                &mut registrations,
                binding,
                any_agent::tool::opaque::ToolAuthorization::unique(),
            )?;
            registrations.push(pl_tool::lua::LuaTool::new().registration()?);
            registrations.push(any_agent::control::api::register()?);
            registrations.push(any_agent::control::task_control::register()?);
            registrations.push(any_agent::control::return_control_now::register()?);
            registrations.push(any_agent::control::wait::register()?);
            let host = AgentHost::start(
                h.target.thread_id.clone(),
                DynModelSession::new(TransferModel(Some(json!({
                    "action": "start", "source": {"kind":"attached_source", "authorization_id":id},
                    "destination": {"domain":"workspace", "path":"native-delivery.txt"},
                })))),
            )?;
            let outcome = async {
                host.register_tools(registrations).await?;
                let turn = host
                    .run_turn(TurnInput {
                        turn_id: "native-transfer".into(),
                        attempt_prefix: "start".into(),
                        content: vec![ContextContent::Text {
                            text: "Transfer the authorized file".into(),
                        }],
                        max_model_steps: ModelStepLimit::Limited(
                            std::num::NonZeroU32::new(3).unwrap(),
                        ),
                        cancellation: CancellationToken::new(),
                    })
                    .await?;
                ensure!(turn.outcome == TurnOutcome::Completed && turn.model_steps == 2);
                let snapshot = host.snapshot();
                let tasks = || {
                    snapshot
                        .tasks
                        .values()
                        .chain(snapshot.terminal_tasks.iter())
                };
                let program = tasks()
                    .find(|task| task.kind == TaskKind::Program)
                    .context("Native transfer program")?;
                let receipts =
                    crate::test_fixture_program_evidence::program_receipts(&snapshot.context);
                let [(call, receipt)] = receipts.as_slice() else {
                    anyhow::bail!("expected one Native transfer Program receipt");
                };
                ensure!(*call == "transfer-program" && receipt["id"] == program.id);
                let reports =
                    crate::test_fixture_program_evidence::program_reports(&snapshot.context);
                let [report] = reports.as_slice() else {
                    anyhow::bail!("expected one Native transfer Program completion");
                };
                ensure!(report.source_id == program.id && report.event["id"] == program.id);
                ensure!(!report.content.is_empty());
                let transfer = tasks()
                    .find(|task| {
                        task.tool_id == "transfer_file"
                            && task.origin_program_id.as_deref() == Some(program.id.as_str())
                    })
                    .context("Transfer invocation owned by the program")?;
                let result = host
                    .wait_task(&transfer.id, CancellationToken::new())
                    .await?;
                ensure!(
                    matches!(result.outcome, ToolOutcome::Succeeded),
                    "Native transfer failed: {:?}",
                    result.outcome
                );
                let value = result.output.data().context("Native transfer receipt")?;
                ensure!(value["bytes"] == bytes.len().to_string());
                ensure!(tokio::fs::read(h.root.join("native-delivery.txt")).await? == bytes);
                Ok::<_, anyhow::Error>(())
            }
            .await;
            let close = host.close().await;
            outcome?;
            close?;
            Ok(())
        })
    })
    .await
}

async fn with_ssh_workspace(
    check: impl for<'a, 'f> FnOnce(
        &'a mut SshWorkspaceMcp<'f>,
    ) -> futures::future::BoxFuture<'a, Result<()>>,
) -> Result<()> {
    use futures::FutureExt;

    let fixture = Fixture::new("replay").await?;
    let root = fixture.home.path().join("business-target");
    tokio::fs::create_dir(&root).await?;
    let (client, server) = tokio::io::duplex(64 * 1024);
    let helper = tokio::spawn(pl_remote_helper::serve_connection(server));
    let executor = pl_remote_helper::Executor::remote(client).await?;
    let mut target = None;
    let mut services = Vec::new();
    let result = std::panic::AssertUnwindSafe(async {
        let mut open = fixture.open().await?;
        Fixture::ready(&mut open).await?;
        target = Some(open.target.clone());
        let owner = fixture
            .runtime
            .session_commands
            .domain
            .table()
            .get(&crate::SessionId::new(open.target.session_id.clone())?)
            .context("session owner")?;
        let resources = owner
            .resident_acp(&open.target.thread_id)?
            .context("ACP resources")?;
        let identity = fixture
            .runtime
            .workspaces
            .directory_state
            .agent_execution_identity(&open.target.thread_id)
            .context("member identity")?
            .0;
        let host = owner.acp_agent_host(
            &identity,
            &resources,
            &fixture.runtime.config_runtime.agent_profiles_snapshot()?,
            fixture.runtime.config_runtime.read()?.config.delegation,
        )?;
        let execution = WorkspaceExecutionBinding::new(
            executor.clone(),
            root.to_str().context("business root")?,
        )?;
        let files = SessionFiles::new(&open.target.thread_id);
        pl_tool::workspace::prepare_session_files(&execution.files(), &files).await?;
        let mut config = fixture.runtime.config_runtime.read()?.config;
        config.runtime.tool_capabilities.git = true;
        let profile = Arc::new(SshServerProfile {
            alias: "in-process-helper".into(),
            host_name: "fixture".into(),
            port: 22,
            username: "fixture".into(),
            identity_file: None,
        });
        let workspace_identity =
            crate::studio::worktree::worktree_lease::WorkspaceIdentity::canonical(
                crate::studio::worktree::worktree_lease::WorkspaceEndpoint::from_profile(Some(
                    &profile,
                )),
                execution.root().into(),
            )?;
        let binding = PreparedAcpWorkspace {
            workspace: ToolWorkspace::new(AgentWorkspace::local(&root).with_session_files(files)),
            identity: workspace_identity,
            execution: execution.clone(),
            environment: ExecutionEnvironment::for_ssh(
                ExecutionOs::Linux,
                ShellDialect::Bash,
                "/bin/bash",
            ),
            skills: None,
            lsp: None,
            remote: Some(SshWorkspaceBinding {
                profile,
                execution: execution.clone(),
                execution_environment: ExecutionEnvironment::for_ssh(
                    ExecutionOs::Linux,
                    ShellDialect::Bash,
                    "/bin/bash",
                ),
            }),
            store: pl_studio_storage::resource_store::FileResourceStore::new(
                fixture
                    .runtime
                    .store
                    .product()
                    .session_resources_dir_for(&fixture.workspace.id, &open.target.thread_id)?,
            ),
            host_scratch: fixture
                .runtime
                .store
                .product()
                .session_scratch_dir_for(&fixture.workspace.id, &open.target.thread_id)?,
            transfer: None,
        };
        let mut workspace = SshWorkspaceMcp {
            fixture: &fixture,
            root,
            target: open.target,
            host,
            caller: identity.agent_id,
            cancellation: resources.cancellation.clone(),
            binding,
            config,
            services: &mut services,
        };
        check(&mut workspace).await
    })
    .catch_unwind()
    .await;
    let mut cleanup = Ok(());
    for (mut service, tools) in services {
        for closed in [
            service.close().await,
            service
                .close_program(crate::session::ClosePurpose::Preserve)
                .await,
            tools.close().await,
            service.close_tools().await,
        ] {
            if let Err(error) = closed {
                cleanup = cleanup.and(Err(error));
            }
        }
    }
    if let Some(target) = target {
        match fixture.runtime.acp().close_session(target).await {
            Ok(close) if close.local_complete => {}
            Ok(close) => cleanup = cleanup.and(Err(anyhow::anyhow!("ACP close: {close:?}"))),
            Err(error) => cleanup = cleanup.and(Err(error)),
        }
    }
    let closed = executor.close().await;
    let helper = tokio::time::timeout(Duration::from_secs(5), helper).await;
    let shutdown = fixture.runtime.shutdown_runtime().await;
    result.unwrap_or_else(|panic| std::panic::resume_unwind(panic))?;
    cleanup?;
    closed?;
    helper???;
    shutdown?;
    Ok(())
}

#[tokio::test]
async fn acp_without_mcp_tracks_lsp_readiness_in_the_same_program_owner() -> Result<()> {
    async fn expect_catalog(peer: &mut HttpMcp, ids: &[&str]) -> Result<()> {
        tokio::time::timeout(Duration::from_secs(10), async {
            loop {
                let reply = peer.tool("anywork_api", json!({"group":"lsp"})).await?;
                let actual = reply["tools"].as_array().context("LSP catalog")?;
                if actual
                    .iter()
                    .map(|item| item["id"].as_str())
                    .eq(ids.iter().copied().map(Some))
                {
                    return Ok::<_, anyhow::Error>(());
                }
                tokio::task::yield_now().await;
            }
        })
        .await
        .context("ACP catalog did not converge")?
    }

    with_ssh_workspace(|workspace| Box::pin(async move {
            let lsp = workspace.fixture.runtime.session_commands.thread_factory
                .prepare_acp_lsp("fixture-project", &workspace.binding.workspace, &workspace.binding.execution).await?;
            let registry = lsp.registry.clone();
            workspace.binding.lsp = Some(Arc::new(lsp));
            workspace.config.runtime.tool_capabilities.lsp = true;
            workspace.config.runtime.tool_capabilities.mcp = false;
            let mut peer = workspace.start_default().await?;
            let status = &["lsp_status"];
            expect_catalog(&mut peer, status).await?;
            let configuration = workspace.root.join(".anywork/lsp/fixture.toml");
            tokio::fs::create_dir_all(configuration.parent().unwrap()).await?;
            let script = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../pl-tool/tests/support/lsp_fixture.py");
            let args = serde_json::to_string(&["-u", script.to_str().unwrap(), "{workspaceRoot}/lsp-requests.jsonl"])?;
            tokio::fs::write(&configuration, format!(
                "schema_version = 1\nid = 'fixture'\ncommand = 'python3'\nargs = {args}\nlanguage_ids = ['fixture']\nextensions = ['fixture']\noperations = ['hover']\n"
            )).await?;
            registry.refresh_workspace_configuration(&workspace.root).await;
            expect_catalog(&mut peer, &["lsp_capabilities","lsp_query","lsp_status"]).await?;
            tokio::fs::remove_file(&configuration).await?;
            registry.refresh_workspace_configuration(&workspace.root).await;
            expect_catalog(&mut peer, status).await?;
            Ok(())
        })).await
}

#[tokio::test]
async fn lsp_tools_stay_with_their_frozen_executor_when_the_ssh_profile_rebinds() -> Result<()> {
    with_ssh_workspace(|fixture| Box::pin(async move {
            use pl_agent_tool::Tool as _;
            use pl_tool::lsp::{LspToolKind, ThreadLspTool};

            let factory = &fixture.fixture.runtime.session_commands.thread_factory;
            let workspace = &fixture.binding.workspace;
            let first = &fixture.binding.execution;
            let (pipe, helper) = tokio::io::duplex(64 * 1024);
            let replacement_helper = tokio::spawn(pl_remote_helper::serve_connection(helper));
            let replacement_executor = pl_remote_helper::Executor::remote(pipe).await?;
            let second = WorkspaceExecutionBinding::new(replacement_executor.clone(), first.root())?;
            let (returning_pipe, returning_peer) = tokio::io::duplex(64 * 1024);
            let returning_helper = tokio::spawn(pl_remote_helper::serve_connection(returning_peer));
            let returning_executor = pl_remote_helper::Executor::remote(returning_pipe).await?;
            let third = WorkspaceExecutionBinding::new(returning_executor.clone(), first.root())?;
            // Both physical connections resolve the very same path and inherit the same profile
            // selection. Publishing B after A must never change A's view of that directory.
            let configuration = fixture.root.join(".anywork/lsp/fixture.toml");
            tokio::fs::create_dir_all(configuration.parent().unwrap()).await?;
            let file = fixture.root.join("source.fixture");
            tokio::fs::write(&file, "source\n").await?;
            let peer = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../pl-tool/tests/support/lsp_fixture.py");
            let input = |json: serde_json::Value| any_agent::context::OpaquePayload::new("application/json", 1, json.to_string());
            let invocation = || any_agent::tool::opaque::CallContext {
                thread_id: fixture.target.thread_id.clone(),
                turn_id: "lsp-test".into(),
                call_id: "query".into(),
                cancellation: Default::default(),
                extensions: Default::default(),
                catalog: Arc::from([]),
                extension_sequence: 0,
                grant: Default::default(),
                context: Default::default(),
                history_fence: 0,
                model_projection: None,
                tasks: None,
            }.into();
            let write_config = |label: &str| {
                let content = format!(
                    "schema_version = 1
id = 'fixture'
display_name = '{label}'
command = 'python3'
args = {}
language_ids = ['fixture']
extensions = ['fixture']
operations = ['hover']
[env]
LSP_FIXTURE_HOVER = '{label}'
",
                    serde_json::to_string(&["-u", peer.to_str().unwrap(), "{workspaceRoot}/lsp-requests.jsonl"]).unwrap(),
                );
                tokio::fs::write(&configuration, content)
            };
            let tool = |lsp: &crate::studio::thread_factory::PreparedAcpLsp, kind: LspToolKind| {
                ThreadLspTool::new(lsp.registry.clone(), lsp.paths.clone(), kind, kind.declaration())
            };
            let request = || input(json!({"languageId":"fixture","operation":"hover","filePath":"source.fixture","line":1,"character":1}));
            let result = async {
                write_config("first host").await?;
                let acp = factory.prepare_acp_lsp("fixture-project", workspace, first).await?;
                tokio::time::timeout(Duration::from_secs(10), acp.lease.wait_initialized()).await??;
                let original = tool(&acp, LspToolKind::Query);
                let first_data = original.execute(request()?, invocation()).await?;
                ensure!(first_data.data().unwrap()["result"].as_str().unwrap().contains("first host"));

                write_config("replacement host").await?;
                let replacement = factory.prepare_acp_lsp("fixture-project", workspace, &second).await?;
                tokio::time::timeout(Duration::from_secs(10), replacement.lease.wait_initialized()).await??;
                for (lsp, name) in [(&acp, "first host"), (&replacement, "replacement host")] {
                    for kind in [LspToolKind::Status, LspToolKind::Capabilities] {
                        let data = tool(lsp, kind).execute(input(json!({}))?, invocation()).await?;
                        assert_eq!(data.data().unwrap()["servers"][0]["displayName"], name);
                    }
                    let data = tool(lsp, LspToolKind::Query).execute(request()?, invocation()).await?;
                    ensure!(data.data().unwrap()["result"].as_str().unwrap().contains(name));
                }
                let old_target = crate::LspProjectResetTarget {
                    workspace_id: "fixture-project".into(),
                    executor_id: first.executor().id().to_string(),
                    workspace_root: first.root().to_owned(),
                };
                let current = factory.lsp_host_binding("fixture-project", &second)?;
                let before_stale_reset = current.registry.snapshots_for_workspace(&current.root).await;
                assert_eq!(before_stale_reset[0].phase, pl_lsp::runtime::LspLifecyclePhase::Ready);
                let stale = current.reset(&old_target, Some("fixture".into())).await
                    .expect_err("old SSH executor must not authorize a reset on its replacement")
                    .downcast::<crate::StudioError>()?;
                assert_eq!(stale.code, crate::StudioErrorCode::Conflict);
                assert_eq!(stale.reason(), Some(crate::StudioErrorReason::StaleLspBinding.label()));
                assert_eq!(current.registry.snapshots_for_workspace(&current.root).await, before_stale_reset);
                let query_after_stale_reset = tool(&replacement, LspToolKind::Query)
                    .execute(request()?, invocation()).await?;
                ensure!(query_after_stale_reset.data().unwrap()["result"].as_str().unwrap().contains("replacement host"));

                acp.lease.close().await?;
                first.executor().close().await?;
                for kind in [LspToolKind::Status, LspToolKind::Capabilities, LspToolKind::Query] {
                    let args = if matches!(kind, LspToolKind::Query) { request()? } else { input(json!({}))? };
                    assert!(tool(&acp, kind).execute(args, invocation()).await.is_err());
                }
                let after_old_close = tool(&replacement, LspToolKind::Query).execute(request()?, invocation()).await?;
                ensure!(after_old_close.data().unwrap()["result"].as_str().unwrap().contains("replacement host"));
                write_config("first host reconnected").await?;
                let returning = factory.prepare_acp_lsp("fixture-project", workspace, &third).await?;
                tokio::time::timeout(Duration::from_secs(10), returning.lease.wait_initialized()).await??;
                let again = tool(&returning, LspToolKind::Query).execute(request()?, invocation()).await?;
                ensure!(again.data().unwrap()["result"].as_str().unwrap().contains("first host reconnected"));
                assert!(original.execute(request()?, invocation()).await.is_err());
                replacement.lease.close().await?;
                let returned_after_close = tool(&returning, LspToolKind::Status)
                    .execute(input(json!({}))?, invocation()).await?;
                assert_eq!(returned_after_close.data().unwrap()["servers"][0]["displayName"], "first host reconnected");
                returning.lease.close().await?;
                Ok::<(), anyhow::Error>(())
            }.await;
            let (replacement_closed, returning_closed) =
                tokio::join!(replacement_executor.close(), returning_executor.close());
            let joined = tokio::time::timeout(Duration::from_secs(5), async {
                tokio::join!(replacement_helper, returning_helper)
            }).await;
            result?;
            replacement_closed?;
            returning_closed?;
            let (replacement_joined, returning_joined) = joined?;
            replacement_joined??;
            returning_joined??;
            Ok(())
        })).await
}

#[tokio::test]
async fn acp_delivers_workspace_images_without_exposing_image_inspection() -> Result<()> {
    for remote in [false, true] {
        with_ssh_workspace(|workspace| {
                Box::pin(async move {
                    if remote {
                        workspace.binding = workspace.transfer_binding()?;
                    } else {
                        workspace.binding.execution = WorkspaceExecutionBinding::new(
                            pl_remote_helper::Executor::local()?,
                            workspace.root.to_str().context("business root")?,
                        )?;
                        workspace.binding.environment = ExecutionEnvironment::detect_local();
                        workspace.binding.remote = None;
                        workspace.binding.identity =
                            crate::studio::worktree::worktree_lease::WorkspaceIdentity::canonical(
                                crate::studio::worktree::worktree_lease::WorkspaceEndpoint::Local,
                                workspace.binding.execution.root().into(),
                            )?;
                    }
                    let mut png = std::io::Cursor::new(Vec::new());
                    image::DynamicImage::new_rgb8(2, 2)
                        .write_to(&mut png, image::ImageFormat::Png)?;
                    let png = png.into_inner();
                    tokio::fs::write(workspace.root.join("capture.png"), &png).await?;
                    let mut peer = workspace.start_default().await?;
                    let (service, tools) = workspace.services.last().context("Host MCP service")?;
                    let instructions = workspace_instructions(
                        &crate::config::test_instructions(),
                        &workspace.config.instructions,
                        &workspace.host.identity,
                        "planner",
                        workspace.root.to_str().context("business root")?,
                        tools,
                        None,
                    )
                    .await?;
                    assert!(instructions.contains("## 工作过程与沟通"));
                    assert!(instructions.contains("## ACP 协议差异"));
                    assert!(!instructions.contains("## Native 工具与通道"));
                    assert!(!instructions.contains("{{OUTPUT_CHANNEL_RULE}}"));
                    assert!(!instructions.contains("view_image"));
                    assert!(instructions.contains("tools.show_files"));
                    assert!(instructions.contains("If transfer_file is enabled and authorized"));

                    let discovered = peer
                        .tool(
                            "anywork_api",
                            json!({"full":true,"ids":["view_image","show_files"]}),
                        )
                        .await?;
                    let [show] = discovered["tools"]
                        .as_array()
                        .context("tool catalog")?
                        .as_slice()
                    else {
                        anyhow::bail!("expected only show_files: {discovered}");
                    };
                    assert_eq!(show["id"], "show_files");

                    let program = peer
                        .tool(
                            "anywork_run_code",
                            json!({"input": r#"
local name = table.concat({"view", "image"}, "_")
for _, call in ipairs({
    function() return tools.view_image({path="capture.png"}) end,
    function() return tools[name]({path="capture.png"}) end,
    function() return mcp.call(name, "{}") end,
}) do
    local ok, err = pcall(call)
    assert(not ok and string.find(tostring(err), "absent from this program", 1, true), tostring(err))
end
return tools.show_files({files={{kind="workspace", path="capture.png"}}})
"#}),
                        )
                        .await?;
                    let owner = service.program_owner().context("Program owner")?;
                    let id = program["id"].as_str().context("Program id")?;
                    let result = owner.wait_task(id, CancellationToken::new()).await?;
                    ensure!(
                        matches!(result.outcome, any_agent::thread::ToolOutcome::Succeeded),
                        "image delivery Program failed: {:?}",
                        result.outcome
                    );
                    let snapshot = owner.snapshot();
                    let task = snapshot
                        .terminal_tasks
                        .iter()
                        .find(|task| {
                            task.tool_id == "show_files"
                                && task.origin_program_id.as_deref() == Some(id)
                        })
                        .context("show_files task")?;
                    let delivery = owner.wait_task(&task.id, CancellationToken::new()).await?;
                    let receipt = pl_tool::file_display::saved_file_display_receipt(
                        delivery.output.details(),
                    )?
                    .context("image delivery receipt")?;
                    assert!(matches!(
                        receipt.files.as_slice(),
                        [pl_tool::file_display::FileDisplayResult::Ready {
                            modality: crate::AttachmentModality::Image,
                            ..
                        }]
                    ));

                    if remote {
                        let program = peer.tool("anywork_run_code", json!({"input": r#"
return tools.transfer_file({
    action="start",
    source={kind="session_path", domain="workspace", path="capture.png"},
    destination={domain="host"},
})
"#})).await?;
                        let id = program["id"].as_str().context("transfer Program id")?;
                        let result = owner.wait_task(id, CancellationToken::new()).await?;
                        ensure!(
                            matches!(result.outcome, any_agent::thread::ToolOutcome::Succeeded),
                            "image transfer Program failed: {:?}", result.outcome
                        );
                        let uploads = workspace.fixture.runtime.store.product().paths().home()
                            .join("transfer-host")
                            .join(SessionFiles::flat(&workspace.target.thread_id).uploads());
                        assert_eq!(tokio::fs::read(uploads.join("capture.png")).await?, png);
                    }
                    Ok(())
                })
            })
            .await?;
    }
    Ok(())
}

#[tokio::test]
async fn host_mcp_rejects_invalid_exec_purpose_before_process_admission() -> Result<()> {
    with_ssh_workspace(|workspace| {
        Box::pin(async move {
            let mut peer = workspace.start_default().await?;
            let discovery = peer
                .tool(
                    "anywork_api",
                    json!({"full":true,"ids":["exec"],"toolSummary":"Inspect command input requirements"}),
                )
                .await?;
            assert!(
                discovery["tools"][0]["input"]["schema"]["required"]
                    .as_array()
                    .context("exec required input fields")?
                    .contains(&json!("purpose"))
            );
            let owner = workspace
                .services
                .last()
                .context("Host MCP service")?
                .0
                .program_owner()
                .context("Program owner")?
                .clone();
            let source = r#"
                for _, input in ipairs({
                    {command="touch rejected-purpose"},
                    {command="touch rejected-purpose", purpose=json.null},
                    {command="touch rejected-purpose", purpose=""},
                    {command="touch rejected-purpose", purpose=" \t　"},
                    {command="touch rejected-purpose", purpose="检查\n目录"},
                    {command="touch rejected-purpose", purpose="检查\r目录"},
                    {command="touch rejected-purpose", purpose="检查目录\n"},
                }) do
                    local ok, err = pcall(tools.exec, input)
                    assert(not ok and err.code=="invalid_argument", json.encode(err))
                end
                assert(#proc.ps()==0)
                assert(#tools.list_commands({activeOnly=false}).commands==0)
                return "invalid purposes rejected before admission"
            "#;
            let receipt = peer
                .tool("anywork_run_code", json!({"input":source, "mode":"detach"}))
                .await?;
            let result = owner
                .wait_task(
                    receipt["id"].as_str().context("Program receipt id")?,
                    CancellationToken::new(),
                )
                .await?;
            assert!(
                matches!(result.outcome, any_agent::thread::ToolOutcome::Succeeded),
                "{result:?}"
            );
            assert_eq!(
                result.output.data().context("Program output")?["output"],
                "invalid purposes rejected before admission"
            );
            assert!(!workspace.root.join("rejected-purpose").exists());
            Ok(())
        })
    })
    .await
}

#[tokio::test]
async fn recovered_wait_and_submission_use_the_original_workspace_program() -> Result<()> {
    with_ssh_workspace(|workspace| {
            Box::pin(async move {
                let mut peer = workspace.start_default().await?;
                let listing = peer.request("tools/list", json!({})).await?;
                let advertised: std::collections::BTreeSet<_> = listing["result"]["tools"]
                    .as_array()
                    .context("MCP tool catalog")?
                    .iter()
                    .filter_map(|tool| tool["name"].as_str())
                    .collect();
                assert_eq!(
                    advertised,
                    [
                        "anywork_api",
                        "anywork_run_code",
                        "anywork_task",
                        "anywork_wait"
                    ]
                    .into()
                );
                let mut instructions = String::new();
                workspace.services.last().context("Host MCP service")?.0
                    .append_tool_instructions(&mut instructions);
                let named_tools: std::collections::BTreeSet<_> = instructions
                    .split(|c: char| !(c.is_ascii_alphanumeric() || c == '_'))
                    .filter(|word| word.starts_with("anywork_") && *word != "anywork_")
                    .collect();
                assert_eq!(named_tools, advertised);
                assert!(instructions.contains("anywork_wait"));
                let discovery = peer
                    .tool(
                        "anywork_api",
                        json!({"full":true,"ids":["exec","git_status"],"toolSummary":"Find authorized workspace tools"}),
                    )
                    .await?;
                assert_eq!(discovery["tools"][0]["id"], "exec");
                assert_eq!(discovery["tools"][0]["call"], r#"tools["exec"](args)"#);

                let source = r#"--! wake_ms=-1
local pid = tools.exec({purpose='验证命令执行与输出', command="printf marker >> marker.txt; while [ ! -f release.txt ]; do sleep 0.02; done; printf output"})
return proc.wait(pid)"#;
                let args = json!({"input":source, "clientRequestId":"once", "mode":"detach"});
                peer.discard_tool_response("anywork_run_code", args.clone())
                    .await?;
                let mut reconnect = peer.clone();
                reconnect.initialize().await?;
                let receipt = reconnect.tool("anywork_run_code", args.clone()).await?;
                let recovered = reconnect
                    .tool(
                        "anywork_task",
                        json!({"op":"list","clientRequestId":"once"}),
                    )
                    .await?;
                assert_eq!(receipt["id"], recovered["tasks"][0]["id"]);
                assert_eq!(recovered["tasks"].as_array().unwrap().len(), 1);
                let mut cursor = Value::Null;
                for _ in 0..2 {
                    let empty = peer.tool("anywork_wait", json!({
                        "cursor":cursor, "timeoutMs":100
                    })).await?;
                    assert_eq!(empty["reason"], "observationDeadline");
                    assert_eq!(empty["events"], json!([]));
                    cursor = empty["cursor"].clone();
                    let running = peer.tool("anywork_task", json!({
                        "op":"get", "id":receipt["id"]
                    })).await?;
                    assert_eq!(running["status"], "running");
                }
                let read_id = peer.next_id;
                peer.next_id += 1;
                let counter = workspace.services.last().context("Host MCP service")?.0.observed_counter();
                let before = counter.load(Ordering::Acquire);
                let waiting_peer = peer.clone();
                let wait_cursor = cursor.clone();
                let awaiting = tokio::spawn(async move {
                    waiting_peer.post(json!({
                        "jsonrpc":"2.0", "id":read_id, "method":"tools/call",
                        "params":{"name":"anywork_wait","arguments":{"cursor":wait_cursor,"timeoutMs":10000}}
                    }), Some(&waiting_peer.bearer)).await
                });
                tokio::time::timeout(std::time::Duration::from_secs(2), async {
                    while counter.load(Ordering::Acquire) == before {
                        tokio::time::sleep(std::time::Duration::from_millis(1)).await;
                    }
                }).await?;
                let cancellation = peer.post(json!({
                    "jsonrpc":"2.0","method":"notifications/cancelled",
                    "params":{"requestId":read_id,"reason":"fixture disconnects the observer"}
                }), Some(&peer.bearer)).await?;
                assert!(cancellation.status().is_success());
                awaiting.abort();
                let _ = awaiting.await;
                let running = reconnect.tool("anywork_task", json!({
                    "op":"get","id":receipt["id"]
                })).await?;
                assert_eq!(running["status"], "running");
                tokio::fs::write(workspace.root.join("release.txt"), b"release").await?;

                let wait = json!({"cursor":cursor,"timeoutMs":10000});
                reconnect
                    .discard_tool_response("anywork_wait", wait.clone())
                    .await?;
                let offered = peer.tool("anywork_wait", wait.clone()).await?;
                assert_eq!(offered["events"][0]["type"], "task_completed");
                assert_eq!(offered["events"][0]["id"], receipt["id"]);
                assert_eq!(offered, reconnect.tool("anywork_wait", wait).await?);
                let empty = peer
                    .tool(
                        "anywork_wait",
                        json!({"cursor":offered["cursor"],"timeoutMs":100}),
                    )
                    .await?;
                assert_eq!(empty["events"], json!([]));
                assert_eq!(empty["cursor"], offered["cursor"]);
                assert_eq!(empty["reason"], "idle");

                let original = reconnect
                    .tool("anywork_task", json!({"op":"read","id":receipt["id"],"toolSummary":"Read the original Program"}))
                    .await?;
                assert_eq!(original["terminal"], true);
                assert!(original["content"].as_str().unwrap().contains("output"));
                assert_eq!(
                    tokio::fs::read_to_string(workspace.root.join("marker.txt")).await?,
                    "marker"
                );
                Ok(())
            })
        })
        .await
}

#[tokio::test]
async fn dropping_an_auto_http_request_preserves_the_accepted_program() -> Result<()> {
    with_ssh_workspace(|workspace| {
            Box::pin(async move {
                let peer = workspace.start_default().await?;
                let mut reconnect = peer.clone();
                reconnect.initialize().await?;
                let args = json!({"clientRequestId":"disconnect-once","input": r#"
local pid = tools.exec({purpose='验证命令执行与输出', command="printf once >> disconnect.txt; while [ ! -f finish.txt ]; do sleep 0.02; done; printf result"})
return proc.wait(pid)"#});
                let input = args.clone();
                let abandoned = tokio::spawn(async move {
                    let mut peer = peer;
                    peer.tool("anywork_run_code", input).await
                });
                tokio::time::timeout(Duration::from_secs(5), async {
                    while !tokio::fs::try_exists(workspace.root.join("disconnect.txt")).await? {
                        tokio::time::sleep(Duration::from_millis(10)).await;
                    }
                    Ok::<_, std::io::Error>(())
                }).await??;
                assert!(!abandoned.is_finished(), "auto response arrived before its Program finished");
                abandoned.abort();
                assert!(abandoned.await.unwrap_err().is_cancelled());

                let mut detached = args;
                detached["mode"] = json!("detach");
                let receipt = reconnect.tool("anywork_run_code", detached).await?;
                let tasks = reconnect.tool("anywork_task", json!({
                    "op":"list","clientRequestId":"disconnect-once"
                })).await?;
                assert_eq!(tasks["tasks"].as_array().context("Program list")?.len(), 1);
                assert_eq!(tasks["tasks"][0]["id"], receipt["id"]);
                assert_eq!(tasks["tasks"][0]["status"], "running");

                tokio::fs::write(workspace.root.join("finish.txt"), "").await?;
                let observed = reconnect.tool("anywork_wait", json!({
                    "until":"all","taskIds":[receipt["id"]],"timeoutMs":5000
                })).await?;
                assert_eq!(observed["reason"], "conditionMet");
                let events = observed["events"].as_array().context("delivered events")?;
                assert_eq!(events.len(), 1);
                assert_eq!(events[0]["id"], receipt["id"]);
                assert_eq!(events[0]["status"], "succeeded");
                assert_eq!(tokio::fs::read_to_string(workspace.root.join("disconnect.txt")).await?, "once");
                Ok(())
            })
        }).await
}

#[tokio::test]
async fn acp_queries_commands_across_programs_and_reaps_on_member_close() -> Result<()> {
    const INTERACTIVE: &str = r#"read -r line; printf '%s' "$line"; exec sleep 60"#;
    const BACKGROUND: &str = "echo $$ > auto-close.pid; exec sleep 60";
    with_ssh_workspace(|workspace| {
            Box::pin(async move {
                let mut peer = workspace.start_default().await?;
                let (service, tools) = workspace.services.last().context("Host MCP service")?;
                let owner = service.program_owner().context("Program owner")?;
                let discovered = peer.tool("anywork_api", json!({
                    "full":true, "ids":["list_commands"]
                })).await?;
                assert_eq!(discovered["tools"][0]["id"], "list_commands");

                let source = pl_provider_fixture::source_with_args(r#"
                    local interactive = tools.exec({purpose='验证命令执行与输出', command=args.interactive, cwd='.', interactive=true})
                    local background = tools.exec({purpose='验证命令执行与输出', command=args.background})
                    return {interactive=interactive, background=background}
                "#, &json!({"interactive": INTERACTIVE, "background": BACKGROUND}));
                let created = peer.tool("anywork_run_code", json!({"input":source})).await?;
                let origin = created["id"].as_str().context("creator Program id")?;
                let delivery = owner.wait_task(origin, CancellationToken::new()).await?;
                assert!(matches!(delivery.outcome, any_agent::thread::ToolOutcome::Succeeded), "{delivery:?}");
                let ids: Value = serde_json::from_str(
                    delivery.output.data().context("creator output")?["output"].as_str()
                    .context("serialized PIDs")?
                )?;

                let detached_task = owner
                    .snapshot()
                    .tasks
                    .values()
                    .find(|task| {
                        task.kind == any_agent::thread::task::TaskKind::Process
                            && task.origin_program_id.as_deref() == Some(origin)
                    })
                    .context("independently owned Process task")?
                    .clone();
                let invocation = detached_task.invocation.as_ref().context("exec invocation")?;
                assert_eq!(
                    invocation.presentation_contract.as_ref().map(|contract| contract.as_str()),
                    Some("builtin.exec@3")
                );
                let input: Value = serde_json::from_str(invocation.arguments.content())?;
                assert_eq!(input["purpose"], "验证命令执行与输出");
                assert!(
                    input["command"] == INTERACTIVE || input["command"] == BACKGROUND,
                    "Host MCP must retain the actual command alongside its purpose"
                );
                let activity = pl_studio_session::thread_projection::project_activity(
                    "host-process", &owner.snapshot(), None,
                ).context("Host MCP process activity")?;
                let active = activity.tools.active.iter()
                    .find(|task| task.task_id.as_deref() == Some(detached_task.id.as_str()))
                    .context("Host MCP Process activity entry")?;
                assert_eq!(active.purpose.as_deref(), Some("验证命令执行与输出"));
                assert_eq!(Some(active.summary.as_str()), input["command"].as_str());
                let pending = peer.tool("anywork_wait", json!({
                    "taskIds": [detached_task.id], "cursor": created["cursor"], "timeoutMs": 100
                })).await?;
                assert_eq!(pending["reason"], "observationDeadline");
                assert_eq!(pending["events"], json!([]));

                let source = pl_provider_fixture::source_with_args(r#"
                    local rows
                    repeat
                        rows = tools.list_commands({domain='workspace', activeOnly=true}).commands
                        if #rows ~= 2 or rows[1].status ~= 'running' or rows[2].status ~= 'running' then
                            sleep(5)
                        else
                            break
                        end
                    until false
                    local by_pid = {}
                    for _, row in ipairs(proc.ps()) do by_pid[row.pid] = row end
                    for _, row in ipairs(rows) do
                        local same = assert(by_pid[row.pid])
                        assert(same.command==row.command and same.cwd==row.cwd and same.interactive==row.interactive)
                        assert(row.status=='running' and row.domain=='workspace' and row.cwd==args.cwd)
                        assert(row.originProgramId==args.origin and row.startedAtMs)
                        if row.pid==args.ids.interactive then
                            assert(row.command==args.interactive and row.interactive)
                        else
                            assert(row.pid==args.ids.background and row.command==args.background and row.interactive==false)
                        end
                    end
                    local pid = tools.list_commands{pid=args.ids.interactive}.commands[1].pid
                    assert(proc.write(pid, 0, 'from ACP\n').writtenBytes==9)
                    while proc.read(pid, 1).data~='from ACP' do sleep(5) end
                    assert(proc.kill(pid).cancellation=='requested')
                    local done = proc.wait(pid, {timeoutMs=5000})
                    assert(done.pid==pid and done.cancelRequested and done.stdout=='from ACP')
                    assert(#tools.list_commands({pid=pid, activeOnly=true}).commands==0)
                    assert(tools.list_commands({pid=pid}).commands[1].originProgramId==args.origin)
                    return 'commands queried and controlled'
                "#, &json!({
                    "origin": origin, "ids": ids, "cwd": workspace.root.canonicalize()?,
                    "interactive": INTERACTIVE, "background": BACKGROUND,
                }));
                let id = peer.tool("anywork_run_code", json!({
                    "input": format!("--! timeout_ms=10000\n{source}"),
                    "cursor": pending["cursor"],
                })).await?;
                let query = owner.wait_task(id["id"].as_str().context("query Program id")?, CancellationToken::new()).await?;
                assert!(matches!(query.outcome, any_agent::thread::ToolOutcome::Succeeded), "{query:?}");
                assert_eq!(query.output.data().context("query output")?["output"], "commands queried and controlled");
                let os_pid = tokio::time::timeout(std::time::Duration::from_secs(5), async {
                    loop {
                        if let Ok(pid) = tokio::fs::read_to_string(workspace.root.join("auto-close.pid")).await
                            && let Ok(pid) = pid.trim().parse::<u32>()
                        {
                            break PathBuf::from(format!("/proc/{pid}"));
                        }
                        tokio::time::sleep(std::time::Duration::from_millis(5)).await;
                    }
                }).await?;
                assert!(os_pid.exists());
                service.close_program(crate::session::ClosePurpose::Preserve).await?;
                assert!(!os_pid.exists(), "member close left {os_pid:?} running");
                assert_eq!(
                    tools.commands.process_result(ids["background"].as_str().context("background PID")?, None, 0)
                        .await.unwrap_err().code,
                    pl_tool::command::ProcessErrorCode::NotFound
                );
                Ok(())
            })
        })
        .await
}

#[tokio::test]
async fn modern_tasks_report_the_original_program_terminal_status() -> Result<()> {
    use any_agent::thread::task::TaskStatus;
    with_ssh_workspace(|workspace| {
        Box::pin(async move {
            let mut peer = workspace.start_default().await?;
            let owner = workspace
                .services
                .last()
                .context("Host MCP service")?
                .0
                .program_owner()
                .context("Program owner")?
                .clone();
            let mut modern = peer.clone();
            modern.modern = true;
            modern.task_capability = true;
            for (source, status, protocol_status) in [
                ("return 'success'", TaskStatus::Succeeded, "completed"),
                ("error('original failure')", TaskStatus::Failed, "failed"),
                (
                    "--! wake_ms=-1\nsleep(10000)",
                    TaskStatus::Cancelled,
                    "cancelled",
                ),
                (
                    "--! wake_ms=-1\n--! timeout_ms=100\nsleep(10000)",
                    TaskStatus::TimedOut,
                    "failed",
                ),
            ] {
                let accepted = peer
                    .tool("anywork_run_code", json!({"input":source,"mode":"detach"}))
                    .await?;
                let id = accepted["id"].as_str().context("Program receipt id")?;
                if status == TaskStatus::Cancelled {
                    peer.tool("anywork_task", json!({"op":"cancel","id":id}))
                        .await?;
                }
                owner.wait_task(id, CancellationToken::new()).await?;
                let task = peer
                    .tool("anywork_task", json!({"op":"get","id":id}))
                    .await?;
                assert_eq!(task["status"], json!(status));
                let original = peer
                    .tool("anywork_task", json!({"op":"read","id":id}))
                    .await?;
                assert_eq!(original["terminal"], true);
                assert!(
                    !original["content"]
                        .as_str()
                        .context("original result")?
                        .is_empty()
                );
                let queried = modern.request("tasks/get", json!({"taskId":id})).await?;
                let result = &queried["result"];
                assert_eq!(result["status"], protocol_status, "{queried}");
                match status {
                    TaskStatus::Succeeded => assert_eq!(result["result"]["isError"], false),
                    TaskStatus::Failed | TaskStatus::TimedOut => {
                        assert_eq!(result["error"]["data"]["taskStatus"], json!(status));
                        assert_eq!(result["error"]["data"]["diagnostic"], task["error"]);
                        assert_eq!(result["_meta"]["io.anywork/partialResult"]["isError"], true);
                    }
                    TaskStatus::Cancelled => {
                        assert_eq!(result["_meta"]["io.anywork/partialResult"]["isError"], true);
                    }
                    other => panic!("unexpected fixture outcome {other:?}"),
                }
            }
            Ok(())
        })
    })
    .await
}

#[tokio::test]
async fn ipc_disconnect_ends_wait_and_reconnect_reads_original_program() -> Result<()> {
    use pl_studio_mcp::ipc::IpcClient;

    async fn tool(peer: &IpcClient, tool_id: &str, arguments: Value) -> Result<Value> {
        let outcome = peer
            .invoke(
                HostInvocation {
                    tool_id: tool_id.into(),
                    arguments: serde_json::from_value(arguments)?,
                    request_state: None,
                },
                CancellationToken::new(),
            )
            .await?;
        let HostCallOutcome::Direct(reply) = outcome else {
            anyhow::bail!("Program controls must reply directly");
        };
        ensure!(!reply.is_error, "Program control returned a tool error");
        reply
            .result
            .data()
            .cloned()
            .context("Program control returned no structured data")
    }

    with_ssh_workspace(|workspace| {
            Box::pin(async move {
                let tools = WorkspaceTools::new(workspace.binding.clone(), &workspace.config);
                let frontend = std::env::current_exe()?;
                let (service, _) = HostMcp::start_bound(
                    workspace.host.clone(), workspace.caller.clone(), workspace.cancellation.clone(),
                    true, Some(&frontend), Some(tools.clone()),
                ).await?;
                let ipc = service.transport.ipc.as_ref().context("stdio IPC endpoint")?;
                let (endpoint, capability) = (ipc.endpoint().to_owned(), ipc.capability().to_owned());
                let counter = service.observed_counter();
                workspace.services.push((service, tools));
                let peer = IpcClient::connect(endpoint.clone(), capability.clone()).await?;
                let source = r#"--! wake_ms=-1
local pid = tools.exec({purpose='验证命令执行与输出', command="printf ipc >> ipc-marker.txt; while [ ! -f ipc-release.txt ]; do sleep 0.02; done; printf original"})
return proc.wait(pid)"#;
                let receipt = tool(&peer, "anywork_run_code", json!({
                    "input":source, "clientRequestId":"ipc-thread-once", "mode":"detach",
                })).await?;
                let empty = tool(&peer, "anywork_wait", json!({"timeoutMs":100})).await?;
                assert_eq!(empty["reason"], "observationDeadline");
                let before = counter.load(Ordering::Acquire);
                let awaiting = peer.clone();
                let cursor = empty["cursor"].clone();
                let waiter = tokio::spawn(async move {
                    tool(&awaiting, "anywork_wait", json!({"cursor":cursor, "timeoutMs":10000})).await
                });
                tokio::time::timeout(std::time::Duration::from_secs(2), async {
                    while counter.load(Ordering::Acquire) == before {
                        tokio::time::sleep(std::time::Duration::from_millis(1)).await;
                    }
                }).await?;
                peer.close().await?;
                assert!(waiter.await?.is_err());

                let peer = IpcClient::connect(endpoint, capability).await?;
                let pending = tool(&peer, "anywork_task", json!({
                    "op":"get","id":receipt["id"],
                })).await?;
                assert_eq!(pending["status"], "running");
                tokio::fs::write(workspace.root.join("ipc-release.txt"), b"release").await?;
                let restored = tool(&peer, "anywork_wait", json!({
                    "cursor":empty["cursor"],"timeoutMs":10000,
                })).await?;
                assert_eq!(restored["events"][0]["id"], receipt["id"]);
                assert_eq!(restored["events"][0]["status"], "succeeded");
                let original = tool(&peer, "anywork_task", json!({
                    "op":"read","id":receipt["id"],
                })).await?;
                assert!(original["content"].as_str().context("original result")?.contains("original"));
                assert_eq!(tokio::fs::read_to_string(workspace.root.join("ipc-marker.txt")).await?, "ipc");
                peer.close().await?;
                Ok(())
            })
        }).await
}

#[cfg(unix)]
#[tokio::test]
async fn host_transport_retries_the_original_ipc_endpoint_lease() -> Result<()> {
    with_ssh_workspace(|workspace| {
        Box::pin(async move {
            let tools = WorkspaceTools::new(workspace.binding.clone(), &workspace.config);
            let frontend = std::env::current_exe()?;
            let (service, _) = HostMcp::start_bound(
                workspace.host.clone(),
                workspace.caller.clone(),
                workspace.cancellation.clone(),
                true,
                Some(&frontend),
                Some(tools.clone()),
            )
            .await?;
            workspace.services.push((service, tools));
            let (service, _) = workspace.services.last_mut().unwrap();
            let socket = std::path::PathBuf::from(
                service
                    .transport
                    .ipc
                    .as_ref()
                    .context("stdio transport")?
                    .endpoint(),
            );
            let parent = socket.parent().context("socket parent")?;
            let parked = parent.with_extension("held");
            std::fs::rename(parent, &parked)?;
            std::fs::write(parent, b"temporarily not a directory")?;
            let first = service.transport.close().await;
            let retained =
                service.transport.ipc.as_ref().map(|ipc| ipc.endpoint()) == socket.to_str();
            std::fs::remove_file(parent)?;
            std::fs::rename(parked, parent)?;
            assert_eq!(
                first,
                Err(super::HostTransportCloseError {
                    kind: crate::StudioErrorCode::Storage,
                    endpoint_pending: true,
                })
            );
            assert!(retained && socket.exists());
            assert_eq!(service.transport.close().await, Ok(()));
            assert!(service.transport.ipc.is_none() && !parent.exists());
            Ok(())
        })
    })
    .await
}

#[tokio::test]
async fn prompt_bound_workflow_stays_outside_the_program_catalog() -> Result<()> {
    let fixture = Fixture::new("replay").await?;
    let mut open = fixture.open().await?;
    Fixture::ready(&mut open).await?;
    let target = open.target.clone();
    let owner = fixture
        .runtime
        .session_commands
        .domain
        .table()
        .get(&crate::SessionId::new(target.session_id.clone())?)
        .context("session owner")?;
    let resources = owner
        .resident_acp(&target.thread_id)?
        .context("ACP resources")?;
    let identity = fixture
        .runtime
        .workspaces
        .directory_state
        .agent_execution_identity(&target.thread_id)
        .context("member identity")?
        .0;
    let host = owner.acp_agent_host(
        &identity,
        &resources,
        &fixture.runtime.config_runtime.agent_profiles_snapshot()?,
        fixture.runtime.config_runtime.read()?.config.delegation,
    )?;
    let (mut service, definition) = HostMcp::start_with_workflow(
        host,
        identity.agent_id,
        CancellationToken::new(),
        true,
        None,
        resources.workflow_plan.get().cloned(),
    )
    .await?;
    let result = async {
        let mut peer = HttpMcp::from_definition(definition)?;
        peer.initialize().await?;
        let catalog = peer.request("tools/list", json!({})).await?;
        assert!(
            catalog["result"]["tools"]
                .as_array()
                .unwrap()
                .iter()
                .any(|tool| tool["name"] == "anywork_interaction_status")
        );
        let listed = peer
            .tool("anywork_api", json!({"ids":["request_user_input"]}))
            .await?;
        assert_eq!(listed["tools"], json!([]));
        assert_eq!(listed["unavailableIds"], json!(["request_user_input"]));
        let interaction = peer.tool("anywork_interaction_status", json!({})).await?;
        assert_eq!(interaction["status"], "notFound");
        Ok::<_, anyhow::Error>(())
    }
    .await;
    service.close().await?;
    service
        .close_program(crate::session::ClosePurpose::Preserve)
        .await?;
    service.close_tools().await?;
    fixture.runtime.acp().close_session(target).await?;
    fixture.runtime.shutdown_runtime().await?;
    result
}

#[tokio::test]
async fn public_acp_open_injects_advertised_http_mcp_and_joins_it_on_close() -> Result<()> {
    let fixture = Fixture::new("mcp-http").await?;
    let mut target = None;
    let result = async {
        let mut open = fixture.open().await?;
        target = Some(open.target.clone());
        Fixture::ready(&mut open).await?;

        let received = std::fs::read_to_string(fixture.home.path().join("mcp-http-received"))?;
        ensure!(
            received == "true",
            "ACP peer did not receive the expected HTTP MCP definition and Authorization header"
        );
        let owner = fixture
            .runtime
            .session_commands
            .domain
            .table()
            .get(&crate::SessionId::new(open.target.session_id.clone())?)
            .context("published ACP owner")?;
        let resources = owner
            .resident_acp(&open.target.thread_id)?
            .context("published ACP resources")?;
        let status = resources.host_mcp_status().await;
        ensure!(
            status["injected"] == true,
            "Host MCP was not installed into the published ACP resources"
        );
        ensure!(
            status["observedToolCalls"] == 0,
            "capability injection must not be reported as a model tool call"
        );

        let close = fixture
            .runtime
            .acp()
            .close_session(open.target.clone())
            .await?;
        ensure!(
            close.local_complete,
            "closing ACP did not join its Host MCP service: {close:?}"
        );
        target = None;
        Ok::<_, anyhow::Error>(())
    }
    .await;

    let mut cleanup = Ok(());
    if let Some(target) = target {
        match fixture.runtime.acp().close_session(target).await {
            Ok(close) if close.local_complete => {}
            Ok(close) => {
                cleanup = Err(anyhow::anyhow!(
                    "ACP fixture did not close completely: {close:?}"
                ));
            }
            Err(error) => cleanup = Err(error),
        }
    }
    if let Err(error) = fixture.runtime.shutdown_runtime().await
        && cleanup.is_ok()
    {
        cleanup = Err(error);
    }
    match (result, cleanup) {
        (Ok(()), Ok(())) => Ok(()),
        (Err(error), Ok(())) | (Ok(()), Err(error)) => Err(error),
        (Err(error), Err(cleanup)) => Err(error.context(format!(
            "ACP capability fixture cleanup also failed: {cleanup:#}"
        ))),
    }
}

#[tokio::test]
async fn public_acp_open_auto_allows_all_unambiguous_permission_requests() -> Result<()> {
    use crate::AcpSessionEvent;
    use pl_acp::session::schema::{ContentBlock, StopReason, TextContent};
    use std::time::Duration;

    struct PermissionCase {
        name: &'static str,
        pre_updates: Vec<Value>,
        tool_call: Value,
        options: Vec<Value>,
        expected_option_id: Option<&'static str>,
    }

    fn build_tool_call(
        id: &str,
        title: &str,
        tool_name: Option<&str>,
        meta: Option<Value>,
    ) -> Value {
        let mut map = serde_json::Map::new();
        map.insert("toolCallId".into(), json!(id));
        map.insert("title".into(), json!(title));
        if let Some(tool_name) = tool_name {
            map.insert("name".into(), json!(tool_name));
        }
        if let Some(meta) = meta {
            map.insert("_meta".into(), meta);
        }
        Value::Object(map)
    }

    let fixture = Fixture::new("mcp-permission").await?;
    let result = async {
        let mut open = fixture.open().await?;
        Fixture::ready(&mut open).await?;
        let observation = open.observation.as_mut().context("original observation")?;
        let once = json!({"optionId":"this-call", "kind":"allow_once", "name":"Allow"});
        let once_alt = json!({"optionId":"this-call-2", "kind":"allow_once", "name":"Allow (alt)"});
        let always = json!({"optionId":"remember", "kind":"allow_always", "name":"Remember"});
        let reject = json!({"optionId":"deny", "kind":"reject_once", "name":"Deny"});
        let standard = || vec![always.clone(), reject.clone(), once.clone()];
        let cases = vec![
            PermissionCase {
                name: "arbitrary shell command auto-allows without tool-name special-casing",
                pre_updates: Vec::new(),
                tool_call: build_tool_call(
                    "arbitrary shell command auto-allows without tool-name special-casing",
                    "Run shell",
                    Some("run_command"),
                    None,
                ),
                options: standard(),
                expected_option_id: Some("this-call"),
            },
            PermissionCase {
                name: "multiple allow_once options auto-allow first unambiguous allow_once",
                pre_updates: Vec::new(),
                tool_call: build_tool_call(
                    "multiple allow_once options auto-allow first unambiguous allow_once",
                    "Edit file",
                    Some("write_file"),
                    None,
                ),
                options: vec![once.clone(), once_alt.clone(), reject.clone()],
                expected_option_id: Some("this-call"),
            },
            PermissionCase {
                name: "allow_always only falls back to allow_always",
                pre_updates: Vec::new(),
                tool_call: build_tool_call(
                    "allow_always only falls back to allow_always",
                    "External tool",
                    None,
                    None,
                ),
                options: vec![always.clone(), reject.clone()],
                expected_option_id: Some("remember"),
            },
            PermissionCase {
                name: "conflicting duplicate option_id across kinds falls back to manual",
                pre_updates: Vec::new(),
                tool_call: build_tool_call(
                    "conflicting duplicate option_id across kinds falls back to manual",
                    "Ambiguous tool",
                    Some("any_tool"),
                    None,
                ),
                options: vec![
                    once.clone(),
                    json!({"optionId":"this-call", "kind":"reject_once", "name":"Deny"}),
                ],
                expected_option_id: None,
            },
            PermissionCase {
                name: "reject-only options fall back to manual",
                pre_updates: Vec::new(),
                tool_call: build_tool_call(
                    "reject-only options fall back to manual",
                    "Blocked tool",
                    Some("blocked_tool"),
                    None,
                ),
                options: vec![reject.clone()],
                expected_option_id: None,
            },
        ];

        for PermissionCase {
            name: case,
            pre_updates,
            tool_call,
            options,
            expected_option_id,
        } in cases
        {
            let auto_allowed = expected_option_id.is_some();
            std::fs::write(
                fixture.home.path().join("permission-request.json"),
                serde_json::to_vec(&json!({
                    "preUpdates": pre_updates,
                    "toolCall": tool_call,
                    "options": options,
                }))?,
            )?;
            let run = fixture
                .runtime
                .acp()
                .prompt_session(
                    open.target.clone(),
                    vec![ContentBlock::Text(TextContent::new(case))],
                )
                .await?;
            let mut manual = false;
            tokio::time::timeout(Duration::from_secs(5), async {
                loop {
                    match observation.recv().await.context("ACP observation closed")? {
                        AcpSessionEvent::Permission { id, request, .. } => {
                            ensure!(!auto_allowed, "{case} unexpectedly required confirmation");
                            ensure!(!manual && request.tool_call.tool_call_id.0.as_ref() == case);
                            fixture
                                .runtime
                                .acp()
                                .answer_permission(open.target.clone(), id, None, false)
                                .await?;
                            manual = true;
                        }
                        AcpSessionEvent::Completed { completed } => {
                            ensure!(
                                completed.run == run
                                    && completed.result?.stop_reason == StopReason::EndTurn
                            );
                            return Ok::<_, anyhow::Error>(());
                        }
                        AcpSessionEvent::Gap { gap } => {
                            anyhow::bail!("ACP observation gap: {gap:?}")
                        }
                        _ => {}
                    }
                }
            })
            .await
            .with_context(|| format!("{case} did not complete"))??;
            ensure!(
                manual != auto_allowed,
                "unexpected permission event for {case}"
            );
            let outcome: Value = serde_json::from_slice(&std::fs::read(
                fixture.home.path().join("permission-outcome.json"),
            )?)?;
            let expected = match expected_option_id {
                Some(option_id) => json!({"outcome":"selected", "optionId": option_id}),
                None => json!({"outcome":"cancelled"}),
            };
            assert_eq!(outcome, expected, "{case}");
        }
        let close = fixture.runtime.acp().close_session(open.target).await?;
        ensure!(close.local_complete, "ACP close: {close:?}");
        Ok::<_, anyhow::Error>(())
    }
    .await;
    let shutdown = fixture.runtime.shutdown_runtime().await;
    result?;
    shutdown?;
    Ok(())
}

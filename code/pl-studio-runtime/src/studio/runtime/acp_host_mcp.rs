//! Instance-owned ACP Host MCP transport. Domain authority remains in StudioAgentHost.
mod evidence;
mod instructions;
mod interactions;
mod program;
mod program_park;
mod program_response;
#[cfg(all(test, target_os = "linux"))]
mod unit_tests;
mod workflow_plan;

use std::collections::BTreeMap;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

use anyhow::{Context, Result};
use axum::{Router, body::Body, middleware::Next, response::Response};
use http::{Request, StatusCode, header::AUTHORIZATION};
use pl_acp::session::{AllowOnceForTool, PermissionToolCall, PrepareOpen, schema};
use pl_agent_tool::{ToolData, ToolDefinition, ToolResult};
use pl_studio_mcp::{
    HostCall, HostCallOutcome, HostCallState, HostCatalog, HostContent, HostError, HostInvocation,
    HostMcpService, HostResult, HostTools, ipc::IpcServer,
};
use pl_tool::collaboration::control::{AgentCallContext, ControlError};
use rmcp::transport::streamable_http_server::{
    SessionManager, StreamableHttpServerConfig, StreamableHttpService,
    session::local::LocalSessionManager,
};
use serde::Deserialize;
use serde_json::{Value, json};
use tokio::task::JoinHandle;
use tokio_util::{
    sync::CancellationToken,
    task::{TaskTracker, task_tracker::TaskTrackerToken},
};

use super::acp_business::{AcpInteractionRun, AcpResources, InteractionStatus};
use crate::{
    config::ConfigRuntime,
    instruction::{AcpHostToolSlot, InstructionCatalog, append_instruction},
    session::{SessionRuntime, StudioAgentHost},
};
#[cfg(test)]
use instructions::instruction_base;
use instructions::{instructions, workspace_instructions};
use interactions::{Disposition, InteractionCalls};
use workflow_plan::attach_workflow_and_plan_tools;

const SERVER_NAME: &str = "anywork";
const MCP_NAME_SEPARATORS: [&str; 6] = ["__", "_", ":", "/", ".", "-"];

pub(crate) struct HostMcpLaunch {
    pub(crate) host: StudioAgentHost,
    pub(crate) caller: crate::AgentId,
    pub(crate) is_root: bool,
    pub(crate) frontend: Option<crate::host_mcp_assets::HostMcpAsset>,
    pub(crate) instructions: String,
    pub(crate) history: crate::history::HistoryStore,
    pub(crate) catalog: Arc<InstructionCatalog>,
}

pub(crate) struct HostMcpServices<'a> {
    pub(crate) config: &'a ConfigRuntime,
    pub(crate) store: &'a crate::studio::StudioStore,
    pub(crate) instructions: &'a Arc<InstructionCatalog>,
}

pub(crate) async fn prepare_open(
    owner: &SessionRuntime,
    identity: &crate::AgentThreadIdentity,
    resources: &Arc<AcpResources>,
    cwd: &str,
    selection: crate::DelegationSettings,
    services: HostMcpServices<'_>,
) -> Result<PrepareOpen> {
    let HostMcpServices {
        config,
        store,
        instructions: catalog,
    } = services;
    let catalog = Arc::clone(catalog);
    let snapshot = config.read()?;
    let profiles = config.agent_profiles_snapshot()?;
    let host = owner.acp_agent_host(identity, resources, &profiles, selection)?;
    let delegation_available = host.spawn_enabled()? && !host.spawn_profiles().is_empty();
    let instructions = if let Some(tools) = resources.workspace_tools.get() {
        workspace_instructions(
            &catalog,
            &snapshot.config.instructions,
            identity,
            cwd,
            tools,
            delegation_available,
        )
        .await?
    } else {
        instructions(
            &catalog,
            &snapshot.config.instructions,
            identity,
            cwd,
            delegation_available,
        )?
    };
    let caller = identity.agent_id.clone();
    let is_root = identity.parent_agent_id.is_none();
    let history = store
        .history_for(&resources.workspace_id, identity.thread_id.as_str())
        .await?;
    let resources = Arc::downgrade(resources);
    Ok(Arc::new(move |capabilities| {
        let resources = resources.clone();
        let host = host.clone();
        let caller = caller.clone();
        let instructions = instructions.clone();
        let history = history.clone();
        let catalog = catalog.clone();
        Box::pin(async move {
            let resources = resources.upgrade().ok_or(pl_acp::session::Error::Closed)?;
            let frontend = if capabilities.mcp_capabilities.http {
                None
            } else {
                Some(
                    resources
                        .host_mcp_frontend()
                        .await
                        .map_err(|error| pl_acp::session::Error::Preparation(error.to_string()))?,
                )
            };
            resources
                .prepare_host_mcp(HostMcpLaunch {
                    host,
                    caller,
                    is_root,
                    frontend,
                    instructions,
                    history,
                    catalog,
                })
                .await
                .map_err(|error| pl_acp::session::Error::Preparation(error.to_string()))
        })
    }))
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum MetaMcpMatch<'a> {
    Absent,
    Matched(&'a str),
    Rejected,
}

fn strip_mcp_separator(input: &str) -> Option<&str> {
    MCP_NAME_SEPARATORS
        .iter()
        .find_map(|separator| input.strip_prefix(separator))
}

fn host_mcp_tool_from_name<'a>(
    name: &'a str,
    tools: &BTreeMap<String, HostBinding>,
) -> Option<&'a str> {
    if let Some(after_mcp) = name
        .strip_prefix("mcp")
        .and_then(strip_mcp_separator)
        .and_then(|rest| rest.strip_prefix(SERVER_NAME))
        .and_then(strip_mcp_separator)
        && tools.contains_key(after_mcp)
    {
        return Some(after_mcp);
    }
    name.strip_prefix(SERVER_NAME)
        .and_then(strip_mcp_separator)
        .filter(|tool| tools.contains_key(*tool))
}

fn inspect_host_mcp_meta<'a>(
    meta: &'a schema::Meta,
    tools: &BTreeMap<String, HostBinding>,
) -> MetaMcpMatch<'a> {
    if let Some(flag) = meta.get("is_mcp_tool_call")
        && flag.as_bool() != Some(true)
    {
        return MetaMcpMatch::Rejected;
    }
    let Some(mcp) = meta.get("mcp") else {
        return MetaMcpMatch::Absent;
    };
    let Some(mcp) = mcp.as_object() else {
        return MetaMcpMatch::Rejected;
    };
    let Some(server) = mcp.get("server").and_then(Value::as_str) else {
        return MetaMcpMatch::Rejected;
    };
    if server != SERVER_NAME {
        return MetaMcpMatch::Rejected;
    }
    let Some(tool) = mcp.get("tool").and_then(Value::as_str) else {
        return MetaMcpMatch::Rejected;
    };
    if tools.contains_key(tool) {
        MetaMcpMatch::Matched(tool)
    } else {
        MetaMcpMatch::Rejected
    }
}

fn matches_host_mcp_tool_call(
    tool_call: PermissionToolCall<'_>,
    tools: &BTreeMap<String, HostBinding>,
) -> bool {
    let name_tool = tool_call
        .name
        .map(|name| host_mcp_tool_from_name(name, tools));
    let meta_match = tool_call.meta.map_or(MetaMcpMatch::Absent, |meta| {
        inspect_host_mcp_meta(meta, tools)
    });
    match (name_tool, meta_match) {
        (Some(None), _) | (_, MetaMcpMatch::Rejected) | (None, MetaMcpMatch::Absent) => false,
        (Some(Some(name_tool)), MetaMcpMatch::Matched(meta_tool)) => name_tool == meta_tool,
        (Some(Some(_)), MetaMcpMatch::Absent) | (None, MetaMcpMatch::Matched(_)) => true,
    }
}

/// Held directly by AcpResources. Debug deliberately omits its bearer and URL.
/// The complete Program catalog of one ACP member.
///
/// The first install and every later MCP generation use this one author list: the member's own
/// workspace authors (including its MCP tools), delegation and discovery. Nothing here reaches
/// another Thread's catalog or another member's MCP owner.
pub(super) async fn program_catalog(
    host: std::sync::Arc<crate::session::StudioAgentHost>,
    workspace: Option<&std::sync::Arc<super::acp_workspace_tools::WorkspaceTools>>,
) -> Result<Vec<any_agent::tool::opaque::Registration>> {
    let mut registrations = match workspace {
        Some(workspace) => workspace.registrations().await?,
        None => vec![pl_tool::lua::LuaTool::new().registration()?],
    };
    let (has_children, has_native_child) = host
        .owner()?
        .child_tool_targets(host.identity.thread_id.as_str());
    let mut agents = crate::session::host_agent_tools::NativeAgentTools(Vec::new());
    crate::session::host_agent_tools::register(host.clone(), has_children, true, &mut agents)?;
    registrations.extend(agents.0.into_iter().map(|registration| {
        registration
            .with_exposure(any_agent::tool::opaque::ToolExposure::Program { parallel: false })
    }));
    if let Some(evaluation) = host
        .owner()?
        .evaluation_registration(host, has_native_child, true)?
    {
        registrations.push(
            evaluation
                .with_exposure(any_agent::tool::opaque::ToolExposure::Program { parallel: false }),
        );
    }
    registrations.push(crate::agent_host::tools::discovery()?);
    Ok(registrations)
}

/// Observe the original installer join. Cancellation of this waiter leaves it
/// in the original slot; only observed termination consumes the handle.
async fn join_installer(
    installer: &mut Option<JoinHandle<()>>,
) -> std::result::Result<(), tokio::task::JoinError> {
    let Some(handle) = installer.as_mut() else {
        return Ok(());
    };
    handle.abort();
    let result = handle.await;
    *installer = None;
    match result {
        Err(error) if error.is_cancelled() => Ok(()),
        result => result,
    }
}

#[derive(Debug, PartialEq, Eq)]
pub(super) struct HostTransportCloseError {
    pub(super) kind: crate::StudioErrorCode,
    /// Only a still-owned endpoint lease can be retried; driver joins are terminal.
    pub(super) endpoint_pending: bool,
}

pub(super) struct HostTransport {
    shutdown: CancellationToken,
    join: Option<JoinHandle<std::io::Result<()>>>,
    sessions: Option<Arc<LocalSessionManager>>,
    ipc: Option<IpcServer>,
    handlers: TaskTracker,
    // A failed join is still a failure after its JoinHandle has been consumed.
    terminal_error: Option<crate::StudioErrorCode>,
}

pub(crate) struct HostMcp {
    pub(super) transport: HostTransport,
    pub(super) program: HostProgram,
    observed_calls: Arc<AtomicU64>,
    host: Arc<StudioAgentHost>,
    caller: crate::AgentId,
    domain_closed: CancellationToken,
    tools: Arc<BTreeMap<String, HostBinding>>,
    interactions: Arc<InteractionCalls>,
    /// 本进程已安装的指令资源；Host 工具说明与委派偏好正文只从它渲染。
    instructions: Arc<InstructionCatalog>,
}

pub(super) struct HostProgram {
    owner: Option<any_agent::thread::AgentHost>,
    mcp_enabled: bool,
    pub(super) history: Option<Arc<crate::studio::storage::thread_writer::HistoryChannel>>,
    /// The single catalog installer of this physical instance, joined before the Program closes.
    installer: Option<JoinHandle<()>>,
}

impl HostMcp {
    /// Attach this owner to AcpResources before any fallible setup or await.
    pub(super) fn pending(
        host: StudioAgentHost,
        caller: crate::AgentId,
        domain_closed: CancellationToken,
        instructions: Arc<InstructionCatalog>,
    ) -> Self {
        Self {
            transport: HostTransport {
                shutdown: domain_closed.child_token(),
                join: None,
                sessions: None,
                ipc: None,
                handlers: TaskTracker::new(),
                terminal_error: None,
            },
            program: HostProgram {
                owner: None,
                history: None,
                installer: None,
                mcp_enabled: false,
            },
            observed_calls: Arc::new(AtomicU64::new(0)),
            host: Arc::new(host),
            caller,
            domain_closed,
            tools: Arc::new(BTreeMap::new()),
            interactions: Arc::new(InteractionCalls::default()),
            instructions,
        }
    }

    pub(super) fn request_shutdown(&self) {
        self.transport.shutdown.cancel();
        if let Some(owner) = &self.program.owner {
            owner.request_shutdown();
        }
        if let Some(installer) = &self.program.installer {
            installer.abort();
        }
    }

    pub(super) async fn launch(
        &mut self,
        is_root: bool,
        frontend: Option<&std::path::Path>,
        workspace: Option<Arc<super::acp_workspace_tools::WorkspaceTools>>,
        workflow_plan: Option<Arc<super::acp_business::AcpWorkflowPlanOwner>>,
        history: Option<crate::history::HistoryStore>,
        member: Option<&super::acp_business::AcpResources>,
    ) -> Result<schema::McpServer> {
        anyhow::ensure!(
            !self.domain_closed.is_cancelled(),
            "ACP Host MCP preparation was closed"
        );
        let tools = Arc::get_mut(&mut self.tools).context("Host MCP tools already published")?;
        Arc::get_mut(&mut self.interactions)
            .context("Host MCP interactions already published")?
            .workflow = workflow_plan.clone();
        let program_owner = any_agent::thread::AgentHost::start_external(
            self.host.identity.thread_id.as_str().to_owned(),
        )?;
        self.program.owner = Some(program_owner.clone());
        if let Some(workspace) = &workspace {
            program_owner.register_owned_resource(workspace.commands.clone())?;
        }
        if let Some(member) = member {
            member.attach_program_owner(program_owner.clone())?;
        }
        if let Some(history) = history {
            // Initial opens own the prepared resource store before the catalog publishes the
            // member. Program history and tool results use that same resource store.
            let resources = workspace
                .as_ref()
                .context("ACP Program workspace resources are unavailable")?
                .binding
                .store
                .clone();
            self.program.history = Some(
                crate::studio::storage::thread_writer::ThreadStorageSink::attach_external(
                    history,
                    resources,
                    &program_owner,
                )
                .await?,
            );
        }
        let resources = workspace.as_ref().map(|workspace| {
            any_agent::context::ResourceAccess::new(workspace.binding.store.clone())
        });
        if let Some(resources) = &resources {
            program_owner.set_resources(resources.clone()).await?;
        }
        let installer = workspace.as_ref().and_then(|workspace| {
            super::acp_tool_catalog::AcpCatalogInstaller::subscribe(
                workspace,
                &self.host,
                &program_owner,
                &self.domain_closed,
            )
        });
        let registrations = program_catalog(self.host.clone(), workspace.as_ref()).await?;
        self.program.mcp_enabled = registrations
            .iter()
            .any(|entry| entry.tool_id() == "refresh_mcp");
        program_owner.register_tools(registrations).await?;
        program::attach(tools, program_owner.clone(), resources)?;
        if let Some(previous) = self.program.installer.take() {
            previous.abort();
        }
        if let Some((installer, changes)) = installer {
            self.program.installer = Some(tokio::spawn(installer.run(changes)));
            if let Some(member) = member {
                member.attach_catalog_installer(
                    self.program
                        .installer
                        .as_ref()
                        .expect("attached installer")
                        .abort_handle(),
                )?;
            }
        }
        let allow_interaction = is_root
            && workspace
                .as_deref()
                .is_none_or(super::acp_workspace_tools::WorkspaceTools::ask_user_enabled);
        if let Some(wp) = workflow_plan {
            attach_workflow_and_plan_tools(tools, wp, is_root, allow_interaction)?;
        }
        let handler = Handler {
            host: self.host.clone(),
            caller: self.caller.clone(),
            tools: self.tools.clone(),
            interactions: self.interactions.clone(),
            program_owner,
            domain_closed: self.domain_closed.clone(),
            observed_calls: self.observed_calls.clone(),
            _lifetime: self.transport.handlers.token(),
        };
        if let Some(command) = frontend {
            use pl_studio_mcp::{IPC_CAPABILITY_ENV, IPC_ENDPOINT_ENV, STDIO_ARG};
            self.transport.ipc =
                Some(IpcServer::bind(handler, self.transport.shutdown.clone()).await?);
            let ipc = self.transport.ipc.as_ref().expect("attached IPC owner");
            return Ok(schema::McpServer::Stdio(
                schema::McpServerStdio::new(SERVER_NAME, command)
                    .args(vec![STDIO_ARG.into()])
                    .env(vec![
                        schema::EnvVariable::new(IPC_ENDPOINT_ENV, ipc.endpoint()),
                        schema::EnvVariable::new(IPC_CAPABILITY_ENV, ipc.capability()),
                    ]),
            ));
        }
        let listener = tokio::net::TcpListener::bind((std::net::Ipv4Addr::LOCALHOST, 0)).await?;
        let address = listener.local_addr()?;
        let bearer = format!(
            "{}{}",
            uuid::Uuid::new_v4().simple(),
            uuid::Uuid::new_v4().simple()
        );
        let authorization = http::HeaderValue::from_str(&format!("Bearer {bearer}"))?;
        let sessions = Arc::new(LocalSessionManager::default());
        let handler = HostMcpService::new(handler);
        let mut server_config = StreamableHttpServerConfig::default();
        server_config.cancellation_token = self.transport.shutdown.clone();
        server_config.json_response = true;
        let service = StreamableHttpService::new(
            move || Ok(handler.clone()),
            sessions.clone(),
            server_config,
        );
        let app = Router::new()
            .nest_service("/mcp", service)
            .layer(axum::middleware::from_fn(
                move |request: Request<Body>, next: Next| {
                    let expected = authorization.clone();
                    async move {
                        if request.headers().get(AUTHORIZATION) != Some(&expected) {
                            return Response::builder()
                                .status(StatusCode::UNAUTHORIZED)
                                .body(Body::empty())
                                .expect("valid unauthorized response");
                        }
                        next.run(request).await
                    }
                },
            ));
        let stopped = self.transport.shutdown.clone();
        self.transport.join = Some(tokio::spawn(async move {
            axum::serve(listener, app)
                .with_graceful_shutdown(stopped.cancelled_owned())
                .await
        }));
        self.transport.sessions = Some(sessions);
        Ok(schema::McpServer::Http(
            schema::McpServerHttp::new(SERVER_NAME, format!("http://{address}/mcp")).headers(vec![
                schema::HttpHeader::new("Authorization", format!("Bearer {bearer}")),
            ]),
        ))
    }

    pub(super) fn permission_filter(&self) -> AllowOnceForTool {
        let tools = Arc::downgrade(&self.tools);
        let closed = self.domain_closed.clone();
        Arc::new(move |tool_call| {
            !closed.is_cancelled()
                && tools
                    .upgrade()
                    .is_some_and(|tools| matches_host_mcp_tool_call(tool_call, &tools))
        })
    }

    pub(super) fn ordinary_task_observation(&self) -> impl Fn(&str) -> bool + Send + 'static {
        // Historical provider transcript can still echo the former management tool.
        // Its old task IDs cannot prove access to an interaction.
        |_| false
    }

    #[cfg(all(test, target_os = "linux"))]
    pub(super) fn program_owner(&self) -> Option<&any_agent::thread::AgentHost> {
        self.program.owner.as_ref()
    }

    pub(super) fn append_tool_instructions(&self, instructions: &mut String) {
        append_instruction(
            instructions,
            &self.instructions.acp_host_tool(AcpHostToolSlot::RunCode),
        );
        if self.tools.contains_key("anywork_plan_current") {
            append_instruction(
                instructions,
                &self.instructions.acp_host_tool(AcpHostToolSlot::PlanRead),
            );
        }
        if self.program.mcp_enabled {
            append_instruction(
                instructions,
                &self.instructions.acp_host_tool(AcpHostToolSlot::Mcp),
            );
        }
        if self.tools.contains_key("anywork_request_user_input") {
            append_instruction(
                instructions,
                &self
                    .instructions
                    .acp_host_tool(AcpHostToolSlot::PlanInteraction),
            );
        }
        if let Some(preference) =
            crate::studio::delegation::preference_prompt(self.host.delegation(), |preference| {
                self.instructions.delegation_preference(preference)
            })
        {
            append_instruction(instructions, &preference);
        }
    }

    #[cfg(all(test, target_os = "linux"))]
    async fn close_program(&self, purpose: crate::session::ClosePurpose) -> Result<()> {
        self.program.close(purpose).await?;
        if let Some(history) = &self.program.history {
            use crate::session::ClosePurpose;
            match purpose {
                ClosePurpose::Preserve => {
                    history
                        .drain_isolated_for_close(self.host.identity.thread_id.as_str())
                        .await?;
                    history.stop_and_join().await?;
                }
                ClosePurpose::Delete => history.stop_and_join_for_deletion().await?,
            }
        }
        self.program.release().await;
        Ok(())
    }

    #[cfg(all(test, target_os = "linux"))]
    async fn close_tools(&self) -> Result<()> {
        Self::close_attached_tools(&self.tools).await
    }

    /// Split the independently closed resources without exposing the tool protocol.
    pub(super) fn close_parts(
        &mut self,
    ) -> (
        &mut HostTransport,
        &mut HostProgram,
        impl std::future::Future<Output = Result<()>> + Send + '_,
    ) {
        (
            &mut self.transport,
            &mut self.program,
            Self::close_attached_tools(&self.tools),
        )
    }

    async fn close_attached_tools(tools: &BTreeMap<String, HostBinding>) -> Result<()> {
        let mut failure = None;
        for binding in tools.values() {
            if let Err(error) = binding.close().await {
                failure.get_or_insert(error);
            }
        }
        failure.map_or(Ok(()), |error| Err(error.into()))
    }

    pub(crate) fn observed_counter(&self) -> Arc<AtomicU64> {
        self.observed_calls.clone()
    }

    pub(super) fn tool_count(&self) -> u32 {
        u32::try_from(self.tools.len()).unwrap_or(u32::MAX)
    }

    #[cfg(all(test, target_os = "linux"))]
    pub(crate) async fn close(&mut self) -> Result<()> {
        self.request_shutdown();
        self.transport
            .close()
            .await
            .map_err(|_| anyhow::anyhow!("Host MCP transport failed"))
    }
}

impl HostProgram {
    pub(super) fn has_installer(&self) -> bool {
        self.installer.is_some()
    }

    pub(super) async fn join_installer(
        &mut self,
    ) -> std::result::Result<(), tokio::task::JoinError> {
        join_installer(&mut self.installer).await
    }

    pub(super) fn exists(&self) -> bool {
        self.owner.is_some()
    }

    pub(super) async fn close(&self, purpose: crate::session::ClosePurpose) -> Result<()> {
        use crate::session::ClosePurpose;
        if let Some(owner) = &self.owner
            && owner.snapshot().lifecycle != any_agent::thread::ThreadLifecycle::Closed
        {
            match purpose {
                ClosePurpose::Preserve => owner.close().await?,
                ClosePurpose::Delete => owner.close_for_deletion().await?,
            }
        }
        Ok(())
    }

    pub(super) async fn release(&self) {
        if let Some(owner) = &self.owner {
            owner.release_owned_resources().await;
        }
    }
}

impl HostTransport {
    pub(super) fn exists(&self) -> bool {
        self.join.is_some() || self.ipc.is_some() || self.terminal_error.is_some()
    }

    /// Join the selected transport and drain all handlers even when a join fails.
    pub(super) async fn close(&mut self) -> Result<(), HostTransportCloseError> {
        use crate::StudioErrorCode;
        self.shutdown.cancel();
        if let Some(sessions) = self.sessions.as_ref() {
            let ids = sessions
                .sessions
                .read()
                .await
                .keys()
                .cloned()
                .collect::<Vec<_>>();
            for id in ids {
                if sessions.close_session(&id).await.is_err() {
                    self.terminal_error.get_or_insert(StudioErrorCode::Protocol);
                }
            }
            self.sessions = None;
        }

        let mut endpoint_pending = false;
        if let Some(ipc) = self.ipc.as_mut() {
            if let Err(error) = ipc.close().await {
                endpoint_pending = error.endpoint().is_some();
                if let Some(driver) = error.driver() {
                    let kind = if driver.get_ref().is_some_and(|error| {
                        error
                            .downcast_ref::<tokio::task::JoinError>()
                            .is_some_and(tokio::task::JoinError::is_panic)
                    }) {
                        StudioErrorCode::Internal
                    } else {
                        StudioErrorCode::Unavailable
                    };
                    self.terminal_error.get_or_insert(kind);
                }
            }
            if !endpoint_pending {
                self.ipc = None;
            }
        }
        if let Some(join) = self.join.as_mut() {
            let joined = join.await;
            self.join = None;
            match joined {
                Ok(Ok(())) => {}
                Err(error) if error.is_panic() => {
                    self.terminal_error = Some(StudioErrorCode::Internal)
                }
                _ => self.terminal_error = Some(StudioErrorCode::Unavailable),
            }
        }
        self.handlers.close();
        self.handlers.wait().await;
        if endpoint_pending {
            return Err(HostTransportCloseError {
                kind: StudioErrorCode::Storage,
                endpoint_pending,
            });
        }
        self.terminal_error.map_or(Ok(()), |kind| {
            Err(HostTransportCloseError {
                kind,
                endpoint_pending: false,
            })
        })
    }
}

impl Drop for HostMcp {
    fn drop(&mut self) {
        self.request_shutdown();
    }
}

#[derive(Clone)]
struct Handler {
    host: Arc<StudioAgentHost>,
    caller: crate::AgentId,
    tools: Arc<BTreeMap<String, HostBinding>>,
    interactions: Arc<InteractionCalls>,
    program_owner: any_agent::thread::AgentHost,
    domain_closed: CancellationToken,
    observed_calls: Arc<AtomicU64>,
    // Clones remain alive until rmcp has finished their sessions/requests.
    _lifetime: TaskTrackerToken,
}

type DomainResult = Result<HostResult, ControlError>;
type InvocationResult = Result<BindingReply, ControlError>;
enum BindingReply {
    Tool(HostResult),
    Interaction {
        id: String,
        first_acceptance: bool,
        status: InteractionStatus,
        receipt: HostResult,
    },
}

enum InvocationMode {
    Call,
    Prompt(AcpInteractionRun),
    Resume(String),
}

type DomainInvocation = dyn Fn(
        Arc<StudioAgentHost>,
        any_agent::context::OpaquePayload,
        AgentCallContext,
        InvocationMode,
    ) -> futures::future::BoxFuture<'static, InvocationResult>
    + Send
    + Sync;
pub(super) type HostHandle<C, O = any_agent::tool::ToolOutput> = pl_agent_tool::ToolHandle<
    any_agent::context::OpaquePayload,
    C,
    O,
    any_agent::tool::opaque::ToolError,
>;

type HostBinding = pl_studio_mcp::binding::HostBinding<
    DomainInvocation,
    Disposition,
    any_agent::tool::opaque::ToolError,
>;
use pl_studio_mcp::binding::insert_binding;

fn prepare_binding(
    tools: &BTreeMap<String, HostBinding>,
    definition: &ToolDefinition,
    input: pl_studio_mcp::JsonInput,
    publish_output_schema: bool,
) -> Result<pl_studio_mcp::ToolProjection> {
    let projection =
        pl_studio_mcp::ToolProjection::prepare(definition, input, publish_output_schema)?;
    anyhow::ensure!(
        !tools.contains_key(&projection.declaration().tool_id),
        "duplicate Host MCP tool identity"
    );
    Ok(projection)
}

fn attach_binding<C, O, T, F>(
    tools: &mut BTreeMap<String, HostBinding>,
    projection: pl_studio_mcp::ToolProjection,
    tool: T,
    invoke: F,
) where
    C: Send + 'static,
    O: Send + 'static,
    T: pl_agent_tool::Tool<
            Input = any_agent::context::OpaquePayload,
            Context = C,
            Output = O,
            Error = any_agent::tool::opaque::ToolError,
        >,
    F: Fn(
            Arc<HostHandle<C, O>>,
            Arc<StudioAgentHost>,
            any_agent::context::OpaquePayload,
            AgentCallContext,
        ) -> futures::future::BoxFuture<'static, DomainResult>
        + Send
        + Sync
        + 'static,
{
    attach_with_disposition(
        tools,
        projection,
        tool,
        move |handle, host, input, context| {
            let invoked = invoke(handle, host, input, context);
            Box::pin(async move { invoked.await.map(BindingReply::Tool) })
        },
        Disposition::Direct,
    );
}

fn attach_with_disposition<C, O, T, F>(
    tools: &mut BTreeMap<String, HostBinding>,
    projection: pl_studio_mcp::ToolProjection,
    tool: T,
    invoke: F,
    disposition: Disposition,
) where
    C: Send + 'static,
    O: Send + 'static,
    T: pl_agent_tool::Tool<
            Input = any_agent::context::OpaquePayload,
            Context = C,
            Output = O,
            Error = any_agent::tool::opaque::ToolError,
        >,
    F: Fn(
            Arc<HostHandle<C, O>>,
            Arc<StudioAgentHost>,
            any_agent::context::OpaquePayload,
            AgentCallContext,
        ) -> futures::future::BoxFuture<'static, InvocationResult>
        + Send
        + Sync
        + 'static,
{
    let projection = if matches!(disposition, Disposition::ProgramControl) {
        projection
    } else {
        projection.with_pending_output_schema()
    };
    let handle = Arc::new(pl_agent_tool::ToolHandle::new(tool));
    let closing = handle.clone();
    insert_binding(
        tools,
        projection,
        disposition,
        Arc::new(move |host, input, context, mode| {
            if !matches!(mode, InvocationMode::Call) {
                return Box::pin(async { Err(ControlError::service(HostError::InvalidRequest)) });
            }
            invoke(handle.clone(), host, input, context)
        }),
        Box::new(move || {
            let handle = closing.clone();
            Box::pin(async move { handle.close().await })
        }),
    );
}

pub(super) fn projected_input(
    input: pl_studio_mcp::ProjectedInput,
) -> any_agent::context::OpaquePayload {
    match input {
        pl_studio_mcp::ProjectedInput::Json(text) => {
            any_agent::context::OpaquePayload::new("application/json", 1, text)
                .expect("fixed JSON encoding")
        }
        pl_studio_mcp::ProjectedInput::Text(text) => any_agent::context::OpaquePayload::text(text),
    }
}

#[derive(Debug, thiserror::Error)]
#[error("the registered Host tool returned Native control without an ACP state owner")]
struct UnsupportedHostControl;

pub(super) fn data_output(
    output: any_agent::tool::ToolOutput,
) -> Result<any_agent::tool::ToolOutput, any_agent::tool::opaque::ToolError> {
    if output.control() != any_agent::tool::ToolControl::Continue
        || !output.extension_mutations().is_empty()
        || !output.revealed_tools().is_empty()
        || output.interaction().is_some()
    {
        return Err(
            any_agent::tool::opaque::ToolError::new(UnsupportedHostControl).with_output(output),
        );
    }
    Ok(output)
}

pub(super) fn host_result(
    result: Result<any_agent::tool::ToolOutput, any_agent::tool::opaque::ToolError>,
) -> HostResult {
    let observed = match &result {
        Ok(output) => Some(output),
        Err(error) => error.observed_output(),
    };
    let mut content = Vec::new();
    let mut is_error = result.is_err();
    if let Some(output) = observed {
        for item in output.content() {
            match item {
                any_agent::context::ContextContent::Text { text } => {
                    content.push(HostContent::Text(text.to_string()));
                }
                any_agent::context::ContextContent::Resource { reference } => {
                    content.push(HostContent::Text(format!(
                        "Resource reference: {}",
                        serde_json::json!(reference)
                    )));
                }
                // Host image reads have their own typed projection. Other
                // content requires an explicit transport mapping, never a
                // guessed JSON or text representation.
                _ => {
                    is_error = true;
                    content.push(HostContent::Text(
                        "Host MCP cannot project this tool content type".into(),
                    ));
                }
            }
        }
    }
    let diagnostic = result.as_ref().err().map(|error| error.diagnostic());
    if let Some(diagnostic) = &diagnostic {
        content.push(HostContent::Text(diagnostic.to_string()));
    }
    let data = observed.map_or(ToolData::Absent, |output| {
        output.result().tool_data().clone()
    });
    let mut result = ToolResult::new(data, content);
    if let Some(details) = observed.and_then(|output| output.details()) {
        result = result.with_details(details.clone());
    }
    HostResult {
        result,
        is_error,
        diagnostic,
        interaction_id: None,
    }
}

fn control_result(error: ControlError) -> HostResult {
    host_result(Err(any_agent::tool::opaque::ToolError::new(error)))
}

fn attach_direct<T>(
    tools: &mut BTreeMap<String, HostBinding>,
    projection: pl_studio_mcp::ToolProjection,
    tool: T,
) where
    T: pl_agent_tool::Tool<
            Input = any_agent::context::OpaquePayload,
            Context = AgentCallContext,
            Output = any_agent::tool::ToolOutput,
            Error = any_agent::tool::opaque::ToolError,
        >,
{
    attach_binding(tools, projection, tool, |handle, host, input, context| {
        Box::pin(async move {
            host.caller(&context)?;
            Ok(host_result(
                handle.execute(input, context).await.and_then(data_output),
            ))
        })
    });
}

impl HostTools for Handler {
    async fn catalog(&self) -> Result<HostCatalog, HostError> {
        // Observe this owner's declaration set without capturing IPC credentials
        // or invocation bodies. Catalog reads also occur during tool lookup.
        if tracing::enabled!(
            target: "pl_studio_runtime::acp_host_catalog_evidence",
            tracing::Level::TRACE
        ) {
            let declarations: Vec<_> = self
                .tools
                .values()
                .map(|tool| {
                    serde_json::json!({
                        "name": tool.declaration().tool_id,
                        "inputSchema": tool.declaration().input_schema,
                        "outputSchema": tool.declaration().output_schema,
                    })
                })
                .collect();
            tracing::trace!(
                target: "pl_studio_runtime::acp_host_catalog_evidence",
                record_json = %serde_json::json!({
                    "kind": "acp_host_catalog",
                    "version": 1,
                    "pid": std::process::id(),
                    "callerAgentId": self.caller.as_str(),
                    "tools": declarations,
                }),
                "host_mcp_catalog"
            );
        }
        Ok(self
            .tools
            .values()
            .map(|tool| tool.declaration().clone())
            .collect())
    }

    async fn invoke(
        &self,
        request: HostInvocation,
        cancellation: CancellationToken,
    ) -> Result<HostCallOutcome, HostError> {
        if !self.tools.contains_key(&request.tool_id) {
            return Err(HostError::InvalidRequest);
        }
        self.observed_calls.fetch_add(1, Ordering::AcqRel);
        let arguments = Value::Object(request.arguments);
        let continued = request.request_state.is_some();
        // The transport owns the supplied token. Completing a domain call must
        // retire only its own context, not cancel the IPC stream before its reply.
        let cancellation = cancellation.child_token();
        let _cancel_on_drop = cancellation.clone().drop_guard();
        let context = AgentCallContext {
            caller: self.caller.clone(),
            call_id: crate::studio::ids::new_id("acp-call"),
            cancellation,
        };
        // The raw arguments move into dispatch. Only allowlisted facts reach the trace.
        let mut evidence = tracing::enabled!(
            target: "pl_studio_runtime::acp_host_call_evidence",
            tracing::Level::TRACE
        )
        .then(|| {
            let correlation = crate::studio::ids::new_id("mcp-evidence");
            let resources = self.host.acp_host_resources().ok();
            let runtime_instance = resources.as_ref().map(|resources| resources.instance);
            // Sample the active SDK admission at the transport ingress. If no
            // validated resources/run is active, leave the identity unknown.
            // The Studio materialization instance is a separate identity.
            let run = resources
                .as_ref()
                .and_then(|resources| resources.session().ok())
                .and_then(|session| session.snapshot_with(|snapshot| snapshot.active_run).1);
            let guard = evidence::LifecycleGuard::start(
                correlation,
                self.caller.to_string(),
                runtime_instance,
                run,
                request.tool_id.clone(),
                context.cancellation.clone(),
            );
            (
                evidence::arguments(&request.tool_id, &arguments, continued),
                context.call_id.clone(),
                guard,
            )
        });
        // Keep the dispatch union's large retirement/cold-activation states on the heap at
        // this transport boundary, rather than inlining them through rmcp's request poll
        // frames. This changes allocation, not operation ownership or cancellation.
        let invoke = Box::pin(self.invoke_domain(
            &request.tool_id,
            arguments,
            context,
            request.request_state,
        ));
        let outcome = tokio::select! {
            result = invoke => result,
            () = self.domain_closed.cancelled() => Err(HostError::Closed),
        };
        if let Some((_, _, guard)) = evidence.as_mut() {
            let outcome_kind = match &outcome {
                Ok(HostCallOutcome::Direct(result)) if result.is_error => "protocol_error",
                Ok(HostCallOutcome::Direct(_)) => "result",
                Ok(HostCallOutcome::Accepted(call)) => match &call.state {
                    HostCallState::Cancelled { .. } => "cancelled",
                    HostCallState::Failed(_) | HostCallState::ExecutionFailed { .. } => {
                        "protocol_error"
                    }
                    _ => "result",
                },
                Err(_) if guard.cancellation_is_cancelled() => "cancelled",
                Err(_) => "unknown",
            };
            guard.finish(outcome_kind);
        }
        let outcome = outcome?;
        let (evidence_result, pending_task) = match &outcome {
            HostCallOutcome::Direct(result) => (Some(result), None),
            HostCallOutcome::Accepted(call) => match &call.state {
                HostCallState::Complete(result) | HostCallState::AwaitingInteraction(result) => {
                    (Some(result), None)
                }
                HostCallState::Cancelled { partial_result } => (partial_result.as_ref(), None),
                HostCallState::Pending => (None, Some(call.call_id.as_str())),
                HostCallState::ExecutionFailed { original, .. } => (Some(original), None),
                HostCallState::Failed(_) => (None, None),
            },
        };
        if let Some((arguments, host_call_id, guard)) = evidence
            && (evidence_result.is_some() || pending_task.is_some())
        {
            let content_summary: Vec<_> = evidence_result
                .map_or(&[][..], |result| result.result.content())
                .iter()
                .map(|content| match content {
                    HostContent::Text(text) => {
                        serde_json::json!({"contentType": "text", "bytes": text.len()})
                    }
                    HostContent::Image { .. } => {
                        serde_json::json!({"contentType": "image"})
                    }
                })
                .collect();
            let data = pending_task.map_or_else(
                || {
                    evidence::data(
                        &request.tool_id,
                        self.caller.as_str(),
                        &arguments,
                        evidence_result?,
                        continued,
                    )
                },
                |task_id| Some(serde_json::json!({"taskId": task_id, "status": "running"})),
            );
            if request.tool_id == "anywork_wait"
                && let Some(pairs) = evidence_result
                    .and_then(|result| evidence::all_wait_settled(&arguments, result))
            {
                tracing::trace!(
                    target: "pl_studio_runtime::acp_host_call_evidence",
                    record_json = %serde_json::json!({
                        "kind":"acp_wait_fact", "version":1, "fact":"allWaitSettled",
                        "callerAgentId":guard.caller_agent_id(), "runtimeInstance":guard.runtime_instance(),
                        "run":guard.run_identity(), "correlation":guard.correlation(), "settledTargets":pairs,
                    }),
                    "acp_wait_fact"
                );
            }
            tracing::trace!(
                target: "pl_studio_runtime::acp_host_call_evidence",
                record_json = %serde_json::json!({
                    "kind": "acp_host_call_result",
                    "version": evidence::VERSION,
                    "pid": std::process::id(),
                    "hostCallId": host_call_id,
                    "correlation": guard.correlation(),
                    "callerAgentId": guard.caller_agent_id(),
                    "origin": serde_json::Value::Null,
                    "runtimeInstance": guard.runtime_instance(),
                    "run": guard.run_identity(),
                    "toolId": request.tool_id,
                    "arguments": arguments,
                    "data": data,
                    "content": content_summary,
                    "isError": evidence_result.is_some_and(|result| result.is_error),
                }),
                "host_mcp_call_result"
            );
        }
        Ok(outcome)
    }

    async fn get_call(
        &self,
        call_id: String,
        cancellation: CancellationToken,
    ) -> Result<HostCall, HostError> {
        tokio::select! {
            biased;
            _ = self.domain_closed.cancelled() => Err(HostError::Closed),
            result = async {
                self.authorize_query(cancellation.clone()).await?;
                if call_id.starts_with("task:external:") {
                    program::get_call(&self.program_owner, call_id, cancellation).await
                } else {
                    self.interactions.get(&call_id, cancellation).await
                }
            } => result,
        }
    }

    async fn cancel_call(
        &self,
        call_id: String,
        cancellation: CancellationToken,
    ) -> Result<(), HostError> {
        tokio::select! {
            biased;
            _ = self.domain_closed.cancelled() => Err(HostError::Closed),
            result = async {
                self.authorize_query(cancellation.clone()).await?;
                if call_id.starts_with("task:external:") {
                    program::cancel_call(&self.program_owner, call_id, cancellation).await
                } else {
                    self.interactions.cancel(&call_id).await
                }
            } => result,
        }
    }
}

impl Handler {
    async fn authorize_query(&self, cancellation: CancellationToken) -> Result<(), HostError> {
        if self.domain_closed.is_cancelled() {
            return Err(HostError::Closed);
        }
        let context = AgentCallContext {
            caller: self.caller.clone(),
            call_id: crate::studio::ids::new_id("acp-call"),
            cancellation: cancellation.clone(),
        };
        self.host
            .authorize_workspace_call(&context)
            .await
            .map_err(|_| HostError::Closed)
    }

    async fn invoke_domain(
        &self,
        tool_id: &str,
        arguments: Value,
        context: AgentCallContext,
        request_state: Option<String>,
    ) -> Result<HostCallOutcome, HostError> {
        let binding = self.tools.get(tool_id).ok_or(HostError::InvalidRequest)?;
        let Value::Object(arguments) = arguments else {
            return Err(HostError::InvalidRequest);
        };
        let input = binding.projection().decode(arguments)?;
        if let Err(error) = self.host.authorize_workspace_call(&context).await {
            return Ok(HostCallOutcome::Direct(control_result(error)));
        }
        let input = projected_input(input);
        let mode = match (request_state, *binding.disposition()) {
            (Some(state), Disposition::PromptBound { may_interact: true }) => {
                InvocationMode::Resume(state)
            }
            (Some(_), _) => return Err(HostError::InvalidRequest),
            (None, Disposition::PromptBound { .. }) => {
                let owner = self
                    .interactions
                    .workflow
                    .as_ref()
                    .ok_or(HostError::Closed)?;
                match owner.capture_interaction_run().await {
                    Ok(origin) => InvocationMode::Prompt(origin),
                    Err(error) => {
                        return Ok(HostCallOutcome::Direct(control_result(
                            ControlError::Service(error.into_boxed_dyn_error()),
                        )));
                    }
                }
            }
            (None, Disposition::Direct | Disposition::ProgramControl) => InvocationMode::Call,
        };
        match (binding.invocation())(self.host.clone(), input, context, mode).await {
            Ok(BindingReply::Tool(result)) => Ok(HostCallOutcome::Direct(result)),
            Ok(BindingReply::Interaction {
                id,
                status,
                receipt,
                first_acceptance,
            }) => self
                .interactions
                .reply(id, status, receipt, first_acceptance),
            Err(error) => Ok(HostCallOutcome::Direct(control_result(error))),
        }
    }
}

#[cfg(test)]
#[path = "acp_host_mcp/tests.rs"]
mod host_mcp_tests;

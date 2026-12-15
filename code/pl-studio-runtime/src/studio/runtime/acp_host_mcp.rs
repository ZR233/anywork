//! Instance-owned ACP Host MCP transport. Domain authority remains in StudioAgentHost.
mod evidence;
mod interactions;
mod program;
mod program_park;
mod program_response;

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

use super::acp_business::{
    AcpInteractionRun, AcpPlanConfirmation, AcpResources, InteractionStatus,
};
use crate::{
    agent::definition::STUDIO_ROOT_ID,
    config::ConfigRuntime,
    instruction::{
        AcpHostToolSlot, BackendKind, BuiltinRoleKey, InstructionCapabilities, InstructionCatalog,
        append_instruction,
    },
    session::{SessionRuntime, StudioAgentHost},
};
use interactions::{Disposition, InteractionCalls};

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

fn instructions(
    catalog: &InstructionCatalog,
    config: &crate::config::InstructionsConfig,
    identity: &crate::AgentThreadIdentity,
    cwd: &str,
    delegation_available: bool,
) -> Result<String> {
    let mut text = instruction_base(catalog, config, identity, cwd, None, delegation_available);
    let path = std::path::Path::new(cwd);
    let documents = pl_tool::workspace::load_workspace_instruction_documents(
        path,
        path,
        config.project_doc_max_bytes,
        &config.project_doc_fallback_filenames,
    )?;
    append_documents(&mut text, documents);
    Ok(text)
}

fn instruction_base(
    catalog: &InstructionCatalog,
    config: &crate::config::InstructionsConfig,
    identity: &crate::AgentThreadIdentity,
    cwd: &str,
    skill_catalog: Option<&pl_tool::skill::SkillCatalog>,
    delegation_available: bool,
) -> String {
    let mut text = format!(
        "ACP host protocol cwd: {cwd}\nAgent: {}\nRole: {}\n\n",
        identity.agent_id,
        if identity.parent_agent_id.is_some() {
            "child"
        } else {
            "root"
        },
    );
    // ACP 只尊重非空 config.base_override > base.default；绝不注入 Native 模型模板。
    let base_override =
        (!config.base_override.trim().is_empty()).then_some(config.base_override.as_str());
    append_instruction(
        &mut text,
        &catalog.render_base(BackendKind::Acp, None, base_override, delegation_available),
    );
    if identity.parent_agent_id.is_none() {
        append_instruction(&mut text, &catalog.role_body(BuiltinRoleKey::RootMain));
        let model_can_invoke = |name: &str| {
            skill_catalog
                .and_then(|catalog| catalog.find(name))
                .is_some_and(|skill| skill.invocation.model_invocable)
        };
        let caps = InstructionCapabilities {
            delegation_available,
            skills_enabled: skill_catalog.is_some(),
            // ACP 没有 Native 根会话的 skill_view 指引。
            main_native_skill: false,
            main_subagent_skill: model_can_invoke("subagent-workflow"),
            main_communication_skill: model_can_invoke("project-communication"),
            non_interactive: false,
        };
        if let Some(guidance) = catalog.render_role_guidance(BackendKind::Acp, STUDIO_ROOT_ID, caps)
        {
            append_instruction(&mut text, &guidance);
        }
    }
    for block in [&config.developer, &config.user] {
        append_instruction(&mut text, block);
    }
    text
}

fn append_documents(text: &mut String, documents: pl_tool::workspace::WorkspaceInstructions) {
    for document in documents.documents {
        append_instruction(
            text,
            &format!(
                "Project instructions · domain=workspace · {}:\n{}",
                document.path.display(),
                document.content
            ),
        );
    }
}

async fn workspace_instructions(
    catalog: &InstructionCatalog,
    config: &crate::config::InstructionsConfig,
    identity: &crate::AgentThreadIdentity,
    cwd: &str,
    tools: &super::acp_workspace_tools::WorkspaceTools,
    delegation_available: bool,
) -> Result<String> {
    let binding = &tools.binding;
    let skill_catalog = binding
        .skills
        .as_ref()
        .map(|(catalog, _)| catalog.snapshot());
    let mut text = instruction_base(
        catalog,
        config,
        identity,
        cwd,
        skill_catalog,
        delegation_available,
    );
    let environment = &binding.environment;
    let files = binding
        .workspace
        .workspace()
        .session_files()
        .context("missing session files")?;
    append_instruction(
        &mut text,
        &format!(
            "ACP and its login state run on the Studio host.\n\
         Business execution domain: workspace (the only registered domain; host is unavailable).\n\
         Business execution target: {}; OS: {}; arch: {}; shell dialect: {}; shell executable: {}\n\
         Business workspace root: {}\n\
         Execution-side session files, relative to that business root:\n\
         scratch: {}\nartifacts: {}\ncommands: {}\nuploads: {}\nPython environment: {}\n\
         Workspace host tools retain the real execution identity, permissions, captures and cleanup owner. \
         Do not infer business paths from host cwd or use local tools for an SSH workspace. \
         When presenting or delivering workspace files, reports, exports, or images to the user, proactively call tools.show_files within a single Lua Program so interactive file/image cards appear directly in the timeline without waiting to be asked (do not merely list paths in prose). \
         Use your own image capabilities to inspect local images when available. \
         For an SSH workspace, a remote image path is not a local path. If transfer_file is enabled and authorized, first transfer the image to an authorized Studio host session directory, then inspect the transferred file using your own capabilities. \
         Use tools.exec and the Lua proc functions for directory listing, file reading, and search when enabled. \
         Absent commands grant no execution capability. Accepted executions remain owned by this instance.\n",
            if binding.remote.is_some() {
                "SSH"
            } else {
                "local"
            },
            environment.os.as_str(),
            binding.execution.executor().target_info().arch,
            environment.shell.as_str(),
            environment.shell_path_display(),
            binding.workspace.root().display(),
            files.scratch().display(),
            files.artifacts().display(),
            files.commands().display(),
            files.uploads().display(),
            files.python_environment().display(),
        ),
    );
    append_instruction(
        &mut text,
        &crate::repo_source_evidence::instruction(
            binding.workspace.workspace().root(),
            binding.workspace.workspace().project_root(),
        ),
    );
    let documents = pl_tool::workspace_file::load_workspace_instructions(
        &binding.execution.files(),
        config.project_doc_max_bytes,
        &config.project_doc_fallback_filenames,
    )
    .await?;
    append_documents(&mut text, documents);
    if skill_catalog.is_some() {
        append_instruction(
            &mut text,
            "Discover skills_list and skill_view for host skills, including support files. \
            Use skill_manage in Lua only when present.\n",
        );
        append_instruction(&mut text, &catalog.skills_usage());
    }
    Ok(text)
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
    let name_tool = tool_call.name.map(|name| match name {
        "call_mcp_tool" => tool_call.wrapped_mcp.and_then(|(server, tool)| {
            (server == SERVER_NAME && tools.contains_key(tool)).then_some(tool)
        }),
        _ => host_mcp_tool_from_name(name, tools),
    });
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

fn compact_input_schema(definition: &ToolDefinition) -> Result<schemars::Schema> {
    use schemars::transform::{RecursiveTransform, Transform};

    let pl_agent_tool::InputFormat::JsonSchema(schema) = definition.input() else {
        anyhow::bail!("{} requires a JSON input schema", definition.name());
    };
    let mut schema = schemars::Schema::try_from(schema.clone())?;
    RecursiveTransform(|subschema: &mut schemars::Schema| {
        for key in ["title", "description", "default", "format"] {
            subschema.remove(key);
        }
    })
    .transform(&mut schema);
    Ok(schema)
}

fn compact_workflow_transition_declaration(definition: &ToolDefinition) -> Result<ToolDefinition> {
    let output = definition
        .output_schema()
        .context("workflow transition output schema")?;
    Ok(ToolDefinition::json(
        definition.name(),
        const { pl_agent_tool::checked_tool_description("Complete the current workflow stage and follow an allowed next edge.\n\nUse the workflow snapshot revision, targetStateId and completion with reason and summary. Call alone.") },
        compact_input_schema(definition)?.to_value(),
    )?
    .with_output_schema(output.clone())?)
}

#[derive(Debug, Clone, Copy)]
enum AcpPlanToolKind {
    AskUser,
    InteractionStatus,
    Current,
    Next,
    History,
    Transition { allow_confirmation: bool },
}

/// ACP submits or withdraws a Plan. Feedback and approval arrive through the host card.
#[derive(serde::Deserialize, schemars::JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct AcpPlanTransitionInput {
    #[schemars(with = "String")]
    target_state: pl_tool_plan::PlanState,
    #[serde(default)]
    #[schemars(with = "String", transform = omit_plan_argument_default)]
    content: Option<String>,
    #[serde(default)]
    #[schemars(with = "u64", transform = omit_plan_argument_default)]
    expected_revision: Option<u64>,
    #[serde(default)]
    #[schemars(transform = omit_plan_argument_default)]
    force: bool,
}

fn omit_plan_argument_default(schema: &mut schemars::Schema) {
    schema.remove("default");
}

impl From<AcpPlanTransitionInput> for pl_tool_plan::PlanTransitionArgs {
    fn from(input: AcpPlanTransitionInput) -> Self {
        Self {
            target_state: input.target_state,
            content: input.content,
            feedback: None,
            reason: None,
            force: input.force,
            expected_revision: input.expected_revision,
            idempotency_key: None,
        }
    }
}

#[derive(serde::Deserialize, schemars::JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct InteractionStatusInput {
    /// ID from the receipt. Omit to read the latest interaction in this session.
    #[serde(default)]
    #[schemars(with = "String", transform = omit_plan_argument_default)]
    interaction_id: Option<String>,
}

impl AcpPlanToolKind {
    async fn execute(
        self,
        owner: &super::acp_business::AcpWorkflowPlanOwner,
        tool_id: String,
        payload: any_agent::context::OpaquePayload,
        context: AgentCallContext,
        mode: InvocationMode,
    ) -> Result<BindingReply, any_agent::tool::opaque::ToolError> {
        use crate::tool_json::JsonToolInput;
        use any_agent::tool::opaque::ToolError;
        use pl_tool_plan::PlanHost;

        if context.cancellation.is_cancelled() {
            return Err(ToolError::new(any_agent::thread::ThreadError::Cancelled));
        }
        let domain_error = |error: anyhow::Error| ToolError::new(std::io::Error::other(error));
        let input = JsonToolInput::new(&payload)?;
        let argument_hash = || -> Result<String, ToolError> {
            let args: Value = input.decode()?;
            Ok(crate::hash::canonical_json_hash(&args))
        };
        if let InvocationMode::Resume(id) = mode {
            if !matches!(
                self,
                Self::AskUser
                    | Self::Transition {
                        allow_confirmation: true
                    }
            ) {
                return Err(ToolError::new(HostError::InvalidRequest));
            }
            let arguments: serde_json::Map<String, Value> = input.decode()?;
            let reply = if arguments.is_empty() {
                let receipts = owner
                    .list_interaction_receipts()
                    .await
                    .map_err(domain_error)?;
                if !receipts
                    .iter()
                    .any(|receipt| receipt.interaction_id == id && receipt.tool_id == tool_id)
                {
                    return Err(ToolError::new(HostError::InvalidRequest));
                }
                owner
                    .query_interaction_receipt(&id, &context.cancellation)
                    .await
                    .map_err(domain_error)?
                    .ok_or_else(|| ToolError::new(HostError::InvalidRequest))?
            } else {
                owner.repair_persistence().await.map_err(domain_error)?;
                owner
                    .interaction_status(
                        Some(id),
                        Some((
                            tool_id,
                            crate::hash::canonical_json_hash(&Value::Object(arguments)),
                        )),
                        &context.cancellation,
                    )
                    .map_err(domain_error)?
            };
            let status = reply.status();
            let (value, _) = reply.into_parts().map_err(ToolError::new)?;
            return Ok(interaction_binding(value, None, status));
        }
        let now_ms = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| i64::try_from(d.as_millis()).unwrap_or(i64::MAX))
            .unwrap_or(0);
        let plan_ctx = super::acp_business::AcpPlanToolContext {
            call_id: context.call_id.clone(),
            turn_id: context.call_id,
            now_ms,
        };
        let origin = match &mode {
            InvocationMode::Prompt(origin) => Some(origin),
            _ => None,
        };
        let value = match self {
            Self::AskUser => {
                let args: pl_tool::request_user_input::AskUserInput = input.decode()?;
                let reply = owner
                    .ask_user_for_run(
                        plan_ctx.call_id,
                        args.into_questions()?,
                        tool_id,
                        argument_hash()?,
                        &context.cancellation,
                        origin.ok_or_else(|| ToolError::new(HostError::InvalidRequest))?,
                    )
                    .await
                    .map_err(domain_error)?;
                let status = reply.status();
                let (value, accepted) = reply.into_parts().map_err(ToolError::new)?;
                return Ok(interaction_binding(value, accepted, status));
            }
            Self::InteractionStatus => {
                let args: InteractionStatusInput = input.decode()?;
                owner.repair_persistence().await.map_err(domain_error)?;
                let reply = owner
                    .interaction_status(args.interaction_id, None, &context.cancellation)
                    .map_err(domain_error)?;
                reply.into_parts().map_err(ToolError::new)?.0
            }
            Self::Current => {
                let _: pl_tool_plan::PlanEmptyArgs = input.decode()?;
                serde_json::to_value(owner.current(plan_ctx).await.map_err(ToolError::new)?)
                    .map_err(ToolError::new)?
            }
            Self::Next => {
                let _: pl_tool_plan::PlanEmptyArgs = input.decode()?;
                serde_json::to_value(owner.next(plan_ctx).await.map_err(ToolError::new)?)
                    .map_err(ToolError::new)?
            }
            Self::History => {
                let args: pl_tool_plan::PlanHistoryArgs = input.decode()?;
                serde_json::to_value(
                    owner
                        .history(args, plan_ctx)
                        .await
                        .map_err(ToolError::new)?,
                )
                .map_err(ToolError::new)?
            }
            Self::Transition { allow_confirmation } => {
                let args: AcpPlanTransitionInput = input.decode()?;
                let origin = origin.ok_or_else(|| ToolError::new(HostError::InvalidRequest))?;
                let confirmation = if allow_confirmation {
                    AcpPlanConfirmation::Enabled(origin)
                } else {
                    AcpPlanConfirmation::Disabled(origin)
                };
                let outcome = owner
                    .transition_from_tool_for_run(
                        args.into(),
                        plan_ctx,
                        &context.cancellation,
                        confirmation,
                        tool_id,
                        argument_hash()?,
                    )
                    .await
                    .map_err(domain_error)?;
                let status = outcome.interaction_status();
                let (value, accepted) = outcome.into_parts().map_err(ToolError::new)?;
                if let Some(status) = status {
                    return Ok(interaction_binding(value, accepted, status));
                }
                value
            }
        };
        Ok(BindingReply::Tool(HostResult::json(value, false)))
    }
}

fn interaction_binding(
    value: Value,
    first_acceptance: Option<String>,
    status: InteractionStatus,
) -> BindingReply {
    if let Some(id) = value["interactionId"].as_str() {
        return BindingReply::Interaction {
            id: id.into(),
            first_acceptance: first_acceptance.is_some(),
            status,
            receipt: HostResult::json(value, false),
        };
    }
    BindingReply::Tool(HostResult::json(value, false))
}

struct AcpWorkflowBindingTool {
    definition: ToolDefinition,
    kind: crate::workflow_tool::WorkflowOperationKind,
    owner: Arc<super::acp_business::AcpWorkflowPlanOwner>,
}

impl pl_agent_tool::Tool for AcpWorkflowBindingTool {
    type Input = any_agent::context::OpaquePayload;
    type Context = AgentCallContext;
    type Output = any_agent::tool::ToolOutput;
    type Error = any_agent::tool::opaque::ToolError;

    fn definition(&self) -> &ToolDefinition {
        &self.definition
    }

    async fn execute(
        &self,
        input: any_agent::context::OpaquePayload,
        context: AgentCallContext,
    ) -> Result<any_agent::tool::ToolOutput, any_agent::tool::opaque::ToolError> {
        use crate::tool_json::{JsonToolInput, json_output};
        use crate::workflow_tool::{
            WorkflowOperationKind,
            machine::{EmptyInput, RestartInput, TransitionInput, WorkflowOperation},
        };
        use any_agent::tool::opaque::ToolError;

        if context.cancellation.is_cancelled() {
            return Err(ToolError::new(any_agent::thread::ThreadError::Cancelled));
        }
        let input = JsonToolInput::new(&input)?;
        let arg_hash = input.argument_hash();
        let op = WorkflowOperation {
            turn_id: context.call_id.clone(),
            call_id: context.call_id,
        };
        let value = match self.kind {
            WorkflowOperationKind::Current => {
                let _: EmptyInput = input.decode()?;
                self.owner
                    .workflow_current_json()
                    .await
                    .map_err(ToolError::new)?
            }
            WorkflowOperationKind::Next => {
                let _: EmptyInput = input.decode()?;
                self.owner
                    .workflow_next_json()
                    .await
                    .map_err(ToolError::new)?
            }
            WorkflowOperationKind::Graph => {
                let _: EmptyInput = input.decode()?;
                self.owner
                    .workflow_graph_json()
                    .await
                    .map_err(ToolError::new)?
            }
            WorkflowOperationKind::History => {
                let _: EmptyInput = input.decode()?;
                self.owner
                    .workflow_history_json()
                    .await
                    .map_err(ToolError::new)?
            }
            WorkflowOperationKind::Transition => {
                let args = TransitionInput::decode(&input)?;
                self.owner
                    .workflow_transition(args, op, arg_hash)
                    .await
                    .map_err(ToolError::new)?
            }
            WorkflowOperationKind::Restart => {
                let args = RestartInput::decode(&input)?;
                self.owner
                    .workflow_restart(args, op, arg_hash)
                    .await
                    .map_err(ToolError::new)?
            }
        };
        json_output(&value)
    }
}

fn attach_workflow_and_plan_tools(
    tools: &mut BTreeMap<String, HostBinding>,
    owner: Arc<super::acp_business::AcpWorkflowPlanOwner>,
    is_root: bool,
    allow_interaction: bool,
) -> Result<()> {
    use pl_agent_tool::typed::{TypedTool, input_schema_for, output_schema_for, prepare_json};
    use pl_tool_plan::{PlanCurrentTool, PlanHistoryTool, PlanNextTool, PlanTransitionTool};

    type Owner = super::acp_business::AcpWorkflowPlanOwner;
    let mut interactions = Vec::new();
    if allow_interaction {
        let question = pl_tool::request_user_input::ask_user_tool_definition();
        interactions.push((
            AcpPlanToolKind::AskUser,
            ToolDefinition::json(
                question.name(),
                "Ask structured questions and receive a pending interaction receipt. End the turn while waiting for the user.",
                input_schema_for::<pl_tool::request_user_input::AskUserInput>(),
            )?,
        ));
    }
    if is_root {
        interactions.push((
            AcpPlanToolKind::InteractionStatus,
            ToolDefinition::json(
                "interaction_status",
                "Read the status or decision for an interaction in this session. Omit interactionId to find the latest request when the original reply was lost.",
                input_schema_for::<InteractionStatusInput>(),
            )?,
        ));
    }
    let transition = ToolDefinition::json(
        PlanTransitionTool::<Owner>::NAME,
        if allow_interaction {
            "Save/update an optional internal draft with targetState=drafting and content. Submit targetState=awaitingConfirmation only for a necessary overall user decision, with Markdown explaining why approval is needed. End the turn after a pending receipt; read the actual decision with anywork_interaction_status. Do not repeat answered decisions. Use targetState=drafting to withdraw."
        } else {
            "Record or update an optional internal Plan with targetState=drafting and content. User confirmation is unavailable; do not assume approval or perform unauthorized work."
        },
        input_schema_for::<AcpPlanTransitionInput>(),
    )?;
    let transition = if allow_interaction {
        transition
    } else {
        transition.with_output_schema(output_schema_for::<pl_tool_plan::PlanTransitionOutcome>())?
    };
    let plan_defs = [
        (
            AcpPlanToolKind::Current,
            prepare_json::<PlanCurrentTool<Owner>>()?
                .with_output_schema()?
                .definition()
                .clone(),
        ),
        (
            AcpPlanToolKind::Next,
            prepare_json::<PlanNextTool<Owner>>()?
                .with_output_schema()?
                .definition()
                .clone(),
        ),
        (
            AcpPlanToolKind::History,
            prepare_json::<PlanHistoryTool<Owner>>()?
                .with_output_schema()?
                .definition()
                .clone(),
        ),
        (
            AcpPlanToolKind::Transition {
                allow_confirmation: allow_interaction,
            },
            transition,
        ),
    ];
    for (kind, definition) in interactions.into_iter().chain(plan_defs) {
        let projection =
            prepare_binding(tools, &definition, pl_studio_mcp::JsonInput::Object, true)?;
        let projection = if matches!(kind, AcpPlanToolKind::InteractionStatus) {
            projection
        } else {
            projection.with_pending_output_schema()
        };
        let tool_id = projection.declaration().tool_id.clone();
        let owner = Arc::clone(&owner);
        let disposition = match kind {
            AcpPlanToolKind::InteractionStatus => Disposition::Direct,
            AcpPlanToolKind::AskUser => Disposition::PromptBound { may_interact: true },
            AcpPlanToolKind::Transition { allow_confirmation } => Disposition::PromptBound {
                may_interact: allow_confirmation,
            },
            _ => Disposition::Direct,
        };
        insert_binding(
            tools,
            projection,
            disposition,
            Arc::new(move |host, input, context, mode| {
                let owner = Arc::clone(&owner);
                let tool_id = tool_id.clone();
                Box::pin(async move {
                    host.caller(&context)?;
                    Ok(kind
                        .execute(&owner, tool_id, input, context, mode)
                        .await
                        .unwrap_or_else(|error| BindingReply::Tool(host_result(Err(error)))))
                })
            }),
            Box::new(|| Box::pin(async { Ok(()) })),
        );
    }

    if is_root {
        for (kind, definition) in crate::workflow_tool::workflow_tool_definitions()? {
            let compact = matches!(
                kind,
                crate::workflow_tool::WorkflowOperationKind::Transition
            )
            .then(|| compact_workflow_transition_declaration(&definition))
            .transpose()?;
            let projection = prepare_binding(
                tools,
                compact.as_ref().unwrap_or(&definition),
                pl_studio_mcp::JsonInput::Object,
                true,
            )?;
            attach_direct(
                tools,
                projection,
                AcpWorkflowBindingTool {
                    definition,
                    kind,
                    owner: Arc::clone(&owner),
                },
            );
        }
    }
    Ok(())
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

#[cfg(all(test, target_os = "linux"))]
mod tests {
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
            thread::{
                AgentHost, ModelStepLimit, ToolOutcome, TurnInput, TurnOutcome, task::TaskKind,
            },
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
        with_ssh_workspace(|h| Box::pin(async move {
            let source = h.fixture.home.path().join("native-source.txt");
            let bytes = b"native catalog transfer";
            tokio::fs::write(&source, bytes).await?;
            let id = h.authorize_transfer_source(&source).await?;
            let binding = h.transfer_binding()?.transfer.context("Native transfer binding")?;
            let mut registrations = Vec::new();
            crate::studio::thread_factory::bind_native_transfer(
                &mut registrations, binding, any_agent::tool::opaque::ToolAuthorization::unique(),
            )?;
            registrations.push(pl_tool::lua::LuaTool::new().registration()?);
            registrations.push(any_agent::control::api::register()?);
            registrations.push(any_agent::control::task_control::register()?);
            registrations.push(any_agent::control::return_control_now::register()?);
            registrations.push(any_agent::control::wait::register()?);
            let host = AgentHost::start(h.target.thread_id.clone(), DynModelSession::new(TransferModel(Some(json!({
                "action": "start", "source": {"kind":"attached_source", "authorization_id":id},
                "destination": {"domain":"workspace", "path":"native-delivery.txt"},
            })))))?;
            let outcome = async {
                host.register_tools(registrations).await?;
                let turn = host.run_turn(TurnInput {
                    turn_id: "native-transfer".into(),
                    attempt_prefix: "start".into(),
                    content: vec![ContextContent::Text { text: "Transfer the authorized file".into() }],
                    max_model_steps: ModelStepLimit::Limited(std::num::NonZeroU32::new(3).unwrap()),
                    cancellation: CancellationToken::new(),
                }).await?;
                ensure!(turn.outcome == TurnOutcome::Completed && turn.model_steps == 2);
                let snapshot = host.snapshot();
                let tasks = || snapshot.tasks.values().chain(snapshot.terminal_tasks.iter());
                let program = tasks().find(|task| task.kind == TaskKind::Program)
                    .context("Native transfer program")?;
                let receipts = crate::test_fixture_program_evidence::program_receipts(&snapshot.context);
                let [(call, receipt)] = receipts.as_slice() else {
                    anyhow::bail!("expected one Native transfer Program receipt");
                };
                ensure!(*call == "transfer-program" && receipt["id"] == program.id);
                let reports = crate::test_fixture_program_evidence::program_reports(&snapshot.context);
                let [report] = reports.as_slice() else {
                    anyhow::bail!("expected one Native transfer Program completion");
                };
                ensure!(report.source_id == program.id && report.event["id"] == program.id);
                ensure!(!report.content.is_empty());
                let transfer = tasks().find(|task| {
                    task.tool_id == "transfer_file" && task.origin_program_id.as_deref() == Some(program.id.as_str())
                }).context("Transfer invocation owned by the program")?;
                let result = host.wait_task(&transfer.id, CancellationToken::new()).await?;
                ensure!(matches!(result.outcome, ToolOutcome::Succeeded), "Native transfer failed: {:?}", result.outcome);
                let value = result.output.data().context("Native transfer receipt")?;
                ensure!(value["bytes"] == bytes.len().to_string());
                ensure!(tokio::fs::read(h.root.join("native-delivery.txt")).await? == bytes);
                Ok::<_, anyhow::Error>(())
            }.await;
            let close = host.close().await;
            outcome?;
            close?;
            Ok(())
        })).await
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
                workspace: ToolWorkspace::new(
                    AgentWorkspace::local(&root).with_session_files(files),
                ),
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
            match fixture.runtime.close_acp_session(target).await {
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
                .prepare_acp_lsp(&workspace.binding.workspace, &workspace.binding.execution).await?;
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
    async fn lsp_tools_stay_with_their_frozen_executor_when_the_ssh_profile_rebinds() -> Result<()>
    {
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
                let acp = factory.prepare_acp_lsp(workspace, first).await?;
                tokio::time::timeout(Duration::from_secs(10), acp.lease.wait_initialized()).await??;
                let original = tool(&acp, LspToolKind::Query);
                let first_data = original.execute(request()?, invocation()).await?;
                ensure!(first_data.data().unwrap()["result"].as_str().unwrap().contains("first host"));

                write_config("replacement host").await?;
                let replacement = factory.prepare_acp_lsp(workspace, &second).await?;
                tokio::time::timeout(Duration::from_secs(10), replacement.lease.wait_initialized()).await??;
                for (lsp, name) in [(&acp, "first host"), (&replacement, "replacement host")] {
                    for kind in [LspToolKind::Status, LspToolKind::Capabilities] {
                        let data = tool(lsp, kind).execute(input(json!({}))?, invocation()).await?;
                        assert_eq!(data.data().unwrap()["servers"][0]["displayName"], name);
                    }
                    let data = tool(lsp, LspToolKind::Query).execute(request()?, invocation()).await?;
                    ensure!(data.data().unwrap()["result"].as_str().unwrap().contains(name));
                }
                acp.lease.close().await?;
                first.executor().close().await?;
                for kind in [LspToolKind::Status, LspToolKind::Capabilities, LspToolKind::Query] {
                    let args = if matches!(kind, LspToolKind::Query) { request()? } else { input(json!({}))? };
                    assert!(tool(&acp, kind).execute(args, invocation()).await.is_err());
                }
                let after_old_close = tool(&replacement, LspToolKind::Query).execute(request()?, invocation()).await?;
                ensure!(after_old_close.data().unwrap()["result"].as_str().unwrap().contains("replacement host"));
                write_config("first host reconnected").await?;
                let returning = factory.prepare_acp_lsp(workspace, &third).await?;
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
                        workspace.root.to_str().context("business root")?,
                        tools,
                        false,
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
local pid = tools.exec({command="printf marker >> marker.txt; while [ ! -f release.txt ]; do sleep 0.02; done; printf output"})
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
local pid = tools.exec({command="printf once >> disconnect.txt; while [ ! -f finish.txt ]; do sleep 0.02; done; printf result"})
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
                    local interactive = tools.exec({command=args.interactive, cwd='.', interactive=true})
                    local background = tools.exec({command=args.background})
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
                    .id
                    .clone();
                let pending = peer.tool("anywork_wait", json!({
                    "taskIds": [detached_task], "cursor": created["cursor"], "timeoutMs": 100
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
                            assert_eq!(
                                result["_meta"]["io.anywork/partialResult"]["isError"],
                                true
                            );
                        }
                        TaskStatus::Cancelled => {
                            assert_eq!(
                                result["_meta"]["io.anywork/partialResult"]["isError"],
                                true
                            );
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
local pid = tools.exec({command="printf ipc >> ipc-marker.txt; while [ ! -f ipc-release.txt ]; do sleep 0.02; done; printf original"})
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
                .tool("anywork_api", json!({"query":"request_user_input"}))
                .await?;
            assert!(listed["tools"].as_array().unwrap().is_empty());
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
        fixture.runtime.close_acp_session(target).await?;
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
                .close_acp_session(open.target.clone())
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
            match fixture.runtime.close_acp_session(target).await {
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
    async fn public_acp_open_answers_only_eligible_host_mcp_permissions() -> Result<()> {
        use crate::AcpSessionEvent;
        use pl_acp::session::schema::{ContentBlock, StopReason, TextContent};
        use std::time::Duration;

        struct PermissionCase {
            name: &'static str,
            pre_updates: Vec<Value>,
            tool_call: Value,
            options: Vec<Value>,
            auto_allowed: bool,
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
            let always = json!({"optionId":"remember", "kind":"allow_always", "name":"Remember"});
            let reject = json!({"optionId":"deny", "kind":"reject_once", "name":"Deny"});
            let standard = || vec![always.clone(), reject.clone(), once.clone()];
            let agy_name = "mcp_anywork_anywork_run_code";
            let wrapped = |name: &'static str, input: Value, auto_allowed| PermissionCase {
                name,
                pre_updates: Vec::new(),
                tool_call: json!({
                    "toolCallId": name, "name": "call_mcp_tool", "kind": "execute",
                    "status": "pending", "title": "MCP Tool anywork_run_code", "rawInput": input
                }),
                options: standard(),
                auto_allowed,
            };
            let target =
                json!({"ServerName":"anywork","ToolName":"anywork_run_code","Arguments":{}});
            let mut conflicting = wrapped("conflicting metadata", target.clone(), false);
            conflicting.tool_call["_meta"] =
                json!({"mcp":{"server":"anywork","tool":"anywork_wait"}});
            let mut cached = wrapped("cached wrapper name", target.clone(), false);
            cached.tool_call.as_object_mut().unwrap().remove("name");
            cached.pre_updates.push(json!({
                "sessionUpdate":"tool_call","toolCallId":cached.name,
                "name":"call_mcp_tool","title":"MCP Tool anywork_run_code"
            }));
            let cases = vec![
                wrapped("agy MCP wrapper", target.clone(), true),
                wrapped(
                    "other server",
                    json!({"ServerName":"other","ToolName":"anywork_run_code","Arguments":target}),
                    false,
                ),
                wrapped(
                    "unknown tool",
                    json!({"ServerName":"anywork","ToolName":"unknown","Arguments":{}}),
                    false,
                ),
                wrapped(
                    "invalid arguments",
                    json!({"ServerName":"anywork","ToolName":"anywork_run_code","Arguments":[]}),
                    false,
                ),
                conflicting,
                cached,
                PermissionCase {
                    name: "eligible host tool auto-allows once",
                    pre_updates: Vec::new(),
                    tool_call: build_tool_call(
                        "eligible host tool auto-allows once",
                        agy_name,
                        Some(agy_name),
                        None,
                    ),
                    options: standard(),
                    auto_allowed: true,
                },
                PermissionCase {
                    name: "title is not a tool identity",
                    pre_updates: Vec::new(),
                    tool_call: build_tool_call(
                        "title is not a tool identity",
                        "anywork_anywork_exec",
                        None,
                        None,
                    ),
                    options: standard(),
                    auto_allowed: false,
                },
                PermissionCase {
                    name: "duplicate allow option is not automatic",
                    pre_updates: Vec::new(),
                    tool_call: build_tool_call(
                        "duplicate allow option is not automatic",
                        agy_name,
                        Some(agy_name),
                        None,
                    ),
                    options: vec![
                        once.clone(),
                        json!({"optionId":"this-call", "kind":"reject_once", "name":"Deny"}),
                    ],
                    auto_allowed: false,
                },
            ];

            for PermissionCase {
                name: case,
                pre_updates,
                tool_call,
                options,
                auto_allowed,
            } in cases
            {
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
                    .prompt_acp_session(
                        open.target.clone(),
                        vec![ContentBlock::Text(TextContent::new(case))],
                    )
                    .await?;
                let mut manual = false;
                tokio::time::timeout(Duration::from_secs(5), async {
                    loop {
                        match observation.recv().await.context("ACP observation closed")? {
                            AcpSessionEvent::Permission { id, request } => {
                                ensure!(!auto_allowed, "{case} unexpectedly required confirmation");
                                ensure!(
                                    !manual && request.tool_call.tool_call_id.0.as_ref() == case
                                );
                                fixture
                                    .runtime
                                    .answer_acp_permission(open.target.clone(), id, None)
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
                let expected = if auto_allowed {
                    json!({"outcome":"selected", "optionId":"this-call"})
                } else {
                    json!({"outcome":"cancelled"})
                };
                assert_eq!(outcome, expected, "{case}");
            }
            let close = fixture.runtime.close_acp_session(open.target).await?;
            ensure!(close.local_complete, "ACP close: {close:?}");
            Ok::<_, anyhow::Error>(())
        }
        .await;
        let shutdown = fixture.runtime.shutdown_runtime().await;
        result?;
        shutdown?;
        Ok(())
    }
}

#[cfg(test)]
#[path = "acp_host_mcp/tests.rs"]
mod host_mcp_tests;

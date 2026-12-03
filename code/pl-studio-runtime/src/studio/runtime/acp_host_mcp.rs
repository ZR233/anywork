//! Instance-owned ACP Host MCP transport. Domain authority remains in StudioAgentHost.
mod calls;
mod evidence;

use std::collections::BTreeMap;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

use any_agent::{thread::task::TaskStatus, tool::task::ExecutionIdentity};
use anyhow::{Context, Result};
use axum::{Router, body::Body, middleware::Next, response::Response};
use http::{Request, StatusCode, header::AUTHORIZATION};
use pl_acp::session::{AllowOnceForTool, PermissionToolCall, PrepareOpen, schema};
use pl_agent_tool::{ToolData, ToolDefinition, ToolResult};
use pl_studio_mcp::{
    HostCall, HostCallOutcome, HostCallState, HostCatalog, HostContent, HostError, HostInvocation,
    HostMcpService, HostResult, HostTool, HostTools, ipc::IpcServer,
};
use pl_tool::collaboration::control::{AgentCallContext, ControlError};
use rmcp::transport::streamable_http_server::{
    SessionManager, StreamableHttpServerConfig, StreamableHttpService,
    session::local::LocalSessionManager,
};
use serde::Deserialize;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use tokio::task::JoinHandle;
use tokio_util::{
    sync::CancellationToken,
    task::{TaskTracker, task_tracker::TaskTrackerToken},
};

use super::acp_business::{
    AcpInteractionRun, AcpPlanConfirmation, AcpResources, InteractionStatus,
};
use crate::{
    config::ConfigRuntime,
    thread_assembler::{SessionRuntime, StudioAgentHost},
};
use calls::{CallRegistry, Disposition};

const SERVER_NAME: &str = "anywork";
const MCP_NAME_SEPARATORS: [&str; 6] = ["__", "_", ":", "/", ".", "-"];
const SPAWN_AGENT: &str = "anywork_spawn_agent";
const WAIT_AGENT: &str = "anywork_wait_agent";
const CLOSE_AGENT: &str = "anywork_close_agent";

/// Read diagnostic facts from the complete, original task result.
fn command_task_query_evidence(arguments: &Value, reply: &Value) -> Option<Value> {
    let task = reply.get("task")?;
    let task_id = task["taskId"].as_str().filter(|id| !id.is_empty())?;
    let tool_id = task["toolId"].as_str()?;
    if arguments["taskId"] != task_id
        || !matches!(
            tool_id,
            pl_tool::exec::TOOL_EXEC | SPAWN_AGENT | WAIT_AGENT | CLOSE_AGENT
        )
    {
        return None;
    }
    let status = TaskStatus::deserialize(&task["status"]).ok()?;
    let archive_error_present = !reply["archiveError"].is_null();
    let result = reply.get("result").and_then(|page| {
        let content = page["content"].as_str()?;
        let next_cursor = page.get("nextCursor")?;
        if page["format"] != "pl.host.tool-result"
            || page["version"] != 1
            || !(next_cursor.is_null() || next_cursor.is_u64())
        {
            return None;
        }
        Some(json!({
            "format": "pl.host.tool-result",
            "version": 1,
            "nextCursor": next_cursor,
            "totalBytes": page["totalBytes"].as_u64()?,
            "contentBytes": content.len(),
        }))
    });
    let terminal = (|| {
        let facts = result.as_ref()?;
        let page = reply.get("result")?;
        if archive_error_present
            || arguments["resultCursor"] != 0
            || !status.is_terminal()
            || !facts["nextCursor"].is_null()
            || facts["totalBytes"] != facts["contentBytes"]
        {
            return None;
        }
        let original: HostResult = serde_json::from_str(page["content"].as_str()?).ok()?;
        if (status == TaskStatus::Succeeded) == original.is_error {
            return None;
        }
        if tool_id == pl_tool::exec::TOOL_EXEC {
            return command_terminal_evidence(task_id, &original);
        }
        let value = collaboration_evidence(tool_id, &original, None)?;
        Some(json!({"isError": original.is_error, "value": value}))
    })();
    let mut task = json!({"taskId": task_id, "status": status});
    if tool_id != pl_tool::exec::TOOL_EXEC {
        task["toolId"] = json!(tool_id);
    }
    Some(json!({
        "task": task,
        "archiveErrorPresent": archive_error_present,
        "result": result,
        "terminal": terminal,
    }))
}

fn command_terminal_evidence(task_id: &str, original: &HostResult) -> Option<Value> {
    let process = pl_tool::command::ProcessResult::deserialize(original.result.data()?).ok()?;
    if task_id != process.info.pid {
        return None;
    }
    Some(json!({
        "isError": original.is_error,
        "pid": process.info.pid,
        "domain": evidence::domain(&process.info.domain),
        "status": process.info.status,
        "code": process.info.code,
        "signal": process.info.signal,
        "cancelRequested": process.info.cancel_requested,
        "errorCode": process.error.map(|error| error.code),
    }))
}

fn collaboration_evidence(
    tool_id: &str,
    original: &HostResult,
    arguments: Option<&Value>,
) -> Option<Value> {
    if original.is_error {
        return None;
    }
    let data = original.result.data()?;
    match tool_id {
        SPAWN_AGENT => {
            let profile_id = evidence::fixture_child_profile_id(&data["profileId"])?;
            if arguments.is_some_and(|input| input["profileId"] != profile_id) {
                return None;
            }
            Some(json!({
                "agentId": data["agentId"].as_str()?,
                "profileId": profile_id,
                "messageAccepted": data["messageAccepted"].as_bool()?,
                "messageSequence": nullable(&data["messageSequence"], Value::as_u64)?,
            }))
        }
        WAIT_AGENT => {
            let target = data["target"].as_str()?;
            let current = data.get("current")?;
            let reports = data["reports"].as_array()?;
            if target.is_empty()
                || arguments.is_some_and(|input| input["target"] != target)
                || (!current.is_null() && current["id"] != target)
                || (current.is_null() && !reports.is_empty())
            {
                return None;
            }
            let reports = reports
                .iter()
                .map(|report| {
                    if report.get("target").is_some_and(|id| id != target) {
                        return None;
                    }
                    wait_report_evidence(report, &current["lastCompleted"])
                })
                .collect::<Option<Vec<_>>>()?;
            Some(json!({
                "target": target,
                "gap": data["gap"].as_bool()?,
                "timedOut": data["timedOut"].as_bool()?,
                "cursor": nullable(data.get("cursor")?, Value::as_str)?,
                "reports": reports,
                "current": nullable(current, wait_current_evidence)?,
            }))
        }
        CLOSE_AGENT => evidence::close_agent_result(data, arguments),
        _ => None,
    }
}

fn nullable<'a, T>(
    value: &'a Value,
    read: impl FnOnce(&'a Value) -> Option<T>,
) -> Option<Option<T>> {
    if value.is_null() {
        Some(None)
    } else {
        read(value).map(Some)
    }
}

fn wait_run_evidence(run: &Value) -> Option<Value> {
    Some(json!({
        "instance": run["instance"].as_u64()?,
        "sequence": run["sequence"].as_u64()?,
    }))
}

fn wait_current_evidence(current: &Value) -> Option<Value> {
    let host_mcp = nullable(&current["hostMcp"], |host| {
        Some(json!({
            "injected": host["injected"].as_bool()?,
            "observedToolCalls": host["observedToolCalls"].as_u64()?,
        }))
    })?;
    let last_completed = nullable(&current["lastCompleted"], |completed| {
        Some(json!({
            "run": wait_run_evidence(&completed["run"])?,
            "completionSequence": completed["completionSequence"].as_u64()?,
            "succeeded": result_branch(&completed["result"], "ok").is_some(),
        }))
    })?;
    Some(json!({
        "id": current["id"].as_str()?,
        "parentId": nullable(&current["parentId"], Value::as_str)?,
        "backend": pl_protocol::AgentBackendKind::deserialize(&current["backend"]).ok()?,
        "activeRun": nullable(&current["activeRun"], wait_run_evidence)?,
        "hostMcp": host_mcp,
        "lastCompleted": last_completed,
    }))
}

fn result_branch<'a>(result: &'a Value, key: &str) -> Option<&'a Value> {
    let object = result.as_object()?;
    let value = object.get(key)?;
    (object.len() == 1 && value.is_object()).then_some(value)
}

fn wait_report_evidence(report: &Value, current: &Value) -> Option<Value> {
    let summary = report["summary"].as_str();
    let summary_matches = summary.is_some() && summary == current["summary"].as_str();
    // ACP's original report serializes Rust Result. The current member uses lowercase tags.
    let result_matches = [("Ok", "ok"), ("Err", "error")]
        .into_iter()
        .any(|(original, source)| {
            result_branch(&report["result"], original)
                .is_some_and(|value| result_branch(&current["result"], source) == Some(value))
        });
    Some(json!({
        "generation": report["generation"].as_str()?,
        "run": wait_run_evidence(&report["run"])?,
        "completionSequence": report["completionSequence"].as_u64()?,
        "truncated": report["truncated"].as_bool()?,
        "summaryMatchesCurrent": summary_matches,
        "resultMatchesCurrent": result_matches,
        "summaryChildMarkerSha256": summary.and_then(child_marker_digest),
    }))
}

fn child_marker_digest(summary: &str) -> Option<String> {
    const PREFIX: &str = "ACP284LIVEOK";
    const DIGITS: usize = 13;
    const SUFFIX: &str = "B-child";
    const MARKER_LEN: usize = PREFIX.len() + DIGITS + SUFFIX.len();
    let in_token = |ch: char| ch.is_alphanumeric() || matches!(ch, '_' | '-');
    let mut found = None;
    for (start, _) in summary.match_indices(PREFIX) {
        let end = start + MARKER_LEN;
        let Some(marker) = summary.get(start..end) else {
            continue;
        };
        if !marker.ends_with(SUFFIX)
            || !marker.as_bytes()[PREFIX.len()..PREFIX.len() + DIGITS]
                .iter()
                .all(u8::is_ascii_digit)
            || summary[..start].chars().next_back().is_some_and(in_token)
            || summary[end..].chars().next().is_some_and(in_token)
        {
            continue;
        }
        if found.is_some_and(|previous| previous != marker) {
            return None;
        }
        found = Some(marker);
    }
    found.map(|marker| hex::encode(Sha256::digest(marker)))
}

/// All references held by the protocol callback are weak with respect to its owner.
pub(crate) async fn prepare_open(
    owner: &SessionRuntime,
    identity: &crate::AgentThreadIdentity,
    resources: &Arc<AcpResources>,
    config: &ConfigRuntime,
    cwd: &str,
    selection: crate::DelegationSettings,
) -> Result<PrepareOpen> {
    let snapshot = config.read()?;
    let profiles = config.agent_profiles_snapshot()?;
    let host = owner.acp_agent_host(identity, resources, &profiles, selection)?;
    let instructions = if let Some(tools) = resources.workspace_tools.get() {
        workspace_instructions(&snapshot.config.instructions, identity, cwd, tools).await?
    } else {
        instructions(&snapshot.config.instructions, identity, cwd)?
    };
    let caller = identity.agent_id.clone();
    let is_root = identity.parent_agent_id.is_none();
    let resources = Arc::downgrade(resources);
    Ok(Arc::new(move |capabilities| {
        let resources = resources.clone();
        let host = host.clone();
        let caller = caller.clone();
        let mut instructions = instructions.clone();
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
            instructions.push_str(
                "\nUse the `anywork_*` tools for host-managed agent delegation, member queries, \
                 report waiting, interruption and closing. Agent IDs and profile IDs come from \
                 these tools. Receipt acceptance is not completion; use `anywork_wait_agent` \
                 cursors and retain actual report identities.\n\
                 Use `anywork_plan_current`, `anywork_plan_next`, and `anywork_plan_history` to \
                 inspect your own Plan.\n\
                 These host MCP tools do not grant recursive child-agent spawning or override \
                 configured filesystem restrictions.\n",
            );
            resources
                .prepare_host_mcp(host, caller, is_root, frontend, instructions)
                .await
                .map_err(|error| pl_acp::session::Error::Preparation(error.to_string()))
        })
    }))
}

fn instructions(
    config: &crate::config::InstructionsConfig,
    identity: &crate::AgentThreadIdentity,
    cwd: &str,
) -> Result<String> {
    let mut text = instruction_base(config, identity, cwd);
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
    config: &crate::config::InstructionsConfig,
    identity: &crate::AgentThreadIdentity,
    cwd: &str,
) -> String {
    let mut text = format!(
        "You are an agent managed by anywork. ACP host protocol cwd: {cwd}\nAgent: {}\nRole: {}\n\
         Both root and child agents must proactively send concise progress updates as ordinary \
         user-visible ACP messages while working. For a nontrivial task, send an update before \
         the first tool call and at important findings, phase changes, blockers, and before and \
         after long operations. Do not leave ongoing work without an informative update for \
         more than one minute. Each update should use 1-3 natural sentences to explain what is \
         complete, the important result or blocker, and what comes next; avoid repetitive status \
         messages or a tool-by-tool transcript. Hidden thoughts do not replace visible progress. \
         Never reveal hidden reasoning, drafts, or chain of thought. Use normal visible messages, \
         not Native phase tags or invented commentary/final markers. End with a self-contained \
         report of actual outcomes, verification, limitations, and unfinished work. \
         Host tool receipts describe acceptance, not success.\n",
        identity.agent_id,
        if identity.parent_agent_id.is_some() {
            "child"
        } else {
            "root"
        },
    );
    if identity.parent_agent_id.is_none() {
        text.push('\n');
        text.push_str(include_str!("../../agent/prompts/main_role.md"));
    }
    for block in [&config.base_override, &config.developer, &config.user] {
        if !block.trim().is_empty() {
            text.push('\n');
            text.push_str(block);
        }
    }
    text
}

fn append_documents(text: &mut String, documents: pl_tool::workspace::WorkspaceInstructions) {
    for document in documents.documents {
        text.push_str(&format!(
            "\nProject instructions · domain=workspace · {}:\n",
            document.path.display()
        ));
        text.push_str(&document.content);
    }
}

async fn workspace_instructions(
    config: &crate::config::InstructionsConfig,
    identity: &crate::AgentThreadIdentity,
    cwd: &str,
    tools: &super::acp_workspace_tools::WorkspaceTools,
) -> Result<String> {
    let mut text = instruction_base(config, identity, cwd);
    let binding = &tools.binding;
    let environment = &binding.environment;
    let files = binding
        .workspace
        .workspace()
        .session_files()
        .context("missing session files")?;
    text.push_str(&format!(
        "\nACP and its login state run on the Studio host. Host protocol cwd: {cwd}\n\
         Business execution domain: workspace (the only registered domain; host is unavailable).\n\
         Business execution target: {}; OS: {}; arch: {}; shell dialect: {}; shell executable: {}\n\
         Business workspace root: {}\n\
         Execution-side session files, relative to that business root:\n\
         scratch: {}\nartifacts: {}\ncommands: {}\nuploads: {}\nPython environment: {}\n\
         Use the anywork_ workspace tools for business commands, files and enabled Git. \
         These host tools retain the real execution identity, permissions, captures and cleanup owner. \
         Do not infer business paths from host cwd or use local tools for an SSH workspace. \
         When presenting or delivering workspace files, reports, exports, or images to the user, proactively call anywork_show_files in a single batched call so interactive file/image cards appear directly in the timeline without waiting to be asked (do not merely list paths in prose). \
         Use anywork_view_image when you need to inspect an image yourself. \
         Use anywork_exec for directory listing, file reading, and search when enabled. \
         Absent commands grant no execution capability. Accepted executions remain owned by this instance. \
         Use anywork_wait and anywork_get_tool_task to read results, not another prompt's automatic delivery. \
         Tool permissions are not an OS sandbox and cannot disable the external agent's own host tools.\n",
        if binding.remote.is_some() { "SSH" } else { "local" },
        environment.os.as_str(), binding.execution.executor().target_info().arch,
        environment.shell.as_str(), environment.shell_path_display(),
        binding.workspace.root().display(), files.scratch().display(), files.artifacts().display(),
        files.commands().display(), files.uploads().display(), files.python_environment().display(),
    ));
    let documents = pl_tool::workspace_file::load_workspace_instructions(
        &binding.execution.files(),
        config.project_doc_max_bytes,
        &config.project_doc_fallback_filenames,
    )
    .await?;
    append_documents(&mut text, documents);
    if binding.skills.is_some() {
        text.push_str("\nHost skills use anywork_skills_list and anywork_skill_view, including support files. \
            Use anywork_skill_manage only when present. Unprefixed skill tool names in the index or \
            documents refer to these host tools, not the external agent's own skill catalog.\n");
        text.push_str(pl_tool::skill::SKILLS_USAGE_INSTRUCTION);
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
pub(crate) struct HostMcp {
    shutdown: CancellationToken,
    join: Option<JoinHandle<std::io::Result<()>>>,
    sessions: Option<Arc<LocalSessionManager>>,
    ipc: Option<IpcServer>,
    handlers: TaskTracker,
    observed_calls: Arc<AtomicU64>,
    host: Arc<StudioAgentHost>,
    caller: crate::AgentId,
    domain_closed: CancellationToken,
    tools: Arc<BTreeMap<String, HostBinding>>,
    calls: Arc<CallRegistry>,
    protocol_closed: bool,
}

impl HostMcp {
    /// Attach this owner to AcpResources before any fallible setup or await.
    pub(super) fn pending(
        host: StudioAgentHost,
        caller: crate::AgentId,
        domain_closed: CancellationToken,
    ) -> Self {
        Self {
            shutdown: CancellationToken::new(),
            join: None,
            sessions: None,
            ipc: None,
            handlers: TaskTracker::new(),
            observed_calls: Arc::new(AtomicU64::new(0)),
            host: Arc::new(host),
            caller,
            domain_closed,
            tools: Arc::new(BTreeMap::new()),
            calls: Arc::new(CallRegistry::default()),
            protocol_closed: false,
        }
    }

    pub(super) async fn launch(
        &mut self,
        is_root: bool,
        frontend: Option<&std::path::Path>,
        workspace: Option<Arc<super::acp_workspace_tools::WorkspaceTools>>,
        workflow_plan: Option<Arc<super::acp_business::AcpWorkflowPlanOwner>>,
    ) -> Result<schema::McpServer> {
        let tools = Arc::get_mut(&mut self.tools).context("Host MCP tools already published")?;
        let calls = Arc::get_mut(&mut self.calls).context("Host MCP calls already published")?;
        calls.workspace = workspace.clone();
        calls.workflow = workflow_plan.clone();
        let (has_children, _) = self
            .host
            .owner()?
            .child_tool_targets(self.host.identity.thread_id.as_str());
        crate::thread_assembler::host_agent_tools::register(
            self.host.clone(),
            has_children,
            true,
            &mut AgentMcpTools(tools),
        )?;
        let allow_interaction = is_root
            && workspace
                .as_deref()
                .is_none_or(super::acp_workspace_tools::WorkspaceTools::ask_user_enabled);
        if let Some(workspace) = workspace {
            workspace.bind(tools).await?;
        }
        if let Some(wp) = workflow_plan {
            attach_workflow_and_plan_tools(tools, wp, is_root, allow_interaction)?;
        }
        calls::attach_management(tools)?;
        let handler = Handler {
            host: self.host.clone(),
            caller: self.caller.clone(),
            tools: self.tools.clone(),
            calls: self.calls.clone(),
            domain_closed: self.domain_closed.clone(),
            observed_calls: self.observed_calls.clone(),
            _lifetime: self.handlers.token(),
        };
        if let Some(command) = frontend {
            use pl_studio_mcp::{IPC_CAPABILITY_ENV, IPC_ENDPOINT_ENV, STDIO_ARG};
            self.ipc = Some(IpcServer::bind(handler, self.shutdown.clone()).await?);
            let ipc = self.ipc.as_ref().expect("attached IPC owner");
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
        server_config.cancellation_token = self.shutdown.clone();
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
        let stopped = self.shutdown.clone();
        self.join = Some(tokio::spawn(async move {
            axum::serve(listener, app)
                .with_graceful_shutdown(stopped.cancelled_owned())
                .await
        }));
        self.sessions = Some(sessions);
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
        let calls = Arc::downgrade(&self.calls);
        let closed = self.domain_closed.clone();
        move |task_id| {
            !closed.is_cancelled()
                && calls
                    .upgrade()
                    .is_some_and(|calls| calls.has_ordinary_origin(task_id))
        }
    }

    pub(super) fn append_tool_instructions(&self, instructions: &mut String) {
        instructions.push_str(
            "\nA host tool may return a taskId before its result is ready. Use \
             `anywork_get_tool_task` to read that invocation. If a response is lost before \
             you learn the ID, use `anywork_list_tool_tasks` with the tool name and scope to find \
             candidates. Each ordinary invocation has its own ID, even with identical input. \
             Query candidates before deciding whether another invocation is needed. If a wait \
             call returns its own taskId, query that ID as well. If a reopened session reports \
             that an earlier result cannot be recovered, treat its outcome as unknown. \
             Ordinary task completion does not start a new turn.\n",
        );
        if self.tools.contains_key("anywork_request_user_input") {
            instructions.push_str(
                "\nCall `anywork_request_user_input` for questions requiring the user's answer. \
                 Submit a Plan with `anywork_plan_transition`: set `targetState` to \
                 `awaitingConfirmation` and send Markdown `content` and the current \
                 `expectedRevision`. Submit each interaction once, on its own. A pending \
                 receipt means Studio is showing the card. End this turn and wait for Studio \
                 to notify this session when the user responds. On notification, read \
                 `anywork_interaction_status` with the interaction ID. If submission timed out \
                 before you received an ID, call `anywork_interaction_status` without an ID \
                 before submitting again. Use the recorded answer or revision feedback. \
                 Continue work that requires Plan approval only after `anywork_plan_current` \
                 shows the submitted version approved.\n",
            );
        }
        if !self.tools.contains_key("anywork_spawn_agent") {
            return;
        }
        instructions.push_str(
            "\nBefore dispatch, call `anywork_list_agent_profiles` for the enabled Profile IDs \
             and their backends. Use the exact ID as `profileId` in `anywork_spawn_agent`. \
             Provide a short `taskSummary` (1–80 characters) and a `message` stating the goal \
             and constraints; detailed context may be in a file whose purpose and version are \
             clear and that the recipient can access. \
             For an ACP Profile, set options through `acpConfig` only when needed. \
             A fixed Native Profile uses its configured route without `modelSelection`.\n",
        );
        if self.tools.contains_key("anywork_list_delegation_models") {
            instructions.push_str(
                "For automatic Native dispatch, list eligible routes with \
                 `anywork_list_delegation_models`, then compare suitable routes with \
                 `anywork_get_delegation_models` before spawning. Use the selected route's \
                 exact `accountId`, `modelId` and a supported `effort` in `modelSelection`. \
                 For these host operations, use the `anywork_` tool names, including when \
                 the delegation skill shows their unprefixed Native names.\n",
            );
            if let Some(preference) =
                crate::studio::delegation::preference_prompt(self.host.delegation())
            {
                instructions.push_str(preference);
            }
        }
    }

    pub(super) fn protocol_closed(&self) -> bool {
        self.protocol_closed
    }

    pub(super) async fn join_calls(&self) {
        self.calls.join().await;
    }

    /// The owning resources call this only after accepted business tasks have joined.
    pub(super) async fn close_tools(&self) -> Result<()> {
        self.join_calls().await;
        let mut failure = None;
        for binding in self.tools.values() {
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

    /// Join the selected transport and original handler lifetimes in place.
    pub(crate) async fn close(&mut self) -> Result<()> {
        self.calls.stop();
        self.shutdown.cancel();
        let mut failure = None;
        if let Some(sessions) = self.sessions.as_ref() {
            let ids = sessions
                .sessions
                .read()
                .await
                .keys()
                .cloned()
                .collect::<Vec<_>>();
            for id in ids {
                if let Err(error) = sessions.close_session(&id).await {
                    failure.get_or_insert_with(|| anyhow::anyhow!(error));
                }
            }
        }
        if let Some(ipc) = self.ipc.as_mut() {
            match ipc.close().await {
                Ok(()) => self.ipc = None,
                Err(error) => {
                    failure.get_or_insert_with(|| anyhow::anyhow!(error));
                }
            }
        }
        if let Some(join) = self.join.as_mut() {
            let result = join
                .await
                .context("Host MCP HTTP task failed")
                .and_then(|result| result.map_err(anyhow::Error::from));
            self.join = None;
            if let Err(error) = result {
                failure.get_or_insert(error);
            }
        }
        self.handlers.close();
        self.handlers.wait().await;
        self.protocol_closed = failure.is_none();
        failure.map_or(Ok(()), Err)
    }
}

impl Drop for HostMcp {
    fn drop(&mut self) {
        self.calls.stop();
        self.shutdown.cancel();
    }
}

#[derive(Clone)]
struct Handler {
    host: Arc<StudioAgentHost>,
    caller: crate::AgentId,
    tools: Arc<BTreeMap<String, HostBinding>>,
    calls: Arc<CallRegistry>,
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
    Workspace(HostCallOutcome),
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
type CloseInvocation = dyn Fn() -> futures::future::BoxFuture<'static, Result<(), any_agent::tool::opaque::ToolError>>
    + Send
    + Sync;
pub(super) type HostHandle<C, O = any_agent::tool::ToolOutput> = pl_agent_tool::ToolHandle<
    any_agent::context::OpaquePayload,
    C,
    O,
    any_agent::tool::opaque::ToolError,
>;

/// Declaration, input codec and the original instance are admitted together.
pub(super) struct HostBinding {
    declaration: HostTool,
    projection: pl_studio_mcp::ToolProjection,
    disposition: Disposition,
    invoke: Arc<DomainInvocation>,
    close: Box<CloseInvocation>,
    closed: tokio::sync::Mutex<bool>,
}

impl HostBinding {
    async fn close(&self) -> Result<(), any_agent::tool::opaque::ToolError> {
        let mut closed = self.closed.lock().await;
        if !*closed {
            (self.close)().await?;
            *closed = true;
        }
        Ok(())
    }
}

pub(super) fn prepare_binding(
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

pub(super) fn attach_binding<C, O, T, F>(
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
        Disposition::Owned,
    );
}

pub(super) fn attach_workspace<C, O, T, F>(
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
        ) -> futures::future::BoxFuture<'static, Result<HostCallOutcome, ControlError>>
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
            Box::pin(async move { invoked.await.map(BindingReply::Workspace) })
        },
        Disposition::Workspace,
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
    let projection = projection.with_pending_output_schema();
    let handle = Arc::new(pl_agent_tool::ToolHandle::new(tool));
    let closing = handle.clone();
    let declaration = projection.declaration().clone();
    let id = declaration.tool_id.clone();
    let binding = HostBinding {
        declaration,
        projection,
        disposition,
        invoke: Arc::new(move |host, input, context, mode| {
            if !matches!(mode, InvocationMode::Call) {
                return Box::pin(async { Err(ControlError::service(HostError::InvalidRequest)) });
            }
            invoke(handle.clone(), host, input, context)
        }),
        close: Box::new(move || {
            let handle = closing.clone();
            Box::pin(async move { handle.close().await })
        }),
        closed: tokio::sync::Mutex::new(false),
    };
    assert!(
        tools.insert(id, binding).is_none(),
        "prepared Host MCP identity changed"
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
    if let Err(error) = &result {
        content.push(HostContent::Text(error.to_string()));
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
        interaction_id: None,
    }
}

#[derive(Debug, thiserror::Error)]
#[error("the host tool observed cancellation")]
struct ObservedCancellation(HostResult);

fn direct_tool_result(
    result: Result<any_agent::tool::ToolOutput, any_agent::tool::opaque::ToolError>,
    cancellation: &CancellationToken,
) -> DomainResult {
    let cancelled = result.as_ref().err().is_some_and(|error| {
        matches!(
            error
                .source
                .downcast_ref::<any_agent::thread::ThreadError>(),
            Some(any_agent::thread::ThreadError::Cancelled)
        ) || (cancellation.is_cancelled()
            && matches!(
                error.source.downcast_ref::<ControlError>(),
                Some(ControlError::Closed)
            ))
    });
    let result = host_result(result);
    if cancelled {
        return Err(ControlError::service(ObservedCancellation(result)));
    }
    Ok(result)
}

fn control_result(error: ControlError) -> HostResult {
    host_result(Err(any_agent::tool::opaque::ToolError::new(error)))
}

struct AgentMcpTools<'a>(&'a mut BTreeMap<String, HostBinding>);

pub(super) fn attach_direct<T>(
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
            let cancellation = context.cancellation.clone();
            direct_tool_result(
                handle.execute(input, context).await.and_then(data_output),
                &cancellation,
            )
        })
    });
}

impl crate::thread_assembler::host_agent_tools::AgentToolSink for AgentMcpTools<'_> {
    type Context = AgentCallContext;
    type Prepared = pl_studio_mcp::ToolProjection;
    fn prepare(
        &mut self,
        definition: &ToolDefinition,
        _: crate::thread_assembler::host_agent_tools::AgentToolOptions,
    ) -> Result<Self::Prepared> {
        let compact = (definition.name() == "spawn_agent")
            .then(|| compact_spawn_declaration(definition))
            .transpose()?;
        prepare_binding(
            self.0,
            compact.as_ref().unwrap_or(definition),
            pl_studio_mcp::JsonInput::Object,
            true,
        )
    }
    fn attach<T>(&mut self, projection: Self::Prepared, tool: T)
    where
        T: pl_agent_tool::Tool<
                Input = any_agent::context::OpaquePayload,
                Context = AgentCallContext,
                Output = any_agent::tool::ToolOutput,
                Error = any_agent::tool::opaque::ToolError,
            >,
    {
        attach_direct(self.0, projection, tool);
    }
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

fn compact_spawn_declaration(definition: &ToolDefinition) -> Result<ToolDefinition> {
    let mut schema = compact_input_schema(definition)?.to_value();
    let properties = schema["properties"]
        .as_object()
        .context("spawn root properties")?
        .clone();
    let required = schema["required"]
        .as_array()
        .context("spawn root required fields")?
        .clone();
    for branch in schema["oneOf"].as_array_mut().context("spawn branches")? {
        let branch = branch.as_object_mut().context("spawn branch object")?;
        // Root constraints already apply to every branch. Keep branch-specific
        // restrictions, including false schemas for inapplicable fields.
        branch
            .get_mut("properties")
            .and_then(Value::as_object_mut)
            .context("spawn branch properties")?
            .retain(|name, field| properties.get(name) != Some(field));
        let fields = branch
            .get_mut("required")
            .and_then(Value::as_array_mut)
            .context("spawn branch required fields")?;
        fields.retain(|field| !required.contains(field));
        if fields.is_empty() {
            branch.remove("required");
        }
    }
    Ok(ToolDefinition::json(
        definition.name(),
        "Start a child using an enabled Profile and the applicable model route.",
        schema,
    )?)
}

fn compact_workflow_transition_declaration(definition: &ToolDefinition) -> Result<ToolDefinition> {
    let output = definition
        .output_schema()
        .context("workflow transition output schema")?;
    Ok(ToolDefinition::json(
        definition.name(),
        "Complete the current stage and follow an allowed next edge. Use the current run, revision and state from anywork_workflow_current. Call alone.",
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
                let args: TransitionInput = input.decode()?;
                self.owner
                    .workflow_transition(args, op, arg_hash)
                    .await
                    .map_err(ToolError::new)?
            }
            WorkflowOperationKind::Restart => {
                let args: RestartInput = input.decode()?;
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
    use pl_agent_tool::typed::{TypedTool, input_schema_for, output_schema_for};
    use pl_tool_plan::{
        PlanCurrentTool, PlanEmptyArgs, PlanHistoryArgs, PlanHistoryTool, PlanNextTool,
        PlanTransitionTool,
    };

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
            "Submit Markdown with targetState=awaitingConfirmation and content. End the turn after a pending receipt. Read the decision with anywork_interaction_status. Use targetState=drafting to withdraw."
        } else {
            "Record or update this agent's Plan. User confirmation is unavailable in this session."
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
            ToolDefinition::json(
                PlanCurrentTool::<Owner>::NAME,
                PlanCurrentTool::<Owner>::DESCRIPTION,
                input_schema_for::<PlanEmptyArgs>(),
            )?
            .with_output_schema(output_schema_for::<pl_tool_plan::PlanSnapshot>())?,
        ),
        (
            AcpPlanToolKind::Next,
            ToolDefinition::json(
                PlanNextTool::<Owner>::NAME,
                PlanNextTool::<Owner>::DESCRIPTION,
                input_schema_for::<PlanEmptyArgs>(),
            )?
            .with_output_schema(output_schema_for::<pl_tool_plan::PlanNextResponse>())?,
        ),
        (
            AcpPlanToolKind::History,
            ToolDefinition::json(
                PlanHistoryTool::<Owner>::NAME,
                PlanHistoryTool::<Owner>::DESCRIPTION,
                input_schema_for::<PlanHistoryArgs>(),
            )?
            .with_output_schema(output_schema_for::<pl_tool_plan::PlanHistoryResponse>())?,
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
        let declaration = projection.declaration().clone();
        let tool_id = declaration.tool_id.clone();
        let id = tool_id.clone();
        let owner = Arc::clone(&owner);
        let binding = HostBinding {
            declaration,
            projection,
            disposition: match kind {
                AcpPlanToolKind::InteractionStatus => Disposition::InteractionStatus,
                AcpPlanToolKind::AskUser => Disposition::PromptBound { may_interact: true },
                AcpPlanToolKind::Transition { allow_confirmation } => Disposition::PromptBound {
                    may_interact: allow_confirmation,
                },
                _ => Disposition::Owned,
            },
            invoke: Arc::new(move |host, input, context, mode| {
                let owner = Arc::clone(&owner);
                let tool_id = tool_id.clone();
                Box::pin(async move {
                    host.caller(&context)?;
                    let cancellation = context.cancellation.clone();
                    match kind.execute(&owner, tool_id, input, context, mode).await {
                        Ok(reply) => Ok(reply),
                        Err(error) => {
                            direct_tool_result(Err(error), &cancellation).map(BindingReply::Tool)
                        }
                    }
                })
            }),
            close: Box::new(|| Box::pin(async { Ok(()) })),
            closed: tokio::sync::Mutex::new(false),
        };
        assert!(
            tools.insert(id, binding).is_none(),
            "prepared Host MCP identity changed"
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
                        "name": tool.declaration.tool_id,
                        "inputSchema": tool.declaration.input_schema,
                        "outputSchema": tool.declaration.output_schema,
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
            .map(|tool| tool.declaration.clone())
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
        let evidence = tracing::enabled!(
            target: "pl_studio_runtime::acp_host_call_evidence",
            tracing::Level::TRACE
        )
        .then(|| {
            (
                evidence::arguments(&request.tool_id, &arguments, continued),
                context.call_id.clone(),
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
        }?;
        let (evidence_result, pending_task) = match &outcome {
            HostCallOutcome::Direct(result) => (Some(result), None),
            HostCallOutcome::Accepted(call) => match &call.state {
                HostCallState::Complete(result) | HostCallState::AwaitingInteraction(result) => {
                    (Some(result), None)
                }
                HostCallState::Cancelled { partial_result } => (partial_result.as_ref(), None),
                HostCallState::Pending => (None, Some(call.call_id.as_str())),
                HostCallState::Failed(_) => (None, None),
            },
        };
        if let Some((arguments, host_call_id)) = evidence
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
            tracing::trace!(
                target: "pl_studio_runtime::acp_host_call_evidence",
                record_json = %serde_json::json!({
                    "kind": "acp_host_call_result",
                    "version": evidence::VERSION,
                    "pid": std::process::id(),
                    "callerAgentId": self.caller.as_str(),
                    "hostCallId": host_call_id,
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
                self.calls.get(&call_id, cancellation).await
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
                self.authorize_query(cancellation).await?;
                self.calls.cancel(&call_id).await.map(|_| ())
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
            cancellation,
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
        let input = binding
            .projection
            .decode(arguments)
            .map_err(|_| HostError::InvalidRequest)?;
        if let Err(error) = self.host.authorize_workspace_call(&context).await {
            return Ok(HostCallOutcome::Direct(control_result(error)));
        }
        let input = projected_input(input);
        if let Some(request_state) = request_state {
            if !matches!(
                binding.disposition,
                Disposition::PromptBound { may_interact: true }
            ) {
                return Err(HostError::InvalidRequest);
            }
            return match (binding.invoke)(
                self.host.clone(),
                input,
                context,
                InvocationMode::Resume(request_state),
            )
            .await
            {
                Ok(BindingReply::Interaction {
                    id,
                    status,
                    receipt,
                    ..
                }) => self.calls.resume_interaction(id, status, receipt),
                Ok(BindingReply::Tool(result)) => Ok(HostCallOutcome::Direct(result)),
                _ => Err(HostError::InvalidRequest),
            };
        }
        match binding.disposition {
            Disposition::Management(calls::Management::Wait) => {
                let run = self
                    .host
                    .acp_host_run()
                    .await
                    .map_err(|_| HostError::Closed)?;
                let identity = ExecutionIdentity::new(context.call_id, tool_id.into());
                let owner = self.calls.clone();
                let cancellation = self.domain_closed.child_token();
                let wait_cancellation = cancellation.clone();
                self.calls
                    .invoke_owned(
                        identity,
                        run,
                        false,
                        context.cancellation,
                        cancellation,
                        async move {
                            match owner
                                .manage(
                                    calls::Management::Wait,
                                    input,
                                    run,
                                    wait_cancellation.clone(),
                                )
                                .await
                            {
                                Ok(result) => Ok(BindingReply::Tool(result)),
                                Err(_) if wait_cancellation.is_cancelled() => {
                                    Err(ControlError::Closed)
                                }
                                Err(error) => {
                                    Err(ControlError::Service(error.into_boxed_dyn_error()))
                                }
                            }
                        },
                    )
                    .await
            }
            Disposition::Management(kind) => {
                let run = if matches!(kind, calls::Management::List) {
                    self.host
                        .acp_host_run()
                        .await
                        .map_err(|_| HostError::Closed)?
                } else {
                    None
                };
                let result = self
                    .calls
                    .manage(kind, input, run, context.cancellation)
                    .await
                    .unwrap_or_else(|error| {
                        control_result(ControlError::Service(error.into_boxed_dyn_error()))
                    });
                Ok(HostCallOutcome::Direct(result))
            }
            Disposition::InteractionStatus => {
                match (binding.invoke)(self.host.clone(), input, context, InvocationMode::Call)
                    .await
                {
                    Ok(BindingReply::Tool(result)) => Ok(HostCallOutcome::Direct(result)),
                    Err(error) => Ok(HostCallOutcome::Direct(control_result(error))),
                    _ => Err(HostError::InvalidRequest),
                }
            }
            disposition => {
                let (run, mode, may_interact) =
                    if let Disposition::PromptBound { may_interact } = disposition {
                        let owner = self.calls.workflow.as_ref().ok_or(HostError::Closed)?;
                        let origin = match owner.capture_interaction_run().await {
                            Ok(origin) => origin,
                            Err(error) => {
                                return Ok(HostCallOutcome::Direct(control_result(
                                    ControlError::Service(error.into_boxed_dyn_error()),
                                )));
                            }
                        };
                        (
                            origin.run_id(),
                            InvocationMode::Prompt(origin),
                            may_interact,
                        )
                    } else {
                        (
                            self.host
                                .acp_host_run()
                                .await
                                .map_err(|_| HostError::Closed)?,
                            InvocationMode::Call,
                            false,
                        )
                    };
                let identity = ExecutionIdentity::new(context.call_id.clone(), tool_id.into());
                if matches!(disposition, Disposition::Workspace) {
                    let _admission = self.calls.register_workspace(
                        identity.task_id.clone(),
                        tool_id.into(),
                        run,
                    );
                    return match (binding.invoke)(self.host.clone(), input, context, mode).await {
                        Ok(BindingReply::Workspace(outcome)) => Ok(outcome),
                        Err(error) => Ok(HostCallOutcome::Direct(control_result(error))),
                        _ => Err(HostError::InvalidRequest),
                    };
                }
                let observer = context.cancellation.clone();
                let cancellation = self.domain_closed.child_token();
                let context = AgentCallContext {
                    cancellation: cancellation.clone(),
                    ..context
                };
                let execute = binding.invoke.clone();
                let host = self.host.clone();
                #[cfg(all(test, target_os = "linux"))]
                let gate =
                    self.calls
                        .interaction_dispatch_gate
                        .get()
                        .and_then(|(gated_run, gate)| {
                            (may_interact && run == Some(*gated_run)).then(|| gate.clone())
                        });
                let operation = async move {
                    #[cfg(all(test, target_os = "linux"))]
                    if let Some(gate) = gate {
                        tokio::select! {
                            _ = gate.cancelled() => {},
                            _ = context.cancellation.cancelled() => return Err(ControlError::Closed),
                        }
                    }
                    execute(host, input, context, mode).await
                };
                self.calls
                    .invoke_owned(
                        identity,
                        run,
                        may_interact,
                        observer,
                        cancellation,
                        operation,
                    )
                    .await
            }
        }
    }
}

#[cfg(all(test, target_os = "linux"))]
mod tests {
    use std::sync::{Arc, Mutex};

    use anyhow::{Context, Result, ensure};
    use pl_acp::session::schema;
    use pl_tool::collaboration::{control::AgentCallContext, thread::AgentControlHost};
    use reqwest::{Client, StatusCode, header};
    use serde_json::{Value, json};
    use tokio_util::sync::CancellationToken;

    use crate::acp_transport_fixture::AcpTransportFixture as Fixture;

    use super::{HostMcp, StudioAgentHost};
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
        async fn start(
            host: StudioAgentHost,
            caller: crate::AgentId,
            domain_closed: CancellationToken,
            is_root: bool,
            frontend: Option<&std::path::Path>,
        ) -> Result<(Self, schema::McpServer)> {
            Self::start_bound(host, caller, domain_closed, is_root, frontend, None).await
        }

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
            let mut service = Self::pending(host, caller, domain_closed);
            match service
                .launch(is_root, frontend, workspace, workflow_plan)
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

    #[derive(Clone, Default)]
    struct EvidenceBuffer(Arc<Mutex<Vec<u8>>>);

    impl<'writer> tracing_subscriber::fmt::MakeWriter<'writer> for EvidenceBuffer {
        type Writer = tracing_subscriber::fmt::writer::MutexGuardWriter<'writer, Vec<u8>>;

        fn make_writer(&'writer self) -> Self::Writer {
            tracing_subscriber::fmt::MakeWriter::make_writer(self.0.as_ref())
        }
    }

    fn capture_evidence(buffer: EvidenceBuffer, filter: &str) -> tracing::subscriber::DefaultGuard {
        let subscriber = tracing_subscriber::fmt()
            .with_env_filter(tracing_subscriber::EnvFilter::new(filter))
            .without_time()
            .with_ansi(false)
            .with_writer(buffer)
            .finish();
        tracing::subscriber::set_default(subscriber)
    }

    fn evidence_records(buffer: &EvidenceBuffer) -> Result<Vec<Value>> {
        let text = String::from_utf8(buffer.0.lock().unwrap().clone())?;
        text.lines()
            .filter(|line| line.contains("pl_studio_runtime::acp_host_call_evidence"))
            .map(|line| {
                let (_, record) = line
                    .split_once("host_mcp_call_result record_json=")
                    .context("complete host call evidence field must be last on one line")?;
                serde_json::from_str(record).context("host call evidence JSON")
            })
            .collect()
    }

    fn check_private_text_absent(buffer: &EvidenceBuffer, sentinels: &[&str]) -> Result<()> {
        let raw = String::from_utf8(buffer.0.lock().unwrap().clone())?;
        ensure!(
            sentinels.iter().all(|sentinel| !raw.contains(sentinel)),
            "private text reached the original tracing output"
        );
        Ok(())
    }

    #[test]
    fn command_query_evidence_reads_the_original_terminal_page_without_logging_its_body()
    -> Result<()> {
        let private_text = "private command output";
        let task_id = "task:process-1";
        let original = pl_studio_mcp::HostResult::json(
            json!({
                "pid": task_id,
                "domain": "workspace",
                "status": "failed",
                "elapsedMs": 10,
                "cancelRequested": true,
                "code": null,
                "signal": null,
                "stdout": private_text,
                "stderr": "",
                "stdoutTruncated": false,
                "stderrTruncated": false,
                "error": {"code": "cancelled", "message": "private failure detail"},
            }),
            true,
        );
        let content = serde_json::to_string(&original)?;
        let arguments = json!({"taskId": task_id, "resultCursor": 0});
        let mut reply = json!({
            "task": {"taskId": task_id, "status": "cancelled", "toolId": "exec"},
            "result": {
                "format": "pl.host.tool-result",
                "version": 1,
                "content": content,
                "totalBytes": content.len(),
                "nextCursor": null,
            },
        });
        let evidence = super::command_task_query_evidence(&arguments, &reply)
            .context("original command evidence")?;
        assert_eq!(
            evidence["terminal"],
            json!({
                "pid": task_id,
                "isError": true,
                "domain": "workspace",
                "status": "failed",
                "code": null,
                "signal": null,
                "cancelRequested": true,
                "errorCode": "cancelled",
            })
        );
        assert_eq!(evidence["archiveErrorPresent"], false);
        assert_eq!(evidence["result"]["contentBytes"], content.len());
        assert!(!evidence.to_string().contains(private_text));
        assert!(!evidence.to_string().contains("private failure detail"));

        reply["result"]["nextCursor"] = json!(content.len());
        let incomplete = super::command_task_query_evidence(&arguments, &reply)
            .context("partial command evidence")?;
        assert!(incomplete["terminal"].is_null());
        Ok(())
    }

    const CHILD_MARKER: &str = "ACP284LIVEOK1700000000000B-child";
    const CHILD_MARKER_DIGEST: &str =
        "30d25d5e8e5c2b802ff28901145c39a4f1d92a75f142fc3059a438eb41a5d3f2";
    const PRIVATE_REPORT: &str = "私密 UNRELATED-TOKEN-PRIVATE";

    fn wait_wire_result(summary: &str) -> Result<Value> {
        use crate::thread_assembler::agent_wait::WaitAgentResult;

        let run = json!({"instance": 7, "sequence": 3});
        let result = json!({"stopReason": "end_turn", "_meta": {"private": PRIVATE_REPORT}});
        Ok(serde_json::to_value(WaitAgentResult {
            target: "child-agent".into(),
            cursor: Some("cursor-original".into()),
            reports: vec![json!({
                "generation": "session-generation",
                "run": run,
                "completionSequence": 6,
                "result": std::result::Result::<_, Value>::Ok(&result),
                "summary": summary,
                "truncated": false,
            })],
            current: json!({
                "id": "child-agent",
                "parentId": "parent-agent",
                "backend": "acp",
                "activeRun": null,
                "hostMcp": {"injected": true, "observedToolCalls": 2},
                "lastCompleted": {
                    "run": run,
                    "completionSequence": 6,
                    "result": {"ok": result},
                    "summary": summary,
                    "truncated": false,
                },
                "deliveryError": PRIVATE_REPORT,
            }),
            timed_out: false,
            gap: false,
        })?)
    }

    fn collaboration_task_reply(tool: &str, original: &super::HostResult) -> Result<Value> {
        use crate::studio::runtime::acp_workspace_tools::task_contract::{
            QueryOutput, TaskStatusView, result_page,
        };

        let status = if original.is_error {
            super::TaskStatus::Failed
        } else {
            super::TaskStatus::Succeeded
        };
        Ok(serde_json::to_value(QueryOutput {
            task: TaskStatusView {
                task_id: "acp-call-original".into(),
                status,
                tool_id: tool.into(),
                cancel_requested: false,
            },
            result: Some(result_page(&serde_json::to_vec(original)?, 0)?),
            transfer_progress: None,
            archive_error: None,
            output_repairs: Vec::new(),
        })?)
    }

    #[test]
    fn collaboration_evidence_projects_direct_and_archived_wire_results() -> Result<()> {
        use pl_tool::collaboration::control::SpawnReceipt;

        const FIXTURE_PROFILE: &str = "agy-live-acceptance-child";
        let spawn = serde_json::to_value(SpawnReceipt {
            agent_id: "child-agent".into(),
            profile_id: FIXTURE_PROFILE.into(),
            model: None,
            delegation: Default::default(),
            workspace: None,
            message_accepted: true,
            message_sequence: None,
        })?;
        assert!(spawn.get("messageSequence").is_none());
        let mut other_spawn = spawn.clone();
        other_spawn["profileId"] = json!(NON_FIXTURE_PROFILE_ID);
        let run = json!({"instance": 7, "sequence": 3});
        let cases = [
            (
                super::SPAWN_AGENT,
                json!({"profileId": FIXTURE_PROFILE}),
                spawn,
                Some(json!({
                    "agentId": "child-agent",
                    "profileId": FIXTURE_PROFILE,
                    "messageAccepted": true,
                    "messageSequence": null,
                })),
            ),
            (
                super::SPAWN_AGENT,
                json!({"profileId": NON_FIXTURE_PROFILE_ID}),
                other_spawn,
                None,
            ),
            (
                super::WAIT_AGENT,
                json!({"target": "child-agent"}),
                wait_wire_result(&format!("{PRIVATE_REPORT}\nCompleted `{CHILD_MARKER}`."))?,
                Some(json!({
                    "target": "child-agent",
                    "gap": false,
                    "timedOut": false,
                    "cursor": "cursor-original",
                    "reports": [{
                        "generation": "session-generation",
                        "run": run,
                        "completionSequence": 6,
                        "truncated": false,
                        "summaryMatchesCurrent": true,
                        "resultMatchesCurrent": true,
                        "summaryChildMarkerSha256": CHILD_MARKER_DIGEST,
                    }],
                    "current": {
                        "id": "child-agent",
                        "parentId": "parent-agent",
                        "backend": "acp",
                        "activeRun": null,
                        "hostMcp": {"injected": true, "observedToolCalls": 2},
                        "lastCompleted": {"run": run, "completionSequence": 6, "succeeded": true},
                    },
                })),
            ),
        ];
        let query = json!({"taskId": "acp-call-original", "resultCursor": 0});
        for (tool, input, wire, expected) in cases {
            let original = super::host_result(Ok(any_agent::tool::ToolOutput::json(wire)));
            let reply = collaboration_task_reply(tool, &original)?;
            let evidence = super::evidence::data(
                "anywork_get_tool_task",
                "caller",
                &query,
                &super::HostResult::json(reply, false),
                false,
            )
            .context("archived collaboration evidence")?;
            let content_bytes = serde_json::to_vec(&original)?.len();
            assert_eq!(
                evidence,
                json!({
                    "task": {"taskId": "acp-call-original", "toolId": tool, "status": "succeeded"},
                    "archiveErrorPresent": false,
                    "result": {
                        "format": "pl.host.tool-result",
                        "version": 1,
                        "nextCursor": null,
                        "totalBytes": content_bytes,
                        "contentBytes": content_bytes,
                    },
                    "terminal": expected.as_ref().map(|value| json!({"isError": false, "value": value})),
                })
            );
            assert_eq!(
                super::evidence::data(tool, "caller", &input, &original, false),
                expected
            );
        }
        Ok(())
    }

    #[test]
    fn close_agent_evidence_projects_original_terminal_page_without_private_fields() -> Result<()> {
        use pl_tool::collaboration::control::{
            AgentCloseOutcome, AgentCloseResult, AgentWorktreeCleanup,
        };

        const CHILD: &str = "thread-abc-1";
        let mut wire = serde_json::to_value(AgentCloseOutcome {
            target: CHILD.into(),
            agents: vec![AgentCloseResult {
                agent_id: CHILD.into(),
                execution_closed: true,
                worktree_cleanup: AgentWorktreeCleanup::Removed {
                    path: PRIVATE_REPORT.into(),
                },
            }],
            error: None,
        })?;
        let expected = json!({
            "target": CHILD,
            "agents": [{"agentId": CHILD, "executionClosed": true}],
            "errorPresent": false,
        });
        let tool = super::CLOSE_AGENT;
        let input = json!({"target": CHILD});
        let query = json!({"taskId": "acp-call-original", "resultCursor": 0});
        let original = super::HostResult::json(wire.clone(), false);
        assert_eq!(
            super::evidence::data(tool, "caller", &input, &original, false),
            Some(expected.clone())
        );
        let wrong_target = json!({"target": "thread-abc-2"});
        assert!(super::evidence::data(tool, "caller", &wrong_target, &original, false).is_none());
        let mut reply = collaboration_task_reply(tool, &original)?;
        let archived = super::command_task_query_evidence(&query, &reply)
            .context("original close archive evidence")?;
        assert_eq!(archived["task"]["toolId"], tool);
        assert_eq!(
            archived["terminal"],
            json!({"isError": false, "value": expected})
        );
        assert!(!archived.to_string().contains(PRIVATE_REPORT));

        reply["result"]["nextCursor"] = json!(1);
        let partial = super::command_task_query_evidence(&query, &reply)
            .context("partial close archive evidence")?;
        assert!(partial["terminal"].is_null());

        wire["error"] =
            json!({"code": "close_incomplete", "message": PRIVATE_REPORT, "retryable": true});
        let failed = super::HostResult::json(wire, true);
        assert!(super::evidence::data(tool, "caller", &input, &failed, false).is_none());
        let failed = collaboration_task_reply(tool, &failed)?;
        let archived = super::command_task_query_evidence(&query, &failed)
            .context("failed close archive metadata")?;
        assert_eq!(archived["task"]["status"], "failed");
        assert!(archived["terminal"].is_null());
        assert!(!archived.to_string().contains(PRIVATE_REPORT));
        Ok(())
    }

    #[test]
    fn collaboration_evidence_rejects_unbound_incomplete_and_error_pages() -> Result<()> {
        let tool = super::WAIT_AGENT;
        let wire = wait_wire_result(PRIVATE_REPORT)?;
        let original = super::HostResult::json(wire.clone(), false);
        let reply = collaboration_task_reply(tool, &original)?;
        let query = json!({"taskId": "acp-call-original", "resultCursor": 0});

        for (path, replacement) in [
            ("/task/status", json!("running")),
            ("/task/status", json!("failed")),
            ("/task/toolId", json!(super::SPAWN_AGENT)),
            ("/result/format", json!(PRIVATE_REPORT)),
            ("/result/version", json!(2)),
            ("/result/totalBytes", json!(1)),
            ("/result/nextCursor", json!(10)),
            ("/result/content", json!(PRIVATE_REPORT)),
        ] {
            let mut malformed = reply.clone();
            *malformed.pointer_mut(path).context(path)? = replacement;
            let evidence = super::command_task_query_evidence(&query, &malformed)
                .with_context(|| format!("metadata at {path}"))?;
            assert!(evidence["terminal"].is_null(), "{path}");
            assert!(!evidence.to_string().contains(PRIVATE_REPORT), "{path}");
        }
        for (path, replacement) in [
            ("/task/taskId", json!("different-task")),
            ("/task/toolId", json!(PRIVATE_REPORT)),
            ("/task/status", json!(PRIVATE_REPORT)),
        ] {
            let mut malformed = reply.clone();
            *malformed.pointer_mut(path).context(path)? = replacement;
            assert!(
                super::command_task_query_evidence(&query, &malformed).is_none(),
                "{path}"
            );
        }
        let mut continuation = query.clone();
        continuation["resultCursor"] = json!(1);
        assert!(
            super::command_task_query_evidence(&continuation, &reply)
                .context("nonzero result cursor metadata")?["terminal"]
                .is_null()
        );
        let mut archive_error = reply.clone();
        archive_error["archiveError"] = json!(PRIVATE_REPORT);
        let evidence = super::command_task_query_evidence(&query, &archive_error)
            .context("archive error metadata")?;
        assert_eq!(evidence["archiveErrorPresent"], true);
        assert!(evidence["terminal"].is_null());
        assert!(!evidence.to_string().contains(PRIVATE_REPORT));

        let oversized =
            super::HostResult::json(wait_wire_result(&PRIVATE_REPORT.repeat(500))?, false);
        let first_page = collaboration_task_reply(tool, &oversized)?;
        assert!(first_page["result"]["nextCursor"].is_u64());
        let evidence = super::command_task_query_evidence(&query, &first_page)
            .context("actual truncated result metadata")?;
        assert!(evidence["terminal"].is_null());
        assert!(!evidence.to_string().contains(PRIVATE_REPORT));

        let failed = super::host_result(Err(any_agent::tool::opaque::ToolError::new(
            std::io::Error::other(PRIVATE_REPORT),
        )
        .with_output(any_agent::tool::ToolOutput::json(wire))));
        let failed_reply = collaboration_task_reply(tool, &failed)?;
        let evidence = super::command_task_query_evidence(&query, &failed_reply)
            .context("failed original result metadata")?;
        assert_eq!(evidence["task"]["status"], "failed");
        assert!(evidence["terminal"].is_null());
        assert!(!evidence.to_string().contains(PRIVATE_REPORT));
        assert!(
            super::evidence::data(
                tool,
                "caller",
                &json!({"target": "child-agent"}),
                &failed,
                false
            )
            .is_none()
        );
        Ok(())
    }

    #[test]
    fn collaboration_evidence_checks_target_exact_matches_and_fixture_marker_boundaries()
    -> Result<()> {
        let tool = super::WAIT_AGENT;
        let input = json!({"target": "child-agent"});
        let summary = format!(
            "{PRIVATE_REPORT} pre{CHILD_MARKER} {CHILD_MARKER}_suffix \
             _{CHILD_MARKER} {CHILD_MARKER}-suffix 界{CHILD_MARKER} \
             ACP284LIVEOK_1700000000000B-child ACP284LIVEOK170000000000B-child \
             ACP284LIVEOK17000000000000B-child"
        );
        let mut wire = wait_wire_result(&summary)?;
        wire["current"]["lastCompleted"]["summary"] = json!(format!("{summary} "));
        wire["current"]["lastCompleted"]["result"]["ok"]["stopReason"] = json!("refusal");
        for missing in [false, true] {
            if missing {
                for key in ["summary", "result"] {
                    wire["reports"][0].as_object_mut().unwrap().remove(key);
                    wire["current"]["lastCompleted"]
                        .as_object_mut()
                        .unwrap()
                        .remove(key);
                }
            }
            let original = super::HostResult::json(wire.clone(), false);
            let evidence = super::evidence::data(tool, "caller", &input, &original, false)
                .context("redacted mismatched current result")?;
            let report = &evidence["reports"][0];
            assert_eq!(report["summaryMatchesCurrent"], false);
            assert_eq!(report["resultMatchesCurrent"], false);
            assert_eq!(report["summaryChildMarkerSha256"], Value::Null);
            assert!(!evidence.to_string().contains(PRIVATE_REPORT));
        }
        for path in ["/current/id", "/reports/0/target", "/target"] {
            let mut invalid = wire.clone();
            if path == "/reports/0/target" {
                invalid["reports"][0]["target"] = json!("different-agent");
            } else {
                *invalid.pointer_mut(path).context(path)? = json!("different-agent");
            }
            let original = super::HostResult::json(invalid, false);
            assert!(
                super::evidence::data(tool, "caller", &input, &original, false).is_none(),
                "{path}"
            );
        }
        for (summary, expected) in [
            (
                format!("{CHILD_MARKER} {CHILD_MARKER}"),
                json!(CHILD_MARKER_DIGEST),
            ),
            (
                format!("{CHILD_MARKER} ACP284LIVEOK1700000000001B-child"),
                Value::Null,
            ),
        ] {
            let wire = wait_wire_result(&summary)?;
            let evidence = super::evidence::data(
                tool,
                "caller",
                &input,
                &super::HostResult::json(wire, false),
                false,
            )
            .context("single marker evidence")?;
            assert_eq!(evidence["reports"][0]["summaryChildMarkerSha256"], expected);
            assert!(!evidence.to_string().contains(CHILD_MARKER));
        }
        Ok(())
    }

    fn check_evidence(
        record: &Value,
        caller: &str,
        tool: &str,
        arguments: &Value,
        value: &Value,
        is_error: bool,
    ) -> Result<()> {
        ensure!(record.as_object().context("evidence object")?.len() == 10);
        ensure!(
            record["kind"] == "acp_host_call_result"
                && record["version"] == super::evidence::VERSION
        );
        ensure!(record["pid"] == std::process::id());
        ensure!(record["callerAgentId"] == caller);
        ensure!(
            record["hostCallId"]
                .as_str()
                .is_some_and(|id| id.starts_with("acp-call-"))
        );
        ensure!(record["toolId"] == tool);
        ensure!(record["arguments"] == *arguments);
        ensure!(record["data"] == *value);
        ensure!(record["content"].is_array());
        ensure!(record["isError"] == is_error);
        Ok(())
    }

    fn completed_ipc_reply(
        outcome: pl_studio_mcp::HostCallOutcome,
    ) -> Result<pl_studio_mcp::HostResult> {
        use pl_studio_mcp::{HostCallOutcome, HostCallState};
        match outcome {
            HostCallOutcome::Accepted(call) => match call.state {
                HostCallState::Complete(result) => Ok(result),
                state => anyhow::bail!("IPC call did not complete: {state:?}"),
            },
            HostCallOutcome::Direct(_) => anyhow::bail!("business call was not admitted"),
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
            Ok(response["result"]["structuredContent"]["result"].clone())
        }

        async fn task_result(&mut self, task: &str) -> Result<Value> {
            Ok(self.task_reply(task).await?["result"]["data"]["value"].clone())
        }

        async fn completed_tool(
            &mut self,
            name: &str,
            arguments: Value,
        ) -> Result<pl_studio_mcp::HostResult> {
            let response = self
                .request("tools/call", json!({"name":name,"arguments":arguments}))
                .await?;
            ensure!(
                response["error"].is_null(),
                "MCP protocol failure: {response}"
            );
            let result = &response["result"];
            if let Some(task) = legacy_pending_task(result) {
                let original = self
                    .task_reply(task)
                    .await
                    .with_context(|| format!("waiting for {name} task {task}"))?;
                Ok(serde_json::from_value(original)?)
            } else {
                let response: rmcp::model::CallToolResult = serde_json::from_value(result.clone())?;
                let data = response
                    .structured_content
                    .as_ref()
                    .and_then(|value| value.get("result"))
                    .cloned()
                    .map_or(
                        pl_agent_tool::ToolData::Absent,
                        pl_agent_tool::ToolData::Value,
                    );
                let content = response
                    .content
                    .into_iter()
                    .map(|item| match item {
                        rmcp::model::ContentBlock::Text(text) => {
                            Ok(pl_studio_mcp::HostContent::Text(text.text))
                        }
                        rmcp::model::ContentBlock::Image(image) => {
                            Ok(pl_studio_mcp::HostContent::Image {
                                data: image.data,
                                mime_type: image.mime_type,
                            })
                        }
                        _ => anyhow::bail!("unexpected host MCP content in test response"),
                    })
                    .collect::<Result<Vec<_>>>()?;
                Ok(pl_studio_mcp::HostResult {
                    result: pl_agent_tool::ToolResult::new(data, content),
                    is_error: response.is_error.unwrap_or(false),
                    interaction_id: None,
                })
            }
        }

        async fn completed_value(&mut self, name: &str, arguments: Value) -> Result<Value> {
            let result = self.completed_tool(name, arguments).await?;
            ensure!(
                !result.is_error,
                "MCP tool {name} failed: {:?}",
                result.result.data()
            );
            result
                .result
                .data()
                .cloned()
                .context("tool supplied no program value")
        }

        async fn task_reply(&mut self, task: &str) -> Result<Value> {
            Ok(serde_json::from_str(&self.task_reply_bytes(task).await?)?)
        }

        async fn task_reply_bytes(&mut self, task: &str) -> Result<String> {
            tokio::time::timeout(Duration::from_secs(30), async {
                loop {
                    let state = self
                        .tool("anywork_get_tool_task", json!({"taskId": task}))
                        .await?;
                    if state["task"]["status"] != "running" {
                        break Ok::<_, anyhow::Error>(());
                    }
                    tokio::time::sleep(Duration::from_millis(20)).await;
                }
            })
            .await??;
            let mut content = String::new();
            let mut cursor = 0;
            loop {
                let result = self
                    .tool(
                        "anywork_get_tool_task",
                        json!({"taskId":task,"resultCursor":cursor}),
                    )
                    .await?;
                content.push_str(
                    result["result"]["content"]
                        .as_str()
                        .context("task result content")?,
                );
                match result["result"]["nextCursor"].as_u64() {
                    Some(next) => cursor = next,
                    None => break,
                }
            }
            Ok(content)
        }

        async fn cancel_request(&self, request_id: u64) -> Result<()> {
            let response = self
                .post(
                    json!({
                        "jsonrpc": "2.0",
                        "method": "notifications/cancelled",
                        "params": {"requestId": request_id}
                    }),
                    Some(&self.bearer),
                )
                .await?;
            ensure!(
                response.status().is_success(),
                "MCP cancellation notification failed with HTTP status {}",
                response.status()
            );
            Ok(())
        }
    }

    fn legacy_pending_task(result: &Value) -> Option<&str> {
        let task = result["_meta"]["io.anywork/taskId"].as_str()?;
        let receipt = result["structuredContent"]["result"].as_object()?;
        (!task.is_empty()
            && result["isError"] != true
            && receipt.len() == 3
            && receipt.get("taskId").and_then(Value::as_str) == Some(task)
            && receipt.get("status").and_then(Value::as_str) == Some("running")
            && receipt.get("message").is_some_and(Value::is_string))
        .then_some(task)
    }

    const PRIVATE_PROFILE_DESCRIPTION: &str = "SYNTHETIC-PRIVATE-PROFILE-DESCRIPTION";
    const NON_FIXTURE_PROFILE_ID: &str = "acp-child";

    fn save_acp_child_profile(fixture: &Fixture) -> Result<()> {
        fixture.runtime.save_user_agent_profile(
            "save-http-acp-child".into(),
            None,
            NON_FIXTURE_PROFILE_ID,
            &crate::config::UserAgentProfile {
                enabled: true,
                display_name: "ACP child".into(),
                description: PRIVATE_PROFILE_DESCRIPTION.into(),
                when_to_use: "External coding task".into(),
                binding: crate::AgentBinding::Acp(crate::AcpAgentConfig {
                    account_id: "business-peer".into(),
                }),
                workspace_mode: crate::AgentWorkspaceMode::Directory,
            },
        )?;
        Ok(())
    }

    struct SshWorkspaceMcp<'a> {
        fixture: &'a Fixture,
        root: PathBuf,
        target: crate::AcpSessionTarget,
        host: StudioAgentHost,
        caller: crate::AgentId,
        cancellation: CancellationToken,
        executor: pl_remote_helper::Executor,
        binding: PreparedAcpWorkspace,
        config: crate::config::StudioConfig,
        services: &'a mut Vec<(HostMcp, Arc<WorkspaceTools>)>,
    }

    impl SshWorkspaceMcp<'_> {
        fn transfer_binding(
            &self,
            pause: Option<Arc<crate::studio::transfer::TestPause>>,
        ) -> Result<PreparedAcpWorkspace> {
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
                    executor: Arc::new(tokio::sync::RwLock::new(self.executor.clone())),
                    host_root: self
                        .fixture
                        .runtime
                        .store
                        .paths()
                        .home()
                        .join("transfer-host"),
                    pause,
                    drop_checkpoint_ack: None,
                    cancel_after_bind: None,
                },
            });
            Ok(binding)
        }

        async fn authorize_transfer_source(&self, path: &std::path::Path) -> Result<String> {
            use crate::studio::store::attachment::authority::FileVersion;
            self.fixture
                .runtime
                .commit_acp_draft(self.target.clone(), "Transfer test")
                .await?;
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

        async fn start(
            &mut self,
            config: &crate::config::StudioConfig,
            binding: PreparedAcpWorkspace,
        ) -> Result<HttpMcp> {
            self.start_with_timeout(config, binding, Duration::from_millis(250))
                .await
        }

        async fn start_with_timeout(
            &mut self,
            config: &crate::config::StudioConfig,
            binding: PreparedAcpWorkspace,
            timeout: Duration,
        ) -> Result<HttpMcp> {
            let tools = WorkspaceTools::new_with_handoff_timeout(
                self.target.thread_id.clone(),
                binding,
                config,
                timeout,
            );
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
            self.start(&self.config.clone(), self.binding.clone()).await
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
                assert_eq!(tools, ["discover_tools", "run_code", "task"]);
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
            let binding = h.transfer_binding(None)?.transfer.context("Native transfer binding")?;
            let mut registrations = Vec::new();
            crate::studio::thread_factory::bind_native_transfer(
                &mut registrations, binding, any_agent::tool::opaque::ToolAuthorization::unique(),
            )?;
            registrations.push(pl_tool::lua::LuaTool::new().registration()?);
            registrations.push(any_agent::control::discover_tools::register()?);
            registrations.push(any_agent::control::task_control::register()?);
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

    #[tokio::test]
    async fn an_independent_mcp_owner_cannot_use_foreign_transfer_authorizations_or_ids()
    -> Result<()> {
        with_ssh_workspace(|h| Box::pin(async move {
            let source = h.fixture.home.path().join("owned.txt");
            tokio::fs::write(&source, b"first owner's file").await?;
            let authorization = h.authorize_transfer_source(&source).await?;
            let config = h.config.clone();
            let binding = h.transfer_binding(None)?;
            let mut first = h.start(&config, binding).await?;
            let args = json!({"action":"start", "source":{"kind":"attached_source","authorization_id":authorization},
                "destination":{"domain":"workspace","path":"owned.txt"}});
            let completed = first.completed_value("anywork_transfer_file", args.clone()).await?;
            let id = completed["transfer_id"].as_str().context("transfer ID")?.to_owned();
            with_ssh_workspace(move |other| Box::pin(async move {
                other.fixture.runtime.commit_acp_draft(other.target.clone(), "Independent owner").await?;
                let config = other.config.clone();
                let binding = other.transfer_binding(None)?;
                let mut foreign = other.start(&config, binding).await?;
                for request in [args, json!({"action":"resume","transfer_id":id})] {
                    ensure!(foreign.completed_tool("anywork_transfer_file", request).await?.is_error);
                }
                ensure!(!other.root.join("owned.txt").exists());
                Ok(())
            })).await
        })).await
    }

    #[tokio::test]
    async fn ssh_workspace_mcp_transfer_uses_authority_and_both_default_upload_paths() -> Result<()>
    {
        use sha2::{Digest, Sha256};
        with_ssh_workspace(|h| Box::pin(async move {
            let source = h.fixture.home.path().join("authorized.txt");
            let bytes = b"verified cross-domain payload";
            tokio::fs::write(&source, bytes).await?;
            let id = h.authorize_transfer_source(&source).await?;
            let binding = h.transfer_binding(None)?;
            let config = h.config.clone();
            let mut peer = h.start(&config, binding.clone()).await?;
            let incoming = json!({"action":"start",
                "source":{"kind":"attached_source","authorization_id":id},
                "destination":{"domain":"workspace"}});
            let uploaded = peer.completed_value("anywork_transfer_file", incoming.clone()).await?;
            let path = h.root.join(SessionFiles::new(&h.target.thread_id).uploads()).join("authorized.txt");
            ensure!(uploaded["destination"] == path.to_str().context("uploaded path")?);
            ensure!(uploaded["sha256"] == hex::encode(Sha256::digest(bytes)));
            ensure!(uploaded["bytes"] == bytes.len().to_string());
            ensure!(tokio::fs::read(&path).await? == bytes);
            let downloaded = peer.completed_value("anywork_transfer_file", json!({
                "action":"start","source":{"kind":"session_path","domain":"workspace","path":path},
                "destination":{"domain":"host"}
            })).await?;
            let host = h.fixture.runtime.store.paths().home().join("transfer-host/temp/uploads/authorized.txt");
            ensure!(downloaded["destination"] == host.to_str().context("host path")?);
            ensure!(downloaded["sha256"] == uploaded["sha256"]);
            ensure!(tokio::fs::read(&host).await? == bytes);
            let alias = h.root.join("file-alias");
            tokio::fs::hard_link(&source, &alias).await?;
            for rejected in [
                json!({"action":"start","source":{"kind":"session_path","domain":"host","path":source},
                    "destination":{"domain":"workspace","path":"unauthorized"}}),
                json!({"action":"start","source":{"kind":"session_path","domain":"workspace","path":path},
                    "destination":{"domain":"host","path":source},"collision":"replace_atomic"}),
                json!({"action":"start","source":incoming["source"],
                    "destination":{"domain":"workspace","path":alias},"collision":"replace_atomic"}),
                json!({"action":"start","source":incoming["source"],
                    "destination":{"domain":"workspace","path":".anywork/sessions/another-thread/temp/injected"}}),
            ] {
                ensure!(peer.completed_tool("anywork_transfer_file", rejected).await?.is_error);
            }
            ensure!(tokio::fs::read(&source).await? == bytes);
            ensure!(!h.root.join("unauthorized").try_exists()?);
                for workspace in [
                    AgentWorkspace::confined(
                        &h.root,
                        pl_tool::workspace::WorkspaceMutability::ReadOnly,
                    ),
                    AgentWorkspace::local(&h.root).with_writable_paths(Some(Vec::new())),
                ] {
                    let mut restricted = binding.clone();
                    let workspace = ToolWorkspace::new(
                        workspace.with_session_files(SessionFiles::new(&h.target.thread_id)),
                    );
                    restricted.workspace = workspace.clone();
                    restricted.transfer.as_mut().context("transfer binding")?.workspace = workspace;
                    let mut restricted = h.start(&config, restricted).await?;
                    let denied = restricted.completed_tool("anywork_transfer_file", json!({
                        "action":"start","source":incoming["source"],
                        "destination":{"domain":"workspace","path":"business-write"}
                    })).await?;
                    ensure!(denied.is_error, "restricted Workspace accepted a transfer write");
                }
                ensure!(!h.root.join("business-write").try_exists()?);
            Ok(())
        })).await
    }

    #[tokio::test]
    async fn ssh_workspace_mcp_transfer_resumes_over_a_new_executor_and_cancels_owned_work()
    -> Result<()> {
        use crate::studio::transfer::{Remote, TestPause, TestPauseAt};
        use pl_remote_helper::fs::transfer::{CHECKPOINT_BYTES, StatusRequest, TransferState};
        use sha2::{Digest, Sha256};
        use std::sync::atomic::{AtomicBool, Ordering};
        with_ssh_workspace(|h| {
            Box::pin(async move {
                let source = h.fixture.home.path().join("large.bin");
                let bytes = vec![0x5a; CHECKPOINT_BYTES as usize + 513];
                tokio::fs::write(&source, &bytes).await?;
                let id = h.authorize_transfer_source(&source).await?;
                let pause = Arc::new(TestPause {
                    at: TestPauseAt::DurableOffset(0),
                    reached: Default::default(),
                    release: Default::default(),
                    used: Default::default(),
                });
                let mut binding = h.transfer_binding(Some(pause.clone()))?;
                let arm = Arc::new(AtomicBool::new(false));
                let (faulty, relay, target) =
                    transfer_relay_connection(TransferRelayFault::DropCheckpointAck(arm.clone()))
                        .await?;
                let transfer_binding = binding.transfer.as_mut().context("transfer binding")?;
                let Remote::Test {
                    executor,
                    drop_checkpoint_ack,
                    ..
                } = &mut transfer_binding.remote
                else {
                    anyhow::bail!("test executor provider missing");
                };
                *executor.write().await = faulty.clone();
                *drop_checkpoint_ack = Some(arm);
                let config = h.config.clone();
                let mut peer = h.start(&config, binding.clone()).await?;
                let incoming = json!({"action":"start",
                "source":{"kind":"attached_source","authorization_id":id},
                "destination":{"domain":"workspace","path":"large.bin"}});
                let pending = peer.tool("anywork_transfer_file", incoming.clone()).await?;
                let task = pending["taskId"]
                    .as_str()
                    .context("handoff transfer task")?;
                ensure!(pending["status"] == "running");
                tokio::time::timeout(Duration::from_secs(30), pause.reached.notified()).await?;
                let progress = peer
                    .tool("anywork_get_tool_task", json!({"taskId":task}))
                    .await?;
                ensure!(
                    progress["task"]["taskId"] == task && progress["task"]["status"] == "running",
                    "transfer progress did not use the original running task: {progress}"
                );
                let transfer = progress["transferProgress"]["transferId"]
                    .as_str()
                    .context("transfer progress ID")?;
                pause.release.notify_one();
                let wait = peer
                    .completed_value("anywork_wait", json!({"taskIds":[task],"timeoutMs":30000}))
                    .await?;
                ensure!(
                    wait["tasks"][0]["taskId"] == task && wait["tasks"][0]["status"] == "failed",
                    "interrupted task: {wait}"
                );
                let terminal = peer
                    .tool(
                        "anywork_get_tool_task",
                        json!({"taskId":task,"resultCursor":0}),
                    )
                    .await?;
                ensure!(
                    terminal["task"]["taskId"] == task
                        && terminal["task"]["status"] == "failed"
                        && terminal.get("transferProgress").is_none()
                        && terminal["result"]["content"].is_string(),
                    "interrupted transfer lost its original paged result: {terminal}"
                );
                ensure!(!h.root.join("large.bin").try_exists()?);
                ensure!(
                    tokio::time::timeout(Duration::from_secs(10), relay).await???,
                    "fixture did not discard the checkpoint response headers"
                );
                tokio::time::timeout(Duration::from_secs(10), target).await???;

                let writer_pause = Arc::new(WriterAcquirePause {
                    transfer_id: transfer.into(),
                    reached: Default::default(),
                    release: Default::default(),
                });
                let (fresh, relay, helper) = transfer_relay_connection(
                    TransferRelayFault::PauseWriterAcquire(writer_pause.clone()),
                )
                .await?;
                ensure!(fresh.id() != faulty.id());
                let transfer_binding = binding.transfer.as_mut().context("transfer binding")?;
                let Remote::Test { executor, .. } = &transfer_binding.remote else {
                    anyhow::bail!("test executor provider missing");
                };
                *executor.write().await = fresh.clone();
                let result = async {
                    let staging = h
                        .root
                        .join(SessionFiles::new(&h.target.thread_id).temp())
                        .join(".anywork-transfer-staging");
                    let locator = pl_remote_helper::fs::transfer::TransferLocator {
                        staging_root: staging.to_str().context("transfer staging")?.into(),
                        transfer_id: transfer.into(),
                    };
                    let interrupted = fresh
                        .fs()
                        .transfer_status(StatusRequest {
                            locator: locator.clone(),
                            acquire_writer: false,
                        })
                        .await?;
                    ensure!(
                        interrupted.durable_offset == CHECKPOINT_BYTES,
                        "the discarded ACK did not cover a durable checkpoint"
                    );
                    let resume_pause = Arc::new(TestPause {
                        at: TestPauseAt::ResumePreparation,
                        reached: Default::default(),
                        release: Default::default(),
                        used: Default::default(),
                    });
                    let cancel_on_bind = Arc::new(AtomicBool::new(false));
                    let mut resume_binding = binding.clone();
                    if let Some(transfer) = &mut resume_binding.transfer
                        && let Remote::Test { pause, cancel_after_bind, .. } = &mut transfer.remote
                    {
                        *pause = Some(resume_pause.clone());
                        *cancel_after_bind = Some(cancel_on_bind.clone());
                    }
                    let mut resume_peer = h.start(&config, resume_binding).await?;
                    let resume = json!({"action":"resume","transfer_id":transfer});
                    let mut writer_epoch = interrupted.writer_epoch;
                    for (stage, reached, release, writer_should_advance, cancel_after_bind) in [
                        ("before request", &resume_pause.reached, &resume_pause.release, false, false),
                        ("request held", &writer_pause.reached, &writer_pause.release, true, false),
                        ("bind completed before forwarding", &resume_pause.reached, &resume_pause.release, true, true),
                    ] {
                        if cancel_after_bind {
                            resume_pause.used.store(false, Ordering::Relaxed);
                            cancel_on_bind.store(true, Ordering::Relaxed);
                        }
                        let pending = resume_peer.tool("anywork_transfer_file", resume.clone()).await?;
                        let task = pending["taskId"].as_str().context("preparation task")?;
                        ensure!(pending["status"] == "running");
                        tokio::time::timeout(Duration::from_secs(15), reached.notified())
                            .await
                            .with_context(|| format!("resume did not pause {stage}"))?;
                        let held = h.executor.fs().transfer_status(StatusRequest {
                            locator: locator.clone(),
                            acquire_writer: false,
                        }).await?;
                        ensure!(
                            held.writer_epoch == writer_epoch
                                && held.durable_offset == CHECKPOINT_BYTES,
                            "{stage}: writer acquisition took effect before release: {held:?}"
                        );
                        if !cancel_after_bind {
                            let cancel = resume_peer
                                .completed_value("anywork_cancel_tool_task", json!({"taskId":task}))
                                .await?;
                            ensure!(
                                cancel["taskId"] == task && cancel["cancellation"] == "requested",
                                "{stage}: cancellation was not registered while paused: {cancel}"
                            );
                        }
                        release.notify_one();
                        let wait = resume_peer
                            .completed_value("anywork_wait", json!({"taskIds":[task],"timeoutMs":30000}))
                            .await?;
                        ensure!(
                            wait["tasks"][0]["taskId"] == task && wait["tasks"][0]["status"] == "cancelled",
                            "{stage}: resume did not cancel: {wait}"
                        );
                        let terminal = resume_peer
                            .tool("anywork_get_tool_task", json!({"taskId":task,"resultCursor":0}))
                            .await?;
                        ensure!(
                            terminal["task"]["taskId"] == task
                                && terminal["task"]["status"] == "cancelled"
                                && terminal["task"]["cancelRequested"] == true
                                && terminal.get("archiveError").is_none(),
                            "{stage}: cancelled resume lost its original archived task: {terminal}"
                        );
                        let retained = fresh
                            .fs()
                            .transfer_status(StatusRequest {
                                locator: locator.clone(),
                                acquire_writer: false,
                            })
                            .await?;
                        ensure!(
                            retained.state == TransferState::InProgress
                                && retained.durable_offset == CHECKPOINT_BYTES,
                            "{stage}: cancelled resume lost the confirmed checkpoint: {retained:?}"
                        );
                        let epoch_matches = if writer_should_advance {
                            retained.writer_epoch > writer_epoch
                        } else {
                            retained.writer_epoch == writer_epoch
                        };
                        ensure!(
                            epoch_matches,
                            "{stage}: unexpected writer epoch after cancellation: {retained:?}"
                        );
                        writer_epoch = retained.writer_epoch;
                        let archived_json = terminal["result"]["content"]
                            .as_str()
                            .context("archived resume result")?;
                        let archived: pl_studio_mcp::HostResult = serde_json::from_str(archived_json)?;
                        ensure!(
                            archived.is_error
                                && archived.result.data() == Some(&json!({"transfer_id":transfer,"status":"resumable"})),
                            "{stage}: cancelled resume lost its recoverable transfer ID: {archived_json}"
                        );
                        ensure!(!h.root.join("large.bin").try_exists()?);
                    }
                    let result = peer
                        .completed_value("anywork_transfer_file", resume)
                        .await?;
                    ensure!(
                        result["transfer_id"] == transfer
                            && result["sha256"] == hex::encode(Sha256::digest(&bytes))
                    );
                    ensure!(tokio::fs::read(h.root.join("large.bin")).await? == bytes);
                    let status = fresh
                        .fs()
                        .transfer_status(StatusRequest {
                            locator,
                            acquire_writer: false,
                        })
                        .await?;
                    ensure!(
                        status.recovery_bytes_read == 0
                            && status.durable_offset == bytes.len() as u64
                    );

                    let transfer = binding.transfer.as_mut().context("transfer binding")?;
                    let cancel_pause = Arc::new(TestPause {
                        at: TestPauseAt::DurableOffset(0),
                        reached: Default::default(),
                        release: Default::default(),
                        used: Default::default(),
                    });
                    if let Remote::Test { pause, .. } = &mut transfer.remote {
                        *pause = Some(cancel_pause.clone());
                    }
                    let mut other = h.start(&config, binding.clone()).await?;
                    let mut input = incoming;
                    input["destination"]["path"] = "cancelled.bin".into();
                    let pending = other.tool("anywork_transfer_file", input.clone()).await?;
                    let task = pending["taskId"]
                        .as_str()
                        .context("cancellable transfer task")?;
                    tokio::time::timeout(Duration::from_secs(30), cancel_pause.reached.notified())
                        .await?;
                    other
                        .tool("anywork_cancel_tool_task", json!({"taskId":task}))
                        .await?;
                    let wait = other
                        .completed_value("anywork_wait", json!({"taskIds":[task],"timeoutMs":30000}))
                        .await?;
                    ensure!(
                        wait["tasks"][0]["status"] == "cancelled",
                        "cancelled task: {wait}"
                    );
                    ensure!(!h.root.join("cancelled.bin").try_exists()?);

                    let owner_pause = Arc::new(TestPause {
                        at: TestPauseAt::DurableOffset(CHECKPOINT_BYTES),
                        reached: Default::default(),
                        release: Default::default(),
                        used: Default::default(),
                    });
                    if let Some(transfer) = &mut binding.transfer
                        && let Remote::Test { pause, .. } = &mut transfer.remote
                    {
                        *pause = Some(owner_pause.clone());
                    }
                    let mut closing = h.start(&config, binding).await?;
                    input["destination"]["path"] = "owner-closing.bin".into();
                    let pending = closing.tool("anywork_transfer_file", input).await?;
                    let task = pending["taskId"]
                        .as_str()
                        .context("owner-closing transfer task")?;
                    tokio::time::timeout(Duration::from_secs(30), owner_pause.reached.notified())
                        .await?;
                    let progress = closing
                        .tool("anywork_get_tool_task", json!({"taskId":task}))
                        .await?;
                    let id = progress["transferProgress"]["transferId"]
                        .as_str()
                        .context("owner-closing transfer ID")?;
                    let (_, owner) = h.services.last().context("closing owner")?;
                    tokio::time::timeout(Duration::from_secs(10), owner.close()).await??;
                    let closed = fresh
                        .fs()
                        .transfer_status(StatusRequest {
                            locator: pl_remote_helper::fs::transfer::TransferLocator {
                                staging_root: staging.to_str().context("staging")?.into(),
                                transfer_id: id.into(),
                            },
                            acquire_writer: false,
                        })
                        .await?;
                    ensure!(
                        closed.state == pl_remote_helper::fs::transfer::TransferState::InProgress
                            && closed.durable_offset == CHECKPOINT_BYTES
                    );
                    ensure!(
                        staging.join(id).join("data.part").is_file()
                            && !h.root.join("owner-closing.bin").exists()
                    );
                    Ok::<_, anyhow::Error>(())
                }
                .await;
                writer_pause.release.notify_one();
                let close = fresh.close().await;
                let relayed = tokio::time::timeout(Duration::from_secs(5), relay).await;
                let served = tokio::time::timeout(Duration::from_secs(5), helper).await;
                result?;
                close?;
                ensure!(!relayed???, "the replacement relay discarded a response");
                served???;
                Ok(())
            })
        })
        .await
    }

    enum TransferRelayFault {
        DropCheckpointAck(Arc<std::sync::atomic::AtomicBool>),
        PauseWriterAcquire(Arc<WriterAcquirePause>),
    }

    struct WriterAcquirePause {
        transfer_id: String,
        reached: tokio::sync::Notify,
        release: tokio::sync::Notify,
    }

    /// Relay real h2 streams while withholding the selected request or response frame.
    async fn transfer_relay_connection(
        fault: TransferRelayFault,
    ) -> Result<(
        pl_remote_helper::Executor,
        tokio::task::JoinHandle<Result<bool>>,
        tokio::task::JoinHandle<Result<(), pl_remote_helper::ServerError>>,
    )> {
        use std::sync::atomic::{AtomicU32, Ordering};
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let (author, front) = tokio::io::duplex(64 * 1024);
        let (back, helper) = tokio::io::duplex(64 * 1024);
        let target = tokio::spawn(pl_remote_helper::serve_connection(helper));
        let relay = tokio::spawn(async move {
            let (mut from_author, to_author) = tokio::io::split(front);
            let (from_target, mut to_target) = tokio::io::split(back);
            let mut preface = [0; 24];
            from_author.read_exact(&mut preface).await?;
            to_target.write_all(&preface).await?;
            let stream = AtomicU32::new(0);
            let (drop_ack, pause_writer) = match &fault {
                TransferRelayFault::DropCheckpointAck(arm) => (Some(arm), None),
                TransferRelayFault::PauseWriterAcquire(pause) => (None, Some(pause.as_ref())),
            };
            let outgoing = forward_h2_frames(
                from_author,
                to_target,
                |ty, id| {
                    if ty == 1 && drop_ack.is_some_and(|arm| arm.swap(false, Ordering::AcqRel)) {
                        stream.store(id, Ordering::Release);
                    }
                    false
                },
                pause_writer,
            );
            let incoming = forward_h2_frames(
                from_target,
                to_author,
                |ty, id| ty == 1 && id != 0 && id == stream.load(Ordering::Acquire),
                None,
            );
            tokio::select! { result = outgoing => result, result = incoming => result }
        });
        Ok((
            pl_remote_helper::Executor::remote(author).await?,
            relay,
            target,
        ))
    }

    async fn forward_h2_frames(
        mut from: impl tokio::io::AsyncRead + Unpin,
        mut to: impl tokio::io::AsyncWrite + Unpin,
        discard: impl Fn(u8, u32) -> bool,
        mut pause_writer: Option<&WriterAcquirePause>,
    ) -> Result<bool> {
        use pl_remote_helper::fs::transfer::StatusRequest;
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let mut header = [0u8; 9];
        let mut payload = Vec::new();
        loop {
            match from.read_exact(&mut header).await {
                Ok(_) => (),
                Err(error) if error.kind() == std::io::ErrorKind::UnexpectedEof => {
                    return Ok(false);
                }
                Err(error) => return Err(error.into()),
            }
            let stream_id = u32::from_be_bytes(header[5..].try_into()?) & 0x7fff_ffff;
            if discard(header[3], stream_id) {
                return Ok(true);
            }
            let len = u32::from_be_bytes([0, header[0], header[1], header[2]]) as usize;
            payload.resize(len, 0);
            from.read_exact(&mut payload).await?;
            // The control request fits in a single DATA frame. The helper dispatches
            // only after receiving its body, which the relay still owns here.
            if header[3] == 0
                && let Some(pause) = pause_writer
                && serde_json::from_slice::<StatusRequest>(&payload).is_ok_and(|request| {
                    request.acquire_writer && request.locator.transfer_id == pause.transfer_id
                })
            {
                pause_writer = None;
                pause.reached.notify_one();
                pause.release.notified().await;
            }
            to.write_all(&header).await?;
            to.write_all(&payload).await?;
        }
    }

    #[tokio::test]
    async fn transfer_rechecks_destination_file_identity_before_replace() -> Result<()> {
        use crate::studio::transfer::{TestPause, TestPauseAt};
        with_ssh_workspace(|h| {
            Box::pin(async move {
                let source = h.fixture.home.path().join("immutable.txt");
                let bytes = b"source must survive";
                tokio::fs::write(&source, bytes).await?;
                let id = h.authorize_transfer_source(&source).await?;
                let alias = h.root.join("replacement.txt");
                tokio::fs::write(&alias, b"previous target").await?;
                let pause = Arc::new(TestPause {
                    at: TestPauseAt::DurableOffset(bytes.len() as u64),
                    reached: Default::default(),
                    release: Default::default(),
                    used: Default::default(),
                });
                let config = h.config.clone();
                let binding = h.transfer_binding(Some(pause.clone()))?;
                let mut peer = h.start(&config, binding).await?;
                let receipt = peer.tool("anywork_transfer_file", json!({
                "action":"start", "source":{"kind":"attached_source","authorization_id":id},
                "destination":{"domain":"workspace","path":"replacement.txt"},
                "collision":"replace_atomic",
            })).await?;
                let task = receipt["taskId"].as_str().context("prepublication task")?;
                tokio::time::timeout(Duration::from_secs(15), pause.reached.notified()).await?;
                tokio::fs::remove_file(&alias).await?;
                tokio::fs::hard_link(&source, &alias).await?;
                pause.release.notify_one();
                let wait = peer
                    .completed_value("anywork_wait", json!({"taskIds":[task],"timeoutMs":30000}))
                    .await?;
                ensure!(
                    wait["tasks"][0]["status"] == "failed",
                    "prepublication alias check: {wait}"
                );
                use std::os::unix::fs::MetadataExt;
                ensure!(
                    tokio::fs::metadata(&alias).await?.ino()
                        == tokio::fs::metadata(&source).await?.ino()
                );
                ensure!(tokio::fs::read(source).await? == bytes);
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
                .sessions
                .get(&crate::SessionId::new(open.target.session_id.clone())?)
                .context("session owner")?;
            let resources = owner
                .resident_acp(&open.target.thread_id)?
                .context("ACP resources")?;
            let identity = fixture
                .runtime
                .agent_facility
                .product_events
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
            let binding = PreparedAcpWorkspace {
                workspace: ToolWorkspace::new(
                    AgentWorkspace::local(&root).with_session_files(files),
                ),
                execution: execution.clone(),
                environment: ExecutionEnvironment::for_ssh(
                    ExecutionOs::Linux,
                    ShellDialect::Bash,
                    "/bin/bash",
                ),
                skills: None,
                lsp: None,
                remote: Some(SshWorkspaceBinding {
                    profile: Arc::new(SshServerProfile {
                        alias: "in-process-helper".into(),
                        host_name: "fixture".into(),
                        port: 22,
                        username: "fixture".into(),
                        identity_file: None,
                    }),
                    execution: execution.clone(),
                    execution_environment: ExecutionEnvironment::for_ssh(
                        ExecutionOs::Linux,
                        ShellDialect::Bash,
                        "/bin/bash",
                    ),
                }),
                store: crate::resource_store::FileResourceStore::new(
                    fixture
                        .runtime
                        .store
                        .session_resources_dir_for(&fixture.workspace.id, &open.target.thread_id)?,
                ),
                host_scratch: fixture
                    .runtime
                    .store
                    .session_scratch_dir_for(&fixture.workspace.id, &open.target.thread_id)?,
                transfer: None,
                studio_store: Some(fixture.runtime.store.clone()),
            };
            let mut workspace = SshWorkspaceMcp {
                fixture: &fixture,
                root,
                target: open.target,
                host,
                caller: identity.agent_id,
                cancellation: resources.cancellation.clone(),
                executor: executor.clone(),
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
            if let Err(error) = tools.close().await {
                cleanup = cleanup.and(Err(error));
            }
            if let Err(error) = service.close().await {
                cleanup = cleanup.and(Err(error));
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
    async fn ssh_workspace_mcp_reads_typed_content_without_exec() -> Result<()> {
        use base64::{Engine as _, engine::general_purpose::STANDARD};
        use pl_studio_mcp::HostContent;

        with_ssh_workspace(|h| {
            Box::pin(async move {
                let mut config = h.config.clone();
                config.runtime.tool_capabilities.exec = false;
                // Cover the completed first response independently of the production handoff window.
                let mut peer = h
                    .start_with_timeout(&config, h.binding.clone(), Duration::from_secs(30))
                    .await?;
                let listed = peer.request("tools/list", json!({})).await?;
                let tools = listed["result"]["tools"]
                    .as_array()
                    .context("workspace catalog")?;
                let names = tools
                    .iter()
                    .filter_map(|tool| tool["name"].as_str())
                    .collect::<Vec<_>>();
                for name in [
                    "anywork_apply_patch",
                    "anywork_show_files",
                    "anywork_view_image",
                    "anywork_git_status",
                ] {
                    assert!(names.contains(&name), "{name}");
                }
                for name in [
                    "anywork_exec",
                    "anywork_run_code",
                    "anywork_exec_command",
                    "anywork_write_stdin",
                    "anywork_read_text_file",
                    "anywork_stat_path",
                    "anywork_write_file",
                    "anywork_create_directory",
                    "anywork_delete_path",
                    "anywork_copy_path",
                    "anywork_move_path",
                ] {
                    assert!(!names.contains(&name), "{name}");
                }
                let _ = tools;
                let mut png = std::io::Cursor::new(Vec::new());
                image::DynamicImage::ImageRgb8(image::RgbImage::from_pixel(
                    10,
                    12,
                    image::Rgb([18, 91, 144]),
                ))
                .write_to(&mut png, image::ImageFormat::Png)?;
                tokio::fs::write(h.root.join("plot"), png.into_inner()).await?;
                tokio::fs::write(h.root.join("notes.txt"), "远端内容\n").await?;

                let image = peer
                    .request(
                        "tools/call",
                        json!({
                            "name":"anywork_view_image", "arguments":{"path":"plot"}
                        }),
                    )
                    .await?;
                ensure!(
                    image["error"].is_null() && image["result"]["isError"] != true,
                    "{image}"
                );
                let image = &image["result"];
                ensure!(image.get("structuredContent").is_none());
                let [block] = image["content"]
                    .as_array()
                    .context("first image response")?
                    .as_slice()
                else {
                    anyhow::bail!("image read did not return one typed image block");
                };
                ensure!(block["type"] == "image" && block["mimeType"] == "image/png");
                let pixels = image::load_from_memory(
                    &STANDARD.decode(block["data"].as_str().context("first image data")?)?,
                )?
                .into_rgb8();
                ensure!(
                    pixels.dimensions() == (10, 12) && pixels.get_pixel(0, 0).0 == [18, 91, 144]
                );

                let mut modern = peer.clone();
                modern.modern = true;
                modern.task_capability = true;
                ensure!(
                    legacy_pending_task(image).is_none(),
                    "unexpected pending receipt"
                );
                let task = image["_meta"]["io.anywork/taskId"]
                    .as_str()
                    .context("first reply task ID")?;
                let reply = modern.request("tasks/get", json!({"taskId":task})).await?;
                let queried: rmcp::model::GetTaskResult =
                    serde_json::from_value(reply["result"].clone())?;
                let rmcp::model::TaskPayload::Completed { mut result } = queried.task.payload
                else {
                    anyhow::bail!(
                        "standard query did not return completed task {task}: {reply}"
                    );
                };
                // rmcp omits this discriminator on the legacy tools/call response.
                ensure!(result.remove("resultType") == Some(json!("complete")));
                let queried = Value::Object(result);
                ensure!(
                    image == &queried,
                    "first reply and original task projection differ for {task}: {image} vs {queried}"
                );

                let failed = peer
                    .completed_tool("anywork_view_image", json!({"path":"notes.txt"}))
                    .await?;
                ensure!(
                    failed.is_error
                        && failed.result.data().is_none()
                        && failed.result.content().iter().any(|content| {
                            matches!(content, HostContent::Text(text) if !text.is_empty())
                        }),
                    "anywork_view_image should reject notes.txt"
                );

                // anywork_show_files retains previewable files, records deferred SSH items,
                // omits raw host paths from peer output, and persists an authoritative receipt.
                tokio::fs::copy(h.root.join("plot"), h.root.join("plot.png")).await?;
                tokio::fs::write(h.root.join("report.md"), "# 摘要\n").await?;
                tokio::fs::write(h.root.join("bundle.bin"), vec![42_u8; 32]).await?;
                let shown = peer
                    .request(
                        "tools/call",
                        json!({
                            "name": "anywork_show_files",
                            "arguments": {
                                "caption": "交付清单",
                                "files": [
                                    {"kind": "workspace", "path": "plot.png"},
                                    {"kind": "workspace", "path": "report.md"},
                                    {"kind": "workspace", "path": "bundle.bin"}
                                ]
                            }
                        }),
                    )
                    .await?;
                ensure!(
                    shown["error"].is_null() && shown["result"]["isError"] != true,
                    "{shown}"
                );
                let data = &shown["result"]["structuredContent"]["result"];
                let display_id = data["displayId"]
                    .as_str()
                    .context("anywork_show_files displayId")?;
                ensure!(display_id.starts_with("disp-"), "{data}");
                let files_out = data["files"].as_array().context("files output")?;
                ensure!(files_out.len() == 3, "{data}");
                ensure!(files_out[0]["status"] == "ready");
                ensure!(files_out[1]["status"] == "ready");
                ensure!(files_out[2]["status"] == "deferred");
                let root_str = h.root.display().to_string();
                ensure!(
                    !data.to_string().contains(&root_str),
                    "peer output must not leak host path: {data}"
                );

                let receipt_json = h
                    .fixture
                    .runtime
                    .read_acp_file_display(
                        h.target.thread_id.clone(),
                        display_id.to_string(),
                    )
                    .await?
                    .context("persisted ACP file display receipt")?;
                ensure!(receipt_json.contains("交付清单"), "{receipt_json}");

                let plot_resource_id = files_out[0]["resource"]["id"]
                    .as_str()
                    .context("plot resource id")?;
                let md_resource_id = files_out[1]["resource"]["id"]
                    .as_str()
                    .context("report.md resource id")?;
                let md_bytes = h
                    .fixture
                    .runtime
                    .read_thread_attachment(
                        h.target.thread_id.clone(),
                        md_resource_id.to_string(),
                    )
                    .await?;
                ensure!(md_bytes == "# 摘要\n".as_bytes());
                let plot_bytes = h
                    .fixture
                    .runtime
                    .read_thread_attachment(
                        h.target.thread_id.clone(),
                        plot_resource_id.to_string(),
                    )
                    .await?;
                ensure!(!plot_bytes.is_empty());
                let target = h
                    .fixture
                    .runtime
                    .display_download_target(
                        &h.target.thread_id,
                        &format!("acp-display:{display_id}"),
                        2,
                    )
                    .await?;
                ensure!(target.size == 32);
                Ok(())
            })
        })
        .await
    }

    #[tokio::test]
    async fn ssh_workspace_mcp_enforces_host_admission_paths_and_tool_capabilities() -> Result<()> {
        with_ssh_workspace(|h| Box::pin(async move {
            let forged = pl_tool::collaboration::control::AgentCallContext {
                caller: crate::AgentId::new("forged-agent")?, call_id: "not-a-transport-id".into(), cancellation: CancellationToken::new(),
            };
            ensure!(h.host.authorize_workspace_call(&forged).await.is_err(), "forged caller acquired workspace tools");
            let mut remote_project = h.fixture.workspace.clone();
            remote_project.ssh_alias = Some("in-process-helper".into());
            let protocol_cwd = h.fixture.runtime.thread_factory.prepare_acp_protocol_cwd(
                &h.target.thread_id, &remote_project, "/not-a-host-directory/business-root", None,
            ).await?;
            ensure!(std::path::Path::new(&protocol_cwd).is_dir() && protocol_cwd.ends_with("/acp-cwd"));
            ensure!(!std::path::Path::new("/not-a-host-directory/business-root").exists());
            ensure!(h.fixture.runtime.thread_factory.prepare_acp_protocol_cwd(
                &h.target.thread_id, &remote_project, "/not-a-host-directory/business-root", Some(&h.fixture.workspace.path),
            ).await.is_err(), "load accepted a business root as host protocol cwd");
            let mut peer = h.start_default().await?;
            let config = h.config.clone();
            let catalog = peer.request("tools/list", json!({})).await?;
            let catalog = catalog["result"]["tools"].as_array().context("catalog")?;
            ensure!(catalog.iter().any(|tool| tool["name"] == "anywork_exec"));
            ensure!(!catalog.iter().any(|tool| {
                matches!(
                    tool["name"].as_str(),
                    Some(
                        "anywork_exec_command"
                            | "anywork_write_stdin"
                            | "anywork_run_code"
                            | "anywork_sleep"
                            | "anywork_read_text_file"
                            | "anywork_stat_path"
                            | "anywork_write_file"
                            | "anywork_create_directory"
                            | "anywork_delete_path"
                            | "anywork_copy_path"
                            | "anywork_move_path"
                    )
                )
            }));
            let patch = catalog.iter().find(|tool| tool["name"] == "anywork_apply_patch").context("patch declaration")?;
            ensure!(patch["inputSchema"]["properties"]["input"]["type"] == "string");
            let command = peer.completed_tool("anywork_exec", json!({"domain":"host", "command":"touch unexpected-host-command"})).await?;
            ensure!(command.is_error && !h.root.join("unexpected-host-command").exists());
            let patch = peer.completed_tool("anywork_apply_patch", json!({"input":"*** Begin Patch\n*** Domain: host\n*** Add File: unexpected-host-patch\n+wrong target\n*** End Patch"})).await?;
            ensure!(patch.is_error && !h.root.join("unexpected-host-patch").exists());

            // Wait for each operation to finish before sending a dependent request.
            peer.completed_value("anywork_apply_patch", json!({"input":"*** Begin Patch\n*** Add File: src/file.txt\n+before\n*** End Patch"})).await?;
            peer.completed_value("anywork_apply_patch", json!({"input":"*** Begin Patch\n*** Update File: src/file.txt\n@@\n-before\n+after\n*** End Patch"})).await?;
            ensure!(tokio::fs::read_to_string(h.root.join("src/file.txt")).await? == "after\n");
            ensure!(!std::path::Path::new(&h.fixture.workspace.path).join("src/file.txt").exists(), "file tool used ACP host cwd");
            tokio::fs::create_dir(h.fixture.home.path().join("outside")).await?;
            std::os::unix::fs::symlink(h.fixture.home.path().join("outside"), h.root.join("escape"))?;
            let denied = peer.completed_tool("anywork_apply_patch", json!({"input":"*** Begin Patch\n*** Add File: escape/forbidden\n+bad\n*** End Patch"})).await?;
            ensure!(denied.is_error && !h.fixture.home.path().join("outside/forbidden").exists());
            let git = peer.completed_value("anywork_git_workspace_info", json!({})).await?;
            ensure!(git["worktree"] == h.root.to_str().context("Git root")?);

            // Disabling commands does not turn file permission into unrestricted host access.
            let mut file_config = config.clone();
            file_config.runtime.tool_capabilities.exec = false;
            file_config.runtime.tool_capabilities.git = false;
            file_config.runtime.permission_mode = crate::approval::PermissionMode::FullAccess;
            let mut files_peer = h.start(&file_config, h.binding.clone()).await?;
            let denied = files_peer.request("tools/call", json!({"name":"anywork_exec","arguments":{"command":"false"}})).await?;
            ensure!(denied["error"]["code"] == -32602);
            let host_target = h.fixture.home.path().join("outside/full-access-forbidden");
            let denied = files_peer.completed_tool("anywork_apply_patch", json!({"input":format!("*** Begin Patch\n*** Domain: host\n*** Add File: {}\n+bad\n*** End Patch", host_target.display())})).await?;
            ensure!(denied.is_error && !host_target.exists());
            let outside_image = h.fixture.home.path().join("outside/secret.png");
            tokio::fs::write(&outside_image, b"confined").await?;
            let confined_read = files_peer.completed_tool("anywork_view_image", json!({"path": outside_image.display().to_string()})).await?;
            ensure!(confined_read.is_error);
            h.executor.close().await?;
            let stale = peer.completed_tool("anywork_apply_patch", json!({"input":"*** Begin Patch\n*** Update File: src/file.txt\n@@\n-after\n+stale\n*** End Patch"})).await?;
            ensure!(stale.is_error, "stale execution binding silently rebound");
            Ok(())
        })).await
    }

    #[tokio::test]
    async fn ssh_workspace_mcp_isolates_owned_tasks_and_retains_command_output() -> Result<()> {
        use any_agent::context::ResourceReader;

        const PRIVATE_COMMAND: &str = "SYNTHETIC-PRIVATE-COMMAND";
        const PRIVATE_STDIN: &str = "SYNTHETIC-PRIVATE-STDIN";
        const PRIVATE_PATCH: &str = "SYNTHETIC-PRIVATE-PATCH";
        let evidence = EvidenceBuffer::default();
        let _baseline = capture_evidence(evidence.clone(), "warn");
        let _capture = capture_evidence(
            evidence.clone(),
            "warn,pl_studio_runtime::acp_host_call_evidence=trace",
        );
        with_ssh_workspace(|h| Box::pin(async move {
            let mut peer = h.start_default().await?;
            let catalog = peer.request("tools/list", json!({})).await?;
            let tools = catalog["result"]["tools"].as_array().context("MCP tools")?;
            let declared = |name: &str| -> Result<&Value> {
                tools.iter().find(|tool| tool["name"] == name).context("declared task tool")
            };
            let exec = &declared("anywork_exec")?["inputSchema"];
            let fields = exec["properties"].as_object().context("command root fields")?;
            for name in ["command", "cwd", "interactive", "action", "pid", "data"] {
                ensure!(fields.contains_key(name), "missing ACP command field {name}");
            }
            ensure!(fields["action"]["enum"] == json!(["write", "close"]));
            ensure!(exec["oneOf"].is_null() && exec["anyOf"].is_null());
            let wait_schemas = &declared("anywork_wait")?["outputSchema"]["properties"]["result"]["anyOf"];
            let wait_schema = &wait_schemas[0];
            ensure!(wait_schema["required"] == json!(["tasks", "timedOut"]), "ACP wait declared Native readiness: {wait_schema}");
            ensure!(wait_schema["properties"].get("messagesReady").is_none());
            ensure!(wait_schemas[1]["required"] == json!(["taskId", "status", "message"]));
            let query_schema = &declared("anywork_get_tool_task")?["outputSchema"]["properties"]["result"];
            ensure!(query_schema["properties"].get("archiveError").is_some());
            ensure!(query_schema["properties"].get("outputRepairs").is_some());
            ensure!(declared("anywork_get_tool_task")?["description"].as_str().context("query description")?.contains("result.data.value"));
            let empty_wait = peer.completed_value("anywork_wait", json!({"taskIds":[],"timeoutMs":1})).await?;
            ensure!(empty_wait == json!({"tasks":[],"timedOut":true}));
            let invalid_command = peer.completed_tool("anywork_exec", json!({
                "command":"printf forbidden > mixed-command",
                "action":"close",
                "pid":"unallocated-process",
            })).await?;
            ensure!(invalid_command.is_error && !h.root.join("mixed-command").exists());
            let mut files_peer = h.start_default().await?;
            let command = peer.request("tools/call", json!({
                "name":"anywork_exec",
                "arguments":{"command":format!("printf {PRIVATE_COMMAND}; cat; printf done"),"interactive":true}
            })).await?;
            let task = legacy_pending_task(&command["result"])
                .context("interactive command did not return a running receipt")?
                .to_owned();
            let status_only = peer.tool("anywork_get_tool_task", json!({"taskId":task})).await?;
            ensure!(status_only["task"]["taskId"] == task && status_only.get("result").is_none());
            let foreign = files_peer.request("tools/call", json!({"name":"anywork_get_tool_task","arguments":{"taskId":task,"resultCursor":0}})).await?;
            ensure!(foreign["result"]["isError"] == true, "another task owner accepted an original receipt from this instance");
            let wrong = files_peer.completed_tool("anywork_exec", json!({"action":"write","pid":task,"data":"do-not-send"})).await?;
            ensure!(wrong.is_error, "foreign task stdin succeeded");
            let input = peer.completed_value("anywork_exec", json!({"action":"write","pid":task,"data":format!("{PRIVATE_STDIN}\n")})).await?;
            ensure!(input["writtenBytes"] == PRIVATE_STDIN.len() + 1, "stdin did not accept the full input");
            let close = peer.completed_value("anywork_exec", json!({"action":"close","pid":task})).await?;
            ensure!(close["closed"] == true);
            let result = peer.task_result(&task).await?;
            ensure!(result["pid"] == task && result["stdout"] == format!("{PRIVATE_COMMAND}{PRIVATE_STDIN}\ndone") && result["code"] == 0);
            let patch = peer.completed_value("anywork_apply_patch", json!({
                "input":format!("*** Begin Patch\n*** Add File: {PRIVATE_PATCH}\n+synthetic\n*** End Patch"),
            })).await?;
            ensure!(patch["changedFiles"] == json!([PRIVATE_PATCH]));
            let records = evidence_records(&evidence)?;
            ensure!(records.iter().any(|row|
                row["toolId"] == "anywork_exec"
                    && row["arguments"] == json!({"interactive":true})
                    && row["data"] == json!({"taskId":task,"status":"running"})
            ));
            ensure!(records.iter().any(|row|
                row["toolId"] == "anywork_exec"
                    && row["arguments"] == json!({"action":"write","pid":task,"stdinBytes":PRIVATE_STDIN.len() + 1})
                    && row["data"] == json!({"writtenBytes":PRIVATE_STDIN.len() + 1})
            ));
            ensure!(records.iter().any(|row|
                row["toolId"] == "anywork_get_tool_task"
                    && row["arguments"] == json!({"taskId":task,"resultCursor":0})
                    && row["data"]["terminal"]["pid"] == task
                    && row["data"]["terminal"]["status"] == "exited"
            ));
            ensure!(records.iter().any(|row|
                row["toolId"] == "anywork_apply_patch"
                    && row["arguments"] == json!({})
                    && row["data"].is_null()
            ));
            check_private_text_absent(&evidence, &[PRIVATE_COMMAND, PRIVATE_STDIN, PRIVATE_PATCH])?;
            let same = json!({"command":"printf 'run\\n' >> identical-runs; cat","interactive":true});
            peer.discard_tool_response("anywork_exec", same.clone()).await?;
            let second = peer.tool("anywork_exec", same).await?;
            let second = second["taskId"].as_str().context("second identical command")?;
            let unfiltered = peer.tool("anywork_list_tool_tasks", json!({})).await?;
            let receipt = unfiltered
                .as_array()
                .context("unfiltered command candidates")?
                .iter()
                .find(|candidate| candidate["taskId"] == second)
                .context("original receipt for the second identical command")?;
            let tool_id = receipt["toolId"].as_str().context("receipt tool ID")?;
            let listed = peer.tool("anywork_list_tool_tasks", json!({"toolId":tool_id})).await?;
            let catalog_filter = peer.tool("anywork_list_tool_tasks", json!({"toolId":"anywork_exec"})).await?;
            ensure!(listed == catalog_filter, "receipt and catalog tool IDs select different commands");
            let running = listed.as_array().context("command candidates")?.iter()
                .filter(|task| task["status"] == "running")
                .map(|task| task["taskId"].as_str().context("command task ID"))
                .collect::<Result<Vec<_>>>()?;
            ensure!(running.len() == 2 && running.contains(&second));
            for id in running {
                let closed = peer.completed_value("anywork_exec", json!({"action":"close","pid":id})).await?;
                ensure!(closed["closed"] == true);
                peer.task_result(id).await?;
            }
            ensure!(tokio::fs::read_to_string(h.root.join("identical-runs")).await? == "run\nrun\n");

            let output = peer.completed_value("anywork_exec", json!({"command":"head -c 70000 /dev/zero | tr '\\0' x","maxOutputBytes":64})).await?;
            ensure!(output["stdoutTruncated"] == true && output["stdout"].as_str().context("preview")?.len() <= 64, "unexpected output preview: {output}");
            let expected = vec![b'x'; 70_000];
            let capture = any_agent::context::ResourceReference::new(
                output["stdoutRef"].as_str().context("retained stdout reference")?.into(),
                any_agent::context::content_hash(&expected),
                expected.len() as u64,
                "application/octet-stream".into(),
            )?;
            let store = crate::resource_store::FileResourceStore::new(
                h.fixture.runtime.store.session_resources_dir(&h.target.thread_id)?,
            );
            ensure!(store.read(capture, CancellationToken::new()).await?.as_ref() == expected);
            let cancelled = peer.tool("anywork_exec", json!({"command":"cat","interactive":true})).await?;
            let cancelled = cancelled["taskId"].as_str().context("cancellable receipt")?;
            peer.tool("anywork_cancel_tool_task", json!({"taskId":cancelled})).await?;
            let ready = peer.completed_value("anywork_wait", json!({"taskIds":[cancelled],"timeoutMs":30000})).await?;
            ensure!(ready["tasks"][0]["status"] == "cancelled");

            Ok(())
        })).await
    }

    #[tokio::test]
    async fn ssh_workspace_mcp_request_cancellation_preserves_accepted_command() -> Result<()> {
        with_ssh_workspace(|h| Box::pin(async move {
            let mut peer = h.start_default().await?;
            // Official MCP cancellation ends the request observation, not its admitted command.
            let request_id = peer.next_id;
            let mut request_peer = peer.clone();
            peer.next_id += 1;
            let pending = tokio::spawn(async move {
                request_peer.request("tools/call", json!({"name":"anywork_exec","arguments":{"command":"printf accepted > started; while test ! -e release; do sleep 0.01; done; printf completed > completed"}})).await
            });
            tokio::time::timeout(Duration::from_secs(5), async {
                while !h.root.join("started").exists() { tokio::task::yield_now().await; }
            }).await?;
            peer.cancel_request(request_id).await?;
            pending.abort();
            let _ = pending.await;
            tokio::fs::write(h.root.join("release"), b"go").await?;
            tokio::time::timeout(Duration::from_secs(5), async {
                while !h.root.join("completed").exists() { tokio::task::yield_now().await; }
            }).await?;
            let listed = peer.tool("anywork_list_tool_tasks", json!({})).await?;
            let listed = listed.as_array().context("task list")?;
            let running = listed.iter().filter_map(|task| task["taskId"].as_str()).map(str::to_owned).collect::<Vec<_>>();
            peer.completed_value("anywork_wait", json!({"taskIds":running,"timeoutMs":30000})).await?;
            Ok(())
        })).await
    }

    #[tokio::test]
    async fn ssh_workspace_mcp_repairs_capture_without_replaying_command() -> Result<()> {
        with_ssh_workspace(|h| Box::pin(async move {
            let config = h.config.clone();
            // Retention failure owns the original capture and retries storage, not execution.
            let blocked = h.fixture.home.path().join("blocked-resource-store");
            tokio::fs::write(&blocked, b"block directory creation").await?;
            let binding = PreparedAcpWorkspace {
                store: crate::resource_store::FileResourceStore::new(blocked.clone()),
                ..h.binding.clone()
            };
            let mut failed_peer = h.start(&config, binding).await?;
            let failing = h.services.last().context("failing workspace tools")?.1.clone();
            let response = failed_peer.request("tools/call", json!({"name":"anywork_exec","arguments":{"command":"printf once >> mutation-count; printf archive-output"}})).await?;
            ensure!(response["error"].is_null(), "MCP protocol failure: {response}");
            let result = &response["result"];
            let receipt = &result["structuredContent"]["result"];
            let failed_task = receipt["taskId"]
                .as_str()
                .or_else(|| receipt["pid"].as_str())
                .context("original pending task ID or terminal process PID")?;
            if receipt["status"] == "running" {
                ensure!(result["isError"] != true, "running tool reported failure: {response}");
                failed_peer.completed_value("anywork_wait", json!({"taskIds":[failed_task],"timeoutMs":30000})).await?;
            } else {
                ensure!(result["isError"] == true && result["content"].as_array().is_some_and(|content| content.iter().any(|part| part["text"].as_str().is_some_and(|text| text.contains("Result archive failed")))), "missing archive failure: {response}");
                ensure!(receipt.get("output").is_none(), "archive envelope replaced the author value");
            }
            let before = failed_peer.tool("anywork_get_tool_task", json!({"taskId":failed_task,"resultCursor":0})).await?;
            ensure!(before["task"]["status"] == "failed" && before["archiveError"].is_string(), "task did not retain the archive failure: {before}");
            ensure!(before["result"]["content"].is_string(), "failed task lost its result: {before}");
            ensure!(failing.close().await.is_err(), "unretained command output was treated as closed");
            tokio::fs::remove_file(&blocked).await?;
            failing.close().await?;
            let after = failed_peer.tool("anywork_get_tool_task", json!({"taskId":failed_task,"resultCursor":0})).await?;
            ensure!(before["result"] == after["result"]);
            ensure!(after["outputRepairs"].as_array().is_some_and(|repairs| !repairs.is_empty()));
            ensure!(tokio::fs::read_to_string(h.root.join("mutation-count")).await? == "once", "archive repair reexecuted a mutation");

            Ok(())
        })).await
    }

    #[tokio::test]
    async fn ssh_workspace_mcp_archive_failure_preserves_author_value_and_absence() -> Result<()> {
        with_ssh_workspace(|h| Box::pin(async move {
            let blocked = h.fixture.home.path().join("blocked-result-store");
            tokio::fs::write(&blocked, b"block directory creation").await?;
            let binding = PreparedAcpWorkspace {
                store: crate::resource_store::FileResourceStore::new(blocked.clone()),
                ..h.binding.clone()
            };
            let config = h.config.clone();
            let mut peer = h.start_with_timeout(&config, binding, Duration::from_secs(30)).await?;
            let owner = h.services.last().context("workspace owner")?.1.clone();
            let observed = async {
                let valued = peer.request("tools/call", json!({"name":"anywork_exec","arguments":{"command":"printf once >> archive-value-count; printf original-output"}})).await?;
                ensure!(valued["error"].is_null());
                let value = &valued["result"];
                ensure!(value["isError"] == true);
                let data = &value["structuredContent"]["result"];
                ensure!(data["stdout"] == "original-output" && data.get("output").is_none() && data.get("details").is_none(), "archive failure replaced author data: {valued}");
                let content = value["content"].as_array().context("valued content")?;
                ensure!(content.iter().any(|part| part["text"].as_str().is_some_and(|text| text.contains("original-output"))));
                let pid = data["pid"].as_str().context("original process PID")?;
                ensure!(content.last().and_then(|part| part["text"].as_str()).is_some_and(|text| text.contains("Result archive failed") && text.contains(pid)));

                // A domain-rejected git call fails without producing a program value, preserving absence on archive failure.
                let absent = peer.request("tools/call", json!({"name":"anywork_git_branch","arguments":{"action":"create","name":""}})).await?;
                ensure!(absent["error"].is_null() && absent["result"]["isError"] == true);
                ensure!(absent["result"].get("structuredContent").is_none(), "archive failure invented a program value: {absent}");
                let content = absent["result"]["content"].as_array().context("absent content")?;
                ensure!(content.len() >= 2, "original input failure was discarded: {absent}");
                ensure!(content.last().and_then(|part| part["text"].as_str()).is_some_and(|text| text.contains("Result archive failed")));
                ensure!(tokio::fs::read_to_string(h.root.join("archive-value-count")).await? == "once");
                Ok::<_, anyhow::Error>(())
            }.await;
            // Release only this test-created blocker so the existing owner can retain its results.
            tokio::fs::remove_file(&blocked).await?;
            owner.close().await?;
            observed
        })).await
    }

    #[tokio::test]
    async fn acp_close_joins_owned_workspace_commands_before_releasing_usage() -> Result<()> {
        let fixture = Fixture::new("replay").await?;
        let mut target = None;
        let mut service = None;
        let result = async {
            let mut open = fixture.open().await?;
            Fixture::ready(&mut open).await?;
            target = Some(open.target.clone());
            let owner = fixture
                .runtime
                .sessions
                .get(&crate::SessionId::new(open.target.session_id.clone())?)
                .context("session owner")?;
            let resources = owner
                .resident_acp(&open.target.thread_id)?
                .context("ACP resources")?;
            let identity = owner
                .acp_identity(&open.target.thread_id)
                .context("member identity")?;
            let host = owner.acp_agent_host(
                &identity,
                &resources,
                &fixture.runtime.config_runtime.agent_profiles_snapshot()?,
                fixture.runtime.config_runtime.read()?.config.delegation,
            )?;
            // Normal ACP opening already owns the prepared workspace tools and usage lease.
            // Exercise that real owner rather than preparing a second test-only binding.
            let tools = resources
                .workspace_tools
                .get()
                .context("original prepared workspace tools")?
                .clone();
            let (transport, definition) = HostMcp::start_bound(
                host,
                identity.agent_id,
                resources.cancellation.clone(),
                true,
                None,
                Some(tools),
            )
            .await?;
            service = Some(transport);
            let mut peer = HttpMcp::from_definition(definition)?;
            peer.initialize().await?;
            let task = peer
                .tool(
                    "anywork_exec",
                    json!({"command":"printf '%s' $$ > owned-command-pid; cat","interactive":true}),
                )
                .await?;
            ensure!(task["taskId"].is_string());
            let pid_file = PathBuf::from(&fixture.workspace.path).join("owned-command-pid");
            let pid = tokio::time::timeout(Duration::from_secs(15), async {
                loop {
                    match tokio::fs::read_to_string(&pid_file).await {
                        Ok(pid) if !pid.is_empty() => break Ok(pid),
                        Ok(_) => {}
                        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
                        Err(error) => break Err(error),
                    }
                    tokio::time::sleep(Duration::from_millis(20)).await;
                }
            })
            .await
            .context("original command did not start")??;
            ensure!(std::path::Path::new(&format!("/proc/{pid}")).exists());
            let deadline = tokio::time::Instant::now() + Duration::from_secs(20);
            let mut closed = fixture
                .runtime
                .close_acp_session(open.target.clone())
                .await?;
            while !closed.local_complete {
                let retained = owner
                    .resident_acp(&open.target.thread_id)?
                    .context("incomplete close dropped the ACP resources")?;
                ensure!(
                    Arc::ptr_eq(&retained, &resources)
                        && resources.has_obligations()
                        && closed
                            .owner_failures
                            .iter()
                            .any(|failure| failure.thread_id == open.target.thread_id),
                    "incomplete close did not retain and report the original member: {closed:?}"
                );
                tokio::time::sleep(Duration::from_millis(20)).await;
                closed = tokio::time::timeout_at(
                    deadline,
                    fixture.runtime.close_acp_session(open.target.clone()),
                )
                .await
                .with_context(|| format!("workspace close did not settle after {closed:?}"))??;
            }
            ensure!(
                closed.owner_failures.is_empty() && !resources.has_obligations(),
                "completed close retained an owner failure or resource: {closed:?}"
            );
            ensure!(
                !std::path::Path::new(&format!("/proc/{pid}")).exists(),
                "closed reported while its command was still alive"
            );
            ensure!(
                resources.close().await.local_complete,
                "retrying completed close recreated expired cleanup"
            );
            target = None;
            Ok::<_, anyhow::Error>(())
        }
        .await;
        let mut cleanup = Ok(());
        if let Some(mut service) = service {
            cleanup = service.close().await;
        }
        if let Some(target) = target {
            match fixture.runtime.close_acp_session(target).await {
                Ok(close) if close.local_complete => {}
                Ok(close) => cleanup = cleanup.and(Err(anyhow::anyhow!("ACP close: {close:?}"))),
                Err(error) => cleanup = cleanup.and(Err(error)),
            }
        }
        let shutdown = fixture.runtime.shutdown_runtime().await;
        result?;
        cleanup?;
        shutdown?;
        Ok(())
    }

    #[tokio::test(flavor = "current_thread")]
    async fn ipc_calls_original_host_without_an_http_mcp_listener() -> Result<()> {
        use pl_studio_mcp::{HostInvocation, HostTools, ipc::IpcClient};

        let evidence = EvidenceBuffer::default();
        let _disabled = capture_evidence(evidence.clone(), "warn");
        let fixture = Fixture::new("mcp-http").await?;
        let mut target = None;
        let mut service = None;
        let mut client = None;
        let result = async {
            save_acp_child_profile(&fixture)?;
            let mut open = fixture.open().await?;
            target = Some(open.target.clone());
            Fixture::ready(&mut open).await?;
            let owner = fixture
                .runtime
                .sessions
                .get(&crate::SessionId::new(open.target.session_id.clone())?)
                .context("published owner")?;
            let resources = owner
                .resident_acp(&open.target.thread_id)?
                .context("ACP resources")?;
            let identity = fixture
                .runtime
                .agent_facility
                .product_events
                .agent_execution_identity(&open.target.thread_id)
                .context("identity")?
                .0;
            let profiles = fixture.runtime.config_runtime.agent_profiles_snapshot()?;
            let host = owner.acp_agent_host(
                &identity,
                &resources,
                &profiles,
                fixture.runtime.config_runtime.read()?.config.delegation,
            )?;
            // This consumes the domain IPC endpoint directly. Production executable
            // startup is covered by pl-studio-mcp and the real agy journey.
            let (transport, definition) = HostMcp::start(
                host,
                identity.agent_id.clone(),
                CancellationToken::new(),
                true,
                Some(std::path::Path::new("/unused/pl-studio-mcp")),
            )
            .await?;
            ensure!(
                transport.sessions.is_none() && transport.join.is_none(),
                "stdio selected an HTTP MCP listener"
            );
            service = Some(transport);
            let schema::McpServer::Stdio(definition) = definition else {
                anyhow::bail!("expected a standard stdio definition");
            };
            let env = |name: &str| {
                definition
                    .env
                    .iter()
                    .find(|item| item.name == name)
                    .map(|item| item.value.clone())
                    .context("missing IPC environment")
            };
            client = Some(
                IpcClient::connect(
                    env(pl_studio_mcp::IPC_ENDPOINT_ENV)?,
                    env(pl_studio_mcp::IPC_CAPABILITY_ENV)?,
                )
                .await
                .context("connect IPC client")?,
            );
            let ipc = client.as_ref().unwrap();
            let catalog = ipc.catalog().await.context("read IPC catalog")?;
            ensure!(
                catalog
                    .iter()
                    .any(|tool| tool.tool_id == "anywork_list_agent_profiles"),
                "root directory was not delivered"
            );
            let listed = ipc
                .invoke(
                    HostInvocation {
                        tool_id: "anywork_list_agents".into(),
                        arguments: Default::default(),
                        request_state: None,
                    },
                    CancellationToken::new(),
                )
                .await
                .context("invoke original member list")?;
            let listed = completed_ipc_reply(listed)?;
            ensure!(
                !listed.is_error
                    && listed
                        .result
                        .data()
                        .is_some_and(|value| value.to_string().contains(&open.target.agent_id)),
                "IPC did not read the original member directory"
            );
            ensure!(
                evidence_records(&evidence)?.is_empty(),
                "default warn filter emitted a host call payload"
            );
            // These fixtures stay on this OS thread, including the existing spawned handlers.
            let _enabled = capture_evidence(
                evidence.clone(),
                "warn,pl_studio_runtime::acp_host_call_evidence=trace",
            );
            let profiles = ipc
                .invoke(
                    HostInvocation {
                        tool_id: "anywork_list_agent_profiles".into(),
                        arguments: Default::default(),
                        request_state: None,
                    },
                    CancellationToken::new(),
                )
                .await
                .context("invoke original profile list")?;
            let profiles = completed_ipc_reply(profiles)?;
            ensure!(
                !profiles.is_error && profiles.result.data().is_some_and(Value::is_object),
                "profile domain query failed"
            );
            ensure!(
                profiles
                    .result
                    .data()
                    .context("profile data")?
                    .to_string()
                    .contains(PRIVATE_PROFILE_DESCRIPTION),
                "formal response lost the original profile description"
            );
            let records = evidence_records(&evidence)?;
            ensure!(
                records.len() == 1,
                "one IPC call must emit one evidence record"
            );
            check_evidence(
                &records[0],
                &open.target.agent_id,
                "anywork_list_agent_profiles",
                &json!({}),
                &Value::Null,
                profiles.is_error,
            )?;
            const PRIVATE_INPUT: &str = "SYNTHETIC-IPC-PRIVATE-INPUT";
            let forged = json!({
                "callerAgentId":"forged-caller",
                "hostCallId":"forged-host-call",
                "requestId":"forged-mcp-request",
                "toolCallId":"forged-acp-tool",
                "nested":{"text":PRIVATE_INPUT,"items":[1,true,null]}
            });
            let failed = ipc
                .invoke(
                    HostInvocation {
                        tool_id: "anywork_list_agents".into(),
                        arguments: forged.as_object().unwrap().clone(),
                        request_state: None,
                    },
                    CancellationToken::new(),
                )
                .await?;
            let failed = completed_ipc_reply(failed)?;
            ensure!(
                failed.is_error,
                "invalid original domain arguments unexpectedly succeeded"
            );
            let records = evidence_records(&evidence)?;
            check_private_text_absent(&evidence, &[PRIVATE_INPUT, PRIVATE_PROFILE_DESCRIPTION])?;
            ensure!(
                records.len() == 2,
                "two enabled IPC calls must emit two records"
            );
            check_evidence(
                &records[1],
                &open.target.agent_id,
                "anywork_list_agents",
                &json!({}),
                &Value::Null,
                failed.is_error,
            )?;
            ensure!(records[0]["hostCallId"] != records[1]["hostCallId"]);
            ensure!(records[1]["hostCallId"] != forged["hostCallId"]);
            ensure!(records[1]["callerAgentId"] != forged["callerAgentId"]);
            ensure!(
                service
                    .as_ref()
                    .unwrap()
                    .observed_counter()
                    .load(std::sync::atomic::Ordering::Acquire)
                    == 3,
                "domain call count differs"
            );
            service.as_mut().unwrap().close().await?;
            ensure!(
                ipc.catalog().await.is_err(),
                "closed instance still accepts IPC"
            );
            Ok::<_, anyhow::Error>(())
        }
        .await;
        let mut cleanup = Ok(());
        if let Some(client) = client {
            cleanup = client
                .close()
                .await
                .context("join IPC client after server close");
        }
        if let Some(mut service) = service
            && let Err(error) = service.close().await
        {
            cleanup = cleanup.and(Err(error));
        }
        if let Some(target) = target {
            match fixture.runtime.close_acp_session(target).await {
                Ok(close) if close.local_complete => {}
                Ok(close) => cleanup = cleanup.and(Err(anyhow::anyhow!("ACP cleanup: {close:?}"))),
                Err(error) => cleanup = cleanup.and(Err(error)),
            }
        }
        let shutdown = fixture.runtime.shutdown_runtime().await;
        result?;
        cleanup?;
        shutdown?;
        Ok(())
    }

    #[tokio::test(flavor = "current_thread")]
    async fn http_auth_tools_and_instance_shutdown_are_isolated() -> Result<()> {
        let evidence = EvidenceBuffer::default();
        // Match the IPC test's warn -> TRACE scopes. Keeping both dispatches alive
        // prevents uncaptured concurrent calls from caching this shared callsite as
        // never through tracing-core's single-dispatch fast path.
        let _baseline = capture_evidence(evidence.clone(), "warn");
        let _capture = capture_evidence(
            evidence.clone(),
            "warn,pl_studio_runtime::acp_host_call_evidence=trace",
        );
        let fixture = Fixture::new("replay").await?;
        let mut target = None;
        let mut services = Vec::new();
        let result = async {
            save_acp_child_profile(&fixture)?;
            let mut open = fixture.open().await?;
            Fixture::ready(&mut open).await?;
            target = Some(open.target.clone());
            let target = target.as_ref().context("published ACP target")?;

            let owner = fixture
                .runtime
                .sessions
                .get(&crate::SessionId::new(target.session_id.clone())?)
                .context("published ACP session owner")?;
            let resources = owner
                .resident_acp(&target.thread_id)?
                .context("published ACP resources")?;
            let identity = fixture
                .runtime
                .agent_facility
                .product_events
                .agent_execution_identity(&target.thread_id)
                .context("published ACP execution identity")?
                .0;
            let profile_snapshot = fixture.runtime.config_runtime.agent_profiles_snapshot()?;
            let selection = fixture.runtime.config_runtime.read()?.config.delegation;
            let host = owner.acp_agent_host(&identity, &resources, &profile_snapshot, selection)?;

            let (first_service, first_definition) = HostMcp::start(
                host.clone(),
                identity.agent_id.clone(),
                CancellationToken::new(),
                true,
                None,
            )
            .await?;
            services.push(first_service);
            let spawned = host
                .spawn(
                    AgentCallContext {
                        caller: identity.agent_id.clone(),
                        call_id: "catalog-child".into(),
                        cancellation: CancellationToken::new(),
                    },
                    serde_json::from_value(json!({
                        "profileId": "acp-child",
                        "taskSummary": "Inspect the child tool catalog",
                        "message": "Complete this isolated catalog check"
                    }))?,
                )
                .await?;
            ensure!(
                spawned.message_error.is_none(),
                "child message was not accepted"
            );
            let child_identity = fixture
                .runtime
                .agent_facility
                .product_events
                .member_identity(
                    &identity.session_id,
                    &crate::AgentId::new(spawned.receipt.agent_id)?,
                )
                .context("published child identity")?;
            let child_resources = owner
                .resident_acp(child_identity.thread_id.as_str())?
                .context("published child resources")?;
            let child_host = owner.acp_agent_host(
                &child_identity,
                &child_resources,
                &profile_snapshot,
                selection,
            )?;
            let (second_service, second_definition) = HostMcp::start(
                child_host,
                child_identity.agent_id,
                CancellationToken::new(),
                false,
                None,
            )
            .await?;
            services.push(second_service);
            let mut first = HttpMcp::from_definition(first_definition)?;
            let mut second = HttpMcp::from_definition(second_definition)?;

            for (index, bearer) in [None, Some("incorrect-test-token")].into_iter().enumerate() {
                let mut request = first
                    .client
                    .post(&first.url)
                    .header(header::CONTENT_TYPE, "application/json");
                if let Some(bearer) = bearer {
                    request = request.bearer_auth(bearer);
                }
                let response = request
                    .json(
                        &json!({"jsonrpc":"2.0","id":index + 1,"method":"initialize","params":{}}),
                    )
                    .send()
                    .await?;
                ensure!(
                    response.status() == StatusCode::UNAUTHORIZED,
                    "missing or incorrect bearer was not rejected"
                );
            }

            first.initialize().await?;
            let listed = first.request("tools/list", json!({})).await?;
            let tools = listed["result"]["tools"]
                .as_array()
                .context("tools/list result")?;
            ensure!(
                tools
                    .iter()
                    .any(|tool| tool["name"] == "anywork_list_agent_profiles"),
                "root MCP instance omitted the profile query"
            );
            let profiles = first
                .request(
                    "tools/call",
                    json!({
                        "name": "anywork_list_agent_profiles",
                        "arguments": {}
                    }),
                )
                .await?;
            ensure!(
                profiles["result"]["isError"] != true,
                "the actual profile domain call failed"
            );
            ensure!(
                profiles["result"]["structuredContent"].is_object()
                    || profiles["result"]["content"].is_array(),
                "profile query did not return a result"
            );
            let records = evidence_records(&evidence)?;
            ensure!(
                records.len() == 1,
                "one HTTP call must emit one evidence record; observed {}, scoped TRACE enabled {}",
                records.len(),
                tracing::enabled!(
                    target: "pl_studio_runtime::acp_host_call_evidence",
                    tracing::Level::TRACE
                )
            );
            check_evidence(
                &records[0],
                &target.agent_id,
                "anywork_list_agent_profiles",
                &json!({}),
                &Value::Null,
                false,
            )?;

            second.initialize().await?;
            let child_tools = second.request("tools/list", json!({})).await?;
            let child_tools = child_tools["result"]["tools"]
                .as_array()
                .context("child tools/list result")?;
            ensure!(
                !child_tools
                    .iter()
                    .any(|tool| tool["name"] == "anywork_list_agent_profiles"),
                "child MCP instance exposed a root-only profile query"
            );
            let denied = second
                .request(
                    "tools/call",
                    json!({"name": "anywork_list_agent_profiles", "arguments": {}}),
                )
                .await?;
            ensure!(
                denied["error"]["code"] == -32602,
                "an instance must reject calls outside its own prepared catalog"
            );
            ensure!(
                services[1]
                    .observed_counter()
                    .load(std::sync::atomic::Ordering::Acquire)
                    == 0,
                "a rejected tool name reached the domain binding"
            );

            services[0].close().await?;
            let closed_response = first
                .post(
                    json!({"jsonrpc":"2.0","id":100,"method":"tools/list","params":{}}),
                    Some(&first.bearer),
                )
                .await;
            ensure!(
                closed_response.is_err()
                    || !closed_response
                        .as_ref()
                        .is_ok_and(|response| response.status().is_success()),
                "closed MCP endpoint still accepted its former session"
            );
            let surviving = second.request("tools/list", json!({})).await?;
            ensure!(
                surviving["result"]["tools"].is_array(),
                "closing one endpoint affected another instance"
            );

            services[1].close().await?;
            let closed_response = second
                .post(
                    json!({"jsonrpc":"2.0","id":101,"method":"tools/list","params":{}}),
                    Some(&second.bearer),
                )
                .await;
            ensure!(
                closed_response.is_err()
                    || !closed_response
                        .as_ref()
                        .is_ok_and(|response| response.status().is_success()),
                "second closed endpoint remained usable"
            );
            ensure!(
                evidence_records(&evidence)?.len() == 1,
                "catalog requests and rejected calls must not duplicate domain evidence"
            );
            Ok::<_, anyhow::Error>(())
        }
        .await;

        let mut cleanup = Ok(());
        for service in &mut services {
            if let Err(error) = service.close().await
                && cleanup.is_ok()
            {
                cleanup = Err(error);
            }
        }
        if let Some(target) = target {
            match fixture.runtime.close_acp_session(target).await {
                Ok(close) if close.local_complete => {}
                Ok(close) => {
                    if cleanup.is_ok() {
                        cleanup = Err(anyhow::anyhow!(
                            "ACP fixture did not close completely: {close:?}"
                        ));
                    }
                }
                Err(error) if cleanup.is_ok() => cleanup = Err(error),
                Err(_) => {}
            }
        }
        if let Err(error) = fixture.runtime.shutdown_runtime().await
            && cleanup.is_ok()
        {
            cleanup = Err(error);
        }
        result?;
        cleanup?;
        Ok(())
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
                .sessions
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
    async fn host_skill_loads_update_the_original_acp_observation_and_resident_baseline()
    -> Result<()> {
        let fixture = Fixture::new("mcp-http").await?;
        let mut service = None;
        let checked = async {
            let mut open = fixture.open().await?;
            Fixture::ready(&mut open).await?;
            let target = open.target.clone();
            ensure!(open.active_skills.is_empty());
            let owner = fixture
                .runtime
                .sessions
                .get(&crate::SessionId::new(target.session_id.clone())?)
                .context("ACP session owner")?;
            let resources = owner
                .resident_acp(&target.thread_id)?
                .context("ACP resources")?;
            let identity = fixture
                .runtime
                .agent_facility
                .product_events
                .agent_execution_identity(&target.thread_id)
                .context("ACP member identity")?
                .0;
            let profiles = fixture.runtime.config_runtime.agent_profiles_snapshot()?;
            let delegation = fixture.runtime.config_runtime.read()?.config.delegation;
            let host = owner.acp_agent_host(&identity, &resources, &profiles, delegation)?;
            let (bound, definition) = HostMcp::start_bound(
                host,
                identity.agent_id,
                resources.cancellation.clone(),
                true,
                None,
                resources.workspace_tools.get().cloned(),
            )
            .await?;
            service = Some(bound);
            let mut peer = HttpMcp::from_definition(definition)?;
            peer.initialize().await?;
            let missing = peer
                .completed_tool(
                    "anywork_skill_view",
                    json!({"name":"missing-skill-fixture"}),
                )
                .await?;
            ensure!(missing.is_error);
            peer.completed_value(
                "anywork_skill_view",
                json!({"name":"test-quality","filePath":"references/test-design.md"}),
            )
            .await?;
            ensure!(
                fixture
                    .runtime
                    .acp_session_snapshot(target.clone())
                    .await?
                    .active_skills
                    .is_empty(),
                "failed and support-file reads must not activate a skill"
            );
            for _ in 0..2 {
                peer.completed_value("anywork_skill_view", json!({"name":"test-quality"}))
                    .await?;
            }
            let observer = open.observation.as_mut().context("ACP observation")?;
            let names = tokio::time::timeout(Duration::from_secs(15), async {
                loop {
                    if let crate::AcpSessionEvent::ActiveSkillsUpdated { active_skills } =
                        observer.recv().await.context("ACP observation ended")?
                    {
                        return Ok::<_, anyhow::Error>(active_skills);
                    }
                }
            })
            .await??;
            ensure!(names == ["test-quality"]);
            let snapshot = fixture.runtime.acp_session_snapshot(target.clone()).await?;
            ensure!(snapshot.active_skills == ["test-quality"]);
            let resident = fixture
                .runtime
                .open_acp_session(crate::OpenAcpSessionRequest {
                    account_id: "business-peer".into(),
                    expected_connection_revision: fixture.revision,
                    workspace_id: fixture.workspace.id.clone(),
                    thread_id: Some(target.thread_id.clone()),
                    intent: crate::AcpOpenIntent::Load {
                        session_id: snapshot.acp_session_id.context("peer session")?,
                    },
                })
                .await?;
            ensure!(resident.target == target && resident.observation.is_none());
            ensure!(resident.active_skills == ["test-quality"]);
            Ok::<_, anyhow::Error>(())
        }
        .await;
        let service_cleanup = if let Some(mut service) = service {
            let closed = service.close().await;
            let tools = service.close_tools().await;
            closed.and(tools)
        } else {
            Ok(())
        };
        let runtime_cleanup = fixture.runtime.shutdown_runtime().await;
        checked
            .and(service_cleanup)
            .and(runtime_cleanup.map(|_| ()))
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
            let agy_name = "mcp_anywork_anywork_list_agents";
            let cases = vec![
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

    #[tokio::test]
    async fn http_lost_wait_receipt_is_discoverable_with_identical_calls_and_turn_filter()
    -> Result<()> {
        let fixture = Fixture::new("prompt-hold").await?;
        let mut open = fixture.open().await?;
        Fixture::ready(&mut open).await?;
        open.completion.wait().await?;
        let target = open.target.clone();
        let owner = fixture
            .runtime
            .sessions
            .get(&crate::SessionId::new(target.session_id.clone())?)
            .context("session owner")?;
        let resources = owner
            .resident_acp(&target.thread_id)?
            .context("ACP resources")?;
        let identity = owner
            .acp_identity(&target.thread_id)
            .context("ACP identity")?;
        let profiles = fixture.runtime.config_runtime.agent_profiles_snapshot()?;
        let host = owner.acp_agent_host(
            &identity,
            &resources,
            &profiles,
            fixture.runtime.config_runtime.read()?.config.delegation,
        )?;
        let (mut service, definition) = HostMcp::start(
            host,
            identity.agent_id,
            resources.cancellation.clone(),
            true,
            None,
        )
        .await?;
        let result = async {
            let mut peer = HttpMcp::from_definition(definition)?;
            peer.initialize().await?;
            ensure!(resources.session()?.snapshot().await?.active_run.is_none());
            let outside_turn = peer
                .request(
                    "tools/call",
                    json!({"name":"anywork_list_agents","arguments":{}}),
                )
                .await?;
            let outside_receipt = &outside_turn["result"];
            let outside_id = outside_receipt["_meta"]["io.anywork/taskId"]
                .as_str()
                .context("out-of-turn call task ID")?;
            let outside_result = peer.task_result(outside_id).await?;
            let outside_value = &outside_receipt["structuredContent"]["result"];
            if outside_value["status"] == "running" {
                ensure!(outside_value["taskId"] == outside_id);
            } else {
                ensure!(*outside_value == outside_result);
            }
            let run = fixture
                .runtime
                .prompt_acp_session(
                    target.clone(),
                    vec![crate::acp_schema::ContentBlock::Text(
                        crate::acp_schema::TextContent::new("hold"),
                    )],
                )
                .await?;
            ensure!(
                fixture
                    .runtime
                    .acp_session_snapshot(target.clone())
                    .await?
                    .active_run
                    == Some(run),
                "the fixture must hold the original ACP run before admitting the waits"
            );

            let input = json!({"timeoutMs": 30000});
            peer.discard_tool_response("anywork_wait", input.clone())
                .await?;
            let second = peer
                .request(
                    "tools/call",
                    json!({"name":"anywork_wait","arguments":input}),
                )
                .await?;
            let second_id = second["result"]["_meta"]["io.anywork/taskId"]
                .as_str()
                .context("second wait task ID")?;
            let turn = peer
                .tool("anywork_list_tool_tasks", json!({"scope":"turn"}))
                .await?;
            let waits = turn.as_array().context("turn candidates")?;
            ensure!(
                waits.len() == 2
                    && waits
                        .iter()
                        .all(|row| row["toolId"] == "anywork_wait" && row["status"] == "running"),
                "run {run:?} returned unexpected candidates: {turn}"
            );
            let first_id = waits
                .iter()
                .find_map(|row| row["taskId"].as_str().filter(|id| *id != second_id))
                .context("recover the first ID after losing its response")?;
            ensure!(waits.iter().any(|row| row["taskId"] == second_id));

            let targeted = peer
                .request(
                    "tools/call",
                    json!({
                        "name":"anywork_wait",
                        "arguments":{"taskIds":[first_id],"timeoutMs":30000}
                    }),
                )
                .await?;
            let target_wait_id = targeted["result"]["_meta"]["io.anywork/taskId"]
                .as_str()
                .context("wait on first task has its own query ID")?;
            let mut modern = peer.clone();
            modern.modern = true;
            modern.task_capability = true;
            let completed = modern
                .request("tasks/get", json!({"taskId":outside_id}))
                .await?;
            let completed: rmcp::model::GetTaskResult =
                serde_json::from_value(completed["result"].clone())?;
            let rmcp::model::TaskPayload::Completed { result } = completed.task.payload else {
                anyhow::bail!("tasks/get did not return the completed original result");
            };
            ensure!(result["structuredContent"]["result"] == outside_result);
            let status = modern
                .request("tasks/get", json!({"taskId":target_wait_id}))
                .await?;
            let status: rmcp::model::GetTaskResult =
                serde_json::from_value(status["result"].clone())?;
            ensure!(matches!(
                status.task.payload,
                rmcp::model::TaskPayload::Working
            ));
            let cancelled = peer
                .tool("anywork_cancel_tool_task", json!({"taskId":target_wait_id}))
                .await?;
            ensure!(cancelled["cancellation"] == "requested");
            let status = peer
                .tool("anywork_get_tool_task", json!({"taskId":first_id}))
                .await?;
            ensure!(
                status["task"]["status"] == "running",
                "cancelling an observation cancelled its target"
            );
            for id in [first_id, second_id] {
                peer.tool("anywork_cancel_tool_task", json!({"taskId":id}))
                    .await?;
            }
            let actual = peer
                .tool("anywork_list_tool_tasks", json!({"scope":"session"}))
                .await?;
            let all = actual.as_array().context("session candidates")?;
            ensure!(
                all.len() == 4 && all.iter().any(|row| row["taskId"] == outside_id),
                "the session includes all four business calls and no list/get/cancel calls"
            );
            let observed = peer
                .completed_value(
                    "anywork_wait",
                    json!({"taskIds":[target_wait_id],"timeoutMs":1000}),
                )
                .await?;
            ensure!(observed["tasks"][0]["status"] == "cancelled" && observed["timedOut"] == false);
            Ok::<_, anyhow::Error>(())
        }
        .await;
        let transport_closed = service.close().await;
        let tools_closed = service.close_tools().await;
        let _ = std::fs::write(fixture.home.path().join("release"), "");
        let session_closed = fixture.runtime.close_acp_session(target).await;
        let shutdown = fixture.runtime.shutdown_runtime().await;
        result?;
        transport_closed?;
        tools_closed?;
        ensure!(session_closed?.local_complete);
        shutdown?;
        Ok(())
    }

    #[tokio::test]
    async fn http_workspace_cold_queries_require_the_original_call_association() -> Result<()> {
        use any_agent::context::{ResourceReader, ResourceReference, content_hash};

        let fixture = Fixture::new("mcp-http").await?;
        let mut targets = Vec::new();
        let mut services = Vec::new();
        // Bind an HTTP client to the workspace tools of each publicly opened instance.
        let bind = |target: crate::AcpSessionTarget| {
            let runtime = &fixture.runtime;
            async move {
                let owner = runtime
                    .sessions
                    .get(&crate::SessionId::new(target.session_id.clone())?)
                    .context("session owner")?;
                let resources = owner
                    .resident_acp(&target.thread_id)?
                    .context("ACP resources")?;
                let identity = owner
                    .acp_identity(&target.thread_id)
                    .context("ACP identity")?;
                let workspace = resources
                    .workspace_tools
                    .get()
                    .cloned()
                    .context("workspace tools")?;
                let host = owner.acp_agent_host(
                    &identity,
                    &resources,
                    &runtime.config_runtime.agent_profiles_snapshot()?,
                    runtime.config_runtime.read()?.config.delegation,
                )?;
                let (service, definition) = HostMcp::start_fixture(
                    host,
                    identity.agent_id.clone(),
                    resources.cancellation.clone(),
                    true,
                    None,
                    Some(workspace),
                    resources.workflow_plan.get().cloned(),
                )
                .await?;
                Ok::<_, anyhow::Error>((service, definition, identity.agent_id, resources.instance))
            }
        };
        let checked = async {
            let mut first = fixture.open().await?;
            targets.push(first.target.clone());
            Fixture::ready(&mut first).await?;
            first.completion.wait().await?;
            let remote_id = fixture.runtime.acp_session_snapshot(first.target.clone()).await?
                .acp_session_id.context("original peer session ID")?;
            let sessions = fixture.business_sessions()?;
            let cwd = sessions.first().and_then(|session| session["cwd"].as_str())
                .context("original workspace path")?;
            let effect = PathBuf::from(cwd).join("cold-task-side-effect.txt");
            let (service, definition, original_member, original_instance) = bind(first.target.clone()).await?;
            services.push(service);
            let mut legacy = HttpMcp::from_definition(definition)?;
            legacy.initialize().await?;

            let sent = legacy.request("tools/call", json!({
                "name":"anywork_exec",
                "arguments":{"command":"printf 'once\\n' >> cold-task-side-effect.txt && printf archived-marker"}
            })).await?;
            let old_id = sent["result"]["_meta"]["io.anywork/taskId"].as_str()
                .context("original command receipt")?;
            let bytes = legacy.task_reply_bytes(old_id).await?;
            let original: pl_studio_mcp::HostResult = serde_json::from_str(&bytes)?;
            ensure!(!original.is_error, "original command failed: {bytes}");
            let data = original.result.data().context("original command result")?;
            ensure!(data["stdout"].as_str().context("command stdout")?.contains("archived-marker"));
            let page = legacy.tool("anywork_get_tool_task", json!({
                "taskId":old_id, "resultCursor":0
            })).await?;
            ensure!(page["task"]["status"] == "succeeded" && page["archiveError"].is_null(), "{page}");
            ensure!(tokio::fs::read_to_string(&effect).await? == "once\n");

            // Verify the actual CAS object by the digest of the bytes the owner returned.
            let digest = content_hash(bytes.as_bytes());
            let reference = ResourceReference::new(
                format!(
                    "{}{}",
                    crate::resource_store::RESOURCE_ID_PREFIX,
                    digest.strip_prefix("sha256:").context("resource SHA-256")?
                ),
                digest,
                bytes.len() as u64,
                "application/json".into(),
            )?;
            let store = crate::resource_store::FileResourceStore::new(
                fixture.runtime.store.session_resources_dir(&first.target.thread_id)?,
            );
            ensure!(store.read(reference.clone(), CancellationToken::new()).await?.as_ref() == bytes.as_bytes());
            let mut modern = legacy.clone();
            modern.modern = true;
            modern.task_capability = true;
            let reply = modern.request("tasks/get", json!({"taskId":old_id})).await?;
            let completed: rmcp::model::GetTaskResult = serde_json::from_value(reply["result"].clone())?;
            let rmcp::model::TaskPayload::Completed { result } = completed.task.payload else {
                anyhow::bail!("standard query did not return the original command: {reply}");
            };
            ensure!(result["structuredContent"]["result"] == *data);

            let service = services.last_mut().context("original transport")?;
            service.close().await?;
            service.close_tools().await?;
            services.pop();
            let closed = fixture.runtime.close_acp_session(first.target.clone()).await?;
            ensure!(closed.local_complete, "original session close: {closed:?}");
            targets.pop();

            let mut outside = fixture.open().await?;
            targets.push(outside.target.clone());
            Fixture::ready(&mut outside).await?;
            outside.completion.wait().await?;
            let (service, definition, foreign_member, _) = bind(outside.target.clone()).await?;
            services.push(service);
            ensure!(foreign_member != original_member);
            let mut foreign = HttpMcp::from_definition(definition)?;
            foreign.initialize().await?;
            let sent = foreign.request("tools/call", json!({
                "name":"anywork_exec",
                "arguments":{"command":"printf foreign-marker"}
            })).await?;
            let foreign_id = sent["result"]["_meta"]["io.anywork/taskId"].as_str()
                .context("foreign session receipt")?;
            let outside_result = foreign.task_result(foreign_id).await?;
            ensure!(
                outside_result["stdout"].as_str().context("foreign command stdout")?
                    .contains("foreign-marker")
            );

            let mut reopened = fixture.runtime.open_acp_session(crate::OpenAcpSessionRequest {
                account_id:"business-peer".into(),
                expected_connection_revision:fixture.revision,
                workspace_id:fixture.workspace.id.clone(),
                thread_id:Some(first.target.thread_id.clone()),
                intent:crate::AcpOpenIntent::Load { session_id:remote_id },
            }).await?;
            targets.push(reopened.target.clone());
            Fixture::ready(&mut reopened).await?;
            reopened.completion.wait().await?;
            let (service, definition, member, instance) = bind(reopened.target.clone()).await?;
            services.push(service);
            ensure!(reopened.target.thread_id == first.target.thread_id);
            ensure!(member == original_member && instance != original_instance);
            ensure!(store.read(reference, CancellationToken::new()).await?.as_ref() == bytes.as_bytes());
            let mut legacy = HttpMcp::from_definition(definition)?;
            legacy.initialize().await?;
            let mut modern = legacy.clone();
            modern.modern = true;
            modern.task_capability = true;

            let candidates = legacy.tool("anywork_list_tool_tasks", json!({})).await?;
            ensure!(candidates == json!([]), "cold registry invented candidates: {candidates}");
            let reason = pl_studio_mcp::HostError::CallUnavailable.to_string();
            for id in [old_id, foreign_id] {
                let standard = modern.request("tasks/get", json!({"taskId":id})).await?;
                ensure!(
                    standard["result"].is_null()
                        && standard["error"]["code"] == -32602
                        && standard["error"]["message"] == reason,
                    "unexpected standard task failure: {standard}"
                );
                for arguments in [json!({"taskId":id}), json!({"taskId":id,"resultCursor":0})] {
                    let reply = legacy.request("tools/call", json!({
                        "name":"anywork_get_tool_task", "arguments":arguments
                    })).await?;
                    ensure!(reply["error"].is_null() && reply["result"]["isError"] == true, "{reply}");
                    ensure!(reply["result"]["structuredContent"].is_null(), "{reply}");
                    ensure!(
                        reply["result"]["content"] == json!([{"type":"text","text":standard["error"]["message"]}]),
                        "legacy task query disagreed with tasks/get: {reply}"
                    );
                }
            }
            ensure!(tokio::fs::read_to_string(&effect).await? == "once\n");
            Ok::<_, anyhow::Error>(())
        }.await;
        let mut cleanup = Ok(());
        for mut service in services {
            cleanup = cleanup.and(service.close().await);
            cleanup = cleanup.and(service.close_tools().await);
        }
        for target in targets {
            cleanup = cleanup.and(fixture.runtime.close_acp_session(target).await.and_then(
                |close| {
                    ensure!(close.local_complete, "ACP session close: {close:?}");
                    Ok(())
                },
            ));
        }
        let shutdown = fixture.runtime.shutdown_runtime().await;
        checked?;
        cleanup?;
        shutdown?;
        Ok(())
    }

    #[tokio::test]
    async fn http_interaction_dispatch_keeps_the_original_prompt_qualification() -> Result<()> {
        let fixture = Fixture::new("prompt-hold").await?;
        let mut service = None;
        let mut target = None;
        let release = fixture.home.path().join("release");
        let gate = CancellationToken::new();
        let checked = async {
            let mut open = fixture.open().await?;
            target = Some(open.target.clone());
            Fixture::ready(&mut open).await?;
            open.completion.wait().await?;
            let owner = fixture
                .runtime
                .sessions
                .get(&crate::SessionId::new(open.target.session_id.clone())?)
                .context("session owner")?;
            let resources = owner
                .resident_acp(&open.target.thread_id)?
                .context("ACP resources")?;
            let identity = owner.acp_identity(&open.target.thread_id).context("ACP identity")?;
            let plan = resources.workflow_plan.get().cloned().context("Plan owner")?;
            let profiles = fixture.runtime.config_runtime.agent_profiles_snapshot()?;
            let host = owner.acp_agent_host(
                &identity,
                &resources,
                &profiles,
                fixture.runtime.config_runtime.read()?.config.delegation,
            )?;
            let (bound, definition) = HostMcp::start_with_workflow(
                host,
                identity.agent_id,
                resources.cancellation.clone(),
                true,
                None,
                Some(plan.clone()),
            )
            .await?;
            service = Some(bound);
            let mut peer = HttpMcp::from_definition(definition)?;
            peer.initialize().await?;
            let session = resources.session()?;
            let mut completions = session.completion_changes();
            let prompt = |text| {
                fixture.runtime.prompt_acp_session(
                    open.target.clone(),
                    vec![schema::ContentBlock::Text(schema::TextContent::new(text))],
                )
            };
            let sdk_run = |run: crate::AcpRunId| pl_acp::session::RunId {
                instance: run.instance,
                sequence: run.sequence,
            };
            let run_a = sdk_run(prompt("original prompt").await?);
            ensure!(session.snapshot().await?.active_run == Some(run_a));
            service.as_ref().context("bound transport")?.calls.interaction_dispatch_gate
                .set((run_a, gate.clone()))
                .map_err(|_| anyhow::anyhow!("interaction dispatch gate was already set"))?;
            let initial_plan = plan.snapshot().plan.context("original Plan state")?;
            let ask = peer.tool("anywork_request_user_input", json!({
                "questions":[{"id":"scope","header":"Scope","question":"Which scope?"}]
            })).await?;
            let submit = peer.tool("anywork_plan_transition", json!({
                "targetState":"awaitingConfirmation",
                "expectedRevision":initial_plan.revision,
                "content":"# Plan\n\nInspect the change."
            })).await?;
            let withdraw = peer.tool("anywork_plan_transition", json!({
                "targetState":"drafting"
            })).await?;
            ensure!(submit["taskId"] != withdraw["taskId"]);
            let calls = [
                ("anywork_request_user_input", &ask),
                ("anywork_plan_transition", &submit),
                ("anywork_plan_transition", &withdraw),
            ];
            let listed = peer.tool("anywork_list_tool_tasks", json!({"scope":"turn"})).await?;
            let rows = listed.as_array().context("original turn tasks")?;
            ensure!(rows.len() == calls.len(), "original turn: {listed}");
            for (tool, receipt) in calls {
                let id = receipt["taskId"].as_str().context("accepted task ID")?;
                ensure!(receipt["status"] == "running", "unexpected receipt: {receipt}");
                ensure!(
                    rows.iter().any(|row| row["taskId"] == id && row["toolId"] == tool
                        && row["status"] == "running"),
                    "A did not own {id}: {listed}"
                );
            }
            ensure!(plan.list_interaction_receipts().await?.is_empty());

            tokio::fs::write(&release, "").await?;
            tokio::time::timeout(Duration::from_secs(10), completions.wait_for(|count| *count == 1))
                .await.context("prompt A did not end")??;
            let completed = session.snapshot().await?;
            ensure!(completed.active_run.is_none());
            ensure!(completed.last_completed.context("prompt A completion")?.run == run_a);
            tokio::fs::remove_file(&release).await?;

            let run_b = sdk_run(prompt("next prompt").await?);
            ensure!(run_b != run_a && session.snapshot().await?.active_run == Some(run_b));
            session.active_prompt_input().context("prompt B can accept input")?;
            let workflow = peer.completed_value("anywork_workflow_current", json!({})).await?;
            if workflow["currentStateId"] != "planning" {
                let planning = peer.completed_value("anywork_workflow_transition", json!({
                    "expectedRunId":workflow["runId"],
                    "expectedRevision":workflow["revision"],
                    "expectedStateId":workflow["currentStateId"],
                    "targetStateId":"planning",
                    "completion":{"reason":"needs a plan","summary":"enter planning","evidence":["test"]}
                })).await?;
                ensure!(planning["accepted"] == true, "cannot enter planning: {planning}");
            }
            ensure!(plan.snapshot().plan.as_ref() == Some(&initial_plan));
            let b_submission = peer.tool("anywork_plan_transition", json!({
                "targetState":"awaitingConfirmation",
                "expectedRevision":initial_plan.revision,
                "content":"# Prompt B plan\n\nConfirm the next change."
            })).await?;
            let crate::AcpPendingInteraction::PlanConfirmation { id: card } =
                next_host_interaction(open.observation.as_mut().context("ACP observation")?).await?
            else {
                anyhow::bail!("prompt B did not create a Plan confirmation");
            };
            let b_task = format!("task:{card}");
            ensure!(b_submission["interactionId"] == card || b_submission["taskId"] == b_task);
            let b_plan = plan.snapshot();
            let pending_plan = b_plan.plan.as_ref().context("prompt B Plan")?;
            ensure!(pending_plan.revision == initial_plan.revision + 1);
            ensure!(b_plan.pending_interaction == Some(crate::AcpPendingInteraction::PlanConfirmation {
                id: card.clone()
            }));
            ensure!(plan.claim_interaction_wake().is_none());

            gate.cancel();
            for (tool, receipt) in calls {
                let id = receipt["taskId"].as_str().context("original task ID")?;
                let result: pl_studio_mcp::HostResult =
                    serde_json::from_value(peer.task_reply(id).await?)?;
                ensure!(result.is_error, "deferred call {id} succeeded");
                ensure!(
                    result.result.content().iter().any(|content| matches!(
                        content,
                        pl_studio_mcp::HostContent::Text(text)
                            if text == "The original ACP prompt can no longer change the Plan or request user input"
                    )),
                    "deferred call {id} returned the wrong error: {}",
                    serde_json::to_string(&result)?
                );
                let listed = peer.tool("anywork_list_tool_tasks", json!({
                    "scope":"session", "toolId":tool
                })).await?;
                let rows = listed.as_array().context("session tasks")?;
                ensure!(rows.iter().any(|row| row["taskId"] == id && row["status"] == "failed"),
                    "original task was lost or replaced: {listed}");
            }
            let listed = peer.tool("anywork_list_tool_tasks", json!({"scope":"turn"})).await?;
            let b_rows = listed.as_array().context("prompt B tasks")?;
            ensure!(
                b_rows.iter().any(|row| row["taskId"] == b_task && row["status"] == "running"),
                "B does not own its pending Plan: {listed}"
            );
            for (_, receipt) in calls {
                ensure!(b_rows.iter().all(|row| row["taskId"] != receipt["taskId"]),
                    "B adopted a task from A: {listed}");
            }
            ensure!(session.snapshot().await?.active_run == Some(run_b));
            let after_dispatch = plan.snapshot();
            ensure!(after_dispatch.pending_interaction == b_plan.pending_interaction);
            ensure!(after_dispatch.plan == b_plan.plan, "deferred submissions changed the Plan");
            let receipts = plan.list_interaction_receipts().await?;
            ensure!(receipts.len() == 1 && receipts[0].interaction_id == card);
            let status = peer.completed_value("anywork_interaction_status", json!({
                "interactionId":card
            })).await?;
            ensure!(
                status["status"] == "pending" && status["submittedPlanRevision"] == pending_plan.revision,
                "old withdrawal changed the original card: {status}"
            );
            ensure!(plan.claim_interaction_wake().is_none());

            let withdrawal = peer.completed_value("anywork_plan_transition", json!({
                "targetState":"drafting"
            })).await?;
            ensure!(withdrawal["accepted"] == true, "B failed to withdraw its own Plan: {withdrawal}");
            let withdrawn = plan.snapshot();
            ensure!(withdrawn.pending_interaction.is_none());
            ensure!(withdrawn.plan.context("withdrawn Plan")?.revision == pending_plan.revision + 1);
            let status = peer.completed_value("anywork_interaction_status", json!({
                "interactionId":card
            })).await?;
            ensure!(status["status"] == "cancelled" && status["decision"] == "cancelled", "{status}");
            ensure!(plan.claim_interaction_wake().is_none());
            tokio::fs::write(&release, "").await?;
            tokio::time::timeout(Duration::from_secs(10), completions.wait_for(|count| *count == 2))
                .await.context("prompt B did not end")??;
            ensure!(session.snapshot().await?.last_completed.context("prompt B completion")?.run == run_b);
            Ok::<_, anyhow::Error>(())
        }.await;
        gate.cancel();
        let released = tokio::fs::write(&release, "").await;
        let service_closed = if let Some(mut service) = service {
            let transport = service.close().await;
            transport.and(service.close_tools().await)
        } else {
            Ok(())
        };
        let session_closed = if let Some(target) = target {
            fixture
                .runtime
                .close_acp_session(target)
                .await
                .and_then(|close| {
                    ensure!(close.local_complete, "ACP close: {close:?}");
                    Ok(())
                })
        } else {
            Ok(())
        };
        let shutdown = fixture.runtime.shutdown_runtime().await;
        checked?;
        released?;
        service_closed?;
        session_closed?;
        shutdown?;
        let peer_calls =
            tokio::fs::read_to_string(fixture.home.path().join("business-calls")).await?;
        ensure!(
            peer_calls
                .lines()
                .filter(|method| *method == "session/prompt")
                .count()
                == 2,
            "a withdrawal produced an unexpected user-decision reminder"
        );
        Ok(())
    }

    #[tokio::test]
    async fn withdrawing_plan_releases_an_already_subscribed_wait_without_a_reminder() -> Result<()>
    {
        let fixture = Fixture::new("prompt-hold").await?;
        let mut open = fixture.open().await?;
        Fixture::ready(&mut open).await?;
        open.completion.wait().await?;
        let target = open.target;
        let owner = fixture
            .runtime
            .sessions
            .get(&crate::SessionId::new(target.session_id.clone())?)
            .context("session owner")?;
        let resources = owner
            .resident_acp(&target.thread_id)?
            .context("ACP resources")?;
        let plan = resources
            .workflow_plan
            .get()
            .cloned()
            .context("Plan owner")?;
        let identity = owner
            .acp_identity(&target.thread_id)
            .context("ACP identity")?;
        let profiles = fixture.runtime.config_runtime.agent_profiles_snapshot()?;
        let host = owner.acp_agent_host(
            &identity,
            &resources,
            &profiles,
            fixture.runtime.config_runtime.read()?.config.delegation,
        )?;
        let (mut service, definition) = HostMcp::start_with_workflow(
            host,
            identity.agent_id,
            resources.cancellation.clone(),
            true,
            None,
            Some(plan.clone()),
        )
        .await?;
        let mut completions = resources.session()?.completion_changes();
        let result = async {
            let mut peer = HttpMcp::from_definition(definition)?;
            peer.initialize().await?;
            fixture.runtime.prompt_acp_session(
                target.clone(),
                vec![crate::acp_schema::ContentBlock::Text(crate::acp_schema::TextContent::new("hold the original prompt"))],
            ).await?;
            let workflow = peer.completed_value("anywork_workflow_current", json!({})).await?;
            let planning = peer.completed_value("anywork_workflow_transition", json!({
                "expectedRunId":workflow["runId"],
                "expectedRevision":workflow["revision"],
                "expectedStateId":workflow["currentStateId"],
                "targetStateId":"planning",
                "completion":{"reason":"needs a plan","summary":"enter planning","evidence":["test"]}
            })).await?;
            ensure!(planning["accepted"] == true, "cannot enter planning: {planning}");
            let sent = peer.tool("anywork_plan_transition", json!({
                "targetState":"awaitingConfirmation", "expectedRevision":0, "content":"# Plan\n\nReview changes."
            })).await?;
            let crate::AcpPendingInteraction::PlanConfirmation { id } =
                next_host_interaction(open.observation.as_mut().context("original ACP observation")?).await?
            else {
                anyhow::bail!("expected the original Plan confirmation");
            };
            let task_id = format!("task:{id}");
            ensure!(sent["interactionId"] == id || sent["taskId"] == task_id);
            let pending = peer.completed_value("anywork_interaction_status", json!({"interactionId":id})).await?;
            let wait = peer.tool("anywork_wait", json!({"taskIds":[task_id],"timeoutMs":30000})).await?;
            let wait_id = wait["taskId"].as_str().context("wait handed off")?;
            ensure!(wait["status"] == "running");
            tokio::time::timeout(Duration::from_secs(5), service.calls.interaction_wait_ready.notified())
                .await.context("wait did not subscribe to a pending Plan")?;
            let withdraw = peer.completed_value("anywork_plan_transition", json!({
                "targetState":"drafting", "expectedRevision":pending["submittedPlanRevision"]
            })).await?;
            ensure!(withdraw["accepted"] == true && plan.snapshot().pending_interaction.is_none());
            let observed = tokio::time::timeout(Duration::from_secs(5), peer.task_result(wait_id))
                .await.context("withdrawal did not release the wait before its deadline")??;
            ensure!(observed["timedOut"] == false && observed["tasks"][0]["taskId"] == task_id);
            ensure!(observed["tasks"][0]["status"] == "cancelled");
            let receipt = peer.completed_value("anywork_interaction_status", json!({"interactionId":id})).await?;
            ensure!(receipt["status"] == "cancelled" && receipt["decision"] == "cancelled");
            ensure!(plan.claim_interaction_wake().is_none(), "a withdrawal armed a user-decision reminder");
            Ok::<_, anyhow::Error>(())
        }.await;
        let released = tokio::fs::write(fixture.home.path().join("release"), "").await;
        let original_completion = async {
            result
                .as_ref()
                .ok()
                .context("withdrawal assertions failed")?;
            let count = *tokio::time::timeout(
                Duration::from_secs(10),
                completions.wait_for(|count| *count > 0),
            )
            .await??;
            Ok::<_, anyhow::Error>(count)
        }
        .await;
        let transport_closed = service.close().await;
        let tools_closed = service.close_tools().await;
        let session_closed = fixture.runtime.close_acp_session(target).await;
        let shutdown = fixture.runtime.shutdown_runtime().await;
        result?;
        released?;
        ensure!(original_completion? == 1);
        transport_closed?;
        tools_closed?;
        ensure!(session_closed?.local_complete);
        shutdown?;
        let calls = tokio::fs::read_to_string(fixture.home.path().join("calls")).await?;
        ensure!(
            calls
                .lines()
                .filter(|call| *call == "session/prompt")
                .count()
                == 1
        );
        Ok(())
    }

    #[tokio::test]
    async fn http_spawn_wait_cancellation_and_service_close_preserve_child_run() -> Result<()> {
        use std::time::Duration;

        const PRIVATE_SPAWN_MESSAGE: &str = "SYNTHETIC-PRIVATE-SPAWN-MESSAGE";
        const PRIVATE_SPAWN_SUMMARY: &str = "SYNTHETIC-PRIVATE-SPAWN-SUMMARY";
        let evidence = EvidenceBuffer::default();
        let _baseline = capture_evidence(evidence.clone(), "warn");
        let _capture = capture_evidence(
            evidence.clone(),
            "warn,pl_studio_runtime::acp_host_call_evidence=trace",
        );
        let fixture = Fixture::new("prompt-hold").await?;
        let mut root_target = None;
        let mut host_service = None;
        let mut waiting_task = None;
        let result = async {
            save_acp_child_profile(&fixture)?;
            let mut open = fixture.open().await?;
            Fixture::ready(&mut open).await?;
            root_target = Some(open.target.clone());
            let owner = fixture
                .runtime
                .sessions
                .get(&crate::SessionId::new(open.target.session_id.clone())?)
                .context("published root ACP owner")?;
            let root_identity = owner
                .acp_identity(&open.target.thread_id)
                .context("published root ACP identity")?;
            let root_resources = owner
                .resident_acp(&open.target.thread_id)?
                .context("published root ACP resources")?;
            let profiles = fixture.runtime.config_runtime.agent_profiles_snapshot()?;
            let host = owner.acp_agent_host(
                &root_identity,
                &root_resources,
                &profiles,
                fixture.runtime.config_runtime.read()?.config.delegation,
            )?;
            let (service, definition) = HostMcp::start(
                host,
                root_identity.agent_id.clone(),
                CancellationToken::new(),
                true,
                None,
            )
            .await?;
            host_service = Some(service);
            let mut client = HttpMcp::from_definition(definition)?;
            client.initialize().await?;

            let listed = client.request("tools/list", json!({})).await?;
            let spawn = listed["result"]["tools"]
                .as_array()
                .context("Host MCP catalog")?
                .iter()
                .find(|tool| tool["name"] == "anywork_spawn_agent")
                .context("spawn tool in Host MCP catalog")?;
            let schema = &spawn["inputSchema"];
            assert_eq!(schema["additionalProperties"], false);
            assert!(
                schema["required"]
                    .as_array()
                    .context("common required fields")?
                    .contains(&json!("taskSummary"))
            );
            let child = schema["oneOf"]
                .as_array()
                .context("Profile-specific input branches")?
                .iter()
                .find(|branch| branch["properties"]["profileId"]["const"] == NON_FIXTURE_PROFILE_ID)
                .context("ACP child Profile branch")?;
            assert!(schema["properties"].get("acpConfig").is_some());
            assert!(child["properties"].get("acpConfig").is_none());
            assert!(child["properties"].get("message").is_none());
            assert!(child["properties"].get("taskSummary").is_none());

            let spawn_gate = owner.agent_operation(&open.target.thread_id).await;
            let reply = client
                .request(
                    "tools/call",
                    json!({"name": "anywork_spawn_agent", "arguments": {
                        "profileId": NON_FIXTURE_PROFILE_ID,
                        "taskSummary": PRIVATE_SPAWN_SUMMARY,
                        "message": PRIVATE_SPAWN_MESSAGE,
                    }}),
                )
                .await?;
            drop(spawn_gate);
            let spawn_task = legacy_pending_task(&reply["result"])
                .context("gated spawn did not return its original pending receipt")?;
            let spawned = client.task_result(spawn_task).await?;
            ensure!(
                spawned["profileId"] == NON_FIXTURE_PROFILE_ID
                    && spawned["messageAccepted"] == true,
                "formal archive must retain the selected Profile ID"
            );
            check_private_text_absent(
                &evidence,
                &[PRIVATE_SPAWN_MESSAGE, PRIVATE_SPAWN_SUMMARY, NON_FIXTURE_PROFILE_ID],
            )?;
            let records = evidence_records(&evidence)?;
            let mut spawn_records = records
                .iter()
                .filter(|row| row["toolId"] == "anywork_spawn_agent");
            let record = spawn_records.next().context("original spawn trace")?;
            ensure!(spawn_records.next().is_none());
            ensure!(record["data"] == json!({"taskId":spawn_task,"status":"running"}));
            ensure!(
                record["arguments"]
                    == json!({
                        "hasNonAcpOptions": false,
                        "messageBytes": PRIVATE_SPAWN_MESSAGE.len(),
                        "taskSummaryBytes": PRIVATE_SPAWN_SUMMARY.len(),
                    })
            );
            let query = records
                .iter()
                .find(|row| {
                    row["toolId"] == "anywork_get_tool_task"
                        && row["arguments"] == json!({"taskId": spawn_task, "resultCursor": 0})
                })
                .context("original spawn archive read trace")?;
            let facts = &query["data"];
            let page = &facts["result"];
            ensure!(facts["task"] == json!({
                "taskId": spawn_task, "toolId": "anywork_spawn_agent", "status": "succeeded",
            }));
            ensure!(facts["archiveErrorPresent"] == false);
            ensure!(page["format"] == "pl.host.tool-result" && page["version"] == 1);
            ensure!(page.get("nextCursor") == Some(&Value::Null));
            ensure!(page["contentBytes"].as_u64().is_some_and(|bytes| bytes > 0)
                && page["totalBytes"] == page["contentBytes"]);
            ensure!(facts.get("terminal") == Some(&Value::Null));
            let child_id = spawned["agentId"]
                .as_str()
                .context("spawn result agent id")?
                .to_owned();
            ensure!(!child_id.is_empty(), "spawn returned an empty agent id");

            let prompting = fixture.home.path().join("prompting");
            tokio::time::timeout(Duration::from_secs(20), async {
                while !prompting.exists() {
                    tokio::task::yield_now().await;
                }
            })
            .await
            .context("fixture ACP child did not reach the held prompt")?;

            let child_agent = crate::AgentId::new(child_id.clone())?;
            let child_identity = fixture
                .runtime
                .agent_facility
                .product_events
                .member_identity(&root_identity.session_id, &child_agent)
                .context("published ACP child identity")?;
            let child_resources = owner
                .resident_acp(child_identity.thread_id.as_str())?
                .context("published ACP child resources")?;
            let active_run = child_resources
                .session()?
                .snapshot()
                .await?
                .active_run
                .context("held child active run")?;

            let wait_target = child_id.clone();
            let mut waiting_client = client.clone();
            let wait_request_id = waiting_client.next_id;
            client.next_id += 1;
            waiting_task = Some(tokio::spawn(async move {
                waiting_client
                    .request(
                        "tools/call",
                        json!({
                            "name": "anywork_wait_agent",
                            "arguments": {
                                "target": wait_target,
                                "timeoutMs": 300000
                            }
                        }),
                    )
                    .await
            }));
            let first_id = tokio::time::timeout(Duration::from_secs(10), async {
                loop {
                    let listed = client
                        .tool(
                            "anywork_list_tool_tasks",
                            json!({"toolId":"anywork_wait_agent"}),
                        )
                        .await?;
                    if let Some(task) = listed[0]["taskId"].as_str() {
                        break Ok::<_, anyhow::Error>(task.to_owned());
                    }
                }
            })
            .await
            .context("Host MCP did not admit the long wait call")??;

            client.cancel_request(wait_request_id).await?;
            let mut waiting = waiting_task.take().context("waiting HTTP task")?;
            let cancelled_wait = tokio::time::timeout(Duration::from_secs(10), &mut waiting)
                .await
                .context("MCP-cancelled wait request did not end")?;
            ensure!(
                cancelled_wait.is_ok(),
                "cancelled HTTP wait task failed to join"
            );
            let _cancelled_wait_result = cancelled_wait.unwrap();
            waiting_task = None;
            let still_active = child_resources.session()?.snapshot().await?.active_run;
            ensure!(
                still_active == Some(active_run),
                "cancelling report observation changed the ACP child active run"
            );
            let peer_calls = std::fs::read_to_string(fixture.home.path().join("calls"))?;
            ensure!(
                !peer_calls.lines().any(|line| line == "session/cancel"),
                "cancelling report observation sent ACP session/cancel"
            );

            std::fs::write(fixture.home.path().join("release"), "")?;
            let report = client.task_result(&first_id).await?;
            ensure!(
                report["reports"]
                    .as_array()
                    .is_some_and(|reports| !reports.is_empty()),
                "wait did not return the real ACP completion report"
            );
            ensure!(
                report["reports"][0]["summary"] == "actual answer",
                "wait returned an unexpected report summary"
            );
            let cursor = report["cursor"]
                .as_str()
                .context("completed report cursor")?
                .to_owned();

            let pending = client
                .request(
                    "tools/call",
                    json!({
                        "name": "anywork_wait_agent",
                        "arguments": {"target": child_id, "after": cursor, "timeoutMs": 300000}
                    }),
                )
                .await?;
            let id = pending["result"]["_meta"]["io.anywork/taskId"]
                .as_str()
                .context("cursor wait task ID")?;
            let status = client
                .tool("anywork_get_tool_task", json!({"taskId":id}))
                .await?;
            ensure!(status["task"]["status"] == "running");
            let service = host_service.as_mut().context("running Host MCP service")?;
            service.close().await?;
            tokio::time::timeout(Duration::from_secs(10), service.close_tools())
                .await
                .context("closing Host MCP did not join the original report wait")??;
            Ok::<_, anyhow::Error>(())
        }
        .await;

        let _ = std::fs::write(fixture.home.path().join("release"), "");
        let mut cleanup = Ok(());
        if let Some(service) = host_service.as_mut()
            && let Err(error) = service.close().await
        {
            cleanup = Err(error);
        }
        if let Some(mut task) = waiting_task.take() {
            match tokio::time::timeout(Duration::from_secs(10), &mut task).await {
                Ok(Ok(_)) => {}
                Ok(Err(error)) => {
                    if cleanup.is_ok() {
                        cleanup = Err(anyhow::anyhow!("waiting HTTP task failed to join: {error}"));
                    }
                }
                Err(_) => {
                    task.abort();
                    let _ = task.await;
                    if cleanup.is_ok() {
                        cleanup = Err(anyhow::anyhow!(
                            "waiting HTTP task did not stop during cleanup"
                        ));
                    }
                }
            }
        }
        if let Some(target) = root_target {
            match fixture.runtime.close_acp_session(target).await {
                Ok(close) if close.local_complete => {}
                Ok(close) if cleanup.is_ok() => {
                    cleanup = Err(anyhow::anyhow!(
                        "root ACP fixture did not close completely: {close:?}"
                    ));
                }
                Err(error) if cleanup.is_ok() => cleanup = Err(error),
                _ => {}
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
            (Err(error), Err(cleanup)) => {
                Err(error.context(format!("ACP spawn/wait cleanup also failed: {cleanup:#}")))
            }
        }
    }

    #[tokio::test]
    async fn host_mcp_exposes_acp_workflow_and_plan_tools_with_forced_transitions_and_child_isolation()
    -> Result<()> {
        use crate::studio::runtime::acp_business::AcpWorkflowPlanOwner;

        let fixture = Fixture::new("prompt-hold").await?;
        let mut open = fixture.open().await?;
        let target = open.target.clone();
        Fixture::ready(&mut open).await?;
        open.completion.wait().await?;

        let run = fixture
            .runtime
            .prompt_acp_session(
                target.clone(),
                vec![crate::acp_schema::ContentBlock::Text(
                    crate::acp_schema::TextContent::new("start turn"),
                )],
            )
            .await?;

        let owner = fixture
            .runtime
            .sessions
            .get(&crate::SessionId::new(target.session_id.clone())?)
            .context("session owner")?;
        let resources = owner
            .resident_acp(&target.thread_id)?
            .context("acp resources")?;
        let wp = resources
            .workflow_plan
            .get()
            .cloned()
            .context("workflow_plan owner")?;
        let identity = fixture
            .runtime
            .agent_facility
            .product_events
            .agent_execution_identity(&target.thread_id)
            .context("root identity")?
            .0;
        let profiles = fixture.runtime.config_runtime.agent_profiles_snapshot()?;
        let delegation = fixture.runtime.config_runtime.read()?.config.delegation;
        let host = owner.acp_agent_host(&identity, &resources, &profiles, delegation)?;
        let (mut root_service, root_def) = HostMcp::start_with_workflow(
            host,
            identity.agent_id.clone(),
            CancellationToken::new(),
            true,
            None,
            Some(wp.clone()),
        )
        .await?;
        let mut root_peer = HttpMcp::from_definition(root_def)?;
        root_peer.initialize().await?;
        let root_tools = root_peer.request("tools/list", json!({})).await?;
        let root_names: Vec<String> = root_tools["result"]["tools"]
            .as_array()
            .context("root tools")?
            .iter()
            .filter_map(|t| t["name"].as_str().map(str::to_owned))
            .collect();
        for expected in [
            "anywork_request_user_input",
            "anywork_plan_current",
            "anywork_plan_next",
            "anywork_plan_history",
            "anywork_plan_transition",
            "anywork_workflow_current",
            "anywork_workflow_next",
            "anywork_workflow_graph",
            "anywork_workflow_history",
            "anywork_workflow_transition",
            "anywork_workflow_restart",
        ] {
            ensure!(
                root_names.iter().any(|name| name == expected),
                "root ACP catalog missing `{expected}`: {root_names:?}"
            );
        }

        // Child ACP agent gets independent `anywork_plan_*` tools and NO `anywork_workflow_*` tools.
        let child_dir = tempfile::tempdir()?;
        let child_wp = AcpWorkflowPlanOwner::load_or_init(
            "child-thread".into(),
            false,
            child_dir.path().to_path_buf(),
            fixture.runtime.thread_modes.clone(),
            None,
        )
        .await?;
        let child_host = owner.acp_agent_host(&identity, &resources, &profiles, delegation)?;
        let (mut child_service, child_def) = HostMcp::start_with_workflow(
            child_host,
            identity.agent_id.clone(),
            CancellationToken::new(),
            false,
            None,
            Some(child_wp),
        )
        .await?;
        let mut child_peer = HttpMcp::from_definition(child_def)?;
        child_peer.initialize().await?;
        let child_tools = child_peer.request("tools/list", json!({})).await?;
        let child_names: Vec<String> = child_tools["result"]["tools"]
            .as_array()
            .context("child tools")?
            .iter()
            .filter_map(|t| t["name"].as_str().map(str::to_owned))
            .collect();
        for expected in [
            "anywork_plan_current",
            "anywork_plan_next",
            "anywork_plan_history",
            "anywork_plan_transition",
        ] {
            ensure!(child_names.iter().any(|name| name == expected));
        }
        ensure!(!child_names.iter().any(|name| matches!(
            name.as_str(),
            "anywork_request_user_input" | "anywork_interaction_status"
        )));
        ensure!(
            !child_names
                .iter()
                .any(|name| name.starts_with("anywork_workflow_")),
            "child ACP agent unexpectedly exposed workflow tools: {child_names:?}"
        );

        // Read initial workflow state (`triage`), test non-forced invalid jump returns rich hints.
        let current = root_peer
            .completed_value("anywork_workflow_current", json!({}))
            .await?;
        let run_id = current["runId"].as_str().context("runId")?.to_owned();
        let rev = current["revision"].as_u64().context("revision")?;
        ensure!(current["currentStateId"] == "triage");
        let premature = root_peer
            .completed_tool(
                "anywork_request_user_input",
                json!({"questions":[{"id":"scope","header":"Scope","question":"Which scope?"}]}),
            )
            .await?;
        ensure!(premature.is_error && premature.result.data().is_none());
        ensure!(wp.snapshot().pending_interaction.is_none());

        let rejected = root_peer
            .completed_value(
                "anywork_workflow_transition",
                json!({
                    "expectedRunId": run_id,
                    "expectedRevision": rev,
                    "expectedStateId": "triage",
                    "targetStateId": "reviewing",
                    "completion": { "reason": "skip", "summary": "bad", "evidence": ["test"] }
                }),
            )
            .await?;
        ensure!(
            rejected["accepted"] == false && rejected["code"] == "transitionNotAllowed",
            "disallowed transition must be rejected when force=false: {rejected}"
        );
        let err_msg = rejected["error"]["message"].as_str().unwrap_or_default();
        ensure!(
            err_msg.contains("simple") && err_msg.contains("planning"),
            "diagnostic should list allowed transitions: {rejected}"
        );

        // Valid path: triage -> simple -> planning, then forced jump to completed.
        let to_simple = root_peer
            .completed_value(
                "anywork_workflow_transition",
                json!({
                    "expectedRunId": run_id,
                    "expectedRevision": rev,
                    "expectedStateId": "triage",
                    "targetStateId": "simple",
                    "completion": { "reason": "small scope", "summary": "start simple", "evidence": ["ok"] }
                }),
            )
            .await?;
        ensure!(
            to_simple["accepted"] == true && to_simple["snapshot"]["currentStateId"] == "simple"
        );
        let rev2 = to_simple["snapshot"]["revision"].as_u64().context("rev2")?;
        let escalate = root_peer
            .completed_value(
                "anywork_workflow_transition",
                json!({
                    "expectedRunId": run_id,
                    "expectedRevision": rev2,
                    "expectedStateId": "simple",
                    "targetStateId": "planning",
                    "completion": { "reason": "expanded scope", "summary": "escalate to planning", "evidence": ["ok"] }
                }),
            )
            .await?;
        ensure!(
            escalate["accepted"] == true && escalate["snapshot"]["currentStateId"] == "planning"
        );
        let plan_file = fixture
            .runtime
            .store
            .session_resources_dir_for(&fixture.workspace.id, &target.thread_id)?
            .join("acp-plan.json");
        let interactions = async {
            exercise_host_interactions(
                &fixture.runtime,
                &mut open,
                &mut root_peer,
                &plan_file,
                &wp,
                run,
            )
            .await?;

            wp.fail_next_install_confirmation();
            let response = root_peer
                .request(
                    "tools/call",
                    json!({"name":"anywork_request_user_input","arguments":{"questions":[
                        {"id":"next","header":"Next","question":"Continue?"}
                    ]}}),
                )
                .await?;
            ensure!(response["error"].is_null(), "question submission failed at the protocol boundary: {response}");
            let crate::AcpPendingInteraction::Question { id, questions } =
                next_host_interaction(open.observation.as_mut().context("original ACP observer")?).await?
            else {
                anyhow::bail!("expected the repaired original question");
            };
            ensure!(questions.len() == 1 && questions[0].id == "next");
            let receipt = &response["result"];
            ensure!(
                receipt["isError"] == true
                    || (receipt["structuredContent"]["result"]["status"] == "running"
                        && receipt["structuredContent"]["result"]["taskId"] == format!("task:{id}")),
                "registration must report the injected failure or hand off the same task: {response}"
            );
            let installed: Value = serde_json::from_slice(&tokio::fs::read(&plan_file).await?)?;
            let installed_id = installed["interactions"]
                .as_array()
                .and_then(|records| records.last())
                .and_then(|record| record["view"]["id"].as_str())
                .context("newly installed question ID")?;
            let pending = root_peer
                .completed_value("anywork_interaction_status", json!({"interactionId":id}))
                .await?;
            ensure!(pending["interactionId"] == installed_id && pending["status"] == "pending");
            let interrupted_id = pending["interactionId"]
                .as_str()
                .context("interrupted question ID")?;
            fixture
                .runtime
                .interrupt_acp_session(target.clone(), run)
                .await?;
            let recovered = root_peer
                .completed_value("anywork_interaction_status", json!({}))
                .await?;
            ensure!(recovered == pending && recovered["status"] == "pending");
            fixture
                .runtime
                .answer_acp_host_interaction(
                    target.clone(),
                    interrupted_id.into(),
                    crate::AcpHostInteractionAnswer::Cancel,
                )
                .await?;
            let cancelled = root_peer
                .completed_value("anywork_interaction_status", json!({}))
                .await?;
            ensure!(
                cancelled["status"] == "cancelled" && cancelled["interactionId"] == interrupted_id
            );
            Ok::<_, anyhow::Error>(())
        }
        .await;
        tokio::fs::write(fixture.home.path().join("release"), b"complete").await?;
        interactions?;

        let rev3 = escalate["snapshot"]["revision"].as_u64().context("rev3")?;
        let forced = root_peer
            .completed_value(
                "anywork_workflow_transition",
                json!({
                    "expectedRunId": run_id,
                    "expectedRevision": rev3,
                    "expectedStateId": "planning",
                    "targetStateId": "completed",
                    "force": true,
                    "completion": { "reason": "override", "summary": "forced jump", "evidence": ["admin"] }
                }),
            )
            .await?;
        ensure!(
            forced["accepted"] == true
                && forced["forced"] == true
                && forced["snapshot"]["currentStateId"] == "completed"
        );

        let root_plan = root_peer
            .completed_value("anywork_plan_current", json!({}))
            .await?;
        ensure!(root_plan["state"] == "approved" && root_plan["revision"] == 6);
        let child_plan = child_peer
            .completed_value("anywork_plan_current", json!({}))
            .await?;
        ensure!(child_plan["state"] == "drafting" && child_plan["revision"] == 0);

        let snap = fixture.runtime.acp_session_snapshot(target.clone()).await?;
        let wf_state = snap.workflow_state.context("snapshot workflow_state")?;
        let wf_run = wf_state.run.context("snapshot workflow run")?;
        ensure!(wf_run.current_state_id == "completed" && wf_run.last_transition_forced);
        ensure!(
            wf_state.plan.context("snapshot plan")?.state
                == crate::plan_tool::AgentSessionPlanPhase::Approved
        );

        root_service.close().await?;
        child_service.close().await?;
        let closed = fixture.runtime.close_acp_session(target.clone()).await?;
        ensure!(
            closed.local_complete,
            "ACP resources did not close: {closed:?}"
        );
        let reopened = AcpWorkflowPlanOwner::load_or_init(
            target.thread_id,
            true,
            plan_file.parent().context("Plan resources")?.into(),
            fixture.runtime.thread_modes.clone(),
            None,
        )
        .await?;
        let restored = reopened.snapshot().plan.context("restored Plan")?;
        ensure!(
            restored.revision == 6
                && restored.state == crate::plan_tool::AgentSessionPlanPhase::Approved
        );
        let mut disabled_catalog = std::collections::BTreeMap::new();
        super::attach_workflow_and_plan_tools(
            &mut disabled_catalog,
            reopened.clone(),
            true,
            false,
        )?;
        let status = disabled_catalog
            .get("anywork_interaction_status")
            .context("saved receipt tool with ask disabled")?;
        ensure!(!disabled_catalog.contains_key("anywork_request_user_input"));
        let args = status.projection.decode(Default::default())?;
        let reply = super::AcpPlanToolKind::InteractionStatus
            .execute(
                &reopened,
                status.declaration.tool_id.clone(),
                super::projected_input(args),
                AgentCallContext {
                    caller: identity.agent_id.clone(),
                    call_id: "read-restored-receipt".into(),
                    cancellation: CancellationToken::new(),
                },
                super::InvocationMode::Call,
            )
            .await?;
        let super::BindingReply::Tool(reply) = reply else {
            anyhow::bail!("status should directly read the original interaction");
        };
        let receipt = reply
            .result
            .data()
            .context("restored interaction receipt")?;
        ensure!(receipt["status"] == "cancelled");
        let id = receipt["interactionId"]
            .as_str()
            .context("restored interaction ID")?;
        let mut cold_calls = super::CallRegistry::default();
        cold_calls.workflow = Some(reopened);
        let recovered = cold_calls
            .get(&format!("task:{id}"), CancellationToken::new())
            .await?;
        let super::HostCallState::Cancelled {
            partial_result: Some(recovered),
        } = recovered.state
        else {
            anyhow::bail!("cold query did not return the saved terminal decision");
        };
        ensure!(recovered.result.data() == Some(receipt));
        fixture.runtime.shutdown_runtime().await?;
        Ok(())
    }

    async fn next_host_interaction(
        observer: &mut crate::AcpSessionObservation,
    ) -> Result<crate::AcpPendingInteraction> {
        tokio::time::timeout(Duration::from_secs(10), async {
            loop {
                match observer.recv().await.context("ACP observation ended")? {
                    crate::AcpSessionEvent::WorkflowStateUpdated { state } => {
                        if let Some(interaction) = state.pending_interaction {
                            return Ok(interaction);
                        }
                    }
                    crate::AcpSessionEvent::Failed { error } => return Err(error.into()),
                    _ => {}
                }
            }
        })
        .await
        .context("no host interaction was published")?
    }

    async fn exercise_host_interactions(
        runtime: &crate::StudioRuntime,
        open: &mut crate::AcpSessionOpen,
        peer: &mut HttpMcp,
        plan_file: &std::path::Path,
        owner: &super::super::acp_business::AcpWorkflowPlanOwner,
        run: crate::AcpRunId,
    ) -> Result<()> {
        use crate::{AcpHostInteractionAnswer as Answer, AcpPendingInteraction, UserInputAnswer};

        let target = &open.target;
        ensure!(
            runtime
                .acp_session_snapshot(target.clone())
                .await?
                .active_run
                == Some(run)
        );
        let observer = open.observation.as_mut().context("original ACP observer")?;
        let question = json!({"questions":[
            {"id":"scope","header":"Scope","question":"Which scope?"},
            {"id":"secret","header":"Secret","question":"What is the token?","isSecret":true}
        ]});
        peer.discard_tool_response("anywork_request_user_input", question.clone())
            .await?;
        let AcpPendingInteraction::Question { id, questions } =
            next_host_interaction(observer).await?
        else {
            anyhow::bail!("expected a question card");
        };
        ensure!(
            questions
                .iter()
                .map(|q| q.id.as_str())
                .eq(["scope", "secret"])
        );
        let result = peer
            .completed_value("anywork_interaction_status", json!({}))
            .await?;
        ensure!(result["status"] == "pending" && result["interactionId"] == id);
        let task_id = format!("task:{id}");
        let candidates = peer
            .tool(
                "anywork_list_tool_tasks",
                json!({"scope":"turn","toolId":"anywork_request_user_input"}),
            )
            .await?;
        let rows = candidates
            .as_array()
            .context("question calls in the original run")?;
        ensure!(
            rows.len() == 2,
            "run {run:?} returned unexpected question calls: {candidates}"
        );
        ensure!(
            rows.iter()
                .any(|row| row["taskId"] == task_id && row["status"] == "running")
        );
        ensure!(
            rows.iter()
                .any(|row| row["taskId"] != task_id && row["status"] == "failed")
        );
        let status = peer
            .tool(
                "anywork_get_tool_task",
                json!({"taskId":task_id,"resultCursor":0}),
            )
            .await?;
        ensure!(status["task"]["status"] == "running" && status.get("result").is_none());
        let persisted = tokio::fs::read_to_string(plan_file).await?;
        ensure!(
            persisted.contains(&id),
            "card appeared before its ID was saved"
        );
        let duplicate = peer
            .tool("anywork_request_user_input", question.clone())
            .await?;
        let duplicate_task = if duplicate["status"] == "running" {
            Some(
                duplicate["taskId"]
                    .as_str()
                    .context("duplicate question call ID")?,
            )
        } else {
            ensure!(duplicate == result);
            None
        };
        let valid_resume = peer
            .request(
                "tools/call",
                json!({
                    "name":"anywork_request_user_input", "requestState":id
                }),
            )
            .await?;
        ensure!(valid_resume["result"]["structuredContent"]["result"] == result);
        for (tool, args) in [
            (
                "anywork_request_user_input",
                json!({"questions":[{"id":"different"}]}),
            ),
            ("anywork_plan_transition", question.clone()),
        ] {
            let forged = peer
                .request(
                    "tools/call",
                    json!({"name":tool,"arguments":args,"requestState":id}),
                )
                .await?;
            ensure!(
                forged["result"]["isError"] == true,
                "different tool or arguments accepted the receipt"
            );
        }
        ensure!(
            runtime
                .answer_acp_host_interaction(target.clone(), id.clone(), Answer::ApprovePlan)
                .await
                .is_err()
        );
        runtime
            .answer_acp_host_interaction(
                target.clone(),
                id.clone(),
                Answer::Question {
                    answers: [
                        (
                            "scope".into(),
                            UserInputAnswer {
                                answers: vec!["This project".into()],
                            },
                        ),
                        (
                            "secret".into(),
                            UserInputAnswer {
                                answers: vec!["fixture-secret-answer".into()],
                            },
                        ),
                    ]
                    .into(),
                },
            )
            .await?;
        let decided = peer
            .completed_value("anywork_request_user_input", question)
            .await?;
        ensure!(
            decided["status"] == "resolved"
                && decided["decision"] == "answered"
                && decided["interactionId"] == id
        );
        ensure!(owner.snapshot().pending_interaction.is_none());
        ensure!(
            decided["answers"]
                == json!({"scope":{"answers":["This project"]},"secret":{"answers":["fixture-secret-answer"]}})
        );
        ensure!(peer.task_result(&task_id).await? == decided);
        if let Some(duplicate) = duplicate_task {
            ensure!(peer.task_result(duplicate).await? == decided);
        }
        let persisted = tokio::fs::read_to_string(plan_file).await?;
        ensure!(persisted.contains("This project"));
        ensure!(!persisted.contains("fixture-secret-answer"));
        let persisted: Value = serde_json::from_str(&persisted)?;
        ensure!(
            persisted["interactions"]
                .as_array()
                .context("saved interactions")?
                .len()
                == 1
        );

        // Dropping a terminal query response must not settle the only reminder.
        let claim = owner
            .claim_interaction_wake()
            .context("claim question reminder")?;
        ensure!(claim == id);
        peer.discard_tool_response("anywork_interaction_status", json!({"interactionId": id}))
            .await?;
        ensure!(owner.begin_interaction_wake(&id).await?);
        let before_rearm = plan_file.with_extension("before-rearm.json");
        tokio::fs::rename(plan_file, &before_rearm).await?;
        tokio::fs::create_dir(plan_file).await?;
        let failed_rearm = owner.finish_interaction_wake(&id, false).await;
        tokio::fs::remove_dir(plan_file).await?;
        tokio::fs::rename(before_rearm, plan_file).await?;
        ensure!(failed_rearm.is_err() && owner.claim_interaction_wake().is_none());
        owner.finish_interaction_wake(&id, false).await?;

        for args in [
            json!({"targetState":"approved","force":true}),
            json!({"targetState":"revisionRequested"}),
            json!({"targetState":"awaitingConfirmation","content":"# Plan","force":true}),
        ] {
            let rejected = peer.completed_tool("anywork_plan_transition", args).await?;
            ensure!(
                rejected.is_error,
                "ACP agent fabricated a Plan decision or forced submission"
            );
        }

        let stale = peer
            .completed_value(
                "anywork_plan_transition",
                json!({
                    "targetState":"awaitingConfirmation", "expectedRevision":99, "content":"# Stale"
                }),
            )
            .await?;
        ensure!(stale["accepted"] == false && stale["error"]["code"] == "staleRevision");
        ensure!(
            peer.completed_value("anywork_interaction_status", json!({}))
                .await?
                == decided
        );

        ensure!(owner.claim_interaction_wake().as_deref() == Some(id.as_str()));
        owner.finish_interaction_wake(&id, false).await?;

        let mut modern = peer.clone();
        modern.modern = true;
        modern.task_capability = true;
        let catalog = modern.request("tools/list", json!({})).await?;
        ensure!(
            catalog["result"]["tools"].is_array(),
            "modern HTTP tool discovery failed: {catalog}"
        );
        let missing = "acp-call-missing";
        let lookup = peer
            .completed_value(
                "anywork_interaction_status",
                json!({"interactionId":missing}),
            )
            .await?;
        ensure!(lookup["status"] == "notFound" && lookup["interactionId"] == missing);
        let task_lookup = modern
            .request("tasks/get", json!({"taskId":format!("task:{missing}")}))
            .await?;
        ensure!(task_lookup["result"].is_null() && task_lookup["error"].is_object());
        for (expected_revision, answer, expected_state, expected_decision) in [
            (
                0,
                Answer::RevisePlan {
                    feedback: "Include rollback checks".into(),
                },
                "revisionRequested",
                "revisionRequested",
            ),
            (2, Answer::Cancel, "drafting", "cancelled"),
            (4, Answer::ApprovePlan, "approved", "approved"),
        ] {
            let args = json!({
                "targetState": "awaitingConfirmation",
                "expectedRevision": expected_revision,
                "content": "# Plan\n\nVerify rollback checks."
            });
            let initial = if expected_revision == 0 {
                modern
                    .discard_tool_response("anywork_plan_transition", args.clone())
                    .await?;
                None
            } else {
                let client = if expected_revision == 2 {
                    &mut modern
                } else {
                    &mut *peer
                };
                Some(
                    client
                        .request(
                            "tools/call",
                            json!({
                                "name":"anywork_plan_transition", "arguments":args
                            }),
                        )
                        .await?,
                )
            };
            let AcpPendingInteraction::PlanConfirmation { id } =
                next_host_interaction(observer).await?
            else {
                anyhow::bail!("expected a Plan confirmation card");
            };
            let task_id = format!("task:{id}");
            let receipt = peer
                .completed_value("anywork_interaction_status", json!({}))
                .await?;
            if let Some(initial) = initial {
                ensure!(
                    initial["error"].is_null() && initial["result"]["isError"] != true,
                    "Plan submission failed: {initial}"
                );
                let initial = &initial["result"];
                match initial["resultType"].as_str() {
                    Some("input_required") => {
                        ensure!(
                            expected_revision == 2
                                && *initial
                                    == json!({"resultType":"input_required","requestState":id})
                        );
                    }
                    Some("task") => ensure!(
                        expected_revision == 2
                            && initial["taskId"] == task_id
                            && initial["status"] == "working"
                    ),
                    _ => {
                        ensure!(
                            expected_revision == 4,
                            "modern Plan submission omitted its request state or task: {initial}"
                        );
                        let value = &initial["structuredContent"]["result"];
                        if value["status"] == "running" {
                            ensure!(value["taskId"] == task_id);
                        } else {
                            ensure!(
                                *value == receipt,
                                "wrong Plan submission receipt: {initial}"
                            );
                        }
                    }
                }
            }
            if expected_revision < 4 {
                let resumed = modern
                    .request(
                        "tools/call",
                        json!({
                            "name":"anywork_plan_transition", "requestState":id
                        }),
                    )
                    .await?;
                ensure!(
                    resumed["result"]["structuredContent"]["result"] == receipt,
                    "requestState recheck did not observe the original Plan: {resumed}"
                );
            }
            ensure!(receipt["status"] == "pending" && receipt["interactionId"] == id);
            ensure!(receipt["submittedPlanRevision"] == expected_revision + 1);
            let pending_task = modern
                .request("tasks/get", json!({"taskId":task_id}))
                .await?;
            let pending_task: rmcp::model::GetTaskResult =
                serde_json::from_value(pending_task["result"].clone())?;
            ensure!(matches!(
                pending_task.task.payload,
                rmcp::model::TaskPayload::Working
            ));
            let persisted: Value = serde_json::from_slice(&tokio::fs::read(plan_file).await?)?;
            ensure!(persisted["revision"] == expected_revision + 1);
            let records = persisted["interactions"]
                .as_array()
                .context("saved ACP interactions")?;
            ensure!(records.last().context("saved Plan interaction")?["view"]["id"] == id);
            if expected_revision == 0 {
                ensure!(
                    runtime
                        .answer_acp_host_interaction(
                            target.clone(),
                            id.clone(),
                            Answer::RevisePlan {
                                feedback: "  ".into()
                            }
                        )
                        .await
                        .is_err()
                );
            }
            if expected_revision == 4 {
                owner.set_persistence_confirmation_blocked_for_test(true);
                owner.fail_next_install_confirmation();
                let failed = runtime
                    .answer_acp_host_interaction(target.clone(), id.clone(), answer.clone())
                    .await;
                let before_repair =
                    owner.interaction_status(Some(id.clone()), None, &CancellationToken::new());
                owner.set_persistence_confirmation_blocked_for_test(false);
                ensure!(
                    failed.is_err(),
                    "the injected post-replacement failure must reach the caller"
                );
                let installed = tokio::fs::read(plan_file).await?;
                let disk: Value = serde_json::from_slice(&installed)?;
                ensure!(disk["state"] == "approved" && disk["revision"] == 6);
                ensure!(before_repair.is_err());
                let conflicting = runtime
                    .answer_acp_host_interaction(
                        target.clone(),
                        id.clone(),
                        Answer::RevisePlan {
                            feedback: "A late conflicting click".into(),
                        },
                    )
                    .await;
                ensure!(conflicting.is_err());
                ensure!(tokio::fs::read(plan_file).await? == installed);
            }
            runtime
                .answer_acp_host_interaction(target.clone(), id.clone(), answer.clone())
                .await?;
            runtime
                .answer_acp_host_interaction(target.clone(), id.clone(), answer)
                .await?;
            let plan = peer
                .completed_value("anywork_plan_current", json!({}))
                .await?;
            ensure!(plan["state"] == expected_state && plan["revision"] == expected_revision + 2);
            let value = peer
                .completed_value("anywork_interaction_status", json!({"interactionId": id}))
                .await?;
            ensure!(
                value["decision"] == expected_decision
                    && value["planRevision"] == expected_revision + 2
            );
            let expected_task_status = if expected_decision == "cancelled" {
                "cancelled"
            } else {
                "succeeded"
            };
            let listed = peer
                .tool(
                    "anywork_list_tool_tasks",
                    json!({"toolId":"plan_transition"}),
                )
                .await?;
            ensure!(
                listed
                    .as_array()
                    .context("Plan task candidates")?
                    .iter()
                    .any(|task| {
                        task["taskId"] == task_id && task["status"] == expected_task_status
                    })
            );
            let waited = peer
                .completed_value(
                    "anywork_wait",
                    json!({"taskIds":[task_id],"timeoutMs":1000}),
                )
                .await?;
            ensure!(
                waited["timedOut"] == false && waited["tasks"][0]["status"] == expected_task_status
            );
            ensure!(peer.task_result(&task_id).await? == value);
            let task = modern
                .request("tasks/get", json!({"taskId":task_id}))
                .await?;
            let task: rmcp::model::GetTaskResult = serde_json::from_value(task["result"].clone())?;
            match (expected_decision, task.task.payload) {
                ("cancelled", rmcp::model::TaskPayload::Cancelled) => {
                    let partial = task
                        .meta
                        .context("standard cancellation lost the decision")?;
                    ensure!(
                        partial.0["io.anywork/partialResult"]["structuredContent"]["result"]
                            == value
                    );
                }
                (
                    "revisionRequested" | "approved",
                    rmcp::model::TaskPayload::Completed { result },
                ) => {
                    ensure!(result["structuredContent"]["result"] == value);
                }
                (_, observed) => anyhow::bail!("unexpected standard task payload: {observed:?}"),
            }
            if expected_revision < 4 {
                let final_result = modern
                    .request(
                        "tools/call",
                        json!({
                            "name":"anywork_plan_transition", "arguments":args, "requestState":id
                        }),
                    )
                    .await?;
                ensure!(final_result["result"]["structuredContent"]["result"] == value);
            }
            if expected_state == "revisionRequested" {
                ensure!(value["feedback"] == "Include rollback checks");
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod host_mcp_match {
    use std::collections::BTreeMap;

    use pl_acp::session::PermissionToolCall;
    use pl_agent_tool::ToolDefinition;

    use super::{HostBinding, inspect_host_mcp_meta, matches_host_mcp_tool_call, schema};

    fn catalog() -> BTreeMap<String, HostBinding> {
        let mut tools = BTreeMap::new();
        for name in ["list_agents", "wait_agent", "exec_command"] {
            let definition = ToolDefinition::text(name, "match catalog").expect("tool name");
            let projection = pl_studio_mcp::ToolProjection::prepare(
                &definition,
                pl_studio_mcp::JsonInput::Object,
                false,
            )
            .expect("tool projection");
            let declaration = projection.declaration().clone();
            let id = declaration.tool_id.clone();
            tools.insert(
                id,
                HostBinding {
                    declaration,
                    projection,
                    disposition: super::Disposition::Owned,
                    invoke: std::sync::Arc::new(|_, _, _, _| {
                        Box::pin(async { unreachable!("matcher catalog is not invoked") })
                    }),
                    close: Box::new(|| Box::pin(async { Ok(()) })),
                    closed: tokio::sync::Mutex::new(false),
                },
            );
        }
        tools
    }

    fn meta(value: serde_json::Value) -> schema::Meta {
        let mut meta = schema::Meta::new();
        for (key, item) in value.as_object().expect("meta object").clone() {
            meta.insert(key, item);
        }
        meta
    }

    #[test]
    fn matches_only_structural_host_tool_identity() {
        let tools = catalog();
        let listed = meta(serde_json::json!({
            "mcp": {"server": "anywork", "tool": "anywork_list_agents"},
            "is_mcp_tool_call": true,
        }));
        let waiting = meta(serde_json::json!({
            "mcp": {"server": "anywork", "tool": "anywork_wait_agent"},
            "is_mcp_tool_call": true,
        }));
        let flag_only = meta(serde_json::json!({"is_mcp_tool_call": true}));
        let other_server = meta(serde_json::json!({
            "mcp": {"server": "other", "tool": "anywork_list_agents"},
            "is_mcp_tool_call": true,
        }));
        let unknown_tool = meta(serde_json::json!({
            "mcp": {"server": "anywork", "tool": "anywork_unknown"},
            "is_mcp_tool_call": true,
        }));
        let rejected_flag = meta(serde_json::json!({
            "mcp": {"server": "anywork", "tool": "anywork_list_agents"},
            "is_mcp_tool_call": false,
        }));
        let cases = [
            (None, Some(&listed), true, "omitted name with host meta"),
            (
                Some("mcp_anywork_anywork_list_agents"),
                None,
                true,
                "antigravity separator",
            ),
            (
                Some("mcp__anywork__anywork_list_agents"),
                None,
                true,
                "claude separator",
            ),
            (
                Some("mcp:anywork:anywork_list_agents"),
                None,
                true,
                "colon separator",
            ),
            (
                Some("mcp/anywork/anywork_list_agents"),
                None,
                true,
                "slash separator",
            ),
            (
                Some("mcp.anywork.anywork_list_agents"),
                None,
                true,
                "dot separator",
            ),
            (
                Some("mcp-anywork-anywork_list_agents"),
                None,
                true,
                "hyphen separator",
            ),
            (
                Some("anywork_anywork_list_agents"),
                None,
                true,
                "server prefix",
            ),
            (
                Some("mcp_anywork_anywork_list_agents"),
                Some(&listed),
                true,
                "consistent name and meta",
            ),
            (
                Some("mcp_anywork_anywork_list_agents"),
                Some(&flag_only),
                true,
                "true flag without mcp object",
            ),
            (None, None, false, "absent identity"),
            (Some("anywork_list_agents"), None, false, "bare tool name"),
            (
                Some("mcp_anywork_anywork_list_agents_extra"),
                None,
                false,
                "trailing suffix",
            ),
            (
                Some("mcp_other_anywork_list_agents"),
                None,
                false,
                "other server in name",
            ),
            (None, Some(&other_server), false, "other server in meta"),
            (
                Some("mcp_anywork_anywork_unknown"),
                None,
                false,
                "unknown tool in name",
            ),
            (None, Some(&unknown_tool), false, "unknown tool in meta"),
            (
                Some("mcp_anywork_anywork_list_agents"),
                Some(&rejected_flag),
                false,
                "false mcp flag rejects a valid name",
            ),
            (
                Some("mcp_anywork_anywork_list_agents"),
                Some(&waiting),
                false,
                "name and meta tool mismatch",
            ),
            (
                Some("bash"),
                Some(&listed),
                false,
                "disallowed name with valid meta",
            ),
        ];
        for (name, meta, expected, label) in cases {
            assert_eq!(
                matches_host_mcp_tool_call(PermissionToolCall { name, meta }, &tools),
                expected,
                "{label}"
            );
        }
        assert!(
            matches!(
                inspect_host_mcp_meta(&listed, &tools),
                super::MetaMcpMatch::Matched("anywork_list_agents")
            ),
            "meta match must return the catalog tool, not the display title"
        );
    }
}

#[cfg(test)]
mod future_sizes {
    use super::*;
    use crate::thread_assembler::agent_wait::WaitAgentRequest;
    use pl_tool::collaboration::thread::{AgentCloseOptions, AgentControlHost, AgentSpawn};
    use rmcp::{RoleServer, ServerHandler, model::CallToolRequestParams, service::RequestContext};

    fn bounded<Input, F: std::future::Future + std::marker::Send>(
        _: impl FnOnce(Input) -> F,
    ) -> usize {
        std::mem::size_of::<F>()
    }

    #[test]
    fn host_mcp_handler_future_sizes() {
        bounded(
            |(handler, value, context): (&'static Handler, Value, AgentCallContext)| {
                handler.invoke_domain("anywork_wait_agent", value, context, None)
            },
        );
        let request = bounded(
            |(handler, request, context): (
                &'static HostMcpService<Handler>,
                CallToolRequestParams,
                RequestContext<RoleServer>,
            )| handler.call_tool(request, context),
        );
        bounded(
            |(host, context, request): (&'static StudioAgentHost, AgentCallContext, AgentSpawn)| {
                host.spawn(context, request)
            },
        );
        bounded(|(host, context): (&'static StudioAgentHost, AgentCallContext)| host.list(context));
        bounded(
            |(host, context): (&'static StudioAgentHost, AgentCallContext)| {
                host.close(context, "child", AgentCloseOptions::default())
            },
        );
        bounded(
            |(host, context, request): (
                &'static StudioAgentHost,
                AgentCallContext,
                WaitAgentRequest,
            )| { host.wait_agent(context, request) },
        );
        bounded(
            |(host, context, request): (
                &'static StudioAgentHost,
                AgentCallContext,
                crate::ListDelegationModelsRequest,
            )| host.list_delegation_models(context, request),
        );
        bounded(
            |(host, context, request): (
                &'static StudioAgentHost,
                AgentCallContext,
                crate::GetDelegationModelsRequest,
            )| host.get_delegation_models(context, request),
        );
        assert!(request <= 16 * 1024, "tool request inlines {request} bytes");
    }
}

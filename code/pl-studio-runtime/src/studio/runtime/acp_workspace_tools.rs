//! Workspace and skill tools over ordinary authors and the original ACP execution owner.
mod read;
mod task_contract;

use super::acp_host_mcp::{HostBinding, HostHandle, attach_binding, prepare_binding};
use crate::studio::thread_factory::PreparedAcpWorkspace;
use crate::tool_json::{JsonToolInput, json_output};
use any_agent::{
    context::{OpaquePayload, ResourceReader, ResourceReference},
    thread::{
        cold::{OutputRepair, OutputRetryOutcome, OutputStorageFault},
        task::TaskStatus,
    },
    tool::{
        ToolOutput,
        opaque::ToolError,
        task::{ExecutionIdentity, ExecutionSnapshot, ExecutionTasks},
    },
};
use anyhow::Result;
use futures::future::BoxFuture;
use pl_agent_tool::{Tool, ToolDefinition};
use pl_studio_mcp::{HostContent, HostResult};
use pl_tool::{
    collaboration::control::{AgentCallContext, ControlError},
    invocation::{CommandTask, CommandTaskAccess, WorkspaceInvocation},
    task_control::TaskStatusView,
};
use std::{
    collections::BTreeMap,
    sync::{Arc, Mutex, Weak},
    time::Duration,
};
use task_contract::{QueryOutput, ResultPage, WaitInput, WaitOutput};
use tokio::sync::watch;
use tokio_util::sync::CancellationToken;

use crate::thread_assembler::host_workspace_tools::{
    HostJsonInput, HostToolDomain as OperationDomain, HostToolMetadata, HostWorkspaceSink,
};

#[derive(Clone)]
struct InvocationPolicy {
    domain: OperationDomain,
    authorization: Option<any_agent::tool::opaque::ToolAuthorization>,
    records_skill_view: bool,
}

#[derive(Debug, thiserror::Error)]
#[error("tool permission denied: {0}")]
struct WorkspacePermissionDenied(&'static str);

struct Completion {
    status: TaskStatus,
    retention: tokio::sync::Mutex<Retention>,
    archive_error: Option<String>,
}
struct Retention {
    reference: Option<ResourceReference>,
    pending: Option<Arc<[u8]>>,
}

pub(super) struct WorkspaceTools {
    thread_id: String,
    pub(super) binding: PreparedAcpWorkspace,
    commands: crate::thread_assembler::host_workspace_tools::CommandProcesses,
    workspace_authorization: any_agent::tool::opaque::ToolAuthorization,
    capabilities: pl_tool::workspace::ToolCapabilityConfig,
    permission_mode: crate::approval::PermissionMode,
    tasks: ExecutionTasks<Completion>,
    closed: CancellationToken,
    active_skills: watch::Sender<Vec<String>>,
    faults: Mutex<Vec<Arc<OutputStorageFault>>>,
    repairs: Mutex<Vec<OutputRepair>>,
    transfer_progress: Mutex<BTreeMap<String, crate::studio::transfer::ProgressView>>,
    foreground_handoff_timeout: Duration,
}
impl std::fmt::Debug for WorkspaceTools {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("AcpWorkspaceTools")
            .field("tasks", &self.tasks)
            .finish_non_exhaustive()
    }
}

impl WorkspaceTools {
    pub(super) fn ask_user_enabled(&self) -> bool {
        self.capabilities.ask_user
    }

    pub(super) fn new(
        thread_id: String,
        binding: PreparedAcpWorkspace,
        config: &crate::config::StudioConfig,
    ) -> Arc<Self> {
        Self::new_with_handoff(thread_id, binding, config, Duration::from_secs(1))
    }

    #[cfg(all(test, target_os = "linux"))]
    pub(super) fn new_with_handoff_timeout(
        thread_id: String,
        binding: PreparedAcpWorkspace,
        config: &crate::config::StudioConfig,
        foreground_handoff_timeout: Duration,
    ) -> Arc<Self> {
        Self::new_with_handoff(thread_id, binding, config, foreground_handoff_timeout)
    }

    fn new_with_handoff(
        thread_id: String,
        binding: PreparedAcpWorkspace,
        config: &crate::config::StudioConfig,
        foreground_handoff_timeout: Duration,
    ) -> Arc<Self> {
        Arc::new(Self {
            thread_id,
            binding,
            commands: Arc::new(pl_tool::command::CommandProcessManager::unbound()),
            workspace_authorization: any_agent::tool::opaque::ToolAuthorization::unique(),
            capabilities: config.runtime.tool_capabilities.clone(),
            permission_mode: config.runtime.permission_mode,
            tasks: ExecutionTasks::default(),
            closed: CancellationToken::new(),
            active_skills: watch::Sender::new(Vec::new()),
            faults: Mutex::new(Vec::new()),
            repairs: Mutex::new(Vec::new()),
            transfer_progress: Mutex::new(BTreeMap::new()),
            foreground_handoff_timeout,
        })
    }

    pub(super) fn stop(&self) {
        self.tasks.stop_admission();
        // Transfer checks distinguish this owner-level stop from an individual
        // task cancellation and drain their current helper operation.
        self.closed.cancel();
        self.workspace_authorization.revoke();
        self.tasks.cancel_all();
    }

    pub(super) fn subscribe_active_skills(&self) -> watch::Receiver<Vec<String>> {
        self.active_skills.subscribe()
    }

    fn record_skill_view(&self, output: ToolOutput) -> Result<ToolOutput, ToolError> {
        let name = match pl_tool::skill::loaded_skill_name(output.data()) {
            Ok(name) => name,
            Err(error) => return Err(ToolError::new(error).with_output(output)),
        };
        if let Some(name) = name {
            self.active_skills.send_if_modified(|skills| {
                if self.closed.is_cancelled()
                    || skills.iter().any(|skill| skill.eq_ignore_ascii_case(&name))
                {
                    return false;
                }
                skills.push(name);
                skills.sort_unstable();
                true
            });
        }
        Ok(output)
    }

    /// Runs under the original AcpResources cleanup join; a failed retry keeps this same owner.
    pub(super) async fn close(&self) -> Result<()> {
        self.stop();
        self.tasks.join().await;
        self.commands.close().await;
        let lsp_closed = match &self.binding.lsp {
            Some(lsp) => lsp.lease.close().await,
            None => Ok(()),
        };
        let faults = self
            .faults
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone();
        for fault in faults {
            if let Some(obligation) = &fault.obligation {
                match obligation.retry().await? {
                    OutputRetryOutcome::Stored => {}
                    OutputRetryOutcome::StoredWithRepair(repair) => {
                        self.repairs
                            .lock()
                            .unwrap_or_else(std::sync::PoisonError::into_inner)
                            .push(repair);
                    }
                    OutputRetryOutcome::Unsupported => {
                        anyhow::bail!("command output retention is still pending")
                    }
                }
                let identity = obligation.identity();
                self.faults
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner)
                    .retain(|fault| {
                        fault
                            .obligation
                            .as_ref()
                            .is_none_or(|owed| owed.identity() != identity)
                    });
            }
        }
        for task in self.tasks.list() {
            let (_, lease) = self.tasks.get(&task.identity.task_id)?;
            if let Some(Ok(completion)) = lease.result() {
                let mut retention = completion.retention.lock().await;
                if let Some(bytes) = &retention.pending {
                    retention.reference = Some(
                        self.binding
                            .store
                            .retain_bytes(bytes.clone(), "application/json")
                            .await?,
                    );
                    retention.pending = None;
                }
            }
        }
        lsp_closed?;
        Ok(())
    }

    pub(super) async fn bind(
        self: &Arc<Self>,
        tools: &mut BTreeMap<String, HostBinding>,
    ) -> Result<()> {
        use crate::thread_assembler::{
            StudioCommandBinding, StudioGitBinding, host_workspace_tools as family,
        };
        use pl_tool::execution_domain::{ExecutionDomainLease, ThreadExecutionDomains};
        let workspace = &self.binding.workspace;
        let mut sink = McpWorkspaceSink {
            owner: self.clone(),
            tools,
        };
        let execution = self.binding.execution.clone();
        let remote = self.binding.remote.as_ref();
        let endpoint = crate::studio::worktree::worktree_lease::WorkspaceEndpoint::from_profile(
            remote.map(|binding| binding.profile.as_ref()),
        );
        let mut lease = ExecutionDomainLease::new(
            execution.clone(),
            crate::hash::canonical_json_hash(&serde_json::json!(endpoint)),
            workspace.workspace().session_files().cloned(),
        )
        .with_authorization(self.workspace_authorization.clone())
        .with_patch_capability(
            self.capabilities
                .workspace_files
                .then(|| workspace.workspace().mutability()),
        );
        if self.capabilities.exec {
            lease = lease.with_executor_commands(
                self.binding.environment.clone(),
                Default::default(),
                Arc::new(self.binding.store.command_archive(
                    Arc::new(execution.files()),
                    self.binding.host_scratch.clone(),
                )),
            );
        }
        let domains = ThreadExecutionDomains::single(
            workspace.clone(),
            lease,
            "Workspace",
            Some(if remote.is_some() { "ssh" } else { "local" }.into()),
        );
        let resources = family::workspace(
            &mut sink,
            StudioCommandBinding {
                execution,
                domains: Arc::new(domains),
            },
            &self.capabilities,
            Some(self.commands.clone()),
        )?;
        if self.capabilities.workspace_files
            && let Some(transfer) = &self.binding.transfer
        {
            let mut transfer = transfer.clone();
            transfer.shutdown = self.closed.clone();
            family::transfer(&mut sink, transfer, self.workspace_authorization.clone())?;
        }
        family::git(
            &mut sink,
            self.capabilities.git,
            StudioGitBinding {
                config: pl_tool::git::GitWorkspaceConfig::local(workspace.root().to_owned())
                    .with_native_credentials(),
                backend: Arc::new(self.binding.execution.git()),
                credentials: Arc::new(pl_tool::git::NoGitCredentialProvider),
                kinds: pl_tool::git::GitToolKind::all().to_vec(),
                authorization: workspace.authorization(),
            },
        )?;
        if let Some((catalog, sources)) = &self.binding.skills {
            family::skills(&mut sink, self.capabilities.skills, sources.clone())?;
            family::local_skill_management(
                &mut sink,
                self.capabilities.skills,
                self.binding.remote.is_none(),
                catalog.clone(),
                workspace.clone(),
            )?;
        }
        if let Some(lsp) = &self.binding.lsp {
            family::lsp(
                &mut sink,
                self.capabilities.lsp,
                lsp.registry.clone(),
                lsp.paths.clone(),
                family::LspReadiness::IncludePending,
            )
            .await?;
        }
        if self.capabilities.workspace_files {
            read::bind(self, resources.files, sink.tools)?;
        }
        self.bind_task_tools(sink.tools)?;
        Ok(())
    }

    fn bind_task_tools(self: &Arc<Self>, tools: &mut BTreeMap<String, HostBinding>) -> Result<()> {
        let mut sink = McpTaskTools { owner: self, tools };
        crate::thread_assembler::host_task_tools::list(&mut sink)?;
        crate::thread_assembler::host_task_tools::controls(&mut sink)?;
        Ok(())
    }

    async fn authorize(
        &self,
        name: &str,
        input: &OpaquePayload,
        domain: OperationDomain,
    ) -> Result<any_agent::tool::execution_policy::ExecutionGrant, ToolError> {
        use any_agent::tool::execution_policy::ExecutionGrant;
        if matches!(domain, OperationDomain::Skill | OperationDomain::Transfer) {
            // These authors check their own host-authorized endpoints.
            return Ok(ExecutionGrant::default());
        }
        if self.binding.remote.is_some() {
            return crate::thread_assembler::authorize_remote_workspace(
                name,
                input,
                self.permission_mode,
                self.binding.workspace.root(),
            )
            .await;
        }
        if crate::thread_assembler::execution_routes_authorize(name, input)? {
            return Ok(ExecutionGrant::default());
        }
        let may_escape = self
            .binding
            .workspace
            .workspace()
            .boundary()
            .allows_host_paths();
        if self.permission_mode == crate::approval::PermissionMode::FullAccess {
            return Ok(if may_escape {
                ExecutionGrant::default().with_capability(pl_tool::approval::HOST_WORKSPACE_ACCESS)
            } else {
                ExecutionGrant::default()
            });
        }
        let root = self.binding.workspace.root().to_owned();
        let tool_name = name.to_owned();
        let raw = input.content().to_owned();
        let assessment =
            tokio::task::spawn_blocking(move || pl_tool::approval::assess(&tool_name, &raw, &root))
                .await
                .map_err(ToolError::new)?;
        if !assessment.requested_access.allows_external() {
            return Ok(ExecutionGrant::default());
        }
        let error = WorkspacePermissionDenied(if may_escape {
            "ACP has no Native approval/review owner for external workspace access"
        } else {
            "the assigned workspace is confined"
        });
        Err(ToolError::new(error))
    }

    async fn invoke(
        self: Arc<Self>,
        context: AgentCallContext,
        name: String,
        input: OpaquePayload,
        policy: InvocationPolicy,
        operation: Arc<HostHandle<WorkspaceInvocation>>,
    ) -> Result<HostResult, ControlError> {
        let identity = ExecutionIdentity::new(context.call_id.clone(), name.clone());
        let task_id = identity.task_id.clone();
        let cancellation = self.closed.child_token();
        let observer = context.cancellation;
        if observer.is_cancelled() {
            return Err(ControlError::Closed);
        }
        let owner = self.clone();
        let running_task = task_id.clone();
        let invocation = WorkspaceInvocation {
            owner_id: self.thread_id.clone(),
            call_id: context.call_id,
            cancellation: cancellation.clone(),
            grant: Default::default(),
            tasks: Some(Arc::new(TaskPort {
                owner: Arc::downgrade(&self),
                current: task_id.clone(),
                authorization: policy.authorization.clone(),
                cancellation: cancellation.clone(),
            })),
        };
        let lease = self
            .tasks
            .start(identity, cancellation, async move {
                let output = async {
                    let mut invocation = invocation;
                    if policy
                        .authorization
                        .as_ref()
                        .is_some_and(|authorization| !authorization.is_active())
                    {
                        return Err(ToolError::new(
                            any_agent::thread::ThreadError::ToolPermissionRevoked,
                        ));
                    }
                    invocation.grant = owner.authorize(&name, &input, policy.domain).await?;
                    let output = operation
                        .execute(input, invocation)
                        .await
                        .and_then(super::acp_host_mcp::data_output)?;
                    if policy.records_skill_view {
                        owner.record_skill_view(output)
                    } else {
                        Ok(output)
                    }
                }
                .await;
                if let Err(error) = &output
                    && let Some(fault) = error.source.downcast_ref::<OutputStorageFault>()
                {
                    owner.record_fault(Arc::new(fault.clone()));
                }
                let status = match &output {
                    Ok(_) => TaskStatus::Succeeded,
                    Err(error)
                        if matches!(
                            error
                                .source
                                .downcast_ref::<any_agent::thread::ThreadError>(),
                            Some(any_agent::thread::ThreadError::Cancelled)
                        ) =>
                    {
                        TaskStatus::Cancelled
                    }
                    Err(_) => TaskStatus::Failed,
                };
                let reply = super::acp_host_mcp::host_result(output);
                owner
                    .transfer_progress
                    .lock()
                    .expect("ACP transfer progress")
                    .remove(&running_task);
                // Encoding these fixed JSON values is infallible; no operation can be replayed here.
                let bytes: Arc<[u8]> = serde_json::to_vec(&reply).expect("JSON host result").into();
                let (stored, archive_error) = match owner
                    .binding
                    .store
                    .retain_bytes(bytes.clone(), "application/json")
                    .await
                {
                    Ok(reference) => (Some(reference), None),
                    Err(error) => (None, Some(error.to_string())),
                };
                let pending = stored.is_none().then_some(bytes);
                Completion {
                    status: if archive_error.is_some() {
                        TaskStatus::Failed
                    } else {
                        status
                    },
                    retention: tokio::sync::Mutex::new(Retention {
                        reference: stored,
                        pending,
                    }),
                    archive_error,
                }
            })
            .map_err(ControlError::service)?;
        tokio::select! {
            output = lease.wait() => {
                let output = output.map_err(ControlError::service)?;
                let bytes = self.result_bytes(&output, observer.clone()).await.map_err(|error| ControlError::Service(error.into_boxed_dyn_error()))?;
                let reply: HostResult = serde_json::from_slice(&bytes).map_err(ControlError::service)?;
                if let Some(error) = &output.archive_error {
                    return Ok(HostResult {
                        result: reply.result.with_appended_content(HostContent::Text(format!(
                            "Result archive failed for task {task_id}: {error}. The observed result is retained by this owner; query the same task with anywork_get_tool_task. Do not repeat the operation."
                        ))),
                        is_error: true,
                    });
                }
                Ok(reply)
            },
            _ = observer.cancelled() => Err(ControlError::Closed),
            _ = tokio::time::sleep(self.foreground_handoff_timeout) => Ok(HostResult::json(
                serde_json::json!({"taskId":task_id,"status":"running","message":"Execution is owned by this instance; observe with anywork_wait and anywork_get_tool_task."}), false,
            )),
        }
    }

    fn status(&self, task: &ExecutionSnapshot) -> TaskStatus {
        if !task.finished {
            return TaskStatus::Running;
        }
        match self
            .tasks
            .get(&task.identity.task_id)
            .ok()
            .and_then(|(_, lease)| lease.result())
        {
            None => TaskStatus::Running,
            Some(Ok(result)) => result.status,
            Some(Err(_)) => TaskStatus::Failed,
        }
    }
    fn view(&self, task: &ExecutionSnapshot) -> TaskStatusView {
        TaskStatusView {
            task_id: task.identity.task_id.clone(),
            tool_id: task.identity.tool_id.clone(),
            status: self.status(task),
            cancel_requested: task.cancel_requested,
        }
    }
    async fn control(
        &self,
        operation: &str,
        value: serde_json::Value,
        cancellation: CancellationToken,
    ) -> Result<serde_json::Value> {
        use pl_tool::task_control::{CancelTaskInput, ListTasksInput, QueryTaskInput};
        match operation {
            "list" => {
                let _: ListTasksInput = serde_json::from_value(value)?;
                Ok(serde_json::to_value(
                    self.tasks
                        .list()
                        .iter()
                        .map(|task| self.view(task))
                        .collect::<Vec<_>>(),
                )?)
            }
            "wait" => {
                let input: WaitInput = serde_json::from_value(value)?;
                let timeout = input.timeout_ms.unwrap_or(60_000);
                anyhow::ensure!(
                    (1..=300_000).contains(&timeout),
                    "wait timeout must be between 1 and 300000 milliseconds"
                );
                let (tasks, timed_out) = self
                    .tasks
                    .wait(
                        &input.task_ids,
                        Duration::from_millis(timeout),
                        cancellation,
                    )
                    .await?;
                Ok(serde_json::to_value(WaitOutput {
                    tasks: tasks.iter().map(|task| self.view(task)).collect(),
                    timed_out,
                })?)
            }
            "cancel" => {
                let input: CancelTaskInput = serde_json::from_value(value)?;
                Ok(
                    serde_json::json!({"taskId":input.task_id,"cancellation":self.tasks.cancel(&input.task_id)?}),
                )
            }
            "get" => {
                let input: QueryTaskInput = serde_json::from_value(value)?;
                let (mut task, lease) = self.tasks.get(&input.task_id)?;
                let result = lease.result();
                task.finished = result.is_some();
                let mut value = QueryOutput {
                    task: self.view(&task),
                    transfer_progress: self
                        .transfer_progress
                        .lock()
                        .expect("ACP transfer progress")
                        .get(&input.task_id)
                        .cloned(),
                    result: None,
                    archive_error: None,
                    output_repairs: Vec::new(),
                };
                if let Some(start) = input.result_cursor
                    && let Some(result) = result
                {
                    let result = result?;
                    let bytes = self.result_bytes(&result, cancellation).await?;
                    let text = std::str::from_utf8(&bytes)?;
                    anyhow::ensure!(
                        start <= text.len() && text.is_char_boundary(start),
                        "invalid UTF-8 result cursor"
                    );
                    let mut end = start.saturating_add(8192).min(text.len());
                    while !text.is_char_boundary(end) {
                        end -= 1;
                    }
                    value.result = Some(ResultPage {
                        format: "pl.host.tool-result".into(),
                        version: 1,
                        content: text[start..end].to_owned(),
                        total_bytes: text.len(),
                        next_cursor: (end < text.len()).then_some(end),
                    });
                    value.archive_error = result.archive_error.clone();
                }
                let repairs = self
                    .repairs
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner)
                    .iter()
                    .filter(|repair| repair.call_id == task.identity.call_id)
                    .map(task_contract::RepairView::from)
                    .collect::<Vec<_>>();
                value.output_repairs = repairs;
                Ok(serde_json::to_value(value)?)
            }
            _ => anyhow::bail!("unknown task control binding"),
        }
    }
    async fn result_bytes(
        &self,
        completion: &Completion,
        cancellation: CancellationToken,
    ) -> Result<Arc<[u8]>> {
        let retention = completion.retention.lock().await;
        match &retention.reference {
            Some(reference) => Ok(self
                .binding
                .store
                .read(reference.clone(), cancellation)
                .await?),
            None => retention
                .pending
                .clone()
                .ok_or_else(|| anyhow::anyhow!("original task result is unavailable")),
        }
    }
    fn record_fault(&self, fault: Arc<OutputStorageFault>) {
        if let Some(obligation) = &fault.obligation {
            let mut faults = self
                .faults
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            if !faults.iter().any(|known| {
                known
                    .obligation
                    .as_ref()
                    .is_some_and(|known| known.identity() == obligation.identity())
            }) {
                faults.push(fault);
            }
        }
    }
}

struct McpWorkspaceSink<'a> {
    owner: Arc<WorkspaceTools>,
    tools: &'a mut BTreeMap<String, HostBinding>,
}

impl HostWorkspaceSink for McpWorkspaceSink<'_> {
    type Prepared = (pl_studio_mcp::ToolProjection, String, InvocationPolicy);
    type Error = anyhow::Error;

    fn prepare(
        &mut self,
        definition: &ToolDefinition,
        metadata: HostToolMetadata,
    ) -> Result<Self::Prepared> {
        let input = match metadata.json_input {
            HostJsonInput::Object => pl_studio_mcp::JsonInput::Object,
            HostJsonInput::Value => pl_studio_mcp::JsonInput::Value,
        };
        Ok((
            prepare_binding(self.tools, definition, input, false)?,
            definition.name().to_owned(),
            InvocationPolicy {
                domain: metadata.domain,
                authorization: metadata.authorization,
                records_skill_view: metadata.records_skill_view,
            },
        ))
    }

    fn attach<T>(&mut self, (projection, name, policy): Self::Prepared, author: T)
    where
        T: Tool<
                Input = OpaquePayload,
                Context = WorkspaceInvocation,
                Output = ToolOutput,
                Error = ToolError,
            >,
    {
        let owner = self.owner.clone();
        attach_binding(
            self.tools,
            projection,
            author,
            move |handle, host, input, context| {
                let owner = owner.clone();
                let name = name.clone();
                let policy = policy.clone();
                Box::pin(async move {
                    host.authorize_workspace_call(&context).await?;
                    owner.invoke(context, name, input, policy, handle).await
                })
            },
        );
    }
}

struct McpTaskTools<'a> {
    owner: &'a Arc<WorkspaceTools>,
    tools: &'a mut BTreeMap<String, HostBinding>,
}

impl McpTaskTools<'_> {
    fn add(&mut self, definition: ToolDefinition, operation: &'static str) -> Result<()> {
        let definition = task_contract::definition(definition, operation)?;
        let projection = prepare_binding(
            self.tools,
            &definition,
            pl_studio_mcp::JsonInput::Object,
            true,
        )?;
        let author = WorkspaceTaskTool {
            definition,
            owner: Arc::downgrade(self.owner),
            operation,
        };
        super::acp_host_mcp::attach_direct(self.tools, projection, author);
        Ok(())
    }
}

impl crate::thread_assembler::host_task_tools::HostTaskSink for McpTaskTools<'_> {
    type Error = anyhow::Error;
    fn list(
        &mut self,
        prepared: pl_tool::binding::PreparedNativeTool<pl_tool::task_control::ListTasksTool>,
    ) -> Result<()> {
        self.add(prepared.definition().clone(), "list")
    }
    fn control(
        &mut self,
        definition: ToolDefinition,
        kind: pl_tool::task_control::TaskControlKind,
    ) -> Result<()> {
        let operation = match kind {
            pl_tool::task_control::TaskControlKind::Wait => "wait",
            pl_tool::task_control::TaskControlKind::Query => "get",
            pl_tool::task_control::TaskControlKind::Cancel => "cancel",
        };
        self.add(definition, operation)
    }
}

struct WorkspaceTaskTool {
    definition: ToolDefinition,
    owner: Weak<WorkspaceTools>,
    operation: &'static str,
}

impl Tool for WorkspaceTaskTool {
    type Input = OpaquePayload;
    type Context = AgentCallContext;
    type Output = ToolOutput;
    type Error = ToolError;

    fn definition(&self) -> &ToolDefinition {
        &self.definition
    }

    async fn execute(
        &self,
        input: OpaquePayload,
        context: AgentCallContext,
    ) -> Result<ToolOutput, ToolError> {
        let input = JsonToolInput::new(&input)?;
        let owner = self
            .owner
            .upgrade()
            .ok_or_else(|| ToolError::new(any_agent::thread::ThreadError::Closed))?;
        let value = owner
            .control(self.operation, input.decode()?, context.cancellation)
            .await
            .map_err(|error| ToolError::new(ControlError::Service(error.into_boxed_dyn_error())))?;
        json_output(&value)
    }
}

#[derive(Debug)]
struct TaskPort {
    owner: Weak<WorkspaceTools>,
    current: String,
    authorization: Option<any_agent::tool::opaque::ToolAuthorization>,
    cancellation: CancellationToken,
}
impl CommandTaskAccess for TaskPort {
    fn validate_execution(&self) -> BoxFuture<'_, Result<(), ToolError>> {
        Box::pin(async move {
            let owner = self
                .owner
                .upgrade()
                .ok_or_else(|| ToolError::new(any_agent::thread::ThreadError::Closed))?;
            if self.cancellation.is_cancelled() || owner.closed.is_cancelled() {
                return Err(ToolError::new(any_agent::thread::ThreadError::Cancelled));
            }
            if self
                .authorization
                .as_ref()
                .is_some_and(|authorization| !authorization.is_active())
            {
                return Err(ToolError::new(
                    any_agent::thread::ThreadError::ToolPermissionRevoked,
                ));
            }
            Ok(())
        })
    }
    fn wait_until_unavailable<'a>(
        &'a self,
        receipt: &'a str,
    ) -> BoxFuture<'a, Result<CommandTask, ToolError>> {
        Box::pin(async move {
            let owner = self
                .owner
                .upgrade()
                .ok_or_else(|| ToolError::new(any_agent::thread::ThreadError::Closed))?;
            owner
                .tasks
                .observe_stop(receipt)
                .await
                .map_err(ToolError::new)?;
            self.get(receipt)
        })
    }
    fn current_receipt(&self) -> Option<String> {
        self.owner
            .upgrade()?
            .tasks
            .get(&self.current)
            .ok()
            .map(|_| self.current.clone())
    }
    fn get(&self, receipt: &str) -> Result<CommandTask, ToolError> {
        let owner = self
            .owner
            .upgrade()
            .ok_or_else(|| ToolError::new(any_agent::thread::ThreadError::Closed))?;
        let (task, _) = owner.tasks.get(receipt).map_err(ToolError::new)?;
        Ok(CommandTask {
            task_id: task.identity.task_id.clone(),
            call_id: task.identity.call_id.clone(),
            tool_id: task.identity.tool_id.clone(),
            status: owner.status(&task),
            cancel_requested: task.cancel_requested,
        })
    }
    fn report_output(
        &self,
        update: any_agent::model::ToolProgressUpdate,
    ) -> BoxFuture<'_, Result<(), ToolError>> {
        Box::pin(async move {
            if let any_agent::model::ToolProgressUpdate::Replace { part, text } = update
                && part.as_ref() == crate::studio::transfer::PROGRESS_PART
                && let Some(owner) = self.owner.upgrade()
            {
                let progress = serde_json::from_str(&text).map_err(ToolError::new)?;
                owner
                    .transfer_progress
                    .lock()
                    .expect("ACP transfer progress")
                    .insert(self.current.clone(), progress);
            }
            Ok(())
        })
    }
    fn report_storage_fault(
        &self,
        fault: Arc<OutputStorageFault>,
    ) -> BoxFuture<'_, Result<(), ToolError>> {
        Box::pin(async move {
            let owner = self
                .owner
                .upgrade()
                .ok_or_else(|| ToolError::new(any_agent::thread::ThreadError::Closed))?;
            owner.record_fault(fault);
            Ok(())
        })
    }
}

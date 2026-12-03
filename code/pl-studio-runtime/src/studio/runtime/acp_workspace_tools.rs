//! Workspace and skill tools over ordinary authors and the original ACP execution owner.
mod command;
mod display;
mod execution;
mod read;
pub(super) mod task_contract;

use super::acp_host_mcp::{HostBinding, attach_workspace, prepare_binding};
use crate::studio::thread_factory::PreparedAcpWorkspace;
use any_agent::{
    context::OpaquePayload,
    thread::cold::{OutputRepair, OutputRetryOutcome, OutputStorageFault},
    tool::{ToolOutput, opaque::ToolError, task::ExecutionTasks},
};
use anyhow::Result;
use execution::Completion;
use futures::future::BoxFuture;
use pl_agent_tool::{Tool, ToolDefinition};
use pl_studio_mcp::HostResult;
use pl_tool::invocation::{CommandTask, CommandTaskAccess, WorkspaceInvocation};
use std::{
    collections::BTreeMap,
    sync::{Arc, Mutex, Weak},
    time::{Duration, SystemTime},
};
use tokio::sync::watch;
use tokio_util::sync::CancellationToken;

use crate::thread_assembler::host_workspace_tools::{
    HostJsonInput, HostToolDomain as OperationDomain, HostToolMetadata, HostWorkspaceSink,
};

#[derive(Clone)]
struct InvocationPolicy {
    domain: OperationDomain,
    authorization: Option<any_agent::tool::opaque::ToolAuthorization>,
}

#[derive(Debug, thiserror::Error)]
#[error("tool permission denied: {0}")]
struct WorkspacePermissionDenied(&'static str);

pub(super) struct WorkspaceTools {
    thread_id: String,
    pub(super) binding: PreparedAcpWorkspace,
    commands: crate::thread_assembler::host_workspace_tools::CommandProcesses,
    workspace_authorization: any_agent::tool::opaque::ToolAuthorization,
    capabilities: pl_tool::workspace::ToolCapabilityConfig,
    permission_mode: crate::approval::PermissionMode,
    tasks: ExecutionTasks<Completion>,
    // Supplemental timing for the live owner's tasks. ExecutionTasks owns all execution state.
    admitted_at: Mutex<BTreeMap<String, SystemTime>>,
    pub(in crate::studio::runtime) closed: CancellationToken,
    active_skills: watch::Sender<Vec<String>>,
    faults: Mutex<Vec<Arc<OutputStorageFault>>>,
    repairs: Mutex<Vec<OutputRepair>>,
    transfer_progress: Mutex<BTreeMap<String, Option<crate::studio::transfer::ProgressView>>>,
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
            admitted_at: Mutex::default(),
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
        self.commands.stop_and_join().await;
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
        self.retry_result_archives().await?;
        lsp_closed?;
        self.commands.close().await;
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
            self.commands.clone(),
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
            display::bind(resources.files.clone(), &mut sink)?;
            read::bind(resources.files, &mut sink)?;
        }
        Ok(())
    }

    async fn authorize(
        &self,
        name: &str,
        input: &OpaquePayload,
        domain: OperationDomain,
    ) -> Result<any_agent::tool::execution_policy::ExecutionGrant, ToolError> {
        use any_agent::tool::execution_policy::ExecutionGrant;
        if matches!(
            domain,
            OperationDomain::Command | OperationDomain::Skill | OperationDomain::Transfer
        ) {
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

impl McpWorkspaceSink<'_> {
    fn attach_operation<T, O, P>(
        &mut self,
        projection: pl_studio_mcp::ToolProjection,
        tool: T,
        policy: InvocationPolicy,
        project: P,
    ) where
        O: Send + 'static,
        T: Tool<
                Input = OpaquePayload,
                Context = WorkspaceInvocation,
                Output = O,
                Error = ToolError,
            >,
        P: Fn(&WorkspaceTools, O) -> Result<HostResult, ToolError> + Clone + Send + Sync + 'static,
    {
        let owner = self.owner.clone();
        let name = tool.definition().name().to_owned();
        attach_workspace(
            self.tools,
            projection,
            tool,
            move |handle, host, input, context| {
                let owner = owner.clone();
                let name = name.clone();
                let policy = policy.clone();
                let project = project.clone();
                Box::pin(async move {
                    host.authorize_workspace_call(&context).await?;
                    let projection_owner = owner.clone();
                    owner
                        .invoke(
                            context,
                            name,
                            input,
                            policy,
                            move |input, invocation| async move {
                                let output = handle.execute(input, invocation).await?;
                                project(&projection_owner, output)
                            },
                        )
                        .await
                })
            },
        );
    }
}

impl HostWorkspaceSink for McpWorkspaceSink<'_> {
    type Prepared = (pl_studio_mcp::ToolProjection, InvocationPolicy, bool);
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
        let projection = if matches!(metadata.domain, OperationDomain::Command) {
            prepare_binding(self.tools, &command::definition(definition)?, input, false)?
        } else {
            prepare_binding(self.tools, definition, input, false)?
        };
        Ok((
            projection,
            InvocationPolicy {
                domain: metadata.domain,
                authorization: metadata.authorization,
            },
            metadata.records_skill_view,
        ))
    }

    fn attach<T>(&mut self, (projection, policy, records_skill_view): Self::Prepared, author: T)
    where
        T: Tool<
                Input = OpaquePayload,
                Context = WorkspaceInvocation,
                Output = ToolOutput,
                Error = ToolError,
            >,
    {
        if matches!(policy.domain, OperationDomain::Command) {
            let command = command::Exec {
                author,
                processes: self.owner.commands.clone(),
            };
            self.attach_operation(projection, command, policy, |_, output| {
                let output = super::acp_host_mcp::data_output(output)?;
                Ok(super::acp_host_mcp::host_result(Ok(output)))
            });
            return;
        }
        self.attach_operation(projection, author, policy, move |owner, output| {
            let output = super::acp_host_mcp::data_output(output)?;
            let output = if records_skill_view {
                owner.record_skill_view(output)?
            } else {
                output
            };
            Ok(super::acp_host_mcp::host_result(Ok(output)))
        });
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
        let (task, lease) = owner.tasks.get(receipt).map_err(ToolError::new)?;
        Ok(CommandTask {
            task_id: task.identity.task_id.clone(),
            call_id: task.identity.call_id.clone(),
            tool_id: task.identity.tool_id.clone(),
            status: execution::status(lease.result().as_ref()),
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
                if let Some(latest) = owner
                    .transfer_progress
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner)
                    .get_mut(&self.current)
                {
                    *latest = Some(progress);
                }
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

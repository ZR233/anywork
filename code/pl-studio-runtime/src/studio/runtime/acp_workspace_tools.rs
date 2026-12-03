//! ACP workspace resources and invocation policy for the common Program runtime.
use crate::studio::thread_factory::PreparedAcpWorkspace;
use any_agent::{context::OpaquePayload, tool::opaque::ToolError};
use anyhow::Result;
use std::sync::Arc;
use tokio_util::sync::CancellationToken;

use crate::thread_assembler::host_workspace_tools::HostToolDomain as OperationDomain;

#[derive(Debug, thiserror::Error)]
#[error("tool permission denied: {0}")]
struct WorkspacePermissionDenied(&'static str);

pub(super) struct WorkspaceTools {
    pub(super) binding: PreparedAcpWorkspace,
    commands: crate::thread_assembler::host_workspace_tools::CommandProcesses,
    workspace_authorization: any_agent::tool::opaque::ToolAuthorization,
    capabilities: pl_tool::workspace::ToolCapabilityConfig,
    permission_mode: crate::approval::PermissionMode,
    pub(super) closed: CancellationToken,
}

impl std::fmt::Debug for WorkspaceTools {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("WorkspaceTools").finish_non_exhaustive()
    }
}

impl WorkspaceTools {
    pub(super) fn ask_user_enabled(&self) -> bool {
        self.capabilities.ask_user
    }

    pub(super) fn new(
        binding: PreparedAcpWorkspace,
        config: &crate::config::StudioConfig,
    ) -> Arc<Self> {
        Arc::new(Self {
            binding,
            commands: Arc::new(pl_tool::command::CommandProcessManager::unbound()),
            workspace_authorization: any_agent::tool::opaque::ToolAuthorization::unique(),
            capabilities: config.runtime.tool_capabilities.clone(),
            permission_mode: config.runtime.permission_mode,
            closed: CancellationToken::new(),
        })
    }

    pub(super) fn stop(&self) {
        self.closed.cancel();
        self.workspace_authorization.revoke();
    }

    pub(super) async fn close(&self) -> Result<()> {
        self.stop();
        self.commands.stop_and_join().await;
        if let Some(lsp) = &self.binding.lsp {
            lsp.lease.close().await?;
        }
        self.commands.close().await;
        Ok(())
    }

    pub(super) async fn registrations(
        self: &Arc<Self>,
    ) -> Result<Vec<any_agent::tool::opaque::Registration>> {
        use crate::thread_assembler::{
            StudioCommandBinding, StudioGitBinding, host_workspace_tools as family,
        };
        use pl_tool::execution_domain::{ExecutionDomainLease, ThreadExecutionDomains};
        let workspace = &self.binding.workspace;
        let mut registrations = Vec::new();
        let policy = |name: &str, domain| {
            any_agent::tool::execution_policy::ExecutionPolicyHandle::new(WorkspacePolicy {
                owner: self.clone(),
                name: name.into(),
                domain,
            })
        };
        let mut sink = crate::thread_assembler::NativeWorkspaceSink::new(&mut registrations)
            .with_policy(&policy);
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
        let domains = Arc::new(domains);
        let resources = family::workspace(
            &mut sink,
            StudioCommandBinding {
                execution,
                domains: domains.clone(),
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
            let registration = crate::thread_assembler::show_files_tool(
                resources.files,
                workspace,
                Arc::new(crate::thread_assembler::media::MediaHost(
                    self.binding.store.clone(),
                )),
            )?;
            let access = policy(registration.tool_id(), OperationDomain::Workspace);
            registrations.push(
                registration.with_execution_policy(access).with_exposure(
                    any_agent::tool::opaque::ToolExposure::Program { parallel: false },
                ),
            );
        }
        let mut lua = pl_tool::lua::LuaTool::new();
        if self.capabilities.exec {
            lua = lua.with_processes(
                self.commands.clone(),
                domains,
                any_agent::context::ResourceAccess::new(self.binding.store.clone()),
            );
        }
        registrations.push(lua.registration()?);
        Ok(registrations)
    }

    pub(super) async fn attach_program_resources(
        &self,
        owner: &any_agent::thread::AgentHost,
    ) -> Result<()> {
        owner
            .set_resources(any_agent::context::ResourceAccess::new(
                self.binding.store.clone(),
            ))
            .await?;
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
}

#[derive(Debug)]
struct WorkspacePolicy {
    owner: Arc<WorkspaceTools>,
    name: String,
    domain: OperationDomain,
}

impl any_agent::tool::execution_policy::ExecutionPolicy for WorkspacePolicy {
    async fn authorize(
        &self,
        input: &OpaquePayload,
        context: &any_agent::tool::opaque::CallContext,
    ) -> Result<any_agent::tool::execution_policy::ExecutionGrant, ToolError> {
        tokio::select! {
            biased;
            _ = self.owner.closed.cancelled() => Err(ToolError::new(any_agent::thread::ThreadError::Closed)),
            _ = context.cancellation.cancelled() => Err(ToolError::new(any_agent::thread::ThreadError::Cancelled)),
            result = self.owner.authorize(&self.name, input, self.domain) => result,
        }
    }
}

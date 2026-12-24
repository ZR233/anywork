use std::{path::Path, sync::Arc};

use anyhow::Result;
use pl_tool::command::WorkspaceExecutionBinding;

use super::super::StudioRuntime;
use crate::studio::thread_factory::LspHostBinding;

#[derive(Clone, Copy)]
pub struct StudioLspHandle<'a> {
    runtime: &'a StudioRuntime,
}

impl StudioRuntime {
    pub fn lsp(&self) -> StudioLspHandle<'_> {
        StudioLspHandle { runtime: self }
    }
}

impl StudioLspHandle<'_> {
    pub fn observe(
        self,
        cancellation: pl_lifecycle::CancellationToken,
    ) -> super::super::LatestObservation<crate::StudioLspStateSnapshot> {
        self.runtime.tools.lsp_state.observe_lsp(
            self.runtime.owner_epoch(),
            cancellation,
            self.runtime.lifecycle.observations.readers_cancellation(),
        )
    }

    pub async fn observe_thread(
        self,
        thread_id: String,
        cancellation: pl_lifecycle::CancellationToken,
    ) -> crate::StudioResult<super::super::LatestObservation<crate::StudioThreadLspStateSnapshot>>
    {
        super::super::validate_scope(&thread_id, "thread_id")?;
        let observation = self.runtime.tools.lsp_state.observe_thread_lsp(
            thread_id.clone(),
            self.runtime.owner_epoch(),
            cancellation,
            self.runtime.lifecycle.observations.readers_cancellation(),
        );
        self.runtime
            .read_protocol_thread(&thread_id)
            .await
            .map_err(crate::studio_error_from_anyhow)?;
        Ok(observation)
    }

    pub async fn read_state(self) -> crate::StudioLspStateSnapshot {
        self.runtime.tools.lsp_state.read().await
    }

    /// Reads the already-published LSP association projection for a known Thread.
    pub async fn read_thread_state(
        self,
        thread_id: &str,
    ) -> Result<crate::protocol::StudioThreadLspStateSnapshot> {
        self.runtime.read_protocol_thread(thread_id).await?;
        Ok(self.runtime.tools.lsp_state.read_thread(thread_id))
    }

    /// Resets one server through the current Thread binding and returns its new published cut.
    pub async fn reset_thread_server(
        self,
        request: crate::ThreadLspResetRequest,
    ) -> Result<crate::protocol::StudioThreadLspStateSnapshot> {
        self.runtime.reset_thread_lsp_server_impl(request).await
    }

    pub async fn probe_server(self, workspace_id: &str) -> Result<()> {
        self.runtime.probe_lsp_server_impl(workspace_id).await
    }

    /// Resolves transport-neutral Project identities into an internal LSP reset scope.
    pub async fn reset_request(self, request: crate::LspResetRequest) -> Result<()> {
        self.runtime.reset_lsp_request_impl(request).await
    }
}

impl StudioRuntime {
    async fn reset_thread_lsp_server_impl(
        &self,
        request: crate::ThreadLspResetRequest,
    ) -> Result<crate::protocol::StudioThreadLspStateSnapshot> {
        self.read_protocol_thread(&request.thread_id).await?;
        let stale = || {
            anyhow::Error::new(
                crate::StudioError::new(
                    crate::StudioErrorCode::Conflict,
                    "The Thread LSP binding is no longer current",
                    false,
                )
                .with_reason(
                    crate::StudioErrorReason::StaleLspBinding,
                    serde_json::json!({}),
                ),
            )
        };
        let (gate, cancellation) = match self
            .session_commands
            .thread_factory
            .tool_operation(&request.thread_id)
        {
            Ok(operation) => operation,
            Err(crate::session::ThreadAssemblyError::Thread(
                any_agent::thread::ThreadError::Closed,
            )) => return Err(stale()),
            Err(error) => return Err(anyhow::Error::from(error)),
        };
        let _operation = tokio::select! {
            biased;
            () = cancellation.cancelled() => return Err(stale()),
            guard = gate.lock() => guard,
        };
        let binding = self
            .session_commands
            .thread_factory
            .binding_snapshot(&request.thread_id)
            .ok_or_else(stale)?;
        let lease = binding
            .lsp_lease
            .as_ref()
            .filter(|lease| !lease.is_closed());
        if !Arc::ptr_eq(&gate, &binding.lifetime.gate)
            || binding.lifetime.target_invalidated()
            || !binding.authorization.is_active()
            || !binding.lsp_transport_active()
            || binding.lifetime.cancellation.is_cancelled()
            || binding.lsp_binding_id.as_deref() != Some(&request.binding_id)
            || lease.is_none()
        {
            return Err(stale());
        }
        let lease = lease.expect("checked active lease");
        let registry = lease.registry();
        let root = lease.workspace_root().to_owned();
        let is_current = || {
            !cancellation.is_cancelled()
                && self
                    .session_commands
                    .thread_factory
                    .binding_snapshot(&request.thread_id)
                    .is_some_and(|current| {
                        Arc::ptr_eq(&current.incarnation, &binding.incarnation)
                            && current.lsp_binding_id.as_deref() == Some(&request.binding_id)
                            && !current.lifetime.target_invalidated()
                            && current.authorization.is_active()
                            && current.lsp_transport_active()
                            && current.lsp_lease.as_ref().is_some_and(|current| {
                                !current.is_closed() && current.is_same_lease(lease)
                            })
                    })
        };
        let members = registry.snapshots_for_workspace(&root).await;
        if !is_current() {
            return Err(stale());
        }
        if !members.iter().any(|server| server.id == request.server_id) {
            return Err(anyhow::Error::new(crate::StudioError::not_found(
                "LSP server",
            )));
        }
        registry
            .reset_lsp(pl_lsp::runtime::LspScope::Server {
                workspace_root: root,
                server_id: request.server_id,
            })
            .await?;
        // Release this thread's tool gate before refreshing global LSP thread states.
        drop(_operation);
        self.refresh_thread_lsp_states().await;
        let state = self.tools.lsp_state.read_thread(&request.thread_id);
        if !is_current() || state.binding_id.as_deref() != Some(&request.binding_id) {
            return Err(stale());
        }
        Ok(state)
    }

    async fn probe_lsp_server_impl(&self, workspace_id: &str) -> Result<()> {
        let cancel = self.lifecycle.observations.readers_cancellation();
        let Some(_command) = self
            .tools
            .lsp_state
            .project_command(workspace_id, &cancel)
            .await
        else {
            anyhow::bail!("LSP probe cancelled because runtime is closing");
        };
        let project = self.workspaces.project_record(workspace_id).await?;
        let result = cancel
            .run_until_cancelled(async {
                let binding = self
                    .project_lsp_binding(&project, ProjectLspAccess::Probe)
                    .await?;
                let lease = binding.acquire_probe().await?;
                let initialized = async {
                    lease.retry_probe_configuration().await?;
                    lease.wait_initialized().await?;
                    lease.retain_probe_result().await
                }
                .await;
                let closed = lease.close().await;
                initialized?;
                closed?;
                Ok::<_, anyhow::Error>(())
            })
            .await
            .ok_or_else(|| anyhow::anyhow!("LSP probe cancelled because runtime is closing"))?;
        result?;
        self.tools.lsp_state.refresh_health(&self.tools.lsp).await
    }

    async fn reset_lsp_request_impl(&self, request: crate::LspResetRequest) -> Result<()> {
        use crate::LspResetRequest;
        let cancel = self.lifecycle.observations.readers_cancellation();
        let target = match request {
            LspResetRequest::Server { target, server_id } => Some((target, Some(server_id))),
            LspResetRequest::Workspace { target } => Some((target, None)),
            LspResetRequest::All => None,
        };
        cancel
            .run_until_cancelled(async {
                if let Some((target, server_id)) = target {
                    let Some(_command) = self
                        .tools
                        .lsp_state
                        .project_command(&target.workspace_id, &cancel)
                        .await
                    else {
                        anyhow::bail!("LSP reset cancelled because runtime is closing");
                    };
                    let project = self.workspaces.project_record(&target.workspace_id).await?;
                    self.project_lsp_binding(&project, ProjectLspAccess::Reset(&target))
                        .await?
                        .reset(&target, server_id)
                        .await?;
                } else {
                    self.tools
                        .lsp
                        .reset_lsp(pl_lsp::runtime::LspScope::All)
                        .await?;
                }
                Ok::<_, anyhow::Error>(())
            })
            .await
            .ok_or_else(|| anyhow::anyhow!("LSP reset cancelled because runtime is closing"))??;
        self.tools.lsp_state.refresh_health(&self.tools.lsp).await?;
        self.refresh_thread_lsp_states().await;
        Ok(())
    }

    pub(in crate::studio::runtime) async fn forget_archived_project_lsp_probe(
        &self,
        workspace_id: &str,
    ) {
        let cancel = self.lifecycle.observations.readers_cancellation();
        let Some(_command) = self
            .tools
            .lsp_state
            .project_command(workspace_id, &cancel)
            .await
        else {
            return;
        };
        // A re-opened project can already have a newer explicit probe.
        if self.workspaces.project_record(workspace_id).await.is_err() {
            self.tools
                .lsp
                .forget_owned_workspace_probes(workspace_id)
                .await;
        }
    }

    async fn project_lsp_binding(
        &self,
        project: &crate::studio::WorkspaceRecord,
        access: ProjectLspAccess<'_>,
    ) -> Result<LspHostBinding> {
        let factory = &self.session_commands.thread_factory;
        if let ProjectLspAccess::Reset(target) = access
            && target.workspace_root != project.path
        {
            return Err(LspHostBinding::stale_reset().into());
        }
        let execution = match &project.ssh_alias {
            Some(alias) => {
                let ssh = &self.workspaces.ssh_manager;
                let binding = match access {
                    ProjectLspAccess::Probe => {
                        let binding = ssh
                            .open_workspace_binding(alias, project.path.clone())
                            .await?;
                        anyhow::ensure!(
                            *ssh.subscribe_executor(alias).await.borrow()
                                == Some(binding.execution.executor().id()),
                            "Project LSP executor changed while resolving its workspace"
                        );
                        binding
                    }
                    ProjectLspAccess::Reset(target) => {
                        let executor = (*ssh.subscribe_executor(alias).await.borrow())
                            .filter(|id| id.to_string() == target.executor_id)
                            .ok_or_else(LspHostBinding::stale_reset)?;
                        ssh.active_workspace_binding_for_executor(
                            alias,
                            project.path.clone(),
                            executor,
                        )
                        .await?
                    }
                };
                binding.execution
            }
            None => {
                let identity = factory
                    .resolve_workspace_identity(project, Path::new(&project.path))
                    .await?;
                WorkspaceExecutionBinding::new(factory.local_executor(), &identity.root)?
            }
        };
        let registered_root = execution.executor().path(&project.path)?;
        anyhow::ensure!(
            execution.root() == registered_root.as_str(),
            "Project LSP workspace no longer resolves to its registered root"
        );
        factory.lsp_host_binding(&project.id, &execution)
    }
}

#[derive(Clone, Copy)]
enum ProjectLspAccess<'a> {
    Probe,
    Reset(&'a crate::LspProjectResetTarget),
}

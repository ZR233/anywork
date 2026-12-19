use std::{path::Path, sync::Arc};

use anyhow::Result;
use pl_tool::command::WorkspaceExecutionBinding;

use super::super::StudioRuntime;
use super::state::{LspOperation, health};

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
        let Some(_probe) = self.tools.lsp_state.probe_lock(workspace_id, &cancel).await else {
            anyhow::bail!("LSP probe cancelled because runtime is closing");
        };
        let project = self.workspaces.project_record(workspace_id).await?;
        let binding = match cancel
            .run_until_cancelled(self.project_lsp_binding(&project, LspOperation::Probe))
            .await
        {
            Some(result) => result?,
            None => anyhow::bail!("LSP probe cancelled because runtime is closing"),
        };
        {
            let _command = self.tools.lsp_state.command().await;
            self.tools.lsp_state.begin(LspOperation::Probe).await?;
        }
        // Never hold global `LspStateRuntime::command_lock` across SSH/LSP initialization I/O,
        // and respond immediately to runtime shutdown cancellation so observation/lspStop/ssh
        // shutdown stages can never circular-wait on a stalled probe.
        let result = cancel
            .run_until_cancelled(async {
                let lease = binding.acquire().await?;
                binding
                    .registry
                    .retry_workspace_configuration(&binding.root)
                    .await;
                let initialized = async {
                    lease.wait_initialized().await?;
                    lease.retain_probe_result().await
                }
                .await;
                let closed = lease.close().await;
                initialized?;
                closed
            })
            .await;
        let result = match result {
            Some(result) => result,
            None => {
                let error = anyhow::anyhow!("LSP probe cancelled because runtime is closing");
                let _command = self.tools.lsp_state.command().await;
                let _ = self.tools.lsp_state.failed(&error).await;
                return Err(error);
            }
        };
        if let Err(error) = result {
            let error = anyhow::Error::from(error);
            let _command = self.tools.lsp_state.command().await;
            self.tools.lsp_state.failed(&error).await?;
            return Err(error);
        }
        let health = health(&self.tools.lsp, self.lsp().read_state().await.state.value()).await;
        let _command = self.tools.lsp_state.command().await;
        self.tools.lsp_state.ready(health, true).await?;
        Ok(())
    }

    async fn reset_lsp(
        &self,
        lsp: pl_lsp::runtime::LspRuntimeRegistry,
        scope: pl_lsp::runtime::LspScope,
    ) -> Result<()> {
        let cancel = self.lifecycle.observations.readers_cancellation();
        {
            let _command = self.tools.lsp_state.command().await;
            self.tools.lsp_state.begin(LspOperation::Reset).await?;
        }
        let result = match cancel.run_until_cancelled(lsp.reset_lsp(scope)).await {
            Some(result) => result.map_err(anyhow::Error::from),
            None => Err(anyhow::anyhow!(
                "LSP reset cancelled because runtime is closing"
            )),
        };
        match result {
            Ok(()) => {
                let health =
                    health(&self.tools.lsp, self.lsp().read_state().await.state.value()).await;
                let _command = self.tools.lsp_state.command().await;
                self.tools.lsp_state.ready(health, false).await?;
                Ok(())
            }
            Err(error) => {
                let _command = self.tools.lsp_state.command().await;
                self.tools.lsp_state.failed(&error).await?;
                Err(error)
            }
        }
    }

    async fn reset_lsp_request_impl(&self, request: crate::LspResetRequest) -> Result<()> {
        use crate::LspResetRequest;
        use pl_lsp::runtime::LspScope;

        let Some(workspace_id) = (match &request {
            LspResetRequest::Server { workspace_id, .. }
            | LspResetRequest::Workspace { workspace_id } => Some(workspace_id),
            LspResetRequest::All => None,
        }) else {
            self.reset_lsp(self.tools.lsp.clone(), LspScope::All)
                .await?;
            self.refresh_thread_lsp_states().await;
            return Ok(());
        };
        let project = self.workspaces.project_record(workspace_id).await?;
        let binding = self
            .project_lsp_binding(&project, LspOperation::Reset)
            .await?;
        let workspace_root = binding.root;
        let scope = match request {
            LspResetRequest::Server { server_id, .. } => LspScope::Server {
                workspace_root,
                server_id,
            },
            LspResetRequest::Workspace { .. } => LspScope::Workspace { workspace_root },
            LspResetRequest::All => unreachable!("All is resolved without a workspace"),
        };
        self.reset_lsp(binding.registry, scope).await?;
        self.refresh_thread_lsp_states().await;
        Ok(())
    }

    async fn project_lsp_binding(
        &self,
        project: &crate::studio::WorkspaceRecord,
        operation: LspOperation,
    ) -> Result<crate::studio::thread_factory::LspHostBinding> {
        let execution = self
            .project_lsp()
            .project_lsp_execution(project, operation)
            .await?;
        self.session_commands
            .thread_factory
            .lsp_host_binding(&execution)
    }

    pub(in crate::studio::runtime) fn project_lsp(&self) -> ProjectLsp {
        ProjectLsp {
            registry: self.tools.lsp.clone(),
            ssh: self.workspaces.ssh_manager.clone(),
            factory: self.session_commands.thread_factory.clone(),
        }
    }
}

pub(in crate::studio::runtime) struct ProjectLsp {
    registry: pl_lsp::runtime::LspRuntimeRegistry,
    ssh: Arc<pl_tool::remote::SshManager>,
    factory: crate::studio::StudioThreadFactory,
}

impl ProjectLsp {
    pub(in crate::studio::runtime) async fn forget_project_lsp_probe(
        &self,
        project: &crate::studio::WorkspaceRecord,
    ) {
        // Does not mutate `LspStateRuntime::state`, so never takes `command_lock` (and never
        // runs inside `SessionService` lifecycle locks).
        if let Ok(execution) = self
            .project_lsp_execution(project, LspOperation::Reset)
            .await
        {
            self.registry
                .forget_workspace_probe(execution.executor(), Path::new(execution.root()))
                .await;
        }
    }

    async fn project_lsp_execution(
        &self,
        project: &crate::studio::WorkspaceRecord,
        operation: LspOperation,
    ) -> Result<WorkspaceExecutionBinding> {
        Ok(match &project.ssh_alias {
            Some(alias) if matches!(operation, LspOperation::Reset) => {
                self.ssh
                    .active_workspace_binding(alias, project.path.clone())
                    .await?
                    .execution
            }
            Some(alias) => {
                self.ssh
                    .open_workspace_binding(alias, project.path.clone())
                    .await?
                    .execution
            }
            None => {
                let identity = self
                    .factory
                    .resolve_workspace_identity(project, Path::new(&project.path))
                    .await?;
                WorkspaceExecutionBinding::new(self.factory.local_executor(), &identity.root)?
            }
        })
    }
}

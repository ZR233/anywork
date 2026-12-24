//! One language-service host binding shared by Native and ACP members.
use super::StudioThreadFactory;
use anyhow::Result;
use pl_lsp::{
    host::LspHostBackend,
    runtime::{LspResult, LspRuntimeRegistry, LspWorkspaceLease},
};
use pl_tool::{command::WorkspaceExecutionBinding, lsp::LspPathBinding, workspace::ToolWorkspace};
use std::{path::PathBuf, sync::Arc};

#[derive(Clone)]
pub(in crate::studio) struct PreparedAcpLsp {
    pub registry: LspRuntimeRegistry,
    pub paths: LspPathBinding,
    pub lease: LspWorkspaceLease,
}

/// The language-service host of one workspace execution. Local members inherit the host's
/// configuration defaults; remote members configure only their own workspace.
pub(in crate::studio) struct LspHostBinding {
    pub(in crate::studio) registry: LspRuntimeRegistry,
    pub(in crate::studio) root: PathBuf,
    project_id: String,
    executor_id: pl_remote_helper::ExecutorId,
    host: Option<Arc<dyn LspHostBackend>>,
    defaults: Option<PathBuf>,
}

impl StudioThreadFactory {
    pub(in crate::studio) async fn prepare_acp_lsp(
        &self,
        project_id: &str,
        workspace: &ToolWorkspace,
        execution: &WorkspaceExecutionBinding,
    ) -> Result<PreparedAcpLsp> {
        let host = self.lsp_host_binding(project_id, execution)?;
        let lease = host.acquire().await?;
        Ok(PreparedAcpLsp {
            registry: host.registry,
            paths: LspPathBinding::new(workspace.clone(), execution.files()),
            lease,
        })
    }

    /// Resolves the root and registry of the current executor generation.
    pub(in crate::studio) fn lsp_host_binding(
        &self,
        project_id: &str,
        execution: &WorkspaceExecutionBinding,
    ) -> Result<LspHostBinding> {
        let host =
            pl_lsp::host::ExecutorLspHost::new(execution.executor().clone(), execution.root())?;
        Ok(LspHostBinding {
            registry: self
                .services
                .lsp_runtime
                .execution_scope_for(execution.executor())?,
            root: execution.root().into(),
            project_id: project_id.to_owned(),
            executor_id: execution.executor().id(),
            host: Some(Arc::new(host)),
            defaults: (execution.executor().is_local()
                && self.services.config_runtime.uses_user_configuration())
            .then(|| {
                self.services
                    .store
                    .product()
                    .paths()
                    .home()
                    .join("lsp/host")
            }),
        })
    }
}

impl LspHostBinding {
    pub(in crate::studio) async fn acquire(&self) -> LspResult<LspWorkspaceLease> {
        self.registry
            .acquire_owned_workspace(
                &self.root,
                self.host.clone(),
                self.defaults.clone(),
                &self.project_id,
            )
            .await
    }

    pub(in crate::studio) async fn acquire_probe(&self) -> LspResult<LspWorkspaceLease> {
        self.registry
            .acquire_probe_workspace(
                &self.root,
                self.host.clone(),
                self.defaults.clone(),
                &self.project_id,
            )
            .await
    }

    pub(in crate::studio) fn stale_reset() -> crate::StudioError {
        crate::StudioError::new(
            crate::StudioErrorCode::Conflict,
            "The Project LSP binding is no longer current",
            false,
        )
        .with_reason(
            crate::StudioErrorReason::StaleLspBinding,
            serde_json::json!({}),
        )
    }

    pub(in crate::studio) async fn reset(
        &self,
        target: &crate::LspProjectResetTarget,
        server_id: Option<String>,
    ) -> Result<()> {
        if self.project_id != target.workspace_id
            || self.executor_id.to_string() != target.executor_id
            || self.root.to_str() != Some(target.workspace_root.as_str())
        {
            return Err(Self::stale_reset().into());
        }
        self.registry
            .reset_owned_workspace(&self.root, &self.project_id, server_id)
            .await?;
        Ok(())
    }

    pub(super) fn matches_lease(&self, lease: &LspWorkspaceLease) -> bool {
        lease.owner() == Some(self.project_id.as_str())
            && lease.is_bound_to(&self.registry, &self.root)
    }

    /// Reconfigures a retained lease of the same workspace.
    pub(super) async fn refresh(&self, lease: &LspWorkspaceLease) -> LspResult<()> {
        lease
            .refresh_configuration(self.host.clone(), self.defaults.clone())
            .await
    }
}

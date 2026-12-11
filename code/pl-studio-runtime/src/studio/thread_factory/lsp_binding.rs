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
    host: Option<Arc<dyn LspHostBackend>>,
    defaults: Option<PathBuf>,
}

impl StudioThreadFactory {
    pub(in crate::studio) async fn prepare_acp_lsp(
        &self,
        workspace: &ToolWorkspace,
        execution: &WorkspaceExecutionBinding,
    ) -> Result<PreparedAcpLsp> {
        let host = self.lsp_host_binding(execution)?;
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
            .acquire_workspace(&self.root, self.host.clone(), self.defaults.clone())
            .await
    }

    pub(super) fn matches_lease(&self, lease: &LspWorkspaceLease) -> bool {
        lease.is_bound_to(&self.registry, &self.root)
    }

    /// Reconfigures a retained lease of the same workspace.
    pub(super) async fn refresh(&self, lease: &LspWorkspaceLease) -> LspResult<()> {
        lease
            .refresh_configuration(self.host.clone(), self.defaults.clone())
            .await
    }
}

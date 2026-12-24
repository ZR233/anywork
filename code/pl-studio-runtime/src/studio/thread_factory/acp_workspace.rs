//! Business execution and host protocol cwd are distinct facts of the original ACP member.
use super::StudioThreadFactory;
use crate::studio::worktree::worktree_lease::{WorkspaceEndpoint, WorkspaceIdentity};
use anyhow::{Context, Result, ensure};
use pl_tool::{
    command::WorkspaceExecutionBinding,
    environment::ExecutionEnvironment,
    remote::SshWorkspaceBinding,
    workspace::{AgentWorkspace, ToolWorkspace},
};
use std::path::{Path, PathBuf};

#[derive(Clone)]
pub(in crate::studio) struct PreparedAcpWorkspace {
    pub workspace: ToolWorkspace,
    pub remote: Option<SshWorkspaceBinding>,
    pub identity: WorkspaceIdentity,
    pub execution: WorkspaceExecutionBinding,
    pub environment: ExecutionEnvironment,
    pub lsp: Option<std::sync::Arc<super::PreparedAcpLsp>>,
    pub skills: Option<(
        std::sync::Arc<pl_tool::skill::FrozenSkillCatalog>,
        pl_tool::skill::SkillDiscoverySources,
    )>,
    pub store: pl_studio_storage::resource_store::FileResourceStore,
    pub host_scratch: PathBuf,
    pub transfer: Option<crate::studio::transfer::TransferBinding>,
}

pub(in crate::studio) struct AcpWorkspaceRequest<'a> {
    pub id: &'a str,
    pub project: &'a crate::studio::WorkspaceRecord,
    pub business_root: &'a str,
    pub usage: &'a crate::studio::WorkspaceUsageLease,
    pub session_mode: crate::ThreadWorkspaceMode,
    pub config: &'a crate::config::StudioConfig,
    pub cancellation: &'a tokio_util::sync::CancellationToken,
}

impl StudioThreadFactory {
    pub(in crate::studio) async fn confirm_acp_worktree(
        &self,
        lease: &crate::studio::worktree::worktree_lease::WorktreeLease,
        usage: &crate::studio::WorkspaceUsageLease,
        admission: &impl crate::session::WorkspaceBindingAdmission,
    ) -> Result<()> {
        self.confirm_worktree_binding(lease, usage, admission).await
    }

    /// New Native and ACP members freeze exactly the same SSH workspace binding.
    pub(in crate::studio) async fn open_remote_workspace(
        &self,
        project: &crate::studio::WorkspaceRecord,
        root: &Path,
    ) -> Result<Option<SshWorkspaceBinding>> {
        match &project.ssh_alias {
            Some(server) => Ok(Some(
                self.services
                    .ssh_manager
                    .open_workspace_binding(
                        server,
                        root.to_str()
                            .context("workspace path is not UTF-8")?
                            .to_owned(),
                    )
                    .await?,
            )),
            None => Ok(None),
        }
    }

    /// Reuses the executor that resolved the frozen physical root.
    pub(super) fn workspace_execution(
        &self,
        identity: &WorkspaceIdentity,
        remote: Option<&SshWorkspaceBinding>,
    ) -> Result<(WorkspaceExecutionBinding, ExecutionEnvironment), pl_remote_helper::ExecutionError>
    {
        match remote {
            Some(remote) => Ok((
                remote.execution.clone(),
                remote.execution_environment.clone(),
            )),
            None => Ok((
                WorkspaceExecutionBinding::new(
                    self.services.local_executor.clone(),
                    &identity.root,
                )?,
                ExecutionEnvironment::detect_local(),
            )),
        }
    }

    pub(super) async fn resolve_bound_workspace(
        &self,
        project: &crate::studio::WorkspaceRecord,
        root: &Path,
        remote: Option<&SshWorkspaceBinding>,
    ) -> Result<WorkspaceIdentity> {
        match remote {
            Some(host) => WorkspaceIdentity::canonical(
                WorkspaceEndpoint::from_profile(Some(&host.profile)),
                host.files().canonical_path().into(),
            ),
            None => self.resolve_workspace_identity(project, root).await,
        }
    }

    pub(super) fn workspace_transfer(
        &self,
        project: &crate::studio::WorkspaceRecord,
        thread_id: &str,
        workspace: &ToolWorkspace,
        identity: &WorkspaceIdentity,
        shutdown: &tokio_util::sync::CancellationToken,
    ) -> Option<crate::studio::transfer::TransferBinding> {
        project
            .ssh_alias
            .as_ref()
            .map(|alias| crate::studio::transfer::TransferBinding {
                store: self.services.store.clone(),
                thread_id: thread_id.into(),
                workspace: workspace.clone(),
                identity: identity.clone(),
                host: self.services.local_executor.clone(),
                shutdown: shutdown.clone(),
                remote: crate::studio::transfer::Remote::Ssh {
                    manager: self.services.ssh_manager.clone(),
                    alias: alias.clone(),
                },
            })
    }

    pub(in crate::studio) fn acp_business_root(
        &self,
        id: &str,
        session: &crate::studio::records::SessionDirectoryRecord,
    ) -> String {
        self.services
            .worktrees
            .get(id)
            .map(|lease| lease.path)
            .unwrap_or_else(|| session.workspace_path.clone())
    }

    pub(in crate::studio) fn acp_protocol_cwd(
        &self,
        id: &str,
        project: &crate::studio::WorkspaceRecord,
        business_root: &str,
    ) -> Result<PathBuf> {
        if project.ssh_alias.is_some() {
            Ok(self
                .services
                .store
                .product()
                .session_scratch_dir_for(&project.id, id)?
                .join("acp-cwd"))
        } else {
            Ok(PathBuf::from(business_root))
        }
    }

    /// Only the registered product preparation owner calls this, never an auth probe or Agent.
    pub(in crate::studio) async fn prepare_acp_protocol_cwd(
        &self,
        id: &str,
        project: &crate::studio::WorkspaceRecord,
        business_root: &str,
        saved: Option<&str>,
    ) -> Result<String> {
        let path = self.acp_protocol_cwd(id, project, business_root)?;
        let expected = path.to_str().context("ACP protocol cwd is not UTF-8")?;
        ensure!(
            saved.is_none_or(|saved| saved == expected),
            "ACP host protocol cwd changed"
        );
        if project.ssh_alias.is_some() {
            tokio::fs::create_dir_all(&path).await?;
            let metadata = tokio::fs::symlink_metadata(&path).await?;
            ensure!(
                metadata.is_dir() && !metadata.file_type().is_symlink(),
                "ACP cwd must be a private host directory"
            );
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                tokio::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o700)).await?;
            }
        }
        Ok(expected.to_owned())
    }

    pub(in crate::studio) async fn prepare_acp_workspace(
        &self,
        request: AcpWorkspaceRequest<'_>,
    ) -> Result<PreparedAcpWorkspace> {
        let AcpWorkspaceRequest {
            id,
            project,
            business_root,
            usage,
            session_mode,
            config,
            cancellation,
        } = request;
        let remote = self
            .open_remote_workspace(project, Path::new(business_root))
            .await?;
        ensure!(
            !cancellation.is_cancelled(),
            "ACP workspace preparation cancelled"
        );
        let identity = self
            .resolve_bound_workspace(project, Path::new(business_root), remote.as_ref())
            .await?;
        if remote.is_some()
            && let Some(frozen) = self.services.store.workspace_identity(id).await?
        {
            ensure!(
                identity == frozen,
                "ACP physical workspace identity changed"
            );
        }
        let identity = self.assign_workspace_identity(usage, identity).await?;
        self.services
            .worktrees
            .preserve_workspace_resources(id, identity.clone());
        let workspace = if self.services.worktrees.get(id).is_some()
            || session_mode == crate::ThreadWorkspaceMode::Worktree
        {
            AgentWorkspace::worktree(&project.path, business_root)
        } else {
            AgentWorkspace::host_permitted(&project.path, business_root, None)
        };
        let workspace =
            super::session_files::bind_thread_session_files(ToolWorkspace::new(workspace), id);
        let (execution, environment) = self.workspace_execution(&identity, remote.as_ref())?;
        super::session_files::prepare_bound_session_files(&workspace, &execution).await?;
        let skills = if config.runtime.tool_capabilities.skills && config.skills.enabled {
            self.services
                .skills
                .prepare_thread_catalog(
                    &project.id,
                    workspace.root(),
                    &config.skills,
                    cancellation.clone(),
                    Some(std::sync::Arc::new(execution.files())),
                )
                .await?
        } else {
            None
        };
        let lsp = if config.runtime.tool_capabilities.lsp {
            Some(std::sync::Arc::new(
                self.prepare_acp_lsp(&project.id, &workspace, &execution)
                    .await?,
            ))
        } else {
            None
        };
        let workspace = match &lsp {
            Some(lsp) => workspace.with_lsp_runtime(Some(lsp.registry.clone())),
            None => workspace,
        };
        let transfer = self.workspace_transfer(project, id, &workspace, &identity, cancellation);
        Ok(PreparedAcpWorkspace {
            workspace,
            identity,
            remote,
            execution,
            environment,
            lsp,
            skills,
            store: self.services.store.product().resources_at(
                self.services
                    .store
                    .product()
                    .session_resources_dir_for(&project.id, id)?,
            ),
            host_scratch: self
                .services
                .store
                .product()
                .session_scratch_dir_for(&project.id, id)?,
            transfer,
        })
    }
}

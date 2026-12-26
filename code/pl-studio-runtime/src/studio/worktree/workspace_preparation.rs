//! Product workspace allocation independent of Agent execution and model sessions.

#[cfg(test)]
mod cleanup_tests;

use super::worktree_lease::{
    WorkspaceEndpoint, WorkspaceIdentity, WorkspaceUsageLease, WorktreeLease, WorktreeLeaseOwner,
    WorktreeLeaseOwnerKind, WorktreeLeaseState,
};
use crate::agent::worktree::git_path::{workspace_path_text, workspace_paths_equal};
use crate::agent::worktree::{
    ExecutorWorktreeBackend, WorktreeBackend, WorktreeCleanupPolicy,
    WorktreeCreateFailureDisposition, WorktreeCreateSpec, WorktreeError, WorktreeHandle,
    WorktreeManager, WorktreeOwnership,
};
use crate::studio::records::WorkspaceRecord;
use crate::studio::worktree::worktree_lease::WorktreeLeasePhysical;
use crate::{AgentWorkspaceAssignmentSnapshot, AgentWorkspaceMode, AgentWorktreeSnapshot};
use anyhow::{Context, Result};
use std::{
    path::{Path, PathBuf},
    sync::Arc,
};

pub(in crate::studio) struct WorkspacePreparation<'a> {
    pub store: &'a crate::studio::StudioStore,
    pub usage: &'a WorkspaceUsageLease,
    pub project: &'a WorkspaceRecord,
    /// Already resolved by the owner; bot roots must not expand to an enclosing repository.
    pub project_root: PathBuf,
    pub root_thread_id: &'a str,
    pub child_id: &'a str,
    pub mode: AgentWorkspaceMode,
    pub writable_paths: Option<Vec<String>>,
    /// 根会话的工作区根；`local` 会话等于 canonical Project 路径，`worktree` 会话为
    /// 其自身 worktree。非 worktree child 的工作区根跟随该值。
    pub session_root: PathBuf,
    /// Frozen from the caller's authoritative ToolWorkspace, never its inherited directory row.
    pub caller_workspace: Option<WorkspaceIdentity>,
    /// For a managed caller checkout, retain its existing pool's repository rather than nesting
    /// another pool inside the caller worktree. This is not the spawn HEAD source.
    pub caller_repository_root: Option<PathBuf>,
}

/// A prepared ownership lease is promoted exactly once, before child publication.
pub(in crate::studio) struct PreparedWorktree {
    pub lease: WorktreeLease,
}

pub(in crate::studio) async fn prepare_workspace(
    worktrees: &WorktreeLeaseOwner,
    ssh_manager: &Arc<pl_tool::remote::SshManager>,
    request: WorkspacePreparation<'_>,
) -> Result<(AgentWorkspaceAssignmentSnapshot, Option<PreparedWorktree>)> {
    request
        .store
        .begin_thread_preparation(
            crate::studio::store::thread_preparation::PreparationIdentity {
                thread_id: request.child_id.to_owned(),
                workspace_id: request.project.id.clone(),
                parent_id: Some(request.root_thread_id.to_owned()),
                root_id: request.root_thread_id.to_owned(),
            },
        )
        .await?;
    let project_root = request.project_root;
    let session_root = request.session_root;
    let child_id = request.child_id.to_owned();
    let mode = request.mode;
    let remote = request.project.ssh_alias.is_some();
    if mode != AgentWorkspaceMode::Directory && request.writable_paths.is_some() {
        return Err(lifecycle_error(
            "only directory Profiles accept writablePaths",
        ));
    }
    let writable_paths = normalize_scope(request.writable_paths)?;
    let project_root_text = workspace_path_text(&project_root, remote)?;
    let session_root_text = workspace_path_text(&session_root, remote)?;

    let (assignment, lease) = match mode {
        AgentWorkspaceMode::Unrestricted => (
            AgentWorkspaceAssignmentSnapshot {
                mode,
                project_root: project_root_text,
                root: session_root_text,
                writable_paths: None,
                worktree: None,
                review_target: None,
            },
            None,
        ),
        AgentWorkspaceMode::Review => {
            return Err(lifecycle_error(
                "review creation must consume its verified target assignment",
            ));
        }
        AgentWorkspaceMode::Directory => {
            let writable_paths = writable_paths
                .map(|paths| {
                    paths
                        .into_iter()
                        .map(|path| {
                            let path = if path == "." {
                                session_root.clone()
                            } else {
                                session_root.join(path)
                            };
                            workspace_path_text(&path, remote).map_err(anyhow::Error::from)
                        })
                        .collect::<Result<Vec<_>>>()
                })
                .transpose()?;
            (
                AgentWorkspaceAssignmentSnapshot {
                    mode,
                    project_root: project_root_text,
                    root: session_root_text,
                    writable_paths,
                    worktree: None,
                    review_target: None,
                },
                None,
            )
        }
        AgentWorkspaceMode::Worktree => {
            let caller = request.caller_workspace.ok_or_else(|| {
                lifecycle_error("worktree spawn has no authoritative caller execution workspace")
            })?;
            let caller_root = PathBuf::from(&caller.root);
            let home = request.store.product().paths().home().to_owned();
            let (mut repository_root, mut manager, endpoint) = repository_manager(
                &home,
                ssh_manager,
                request.project.ssh_alias.as_deref(),
                &caller_root,
            )
            .await?;
            if endpoint != caller.endpoint {
                return Err(lifecycle_error(
                    "caller execution endpoint changed during worktree spawn",
                ));
            }
            let actual = super::worktree_lease::resolve_physical_workspace(
                ssh_manager,
                request.project,
                &caller_root,
            )
            .await?;
            if actual != caller {
                return Err(lifecycle_error(
                    "caller execution canonical identity changed during worktree spawn",
                ));
            }
            if let Some(owned_repository) = request.caller_repository_root {
                let (backend, pool_root, rebound) = backend_for(
                    &home,
                    ssh_manager,
                    request.project.ssh_alias.as_deref(),
                    &owned_repository,
                    WorktreeBackendRoot::Repository,
                )
                .await?;
                if rebound != caller.endpoint {
                    return Err(lifecycle_error(
                        "managed caller repository endpoint changed",
                    ));
                }
                repository_root = owned_repository;
                manager = WorktreeManager::new(pool_root, repository_root.clone(), backend);
            }
            let base_commit = manager.clean_spawn_head(&caller_root).await?;
            let caller_common = manager.git_common_dir(&caller_root).await?;
            if caller_common.is_none()
                || caller_common != manager.git_common_dir(&repository_root).await?
            {
                return Err(lifecycle_error(
                    "caller execution checkout differs from the resolved Git repository",
                ));
            }
            let ownership = WorktreeOwnership::Child {
                child_id: child_id.clone(),
            };
            let path = WorktreeManager::allocate_path(
                manager.pool_root(),
                &repository_root,
                request.root_thread_id,
                &ownership,
            );

            let identity = WorkspaceIdentity::canonical(
                endpoint.clone(),
                workspace_path_text(&path, remote)?,
            )?;
            worktrees.assign_workspace(request.usage, identity.clone())?;
            request
                .store
                .bind_thread_preparation(&child_id, &identity)
                .await?;
            request
                .store
                .bind_workspace_identity(&child_id, &identity)
                .await?;
            // 远端 lease 的仓库根与 worktree 路径必须记录为 POSIX：会话工作区根、workspace
            // 打开参数与 git 路径参数都从该记录派生，宿主分隔符不得进入 durable 事实。
            let repository_root_text = workspace_path_text(&repository_root, remote)?;
            let durable = WorktreeLease {
                git_phase: pl_studio_storage::worktree_lease::LeaseGitPhase::CreateRequested,
                revision: 1,
                state: WorktreeLeaseState::Prepared,
                owner_kind: WorktreeLeaseOwnerKind::Child,
                owner_thread_id: child_id.clone(),
                root_thread_id: request.root_thread_id.to_owned(),
                workspace_id: request.project.id.clone(),
                ssh_alias: request.project.ssh_alias.clone(),
                repository_root: repository_root_text.clone(),
                path: workspace_path_text(&path, remote)?,
                base_commit: base_commit.clone(),
                base_ref: None,
                head_commit: Some(base_commit.clone()),
                branch_name: None,
                snapshot_ref: None,
                snapshot_commit: None,
                migration_state: pl_studio_storage::worktree_lease::WorktreeMigrationState::None,
                legacy_path: None,
            };
            let current = super::worktree_lease::resolve_physical_workspace(
                ssh_manager,
                request.project,
                &caller_root,
            )
            .await?;
            if current != caller || manager.clean_spawn_head(&caller_root).await? != base_commit {
                return Err(lifecycle_error(
                    "caller execution identity or HEAD changed before worktree creation",
                ));
            }
            worktrees.record_durable(durable.clone()).await?;
            worktrees.preserve_workspace_resources(&child_id, identity);
            let handle = create_prepared_worktree(
                worktrees,
                &manager,
                &durable,
                WorktreeCreateSpec {
                    repo_root: repository_root.clone(),
                    root_thread_id: request.root_thread_id.to_owned(),
                    ownership,
                    base_commit: base_commit.clone(),
                },
            )
            .await?;
            if !workspace_paths_equal(&handle.path, &path, remote)? {
                let mut retained = durable;
                retained.transition(WorktreeLeaseState::Preserved);
                worktrees.record_durable(retained).await?;
                return Err(WorktreeError::IdentityMismatch(
                    "created child path differs from its original allocation".into(),
                )
                .into());
            }
            let (site, registered) = manager.removal_site(&handle).await?;
            anyhow::ensure!(registered, "new child worktree registration disappeared");
            worktrees.record_created_site(
                &durable,
                super::worktree_lease::CreatedWorktreeSite {
                    site: site.context("new child worktree physical site disappeared")?,
                    pool_ignore_was_absent: !manager.has_session_pool_ignore(&handle).await?,
                },
            )?;
            let path_text = durable.path.clone();

            (
                AgentWorkspaceAssignmentSnapshot {
                    mode,
                    project_root: project_root_text,
                    root: path_text.clone(),
                    writable_paths: None,
                    worktree: Some(AgentWorktreeSnapshot {
                        repository_root: repository_root_text,
                        path: path_text,
                        base_commit,
                    }),
                    review_target: None,
                },
                Some(PreparedWorktree { lease: durable }),
            )
        }
    };

    if mode != AgentWorkspaceMode::Worktree {
        let identity = super::worktree_lease::resolve_physical_workspace(
            ssh_manager,
            request.project,
            Path::new(&assignment.root),
        )
        .await?;
        worktrees.assign_workspace(request.usage, identity.clone())?;
        request
            .store
            .bind_thread_preparation(&child_id, &identity)
            .await?;
        request
            .store
            .bind_workspace_identity(&child_id, &identity)
            .await?;
    }
    Ok((assignment, lease))
}

pub(in crate::studio) enum WorktreeBackendRoot {
    Project,
    Repository,
}

pub(in crate::studio) async fn backend_for(
    home: &Path,
    ssh_manager: &Arc<pl_tool::remote::SshManager>,
    ssh_alias: Option<&str>,
    project_root: &Path,
    kind: WorktreeBackendRoot,
) -> Result<(Arc<dyn WorktreeBackend>, PathBuf, WorkspaceEndpoint)> {
    let (executor, endpoint) = executor_for(ssh_manager, ssh_alias, project_root, kind).await?;
    let pool_root = worktree_pool_root(home, &executor)?;
    Ok((
        Arc::new(ExecutorWorktreeBackend::new(executor)),
        pool_root,
        endpoint,
    ))
}

async fn executor_for(
    ssh_manager: &Arc<pl_tool::remote::SshManager>,
    ssh_alias: Option<&str>,
    project_root: &Path,
    kind: WorktreeBackendRoot,
) -> Result<(pl_remote_helper::Executor, WorkspaceEndpoint)> {
    let (executor, endpoint) = match ssh_alias {
        Some(server_id) => {
            let host = ssh_manager
                .open_workspace_binding(server_id, project_root.to_string_lossy().into_owned())
                .await?;
            if matches!(kind, WorktreeBackendRoot::Repository)
                && host.files().canonical_path() != project_root.to_string_lossy()
            {
                anyhow::bail!("repository canonical identity changed");
            }
            (
                host.files().executor().clone(),
                WorkspaceEndpoint::from_profile(Some(&host.profile)),
            )
        }
        None => (
            pl_remote_helper::Executor::local()?,
            WorkspaceEndpoint::Local,
        ),
    };
    Ok((executor, endpoint))
}

/// Managed user-level worktree pool root for one execution target.
///
/// Local targets use `<studio home>/worktrees`; a remote target uses
/// `<remote home>/.anywork/worktrees` from its own reported home directory. A target that
/// reports no home fails instead of silently falling back to a project-internal pool.
pub(in crate::studio) fn worktree_pool_root(
    home: &Path,
    executor: &pl_remote_helper::Executor,
) -> Result<PathBuf> {
    if executor.is_local() {
        return Ok(home.join(pl_tool::workspace::WORKTREES_HOME_DIR));
    }
    let remote_home = pl_tool::remote::target_home_dir(executor)?
        .ok_or_else(|| lifecycle_error("the remote target did not report its home directory"))?;
    let root = format!(
        "{}/.anywork/{}",
        remote_home.trim_end_matches('/'),
        pl_tool::workspace::WORKTREES_HOME_DIR
    );
    Ok(PathBuf::from(
        pl_tool::remote::normalize_remote_absolute_path(&root)?,
    ))
}

pub(in crate::studio) async fn manager_from_lease(
    store: &crate::studio::StudioStore,
    ssh_manager: &Arc<pl_tool::remote::SshManager>,
    lease: &WorktreeLease,
    project_endpoint: Option<&WorkspaceEndpoint>,
) -> Result<WorktreeManager> {
    let repository_root = PathBuf::from(&lease.repository_root);
    let home = store.product().paths().home().to_owned();
    let (backend, pool_root, endpoint) = backend_for(
        &home,
        ssh_manager,
        lease.ssh_alias.as_deref(),
        &repository_root,
        WorktreeBackendRoot::Repository,
    )
    .await?;
    if project_endpoint.is_some_and(|expected| expected != &endpoint) {
        return Err(lifecycle_error(
            "SSH repository endpoint changed while resolving",
        ));
    }
    if let Some(identity) = store.workspace_identity(&lease.owner_thread_id).await?
        && (endpoint != identity.endpoint || !identity.matches_root(&lease.path))
    {
        return Err(lifecycle_error(
            "worktree lease endpoint changed from its frozen physical identity",
        ));
    }
    // Legacy inspection/restoration is not deletion authority. Every destructive caller below
    // separately requires cleanup_identity, which refuses an SSH lease lacking its old endpoint.
    Ok(WorktreeManager::new(pool_root, repository_root, backend))
}

pub(in crate::studio) async fn cleanup_identity(
    store: &crate::studio::StudioStore,
    lease: &WorktreeLease,
) -> anyhow::Result<WorkspaceIdentity> {
    lease.validate_identity()?;
    if let Some(identity) = store.workspace_identity(&lease.owner_thread_id).await? {
        anyhow::ensure!(
            identity.matches_root(&lease.path)
                && matches!(identity.endpoint, WorkspaceEndpoint::Ssh { .. })
                    == lease.ssh_alias.is_some(),
            "worktree physical binding no longer matches its lease"
        );
        return Ok(identity);
    }
    // Old local leases record an OS-canonical Git-derived path. An SSH alias without its original
    // endpoint does not prove a site; never grant deletion by resolving today's configuration.
    anyhow::ensure!(
        lease.ssh_alias.is_none(),
        "legacy SSH lease has no frozen physical endpoint; original resources preserved"
    );
    WorkspaceIdentity::canonical(WorkspaceEndpoint::Local, lease.path.clone())
}

/// Resolves a Project's repository root and returns the backend and manager anchored on
/// that resolved root.
///
/// 本地和 SSH 项目都以创建时解析出的仓库根作为 worktree backend 根：远端项目的
/// workspace handle 根、Git 工作目录与相对路径基准都取自该仓库根，而不是配置的 Project
/// 目录，因此 Project 目录是仓库子目录时同样成立。解析本身在 Project 目录上执行，返回的
/// manager 与 `manager_from_lease` 使用同一约定，创建路径因此与恢复、preview 和清理一致。
pub(in crate::studio) async fn repository_manager(
    home: &Path,
    ssh_manager: &Arc<pl_tool::remote::SshManager>,
    ssh_alias: Option<&str>,
    project_root: &Path,
) -> Result<(PathBuf, WorktreeManager, WorkspaceEndpoint)> {
    let (repository_root, endpoint) =
        project_repository(ssh_manager, ssh_alias, project_root).await?;
    let (backend, pool_root, rebound) = backend_for(
        home,
        ssh_manager,
        ssh_alias,
        &repository_root,
        WorktreeBackendRoot::Repository,
    )
    .await?;
    if endpoint != rebound {
        return Err(lifecycle_error(
            "SSH repository endpoint changed while resolving",
        ));
    }
    Ok((
        repository_root.clone(),
        WorktreeManager::new(pool_root, repository_root, backend),
        endpoint,
    ))
}

pub(in crate::studio) async fn project_repository(
    ssh_manager: &Arc<pl_tool::remote::SshManager>,
    ssh_alias: Option<&str>,
    project_root: &Path,
) -> Result<(PathBuf, WorkspaceEndpoint)> {
    let (executor, endpoint) = executor_for(
        ssh_manager,
        ssh_alias,
        project_root,
        WorktreeBackendRoot::Project,
    )
    .await?;
    let resolver: Arc<dyn WorktreeBackend> = Arc::new(ExecutorWorktreeBackend::new(executor));
    let repository_root =
        WorktreeManager::resolve_repository_root(resolver.as_ref(), project_root).await?;
    Ok((repository_root, endpoint))
}

pub(in crate::studio) async fn create_root_session_worktree<F>(
    store: &crate::studio::StudioStore,
    worktrees: &WorktreeLeaseOwner,
    ssh_manager: &Arc<pl_tool::remote::SshManager>,
    project: &WorkspaceRecord,
    thread_id: &str,
    base_ref: Option<&str>,
    progress: &F,
) -> Result<WorktreeLease>
where
    F: Fn(crate::ThreadPreparationStage, Option<&str>, Option<&str>) + Send + Sync,
{
    use crate::ThreadPreparationStage;
    store
        .begin_thread_preparation(
            crate::studio::store::thread_preparation::PreparationIdentity {
                thread_id: thread_id.into(),
                workspace_id: project.id.clone(),
                parent_id: None,
                root_id: thread_id.into(),
            },
        )
        .await?;
    let usage = worktrees
        .reserve_project_workspace(thread_id, ssh_manager, project)
        .await?;
    progress(ThreadPreparationStage::ResolvingRepository, None, None);
    let project_root = resolved_project_root(project)?;
    let home = store.product().paths().home().to_owned();
    let (repository_root, manager, endpoint) =
        repository_manager(&home, ssh_manager, project.ssh_alias.as_deref(), &project_root)
            .await
            .map_err(|error| {
                error.context(crate::StudioError::new(
                    crate::StudioErrorCode::Unavailable,
                    "Could not resolve the project's Git repository. Check that the project is inside a Git repository and the repository is accessible.",
                    false,
                ))
            })?;
    // The chosen starting branch or reference is frozen here: a detached HEAD is created from
    // that commit, so no temporary branch ever pollutes the main repository.
    let base_ref = base_ref.map(str::trim).filter(|value| !value.is_empty());
    let base_commit = manager
        .resolve_ref(&repository_root, base_ref)
        .await
        .map_err(|error| {
            anyhow::Error::from(error).context(crate::StudioError::new(
                crate::StudioErrorCode::Unavailable,
                "Could not resolve the requested base reference. Check that the repository has the commit and is accessible.",
                false,
            ))
        })?;
    let ownership = WorktreeOwnership::Session {
        thread_id: thread_id.to_owned(),
    };
    let path = WorktreeManager::allocate_path(
        manager.pool_root(),
        &repository_root,
        thread_id,
        &ownership,
    );

    // 远端项目的 durable lease 记录 POSIX 形式；本地项目保留宿主形态。
    let remote = project.ssh_alias.is_some();
    anyhow::ensure!(
        worktrees.get(thread_id).is_none(),
        "root creation cannot replace an existing lease or rebuild an archived checkout"
    );
    let revision = 1;
    let durable = WorktreeLease {
        git_phase: pl_studio_storage::worktree_lease::LeaseGitPhase::CreateRequested,
        revision,
        state: WorktreeLeaseState::Prepared,
        owner_kind: WorktreeLeaseOwnerKind::Session,
        owner_thread_id: thread_id.to_owned(),
        root_thread_id: thread_id.to_owned(),
        workspace_id: project.id.clone(),
        ssh_alias: project.ssh_alias.clone(),
        repository_root: workspace_path_text(&repository_root, remote)?,
        path: workspace_path_text(&path, remote)?,
        base_commit: base_commit.clone(),
        base_ref: base_ref.map(str::to_owned),
        head_commit: Some(base_commit.clone()),
        branch_name: None,
        snapshot_ref: None,
        snapshot_commit: None,
        migration_state: pl_studio_storage::worktree_lease::WorktreeMigrationState::None,
        legacy_path: None,
    };
    let identity = WorkspaceIdentity::canonical(endpoint, durable.path.clone())?;
    worktrees.assign_workspace(&usage, identity.clone())?;
    store.bind_thread_preparation(thread_id, &identity).await?;
    store.bind_workspace_identity(thread_id, &identity).await?;
    worktrees.record_durable(durable.clone()).await?;
    worktrees.preserve_workspace_resources(thread_id, identity);
    progress(
        ThreadPreparationStage::CreatingWorktree,
        Some(&durable.path),
        None,
    );
    let handle = create_prepared_worktree(
        worktrees,
        &manager,
        &durable,
        WorktreeCreateSpec {
            repo_root: repository_root,
            root_thread_id: thread_id.to_owned(),
            ownership,
            base_commit,
        },
    )
    .await?;
    if !workspace_paths_equal(&handle.path, &path, remote)? {
        let mut retained = durable;
        retained.transition(WorktreeLeaseState::Preserved);
        worktrees.record_durable(retained).await?;
        return Err(WorktreeError::IdentityMismatch(
            "created root path differs from its original allocation".into(),
        )
        .into());
    }
    Ok(durable)
}

/// All removal entries retain the same durable sequence: ownership/intent → Git → result.
/// The caller owns its lifecycle/agent operation until this entire sequence settles.
pub(in crate::studio) async fn cleanup_workspace(
    store: &crate::studio::StudioStore,
    leases: &WorktreeLeaseOwner,
    manager: &WorktreeManager,
    lease: WorktreeLease,
    policy: WorktreeCleanupPolicy,
) -> Result<()> {
    anyhow::ensure!(
        store.agent_close(&lease.owner_thread_id).await?.is_none(),
        "closed child worktrees belong to their durable close owner, not generic Recovery cleanup"
    );
    lease.validate_identity()?;
    let identity = cleanup_identity(store, &lease).await?;
    let removal = leases.begin_workspace_cleanup(&lease.owner_thread_id, &identity, None)?;
    cleanup_worktree_checkout(leases, manager, lease, policy, None).await?;
    removal.complete();
    Ok(())
}

/// The caller holds the workspace removal permit and has established ownership.
/// A private creation must additionally match the site captured at Git creation.
pub(in crate::studio) async fn cleanup_worktree_checkout(
    leases: &WorktreeLeaseOwner,
    manager: &WorktreeManager,
    mut lease: WorktreeLease,
    policy: WorktreeCleanupPolicy,
    original_site: Option<&str>,
) -> Result<()> {
    let handle = WorktreeHandle {
        path: lease.path.clone().into(),
        base_commit: lease.base_commit.clone(),
    };
    if lease.state == WorktreeLeaseState::Cleaned {
        let (site, registered) = manager.removal_site(&handle).await?;
        anyhow::ensure!(
            site.is_none() && !registered,
            "terminal cleanup refuses a replacement checkout or registration"
        );
        leases.record_durable(lease).await?;
        return Ok(());
    }
    use pl_studio_storage::worktree_lease::LeaseGitPhase;
    let (site, registered) = match manager.removal_site(&handle).await {
        Ok(site) => site,
        Err(error) => {
            lease.transition(WorktreeLeaseState::Preserved);
            leases.record_durable(lease).await?;
            return Err(error.into());
        }
    };
    if let LeaseGitPhase::RemovalRequested { site: previous } = &lease.git_phase {
        anyhow::ensure!(
            site.is_none() || previous == &site,
            "replacement checkout preserved"
        );
    }
    if let Some(original) = original_site {
        // Only a previously recorded intent for this exact site can settle a
        // removal whose checkout and registration have already disappeared.
        if site.is_none()
            && !registered
            && matches!(
                &lease.git_phase,
                LeaseGitPhase::RemovalRequested { site: Some(previous) } if previous == original
            )
        {
            lease.transition(WorktreeLeaseState::Cleaned);
            leases.record_durable(lease).await?;
            return Ok(());
        }
        anyhow::ensure!(
            site.as_deref() == Some(original),
            "original private checkout is missing or was replaced; current site preserved"
        );
    }
    lease.transition(WorktreeLeaseState::CleanupRequested);
    lease.git_phase = LeaseGitPhase::RemovalRequested { site: site.clone() };
    leases.record_durable(lease.clone()).await?;
    if let Err(error) = manager
        .cleanup_with_authority(&handle, policy, site.as_deref())
        .await
    {
        lease.transition(WorktreeLeaseState::Preserved);
        leases.record_durable(lease).await?;
        return Err(error.into());
    }
    lease.transition(WorktreeLeaseState::Cleaned);
    leases.record_durable(lease).await?;
    Ok(())
}

/// A failure result is not proof that this operation created the path. Retain uncertain facts;
/// neither this helper nor unpublished cleanup removes a possible pre-existing checkout.
async fn create_prepared_worktree(
    worktrees: &WorktreeLeaseOwner,
    manager: &WorktreeManager,
    lease: &WorktreeLease,
    spec: WorktreeCreateSpec,
) -> Result<WorktreeHandle> {
    match manager.create(spec).await {
        Ok(handle) => Ok(handle),
        Err(failure) => {
            let mut retained = lease.clone();
            retained.transition(match failure.disposition() {
                WorktreeCreateFailureDisposition::NoSideEffects => WorktreeLeaseState::Cleaned,
                WorktreeCreateFailureDisposition::MayHaveCreated => WorktreeLeaseState::Preserved,
            });
            worktrees
                .record_durable(retained)
                .await
                .context("save actual creation failure disposition")?;
            Err(failure.into_error().into())
        }
    }
}

/// Resolves the actual root session site without changing its binding or rebuilding a checkout.
/// Local sessions use the caller's actual session directory (including an already-bound bot M),
/// while worktree sessions require their original Session lease and physical identity.
pub(in crate::studio) async fn root_session_workspace_root(
    store: &crate::studio::StudioStore,
    worktrees: &WorktreeLeaseOwner,
    directory: &crate::studio::StudioDirectoryState,
    ssh_manager: &Arc<pl_tool::remote::SshManager>,
    root: &crate::studio::records::DirectoryMember,
    project: &WorkspaceRecord,
    local_root: PathBuf,
) -> Result<(PathBuf, Option<WorktreeLease>)> {
    anyhow::ensure!(
        root.parent_thread_id.is_none()
            && root.agent.thread_id == root.root_thread_id
            && root.session.workspace_id == project.id,
        WorktreeError::IdentityMismatch("root/project: session association changed".into())
    );
    let frozen = store.workspace_identity(&root.agent.thread_id).await?;
    anyhow::ensure!(
        project.kind != crate::WorkspaceKind::Standalone
            || (root.session.workspace_mode == crate::ThreadWorkspaceMode::Local
                && project.ssh_alias.is_none()),
        "standalone sessions only support local workspaces"
    );
    if root.session.workspace_mode == crate::ThreadWorkspaceMode::Local {
        let actual =
            super::worktree_lease::resolve_physical_workspace(ssh_manager, project, &local_root)
                .await?;
        anyhow::ensure!(
            frozen.as_ref().is_none_or(|identity| *identity == actual),
            WorktreeError::IdentityMismatch("local root path or endpoint changed".into())
        );
        return Ok((PathBuf::from(actual.root), None));
    }
    let lease = worktrees.get(&root.agent.thread_id).ok_or_else(|| {
        WorktreeError::IdentityMismatch("owner: root session lease is missing".into())
    })?;
    lease.validate_identity()?;
    anyhow::ensure!(
        lease.owner_kind == WorktreeLeaseOwnerKind::Session
            && lease.owner_thread_id == root.agent.thread_id
            && lease.root_thread_id == root.agent.thread_id
            && lease.workspace_id == project.id
            && lease.ssh_alias == project.ssh_alias
            && !matches!(
                lease.state,
                WorktreeLeaseState::Cleaned | WorktreeLeaseState::CleanupRequested
            ),
        WorktreeError::IdentityMismatch(
            "owner/root/project/remote target or lease state differs from the root session".into()
        )
    );
    // 一次性位置迁移：远端旧池的会话工作树只在这次激活已经拿到活动远端执行器与远端主目录时
    // 搬到用户级池。失败保留原位置并把事实记在租约上，激活不因迁移中断。
    let lease = if super::migration::needs_remote_move(&lease) {
        let manager = manager_from_lease(store, ssh_manager, &lease, None).await?;
        match super::migration::migrate_remote_lease(store, worktrees, directory, &lease, &manager)
            .await
        {
            super::migration::RelocationAttempt::Settled(moved, outcome) => {
                tracing::info!(
                    target: "worktree",
                    owner = %moved.owner_thread_id,
                    outcome = ?outcome,
                    "remote legacy worktree relocated"
                );
                *moved
            }
            // The moved lease is the stored fact, so the retired lease must not be marked as
            // failed: that would move the saved location back into the retired pool.
            super::migration::RelocationAttempt::Incomplete {
                lease: moved,
                error,
            } => {
                tracing::warn!(
                    target: "worktree",
                    reason = "remote_legacy_migration_paths_unsynced",
                    owner = %moved.owner_thread_id,
                    %error,
                    "remote legacy worktree moved into the pool but a saved path still names the old location"
                );
                *moved
            }
            super::migration::RelocationAttempt::Unmoved(error) => {
                tracing::warn!(
                    target: "worktree",
                    reason = "remote_legacy_migration_failed",
                    owner = %lease.owner_thread_id,
                    %error,
                    "remote legacy worktree kept its original location"
                );
                super::migration::mark_migration_failed(worktrees, &lease)
                    .await
                    .unwrap_or_else(|| lease.clone())
            }
        }
    } else {
        lease
    };
    // 迁移成功后会话目录记录已经指向新位置；这里读当前事实，不使用迁移前的快照。
    let session_path = store
        .directory_member(&root.agent.thread_id)?
        .map(|member| member.session.workspace_path)
        .unwrap_or_else(|| root.session.workspace_path.clone());
    anyhow::ensure!(
        workspace_paths_equal(
            Path::new(&session_path),
            Path::new(&lease.path),
            project.ssh_alias.is_some(),
        )?,
        WorktreeError::IdentityMismatch(
            "owner/root/project/remote target or lease state differs from the root session".into()
        )
    );
    let frozen = store.workspace_identity(&root.agent.thread_id).await?;
    let frozen = frozen.ok_or_else(|| {
        WorktreeError::IdentityMismatch("root worktree has no frozen physical identity".into())
    })?;
    anyhow::ensure!(
        frozen.matches_root(&lease.path),
        WorktreeError::IdentityMismatch(
            "root worktree path differs from its frozen identity".into()
        )
    );
    // Checks the currently configured transport against the frozen endpoint before Git I/O.
    let manager = manager_from_lease(store, ssh_manager, &lease, None).await?;
    let home = store.product().paths().home().to_owned();
    let (repository_root, _, endpoint) = repository_manager(
        &home,
        ssh_manager,
        project.ssh_alias.as_deref(),
        &resolved_project_root(project)?,
    )
    .await?;
    anyhow::ensure!(
        endpoint == frozen.endpoint
            && workspace_paths_equal(
                &repository_root,
                Path::new(&lease.repository_root),
                project.ssh_alias.is_some(),
            )?,
        WorktreeError::IdentityMismatch(
            "repository/endpoint: session lease differs from its frozen binding".into()
        )
    );
    let actual = super::worktree_lease::resolve_physical_workspace(
        ssh_manager,
        project,
        Path::new(&lease.path),
    )
    .await?;
    anyhow::ensure!(
        actual == frozen,
        WorktreeError::IdentityMismatch("root worktree canonical path or endpoint changed".into())
    );
    manager
        .verify(&WorktreeHandle {
            path: PathBuf::from(&lease.path),
            base_commit: lease.base_commit.clone(),
        })
        .await?;
    Ok((PathBuf::from(&lease.path), Some(lease)))
}

pub(in crate::studio) fn validate_root_session_lease(
    lease: &WorktreeLease,
    project: &WorkspaceRecord,
    root_thread_id: &str,
) -> std::result::Result<(), WorktreeError> {
    lease.validate_identity()?;
    if lease.owner_kind != WorktreeLeaseOwnerKind::Session
        || lease.owner_thread_id != root_thread_id
        || lease.workspace_id != project.id
        || lease.ssh_alias != project.ssh_alias
        || matches!(
            lease.state,
            WorktreeLeaseState::Cleaned | WorktreeLeaseState::CleanupRequested
        )
    {
        return Err(WorktreeError::IdentityMismatch(
            "owner/project/remote target differs from the root lease".into(),
        ));
    }
    Ok(())
}

pub(in crate::studio) fn resolved_project_root(project: &WorkspaceRecord) -> Result<PathBuf> {
    if project.ssh_alias.is_some() {
        let value = workspace_path_text(Path::new(project.path.trim()), true)?;
        if value == "/" {
            return Err(lifecycle_error(format!(
                "invalid remote project workspace: {}",
                project.path
            )));
        }
        Ok(PathBuf::from(value))
    } else {
        pl_tool::workspace::resolve_workspace_root(&PathBuf::from(&project.path))
            .map_err(anyhow::Error::from)
    }
}

fn lifecycle_error(error: impl Into<String>) -> anyhow::Error {
    WorktreeError::InvalidResource(error.into()).into()
}

fn normalize_scope(requested: Option<Vec<String>>) -> Result<Option<Vec<String>>> {
    let Some(requested) = requested else {
        return Ok(None);
    };
    let mut normalized = std::collections::BTreeSet::new();
    for path in requested {
        let value = path.trim();
        if value.is_empty()
            || value.contains(['\\', '\0', ':'])
            || value.starts_with('/')
            || value.contains("//")
        {
            return Err(lifecycle_error(format!(
                "invalid project-relative write directory: {path}"
            )));
        }
        let mut parts = Vec::new();
        for component in value.split('/') {
            match component {
                ".." => {
                    return Err(lifecycle_error(format!(
                        "write directory escapes the project: {path}"
                    )));
                }
                "." | "" => {}
                part => parts.push(part),
            }
        }
        normalized.insert(if parts.is_empty() {
            ".".to_owned()
        } else {
            parts.join("/")
        });
    }
    if normalized.contains(".") {
        return Ok(Some(vec![".".to_owned()]));
    }
    let mut compact: Vec<String> = Vec::new();
    for candidate in normalized {
        if !compact.iter().any(|parent| {
            candidate
                .strip_prefix(parent)
                .is_some_and(|tail| tail.starts_with('/'))
        }) {
            compact.push(candidate);
        }
    }
    Ok(Some(compact))
}

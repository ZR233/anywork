//! Frozen physical targets and weak command leases for one active Thread incarnation.
use super::{
    StudioThreadFactory,
    errors::resource_error,
    thread_tools::{CatalogPreparation, ThreadToolAssembly},
};
use crate::{
    session::{ClosePurpose, StudioThreadTools, ThreadAssemblyError},
    studio::WorkspaceRecord,
};
use any_agent::thread::ThreadSnapshot;
use pl_lsp::runtime::{LspResult, LspWorkspaceLease, LspWorkspaceRelease};
use pl_tool::workspace::{ToolWorkspace, WorkspaceBoundary};

pub(crate) struct SshExecutorCut {
    current: tokio::sync::watch::Receiver<Option<pl_remote_helper::ExecutorId>>,
    expected: Option<pl_remote_helper::ExecutorId>,
}

impl SshExecutorCut {
    pub(crate) fn is_current(&self) -> bool {
        *self.current.borrow() == self.expected
    }
}

#[derive(Clone)]
pub(crate) struct ToolBinding {
    pub assignment: Option<crate::AgentWorkspaceAssignmentSnapshot>,
    pub workspace_usage: crate::studio::worktree::worktree_lease::WeakWorkspaceUsageLease,
    pub lifetime: std::sync::Arc<ThreadToolLifetime>,
    pub incarnation: std::sync::Arc<()>,
    pub authorization: any_agent::tool::opaque::ToolAuthorization,
    pub catalog: Option<std::sync::Arc<pl_tool::skill::FrozenSkillCatalog>>,
    /// Bounded names introduced since this live Thread's initial catalog.
    pub added_skills: std::sync::Arc<[String]>,
    pub policy_key: String,
    pub policies: std::collections::BTreeMap<
        String,
        any_agent::tool::execution_policy::ExecutionPolicyHandle,
    >,
    pub project: WorkspaceRecord,
    pub workspace: ToolWorkspace,
    pub execution_facts: Vec<any_agent::thread::RuntimeFact>,
    pub workspace_unavailable: bool,
    pub workspace_authorization: any_agent::tool::opaque::ToolAuthorization,
    pub remote: Option<pl_tool::remote::SshWorkspaceBinding>,
    pub lsp_lease: Option<pl_lsp::runtime::LspWorkspaceLease>,
    pub lsp_binding_id: Option<String>,
    pub mcp_owner: Option<std::sync::Weak<super::mcp::ThreadMcpOwner>>,
    pub ssh_profile: Option<pl_tool::remote::SshServerProfile>,
}

impl ToolBinding {
    /// A disconnected profile is not proof: recover the exact executor
    /// and ordinary project root from this binding, without opening a connection.
    fn disconnected_lsp_workspace(
        &self,
    ) -> Option<(
        pl_remote_helper::Executor,
        crate::studio::worktree::worktree_lease::WorkspaceIdentity,
    )> {
        use crate::studio::worktree::worktree_lease::{WorkspaceEndpoint, WorkspaceIdentity};
        use std::path::Path;

        let remote = self.remote.as_ref()?;
        let executor = remote.execution.executor();
        let lsp = self.lsp_lease.as_ref()?;
        let workspace = self.workspace.workspace();
        let root = Path::new(remote.execution.root());
        if executor.is_local()
            || !executor.is_closed()
            || self.project.ssh_alias.as_deref() != Some(remote.profile.alias.as_str())
            || workspace.boundary() != WorkspaceBoundary::HostPermitted
            || workspace
                .session_files()
                .is_some_and(|files| files.is_flat())
            || root != workspace.root()
            || root != workspace.project_root()
            || root != Path::new(&self.project.path)
            || self.assignment.as_ref().is_some_and(|assignment| {
                assignment.worktree.is_some()
                    || assignment.mode == crate::AgentWorkspaceMode::Worktree
            })
            || lsp.workspace_root() != root
            || lsp.owner() != Some(self.project.id.as_str())
        {
            return None;
        }
        // The shared LSP host is bound only to this project root and executor;
        // it does not own this member's dedicated SessionFiles allocation.
        let identity = WorkspaceIdentity::canonical(
            WorkspaceEndpoint::from_profile(Some(&remote.profile)),
            remote.execution.root().to_owned(),
        )
        .ok()?;
        Some((executor.clone(), identity))
    }

    pub(in crate::studio) fn lsp_transport_active(&self) -> bool {
        self.remote
            .as_ref()
            .is_none_or(|remote| !remote.execution.executor().is_closed())
    }

    pub(in crate::studio) fn ssh_workspace_refresh_needed(
        &self,
        published: Option<pl_remote_helper::ExecutorId>,
    ) -> bool {
        let Some(remote) = &self.remote else {
            return false;
        };
        if self.lifetime.target_invalidated() {
            return !self.workspace_unavailable;
        }
        let executor = remote.execution.executor();
        if self.workspace_unavailable {
            // The offline bundle does not contain runnable remote tools. A
            // newly published connection must be installed before admitting input.
            published.is_some_and(|id| id != executor.id())
        } else {
            executor.is_closed() || published != Some(executor.id())
        }
    }

    pub(crate) fn guard_registration(
        &self,
        registration: any_agent::tool::opaque::Registration,
    ) -> Option<any_agent::tool::opaque::Registration> {
        let workspace_only = matches!(
            registration.tool_id(),
            "show_files" | "view_image" | "skills_list" | "skill_view" | "skill_manage"
        ) || registration.tool_id().starts_with("git_")
            || registration.tool_id().starts_with("lsp_");
        if workspace_only && self.workspace_unavailable {
            return None;
        }
        let registration = if workspace_only {
            registration.guard_authorization(&self.workspace_authorization)
        } else {
            registration
        };
        Some(registration.guard_authorization(&self.authorization))
    }
}

pub(crate) struct ThreadToolLifetime {
    pub(crate) commands: crate::session::host_workspace_tools::CommandProcesses,
    pub(crate) gate: std::sync::Arc<tokio::sync::Mutex<()>>,
    pub(crate) cancellation: tokio_util::sync::CancellationToken,
    qualification_gate: std::sync::Mutex<()>,
    target_invalidated: std::sync::atomic::AtomicBool,
    lsp_binding_updates: std::sync::Arc<tokio::sync::Notify>,
    pub(in crate::studio) refresh_updates: tokio::sync::watch::Sender<u64>,
}

impl ThreadToolLifetime {
    pub(crate) fn new(lsp_binding_updates: std::sync::Arc<tokio::sync::Notify>) -> Self {
        Self {
            commands: std::sync::Arc::new(pl_tool::command::CommandProcessManager::unbound()),
            gate: std::sync::Arc::new(tokio::sync::Mutex::new(())),
            cancellation: tokio_util::sync::CancellationToken::new(),
            qualification_gate: std::sync::Mutex::new(()),
            target_invalidated: std::sync::atomic::AtomicBool::new(false),
            lsp_binding_updates,
            refresh_updates: tokio::sync::watch::Sender::new(0),
        }
    }

    pub(crate) fn cancel(&self) {
        let _qualification = self
            .qualification_gate
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        self.cancellation.cancel();
        self.lsp_binding_updates.notify_one();
    }

    pub(in crate::studio) fn request_tool_refresh(&self) {
        self.refresh_updates.send_modify(|revision| *revision += 1);
    }

    pub(crate) fn target_invalidated(&self) -> bool {
        self.target_invalidated
            .load(std::sync::atomic::Ordering::Acquire)
    }

    fn invalidate_target(&self) {
        self.target_invalidated
            .store(true, std::sync::atomic::Ordering::Release);
        self.lsp_binding_updates.notify_one();
        self.request_tool_refresh();
    }

    pub(crate) fn qualification_guard(&self) -> std::sync::MutexGuard<'_, ()> {
        self.qualification_gate
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }
}

#[cfg(test)]
impl Default for ThreadToolLifetime {
    fn default() -> Self {
        Self::new(std::sync::Arc::new(tokio::sync::Notify::new()))
    }
}

impl StudioThreadFactory {
    pub(in crate::studio) fn retry_tool_refresh(&self, id: &str) {
        if let Some(binding) = self.binding_snapshot(id) {
            binding.lifetime.request_tool_refresh();
        }
    }

    pub(crate) fn binding_snapshots(&self) -> std::collections::BTreeMap<String, ToolBinding> {
        let scopes = self
            .scopes
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .iter()
            .filter_map(|(id, scope)| scope.upgrade().map(|scope| (id.clone(), scope)))
            .collect::<Vec<_>>();
        scopes
            .into_iter()
            .filter_map(|(id, scope)| scope.binding().map(|binding| (id, binding)))
            .collect()
    }

    pub(crate) fn binding_snapshot(&self, id: &str) -> Option<ToolBinding> {
        self.resource_scope(id)?.binding()
    }

    /// Reads the actual execution workspace from Core's current package.
    pub(super) fn actual_tool_workspace(
        &self,
        id: &str,
    ) -> Result<(ToolWorkspace, WorkspaceRecord), ThreadAssemblyError> {
        let binding = self
            .binding_snapshot(id)
            .ok_or(any_agent::thread::ThreadError::Closed)?;
        if binding.lifetime.cancellation.is_cancelled()
            || !binding.authorization.is_active()
            || !binding.workspace_authorization.is_active()
            || binding.workspace_unavailable
        {
            return Err(ThreadAssemblyError::Closed);
        }
        Ok((binding.workspace, binding.project))
    }

    pub(crate) fn tool_operation(
        &self,
        id: &str,
    ) -> Result<
        (
            std::sync::Arc<tokio::sync::Mutex<()>>,
            tokio_util::sync::CancellationToken,
        ),
        ThreadAssemblyError,
    > {
        let binding = self
            .binding_snapshot(id)
            .ok_or(any_agent::thread::ThreadError::Closed)?;
        Ok((
            binding.lifetime.gate.clone(),
            binding.lifetime.cancellation.clone(),
        ))
    }

    pub(in crate::studio) fn tool_project(&self, id: &str) -> Option<WorkspaceRecord> {
        self.binding_snapshot(id)
            .as_ref()
            .map(|binding| binding.project.clone())
    }

    pub(crate) fn revoke_tool_binding(&self, id: &str, binding: &ToolBinding) {
        binding.authorization.revoke();
        if let Some(scope) = self.resource_scope(id) {
            scope.tool_binding.authorization_changed();
        }
    }

    fn revoke_workspace_binding(&self, id: &str, binding: &ToolBinding) {
        binding.workspace_authorization.revoke();
        if let Some(scope) = self.resource_scope(id) {
            scope.tool_binding.authorization_changed();
        }
    }

    /// Runs under the same tool-installation gate as the rest of a Native refresh.
    pub(in crate::studio) async fn retire_ssh_workspace_lsp_for_refresh(
        &self,
        id: &str,
        binding: &ToolBinding,
    ) -> Result<(), ThreadAssemblyError> {
        self.revoke_workspace_binding(id, binding);
        if let Some(lease) = &binding.lsp_lease {
            let disconnected_shared_executor = if binding.lifetime.target_invalidated() {
                None
            } else {
                binding
                    .disconnected_lsp_workspace()
                    .and_then(|(executor, identity)| {
                        self.services
                            .worktrees
                            .holds_shared_ssh_runtime_workspace(id, &identity)
                            .then_some(executor)
                    })
            };
            retire_lsp_user(id, lease, disconnected_shared_executor.as_ref())
                .await
                .map_err(|error| resource_error("close old SSH LSP lease", error))?;
        }
        Ok(())
    }

    pub(crate) fn bundle_facts(
        binding: &ToolBinding,
        snapshot: &ThreadSnapshot,
    ) -> Vec<any_agent::thread::RuntimeFact> {
        let mut facts = binding.execution_facts.clone();
        if binding.workspace_unavailable && binding.lifetime.target_invalidated() {
            facts.push(any_agent::thread::RuntimeFact {
                source_id: crate::instruction::PROJECT_INSTRUCTIONS_SOURCE.into(),
                content: Vec::new(),
            });
        }
        if let Some(fact) = obsolete_catalog_fact(&snapshot.runtime_facts) {
            facts.push(fact);
        }
        facts
    }

    pub(in crate::studio) fn skill_suggestions(
        &self,
        id: &str,
        query: &str,
        snapshot: &ThreadSnapshot,
    ) -> Option<String> {
        let catalog = self.binding_snapshot(id)?.catalog?;
        let loaded = snapshot
            .extensions
            .values()
            .filter_map(|record| {
                pl_tool::skill::saved_skill_document(&record.payload)
                    .ok()
                    .flatten()
                    .map(|skill| skill.name)
            })
            .collect::<Vec<_>>();
        pl_tool::skill::build_skill_suggestions_from_catalog(catalog.snapshot(), query, &loaded)
    }

    pub(in crate::studio) fn invalidate_ssh_bindings(&self, server_id: &str) {
        for scope in self.resource_scopes() {
            if let Some(binding) = scope.binding()
                && binding.project.ssh_alias.as_deref() == Some(server_id)
            {
                binding.workspace_authorization.revoke();
                binding.lifetime.invalidate_target();
                scope.tool_binding.authorization_changed();
                if let Some(lease) = binding.lsp_lease {
                    drop(lease.close());
                }
            }
        }
    }

    pub(crate) async fn close_scope_tools(
        &self,
        id: &str,
        scope: &std::sync::Arc<crate::session::NativeResources>,
        purpose: ClosePurpose,
    ) -> Result<(), ThreadAssemblyError> {
        let lifetime = scope.tool_binding.with_binding(
            |binding: Option<&crate::studio::thread_factory::tool_bindings::ToolBinding>| {
                binding.map(|binding| binding.lifetime.clone())
            },
        );
        if let Some(lifetime) = &lifetime {
            lifetime.cancel();
        }
        let _guard = match &lifetime {
            Some(lifetime) => Some(lifetime.gate.lock().await),
            None => None,
        };
        let may_separate = purpose == ClosePurpose::Delete && !scope.candidates.has_obligations();
        let (lsp_lease, shared_workspace) =
            scope
                .tool_binding
                .with_binding(|binding: Option<&ToolBinding>| {
                    let Some(binding) = binding else {
                        return (None, None);
                    };
                    // No new work can be accepted by the original binding after the
                    // lifetime gate has drained its in-flight refreshes.
                    binding.authorization.revoke();
                    binding.workspace_authorization.revoke();
                    let shared_workspace = if may_separate {
                        binding.disconnected_lsp_workspace()
                    } else {
                        None
                    };
                    (binding.lsp_lease.clone(), shared_workspace)
                });
        if lifetime.is_some() {
            scope.tool_binding.authorization_changed();
        }
        let disconnected_shared_executor = shared_workspace.and_then(|(executor, identity)| {
            self.services
                .worktrees
                .holds_shared_ssh_runtime_workspace(id, &identity)
                .then_some(executor)
        });
        let (mcp_result, lsp_result) = tokio::join!(self.shutdown_scope_mcp(scope), async {
            let Some(lease) = lsp_lease else {
                return Ok(());
            };
            retire_lsp_user(id, &lease, disconnected_shared_executor.as_ref())
                .await
                .map_err(|source| ThreadAssemblyError::LspRelease {
                    source: Box::new(source),
                })
        });
        // Preserve the binding when either owner failed, so close can be retried.
        match (mcp_result, lsp_result) {
            (Err(source), lsp) => {
                let mcp = ThreadAssemblyError::McpRelease {
                    source: source.into_boxed_dyn_error(),
                };
                return Err(match lsp {
                    Ok(()) => mcp,
                    Err(lsp) => ThreadAssemblyError::SubtreeClose {
                        id: id.into(),
                        first: Box::new(mcp),
                        others: vec![(id.into(), lsp)],
                    },
                });
            }
            (Ok(()), result) => result?,
        }
        scope.tool_binding.release_binding();
        if lifetime.is_some() {
            self.notify_lsp_binding_changed();
        }
        if lifetime.is_some() && self.services.worktrees.get(id).is_none() {
            self.services
                .worktrees
                .release_stopped_runtime_resources(id);
        }
        Ok(())
    }

    pub(super) fn forget_tool_binding_if_current(
        &self,
        id: &str,
        lifetime: &std::sync::Arc<ThreadToolLifetime>,
    ) {
        if let Some(binding) = self.binding_snapshot(id)
            && std::sync::Arc::ptr_eq(&binding.lifetime, lifetime)
        {
            binding.lifetime.cancel();
            if let Some(lease) = &binding.lsp_lease {
                drop(lease.close());
            }
            self.notify_lsp_binding_changed();
        }
    }

    pub(in crate::studio) fn stop_all_tool_operations(&self) {
        for scope in self.resource_scopes() {
            if let Some(binding) = scope.binding() {
                binding.lifetime.cancel();
            }
        }
    }

    pub(crate) async fn remote_bundle_refresh_needed(
        &self,
        id: &str,
        config: &crate::config::InstructionsConfig,
    ) -> Result<bool, ThreadAssemblyError> {
        #[cfg(test)]
        self.model_preparation_pause.reach(id).await;
        let Some(binding) = self.binding_snapshot(id) else {
            return Ok(false);
        };
        let Some(remote) = &binding.remote else {
            return Ok(false);
        };
        let published = self
            .services
            .ssh_manager
            .subscribe_executor(&remote.profile.alias)
            .await;
        if binding.ssh_workspace_refresh_needed(*published.borrow()) {
            return Ok(true);
        }
        if binding.workspace_unavailable {
            return Ok(false);
        }
        let current = super::thread_seed::remote_project_fact(remote, config).await?;
        Ok(binding.ssh_workspace_refresh_needed(*published.borrow())
            || !binding.execution_facts.contains(&current))
    }

    pub(crate) async fn refresh_thread_tools(
        &self,
        id: &str,
        snapshot: &ThreadSnapshot,
        config: &crate::StudioConfig,
        route: &pl_model::config::ResolvedModelRoute,
        bot_tools_enabled: Option<bool>,
        cancellation: tokio_util::sync::CancellationToken,
    ) -> Result<(StudioThreadTools, Option<SshExecutorCut>, ToolBinding), ThreadAssemblyError> {
        let binding = self.binding_snapshot(id).ok_or_else(|| {
            ThreadAssemblyError::Identity(
                "Thread tool binding is unavailable; reactivate this Thread".into(),
            )
        })?;
        let thread = self
            .services
            .directory_state
            .thread_snapshot(id)
            .map_err(|error| super::errors::resource_error("read Native directory", error))?
            .map(crate::studio::ThreadRecord::from_directory_thread)
            .ok_or_else(|| ThreadAssemblyError::Identity(id.into()))?;
        let project = self
            .services
            .directory_state
            .project_snapshot()
            .await
            .into_iter()
            .find(|project| project.id == thread.workspace_id)
            .ok_or_else(|| {
                self.revoke_tool_binding(id, &binding);
                ThreadAssemblyError::InvalidatedBinding(
                    "project target disappeared; reactivate this Thread".into(),
                )
            })?;
        if let Err(error) = ensure_same_target(&binding.project, &project) {
            self.revoke_tool_binding(id, &binding);
            return Err(error);
        }
        if !binding.lifetime.target_invalidated()
            && let Err(error) =
                ensure_frozen_ssh_profile(&self.services.ssh_manager, binding.ssh_profile.as_ref())
                    .await
        {
            self.revoke_workspace_binding(id, &binding);
            binding.lifetime.invalidate_target();
            // This is the currently published binding being refreshed, not an unselected
            // candidate. Retire only its physical SSH generation; another connection may
            // already have taken this alias, and the independent host domain stays alive.
            if let Some(remote) = &binding.remote
                && let Err(shutdown) = self
                    .services
                    .ssh_manager
                    .disconnect_server_if_executor(
                        &remote.profile.alias,
                        remote.execution.executor().id(),
                    )
                    .await
            {
                tracing::error!(
                    thread_id = id,
                    alias = %remote.profile.alias,
                    executor_id = %remote.execution.executor().id(),
                    cause = %error,
                    error = %shutdown,
                    "invalidated workspace SSH connection shutdown failed"
                );
            }
        }
        let child = thread.parent_thread_id.is_some();
        let assignment = crate::studio::workspace_receipt::from_snapshot(snapshot)
            .map_err(|error| resource_error("decode workspace binding", error))?;
        if child {
            let (profile, _) = crate::studio::model_route::saved_profile(snapshot)
                .map_err(|error| resource_error("decode saved child Agent Profile", error))?
                .ok_or_else(|| {
                    ThreadAssemblyError::Identity(
                        "child has no frozen Agent Profile; reactivate this Thread".into(),
                    )
                })?;
            if assignment
                .as_ref()
                .is_some_and(|assignment| assignment.mode != profile.workspace_mode)
            {
                return Err(ThreadAssemblyError::Identity(
                    "saved child Profile conflicts with its workspace assignment".into(),
                ));
            }
        }
        let resources = self.services.store.product().resources_at(
            self.services
                .store
                .product()
                .session_resources_dir_for(&thread.workspace_id, &thread.id)
                .map_err(|error| resource_error("resolve refreshed session resources", error))?,
        );
        let mut workspace_unavailable = None;
        let mut ssh_executor = None;
        let remote = match &project.ssh_alias {
            Some(server) => {
                // 身份比较在同一 POSIX 表示上进行：`canonical_path` 由远端 helper 返回
                // 恒为 POSIX，会话工作区根也必须归一化后比较，否则 Windows 宿主形态会被
                // 误判为「目标已改变」。
                let requested = pl_tool::remote::normalize_remote_absolute_path(
                    &binding.workspace.root().to_string_lossy(),
                )
                .map_err(|error| resource_error("normalize Thread remote workspace", error))?;
                let previous = binding.remote.as_ref().ok_or_else(|| {
                    ThreadAssemblyError::Identity("missing frozen SSH workspace".into())
                })?;
                let current = self.services.ssh_manager.subscribe_executor(server).await;
                let expected = *current.borrow();
                ssh_executor = Some(SshExecutorCut { current, expected });
                let invalidated = binding.lifetime.target_invalidated();
                let host = if let Some(executor) = expected.filter(|_| !invalidated) {
                    let opening = self
                        .services
                        .ssh_manager
                        .active_workspace_binding_for_executor(server, requested.clone(), executor);
                    tokio::select! {
                        biased;
                        _ = cancellation.cancelled() => return Err(any_agent::thread::ThreadError::Cancelled.into()),
                        result = opening => match result {
                            Err(pl_tool::remote::SshError::Disconnected) => return Err(any_agent::thread::ThreadError::StaleRuntimeBundle.into()),
                            result => result.map_err(|error| resource_error("reopen Thread remote workspace", error))?,
                        },
                    }
                } else {
                    let reason = if invalidated {
                        "SSH target or credentials changed; reactivate this Thread"
                    } else {
                        "SSH connection is unavailable"
                    };
                    workspace_unavailable = Some(reason.to_owned());
                    previous.clone()
                };
                if host.files().canonical_path() != requested.as_str() {
                    self.revoke_tool_binding(id, &binding);
                    return Err(ThreadAssemblyError::InvalidatedBinding(
                        "remote workspace target changed; reactivate this Thread".into(),
                    ));
                }
                Some(host)
            }
            None => None,
        };
        let same_connection = match (&binding.remote, &remote) {
            (Some(previous), Some(current)) => {
                previous.execution.is_same_binding(&current.execution)
            }
            (None, None) => true,
            _ => false,
        };
        let policy_changed =
            binding.policy_key != super::thread_tools::approval_policy_key(config, route);
        if policy_changed {
            self.revoke_tool_binding(id, &binding);
        }
        if !same_connection || (workspace_unavailable.is_some() && !binding.workspace_unavailable) {
            self.retire_ssh_workspace_lsp_for_refresh(id, &binding)
                .await?;
        }
        let workspace_authorization = if binding.workspace_authorization.is_active() {
            binding.workspace_authorization.clone()
        } else {
            any_agent::tool::opaque::ToolAuthorization::unique()
        };
        let mut prepared = self
            .prepare_thread_tools_with(
                ThreadToolAssembly {
                    workspace_usage: binding
                        .workspace_usage
                        .upgrade()
                        .ok_or(any_agent::thread::ThreadError::Closed)?,
                    thread_id: id,
                    cancellation: &cancellation,
                    config,
                    route,
                    project: &project,
                    root_thread_id: &thread.root_thread_id,
                    workspace: binding.workspace.clone(),
                    store: resources,
                },
                &binding.lifetime,
                workspace_authorization.clone(),
                CatalogPreparation::Refresh {
                    bot_tools_enabled,
                    lsp_lease: binding.lsp_lease.clone(),
                    policy_key: binding.policy_key.clone(),
                    policies: binding.policies.clone(),
                    remote: remote.map(Box::new),
                    workspace_unavailable: workspace_unavailable.clone(),
                },
            )
            .await
            .map_err(|error| {
                if policy_changed {
                    ThreadAssemblyError::InvalidatedBinding(format!(
                        "authorization policy changed; catalog preparation failed: {error:#}"
                    ))
                } else {
                    error
                }
            })?;
        if child {
            let (profile, _) = crate::studio::model_route::saved_profile(snapshot)
                .map_err(|error| resource_error("decode review role for tool refresh", error))?
                .ok_or_else(|| {
                    ThreadAssemblyError::Identity("child has no frozen Profile".into())
                })?;
            if let Some(assignment) = &assignment {
                Self::configure_review_finish(&mut prepared.tools, id, &profile, assignment)?;
            }
        }
        if !child {
            crate::mode::saved_registered_mode(snapshot)
                .map_err(|error| resource_error("read Mode snapshot for tool refresh", error))?
                .ok_or_else(|| {
                    ThreadAssemblyError::Identity("current Mode snapshot is unavailable".into())
                })?;
            prepared.tools =
                prepared
                    .tools
                    .with_tools(crate::workflow_tool::workflow_registrations(
                        crate::mode::workflow_binding_from_snapshot,
                    )?);
        }
        let candidate = prepared.prepare_binding(ToolBinding {
            incarnation: std::sync::Arc::new(()),
            authorization: if binding.authorization.is_active() {
                binding.authorization.clone()
            } else {
                any_agent::tool::opaque::ToolAuthorization::unique()
            },
            workspace_unavailable: workspace_unavailable.is_some(),
            workspace_authorization,
            policy_key: super::thread_tools::approval_policy_key(config, route),
            ..binding
        });
        Ok((prepared.tools, ssh_executor, candidate))
    }
}

async fn retire_lsp_user(
    id: &str,
    lease: &LspWorkspaceLease,
    disconnected_shared_executor: Option<&pl_remote_helper::Executor>,
) -> LspResult<()> {
    match lease.retire_user(disconnected_shared_executor).await? {
        LspWorkspaceRelease::Released => {}
        LspWorkspaceRelease::ReleasedWithIssues { issue_count } => {
            tracing::warn!(
                thread_id = id,
                reason = "lsp_released_with_issues",
                issue_count,
                "member LSP user retired"
            );
        }
        LspWorkspaceRelease::DisconnectedProcessRetained {
            executor_id,
            issue_count,
        } => {
            tracing::warn!(
                thread_id = id,
                %executor_id,
                reason = "lsp_disconnected_process_retained",
                issue_count,
                "member LSP user retired; original partition retains process reclamation"
            );
        }
    }
    Ok(())
}

fn obsolete_catalog_fact(
    runtime_facts: &[any_agent::thread::RuntimeFact],
) -> Option<any_agent::thread::RuntimeFact> {
    let previous = runtime_facts
        .iter()
        .find(|fact| fact.source_id == "studio.skills")?;
    (!previous.content.is_empty()).then(|| any_agent::thread::RuntimeFact {
        source_id: "studio.skills".into(),
        content: Vec::new(),
    })
}

pub(super) async fn ensure_frozen_ssh_profile(
    manager: &pl_tool::remote::SshManager,
    previous: Option<&pl_tool::remote::SshServerProfile>,
) -> Result<(), ThreadAssemblyError> {
    if let Some(previous) = previous {
        let current = manager
            .list_servers()
            .await
            .into_iter()
            .find(|entry| entry.profile.alias == previous.alias)
            .map(|entry| entry.profile);
        if current.as_ref() != Some(previous) {
            return Err(ThreadAssemblyError::InvalidatedBinding(
                "SSH target configuration changed; reactivate this Thread".into(),
            ));
        }
    }
    Ok(())
}

fn ensure_same_target(
    previous: &WorkspaceRecord,
    current: &WorkspaceRecord,
) -> Result<(), ThreadAssemblyError> {
    if previous.id != current.id
        || previous.path != current.path
        || previous.ssh_alias != current.ssh_alias
    {
        return Err(ThreadAssemblyError::InvalidatedBinding("physical workspace target changed; reactivate this Thread before accessing the new target".into()));
    }
    Ok(())
}

#[cfg(test)]
mod skill_fact_tests {
    use super::*;
    use any_agent::context::ContextContent;

    #[test]
    fn removes_only_the_active_legacy_skill_catalog_fact() {
        let old_fact = any_agent::thread::RuntimeFact {
            source_id: "studio.skills".into(),
            content: vec![ContextContent::Text {
                text: "old catalog rows".into(),
            }],
        };
        let replacement = obsolete_catalog_fact(std::slice::from_ref(&old_fact)).unwrap();
        assert_eq!(replacement.source_id, "studio.skills");
        assert!(replacement.content.is_empty());
        assert!(obsolete_catalog_fact(std::slice::from_ref(&replacement)).is_none());
        assert!(obsolete_catalog_fact(&[]).is_none());
    }
}

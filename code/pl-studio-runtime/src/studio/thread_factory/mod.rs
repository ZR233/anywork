//! Product configuration and shared service leases used to construct core Threads.
mod acp_child;
mod acp_workspace;
pub(in crate::studio) use acp_workspace::{AcpWorkspaceRequest, PreparedAcpWorkspace};
mod child_resources;
mod close_child;
pub(crate) use close_child::PreparedChildClose;
mod errors;
pub(in crate::studio) use errors::is_workspace_preparation_failure;
mod execution_admission;
mod execution_cleanup;
mod lsp_binding;
pub(in crate::studio) use lsp_binding::{LspHostBinding, PreparedAcpLsp};
pub(crate) mod acp_mcp;
pub(crate) mod mcp;
pub(crate) mod mcp_index;
pub(crate) mod mcp_reconnect_tool;
pub(crate) mod mcp_refresh_tool;
mod native_assembly;
pub(crate) mod recovery;
mod restore_child;
mod worktree_close;
pub(crate) use execution_admission::ExecutionWorkspaceCheck;
pub(in crate::studio) use worktree_close::removal_definitely_refused as worktree_removal_definitely_refused;

mod root_resources;
mod session_files;
mod ssh_binding;
mod ssh_connection_events;
mod thread_seed;
mod thread_tools;
#[cfg(all(test, target_os = "linux"))]
pub(in crate::studio) use thread_tools::bind_native_transfer;
pub(crate) mod tool_bindings;
mod workspace_validation;
pub(crate) use workspace_validation::{ReviewWorkspaceCheck, ReviewWorkspaceError};
#[cfg(test)]
mod mode_binding_recovery_tests;
mod workspace_usage;

use crate::studio::{StudioDirectoryState, StudioStore};
use std::sync::Arc;

pub(crate) struct LspProjectionBinding<'a> {
    pub incarnation: &'a Arc<()>,
    pub binding_id: Option<&'a str>,
    pub lease: Option<&'a pl_lsp::runtime::LspWorkspaceLease>,
}

/// Existing service owners, shared by lease; no mutable Thread/session state lives here.
#[derive(Clone)]
pub(in crate::studio) struct StudioThreadServices {
    pub store: StudioStore,
    pub worktrees: crate::studio::worktree::worktree_lease::WorktreeLeaseOwner,
    pub recovery: crate::studio::StudioRecoveryRegistry,
    pub directory_state: StudioDirectoryState,
    pub config_runtime: crate::config::ConfigRuntime,
    pub account_usage: crate::studio::runtime::AccountUsageRuntime,
    /// 本进程已安装的指令资源；Thread 指令装配与工具审查只从它读取正文。
    pub instructions: Arc<crate::instruction::InstructionCatalog>,
    /// 由同一份指令资源构建的内置 Agent 声明目录。
    pub builtin_agents: Arc<crate::agent::catalog::BuiltinAgentCatalog>,
    pub mcp_connector: pl_tool::mcp::McpConnector,
    pub lsp_runtime: pl_lsp::runtime::LspRuntimeRegistry,
    pub local_executor: pl_remote_helper::Executor,
    pub skills: crate::studio::runtime::SkillCatalogRuntime,
    pub thread_modes: crate::mode::ThreadModeManager,
    pub ssh_manager: Arc<pl_tool::remote::SshManager>,
    pub bot_tools: Option<Arc<dyn BotToolProvider>>,
    pub run_export: Option<Arc<dyn pl_studio_protocol::run_capture::RunCapture>>,
    pub non_interactive: bool,
    pub bus: pl_bus::Bus,
}

/// Connector-backed capabilities used during native Thread preparation.
pub(in crate::studio) trait BotToolProvider: Send + Sync {
    fn registrations<'a>(
        &'a self,
        project_id: &'a str,
        frozen_enabled: Option<bool>,
    ) -> futures::future::BoxFuture<
        'a,
        Result<Vec<any_agent::tool::opaque::Registration>, crate::session::ThreadAssemblyError>,
    >;

    fn is_legacy_session<'a>(
        &'a self,
        root_thread_id: &'a str,
    ) -> futures::future::BoxFuture<'a, anyhow::Result<bool>>;
}

/// Assembles fresh model and tool instances from product inputs.
#[derive(Clone)]
pub(crate) struct StudioThreadFactory {
    // Assembly inputs are immutable service leases. Factory clones retain this one bundle
    // instead of inlining it into every preparation permit and suspended operation.
    services: Arc<StudioThreadServices>,
    #[cfg(test)]
    pub(crate) model_preparation_pause: Arc<super::io_pause::IoPause>,
    #[cfg(test)]
    pub(crate) child_git_removal_pause: Arc<super::io_pause::IoPause>,
    lsp_binding_updates: Arc<tokio::sync::Notify>,
    native_admissions: Arc<NativeToolAdmissions>,
    /// Logical `threadId` → current physical MCP owner, shared by Native and ACP instances.
    mcp_index: Arc<mcp_index::ThreadMcpIndex>,
    scopes: Arc<
        std::sync::Mutex<
            std::collections::BTreeMap<String, std::sync::Weak<crate::session::NativeResources>>,
        >,
    >,
    // Immutable assembly inputs admitted before a new directory identity is
    // published. Every concurrent activation sees the same frozen selector.
    initial_routes: Arc<
        std::sync::Mutex<
            std::collections::BTreeMap<String, super::model_route::ThreadModelSelection>,
        >,
    >,
}

#[derive(Default)]
struct NativeToolAdmissions {
    pending: std::sync::Mutex<std::collections::BTreeSet<String>>,
    changed: tokio::sync::Notify,
}

/// RAII guard clearing a staged initial model route on drop (including cancellation or error paths).
pub(in crate::studio) struct InitialRouteGuard {
    routes: Arc<
        std::sync::Mutex<
            std::collections::BTreeMap<String, super::model_route::ThreadModelSelection>,
        >,
    >,
    thread_id: String,
}

impl Drop for InitialRouteGuard {
    fn drop(&mut self) {
        self.routes
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .remove(&self.thread_id);
    }
}

impl StudioThreadFactory {
    pub(in crate::studio) fn reference_history(
        &self,
    ) -> anyhow::Result<super::runtime::session_references::ReferenceHistory> {
        self.desktop_reference_history()
            .ok_or_else(|| anyhow::anyhow!("session references require a desktop session"))
    }

    pub(in crate::studio) fn desktop_reference_history(
        &self,
    ) -> Option<super::runtime::session_references::ReferenceHistory> {
        if self.services.non_interactive {
            return None;
        }
        Some(super::runtime::session_references::ReferenceHistory::new(
            self.services.store.clone(),
            self.services.directory_state.clone(),
            self.services.recovery.clone(),
        ))
    }

    /// Use the exact same directory, store and recovery handles for physical assembly
    /// and member services. The recovery callback only retains a weak host reference.
    pub(in crate::studio) fn session_assignment(
        &self,
        statistics: crate::studio::runtime::StatisticsService,
        acp_business: crate::studio::runtime::acp_business::AcpBusinessOwner,
        workspace_recovery: crate::session::WorkspaceRecoveryPublisher,
    ) -> crate::session::SessionAssignment {
        let services = &self.services;
        let product = crate::session::owner::generation_product(
            &services.store,
            &services.directory_state,
            &statistics,
            self,
        );
        crate::session::SessionAssignment::Installation {
            services: Arc::new(crate::session::owner::StudioSessionOwner {
                product,
                factory: self.clone(),
                config: services.config_runtime.clone(),
                account_usage: services.account_usage.clone(),
                store: services.store.clone(),
                events: services.directory_state.clone(),
                statistics,
                recovery: services.recovery.clone(),
                workspace_recovery: Some(workspace_recovery),
                acp_business: Some(acp_business),
            }),
            child_factory: crate::session::children::ChildFactory::new(self.clone()),
        }
    }

    pub(in crate::studio) fn local_executor(&self) -> pl_remote_helper::Executor {
        self.services.local_executor.clone()
    }

    pub(crate) fn account_usage(&self) -> &crate::studio::runtime::AccountUsageRuntime {
        &self.services.account_usage
    }

    pub(crate) fn mark_run_export_spawn_aborted(&self, thread_id: &str, reason: &str) {
        if let Some(exporter) = &self.services.run_export {
            exporter.mark_spawn_aborted(thread_id, reason);
        }
    }

    pub(crate) async fn ensure_member_execution_allowed(&self, id: &str) -> anyhow::Result<()> {
        let member = self.directory_member(id)?;
        if member.agent.explicitly_closed {
            return Err(crate::StudioError::new(
                crate::StudioErrorCode::Conflict,
                "Permanently closed agent cannot execute or receive a new evaluation",
                false,
            )
            .into());
        }
        anyhow::ensure!(!member.session.archived, "agent session is archived");
        Ok(())
    }

    pub(crate) async fn begin_child_preparation(
        &self,
        caller: &str,
        id: &str,
    ) -> Result<(), crate::session::ThreadAssemblyError> {
        let parent = self.directory_member(caller)?;
        self.services
            .store
            .begin_thread_preparation(
                crate::studio::store::thread_preparation::PreparationIdentity {
                    thread_id: id.into(),
                    workspace_id: parent.session.workspace_id,
                    parent_id: Some(parent.agent.thread_id),
                    root_id: parent.root_thread_id,
                },
            )
            .await
            .map_err(|error| errors::resource_error("record child preparation", error))
    }
    pub(in crate::studio) fn directory_member(
        &self,
        id: &str,
    ) -> Result<crate::studio::records::DirectoryMember, crate::session::ThreadAssemblyError> {
        self.services
            .directory_state
            .directory_member(id)
            .and_then(|member| match member {
                Some(member) => Ok(Some(member)),
                None => self.services.store.directory_member(id),
            })
            .map_err(|error| errors::resource_error("read directory association", error))?
            .ok_or_else(|| crate::session::ThreadAssemblyError::Identity(id.into()))
    }

    pub(crate) fn resource_scope(&self, id: &str) -> Option<Arc<crate::session::NativeResources>> {
        self.scopes
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .get(id)
            .and_then(std::sync::Weak::upgrade)
    }

    pub(crate) fn checkpoint_history(
        &self,
        id: &str,
    ) -> crate::context_preparation::CheckpointHistory {
        crate::context_preparation::CheckpointHistory::new(
            self.services.store.conversation_registry(),
            id,
        )
    }

    pub(crate) fn notify_lsp_binding_changed(&self) {
        self.lsp_binding_updates.notify_one();
    }

    /// Runs a synchronous projection commit while the current resource/binding and lifetime
    /// qualification are locked in the required order. `None` means a captured identity was
    /// replaced, or a retirement was superseded by a new binding.
    pub(crate) fn commit_lsp_projection<R>(
        &self,
        thread_id: &str,
        captured: Option<LspProjectionBinding<'_>>,
        commit: impl FnOnce(bool) -> R,
    ) -> Option<R> {
        let Some(scope) = self.resource_scope(thread_id) else {
            return captured.is_none().then(|| commit(false));
        };
        scope.tool_binding.with_binding(
            |binding: Option<&crate::studio::thread_factory::tool_bindings::ToolBinding>| {
                let Some(binding) = binding else {
                    return captured.is_none().then(|| commit(false));
                };
                let LspProjectionBinding {
                    incarnation,
                    binding_id,
                    lease: captured_lease,
                } = captured?;
                if !Arc::ptr_eq(&binding.incarnation, incarnation)
                    || binding.lsp_binding_id.as_deref() != binding_id
                {
                    return None;
                }
                let _qualification = binding.lifetime.qualification_guard();
                let lease = binding.lsp_lease.as_ref();
                let valid = binding_id.is_some()
                    && !binding.lifetime.target_invalidated()
                    && binding.authorization.is_active()
                    && !binding.lifetime.cancellation.is_cancelled()
                    && binding.lsp_transport_active()
                    && lease.zip(captured_lease).is_some_and(|(lease, captured)| {
                        !lease.is_closed() && lease.is_same_lease(captured)
                    });
                Some(commit(valid))
            },
        )
    }

    pub(crate) fn bind_resource_scope(
        &self,
        id: &str,
        scope: &Arc<crate::session::NativeResources>,
    ) -> Result<(), crate::session::ThreadAssemblyError> {
        let mut scopes = self
            .scopes
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if let Some(previous) = scopes.get(id).and_then(std::sync::Weak::upgrade)
            && !Arc::ptr_eq(&previous, scope)
            && previous.has_obligations()
        {
            return Err(crate::session::ThreadAssemblyError::Unpublished(id.into()));
        }
        scopes.insert(id.into(), Arc::downgrade(scope));
        Ok(())
    }

    pub(crate) fn resource_scopes(&self) -> Vec<Arc<crate::session::NativeResources>> {
        let mut scopes = self
            .scopes
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        scopes.retain(|_, scope| scope.strong_count() > 0);
        scopes
            .values()
            .filter_map(std::sync::Weak::upgrade)
            .collect()
    }

    /// 实例级 Thread Mode 注册表句柄；与配置 owner 共享同一注册表状态。
    pub(in crate::studio) fn builtin_agents(&self) -> &crate::agent::catalog::BuiltinAgentCatalog {
        &self.services.builtin_agents
    }

    pub(in crate::studio) fn thread_modes(&self) -> &crate::mode::ThreadModeManager {
        &self.services.thread_modes
    }

    /// 本进程已安装的指令资源；Native 模型与指令装配共用同一份事实。
    pub(in crate::studio) fn instructions(&self) -> &Arc<crate::instruction::InstructionCatalog> {
        &self.services.instructions
    }

    /// 进程级唯一共享观察总线，供同一运行时内的 ACP Program owner 等借用。
    pub(in crate::studio) fn bus(&self) -> &pl_bus::Bus {
        &self.services.bus
    }

    pub(in crate::studio) fn new(services: StudioThreadServices) -> Self {
        let mcp_index = Arc::new(mcp_index::ThreadMcpIndex::new(services.bus.clone()));
        Self {
            services: Arc::new(services),
            #[cfg(test)]
            model_preparation_pause: Default::default(),
            #[cfg(test)]
            child_git_removal_pause: Default::default(),
            lsp_binding_updates: Arc::new(tokio::sync::Notify::new()),
            native_admissions: Default::default(),
            mcp_index,
            scopes: Default::default(),
            initial_routes: Default::default(),
        }
    }

    pub(crate) fn publish_native_tool_admission(&self, thread_id: &str) {
        self.native_admissions
            .pending
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .insert(thread_id.to_owned());
        self.native_admissions.changed.notify_one();
    }

    pub(in crate::studio) async fn next_native_tool_admissions(
        &self,
    ) -> std::collections::BTreeSet<String> {
        self.native_admissions.changed.notified().await;
        std::mem::take(
            &mut *self
                .native_admissions
                .pending
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner),
        )
    }

    pub(crate) fn lsp_binding_updates(&self) -> Arc<tokio::sync::Notify> {
        self.lsp_binding_updates.clone()
    }

    pub(in crate::studio) fn stage_initial_route(
        &self,
        id: &str,
        route: super::model_route::ThreadModelSelection,
    ) -> InitialRouteGuard {
        self.initial_routes
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .insert(id.to_owned(), route);
        InitialRouteGuard {
            routes: Arc::clone(&self.initial_routes),
            thread_id: id.to_owned(),
        }
    }

    fn initial_route(&self, id: &str) -> Option<super::model_route::ThreadModelSelection> {
        self.initial_routes
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .get(id)
            .cloned()
    }

    /// Resolves the directory owner's committed identity before assembly allocates resources.
    pub(crate) fn activation(
        &self,
        thread_id: &str,
    ) -> Result<crate::session::ThreadActivation, crate::session::ThreadAssemblyError> {
        let (agent, binding, parent_thread_id) = self
            .services
            .directory_state
            .agent_execution_identity(thread_id)
            .ok_or_else(|| crate::session::ThreadAssemblyError::Identity(thread_id.to_owned()))?;
        if matches!(&binding, crate::AgentBinding::Acp(_)) {
            return Err(crate::session::ThreadAssemblyError::UnsupportedBackend {
                backend: crate::AgentBackendKind::Acp,
            });
        }
        Ok(crate::session::ThreadActivation {
            agent,
            parent_thread_id,
            binding,
        })
    }
}
impl std::fmt::Debug for StudioThreadFactory {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("StudioThreadFactory")
            .finish_non_exhaustive()
    }
}

impl crate::session::StudioActivationFactory<crate::session::NativeResources>
    for StudioThreadFactory
{
    async fn prepare_execution(
        &self,
        identity: &crate::session::ThreadActivation,
    ) -> Result<
        (
            Option<crate::DelegationSettings>,
            Option<any_agent::thread::current::ThreadCurrent>,
        ),
        crate::session::ThreadAssemblyError,
    > {
        use crate::session::ThreadAssemblyError;
        let thread = self.thread_record(identity.id()).await?;
        if thread.parent_thread_id.as_deref() != identity.parent_id() {
            return Err(ThreadAssemblyError::Identity(thread.id));
        }
        self.ensure_member_execution_allowed(identity.id())
            .await
            .map_err(|error| errors::resource_error("saved Thread admission", error))?;
        let protocol = crate::Thread::from(thread.clone());
        self.services
            .recovery
            .ensure_thread_read_access(&protocol)
            .map_err(|error| errors::resource_error("saved Thread read admission", error))?;
        let current = recovery::load_current_for_recovery(&self.services.store, &protocol)
            .await
            .map_err(|error| errors::resource_error("load Thread current", error))?;
        let delegation = if identity.parent_id().is_none() {
            Some(root_resources::root_delegation(&thread, current.as_ref())?)
        } else {
            None
        };
        Ok((delegation, current))
    }

    async fn prepare(
        &self,
        request: crate::session::ThreadPreparation,
    ) -> Result<crate::session::StudioThreadSpec, crate::session::ThreadAssemblyError> {
        if request.identity.parent_thread_id.is_some() {
            self.prepare_restored_child(request).await
        } else {
            self.prepare_root_thread(request).await
        }
    }
}

impl StudioThreadFactory {
    async fn thread_record(
        &self,
        id: &str,
    ) -> Result<crate::studio::ThreadRecord, crate::session::ThreadAssemblyError> {
        if let Some(record) = self
            .services
            .directory_state
            .thread_snapshot(id)
            .map_err(|error| errors::resource_error("read Native association", error))?
        {
            return Ok(crate::studio::ThreadRecord::from_directory_thread(record));
        }
        self.services
            .store
            .read_thread(id)
            .await
            .map_err(|error| errors::resource_error("read Thread association", error))?
            .ok_or_else(|| crate::session::ThreadAssemblyError::Identity(id.into()))
    }
    async fn project_record(
        &self,
        id: &str,
    ) -> Result<crate::studio::WorkspaceRecord, crate::session::ThreadAssemblyError> {
        if let Some(record) = self
            .services
            .directory_state
            .project_snapshot()
            .await
            .into_iter()
            .find(|record| record.id == id)
        {
            return Ok(record);
        }
        self.services
            .store
            .product()
            .read_project(id)
            .await
            .map_err(|error| errors::resource_error("read project association", error))?
            .ok_or_else(|| crate::session::ThreadAssemblyError::Identity(id.into()))
    }
}

#[cfg(test)]
mod review_archive_tests {
    //! Archive admission while a real factory binding is in flight.
    use crate::session::{
        SessionRuntime, StudioActivationFactory, StudioThreadSpec, ThreadActivation,
        ThreadAssemblyError, ThreadPreparation,
    };
    use crate::studio::{
        StudioStore,
        worktree::worktree_lease::{WorkspaceEndpoint, WorkspaceIdentity},
    };
    use crate::test_support::storage::close_factory;
    use pl_studio_storage::studio_store::directory::{DirectoryDelta, ProjectDirectoryRecord};

    #[tokio::test]
    async fn archive_registry_seal_rejects_factory_binding_before_scope_commit()
    -> anyhow::Result<()> {
        check_sealed_factory_binding().await
    }

    /// Captures the real preparation issued by activate_owned; no test-created admission or
    /// fallback owner substitutes for the registry identity being exercised below.
    type PreparationHandoff = (ThreadPreparation, tokio::sync::oneshot::Sender<()>);

    #[derive(Debug)]
    struct CapturedPreparation {
        entered: std::sync::Mutex<Option<tokio::sync::oneshot::Sender<PreparationHandoff>>>,
    }

    impl StudioActivationFactory<crate::session::NativeResources> for CapturedPreparation {
        async fn prepare_execution(
            &self,
            _: &ThreadActivation,
        ) -> Result<
            (
                Option<crate::DelegationSettings>,
                Option<any_agent::thread::current::ThreadCurrent>,
            ),
            ThreadAssemblyError,
        > {
            Ok((Some(Default::default()), None))
        }

        async fn prepare(
            &self,
            request: ThreadPreparation,
        ) -> Result<StudioThreadSpec, ThreadAssemblyError> {
            let (release, waiting) = tokio::sync::oneshot::channel();
            let entered = self
                .entered
                .lock()
                .unwrap()
                .take()
                .ok_or(ThreadAssemblyError::Closed)?;
            entered
                .send((request, release))
                .map_err(|_| ThreadAssemblyError::Closed)?;
            // Dropping the test's sender also releases this owner on an early test error.
            let _ = waiting.await;
            Err(ThreadAssemblyError::Closed)
        }
    }

    async fn check_sealed_factory_binding() -> anyhow::Result<()> {
        use crate::{
            agent::worktree::{WorktreeManager, WorktreeOwnership},
            studio::worktree::worktree_lease::{
                WorktreeLease, WorktreeLeaseOwnerKind, WorktreeLeaseState,
            },
        };
        let temp = tempfile::tempdir()?;
        let root = dunce::canonicalize(temp.path())?;
        let store = StudioStore::open(root.join("home/data/studio.sqlite")).await?;
        let physical = close_factory(&store)?;
        let factory = &physical.factory;
        let owner = SessionRuntime::default();
        physical.install(&owner).await?;
        let mut protocol = crate::Thread::placeholder("root");
        protocol.workspace_id = "review-workspace".into();
        protocol.root_thread_id = "root".into();
        protocol.workspace_path = root.to_string_lossy().into_owned();
        register(&physical.events, &protocol, &protocol.workspace_path).await?;
        let path = WorktreeManager::allocate_path(
            &root.join("home/worktrees"),
            &root,
            "root",
            &WorktreeOwnership::Session {
                thread_id: "root".into(),
            },
        );
        let mut lease = WorktreeLease {
            base_ref: None,
            head_commit: None,
            branch_name: None,
            snapshot_ref: None,
            snapshot_commit: None,
            migration_state: pl_studio_storage::worktree_lease::WorktreeMigrationState::None,
            legacy_path: None,
            git_phase: pl_studio_storage::worktree_lease::LeaseGitPhase::Bound,
            revision: 1,
            state: WorktreeLeaseState::Prepared,
            owner_kind: WorktreeLeaseOwnerKind::Session,
            owner_thread_id: "root".into(),
            root_thread_id: "root".into(),
            workspace_id: protocol.workspace_id.clone(),
            ssh_alias: None,
            repository_root: protocol.workspace_path.clone(),
            path: path.to_string_lossy().into_owned(),
            base_commit: "a".repeat(40),
        };
        let identity = WorkspaceIdentity::canonical(WorkspaceEndpoint::Local, lease.path.clone())?;
        let usage = factory
            .services
            .worktrees
            .reserve_workspace("root", WorkspaceEndpoint::Local)?;
        factory
            .services
            .worktrees
            .assign_workspace(&usage, identity.clone())?;
        factory
            .services
            .worktrees
            .record_durable(lease.clone())
            .await?;
        let (entered, waiting) = tokio::sync::oneshot::channel();
        let activating = owner.clone();
        let activation = tokio::spawn(async move {
            activating
                .activate(
                    ThreadActivation::native_test("root", None),
                    CapturedPreparation {
                        entered: std::sync::Mutex::new(Some(entered)),
                    },
                )
                .await
        });
        let (preparation, release) =
            tokio::time::timeout(std::time::Duration::from_secs(5), waiting).await??;
        preparation.workspace_owner.retain(&usage);
        // Establish a valid binding through the real factory boundary before sealing it.
        factory
            .confirm_worktree_binding(&lease, &usage, &preparation.workspace_owner)
            .await?;
        lease = factory.services.worktrees.get("root").unwrap();
        lease.transition(WorktreeLeaseState::Preserved);
        factory
            .services
            .worktrees
            .record_durable(lease.clone())
            .await?;
        let scope = owner.seal_archive_scope(&["root".into()])?;
        assert!(
            !preparation.cancellation.is_cancelled(),
            "the volatile seal must win before durable commit and cancellation"
        );
        assert!(store.thread_archives().await?.is_empty());
        let failure = tokio::time::timeout(
            std::time::Duration::from_secs(5),
            factory.confirm_worktree_binding(&lease, &usage, &preparation.workspace_owner),
        )
        .await?
        .unwrap_err();
        assert!(
            matches!(
                failure.downcast_ref::<ThreadAssemblyError>(),
                Some(ThreadAssemblyError::Closed)
            ),
            "{failure:#}"
        );
        assert_eq!(factory.services.worktrees.get("root"), Some(lease.clone()));
        assert_eq!(
            crate::studio::worktree::worktree_lease::load_leases(&store).await?,
            vec![lease]
        );
        assert!(owner.thread("root").is_none(), "no owner may be published");
        drop(preparation);
        drop(release);
        // Coalesced activation preserves the original failure under its public typed wrapper.
        let activation_result = activation.await?;
        assert!(
            matches!(
                &activation_result,
                Err(ThreadAssemblyError::ActivationFailed(source))
                    if matches!(source.as_ref(), ThreadAssemblyError::Closed)
            ),
            "{activation_result:?}"
        );
        drop(scope);
        physical.shutdown().await?;
        Ok(())
    }

    async fn register(
        events: &crate::studio::StudioDirectoryState,
        protocol: &crate::Thread,
        root: &str,
    ) -> anyhow::Result<()> {
        let mut delta = DirectoryDelta::upsert_project(ProjectDirectoryRecord {
            id: protocol.workspace_id.clone(),
            kind: crate::WorkspaceKind::Project,
            name: "Review fixture".into(),
            path: root.into(),
            ssh_alias: None,
            created_at: 1,
            updated_at: 1,
            last_opened_at: None,
            closed: false,
        });
        let (session, agent) = crate::studio::records::directory_facts_from_thread(protocol);
        if let Some(session) = session {
            delta.session_upserts.push(session);
        }
        delta.agent_upserts.push(agent);
        events.commit_directory(delta).await?;
        Ok(())
    }
}

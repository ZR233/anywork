use anyhow::Result;

use crate::config::ConfigRuntime;
use crate::studio::runtime_lock::RuntimeLockOwner;
use crate::studio::{StudioDirectoryState, StudioRuntimeState, StudioStore};
use pl_studio_storage::write_behind::ThreadWriteBehindWriter;
use pl_tool::mcp::McpConnector;

use super::super::StudioRuntime;
use super::super::lsp::LspStateRuntime;
use super::super::{
    AccountServices, AccountUsageRuntime, AppLifecycle, CatalogServices, ShutdownProgressBus,
    SkillCatalogRuntime, StudioUpdateRuntime, ToolServices, WorkspaceServices,
};

/// Owners and sources required to assemble one [`StudioRuntime`].
pub(super) struct RuntimeAssemblyParts {
    pub(super) store: StudioStore,
    pub(super) calls: pl_studio_statistics::ledger::calls::CallsStore,
    pub(super) bus: pl_bus::Bus,
    pub(super) config_runtime: ConfigRuntime,
    /// 实例级 Thread Mode 注册表句柄；与配置 owner 共享同一注册表状态。
    pub(super) thread_modes: crate::mode::ThreadModeManager,
    pub(super) builtin: std::sync::Arc<crate::builtin_resources::BuiltinResources>,
    pub(super) builtin_agents: std::sync::Arc<crate::agent::catalog::BuiltinAgentCatalog>,
    pub(super) helper_source: crate::worker_assets::RemoteHelperSource,
    pub(super) host_mcp_source: crate::host_mcp_assets::HostMcpSource,
    pub(super) ssh_config: Option<crate::SshConfigFile>,
    pub(super) skill_search: pl_tool::skill::SkillSearchOptions,
    pub(super) run_export: Option<std::sync::Arc<dyn pl_studio_protocol::run_capture::RunCapture>>,
    pub(super) non_interactive: bool,
}

impl StudioRuntime {
    pub(super) async fn assemble(parts: RuntimeAssemblyParts) -> Result<Self> {
        use crate::studio::runtime::statistics;

        let RuntimeAssemblyParts {
            store,
            calls,
            bus,
            config_runtime,
            thread_modes,
            builtin,
            builtin_agents,
            helper_source,
            host_mcp_source,
            ssh_config,
            skill_search,
            run_export,
            non_interactive,
        } = parts;
        let local_executor = pl_remote_helper::Executor::local()?;
        let owner_epoch = crate::studio::ids::new_id("runtime");
        // 进程级共享 writer 先于所有 owner 构造：StudioDirectoryState 与
        // ThreadRepository 共用同一 write-behind 队列。
        let writer = ThreadWriteBehindWriter::new(store.product().clone());
        let directory_state = StudioDirectoryState::new(store.clone(), writer.clone(), bus.clone());
        #[cfg(feature = "bot")]
        let bots = pl_studio_connectors::manager::ConnectorManager::new(
            crate::connectors::connector_assembly(store.product().paths(), &config_runtime),
        )?;

        // 唯一的统计服务持有全局性能/费用投影；runtime 与 session 服务只保留同一投影的句柄，
        // 不存在第二个 owner 或第二套 cache。calls 账本已在启动 prepare 阶段打开并验证。
        calls.start().await;
        let statistics = statistics::new_statistics_service(
            calls,
            directory_state.clone(),
            owner_epoch.clone(),
            bus.clone(),
        );
        let mut ssh_manager = crate::worker_assets::ssh_manager(&helper_source);
        if let Some(config) = ssh_config {
            ssh_manager = ssh_manager.with_ssh_config(config);
        }
        let ssh_manager = std::sync::Arc::new(ssh_manager);
        let worktrees =
            crate::studio::worktree::worktree_lease::WorktreeLeaseOwner::new(writer.clone());
        let persistence = writer;
        let account_usage =
            AccountUsageRuntime::new(store.product().clone(), config_runtime.clone());
        // ACP 认证 owner 只持有身份与操作事实；构造期不启动任何外部程序，只把当前配置的
        // 连接身份登记为 `Unchecked`。
        let acp_accounts = super::super::acp_accounts::AcpAccountRuntime::new(
            store.product().paths().clone(),
            store.product().settings_store().clone(),
            config_runtime.clone(),
            local_executor.clone(),
            host_mcp_source.clone(),
        );
        // 官方 server 准备 owner 只持有独立快照与操作槽位；构造期不读取 registry、不写文件。
        let acp_install = super::super::acp_install::AcpInstallRuntime::new(
            store.product().paths().clone(),
            acp_accounts.clone(),
        );
        let acp_detection = super::super::acp_detection::AcpLocalDetectionRuntime::new(
            store.product().paths().clone(),
            local_executor.clone(),
        );
        let updater = StudioUpdateRuntime::new()?;
        let lsp_state = LspStateRuntime::new(bus.clone());
        // The instance owns the one canonical Mode manager; the configuration owner
        // publishes user Mode documents through the registry port.
        let mcp_connector = McpConnector::default().with_executor(local_executor.clone());
        let lsp = pl_lsp::runtime::LspRuntimeRegistry::new();
        // Discovery reads the published builtin Skills directory; publishing belongs to
        // `BuiltinResources` and never happens here.
        let skills = SkillCatalogRuntime::new(
            builtin.skills_dir().to_path_buf(),
            local_executor.clone(),
            skill_search,
            bus.clone(),
        );
        let recovery = crate::studio::StudioRecoveryRegistry::new();
        let thread_factory = crate::studio::thread_factory::StudioThreadFactory::new(
            crate::studio::thread_factory::StudioThreadServices {
                store: store.clone(),
                worktrees: worktrees.clone(),
                recovery: recovery.clone(),
                directory_state: directory_state.clone(),
                config_runtime: config_runtime.clone(),
                account_usage: account_usage.clone(),
                mcp_connector,
                lsp_runtime: lsp.clone(),
                local_executor: local_executor.clone(),
                skills: skills.clone(),
                thread_modes: thread_modes.clone(),
                ssh_manager: ssh_manager.clone(),
                #[cfg(feature = "bot")]
                bot_tools: Some(std::sync::Arc::new(bots.clone())),
                #[cfg(not(feature = "bot"))]
                bot_tools: None,
                run_export: run_export.clone(),
                non_interactive,
                instructions: builtin.instructions().clone(),
                builtin_agents: builtin_agents.clone(),
                bus: bus.clone(),
            },
        );
        let sessions = crate::session::SessionTable::new();
        let acp_business = super::super::acp_business::AcpBusinessOwner::new(
            thread_factory.clone(),
            config_runtime.clone(),
            store.clone(),
            directory_state.clone(),
            acp_accounts.clone(),
            statistics.clone(),
        );
        let workspace_recovery = std::sync::Arc::new(super::WorkspaceRecovery {
            store: store.clone(),
            worktrees: worktrees.clone(),
            directory: directory_state.clone(),
            sessions: sessions.clone(),
            recovery: recovery.clone(),
            ssh_manager: ssh_manager.clone(),
        });
        sessions.push_assignment(thread_factory.session_assignment(
            statistics.clone(),
            acp_business.clone(),
            workspace_recovery.scheduled_publisher(),
        ))?;
        let thread_observations = crate::session::native_delivery::ThreadObservations::new(
            crate::session::native_delivery::ObservationServices {
                config: config_runtime.clone(),
                store: store.clone(),
                events: directory_state.clone(),
                sessions: sessions.downgrade(),
                writer: persistence.clone(),
                recovery: recovery.clone(),
                statistics: statistics.clone(),
                run_export: run_export.clone(),
            },
        );
        let rejected_tools =
            super::super::rejected_tools::RejectedToolOwners::new(sessions.downgrade());
        thread_observations.install()?;
        let observations = std::sync::Arc::new(
            super::super::observation_lifecycle::RuntimeObservationOwner::new(),
        );
        let runtime_state = StudioRuntimeState::new();
        let shutdown_latch = super::shutdown::ShutdownLatch::default();
        let composer_staging = super::super::composer::AttachmentStaging::default();
        let drafts = pl_studio_session::session_draft::SessionDraftService::new(
            store.product().clone(),
            (*directory_state).clone(),
            composer_staging.clone(),
        );
        let session_service = std::sync::Arc::new(pl_studio_session::SessionService::new(
            pl_studio_session::session_service::SessionServiceInputs {
                owner_epoch: owner_epoch.clone(),
                storage: store.product().clone(),
                directory: (*directory_state).clone(),
                recovery: std::sync::Arc::new(recovery.clone()),
                table: sessions,
                conversations: store.conversation_registry().clone(),
                drafts,
                draft_workspaces: std::sync::Arc::new(
                    super::super::session_draft::DraftWorkspaceAdapter {
                        worktrees: worktrees.clone(),
                        recovery: workspace_recovery.clone(),
                    },
                ),
                shutdown: shutdown_latch.clone(),
                config: config_runtime.clone(),
                current_store: crate::studio::storage::state::state_store,
                prompt_host: std::sync::Arc::new(
                    super::super::prompt_runner::NativePromptAdapter {
                        store: store.clone(),
                        factory: thread_factory.clone(),
                        observations: thread_observations.clone(),
                    },
                ),
                native: std::sync::Arc::new(super::thread_activation::NativeActivationAdapter {
                    runtime_state: runtime_state.clone(),
                    factory: thread_factory.clone(),
                    recovery: workspace_recovery.clone(),
                    observations: thread_observations.clone(),
                }),
                check_history_format: crate::studio::store::cold_history_format_check(),
            },
        ));
        let session_reads = std::sync::Arc::new(super::super::SessionReadOwner {
            domain: session_service.read_lease().clone(),
            store: store.clone(),
            observations: thread_observations.conversation_source(),
            config: config_runtime.clone(),
            statistics: statistics.clone(),
        });
        let session_commands = std::sync::Arc::new(super::super::SessionCommandOwner {
            domain: session_service,
            thread_lifecycle_tasks: Default::default(),
            reads: session_reads.clone(),
            directory: directory_state.clone(),
            store: store.clone(),
            thread_factory: thread_factory.clone(),
            acp_business,
            composer_staging,
        });
        #[cfg(feature = "bot")]
        let connector_turn_resources = std::sync::Arc::new(super::super::ConnectorTurnResources {
            shutdown_latch: shutdown_latch.clone(),
            store: store.clone(),
            skills: skills.clone(),
            statistics: statistics.clone(),
            session_reads: std::sync::Arc::downgrade(&session_reads),
            session_commands: std::sync::Arc::downgrade(&session_commands),
        });
        #[cfg(feature = "bot")]
        let connector_turn_backend = std::sync::Arc::new(
            crate::connectors::turn_backend::StudioConnectorTurnBackend::new(
                config_runtime.clone(),
                account_usage.clone(),
                store.product().paths().home().to_path_buf(),
                connector_turn_resources.clone(),
                builtin.instructions().clone(),
            ),
        );
        let runtime = Self {
            lifecycle: AppLifecycle {
                persistence: std::sync::Arc::new(tokio::sync::Mutex::new(Some(persistence))),
                run_export,
                startup_recovery: None,
                observations,
                bus,
                instance_lock: RuntimeLockOwner::new(None),
                shutdown_progress: ShutdownProgressBus::new(),
                runtime_state,
                recovery,
                recovery_task: Default::default(),
                service_stops: Default::default(),
                shutdown_run: Default::default(),
                early_exit_issues: std::sync::Arc::new(std::sync::Mutex::new(Vec::new())),
            },
            accounts: AccountServices {
                owner_epoch,
                config_runtime: config_runtime.clone(),
                account_usage,
                acp_accounts,
                chatgpt_auth: super::super::chatgpt_auth::ChatGptAuthRuntime::new(),
                acp_install,
                acp_detection,
            },
            catalog: CatalogServices {
                models: super::super::model_catalog::ModelCatalog::new(config_runtime.clone()),
                builtin_resources: builtin,
                builtin_agents,
                skills,
                thread_modes,
            },
            tools: ToolServices {
                lsp,
                lsp_state,
                tool_refresh: Default::default(),
                rejected_tools,
            },
            workspaces: WorkspaceServices {
                storage: store.product().clone(),
                worktrees,
                directory_state: directory_state.clone(),
                workspace_recovery,
                activation: Default::default(),
                remote_mounts: Default::default(),
                ssh_manager,
            },
            thread_observations,
            store,
            #[cfg(feature = "bot")]
            bots,
            config_runtime,
            statistics,
            updater,
            title_tasks: Default::default(),
            #[cfg(feature = "bot")]
            connector_turn_backend,
            session_commands,
        };
        #[cfg(feature = "bot")]
        {
            let backend: std::sync::Arc<dyn pl_studio_connectors::manager::ConnectorTurnBackend> =
                runtime.connector_turn_backend.clone();
            runtime
                .bots
                .attach_backend(std::sync::Arc::downgrade(&backend));
        }
        // Fallible assembly precedes account activation, so a failed startup cannot leave
        // eagerly started ACP processes behind. Installation and the first canonical
        // observation still share the Settings command boundary.
        runtime
            .accounts
            .acp_accounts
            .install_settings_observer(&runtime.config_runtime)?;
        Ok(runtime)
    }
}

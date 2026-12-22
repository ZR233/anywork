use std::sync::Arc;

use tokio_util::sync::CancellationToken;

use crate::config::{ConfigRuntime, ConfigStore};
use crate::studio::runtime_lock::{RuntimeLock, RuntimeLockOwner};
use crate::studio::runtime_options::ResolvedRuntimeOptions;
use crate::studio::startup::{PendingStartupRecovery, StartupBackup, input_error};
use crate::{StudioStartupError, StudioStartupErrorKind, StudioStartupStage, StudioStore};

use super::super::StudioRuntime;
use super::super::observation_lifecycle::ObservationCloseError;

type Observer = Arc<dyn Fn(StudioStartupStage) + Send + Sync>;

#[derive(Clone, Copy, PartialEq, Eq)]
enum StartupPurpose {
    Standard,
    AcpCli,
}

enum StartupSource {
    Options(Box<crate::StudioRuntimeOptions>, StartupPurpose),
    Lease(crate::StudioInstanceLease),
}

impl StudioRuntime {
    /// Initializes all global state before returning a usable runtime.
    pub async fn initialize(
        options: crate::StudioRuntimeOptions,
    ) -> Result<Self, StudioStartupError> {
        Self::initialize_with_observer(options, Arc::new(|_| {})).await
    }

    /// Initializes for noninteractive ACP with CLI options and an existing Studio home.
    /// Native online catalog discovery is deferred and Native credentials are checked on use.
    pub async fn initialize_acp_cli(
        options: crate::StudioRuntimeOptions,
    ) -> Result<Self, StudioStartupError> {
        Self::initialize_source(
            StartupSource::Options(Box::new(options), StartupPurpose::AcpCli),
            Arc::new(|_| {}),
        )
        .await
    }

    /// The observer is nonblocking and must not reenter initialization.
    /// Cancellation requests cleanup; the owned task retains the process lock until cleanup ends.
    pub async fn initialize_with_observer(
        options: crate::StudioRuntimeOptions,
        observer: Observer,
    ) -> Result<Self, StudioStartupError> {
        Self::initialize_source(
            StartupSource::Options(Box::new(options), StartupPurpose::Standard),
            observer,
        )
        .await
    }

    /// Initializes with a lease already acquired by the native desktop host, without relocking.
    /// The host must retain its own lease until its process ends. Observer and cancellation
    /// semantics are the same as `initialize_with_observer`.
    pub async fn initialize_with_lease(
        lease: crate::StudioInstanceLease,
        observer: Observer,
    ) -> Result<Self, StudioStartupError> {
        Self::initialize_source(StartupSource::Lease(lease), observer).await
    }

    async fn initialize_source(
        source: StartupSource,
        observer: Observer,
    ) -> Result<Self, StudioStartupError> {
        let cancellation = CancellationToken::new();
        let guard = cancellation.clone().drop_guard();
        let (sender, receiver) = tokio::sync::oneshot::channel();
        let (accepted, acceptance) = tokio::sync::oneshot::channel();
        tokio::spawn(async move {
            let result = Self::initialize_owned(source, observer.clone(), cancellation).await;
            if result.is_err() {
                observer(StudioStartupStage::Failed);
            }
            let retained = result.as_ref().ok().cloned();
            let delivered = sender.send(result).is_ok();
            if let Some(runtime) = retained {
                if delivered && acceptance.await.is_ok() {
                    observer(StudioStartupStage::Ready);
                    return;
                }
                if let Err(error) = runtime.dispose_startup().await {
                    tracing::error!(step = error.step, kind = ?error.kind, "cancelled startup cleanup failed");
                }
                observer(StudioStartupStage::Failed);
            }
        });
        let result = receiver
            .await
            .map_err(|error| internal("startup_owner", error))?;
        let _ = accepted.send(());
        guard.disarm();
        result
    }

    async fn initialize_owned(
        source: StartupSource,
        observer: Observer,
        cancellation: CancellationToken,
    ) -> Result<Self, StudioStartupError> {
        let _timing = crate::startup_timing::Stage::new("initialize_studio");
        let (resolved, lock, purpose) = match source {
            StartupSource::Lease(lease) => (lease.resolved, lease.lock, StartupPurpose::Standard),
            StartupSource::Options(options, purpose) => {
                if purpose == StartupPurpose::AcpCli && options.host != crate::StudioHostKind::Cli {
                    return Err(StudioStartupError::new(
                        "resolve_paths",
                        StudioStartupErrorKind::Configuration,
                        anyhow::anyhow!("ACP CLI startup requires CLI host options"),
                    ));
                }
                let resolved = options
                    .resolve()
                    .map_err(|error| environment("resolve_paths", error))?;
                let lock_path = resolved.paths.runtime_lock();
                let host = resolved.host;
                let lock =
                    tokio::task::spawn_blocking(move || RuntimeLock::acquire(&lock_path, host))
                        .await
                        .map_err(|error| internal("acquire_lock", error))?
                        .map_err(|error| environment("acquire_lock", error))?;
                (Arc::new(resolved), Arc::new(lock), purpose)
            }
        };
        // Builtin resources are product-owned, never user data. A failure here is an environment
        // failure: it must never be classified as persistent data or migration, so it can never
        // trigger a configuration backup or an interactive recovery.
        let builtin = {
            let paths = resolved.paths.clone();
            let builtin_policy = resolved.builtin_resources;
            tokio::task::spawn_blocking(move || {
                crate::builtin_resources::BuiltinResources::prepare(&paths, builtin_policy)
            })
            .await
            .map_err(|error| internal("prepare_builtin_resources", error))?
            .map_err(|error| environment("prepare_builtin_resources", error))?
        };
        let builtin = Arc::new(builtin);
        let builtin_agents = Arc::new(
            crate::agent::catalog::BuiltinAgentCatalog::from_instructions(
                builtin.instructions().clone(),
            )
            .map_err(|error| environment("prepare_builtin_agents", error))?,
        );
        let home = resolved.paths.home().to_owned();
        // StartupBackup operates on the whole home, including configuration. A build
        // without configuration maintenance must neither resume nor begin that reset.
        let interactive_recovery = resolved.startup_policy
            == crate::StudioStartupPolicy::InteractiveRecovery
            && cfg!(feature = "config-document-migration");
        #[cfg(not(feature = "config-document-migration"))]
        if matches!(
            resolved.configuration,
            crate::StudioConfigurationSource::User
        ) {
            let paths = resolved.paths.config_paths();
            let agents = builtin_agents.clone();
            tokio::task::spawn_blocking(move || {
                ConfigStore::check_current_startup(paths, crate::config::config_environment(agents))
            })
            .await
            .map_err(|error| internal("prepare_configuration", error))?
            .map_err(|error| {
                StudioStartupError::input("prepare_configuration", input_error(error))
            })?;
        }
        let mut backup = tokio::task::spawn_blocking(move || {
            if !interactive_recovery {
                if StartupBackup::recovery_required(&home)
                    .map_err(|error| environment("inspect_recovery", error))?
                {
                    return Err(StudioStartupError::new(
                        "inspect_recovery",
                        StudioStartupErrorKind::RecoveryRequired,
                        PendingStartupRecovery,
                    ));
                }
                Ok(None)
            } else {
                StartupBackup::resume(&home).map_err(|error| environment("resume_backup", error))
            }
        })
        .await
        .map_err(|error| internal("resume_backup", error))??;
        if backup.is_some() {
            observer(StudioStartupStage::Resetting);
        }
        loop {
            check_cancelled(&cancellation)?;
            let attempt =
                match crate::studio::startup::storage_layout::prepare(&resolved.paths).await {
                    Ok(()) => {
                        Self::prepare_attempt(
                            &resolved,
                            purpose,
                            &observer,
                            &cancellation,
                            backup.is_some(),
                            &builtin,
                            &builtin_agents,
                        )
                        .await
                    }
                    Err(error) => Err(StudioStartupError::input("prepare_layout", error)),
                };
            match attempt {
                Ok(mut runtime) => {
                    if let Err(error) = check_cancelled(&cancellation) {
                        runtime.dispose_startup().await?;
                        return Err(error);
                    }
                    runtime.lifecycle.startup_recovery = backup.as_ref().map(StartupBackup::report);
                    if let Some(mut completed) = backup.take() {
                        let completion =
                            tokio::task::spawn_blocking(move || completed.complete()).await;
                        if let Err(error) = completion
                            .map_err(|error| internal("complete_backup", error))
                            .and_then(|result| {
                                result.map_err(|error| environment("complete_backup", error))
                            })
                        {
                            runtime.dispose_startup().await?;
                            return Err(error);
                        }
                    }
                    runtime.lifecycle.instance_lock = RuntimeLockOwner::new(Some(lock));
                    if let Err(error) = check_cancelled(&cancellation) {
                        runtime.dispose_startup().await?;
                        return Err(error);
                    }
                    return Ok(runtime);
                }
                Err(error)
                    if matches!(
                        error.kind,
                        StudioStartupErrorKind::PersistentData | StudioStartupErrorKind::Migration
                    ) && backup.is_none()
                        && interactive_recovery =>
                {
                    check_cancelled(&cancellation)?;
                    observer(StudioStartupStage::BackingUp);
                    let home = resolved.paths.home().to_owned();
                    let reason = match error.step {
                        "prepare_layout" => "本地数据布局不受支持或迁移数据无效",
                        "prepare_configuration" => "配置数据损坏、版本不受支持或引用无效",
                        "prepare_storage" => "本地存储或调用日志数据损坏、版本不受支持",
                        "directories" => "产品目录数据损坏或引用无效",
                        "worktree_leases" => "资源归属记录损坏或引用无效",
                        _ => "持久化缓存数据损坏或版本不受支持",
                    }
                    .to_owned();
                    backup = Some(
                        tokio::task::spawn_blocking(move || StartupBackup::begin(&home, reason))
                            .await
                            .map_err(|error| internal("backup", error))?
                            .map_err(|error| environment("backup", error))?,
                    );
                    observer(StudioStartupStage::Resetting);
                }
                Err(error) => return Err(error),
            }
        }
    }

    async fn prepare_attempt(
        resolved: &ResolvedRuntimeOptions,
        purpose: StartupPurpose,
        observer: &Observer,
        cancellation: &CancellationToken,
        recovering: bool,
        builtin: &Arc<crate::builtin_resources::BuiltinResources>,
        builtin_agents: &Arc<crate::agent::catalog::BuiltinAgentCatalog>,
    ) -> Result<Self, StudioStartupError> {
        observer(StudioStartupStage::Preparing);
        // 实例级 Thread Mode 注册表：注册表由工作模式领域持有，配置域只经端口发布。
        let thread_modes = crate::mode::ThreadModeManager::default();
        let mode_registry = crate::config::thread_mode_registry(
            thread_modes.clone(),
            builtin.instructions().clone(),
        );
        // 内置 Agent 目录端口：目录由本进程已安装的指令资源构建。
        let agents: std::sync::Arc<dyn pl_studio_config::ports::AgentDefinitionCatalog> =
            builtin_agents.clone();
        let config_store = match &resolved.configuration {
            crate::StudioConfigurationSource::Transient(config) => ConfigStore::transient(
                resolved.paths.config_paths(),
                (**config).clone(),
                crate::config::config_environment(agents.clone()),
            ),
            crate::StudioConfigurationSource::User => match resolved.host {
                crate::StudioHostKind::Test => ConfigStore::new(
                    resolved.paths.config_paths(),
                    crate::config::config_environment(agents.clone()),
                ),
                _ => ConfigStore::for_studio_home(
                    resolved.paths.home().to_owned(),
                    crate::config::config_environment(agents),
                ),
            },
        };
        let config_store = if resolved.startup_policy == crate::StudioStartupPolicy::Strict {
            config_store.require_existing()
        } else {
            config_store
        };
        observer(StudioStartupStage::WaitingForSteps);
        // One shared observation bus for the entire StudioRuntime lifetime.
        let bus = pl_bus::Bus::new();
        // join! deliberately waits for both results: a failing config cannot detach a database open.
        let (storage, config) = tokio::join!(
            async {
                let _timing = crate::startup_timing::Stage::new("prepare_storage");
                let store = StudioStore::prepare_database(&resolved.paths.database())
                    .await
                    .map_err(|error| StudioStartupError::input("prepare_storage", error))?;
                match pl_studio_statistics::ledger::calls::CallsStore::prepare_with_bus(
                    &resolved.paths.calls_database(),
                    bus.clone(),
                )
                .await
                {
                    Ok(calls) => Ok((store, calls)),
                    Err(error) => {
                        let error = StudioStartupError::input("prepare_storage", error);
                        store
                            .product()
                            .close()
                            .await
                            .map_err(|close| environment("close_storage", close))?;
                        Err(error)
                    }
                }
            },
            async {
                let _timing = crate::startup_timing::Stage::new("prepare_configuration");
                tokio::task::spawn_blocking(move || {
                    let runtime = ConfigRuntime::initialize_for_startup(
                        config_store.clone(),
                        purpose == StartupPurpose::AcpCli,
                        mode_registry,
                    )?;
                    if recovering {
                        config_store.save(runtime.read()?.canonical_config())?;
                    }
                    Ok::<_, crate::ConfigRuntimeError>(runtime)
                })
                .await
                .map_err(|error| internal("prepare_configuration", error))?
                .map_err(|error| {
                    StudioStartupError::input("prepare_configuration", input_error(error))
                })
            },
        );
        let ((store, calls), config) = match (storage, config) {
            (Ok(storage), Ok(config)) => (storage, config),
            (Ok((store, calls)), Err(error)) => {
                observer(StudioStartupStage::ClosingResources);
                let result = close_startup_resources(&calls, &store, error).await;
                bus.close();
                return Err(result);
            }
            (Err(storage), Err(config)) => {
                bus.close();
                return Err(prefer_environment(storage, config));
            }
            (Err(error), Ok(_)) => {
                bus.close();
                return Err(error);
            }
        };
        let config = config
            .with_subagents_disabled(resolved.disable_subagents)
            .with_run_budget(resolved.run_budget.clone());
        let calls_for_cleanup = calls.clone();
        let bus_for_cleanup = bus.clone();
        let assembled = Self::assemble(super::builder::RuntimeAssemblyParts {
            store: store.clone(),
            calls,
            bus,
            config_runtime: config,
            thread_modes,
            builtin: builtin.clone(),
            builtin_agents: builtin_agents.clone(),
            helper_source: resolved.helper_source.clone(),
            host_mcp_source: resolved.host_mcp_source.clone(),
            ssh_config: resolved.ssh_config.clone(),
            skill_search: resolved.skill_search.clone(),
            run_export: resolved.run_export.clone(),
            non_interactive: resolved.host == crate::StudioHostKind::Cli,
        })
        .await;
        let runtime = match assembled {
            Ok(runtime) => runtime,
            Err(error) => {
                let error = StudioStartupError::input("assemble", error);
                let result = close_startup_resources(&calls_for_cleanup, &store, error).await;
                bus_for_cleanup.close();
                return Err(result);
            }
        };
        let prepared = runtime
            .prepare_global(observer, cancellation, resolved.host, purpose)
            .await;
        if let Err(error) = prepared {
            observer(StudioStartupStage::ClosingResources);
            runtime.dispose_startup().await?;
            return Err(error);
        }
        Ok(runtime)
    }

    async fn prepare_global(
        &self,
        observer: &Observer,
        cancellation: &CancellationToken,
        host: crate::StudioHostKind,
        purpose: StartupPurpose,
    ) -> Result<(), StudioStartupError> {
        self.lifecycle
            .runtime_state
            .apply(crate::studio::StudioRuntimeCommand::BeginInitialize {
                expected_revision: self.lifecycle.runtime_state.snapshot().revision,
                at: crate::studio::unix_seconds(),
            })
            .map_err(|error| internal("begin_initialize", error))?;
        observer(StudioStartupStage::ReadingProjects);
        let (usage, directory, leases, ssh) = tokio::join!(
            timed_step(
                "prepare_account_usage",
                self.accounts.account_usage.load_cache()
            ),
            timed_step(
                "prepare_directories",
                self.workspaces.directory_state.initialize_directories()
            ),
            timed_step(
                "prepare_resource_ownership",
                crate::studio::worktree::worktree_lease::load_leases(&self.store)
            ),
            timed_step("prepare_remote_configuration", self.hydrate_ssh_servers()),
        );
        let mut failures = Vec::new();
        for (step, result) in [("account_usage", usage), ("directories", directory)] {
            if let Err(error) = result {
                failures.push(StudioStartupError::input(step, error));
            }
        }
        match leases {
            Ok(leases) => {
                // One-time relocation of retired in-repository checkouts happens before any
                // workspace admission is restored, so every saved fact already names the pool.
                let (leases, failed) = crate::studio::worktree::migration::migrate_local_leases(
                    &self.store,
                    &self.workspaces.worktrees,
                    &self.workspaces.directory_state,
                    &self.workspaces.ssh_manager,
                    leases,
                )
                .await;
                for lease in &failed {
                    self.workspaces
                        .workspace_recovery
                        .publish_worktree_recovery(
                            Some("the legacy worktree could not be moved into the worktree pool"),
                            lease,
                        )
                        .await;
                }
                self.session_commands
                    .thread_factory
                    .restore_workspace_admission(leases)
                    .await
                    .map_err(|error| {
                        StudioStartupError::input("restore_workspace_admission", error)
                    })?;
            }
            Err(error) => failures.push(StudioStartupError::input("worktree_leases", error)),
        }
        // Global SSH config is outside the product backup boundary; its diagnostic is independent.
        if let Err(error) = ssh {
            failures.push(environment("remote_configuration", error));
        }
        if let Some(error) = failures.into_iter().reduce(prefer_environment) {
            return Err(error);
        }
        self.reconcile_published_acp_root_preparations().await;
        if let Err(error) = self.migrate_legacy_draft_scope().await {
            tracing::warn!(%error, "Legacy first input scope could not be migrated");
        }
        // 有界展示投影在启动时显式建立一次：已有调用的统计/费用立即成为最新首帧；
        // 查询路径只读该投影，不再承担建立/写盘职责。
        self.statistics.global().initialize_projection().await;
        check_cancelled(cancellation)?;
        observer(StudioStartupStage::StartingServices);
        // 结构升级已完成、权威目录已载入、writer 尚未接纳任何生产者：此时按目录的明确映射
        // 回填旧记录的 Agent 身份。失败只记录（旧记录保持 NULL，下次启动重试），不阻塞启动。
        if let Err(error) = self.statistics.backfill_agent_identity().await {
            tracing::warn!(%error, "agent statistics identity backfill incomplete");
        }
        self.statistics.calls().start().await;
        if purpose == StartupPurpose::Standard && self.config_runtime.uses_user_configuration() {
            self.catalog
                .models
                .start()
                .await
                .map_err(|error| internal("start_model_catalogs", error))?;
            if host == crate::StudioHostKind::Cli {
                // A one-shot Native CLI resolves its route immediately after startup.
                // Finish startup publications before its first input captures a configuration cut.
                tokio::select! {
                    biased;
                    () = cancellation.cancelled() => return check_cancelled(cancellation),
                    result = self.catalog.models.wait_for_startup() => {
                        result.map_err(|error| internal("await_startup_model_catalogs", error))?;
                    }
                }
            }
        }
        self.start_tool_refresh().await;
        if host != crate::StudioHostKind::Cli {
            self.accounts
                .acp_install
                .start_background_check(host != crate::StudioHostKind::Test);
        }
        self.start_lsp_state_watcher()
            .await
            .map_err(|error| observer_start_error("start_lsp_state", error))?;
        check_cancelled(cancellation)?;
        self.lifecycle
            .runtime_state
            .apply(crate::studio::StudioRuntimeCommand::FinishInitialize {
                expected_revision: self.lifecycle.runtime_state.snapshot().revision,
                at: crate::studio::unix_seconds(),
            })
            .map_err(|error| internal("finish_initialize", error))?;
        #[cfg(feature = "bot")]
        if host != crate::StudioHostKind::Cli {
            self.bots.load().await.map_err(|error| {
                internal("prepare_bots", anyhow::Error::from(error.studio_error()))
            })?;
        }
        if host != crate::StudioHostKind::Cli {
            self.start_recovery_scan().await;
        }
        Ok(())
    }

    /// Heals pre-existing published ACP root sessions whose `thread_preparation` record was
    /// left unpublished before ACP root publication marked it durable.
    async fn reconcile_published_acp_root_preparations(&self) {
        let catalog = self.store.product().catalog();
        for agent in catalog.agents() {
            if !matches!(agent.backend, crate::AgentBackend::Acp { .. })
                || agent.parent_agent_id.is_some()
            {
                continue;
            }
            let Ok(Some(record)) = self.store.thread_preparation(&agent.thread_id).await else {
                continue;
            };
            if !record.published
                && !record.stopped
                && record.disposition
                    == crate::studio::store::thread_preparation::PreparationDisposition::Pending
                && let Err(error) = self.store.publish_preparation(&agent.thread_id).await
            {
                tracing::warn!(
                    thread_id = %agent.thread_id,
                    %error,
                    "failed to reconcile published ACP root preparation"
                );
            }
        }
    }

    pub(super) async fn dispose_startup(&self) -> Result<(), StudioStartupError> {
        // 在任何 join 前通知所有独立 owner；投影的当前迭代只能自然收束。
        self.broadcast_cancel().await;
        // All independent cleanup runs even when one task reports an error.
        let (usage, catalogs, results, acp_cleanup, observers, sessions) = tokio::join!(
            self.accounts.account_usage.close(),
            self.catalog.models.stop(),
            async { tokio::join!(self.stop_recovery_scan(), self.stop_tool_refresh(),) },
            async {
                tokio::join!(
                    self.accounts.acp_accounts.cancel_and_join(),
                    self.accounts.acp_install.cancel_and_join(),
                )
            },
            self.lifecycle.observations.close(None),
            async {
                // Startup rollback has not published an installed runtime. It
                // still uses the same original lifecycle, Session and delivery owners.
                let lifecycle = self.finish_thread_lifecycle().await;
                let report = self.settle_session_execution().await;
                let sessions = if report.production_stopped
                    && report
                        .resources
                        .iter()
                        .all(crate::ResourceCloseReport::is_released)
                {
                    Ok(())
                } else {
                    Err(anyhow::anyhow!(
                        "startup Session cleanup did not release its resources"
                    ))
                };
                let delivery = if sessions.is_ok() {
                    self.finish_thread_delivery().await
                } else {
                    Ok(())
                };
                lifecycle.and(sessions).and(delivery)
            },
        );
        let lsp = if sessions.is_ok() && observers.is_clean() {
            self.start_lsp_stop()
                .await
                .join()
                .await
                .map_err(anyhow::Error::from)
        } else {
            Err(anyhow::anyhow!(
                "Session or LSP projection resources have not closed; shared LSP retained"
            ))
        };
        let ssh = if sessions.is_ok() && lsp.is_ok() {
            self.start_ssh_stop()
                .await
                .join()
                .await
                .map_err(anyhow::Error::from)
        } else {
            Err(anyhow::anyhow!(
                "Session or LSP resources have not closed; shared SSH retained"
            ))
        };
        // Clone (never `take`) the retained writer first, then stop it, and only drop the retained
        // owner once the writer actually stopped; a failed stop keeps the owner out of circulation.
        let writer = self.lifecycle.persistence.lock().await.clone();
        let persistence = match writer {
            Some(writer) if sessions.is_ok() => {
                let result = writer.shutdown().await;
                if result.is_ok() {
                    self.lifecycle.persistence.lock().await.take();
                }
                result.map_err(anyhow::Error::from)
            }
            Some(_) => Err(anyhow::anyhow!(
                "Session resources have not closed; shared writer retained"
            )),
            None => Ok(()),
        };
        #[cfg(feature = "bot")]
        let bots = self.bots.shutdown().await;
        let storage = if sessions.is_ok() {
            self.store.product().close().await
        } else {
            Err(anyhow::anyhow!(
                "Session resources have not closed; storage retained"
            ))
        };
        // Close the shared bus after retiring execution owners and closing observations.
        self.lifecycle.bus.close();
        catalogs.map_err(|error| internal("stop_model_catalogs", error))?;
        usage.map_err(|error| internal("stop_account_usage", error))?;
        for result in [results.0, results.1, acp_cleanup.0, acp_cleanup.1] {
            result.map_err(|error| internal("stop_services", error))?;
        }
        if !observers.is_clean() {
            return Err(internal("stop_services", ObservationCloseError(observers)));
        }
        sessions.map_err(|error| internal("close_sessions", error))?;
        lsp.map_err(|error| internal("close_lsp", error))?;
        ssh.map_err(|error| environment("close_ssh", error))?;
        persistence.map_err(|error| environment("close_writer", error))?;
        #[cfg(feature = "bot")]
        bots.map_err(|error| environment("close_bots", anyhow::Error::from(error.studio_error())))?;
        storage.map_err(|error| environment("close_storage", error))?;
        self.lifecycle.instance_lock.release();
        Ok(())
    }
}

fn prefer_environment(first: StudioStartupError, second: StudioStartupError) -> StudioStartupError {
    tracing::error!(step = second.step, kind = ?second.kind, "additional startup step failed");
    if matches!(
        first.kind,
        StudioStartupErrorKind::PersistentData | StudioStartupErrorKind::Migration
    ) && !matches!(
        second.kind,
        StudioStartupErrorKind::PersistentData | StudioStartupErrorKind::Migration
    ) {
        second
    } else {
        first
    }
}

async fn close_startup_resources(
    calls: &pl_studio_statistics::ledger::calls::CallsStore,
    store: &StudioStore,
    startup_error: StudioStartupError,
) -> StudioStartupError {
    let calls_close = calls.close().await;
    let store_close = store.product().close().await;
    let mut cleanup_errors = Vec::new();
    if let Err(close_error) = calls_close {
        cleanup_errors.push(("close_calls_storage", close_error));
    }
    if let Err(close_error) = store_close {
        cleanup_errors.push(("close_storage", close_error));
    }
    if cleanup_errors.is_empty() {
        return startup_error;
    }

    let (step, combined) = cleanup_errors.remove(0);
    let mut combined = combined.context(startup_error);
    for (_, cleanup_error) in cleanup_errors {
        combined = cleanup_error.context(combined);
    }
    environment(step, combined)
}

fn internal(step: &'static str, source: impl Into<anyhow::Error>) -> StudioStartupError {
    StudioStartupError::new(step, StudioStartupErrorKind::Internal, source)
}

fn observer_start_error(step: &'static str, source: anyhow::Error) -> StudioStartupError {
    let cancelled = source
        .downcast_ref::<super::super::observation_lifecycle::ObservationStartError>()
        .is_some_and(|error| {
            matches!(
                error.0.as_ref(),
                pl_lifecycle::OpenError::Cancelled | pl_lifecycle::OpenError::ScopeClosed
            )
        });
    StudioStartupError::new(
        step,
        if cancelled {
            StudioStartupErrorKind::Cancelled
        } else {
            StudioStartupErrorKind::Internal
        },
        source,
    )
}

fn environment(step: &'static str, source: impl Into<anyhow::Error>) -> StudioStartupError {
    StudioStartupError::new(step, StudioStartupErrorKind::Environment, source)
}

fn check_cancelled(cancellation: &CancellationToken) -> Result<(), StudioStartupError> {
    if cancellation.is_cancelled() {
        Err(StudioStartupError::new(
            "cancelled",
            StudioStartupErrorKind::Cancelled,
            anyhow::anyhow!("startup cancelled"),
        ))
    } else {
        Ok(())
    }
}

async fn timed_step<F: std::future::Future>(name: &'static str, future: F) -> F::Output {
    let _timing = crate::startup_timing::Stage::new(name);
    future.await
}

#[cfg(test)]
mod observer_start_tests {
    use super::*;
    use crate::studio::runtime::observation_lifecycle::ObservationStartError;

    #[tokio::test]
    async fn acp_cli_rejects_desktop_options_before_preparing_paths() -> anyhow::Result<()> {
        let directory = tempfile::tempdir()?;
        let options = crate::StudioRuntimeOptions {
            studio_home: Some(directory.path().join("desktop")),
            ..crate::StudioRuntimeOptions::desktop()
        };
        let error = match StudioRuntime::initialize_acp_cli(options).await {
            Ok(runtime) => {
                runtime.shutdown_runtime().await?;
                anyhow::bail!("ACP CLI accepted desktop host options");
            }
            Err(error) => error,
        };
        assert_eq!(error.kind, StudioStartupErrorKind::Configuration);
        assert!(std::fs::read_dir(directory.path())?.next().is_none());
        Ok(())
    }

    #[test]
    fn startup_observer_errors_keep_original_source_and_cancel_classification() {
        for (source, kind) in [
            (
                pl_lifecycle::OpenError::ScopeClosed,
                StudioStartupErrorKind::Cancelled,
            ),
            (
                pl_lifecycle::OpenError::Cancelled,
                StudioStartupErrorKind::Cancelled,
            ),
            (
                pl_lifecycle::OpenError::Panicked,
                StudioStartupErrorKind::Internal,
            ),
            (
                pl_lifecycle::OpenError::WorkerStopped,
                StudioStartupErrorKind::Internal,
            ),
        ] {
            let source = Arc::new(source);
            let error = observer_start_error(
                "start_lsp_state",
                ObservationStartError(source.clone()).into(),
            );
            assert_eq!(error.kind, kind);
            assert_eq!(error.step, "start_lsp_state");
            let retained = std::error::Error::source(&error)
                .unwrap()
                .downcast_ref::<ObservationStartError>()
                .expect("original typed startup error");
            assert!(Arc::ptr_eq(&source, &retained.0));
        }
    }
}

#[cfg(test)]
mod startup_fault_tests;

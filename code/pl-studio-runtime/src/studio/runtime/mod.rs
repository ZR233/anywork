use anyhow::Result;

use crate::StudioPromptInput;
use crate::config::ConfigRuntime;
use crate::studio::{StudioActiveTurn, StudioDirectoryState, StudioRuntimeState, StudioStore};

pub use crate::{ThreadPreparationProgress, ThreadPreparationStage};

/// Nonblocking observation of a creation command. The observer must not reenter the runtime;
/// losing observation does not cancel creation or transfer its resource ownership.
pub type ThreadPreparationObserver =
    std::sync::Arc<dyn Fn(ThreadPreparationProgress) + Send + Sync>;

mod account_usage;
pub mod accounts;
mod acp_accounts;
pub(crate) use acp_accounts::AcpAccountRuntime;
pub(crate) mod acp_business;
mod acp_detection;
pub(crate) mod acp_host_mcp;
mod acp_install;
mod acp_launch;
mod acp_mcp_catalog;
mod acp_ops;
pub(in crate::studio) mod acp_workspace_tools;
mod agent_info;
pub use acp_business::{
    AcpSessionCompletion, AcpSessionObservation, AcpSessionOpen, PreparedAcpComposer,
};
mod acp_worker;
mod background_task;
pub(in crate::studio) mod composer;
mod task_registry;

#[cfg(feature = "bot")]
mod bots_api;
#[cfg(feature = "bot")]
pub(crate) use bots_api::ConnectorTurnResources;
mod chatgpt_auth;
mod command_receipts;
mod conversation_feed_api;
mod delegation_models;
mod directory_observation;
#[cfg(test)]
mod discovery_fixture;
#[cfg(test)]
pub(in crate::studio) use discovery_fixture::configuration as test_native_configuration;
mod file_display;
pub use file_display::{DisplayDownloadOutcome, DisplayDownloadRequest};
pub(crate) mod latest_observation;
mod lifecycle;
pub(in crate::studio) mod lsp;
mod mcp_api;
mod mode_definitions;
mod model_catalog;
mod observation_lifecycle;
#[cfg(test)]
mod owner_observation_tests;
mod prompt_runner;
pub(crate) mod rejected_tools;
mod session_command;
mod session_draft;
mod session_entry;
mod session_read;
use latest_observation::{LatestObservation, validate_scope};
pub use session_draft::{
    DraftAcpSelection, DraftAttachment, DraftBackend, DraftStartRequest, DraftStartState,
    SessionDraft, SessionDraftContent,
};
#[cfg(feature = "bot")]
pub(crate) mod session_tools;
pub(crate) mod settings_api;
mod shutdown_progress;
mod skill_catalog;
mod ssh;
mod state_query;
pub(in crate::studio) mod statistics;
#[cfg(test)]
pub(crate) use statistics::open_statistics_service;
mod thread_mode;
mod thread_service;
#[cfg(test)]
pub(in crate::studio) use thread_service::test_support::{configure, options as test_options};
mod thread_snapshot_api;

mod tool_refresh;
pub use directory_observation::{ThreadMetadataObservation, ThreadsObservation};
pub(crate) mod thread_observation;
mod thread_title;
mod updater;

pub(crate) use account_usage::AccountUsageCacheMigrationError;
pub(crate) use account_usage::AccountUsageRuntime;
pub(crate) use session_command::SessionCommandOwner;
pub(crate) use session_read::SessionReadOwner;
pub(crate) use shutdown_progress::ShutdownProgressBus;
pub(crate) use skill_catalog::SkillCatalogRuntime;
pub use skill_catalog::{SkillSearchResult, SkillsStateSnapshot};
pub use ssh::{SshPasswordUpdate, SshServerRuntimeEntry};
#[cfg(feature = "benchmarks")]
pub(crate) use statistics::GlobalStatisticsProjection;
pub(crate) use statistics::StatisticsService;
pub use statistics::events::{
    TokenSpeed, TokenSpeedFrame, TokenSpeedObservation, TokenSpeedSource, TokenSpeedStamp,
};
pub use statistics::{AgentStatisticsEvent, AgentStatisticsFeed};
pub use statistics::{
    CommittedSessionCosts, SessionCostsFrame, SessionCostsSnapshot, TypedSessionCostsObservation,
};
use thread_title::ThreadTitleTasks;
pub(crate) use updater::StudioUpdateRuntime;
pub use updater::{
    StudioReadyUpdate, StudioUpdateActivity, StudioUpdatePreparationResult,
    StudioUpdateStateSnapshot,
};

/// Studio UI 提交 prompt 的请求。
///
/// runtime 只负责产品投影；Turn ID、FIFO、取消与 canonical Thread 全部由
/// `any_agent::thread::AgentHost` 对应的 owner 管理。
pub struct StudioSubmitPromptRequest {
    pub thread_id: String,
    pub input: StudioPromptInput,
    pub options: StudioSubmitPromptOptions,
}

/// Creates a root Thread with the requested mode and submits its first prompt as one product command.
pub struct StudioStartNewThreadRequest {
    pub workspace_id: String,
    pub title: Option<String>,
    pub input: StudioPromptInput,
    pub mode: crate::mode::ThreadModeId,
    pub route: crate::NewThreadModelRoute,
    pub service_tier: Option<String>,
    pub delegation_mode: Option<crate::DelegationMode>,
    pub delegation_preference: Option<crate::DelegationPreference>,
    pub workspace_mode: crate::ThreadWorkspaceMode,
    pub options: StudioSubmitPromptOptions,
    pub preparation_observer: Option<ThreadPreparationObserver>,
}

/// A noninteractive ACP root start. Textual configuration values are interpreted
/// against the official options of the newly opened peer session.
pub struct StudioStartAcpThreadRequest {
    pub workspace_id: String,
    pub account_id: String,
    pub expected_connection_revision: u64,
    pub input: StudioPromptInput,
    pub config: Vec<(String, String)>,
    pub cancellation: tokio_util::sync::CancellationToken,
}

/// Studio UI 提交 prompt 的附加选项。
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct StudioSubmitPromptOptions {
    pub presentation: crate::MessagePresentation,
    /// Existing-Thread user submissions carry the route revision observed by
    /// their caller. Initial submission of an explicitly routed new Thread has
    /// no prior Client mirror and remains in the same lifecycle transaction.
    pub expected_model_route_revision: Option<u64>,
    /// Tightens this input's model-step budget without changing the Thread default.
    /// Child submissions remain bounded by the existing child policy.
    pub max_model_steps: Option<std::num::NonZeroU32>,
}

pub use pl_studio_session::session_draft::{
    StudioStartNewThreadResponse, StudioSubmitPromptResponse,
};

/// Result of archiving a root Thread tree.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct StudioArchiveThreadResult {
    pub archived_root_id: String,
    pub removed_thread_ids: Vec<String>,
    pub next_root: Option<crate::SessionDirectoryRow>,
}

#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RenameThreadCommandReply {
    pub thread: crate::SessionDirectoryRow,
    pub receipt: crate::StudioCommandReceipt,
}

#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ArchiveThreadCommandReply {
    pub result: StudioArchiveThreadResult,
    pub receipt: crate::StudioCommandReceipt,
}

/// Result of permanently deleting a root Thread and all its descendants.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct StudioDeleteThreadResult {
    pub deleted_root_id: String,
    pub deleted_thread_ids: Vec<String>,
    pub next_root: Option<crate::SessionDirectoryRow>,
}

#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DeleteThreadCommandReply {
    pub result: StudioDeleteThreadResult,
    pub receipt: crate::StudioCommandReceipt,
}

pub use pl_studio_protocol::StudioResolveInteractionResponse;

/// 归档前「结束会话树活动工作」的有界等待上界。
///
/// 中断当前 Turn 与丢弃未消费输入只需取消进程内取消令牌；运行中任务的收束需要等其
/// 拥有的资源（例如工具进程树）终止，因此上界留出余量；但仍必须有限：超过上界仍未
/// 收束说明现场无法安全结束，归档必须显式失败并保留会话（design/01 §1.4）。
pub(in crate::studio::runtime) const ARCHIVE_TREE_SETTLE_TIMEOUT: std::time::Duration =
    std::time::Duration::from_secs(10);

#[derive(Clone)]
pub struct StudioRuntime {
    owner_epoch: String,
    startup_recovery: Option<crate::StudioStartupRecovery>,
    observations: std::sync::Arc<observation_lifecycle::RuntimeObservationOwner>,
    thread_observations: super::session_runtime::native_delivery::ThreadObservations,
    model_catalog_tasks: model_catalog::ModelCatalogTasks,
    tool_refresh: tool_refresh::ToolRefresh,
    rejected_tools: rejected_tools::RejectedToolOwners,
    session_service:
        std::sync::Arc<pl_studio_session::SessionService<crate::session::SessionRuntime>>,
    thread_factory: crate::studio::thread_factory::StudioThreadFactory,
    instance_lock: super::runtime_lock::RuntimeLockOwner,
    store: StudioStore,
    #[cfg(feature = "bot")]
    bots: pl_studio_connectors::manager::ConnectorManager,
    config_runtime: ConfigRuntime,
    /// 本进程已发布并校验的内置资源；指令与技能目录的唯一事实源。
    builtin_resources: std::sync::Arc<crate::builtin_resources::BuiltinResources>,
    /// 由同一份指令资源构建的内置 Agent 声明目录。
    builtin_agents: std::sync::Arc<crate::agent::catalog::BuiltinAgentCatalog>,
    external_runtimes: StudioExternalRuntimes,
    agent_facility: StudioAgentFacility,
    shutdown_progress: ShutdownProgressBus,
    runtime_state: StudioRuntimeState,
    recovery: crate::studio::StudioRecoveryRegistry,
    workspace_recovery: std::sync::Arc<lifecycle::WorkspaceRecovery>,
    recovery_task: background_task::BackgroundTaskSlot,
    skills: SkillCatalogRuntime,
    thread_modes: crate::mode::ThreadModeManager,
    account_usage: AccountUsageRuntime,
    /// ACP 接入与认证 owner：连接身份、操作代次、探测资源与独立 `acpAuth` topic。
    acp_accounts: acp_accounts::AcpAccountRuntime,
    chatgpt_auth: chatgpt_auth::ChatGptAuthRuntime,
    /// 官方 server 准备 owner：与认证、Settings 相互独立的共享资产 owner。
    acp_install: acp_install::AcpInstallRuntime,
    /// Short local CLI probe; owns its operation and supervised cleanup.
    acp_detection: acp_detection::AcpLocalDetectionRuntime,
    /// 唯一的统计服务：按 Agent 的写端、读端与订阅。
    statistics: StatisticsService,
    updater: StudioUpdateRuntime,
    activation: ProjectActivationRuntime,
    composer_staging: composer::AttachmentStaging,
    draft_start: session_draft::RunningStarts,
    ssh_manager: std::sync::Arc<pl_tool::remote::SshManager>,
    /// 外部服务（MCP/LSP/SSH）关闭 job 的常驻槽位；跨阶段与跨重试保留，超时不丢句柄。
    service_stops: lifecycle::shutdown::ServiceStopSlots,
    /// An archive or worktree cleanup owns lifecycle admission through its real terminal commit,
    /// independent of its caller. The shared slot retains completion for retry/shutdown.
    thread_lifecycle_task: background_task::BackgroundTaskSlot,
    lifecycle_lock: std::sync::Arc<tokio::sync::Mutex<()>>,
    /// 单向关闭终止闩：commit 后拒绝迟到安装。
    shutdown_latch: lifecycle::shutdown::ShutdownLatch,
    /// 退出关闭运行的共享完成句柄；反复退出只 join 同一后台任务。
    shutdown_run: lifecycle::shutdown::ShutdownRun,
    /// native 首次 close 触发的早期退出封闭所观测到的诊断；由随后同一 `execute_shutdown`
    /// 播种为成功前置条件，不吞、不伪成功。std `Mutex`，只在无 await 的短临界区内持有。
    early_exit_issues: std::sync::Arc<std::sync::Mutex<Vec<crate::StudioShutdownIssue>>>,
    title_tasks: ThreadTitleTasks,
    // The manager holds a weak lease to the resources for its isolated native turn.
    #[cfg(feature = "bot")]
    connector_turn_backend:
        std::sync::Arc<crate::connectors::turn_backend::StudioConnectorTurnBackend>,
    // Cross-session reads take these owner leases; the manager holds them weakly with the host.
    session_reads: std::sync::Arc<SessionReadOwner>,
    // Desktop and Bot share one owner for input and interaction commands.
    session_commands: std::sync::Arc<SessionCommandOwner>,
}

#[derive(Clone)]
struct StudioExternalRuntimes {
    lsp: pl_lsp::runtime::LspRuntimeRegistry,
    lsp_state: lsp::LspStateRuntime,
}

#[derive(Clone)]
struct StudioAgentFacility {
    worktrees: crate::studio::worktree::worktree_lease::WorktreeLeaseOwner,
    directory_state: StudioDirectoryState,
    /// agent framework 的 write-behind writer 句柄；framework 被 take 后关机仍能排空。
    persistence: std::sync::Arc<
        tokio::sync::Mutex<Option<pl_studio_storage::write_behind::ThreadWriteBehindWriter>>,
    >,
    run_export: Option<std::sync::Arc<dyn pl_studio_protocol::run_capture::RunCapture>>,
}

#[derive(Clone, Default)]
struct ProjectActivationRuntime {
    command_lock: std::sync::Arc<tokio::sync::Mutex<()>>,
    applied: std::sync::Arc<tokio::sync::RwLock<Option<ProjectActivation>>>,
}

#[derive(Clone, PartialEq, Eq)]
struct ProjectActivation {
    workspace_id: String,
    fingerprint: String,
}

impl StudioRuntime {
    /// Application session operations. The hosted generation implementation is private.
    pub fn sessions(
        &self,
    ) -> &pl_studio_session::SessionService<impl pl_studio_session::SessionGeneration> {
        &self.session_service
    }

    /// The narrow cross-session read owner shared with external readers; it exposes none of
    /// this runtime's command surface.
    #[cfg(all(test, target_os = "linux"))]
    pub(in crate::studio::runtime) fn session_reads(&self) -> &SessionReadOwner {
        &self.session_reads
    }

    /// 本进程已发布并校验的内置资源。
    pub fn builtin_resources(&self) -> &std::sync::Arc<crate::builtin_resources::BuiltinResources> {
        &self.builtin_resources
    }

    /// 本进程已安装的指令资源。
    pub fn instructions(&self) -> &std::sync::Arc<crate::instruction::InstructionCatalog> {
        self.builtin_resources.instructions()
    }

    /// 本进程的内置 Agent 声明目录。
    pub fn builtin_agents(&self) -> &std::sync::Arc<crate::agent::catalog::BuiltinAgentCatalog> {
        &self.builtin_agents
    }

    /// Refreshes committed performance materials and opens the native statistics feed.
    pub async fn open_statistics_feed(&self) -> pl_studio_statistics::StatisticsFeed {
        self.statistics.subscribe_global().await
    }

    /// 打开 `statistics.token_speed.v1` 的 owner-backed latest 观察（key = `AgentKey`）。
    ///
    /// 复用本 runtime 的统计 owner（同一 AgentSlot/watch 与同一 owner epoch）；不创建
    /// Bus family、第二 reducer 或常驻转发。`cancellation` 只作为本观察的父令牌：
    /// 关闭只取消本观察自己的子令牌，不取消业务 Owner。
    pub async fn open_token_speed_observation(
        &self,
        agent: pl_studio_statistics::AgentKey,
        cancellation: pl_lifecycle::CancellationToken,
    ) -> crate::StudioResult<TokenSpeedObservation> {
        statistics::events::observe_token_speed(
            &self.statistics,
            agent,
            cancellation,
            self.observations.readers_cancellation(),
        )
        .await
    }

    pub fn open_recovery_state_observation(
        &self,
        cancellation: pl_lifecycle::CancellationToken,
    ) -> LatestObservation<crate::StudioRecoveryStateSnapshot> {
        self.recovery.observe_recovery_state(
            &self.owner_epoch,
            cancellation,
            self.observations.readers_cancellation(),
        )
    }

    pub fn open_settings_config_observation(
        &self,
        cancellation: pl_lifecycle::CancellationToken,
    ) -> LatestObservation<crate::StudioSettingsConfigStateSnapshot> {
        crate::config::observation::observe_settings_config(
            &self.config_runtime,
            self.acp_accounts.clone(),
            &self.owner_epoch,
            cancellation,
            self.observations.readers_cancellation(),
        )
    }

    pub fn open_model_catalog_observation(
        &self,
        cancellation: pl_lifecycle::CancellationToken,
    ) -> LatestObservation<crate::StudioModelCatalogStateSnapshot> {
        crate::config::observation::observe_model_catalog(
            &self.config_runtime,
            &self.owner_epoch,
            cancellation,
            self.observations.readers_cancellation(),
        )
    }

    pub fn open_agent_profiles_observation(
        &self,
        cancellation: pl_lifecycle::CancellationToken,
    ) -> LatestObservation<crate::StudioAgentProfilesStateSnapshot> {
        crate::config::observation::observe_agent_profiles(
            &self.config_runtime,
            &self.owner_epoch,
            cancellation,
            self.observations.readers_cancellation(),
        )
    }

    pub fn open_updater_observation(
        &self,
        cancellation: pl_lifecycle::CancellationToken,
    ) -> LatestObservation<crate::StudioUpdateStateSnapshot> {
        self.updater.observe_updater(
            &self.owner_epoch,
            cancellation,
            self.observations.readers_cancellation(),
        )
    }

    pub fn open_mcp_catalog_observation(
        &self,
        scope: crate::McpScope,
        cancellation: pl_lifecycle::CancellationToken,
    ) -> crate::StudioResult<LatestObservation<crate::McpCatalogSnapshot>> {
        crate::config::observation::observe_mcp_catalog(
            &self.config_runtime,
            scope,
            &self.owner_epoch,
            cancellation,
            self.observations.readers_cancellation(),
        )
    }

    pub fn open_skills_observation(
        &self,
        workspace_id: String,
        cancellation: pl_lifecycle::CancellationToken,
    ) -> crate::StudioResult<LatestObservation<crate::StudioSkillsStateSnapshot>> {
        self.skills.observe_skills(
            workspace_id,
            &self.owner_epoch,
            cancellation,
            self.observations.readers_cancellation(),
        )
    }

    pub fn open_lsp_observation(
        &self,
        cancellation: pl_lifecycle::CancellationToken,
    ) -> LatestObservation<crate::StudioLspStateSnapshot> {
        self.external_runtimes.lsp_state.observe_lsp(
            &self.owner_epoch,
            cancellation,
            self.observations.readers_cancellation(),
        )
    }

    pub async fn open_thread_lsp_observation(
        &self,
        thread_id: String,
        cancellation: pl_lifecycle::CancellationToken,
    ) -> crate::StudioResult<LatestObservation<crate::StudioThreadLspStateSnapshot>> {
        validate_scope(&thread_id, "thread_id")?;
        let observation = self.external_runtimes.lsp_state.observe_thread_lsp(
            thread_id.clone(),
            &self.owner_epoch,
            cancellation,
            self.observations.readers_cancellation(),
        );
        self.read_protocol_thread(&thread_id)
            .await
            .map_err(crate::studio_error_from_anyhow)?;
        Ok(observation)
    }

    pub fn open_thread_mcp_observation(
        &self,
        thread_id: String,
        cancellation: pl_lifecycle::CancellationToken,
    ) -> crate::StudioResult<LatestObservation<crate::ThreadMcpStateSnapshot>> {
        self.thread_factory.observe_thread_mcp(
            thread_id,
            &self.owner_epoch,
            cancellation,
            self.observations.readers_cancellation(),
        )
    }

    pub fn open_thread_mode_catalog_observation(
        &self,
        cancellation: pl_lifecycle::CancellationToken,
    ) -> LatestObservation<crate::mode::ThreadModeCatalogSnapshot> {
        crate::config::observation::observe_thread_mode_catalog(
            &self.config_runtime,
            &self.owner_epoch,
            cancellation,
            self.observations.readers_cancellation(),
        )
    }

    pub fn open_agent_directory_observation(
        &self,
        cancellation: pl_lifecycle::CancellationToken,
    ) -> LatestObservation<crate::StudioAgentDirectoryState> {
        self.agent_facility.directory_state.observe_agent_directory(
            &self.owner_epoch,
            cancellation,
            self.observations.readers_cancellation(),
        )
    }

    pub fn open_session_agents_observation(
        &self,
        session_id: String,
        cancellation: pl_lifecycle::CancellationToken,
    ) -> crate::StudioResult<LatestObservation<crate::StudioSessionAgentsState>> {
        self.agent_facility.directory_state.observe_session_agents(
            session_id,
            &self.owner_epoch,
            cancellation,
            self.observations.readers_cancellation(),
        )
    }

    pub async fn open_child_interactions_observation(
        &self,
        host_thread_id: String,
        cancellation: pl_lifecycle::CancellationToken,
    ) -> crate::StudioResult<LatestObservation<crate::StudioChildInteractionsState>> {
        validate_scope(&host_thread_id, "host_thread_id")?;
        let observation = self
            .agent_facility
            .directory_state
            .observe_child_interactions(
                host_thread_id.clone(),
                &self.owner_epoch,
                cancellation,
                self.observations.readers_cancellation(),
            );
        self.ensure_root_host(&host_thread_id)
            .await
            .map_err(crate::studio_error_from_anyhow)?;
        Ok(observation)
    }

    pub fn open_project_directory_observation(
        &self,
        cancellation: pl_lifecycle::CancellationToken,
    ) -> LatestObservation<crate::StudioProjectDirectoryState> {
        self.agent_facility
            .directory_state
            .observe_project_directory(
                &self.owner_epoch,
                cancellation,
                self.observations.readers_cancellation(),
            )
    }

    pub fn open_acp_auth_observation(
        &self,
        cancellation: pl_lifecycle::CancellationToken,
    ) -> LatestObservation<crate::AcpAuthSnapshot> {
        self.acp_accounts.observe_acp_auth(
            &self.owner_epoch,
            cancellation,
            self.observations.readers_cancellation(),
        )
    }

    pub fn open_acp_install_observation(
        &self,
        cancellation: pl_lifecycle::CancellationToken,
    ) -> LatestObservation<crate::AcpInstallSnapshot> {
        self.acp_install.observe_acp_install(
            &self.owner_epoch,
            cancellation,
            self.observations.readers_cancellation(),
        )
    }

    pub fn open_acp_local_detection_observation(
        &self,
        cancellation: pl_lifecycle::CancellationToken,
    ) -> LatestObservation<crate::AcpLocalDetectionSnapshot> {
        self.acp_detection.observe_acp_local_detection(
            &self.owner_epoch,
            cancellation,
            self.observations.readers_cancellation(),
        )
    }

    pub fn open_model_performance_observation(
        &self,
        cancellation: pl_lifecycle::CancellationToken,
    ) -> LatestObservation<pl_studio_statistics::StudioModelPerformanceSnapshot> {
        statistics::observe_global_model_performance(
            self.statistics.global(),
            &self.owner_epoch,
            cancellation,
            self.observations.readers_cancellation(),
        )
    }

    #[cfg(feature = "bot")]
    pub fn open_bots_observation(
        &self,
        cancellation: pl_lifecycle::CancellationToken,
    ) -> LatestObservation<crate::BotsStateSnapshot> {
        bots_api::observe_bots(
            &self.bots,
            &self.owner_epoch,
            cancellation,
            self.observations.readers_cancellation(),
        )
    }

    pub fn open_persistence_observation(
        &self,
        cancellation: pl_lifecycle::CancellationToken,
    ) -> LatestObservation<crate::PersistenceStateSnapshot> {
        super::storage::coordinator::projection::observe_persistence(
            self.store.product().thread_persistence(),
            self.agent_facility
                .directory_state
                .persistence_writer()
                .clone(),
            &self.owner_epoch,
            cancellation,
            self.observations.readers_cancellation(),
        )
    }

    pub fn open_persistence_queue_observation(
        &self,
        cancellation: pl_lifecycle::CancellationToken,
    ) -> LatestObservation<crate::StudioPersistenceQueueStateSnapshot> {
        super::storage::coordinator::projection::observe_persistence_queue(
            self.store.product().thread_persistence(),
            self.statistics.calls().clone(),
            &self.owner_epoch,
            cancellation,
            self.observations.readers_cancellation(),
        )
    }

    pub async fn retry_persistence(&self) -> Result<crate::PersistenceStateSnapshot> {
        let persistence = self.agent_facility.persistence.lock().await.clone();
        let Some(persistence) = persistence else {
            return Ok(self.read_persistence_state());
        };
        persistence.retry_now();
        self.store.product().thread_persistence().retry_now();
        Ok(self.read_persistence_state())
    }

    /// Does not alter the independent product-directory write-behind retry.
    pub async fn retry_thread_history(
        &self,
        thread_id: &str,
        fault_generation: u64,
    ) -> Result<crate::PersistenceQueueSnapshot> {
        self.store
            .product()
            .thread_persistence()
            .retry_history(thread_id, fault_generation)
            .await?;
        // The reliable writer's backlog and a producer's failed capture/archive are two independent
        // obligations: a healthy history write never stands in for the archive that failed. The same
        // GUI "retry save" action therefore also re-runs the active owner's owed output, through the
        // one CoreHandle, before the caller verifies the fence with `resume_thread_history`. A retry
        // that is not yet durable surfaces its typed failure and leaves the Thread paused; only its
        // success lets the existing explicit resume release the latch.
        if let Some(thread) = self
            .session_of(thread_id)
            .and_then(|session| session.thread(thread_id))
        {
            thread.retry_output_storage().await?;
        }
        Ok(self.persistence_queue_snapshot())
    }

    /// 硬故障恢复后的显式继续：只有当保存故障确实按 `fault_generation` 恢复后才解除准入闩。
    ///
    /// 这是与 [`Self::retry_thread_history`] **分开**的第二个动作。重试保存只负责把积压事实写下去，
    /// 绝不自行恢复模型/工具调用；本命令把调用方核验过的代数交给驻留 owner，由 owner 重新读取
    /// 后端 typed 报告，只有在代数匹配、故障已消失且每个已发布批次都已上交时才解除闩锁，随后
    /// 才能开始下一轮推理。代数过期、仍在上报故障或仍有未上交批次都会被拒绝，所以“继续”是恢复
    /// 的事实回执，而不是只改变外观的按钮。
    ///
    /// 不驻留的 Thread 没有活跃 owner，也就没有活跃的准入闩：此时返回成功且不激活任何 Thread。
    pub async fn resume_thread_history(
        &self,
        thread_id: &str,
        fault_generation: u64,
    ) -> Result<crate::PersistenceQueueSnapshot> {
        if let Some(thread) = self
            .session_of(thread_id)
            .and_then(|session| session.thread(thread_id))
        {
            thread.resume_storage(fault_generation).await?;
        }
        Ok(self.persistence_queue_snapshot())
    }

    /// Read directory and Thread persistence health from their owners.
    pub(super) fn read_persistence_state(&self) -> crate::PersistenceStateSnapshot {
        super::storage::coordinator::projection::read_persistence_state(
            self.agent_facility.directory_state.persistence_writer(),
            self.store.product().thread_persistence(),
        )
    }

    /// Read the current queue, including its owners' revision and change time.
    pub fn read_persistence_queue_state(&self) -> crate::StudioPersistenceQueueStateSnapshot {
        super::storage::coordinator::projection::queue_state_if_changed(
            self.store.product().thread_persistence(),
            self.statistics.calls(),
            None,
        )
        .expect("no prior queue revision")
    }

    /// Process-wide persistence pressure and per-Thread watermarks.
    pub fn persistence_queue_snapshot(&self) -> crate::PersistenceQueueSnapshot {
        self.read_persistence_queue_state().queue
    }

    /// 从 agent framework 派生当前所有活动 turn。
    ///
    /// 活动 turn 列表不再手工维护：canonical source 是每个 agent 的
    /// 旧 Agent 镜像字段。这里聚合整棵 agent tree 的活动 turn，
    /// 用于 idle 判断。UI 不消费此列表（它从 per-thread 流读取 busy 状态）。
    async fn derive_active_turns(&self) -> Result<Vec<StudioActiveTurn>> {
        Ok(self
            .session_service
            .table()
            .observed_threads()
            .into_iter()
            .flat_map(|(thread_id, handle)| {
                handle
                    .snapshot()
                    .turns
                    .iter()
                    .filter(|turn| turn.state == any_agent::thread::TurnState::Running)
                    .map(|turn| StudioActiveTurn {
                        thread_id: thread_id.clone(),
                        turn_id: turn.turn_id.clone(),
                    })
                    .collect::<Vec<_>>()
            })
            .collect())
    }

    async fn close_project_agent_trees(&self, thread_ids: &[String]) -> Result<()> {
        let mut roots = std::collections::BTreeSet::new();
        for id in thread_ids {
            let member = self
                .agent_facility
                .directory_state
                .directory_member(id)?
                .or(self.store.directory_member(id)?)
                .ok_or_else(|| anyhow::anyhow!("close directory member is missing"))?;
            roots.insert(member.root_thread_id);
        }
        for root in roots {
            let mut members = self.store.read_directory_tree(&root).await?;
            for hot in self
                .agent_facility
                .directory_state
                .members_for_root(&root)?
            {
                members.retain(|member| member.agent.thread_id != hot.agent.thread_id);
                members.push(hot);
            }
            let identities = members
                .into_iter()
                .map(
                    |member| crate::studio::store::thread_preparation::PreparationIdentity {
                        thread_id: member.agent.thread_id,
                        workspace_id: member.session.workspace_id,
                        parent_id: member.parent_thread_id,
                        root_id: member.root_thread_id,
                    },
                )
                .collect::<Vec<_>>();
            self.require_session(&root)?
                .close_tree(&root, &identities)
                .await?;
        }
        Ok(())
    }
}

// Legacy Task orchestration tests were removed with the fixed Task runtime.

#[cfg(test)]
pub(crate) mod bot_archive_test_host {
    //! Test-only Studio-private fixture, registered by studio::runtime.
    use std::path::Path;
    use std::sync::Arc;

    use anyhow::Result;
    use pl_model::config::{AccountConfig, AccountId, ModelRouteConfig};
    use pl_model::model::ModelDefinition;

    use super::StudioRuntime;
    use crate::config::{ConfigPaths, ConfigStore, StudioConfig};
    use crate::{StudioHostKind, StudioRuntimeOptions};

    pub(crate) struct BotArchiveTestHost {
        pub(crate) runtime: Arc<StudioRuntime>,
        // Retained without accepting: no test is expected to submit model work.
        _endpoint: std::net::TcpListener,
    }

    impl BotArchiveTestHost {
        pub(crate) async fn new(home: &Path) -> Result<Self> {
            let endpoint = std::net::TcpListener::bind("127.0.0.1:0")?;
            let account_id = AccountId::new("bot-archive-fixture")?;
            let route = ModelRouteConfig {
                account_id: account_id.clone(),
                model_id: "archive-model".into(),
                effort: None,
            };
            let mut config = StudioConfig::default_config()?;
            config.models.accounts.clear();
            config.models.accounts.insert(
                account_id,
                AccountConfig::from_explicit_models(
                    pl_model::protocol::providers::openai::compatible_endpoint(
                        "Bot archive fixture",
                        format!("http://{}", endpoint.local_addr()?),
                    ),
                    vec![ModelDefinition::compatible(&route.model_id)],
                ),
            );
            for selected in config
                .models
                .routes
                .values_mut()
                .chain(config.mode_model_routes.values_mut())
            {
                *selected = route.clone();
            }
            ConfigStore::new(
                ConfigPaths::from_config_dir(home),
                crate::config::test_config_environment(),
            )
            .save(&config)?;
            Self::start(home, endpoint).await
        }

        async fn start(home: &Path, endpoint: std::net::TcpListener) -> Result<Self> {
            let runtime = StudioRuntime::initialize(StudioRuntimeOptions {
                studio_home: Some(home.to_owned()),
                host: StudioHostKind::Test,
                skill_search: pl_tool::skill::SkillSearchOptions {
                    include_default_user_dir: false,
                    additional_dirs: Vec::new(),
                },
                ..StudioRuntimeOptions::desktop()
            })
            .await?;
            Ok(Self {
                runtime: Arc::new(runtime),
                _endpoint: endpoint,
            })
        }

        #[cfg(feature = "bot")]
        pub(crate) fn connector_resources_for_test(&self) -> &Arc<super::ConnectorTurnResources> {
            self.runtime.connector_turn_backend.resources_for_test()
        }

        #[cfg(feature = "bot")]
        pub(crate) fn bots(&self) -> pl_studio_connectors::manager::ConnectorManager {
            self.runtime.bots.clone()
        }
    }
}

#[cfg(test)]
#[path = "thread_observation/registry/tests.rs"]
mod thread_observation_tests;

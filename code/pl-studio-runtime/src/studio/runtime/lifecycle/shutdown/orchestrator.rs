//! Shutdown sequencing and shared service ownership.

use futures::FutureExt;

use super::diagnostics::{
    PersistenceFacts, ShutdownCollector, shutdown_issue_from_error, shutdown_report_error,
};
use super::stages::{
    ServiceStopJob, ShutdownBudget, StageBranch, StageOutcome, StageReport, StageStatus,
    drain_stage_branches, ensure_service_stop, join_service_outcome, run_observer_stage,
    run_stage_owned, stage_order,
};
use crate::studio::runtime::statistics;
use crate::studio::{
    StudioRuntime, StudioRuntimeCommand, StudioRuntimeSnapshot, StudioRuntimeStateKind,
    unix_seconds,
};
use crate::{
    StudioPendingPersistence, StudioShutdownIssue, StudioShutdownOutcome, StudioShutdownReport,
};
use anyhow::Result;
use futures::stream::FuturesUnordered;
use pl_studio_protocol::run_capture::{
    MissingObligation, RunMembership, RunSettlement, UnsettledRunMember,
};
use pl_studio_session::shutdown::{
    RegistrationBoundary, SessionConsumers, SessionShutdownReport, WriteConfirmation,
};
use std::future::Future;
use std::sync::Arc;
use std::time::{Duration, Instant};

/// 单个外部服务阶段的上限；多个完整超时不得简单相加超出总预算。
#[cfg(test)]
pub(super) const SERVICE_STAGE_LIMIT: Duration = Duration::from_secs(5);
/// 只读事实观测（runtime 快照、持久化计数）的上限：绝不允许在阶段之外无界等待。
const FACTS_LIMIT: Duration = Duration::from_secs(2);

impl StudioRuntime {
    /// 只读持久化诊断事实：保留中的 writer owner 标识与已 durable 保存水位。
    ///
    /// 只读取现有事实，不改变任何 owner；锁竞争或 owner 缺失时返回 `"未知"`，不阻塞、
    /// 绝不用零掩盖未知。
    pub fn persistence_diagnostics(&self) -> (Option<String>, Option<u64>) {
        match self.lifecycle.persistence.try_lock() {
            Ok(slot) => match slot.as_ref() {
                Some(repository) => (
                    Some("write-behind-writer".to_string()),
                    Some(repository.saved_watermark()),
                ),
                None => (None, None),
            },
            Err(_) => (None, None),
        }
    }

    /// 严格关闭：所有阶段成功才算成功，失败保留 owner 与重试入口。
    pub(in crate::studio::runtime) async fn execute_strict_shutdown(
        &self,
    ) -> Result<StudioShutdownReport> {
        let report = self
            .lifecycle
            .shutdown_run
            .start_or_join(self, ShutdownBudget::unbounded(), Vec::new(), true)
            .join()
            .await
            .map_or_else(
                |_| StudioShutdownReport::panicked(),
                |report| (*report).clone(),
            );
        if report.is_clean() {
            Ok(report)
        } else {
            Err(shutdown_report_error(&report))
        }
    }

    /// 应用退出关闭：返回 typed 报告，接受 `Degraded`。
    ///
    /// 首次调用的剩余预算固定唯一 deadline；重复调用只 join 同一个 owned 编排任务，不延长期限。
    ///
    /// `external_issues` 是调用方（native / Dart 与 bridge 自身）在进入 runtime 编排之前
    /// 已经确定的失败，例如桥端或 Dart 侧订阅、更新取消未确认。它们被就地播种为这次关闭的
    /// 成功前置条件，绝不事后合并：只要存在任何一条，收束阶段就不会判定 `Clean`，也就不会
    /// 发布 `Stopped` 或释放实例锁。
    pub(in crate::studio::runtime) async fn execute_exit_shutdown(
        &self,
        remaining_ms: u32,
        external_issues: Vec<StudioShutdownIssue>,
    ) -> StudioShutdownReport {
        // 同步封闭 runtime 准入闩：先于任何 await 与锁等待，退出期间拒绝迟到安装与新 mutation。
        self.seal_shutdown_admission();
        let requested = Duration::from_millis(u64::from(remaining_ms));
        let deadline = self.lifecycle.shutdown_run.fixed_deadline(requested);
        let budget = ShutdownBudget::at_deadline(deadline);
        if let Some(exporter) = &self.lifecycle.run_export {
            exporter.arm_shutdown_deadline(Some(deadline));
        }
        let attempt =
            self.lifecycle
                .shutdown_run
                .start_or_join(self, budget, external_issues, false);
        match attempt.join_until(deadline.into()).await {
            Some(Ok(report)) => (*report).clone(),
            Some(Err(_)) => StudioShutdownReport::panicked(),
            None => StudioShutdownReport::deadline_exceeded(
                "deadline",
                crate::StudioError::internal().correlation_id,
            ),
        }
    }

    /// 应用退出的早期封闭步骤（native 首次 close 时调用）。
    ///
    /// 与随后的 `shutdown_runtime_for_exit` 共用同一关闭 coordinator：本步只做两件在途安装
    /// 无法越过的封闭动作——
    ///
    /// 1. arm 单向终止闩（先于任何 await），并同步把可关闭状态推进到 `ShuttingDown`，封闭新
    ///    mutation 与迟到安装；
    /// 2. 向所有彼此独立的在途 owner（后台 watcher、title 任务、持久化 observer）广播一次
    ///    取消 / abort。
    ///
    /// 成员 MCP 在原 owner 内尽早启动唯一 stop，与终态保存独立推进；本步绝不 join，
    /// 不关闭数据库 / 释放实例锁，不启动 LSP/SSH 的真正 stop，也不发布
    /// `Stopped`——这些仍由随后的同一编排完成，早期 arm 不会被误认为最终终态。早期观测到的诊断
    /// 被写入常驻槽位，由 `execute_shutdown` 就地播种为成功前置条件，既不吞错也不伪成功。
    ///
    /// 本步有界：独立 owner 的取消广播各自带锁上限，不做任何可能无界阻塞的 join；状态观测与
    /// 推进只持有无 await 的短临界区，绝不在任何锁上无界等待。
    pub async fn fence_exit_admission(&self) -> Vec<StudioShutdownIssue> {
        self.seal_shutdown_admission();
        let mut issues = Vec::new();
        let snapshot = self.lifecycle.runtime_state.snapshot();
        // 只对可关闭状态推进为 `ShuttingDown`；未安装 / 初始化中 / 已进入关闭或终态既不触发
        // 初始化，也不重复推进状态。
        if matches!(
            snapshot.state.kind(),
            StudioRuntimeStateKind::Ready | StudioRuntimeStateKind::Failed
        ) && let Err(error) =
            self.lifecycle
                .runtime_state
                .apply(StudioRuntimeCommand::BeginShutdown {
                    expected_revision: snapshot.revision,
                    at: unix_seconds(),
                })
        {
            issues.push(shutdown_issue_from_error(
                "beginShutdown",
                &anyhow::Error::from(error),
            ));
        }
        if let Err(error) = self.lifecycle.shutdown_run.request_stop(self).await {
            issues.push(shutdown_issue_from_error(
                "requestStop",
                &anyhow::Error::from(error),
            ));
        }
        if !issues.is_empty() {
            for issue in &issues {
                tracing::error!(
                    pid = std::process::id(),
                    stage = %issue.stage,
                    code = %issue.code,
                    resource = "runtimeState",
                    correlation_id = %issue.correlation_id,
                    retryable = issue.retryable,
                    detail = %issue.message,
                    "Studio runtime early exit fence reported a failure"
                );
            }
            let mut slot = match self.lifecycle.early_exit_issues.lock() {
                Ok(slot) => slot,
                Err(poisoned) => poisoned.into_inner(),
            };
            slot.extend(issues.iter().cloned());
        }
        issues
    }

    /// 取走早期退出封闭观测到的诊断，交由同一编排播种（只取一次，重试不重复播种）。
    fn take_early_exit_issues(&self) -> Vec<StudioShutdownIssue> {
        let mut slot = match self.lifecycle.early_exit_issues.lock() {
            Ok(slot) => slot,
            Err(poisoned) => poisoned.into_inner(),
        };
        std::mem::take(&mut *slot)
    }

    /// 统一阶段编排；严格与退出路径都经由它，不维护第二套实现。
    ///
    /// `external_issues` 作为同一编排的最终成功前置条件被就地播种，不是事后合并的第二事实源。
    pub(super) async fn execute_shutdown(
        &self,
        budget: ShutdownBudget,
        external_issues: Vec<StudioShutdownIssue>,
    ) -> StudioShutdownReport {
        let mut collector = ShutdownCollector::new(budget.clone());

        // Seal and signal before observing diagnostic-only state or awaiting
        // any Session, database or optional cleanup.
        let initial = self.lifecycle.runtime_state.snapshot();
        if !matches!(
            initial.state.kind(),
            StudioRuntimeStateKind::Uninitialized | StudioRuntimeStateKind::Stopped
        ) {
            self.seal_shutdown_admission();
            match budget
                .wait(None, self.lifecycle.shutdown_run.request_stop(self))
                .await
            {
                Some(Ok(())) => {}
                Some(Err(error)) => {
                    collector.record_error("requestStop", collector.elapsed_ms(), &error.into())
                }
                None => collector.record_timeout("requestStop", collector.elapsed_ms()),
            }
        }

        // Signal first, then let admitted directory mutations finish before cleanup.
        let guard = budget
            .wait(None, self.sessions().wait_for_lifecycle())
            .await;
        let Some(_lifecycle_guard) = guard else {
            return StudioShutdownReport::deadline_exceeded(
                "lifecycleLock",
                crate::StudioError::internal().correlation_id,
            );
        };
        // 只读持久化事实先于快照观测，让后续任何早期失败的诊断都带真实 owner / 水位。
        self.capture_persistence_facts(&mut collector).await;
        let current = self.observe_snapshot(&mut collector).await;

        // 播种调用方（Dart / bridge）在进入编排前已经确定的失败，作为这次关闭的成功前置条件；
        // 放在事实观测之后，使诊断带上真实 owner 与保存水位。
        collector.seed_external_issues(external_issues);
        // native 首次 close 的早期封闭（准入封闭 + 独立取消广播）遗留的诊断同样作为这次关闭的
        // 成功前置条件播种：早期 arm 未被误认为最终终态，早期错误也不被吞掉。
        collector.seed_external_issues(self.take_early_exit_issues());

        // 从未安装 / 已终态：不触发初始化、不做阶段编排。但调用方与 bridge 持有的外部 owner
        // 仍可能未确认，必须按同一成功前置条件收束，绝不能以
        // `Clean`/`NotStarted` 掩盖未收束的 owner。
        let never_installed = current.as_ref().is_some_and(|current| {
            matches!(current.state.kind(), StudioRuntimeStateKind::Uninitialized)
        });
        let already_stopped = current
            .as_ref()
            .is_some_and(|current| current.state.is_stopped());
        if never_installed || already_stopped {
            return if collector.has_issues() {
                collector.report()
            } else if never_installed {
                // 从未安装：不触发初始化、不武装闩；没有待保存事实。
                StudioShutdownReport::not_started()
            } else {
                // 已经处于终态的 runtime 只有在没有任何issue 时才可报 Clean。
                StudioShutdownReport {
                    outcome: StudioShutdownOutcome::Clean,
                    issues: Vec::new(),
                    resources: Vec::new(),
                    persistence: StudioPendingPersistence::Drained,
                }
            };
        }

        // 单向终止闩：先于任何阶段武装，拒绝迟到安装；快照不可用时也照样封闭，绝不因只读观测
        // 失败而漏掉独立取消（准入封闭与取消不依赖 runtime 快照）。
        self.seal_shutdown_admission();
        if let Some(exporter) = &self.lifecycle.run_export {
            exporter.arm_shutdown_deadline(budget.deadline());
        }

        if let Some(current) = current.as_ref()
            && matches!(current.state.kind(), StudioRuntimeStateKind::Initializing)
        {
            // 初始化未完成：不得伪报 NotStarted；记录诊断后仍继续安全清理已创建资源。
            let stage_elapsed_ms = collector.elapsed_ms();
            collector.record_error(
                "installation",
                stage_elapsed_ms,
                &anyhow::anyhow!("runtime initialization is still in progress"),
            );
        }

        // BeginShutdown（best-effort）：只接受 Ready/Failed 的 typed 命令；快照缺失或初始化中仍
        // 封闭准入并继续独立清理，失败本身被记为诊断而不会阻断取消与收尾。
        let begin = match current.as_ref() {
            Some(current)
                if matches!(
                    current.state.kind(),
                    StudioRuntimeStateKind::Ready | StudioRuntimeStateKind::Failed
                ) =>
            {
                self.lifecycle
                    .runtime_state
                    .apply(StudioRuntimeCommand::BeginShutdown {
                        expected_revision: current.revision,
                        at: unix_seconds(),
                    })
                    .map(|_| ())
            }
            Some(_) => Ok(()),
            None => {
                let revision = self.lifecycle.runtime_state.snapshot().revision;
                self.lifecycle
                    .runtime_state
                    .apply(StudioRuntimeCommand::BeginShutdown {
                        expected_revision: revision,
                        at: unix_seconds(),
                    })
                    .map(|_| ())
            }
        };
        if let Err(error) = begin {
            // BeginShutdown 失败不可吞：直接进入 Degraded 但继续安全清理。
            let stage_elapsed_ms = collector.elapsed_ms();
            collector.record_error("beginShutdown", stage_elapsed_ms, &error.into());
        }

        let stages = self
            .run_shutdown_stages(budget, collector.pending_hint)
            .await;
        collector.writer_reclaimed = stages.writer_reclaimed;
        collector.calls_reclaimed = stages.calls_reclaimed;
        collector.persistence = stages.persistence;
        for report in stages.domains {
            collector.record_domain(report);
        }
        for outcome in stages.outcomes {
            collector.record_stage(outcome);
        }

        self.finalize_shutdown(&mut collector).await;
        collector.report()
    }

    async fn observe_snapshot(
        &self,
        collector: &mut ShutdownCollector,
    ) -> Option<StudioRuntimeSnapshot> {
        let wait = collector
            .budget
            .observe_wait(FACTS_LIMIT)
            .unwrap_or(Duration::ZERO);
        match tokio::time::timeout(wait, self.runtime_snapshot()).await {
            Ok(Ok(snapshot)) => Some(snapshot),
            Ok(Err(error)) => {
                let stage_elapsed_ms = collector.elapsed_ms();
                collector.record_error("snapshot", stage_elapsed_ms, &error);
                None
            }
            Err(_) => {
                let stage_elapsed_ms = collector.elapsed_ms();
                collector.record_timeout("snapshot", stage_elapsed_ms);
                None
            }
        }
    }

    /// 观测真实持久化事实（可未知）；只读，不改变 owner。
    async fn capture_persistence_facts(&self, collector: &mut ShutdownCollector) {
        let wait = collector
            .budget
            .observe_wait(FACTS_LIMIT)
            .unwrap_or(Duration::ZERO);
        match tokio::time::timeout(wait, self.persistence_facts()).await {
            Ok(Ok(facts)) => {
                collector.pending_hint = Some(facts.pending);
                collector.save_watermark = facts.save_watermark;
                collector.owner_id = facts.owner_id;
                collector.unresolved_thread_ids = facts.unresolved_thread_ids;
                collector.history_admitted_min = facts.history_admitted_min;
                collector.history_durable_min = facts.history_durable_min;
                collector.fault_generation = facts.fault_generation;
            }
            Ok(Err(error)) => {
                let stage_elapsed_ms = collector.elapsed_ms();
                collector.record_error("persistenceFacts", stage_elapsed_ms, &error);
            }
            Err(_) => {
                let stage_elapsed_ms = collector.elapsed_ms();
                collector.record_timeout("persistenceFacts", stage_elapsed_ms);
            }
        }
    }

    async fn persistence_facts(&self) -> Result<PersistenceFacts> {
        let repository = self.lifecycle.persistence.lock().await.clone();
        let (writer_pending, save_watermark, owner_id) = match repository {
            Some(repository) => (
                repository.pending_commit_count(),
                Some(repository.saved_watermark()),
                Some("write-behind-writer".to_string()),
            ),
            None => (0, None, None),
        };

        // ThreadHistoryCoordinator 的真实水位：逐 Thread 的 admitted/durable/fault 与未收束标识。
        // 全局确认水位取所有 owner 的**最小值**：只有每个 owner 都推进到该值才能对外声明
        // “已确认到此处”，绝不用某个 owner 的最大值冒充全局确认。
        let snapshot = self.store.product().thread_persistence().snapshot();
        let mut unresolved_thread_ids = Vec::new();
        let mut history_admitted_min: Option<u64> = None;
        let mut history_durable_min: Option<u64> = None;
        let mut fault_generation: Option<u64> = None;
        for thread in &snapshot.threads {
            if thread.pending_operations > 0
                || thread.in_flight_bytes > 0
                || thread.last_error.is_some()
                || thread.fault.is_some()
            {
                unresolved_thread_ids.push(thread.thread_id.clone());
            }
            if let Some(admitted) = thread.history_admitted_sequence {
                history_admitted_min =
                    Some(history_admitted_min.map_or(admitted, |prev| prev.min(admitted)));
            }
            if let Some(durable) = thread.history_durable_sequence {
                history_durable_min =
                    Some(history_durable_min.map_or(durable, |prev| prev.min(durable)));
            }
            if thread.fault.is_some() {
                fault_generation = Some(fault_generation.map_or(thread.fault_generation, |prev| {
                    prev.max(thread.fault_generation)
                }));
            }
        }

        Ok(PersistenceFacts {
            pending: writer_pending
                + usize::try_from(snapshot.pending_commits).unwrap_or(usize::MAX),
            save_watermark,
            owner_id,
            unresolved_thread_ids,
            history_admitted_min,
            history_durable_min,
            fault_generation,
        })
    }

    /// 在阶段 join 之前，向所有独立 owner 广播取消 / abort。
    ///
    /// 纯观察 scope 协作取消；其余后台任务保留原取消方式。此步不做任何可能无界阻塞的
    /// 服务 join，保证所有独立资源先收到取消。
    pub(in crate::studio::runtime::lifecycle) async fn broadcast_cancel(&self) {
        self.workspaces.remote_mounts.close();
        self.lifecycle.observations.request_close();
        self.thread_observations.close_deliveries();
        self.accounts.account_usage.request_close();
        // A member's terminal save can be blocked by SQLite while Dart is joining its readers.
        // Start the original MCP owner's retained stop now; the Session close still joins the
        // same completion and only then removes its scope. No writer/transport is released here.
        self.session_commands
            .thread_factory
            .request_member_mcp_shutdown();
        use crate::studio::runtime::background_task;
        background_task::signal(&self.lifecycle.recovery_task).await;
        self.title_tasks.signal_cancel().await;
        self.accounts.signal_cancel();
        // 全局关停还必须取消独立后台工具，不能只中断当前 Turn，或等保存/观察者 join 后才发信号。
        // 这里只发信号，不 join、也不 close——真正的收束仍由后续唯一 `agentFramework` 阶段完成，
        // 因此不会重复 close，也绝不提前释放 writer 或实例锁。先前已封闭准入，取消只是加速在途
        // 执行的退出，满足「先封闭准入并广播取消（含 Turn）再 join」。
        for (_, handle) in self.session_commands.domain.table().observed_threads() {
            handle.request_shutdown();
        }
    }

    pub(super) async fn run_shutdown_stages(
        &self,
        budget: ShutdownBudget,
        pending_before: Option<usize>,
    ) -> StageReport {
        let progress = self.lifecycle.shutdown_progress.clone();

        // 取消已在 `execute_shutdown` 中先于任何 join 广播完毕。这里的进度事件只表达"以下独立
        // 阶段都已并发在途"，不是串行契约：全部独立阶段在同一时刻发起、共享同一首次绝对期限的
        // 剩余预算，任何一个阶段的等待都不会消耗其他阶段尚未开始的预算。
        progress.emit(crate::StudioShutdownProgress::StoppingSubscriptions(
            Default::default(),
        ));
        progress.emit(crate::StudioShutdownProgress::CancellingTurns(
            Default::default(),
        ));
        progress.emit(crate::StudioShutdownProgress::StoppingAgents(
            Default::default(),
        ));
        progress.emit(crate::StudioShutdownProgress::StoppingMcp(
            Default::default(),
        ));
        progress.emit(crate::StudioShutdownProgress::StoppingLsp(
            Default::default(),
        ));

        let lifecycle = run_stage_owned(
            self.clone(),
            budget.clone(),
            stage_order::LIFECYCLE,
            "threadLifecycle",
            None,
            |runtime| async move { runtime.finish_thread_lifecycle().await },
        )
        .map(|mut outcome| {
            if let StageStatus::ServiceFailure(failure) = &outcome.status
                && let super::stages::ServiceStopFailure::Failed(error) = failure.as_ref()
                && error
                    .downcast_ref::<std::sync::Arc<tokio::task::JoinError>>()
                    .is_some()
            {
                outcome.status = StageStatus::ReleasedWithIssue(std::sync::Arc::new(
                    error
                        .downcast_ref::<std::sync::Arc<tokio::task::JoinError>>()
                        .expect("classified join failure")
                        .clone()
                        .into(),
                ));
            }
            outcome
        })
        .shared();

        let session = async {
            let lifecycle = lifecycle.clone().await;
            if let Some(blocked) =
                StageOutcome::blocked(stage_order::AGENT_FRAMEWORK, "agentFramework", &[lifecycle])
            {
                return Err(blocked);
            }
            if budget.expired() {
                return Err(StageOutcome::not_started(
                    stage_order::AGENT_FRAMEWORK,
                    "agentFramework",
                ));
            }
            let since = Instant::now();
            budget
                .wait(None, self.settle_session_execution())
                .await
                .map(Arc::new)
                .ok_or_else(|| StageOutcome {
                    order: stage_order::AGENT_FRAMEWORK,
                    stage: "agentFramework",
                    status: StageStatus::TimedOut,
                    elapsed: since.elapsed(),
                })
        }
        .shared();

        let observation = run_observer_stage(
            self.lifecycle.observations.clone(),
            budget.clone(),
            stage_order::LSP_STATE,
        )
        .shared();
        let lsp = async {
            let (session, observation) = futures::join!(session.clone(), observation.clone());
            if let Some(blocked) =
                StageOutcome::blocked(stage_order::LSP_STOP, "lspStop", &[observation]).or_else(
                    || session_blocked(stage_order::LSP_STOP, "lspStop", &session, |c| c.lsp),
                )
            {
                return blocked;
            }
            if budget.expired() {
                return StageOutcome::not_started(stage_order::LSP_STOP, "lspStop");
            }
            let job = self.start_lsp_stop().await;
            join_service_outcome(budget.clone(), stage_order::LSP_STOP, "lspStop", job, None).await
        }
        .shared();

        let tool_refresh = run_stage_owned(
            self.clone(),
            budget.clone(),
            stage_order::TOOL_REFRESH,
            "toolRefresh",
            None,
            |runtime| async move { runtime.stop_tool_refresh().await },
        )
        .shared();
        let acp_auth = run_stage_owned(
            self.clone(),
            budget.clone(),
            stage_order::ACP_AUTH,
            "acpAuth",
            None,
            |runtime| async move { runtime.accounts.acp_accounts.cancel_and_join().await },
        )
        .shared();

        let acp_detection = run_stage_owned(
            self.clone(),
            budget.clone(),
            stage_order::ACP_LOCAL_DETECTION,
            "acpLocalDetection",
            None,
            |runtime| async move { runtime.accounts.acp_detection.close().await },
        )
        .shared();

        let ssh = async {
            let (session, lsp, tools) =
                futures::join!(session.clone(), lsp.clone(), tool_refresh.clone(),);
            if let Some(blocked) = StageOutcome::blocked(stage_order::SSH, "ssh", &[lsp, tools])
                .or_else(|| session_blocked(stage_order::SSH, "ssh", &session, |c| c.ssh))
            {
                return blocked;
            }
            if budget.expired() {
                return StageOutcome::not_started(stage_order::SSH, "ssh");
            }
            self.workspaces.remote_mounts.close();
            if budget
                .wait(
                    Some(std::time::Duration::from_secs(2)),
                    self.workspaces.remote_mounts.drained(),
                )
                .await
                .is_none()
            {
                tracing::warn!("Desktop mount cleanup still pending");
            }
            let job = self.start_ssh_stop().await;
            join_service_outcome(budget.clone(), stage_order::SSH, "ssh", job, None).await
        };

        let executor = async {
            // Both ACP hosts borrow this exact local Executor at Runtime construction.
            // SSH has no dependency on these local peers.
            let (session, lsp, auth, detection, tools) = futures::join!(
                session.clone(),
                lsp.clone(),
                acp_auth.clone(),
                acp_detection.clone(),
                tool_refresh.clone()
            );
            if let Some(blocked) = StageOutcome::blocked(
                stage_order::EXECUTOR,
                "executor",
                &[lsp, auth, detection, tools],
            )
            .or_else(|| session_blocked(stage_order::EXECUTOR, "executor", &session, |c| c.lsp))
            {
                return blocked;
            }
            if budget.expired() {
                return StageOutcome::not_started(stage_order::EXECUTOR, "executor");
            }
            let job = ensure_service_stop(&self.lifecycle.service_stops.executor, {
                let executor = self.session_commands.thread_factory.local_executor();
                move || {
                    ServiceStopJob::spawn(async move {
                        executor.close().await.map_err(anyhow::Error::from)
                    })
                }
            })
            .await;
            join_service_outcome(budget.clone(), stage_order::EXECUTOR, "executor", job, None).await
        };

        let lsp_stopped = async {
            let stop = lsp.clone().await;
            if let Some(blocked) =
                StageOutcome::blocked(stage_order::LSP_STOPPED, "lspStopped", &[stop])
            {
                return blocked;
            }
            run_stage_owned(
                self.clone(),
                budget.clone(),
                stage_order::LSP_STOPPED,
                "lspStopped",
                None,
                |runtime| async move { runtime.tools.lsp_state.stopped().await },
            )
            .await
        };

        let titles = run_stage_owned(
            self.clone(),
            budget.clone(),
            stage_order::TITLE,
            "title",
            None,
            |runtime| async move {
                runtime.title_tasks.cancel_and_wait().await;
                Ok(())
            },
        )
        .shared();
        let recovery = run_stage_owned(
            self.clone(),
            budget.clone(),
            stage_order::RECOVERY,
            "recovery",
            None,
            |runtime| async move { runtime.stop_recovery_scan().await },
        )
        .shared();

        let mut independent: FuturesUnordered<StageBranch> = FuturesUnordered::new();
        independent.push(self.stage_branch(
            budget.clone(),
            stage_order::ACCOUNT_USAGE,
            "accountUsage",
            None,
            |runtime| async move { runtime.accounts.account_usage.close().await },
        ));
        independent.push(self.stage_branch(
            budget.clone(),
            stage_order::MODEL_CATALOG,
            "modelCatalog",
            None,
            |runtime| async move { runtime.catalog.models.stop().await },
        ));
        independent.push(self.stage_branch(
            budget.clone(),
            stage_order::CHATGPT_AUTH,
            "chatgptAuth",
            None,
            |runtime| async move { runtime.accounts.chatgpt_auth.close().await },
        ));
        independent.push(self.stage_branch(
            budget.clone(),
            stage_order::ACP_INSTALL,
            "acpInstall",
            None,
            |runtime| async move { runtime.accounts.acp_install.cancel_and_join().await },
        ));
        #[cfg(feature = "bot")]
        independent.push(self.stage_branch(
            budget.clone(),
            stage_order::BOTS,
            "bots",
            None,
            |runtime| async move {
                runtime
                    .bots
                    .shutdown()
                    .await
                    .map_err(|error| error.studio_error().into())
            },
        ));

        if let Some(pending) = pending_before {
            progress.emit(crate::StudioShutdownProgress::FlushingPersistence(
                crate::FlushingPersistenceProgress::new(pending as u64),
            ));
        }
        let directory_prefix = run_stage_owned(
            self.clone(),
            budget.clone(),
            stage_order::DIRECTORY_PREFIX,
            "directoryPrefix",
            None,
            |runtime| async move { runtime.flush_directory_prefix().await },
        );
        let history_prefix = self.stage_branch(
            budget.clone(),
            stage_order::HISTORY_PREFIX,
            "historyPrefix",
            None,
            |runtime| async move { runtime.flush_history_prefix().await },
        );
        let current_prefix = self.stage_branch(
            budget.clone(),
            stage_order::CURRENT_PREFIX,
            "currentPrefix",
            None,
            |runtime| async move { runtime.flush_current_prefix().await },
        );
        independent.push(history_prefix);
        independent.push(current_prefix);
        let calls_prefix = run_stage_owned(
            self.clone(),
            budget.clone(),
            stage_order::CALLS_PREFIX,
            "callsPrefix",
            None,
            |runtime| async move {
                let calls = runtime.statistics.calls();
                let target = calls.freeze_write_target();
                calls.flush_write_target(&target).await?;
                Ok(())
            },
        );
        let write_chain = async {
            let session = session.clone().await;
            let delivery = match session_blocked(
                stage_order::THREAD_DELIVERY,
                "threadDelivery",
                &session,
                |c| c.product_database,
            ) {
                Some(blocked) => blocked,
                None => {
                    run_stage_owned(
                        self.clone(),
                        budget.clone(),
                        stage_order::THREAD_DELIVERY,
                        "threadDelivery",
                        None,
                        |runtime| async move { runtime.finish_thread_delivery().await },
                    )
                    .await
                }
            };
            let (titles, recovery) = futures::join!(titles.clone(), recovery.clone());
            let persistence = match StageOutcome::blocked(
                stage_order::PERSISTENCE,
                "persistence",
                &[delivery.clone(), titles, recovery],
            ) {
                Some(blocked) => blocked,
                None => {
                    run_stage_owned(
                        self.clone(),
                        budget.clone(),
                        stage_order::PERSISTENCE,
                        "persistence",
                        None,
                        |runtime| async move { runtime.flush_persistence().await },
                    )
                    .await
                }
            };
            (
                delivery,
                persistence,
                self.observe_pending(budget.clone()).await,
            )
        };

        let calls = async {
            let session = session.clone().await;
            let writer =
                match session_blocked(stage_order::CALLS_WRITER, "callsWriter", &session, |c| {
                    c.calls_database
                }) {
                    Some(blocked) => blocked,
                    None => {
                        run_stage_owned(
                            self.clone(),
                            budget.clone(),
                            stage_order::CALLS_WRITER,
                            "callsWriter",
                            None,
                            |runtime| async move {
                                let calls = runtime.statistics.calls();
                                let settled = calls.seal_writer();
                                calls.join_writer().await?;
                                calls.flush_write_target(&settled).await?;
                                Ok(())
                            },
                        )
                        .await
                    }
                };
            let writer = match &writer.status {
                StageStatus::ServiceFailure(failure)
                    if matches!(failure.as_ref(), super::stages::ServiceStopFailure::Failed(error)
                        if error.downcast_ref::<pl_studio_statistics::ledger::calls::CallsWriteError>().is_some()) =>
                {
                    StageOutcome {
                        status: StageStatus::ReleasedWithIssue(Arc::new(anyhow::Error::new(
                            failure.clone(),
                        ))),
                        ..writer
                    }
                }
                _ => writer,
            };
            let projection = match StageOutcome::blocked(
                stage_order::STATISTICS_PROJECTION,
                "statisticsProjection",
                std::slice::from_ref(&writer),
            ) {
                Some(blocked) => blocked,
                None => {
                    run_stage_owned(
                        self.clone(),
                        budget.clone(),
                        stage_order::STATISTICS_PROJECTION,
                        "statisticsProjection",
                        None,
                        |runtime| async move { runtime.statistics.close_projections().await },
                    )
                    .await
                }
            };
            let released = writer.is_released() && projection.is_released();
            (writer, projection, released)
        };

        let capture = async {
            let exporter = self.lifecycle.run_export.as_ref()?;
            let session = session.clone().await;
            let run_id = exporter.run_id();
            let ledger = self.statistics.calls();
            let target = ledger.freeze_run_write_target(run_id);
            let calls_target_is_final = session.as_ref().is_ok_and(|report| {
                report.membership == RegistrationBoundary::Frozen
                    && report
                        .members
                        .iter()
                        .filter(|member| exporter.is_member(&member.thread_id))
                        .all(|member| {
                            member.execution_stopped
                                && member.delivery_stopped
                                && member.consumers.calls_database == crate::ReleaseState::Released
                        })
            });
            let settled_calls = budget
                .wait(None, ledger.flush_write_target(&target))
                .await
                .and_then(Result::ok);
            let settlement = run_settlement(exporter.as_ref(), &session);
            Some(
                exporter
                    .finalize_run(
                        settlement,
                        Arc::new(statistics::CallsRunLedgerSource {
                            calls: ledger.clone(),
                            settled_target: settled_calls.filter(|_| calls_target_is_final),
                        }),
                        budget.deadline(),
                    )
                    .await,
            )
        };

        let (common, remote, write, prefix, calls_prefix, calls, export, mut outcomes) = futures::join!(
            async {
                futures::join!(
                    lifecycle.clone(),
                    session.clone(),
                    titles.clone(),
                    recovery.clone(),
                    observation.clone()
                )
            },
            async {
                futures::join!(
                    tool_refresh.clone(),
                    acp_auth.clone(),
                    acp_detection.clone(),
                    lsp.clone(),
                    lsp_stopped,
                    ssh,
                    executor
                )
            },
            write_chain,
            directory_prefix,
            calls_prefix,
            calls,
            capture,
            drain_stage_branches(&mut independent),
        );
        let (lifecycle, session, titles, recovery, observation) = common;
        let (tools, auth, detection, lsp, lsp_stopped, ssh, executor) = remote;
        let (delivery, flush, pending_after) = write;
        let (calls_writer, calls_projection, calls_released) = calls;
        let agent_ok = session
            .as_ref()
            .is_ok_and(|report| report.production_stopped);
        let flush_ok = flush.is_done();
        let export_released = export
            .as_ref()
            .is_none_or(crate::ResourceCloseReport::is_released);
        let mut domains = match session {
            Ok(report) => report.resources.clone(),
            Err(stage) => {
                outcomes.push(stage);
                Vec::new()
            }
        };
        domains.extend(export);
        outcomes.extend([
            lifecycle,
            titles,
            recovery,
            observation,
            tools,
            auth,
            detection,
            lsp,
            lsp_stopped,
            ssh,
            executor,
            delivery,
            flush,
            prefix,
            calls_prefix,
            calls_writer,
            calls_projection,
        ]);
        outcomes.sort_by_key(|outcome| outcome.order);

        let persistence = match (agent_ok, flush_ok, pending_after) {
            (true, true, Some(0)) => {
                progress.emit(crate::StudioShutdownProgress::FlushingPersistence(
                    crate::FlushingPersistenceProgress::new(0),
                ));
                StudioPendingPersistence::Drained
            }
            (_, _, Some(count)) if count > 0 => StudioPendingPersistence::Pending {
                count: count as u64,
            },
            _ => StudioPendingPersistence::Unknown,
        };

        StageReport {
            outcomes,
            writer_reclaimed: flush_ok && export_released,
            calls_reclaimed: calls_released && export_released,
            domains,
            persistence,
        }
    }

    pub(in crate::studio::runtime::lifecycle) async fn start_lsp_stop(&self) -> ServiceStopJob {
        let lsp = self.tools.lsp.clone();
        ensure_service_stop(&self.lifecycle.service_stops.lsp, || {
            ServiceStopJob::spawn(async move { lsp.shutdown().await.map_err(anyhow::Error::from) })
        })
        .await
    }

    pub(in crate::studio::runtime::lifecycle) async fn start_ssh_stop(&self) -> ServiceStopJob {
        let ssh = self.workspaces.ssh_manager.clone();
        ensure_service_stop(&self.lifecycle.service_stops.ssh, || {
            ServiceStopJob::spawn(async move { ssh.shutdown().await.map_err(anyhow::Error::from) })
        })
        .await
    }

    async fn observe_pending(&self, budget: ShutdownBudget) -> Option<usize> {
        let wait = budget.observe_wait(FACTS_LIMIT).unwrap_or(Duration::ZERO);
        tokio::time::timeout(wait, self.pending_persistence_commits())
            .await
            .ok()
    }

    async fn finalize_shutdown(&self, collector: &mut ShutdownCollector) {
        // A historical error is not evidence that a reader or writer still
        // owns a database. The retained writer slot and the terminal write
        // stage give the product database its own release condition.
        let writer_retained = self
            .lifecycle
            .persistence
            .try_lock()
            .map(|slot| slot.is_some())
            .unwrap_or(true);
        let drained = matches!(collector.persistence, StudioPendingPersistence::Drained);
        let can_close = collector.writer_reclaimed
            && !writer_retained
            && collector.external_store_users.is_empty();
        let calls_can_close =
            collector.calls_reclaimed && collector.external_store_users.is_empty();
        if !collector.budget.expired() && (can_close || calls_can_close) {
            self.lifecycle
                .shutdown_progress
                .emit(crate::StudioShutdownProgress::ClosingStores);
        }
        let product = async {
            if !can_close {
                return StageOutcome::blocked_resources(
                    stage_order::STORE,
                    "productDatabase",
                    database_blockers(collector, "persistence"),
                );
            }
            Some(
                run_stage_owned(
                    self.clone(),
                    collector.budget.clone(),
                    stage_order::STORE,
                    "productDatabase",
                    None,
                    |runtime| async move { runtime.store.product().close().await },
                )
                .await,
            )
        };
        let calls = async {
            if !calls_can_close {
                return StageOutcome::blocked_resources(
                    stage_order::CALLS_STORE,
                    "callsDatabase",
                    database_blockers(collector, "callsWriter"),
                );
            }
            Some(
                run_stage_owned(
                    self.clone(),
                    collector.budget.clone(),
                    stage_order::CALLS_STORE,
                    "callsDatabase",
                    None,
                    |runtime| async move { runtime.statistics.calls().close_databases().await },
                )
                .await,
            )
        };
        let (product, calls) = futures::join!(product, calls);
        collector.store_closed = product.as_ref().is_some_and(StageOutcome::is_released)
            && calls.as_ref().is_some_and(StageOutcome::is_released);
        if let Some(result) = product {
            collector.record_stage(result);
        }
        if let Some(result) = calls {
            collector.record_stage(result);
        }

        // Close the single shared bus only after retiring execution owners, closing observations,
        // and completing store shutdown; individual owners never close it.
        self.lifecycle.bus.close();

        // External consumers enter as structured reports. The current
        // upstream issue-only input is conservative: unknown release retains
        // the instance without blocking independent resource close.
        let can_release_instance = drained
            && collector.store_closed
            && !collector.external_release_unconfirmed
            && collector
                .resources
                .iter()
                .filter(|report| {
                    matches!(
                        report.operation,
                        crate::ShutdownOperation::Close | crate::ShutdownOperation::Finalize
                    )
                })
                .all(crate::ResourceCloseReport::is_released);
        if can_release_instance {
            if let Err(error) =
                self.lifecycle
                    .runtime_state
                    .apply(StudioRuntimeCommand::FinishShutdown {
                        expected_revision: self.lifecycle.runtime_state.snapshot().revision,
                        at: unix_seconds(),
                    })
            {
                // FinishShutdown 失败不可吞：退回 Degraded，不发布 Stopped、不释放锁。
                let stage_elapsed_ms = collector.elapsed_ms();
                collector.record_error("finishShutdown", stage_elapsed_ms, &error.into());
            } else {
                self.lifecycle.instance_lock.release();
                self.lifecycle
                    .shutdown_progress
                    .emit(crate::StudioShutdownProgress::Stopped(Default::default()));
                return;
            }
        }

        // Retained or unknown ownership prevents another instance epoch.
        let message = collector
            .issues
            .first()
            .map(|issue| format!("{}: {}", issue.stage, issue.code))
            .unwrap_or_else(|| "shutdown did not reach a clean state".to_string());
        if let Err(error) = self
            .lifecycle
            .runtime_state
            .apply(StudioRuntimeCommand::FailShutdown {
                expected_revision: self.lifecycle.runtime_state.snapshot().revision,
                at: unix_seconds(),
                error: crate::StateError {
                    code: "studioShutdownDegraded".to_string(),
                    message,
                    retryable: true,
                },
            })
        {
            let stage_elapsed_ms = collector.elapsed_ms();
            collector.record_error("failShutdown", stage_elapsed_ms, &error.into());
        }
    }

    /// 构造一个阶段的并发分支。
    ///
    /// 分支只返回 `StageOutcome`，不触碰 `ShutdownCollector`，因此多个阶段可以真正并发发起与
    /// 并发等待，而不会被共享聚合器串行化；其结果由 `run_shutdown_stages` 统一按稳定权重聚合。
    /// `limit = None` 表示该阶段在严格路径下必须真实收束（不制造本地墙钟超时）。
    fn stage_branch<Fut>(
        &self,
        budget: ShutdownBudget,
        order: usize,
        stage: &'static str,
        limit: Option<Duration>,
        // 同 `run_stage_owned`：factory 跨 await 持有，需 `Send` 才能让返回的 `BoxFuture` 满足其
        // 跨线程 `Send` 不变量；不做 `unsafe`/`allow`/本地 boxed 规避。
        make: impl FnOnce(StudioRuntime) -> Fut + Send + 'static,
    ) -> StageBranch
    where
        Fut: Future<Output = Result<()>> + Send + 'static,
    {
        run_stage_owned(self.clone(), budget, order, stage, limit, make)
            .map(|outcome| vec![outcome])
            .boxed()
    }
}

fn session_blocked(
    order: usize,
    stage: &'static str,
    session: &Result<Arc<SessionShutdownReport>, StageOutcome>,
    release: impl Fn(SessionConsumers) -> crate::ReleaseState,
) -> Option<StageOutcome> {
    let blockers = match session {
        Err(outcome) => vec![outcome.resource()],
        Ok(report) if release(report.consumers) == crate::ReleaseState::Released => Vec::new(),
        Ok(report) => {
            let mut ids: Vec<_> = report
                .members
                .iter()
                .filter(|member| release(member.consumers) != crate::ReleaseState::Released)
                .map(|member| member.close.resource.clone())
                .collect();
            ids.extend(
                report
                    .resources
                    .iter()
                    .filter(|entry| {
                        entry.resource.domain == crate::ShutdownResourceDomain::Session
                            && !entry.is_released()
                    })
                    .map(|entry| entry.resource.clone()),
            );
            ids
        }
    };
    StageOutcome::blocked_resources(order, stage, blockers)
}

fn run_settlement(
    exporter: &dyn pl_studio_protocol::run_capture::RunCapture,
    session: &Result<Arc<SessionShutdownReport>, StageOutcome>,
) -> RunSettlement {
    let Ok(session) = session else {
        return RunSettlement {
            run_id: exporter.run_id().to_owned(),
            membership: RunMembership::Unconfirmed,
            unsettled_members: Vec::new(),
        };
    };
    let membership = match session.membership {
        RegistrationBoundary::Frozen => RunMembership::Frozen,
        RegistrationBoundary::Unconfirmed => RunMembership::Unconfirmed,
    };
    let unsettled_members = session
        .members
        .iter()
        .filter(|member| exporter.is_member(&member.thread_id))
        .filter_map(|member| {
            let mut obligations = Vec::new();
            if !member.delivery_stopped {
                obligations.push(MissingObligation::ReliableDelivery);
            }
            if !member.obligations.final_cut && !member.execution_stopped {
                obligations.push(MissingObligation::FinalCut);
            }
            // The original reliable delivery owner issued the cut and save
            // acknowledgements. Never infer them from runtime pending totals.
            if member.obligations.final_cut {
                if member.obligations.current != WriteConfirmation::Confirmed {
                    obligations.push(MissingObligation::Current);
                }
                if member.obligations.history != WriteConfirmation::Confirmed {
                    obligations.push(MissingObligation::History);
                }
                if member.obligations.directory != WriteConfirmation::Confirmed {
                    obligations.push(MissingObligation::Directory);
                }
            }
            (!obligations.is_empty()).then(|| UnsettledRunMember {
                thread_id: member.thread_id.clone(),
                obligations,
            })
        })
        .collect();
    RunSettlement {
        run_id: exporter.run_id().to_owned(),
        membership,
        unsettled_members,
    }
}

fn database_blockers(
    collector: &ShutdownCollector,
    writer: &str,
) -> Vec<crate::ShutdownResourceId> {
    let mut blockers = collector.external_store_users.clone();
    blockers.extend(
        collector
            .resources
            .iter()
            .filter(|report| {
                let resource = &report.resource;
                (resource.owner_id == writer
                    || resource.domain == crate::ShutdownResourceDomain::RunExport
                    || (writer == "callsWriter" && resource.owner_id == "statisticsProjection"))
                    && !report.is_released()
            })
            .map(|report| report.resource.clone()),
    );
    blockers
}

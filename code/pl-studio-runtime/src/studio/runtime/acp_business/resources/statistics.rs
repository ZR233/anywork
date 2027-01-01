//! ACP 协议事实 → 统计输入：一个执行实例一个 [`AcpStatistics`]。
//!
//! 适配器持有绑定到该实例的 [`StatisticsSink`]、冻结的 record/账号身份、对端会话身份与
//! AGY 测量请求队列的发送端。SDK hook 在协议驱动任务或 SDK 回调任务上调用
//! [`AcpStatistics::observe`]，这里只做字段搬运与同步受理（`try_submit` / `try_send`）：
//! 从不等待、不读日志、不查 SQL；受理失败只标记健康缺口，绝不中断 prompt。
//!
//! | SDK 事实                          | 统计输入                                                                |
//! |-----------------------------------|-------------------------------------------------------------------------|
//! | `PromptStarted`                   | 记录本轮边界，报告已知的上下文占用 |
//! | `UsageUpdate { run, usage }`      | `Live`：只带上下文 used/size，不带 token——它是当前占用，不是累计用量        |
//! | `UsageUpdate { cost }`            | `AcpCost`：对端累计快照；接管会话的首个报告是 baseline 候选                 |
//! | `PromptCompleted`                 | 结束本轮测量窗口，提交唯一的 `Terminal`               |
//! | `SessionClosed`                   | 该 prompt 唯一的 `Terminal`；`cancel_requested` → Cancelled，否则 Unknown  |
//!
//! `usage.used/size` 永远不会进入 token 计数；对端 `cost` 是会话级累计快照，只经
//! `AcpCost` 进入归属计算，从不写进单条终态。
//!
//! 同一轮的开始和占用通知可能乱序。锁内登记轮次并预留序号，锁外提交。已结束的轮次不能重新打开。

use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, OnceLock};
use std::time::{SystemTime, UNIX_EPOCH};

use std::collections::VecDeque;
use std::sync::Mutex;

#[cfg(test)]
use pl_acp::session::StatisticsObservation;
use pl_acp::session::{
    AcpAdmissionError, AcpStatisticsPort, CostSnapshot, PromptCompleted, PromptOutcome,
    PromptStarted, PromptTextFingerprints, RunId, SessionClosed, SuccessfulPromptWindow,
    UsageObservation, UsageSnapshot,
};
use pl_protocol::FirstOutputSource;
use pl_studio_statistics::{
    AcpCostClassification, AcpCostCoverageScope, AcpCostObservation, AcpGeneration,
    AcpPromptCostScope, AcpRemoteSession, ContextObservation, CostEvidence, Currency, Evidence,
    LiveObservation, ObservationUnit, Outcome, ReportedCostKind, RunCorrelation, Source,
    StatisticsAdmissionError, StatisticsFact, StatisticsGapKind, StatisticsInput, StatisticsPhase,
    TerminalObservation, TimingObservation, UsageCosts, UsageCounters, UsageReportStatus,
    acp_generation_record_id,
};
use tokio::sync::Notify;

use crate::studio::runtime::state_cell::StateCell;
use tokio_util::sync::CancellationToken;

use super::super::agy_telemetry::GenerationUsage;
use crate::AgentThreadIdentity;
use crate::studio::runtime::statistics::{StatisticsService, StatisticsSink};
use pl_studio_statistics::ledger::calls::AcpCostSessionOrigin;

/// 本实例已派发 prompt 的冻结边界；生成明细按它们归属，不保留正文。
#[derive(Debug, Clone)]
pub(super) struct PromptWindow {
    pub(super) run: RunId,
    pub(super) record_id: String,
    pub(super) started_at: SystemTime,
    /// `None` 表示该 prompt 仍在进行。
    pub(super) finished_at: Option<SystemTime>,
    pub(super) text: Option<PromptTextFingerprints>,
    pub(super) model: Option<String>,
    pub(super) effort: Option<String>,
}

/// 每个执行实例保留的 prompt 边界数；与统计租约保留的候选终态数同量级。
const WINDOW_LIMIT: usize = 32;

/// 绑定到一次 ACP 执行实例的统计适配器；由 [`super::AcpResources`] 持有，随实例关闭。
pub(super) struct AcpStatistics {
    sink: StatisticsSink,
    /// `acp:{generation}:{sequence}` 的前缀；generation 全局唯一且实例内稳定。
    generation: String,
    account_id: String,
    account_name: String,
    billing_policy: crate::BillingPolicy,
    /// 远端会话是否为本次新建；决定首个费用报告是否成为 baseline 候选。
    session_origin: AcpCostSessionOrigin,
    /// `session/opened` 之后的远端会话 id；费用归属按它分组，未知前不提交费用。
    remote_session: OnceLock<String>,
    /// 本实例内单调的来源序号，供 Live 差分与费用报告排序。
    sequence: AtomicU64,
    /// 当前轮次与可能先于开始通知到达的占用。
    live: StateCell<LiveBaseline>,
    /// 本实例已派发 prompt 的冻结边界（有界）；生成明细按它们归属。
    windows: Mutex<VecDeque<PromptWindow>>,
    /// 观察事件与终态唤醒测量 worker；空闲时不扫描。
    activity: Arc<Notify>,
    /// 已出终态的 prompt 数；worker 用它识别需要补读的终态。
    settled: AtomicU64,
    /// 执行实例的取消令牌：关闭开始后不再准入新的生成明细。
    cancellation: CancellationToken,
}

impl AcpStatistics {
    pub(super) fn bind(
        service: &StatisticsService,
        identity: &AgentThreadIdentity,
        definition: &crate::config::AcpServiceDefinition,
        generation: &str,
        session_origin: AcpCostSessionOrigin,
        cancellation: CancellationToken,
    ) -> Arc<Self> {
        let sink = service.bind(pl_studio_statistics::AgentExecutionKey {
            agent: pl_studio_statistics::AgentKey {
                session_id: identity.session_id.clone(),
                agent_id: identity.agent_id.clone(),
            },
            thread_id: identity.thread_id.clone(),
            instance_id: generation.to_owned(),
        });
        Arc::new(Self {
            sink,
            generation: generation.to_owned(),
            account_id: definition.id.clone(),
            account_name: definition.display_name.clone(),
            billing_policy: definition.billing_policy.clone().unwrap_or_default(),
            session_origin,
            remote_session: OnceLock::new(),
            sequence: AtomicU64::new(0),
            live: StateCell::new(LiveBaseline::default()),
            windows: Mutex::new(VecDeque::new()),
            activity: Arc::new(Notify::new()),
            settled: AtomicU64::new(0),
            cancellation,
        })
    }
}

impl std::fmt::Debug for AcpStatistics {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("AcpStatistics")
            .field("generation", &self.generation)
            .field("account_id", &self.account_id)
            .field("remote_session", &self.remote_session.get())
            .field("settled", &self.settled.load(Ordering::Relaxed))
            .finish()
    }
}

impl AcpStatisticsPort for AcpStatistics {
    fn prompt_started(&self, event: PromptStarted) {
        self.started(&event);
    }

    fn usage_update(&self, event: UsageObservation) {
        self.usage_update(&event);
    }

    fn prompt_completed(&self, event: Box<PromptCompleted>) -> Result<(), AcpAdmissionError> {
        self.completed(&event)
    }

    fn session_closed(&self, event: SessionClosed) -> Result<(), AcpAdmissionError> {
        self.closed(&event)
    }
}

impl AcpStatistics {
    /// 交给 SDK 的窄类型化统计端口；无任意同步回调闭包。
    pub(super) fn port(self: &Arc<Self>) -> Arc<dyn AcpStatisticsPort> {
        Arc::clone(self) as Arc<dyn AcpStatisticsPort>
    }

    /// 远端会话已建立：之后的费用报告按它归属。
    pub(super) fn retain_remote_session(&self, remote_session_id: &str) {
        let _ = self.remote_session.set(remote_session_id.to_owned());
    }

    /// 执行实例的生产者已经结算：结束它的 live 基线并封闭准入。
    pub(super) fn end_execution(&self) {
        // 重复 close 与已撤销的租约只会得到 Closed；那不是新事实的丢失，不标缺口。
        if let Err(error) = self.sink.try_submit(StatisticsInput::ExecutionEnded)
            && error != StatisticsAdmissionError::Closed
        {
            tracing::warn!(%error, generation = %self.generation, "ACP execution end rejected");
            self.sink.mark_gap(gap_kind(error));
        }
    }

    #[cfg(test)]
    fn observe(&self, observation: StatisticsObservation) {
        match observation {
            StatisticsObservation::PromptStarted(started) => self.started(&started),
            StatisticsObservation::UsageUpdate(update) => self.usage_update(&update),
            StatisticsObservation::PromptCompleted(completed) => {
                let _ = self.completed(&completed);
            }
            StatisticsObservation::SessionClosed(closed) => {
                let _ = self.closed(&closed);
            }
        }
    }

    fn started(&self, started: &PromptStarted) {
        let (sequence, context) = {
            let mut live = self.live.lock();
            if live.is_stale(started.run) || live.run == Some(started.run) {
                return;
            }
            live.run = Some(started.run);
            (self.next_sequence(), live.context_of(started.run))
        };
        self.record_window(PromptWindow {
            run: started.run,
            record_id: self.record_id(started.run),
            started_at: started.started_at,
            finished_at: None,
            text: started.text,
            model: started.model.clone(),
            effort: started.effort.clone(),
        });
        self.activity.notify_one();
        self.submit_live(sequence, started.run, context);
    }

    fn usage_update(&self, update: &UsageObservation) {
        self.activity.notify_one();
        // The protocol reports occupancy even between prompts. Keep the current
        // execution's reading in statistics, and feed the running attempt when
        // it still owns this notification. Assign sequences under the same lock
        // as prompt start/finish so stale usage cannot replace current context.
        let (context, sample) = {
            let mut live = self.live.lock();
            if update.run.is_some_and(|run| live.is_stale(run)) {
                (None, None)
            } else {
                let context = ContextObservation {
                    source_sequence: self.next_sequence(),
                    used_tokens: update.usage.used,
                    size_tokens: update.usage.size,
                    observed_at: update.usage.updated_at,
                };
                let sample = update.run.and_then(|run| {
                    live.context = Some((run, update.usage));
                    (live.run == Some(run)).then(|| (run, self.next_sequence()))
                });
                (Some(context), sample)
            }
        };
        if let Some(context) = context
            && let Err(error) = self.sink.try_submit(StatisticsInput::Context(context))
            && error != StatisticsAdmissionError::Closed
        {
            self.sink.mark_gap(gap_kind(error));
        }
        if let Some((run, sequence)) = sample {
            self.submit_live(sequence, run, Some((update.usage.used, update.usage.size)));
        }
        if let Some(cost) = &update.cost {
            self.cost(cost);
        }
    }

    fn completed(&self, done: &PromptCompleted) -> Result<(), AcpAdmissionError> {
        let response_millis = done.successful_prompt_window.map(window_millis);
        let record_id = self.record_id(done.run);
        let terminal = TerminalObservation {
            record_id: record_id.clone(),
            unit: ObservationUnit::AcpPrompt,
            source: Source::AcpProtocol,
            outcome: match done.outcome {
                PromptOutcome::Succeeded => Outcome::Succeeded,
                PromptOutcome::Failed => Outcome::Failed,
                PromptOutcome::Cancelled => Outcome::Cancelled,
            },
            completed_at: unix_seconds(done.completed_at),
            purpose: None,
            account_id: Some(self.account_id.clone()),
            account_name: Some(self.account_name.clone()),
            configured_model: done.model.clone(),
            sent_model: None,
            reported_model: None,
            effort: done.effort.clone(),
            requested_service_tier: None,
            correlation: self.correlation(done.run),
            call_count: None,
            usage: UsageCounters::default(),
            timing: TimingObservation {
                response_millis,
                first_output_source: FirstOutputSource::Unobserved,
                ..TimingObservation::default()
            },
            usage_status: UsageReportStatus::Missing,
            evidence: Evidence::Unknown,
            costs: self.terminal_costs(),
            acp_cost_scope: self.remote_scope(),
            field_issues: Vec::new(),
        };
        self.forget_run(done.run);
        self.record_window(PromptWindow {
            run: done.run,
            record_id: record_id.clone(),
            started_at: done.started_at,
            finished_at: Some(done.completed_at),
            text: done.text,
            model: done.model.clone(),
            effort: done.effort.clone(),
        });
        self.settled.fetch_add(1, Ordering::Relaxed);
        self.activity.notify_one();
        if let Err(error) = self
            .sink
            .try_submit_fact(StatisticsFact::AcpTerminal(Box::new(terminal)))
        {
            tracing::warn!(%error, record_id = %record_id, "ACP prompt terminal fact rejected");
            self.sink.mark_gap(gap_kind(error));
            return Err(acp_admission_error(error));
        }
        Ok(())
    }

    fn closed(&self, closed: &SessionClosed) -> Result<(), AcpAdmissionError> {
        let record_id = self.record_id(closed.run);
        let terminal = TerminalObservation {
            record_id: record_id.clone(),
            unit: ObservationUnit::AcpPrompt,
            source: Source::AcpProtocol,
            // 对端从未结算这条请求：本地发出过取消就是 Cancelled，否则无法判定，不是成功。
            outcome: if closed.cancel_requested {
                Outcome::Cancelled
            } else {
                Outcome::Unknown
            },
            completed_at: unix_seconds(closed.closed_at),
            purpose: None,
            account_id: Some(self.account_id.clone()),
            account_name: Some(self.account_name.clone()),
            configured_model: closed.model.clone(),
            sent_model: None,
            reported_model: None,
            effort: closed.effort.clone(),
            requested_service_tier: None,
            correlation: self.correlation(closed.run),
            call_count: None,
            usage: UsageCounters::default(),
            timing: TimingObservation::default(),
            usage_status: UsageReportStatus::Missing,
            evidence: Evidence::Unknown,
            costs: self.terminal_costs(),
            acp_cost_scope: self.remote_scope(),
            field_issues: Vec::new(),
        };
        self.forget_run(closed.run);
        self.record_window(PromptWindow {
            run: closed.run,
            record_id: record_id.clone(),
            started_at: closed.started_at,
            finished_at: Some(closed.closed_at),
            text: closed.text,
            model: closed.model.clone(),
            effort: closed.effort.clone(),
        });
        self.settled.fetch_add(1, Ordering::Relaxed);
        self.activity.notify_one();
        if let Err(error) = self
            .sink
            .try_submit_fact(StatisticsFact::AcpTerminal(Box::new(terminal)))
        {
            tracing::warn!(%error, record_id = %record_id, "ACP session close terminal fact rejected");
            self.sink.mark_gap(gap_kind(error));
            return Err(acp_admission_error(error));
        }
        Ok(())
    }

    fn cost(&self, cost: &CostSnapshot) {
        // 远端会话 id 未知时无法归属；对端的累计快照会随后续 usage_update 再次报告。
        let Some(remote_session_id) = self.remote_session.get() else {
            return;
        };
        let Some(amount) = pl_model::model::parse_decimal(&cost.amount.to_string()).ok() else {
            self.sink.mark_gap(StatisticsGapKind::Conflict);
            return;
        };
        let Ok(currency) = Currency::new(&cost.currency) else {
            self.sink.mark_gap(StatisticsGapKind::Conflict);
            return;
        };
        let observation = AcpCostObservation {
            session: AcpRemoteSession {
                account_id: self.account_id.clone(),
                external_session_id: remote_session_id.clone(),
            },
            currency,
            reported_amount: amount,
            kind: ReportedCostKind::Unclassified,
            classification: AcpCostClassification {
                source: "acp.usage_update.cost".into(),
                basis: None,
                evidence: CostEvidence::ProviderReported,
            },
            coverage_scope: AcpCostCoverageScope::Unspecified,
            origin: self.session_origin,
            instance_id: self.generation.clone(),
            source_sequence: self.next_sequence(),
            observed_at: cost.updated_at,
        };
        if let Err(error) = self
            .sink
            .try_submit_fact(StatisticsFact::AcpCost(observation))
        {
            tracing::warn!(%error, remote_session = %remote_session_id, "ACP cost fact rejected");
            self.sink.mark_gap(gap_kind(error));
        }
    }

    fn remote_scope(&self) -> Option<AcpPromptCostScope> {
        self.remote_session.get().map(|remote| AcpPromptCostScope {
            session: AcpRemoteSession {
                account_id: self.account_id.clone(),
                external_session_id: remote.clone(),
            },
            interval: None,
        })
    }

    fn terminal_costs(&self) -> UsageCosts {
        use pl_model::model::{
            BillingContext, CanonicalModelId, ChargeEvidence, CostAssessment, CostUnknownReason,
            UsageReport, account_usage,
        };
        let Ok(account_id) = pl_model::config::AccountId::new(&self.account_id) else {
            return UsageCosts::default();
        };
        let context = BillingContext {
            account_id,
            account_model_id: None,
            model_identity: CanonicalModelId::new("unresolved", "acp").expect("fixed sentinel"),
            started_at: 0,
            service_tier: None,
            standard_tariffs: Vec::new(),
            billing_policy: self.billing_policy.clone(),
        };
        let mut costs =
            account_usage(UsageReport::default(), &context, &ChargeEvidence::None).costs;
        costs.standard = CostAssessment::unknown(CostUnknownReason::UnknownModel);
        costs
    }

    /// 本实例已派发 prompt 的冻结边界快照。
    pub(super) fn prompt_windows(&self) -> Vec<PromptWindow> {
        let windows = self
            .windows
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        windows.iter().cloned().collect()
    }

    /// 是否有仍在进行的 prompt；空闲时测量 worker 不扫描。
    pub(super) fn has_open_prompt(&self) -> bool {
        let windows = self
            .windows
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        windows.iter().any(|window| window.finished_at.is_none())
    }

    /// 已出终态的 prompt 数；worker 用它识别需要补读的终态。
    pub(super) fn settled_prompts(&self) -> u64 {
        self.settled.load(Ordering::Relaxed)
    }

    /// 观察事件与终态的唤醒信号。
    pub(super) fn activity(&self) -> &Notify {
        &self.activity
    }

    /// 测量不可用或无法归属：只标记测量缺口，不阻塞对话。
    pub(super) fn mark_measurement_gap(&self) {
        self.sink
            .mark_gap(StatisticsGapKind::MeasurementUnavailable);
    }

    /// 一条已验证的生成明细：生成完成即可入账，不等待所属 prompt 的终态。
    ///
    /// 关闭开始后封闭准入：迟到的明细只记测量缺口，不写账本。
    pub(super) fn submit_generation(&self, window: &PromptWindow, usage: &GenerationUsage) {
        if self.cancellation.is_cancelled() {
            self.sink
                .mark_gap(StatisticsGapKind::MeasurementUnavailable);
            return;
        }
        let conversation_id = usage.conversation_uuid.to_string();
        let record_id =
            acp_generation_record_id(&self.account_id, &conversation_id, usage.generation_index);
        // 首 token 与流式耗时只在该生成自身证据一致时成对记录；矛盾时保持未知。
        let (ttft_millis, decode_millis) = match usage.ttft_millis {
            Some(ttft)
                if ttft <= usage.response_millis
                    && usage
                        .streaming_millis
                        .is_none_or(|streaming| streaming <= usage.response_millis - ttft) =>
            {
                (Some(ttft), Some(usage.response_millis - ttft))
            }
            _ => (None, None),
        };
        let generation = AcpGeneration {
            record_id,
            prompt_record_id: window.record_id.clone(),
            run_id: run_id(window.run),
            agent: self.sink.execution().agent.clone(),
            account_id: self.account_id.clone(),
            account_name: Some(self.account_name.clone()),
            conversation_id,
            generation_index: usage.generation_index,
            prompt_index: usage.prompt_index,
            completed_at: usage.completed_at,
            usage: usage.counters,
            // The AGY archive currently proves counters and timing, not a settlement amount.
            costs: Default::default(),
            timing: TimingObservation {
                ttft_millis,
                decode_millis,
                response_millis: Some(usage.response_millis),
                first_output_source: FirstOutputSource::Unobserved,
            },
            reported_model: usage.reported_model.clone(),
            configured_model: window.model.clone(),
            effort: window.effort.clone(),
        };
        let record_id_log = generation.record_id.clone();
        if let Err(error) = self
            .sink
            .try_submit_fact(StatisticsFact::AcpGeneration(Box::new(generation)))
        {
            tracing::warn!(%error, record_id = %record_id_log, "ACP generation fact rejected");
            self.sink.mark_gap(match error {
                StatisticsAdmissionError::Conflict { .. } => StatisticsGapKind::Conflict,
                // 执行已结束后迟到的明细只是没补上；不是账本丢失。
                StatisticsAdmissionError::Closed => StatisticsGapKind::MeasurementUnavailable,
                error => gap_kind(error),
            });
        }
    }

    fn record_window(&self, window: PromptWindow) {
        let mut windows = self
            .windows
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        // 终态可能在开始通知释放基线锁后抢先登记。
        if window.finished_at.is_none()
            && windows
                .iter()
                .any(|current| current.run == window.run && current.finished_at.is_some())
        {
            return;
        }
        windows.retain(|current| current.run != window.run);
        windows.push_back(window);
        while windows.len() > WINDOW_LIMIT {
            windows.pop_front();
        }
    }

    /// 受理一条 Live 样本；`sequence` 必须已在基线锁内预留，样本的先后因此与基线的
    /// 先后一致，锁外受理即使乱序到达，读端也按序号丢弃旧样本。
    fn submit_live(&self, sequence: u64, run: RunId, context: Option<(u64, u64)>) {
        let live = LiveObservation {
            instance_id: self.generation.clone(),
            run_id: run_id(run),
            turn_id: None,
            purpose: None,
            transport_attempt: 0,
            source_sequence: sequence,
            elapsed_ms: 0,
            output_tokens: None,
            context_used_tokens: context.map(|(used, _)| used),
            context_size_tokens: context.map(|(_, size)| size),
            phase: StatisticsPhase::Running,
            usage_status: UsageReportStatus::Missing,
            evidence: Evidence::Unknown,
        };
        if self.sink.try_submit(StatisticsInput::Live(live)).is_err() {
            self.sink.mark_gap(StatisticsGapKind::LiveGap);
        }
    }

    fn record_id(&self, run: RunId) -> String {
        format!("acp:{}:{}", self.generation, run.sequence)
    }

    fn correlation(&self, run: RunId) -> RunCorrelation {
        RunCorrelation {
            turn_id: None,
            run_id: Some(run_id(run)),
        }
    }

    /// 终态已受理：这个 run 不再报告 Live，迟到的占用不能附到别的 run 上；它成为
    /// 水位，不比它新的 start/usage 都是迟到旧事实。
    fn forget_run(&self, run: RunId) {
        let mut live = self.live.lock();
        if live.run == Some(run) {
            live.run = None;
        }
        if matches!(live.context, Some((current, _)) if current == run) {
            live.context = None;
        }
        if live.settled.is_none_or(|last| last.sequence < run.sequence) {
            live.settled = Some(run);
        }
    }

    /// 预留下一个来源序号；Live 样本只在基线锁内调用。
    fn next_sequence(&self) -> u64 {
        self.sequence.fetch_add(1, Ordering::Relaxed) + 1
    }
}

/// 只保留当前轮次、最近一次上下文占用与终态水位。
#[derive(Default)]
struct LiveBaseline {
    run: Option<RunId>,
    context: Option<(RunId, UsageSnapshot)>,
    settled: Option<RunId>,
}

impl LiveBaseline {
    /// `run` 的最新上下文占用；别的 run 的占用不会附到它身上。
    fn context_of(&self, run: RunId) -> Option<(u64, u64)> {
        self.context
            .as_ref()
            .filter(|(current, _)| *current == run)
            .map(|(_, usage)| (usage.used, usage.size))
    }

    /// 迟到的旧事实：run 已结束（含同一 run 再来的 start/占用），或比当前登记的
    /// run 更旧。跨任务的到达顺序不保证，这类样本不能重置前台，也不改占用槽。instance
    /// 在一个执行代次内固定，来自别的 instance 的 run 无从比较，同样拒绝。
    fn is_stale(&self, run: RunId) -> bool {
        let ended = |last: RunId| last.instance != run.instance || run.sequence <= last.sequence;
        let older =
            |current: RunId| current.instance != run.instance || run.sequence < current.sequence;
        matches!(self.settled, Some(last) if ended(last)) || self.run.is_some_and(older)
    }
}

pub(super) fn run_id(run: RunId) -> String {
    format!("{}:{}", run.instance, run.sequence)
}

/// 原观测时间（UTC 秒）；时钟早于纪元时取 0，不伪造入库时间。
fn unix_seconds(time: SystemTime) -> i64 {
    time.duration_since(UNIX_EPOCH)
        .ok()
        .and_then(|elapsed| i64::try_from(elapsed.as_secs()).ok())
        .unwrap_or(0)
}

/// 真实 prompt 窗口的墙钟耗时；窗口倒置时为 0，由样本有效性门禁排除。
fn window_millis(window: SuccessfulPromptWindow) -> u64 {
    window
        .finished_at
        .duration_since(window.started_at)
        .map(|elapsed| u64::try_from(elapsed.as_millis()).unwrap_or(u64::MAX))
        .unwrap_or(0)
}

fn gap_kind(error: StatisticsAdmissionError) -> StatisticsGapKind {
    match error {
        StatisticsAdmissionError::Conflict { .. } => StatisticsGapKind::Conflict,
        StatisticsAdmissionError::QueueFull
        | StatisticsAdmissionError::Closed
        | StatisticsAdmissionError::Unattributed { .. }
        | StatisticsAdmissionError::Invalid { .. } => StatisticsGapKind::AdmissionFailed,
    }
}

fn acp_admission_error(error: StatisticsAdmissionError) -> AcpAdmissionError {
    match error {
        StatisticsAdmissionError::QueueFull => AcpAdmissionError::QueueFull,
        StatisticsAdmissionError::Closed => AcpAdmissionError::Closed,
        StatisticsAdmissionError::Unattributed { reason }
        | StatisticsAdmissionError::Invalid { reason }
        | StatisticsAdmissionError::Conflict { reason } => AcpAdmissionError::Rejected { reason },
    }
}

#[cfg(test)]
pub(in crate::studio::runtime::acp_business::resources) mod test_support {
    //! `resources` 内测试共用的统计夹具：真实 store、唯一 writer 与统计服务。产品目录不
    //! 认识测试 thread，统计经目录替身把它当作独立宿主的单成员会话（thread 即 root）。
    //! 成员在创建时就已登记：首条终态落库之前，冷读与订阅也能解析身份。

    use std::time::Duration;

    use anyhow::{Result, bail};
    use pl_acp::session::{
        CostSnapshot, PromptStarted, PromptTextFingerprint, PromptTextFingerprints,
        SessionCloseReason, UsageObservation, UsageSnapshot,
    };
    use pl_protocol::{AgentId, SessionId, ThreadId};
    use pl_studio_statistics::{AgentKey, AgentStatisticsSnapshot};

    use super::*;
    use crate::StudioStore;
    use pl_studio_statistics::service::{
        AgentDirectory, AgentStatisticsEvent, AgentStatisticsWatch, ResolvedAgent,
        StatisticsService,
    };

    pub(in crate::studio::runtime::acp_business::resources) const GENERATION: &str =
        "5e1f0c2a-7e3b-4a1d-9c6e-2b8d4f1a0c3e";
    pub(in crate::studio::runtime::acp_business::resources) const MODEL: &str = "gemini-3-pro";
    const INSTANCE: u64 = 7;
    const EPOCH: u64 = 1_700_000_000;

    /// 目录 owner 的确定性替身：只认识 Harness 的唯一成员，thread 即会话 root；不激活
    /// 任何资源。
    struct HarnessDirectory {
        thread_id: String,
        member: ResolvedAgent,
    }

    impl AgentDirectory for HarnessDirectory {
        fn resolve(&self, thread_id: &str) -> Result<Option<ResolvedAgent>> {
            Ok((thread_id == self.thread_id).then(|| self.member.clone()))
        }

        fn knows(&self, agent: &AgentKey) -> bool {
            &self.member.agent == agent
        }
    }

    pub(in crate::studio::runtime::acp_business::resources) struct Harness {
        pub(in crate::studio::runtime::acp_business::resources) service: StatisticsService,
        pub(in crate::studio::runtime::acp_business::resources) store: StudioStore,
        pub(in crate::studio::runtime::acp_business::resources) agent: AgentKey,
        pub(in crate::studio::runtime::acp_business::resources) statistics: Arc<AcpStatistics>,
        pub(in crate::studio::runtime::acp_business::resources) cancellation: CancellationToken,
        _temp: tempfile::TempDir,
    }

    pub(in crate::studio::runtime::acp_business::resources) async fn harness(
        origin: AcpCostSessionOrigin,
    ) -> Harness {
        let temp = tempfile::tempdir().expect("temp dir");
        let store = StudioStore::open(temp.path().join("data/studio.sqlite"))
            .await
            .expect("store");
        let identity = AgentThreadIdentity {
            session_id: SessionId::new("session-a").expect("session id"),
            agent_id: AgentId::new("agent-1").expect("agent id"),
            parent_agent_id: None,
            thread_id: ThreadId::new("thread-a").expect("thread id"),
        };
        let agent = AgentKey {
            session_id: identity.session_id.clone(),
            agent_id: identity.agent_id.clone(),
        };
        // 空产品目录不认识测试成员；目录替身让身份在首条事实之前就可解析。
        let directory = Arc::new(HarnessDirectory {
            thread_id: identity.thread_id.as_str().to_owned(),
            member: ResolvedAgent {
                agent: agent.clone(),
                root_thread_id: identity.thread_id.clone(),
            },
        });
        let bus = pl_bus::Bus::new();
        let calls = pl_studio_statistics::ledger::calls::CallsStore::open_with_bus(
            &store.product().paths().calls_database(),
            bus.clone(),
        )
        .await
        .expect("calls database");
        calls.start().await;
        let service =
            StatisticsService::with_owner(calls, "acp-statistics-test".into(), directory, bus);
        let cancellation = CancellationToken::new();
        let statistics = AcpStatistics::bind(
            &service,
            &identity,
            &crate::config::AcpServiceDefinition {
                id: "agy".into(),
                display_name: "Antigravity".into(),
                launch: crate::config::AcpLaunch::Command {
                    command: "fixture-peer".into(),
                    args: Vec::new(),
                },
                enabled: true,
                env: Default::default(),
                billing_policy: Some(crate::BillingPolicy::Unknown),
            },
            GENERATION,
            origin,
            cancellation.clone(),
        );
        Harness {
            service,
            store,
            agent,
            statistics,
            cancellation,
            _temp: temp,
        }
    }

    impl Harness {
        /// 协议 hook 的入口；生产代码只经 SDK 回调调用它。
        pub(in crate::studio::runtime::acp_business::resources) fn observe(
            &self,
            observation: StatisticsObservation,
        ) {
            self.statistics.observe(observation);
        }

        /// 等唯一 writer 处理到已受理水位后冷读快照。
        pub(in crate::studio::runtime::acp_business::resources) async fn snapshot(
            &self,
        ) -> Result<Arc<AgentStatisticsSnapshot>> {
            tokio::time::timeout(Duration::from_secs(60), async {
                while self.service.calls().processed_ticket()
                    < self.service.calls().admitted_ticket()
                {
                    tokio::time::sleep(Duration::from_millis(5)).await;
                }
            })
            .await?;
            Ok(self.service.query_agent(self.agent.clone()).await?)
        }

        /// 关机编排的真实顺序：先封闭写入器，再让统计服务用最终水位结算。
        pub(in crate::studio::runtime::acp_business::resources) async fn close(self) -> Result<()> {
            self.service.calls().stop_best_effort();
            self.service.close().await?;
            self.store.product().close().await
        }
    }

    pub(in crate::studio::runtime::acp_business::resources) fn run(sequence: u64) -> RunId {
        RunId {
            instance: INSTANCE,
            sequence,
        }
    }

    pub(in crate::studio::runtime::acp_business::resources) fn at(seconds: u64) -> SystemTime {
        UNIX_EPOCH + Duration::from_secs(seconds)
    }

    pub(in crate::studio::runtime::acp_business::resources) fn started(
        sequence: u64,
    ) -> StatisticsObservation {
        StatisticsObservation::PromptStarted(PromptStarted {
            run: run(sequence),
            started_at: at(EPOCH + sequence * 10),
            text: Some(unmatched_text()),
            model: Some(MODEL.into()),
            effort: Some("high".into()),
        })
    }

    pub(in crate::studio::runtime::acp_business::resources) fn usage_update(
        sequence: Option<u64>,
        used: u64,
        size: u64,
        cost: Option<f64>,
    ) -> StatisticsObservation {
        StatisticsObservation::UsageUpdate(UsageObservation {
            run: sequence.map(run),
            usage: UsageSnapshot {
                used,
                size,
                updated_at: i64::try_from(EPOCH).unwrap(),
            },
            cost: cost.map(|amount| CostSnapshot {
                amount,
                currency: "USD".into(),
                updated_at: i64::try_from(EPOCH).unwrap(),
            }),
        })
    }

    /// 已结束的请求，窗口只表示整轮耗时。
    pub(in crate::studio::runtime::acp_business::resources) fn completed(
        sequence: u64,
        outcome: PromptOutcome,
        window_millis: Option<u64>,
    ) -> StatisticsObservation {
        let started_at = at(EPOCH + sequence * 10);
        StatisticsObservation::PromptCompleted(Box::new(PromptCompleted {
            run: run(sequence),
            started_at,
            text: Some(unmatched_text()),
            completed_at: started_at + Duration::from_millis(window_millis.unwrap_or(0)),
            outcome,
            model: Some(MODEL.into()),
            effort: Some("high".into()),
            successful_prompt_window: window_millis.map(|millis| SuccessfulPromptWindow {
                started_at,
                finished_at: started_at + Duration::from_millis(millis),
                text: unmatched_text(),
            }),
            usage: Some(UsageSnapshot {
                used: 40_000,
                size: 200_000,
                updated_at: i64::try_from(EPOCH).unwrap(),
            }),
            cost: None,
        }))
    }

    /// The driver ended with an unfinished prompt.
    pub(in crate::studio::runtime::acp_business::resources) fn closed(
        sequence: u64,
        cancel_requested: bool,
    ) -> StatisticsObservation {
        StatisticsObservation::SessionClosed(SessionClosed {
            run: run(sequence),
            started_at: at(EPOCH + sequence * 10),
            text: Some(unmatched_text()),
            model: Some(MODEL.into()),
            effort: Some("high".into()),
            reason: SessionCloseReason::Closed,
            cancel_requested,
            closed_at: at(EPOCH + sequence * 10 + 5),
        })
    }

    /// Fingerprints that match none of the synthetic AGY logs.
    pub(in crate::studio::runtime::acp_business::resources) fn unmatched_text()
    -> PromptTextFingerprints {
        PromptTextFingerprints {
            last_user_text: PromptTextFingerprint {
                bytes: 1,
                sha256: [0x5a; 32],
            },
            space_joined_text: None,
        }
    }

    /// A 2 s window that matches no AGY log.
    #[allow(dead_code)]
    pub(in crate::studio::runtime::acp_business::resources) fn unmatched_window()
    -> SuccessfulPromptWindow {
        SuccessfulPromptWindow {
            started_at: at(EPOCH),
            finished_at: at(EPOCH + 2),
            text: unmatched_text(),
        }
    }

    pub(in crate::studio::runtime::acp_business::resources) fn record(sequence: u64) -> String {
        format!("acp:{GENERATION}:{sequence}")
    }

    /// 等到订阅给出满足条件的快照；Live 发布有节流，只能通过 watch 观察。
    pub(in crate::studio::runtime::acp_business::resources) async fn wait_for(
        subscription: &mut AgentStatisticsWatch,
        ready: impl Fn(&AgentStatisticsSnapshot) -> bool,
    ) -> Result<Arc<AgentStatisticsSnapshot>> {
        tokio::time::timeout(Duration::from_secs(10), async {
            loop {
                match subscription.mark_current() {
                    AgentStatisticsEvent::Snapshot(snapshot) if ready(&snapshot) => {
                        return Ok(snapshot);
                    }
                    AgentStatisticsEvent::Snapshot(_) => {}
                    AgentStatisticsEvent::Deleted { .. } => bail!("agent was deleted"),
                }
                subscription
                    .changed()
                    .await
                    .map_err(|_| anyhow::anyhow!("subscription ended"))?;
            }
        })
        .await?
    }
}

#[cfg(test)]
mod tests {
    use anyhow::Result;
    use pl_acp::session::PromptOutcome;
    use pl_studio_statistics::{Completeness, Evidence, HistoryQuery, Outcome, Source};

    use super::test_support::*;
    use super::*;
    use crate::studio::runtime::acp_business::agy_telemetry::fixture;

    /// 一条已验证的生成明细事实。
    fn usage(index: u64, prompt_index: u64, output_tokens: u64) -> GenerationUsage {
        GenerationUsage {
            generation_index: index,
            prompt_index,
            owner_run_id: "7:1".into(),
            counters: pl_studio_statistics::UsageCounters {
                input_tokens: Some(100),
                output_tokens: Some(output_tokens),
                cache_read_tokens: Some(10),
                cache_write_tokens: Some(0),
                reasoning_tokens: Some(5),
                total_tokens: Some(110 + output_tokens),
            },
            ttft_millis: Some(100),
            streaming_millis: Some(900),
            response_millis: 1_000,
            completed_at: 1_700_000_000,
            reported_model: Some("gemini-3-pro".into()),
            conversation_uuid: uuid::Uuid::parse_str(fixture::CONVERSATION_ID).unwrap(),
        }
    }

    /// 该 run 已冻结的 prompt 边界；生成明细按它归属。
    fn window_of(harness: &Harness, sequence: u64) -> PromptWindow {
        harness
            .statistics
            .prompt_windows()
            .into_iter()
            .find(|window| window.run == run(sequence))
            .expect("the prompt window is recorded")
    }

    /// 历史按时间倒序：`(record, outcome, evidence, source, call_count)`。
    async fn history(harness: &Harness) -> Vec<(String, Outcome, Evidence, Source, Option<u64>)> {
        harness
            .service
            .query_history(harness.agent.clone(), HistoryQuery::default())
            .await
            .expect("history")
            .items
            .iter()
            .map(|row| {
                let observation = &row.observation;
                (
                    observation.record_id.clone(),
                    observation.outcome,
                    observation.evidence,
                    observation.source,
                    observation.call_count,
                )
            })
            .collect()
    }

    #[tokio::test]
    async fn every_prompt_settles_exactly_one_terminal_without_faking_success() -> Result<()> {
        let harness = harness(AcpCostSessionOrigin::Fresh).await;
        // 六个 prompt 各自恰好一条终态：成功有文、成功无文（工具轮）、失败、取消、
        // 关闭且本地发过取消、关闭且无法判定。
        for observation in [
            completed(1, PromptOutcome::Succeeded, Some(2_000)),
            completed(2, PromptOutcome::Succeeded, Some(3_000)),
            completed(3, PromptOutcome::Failed, None),
            completed(4, PromptOutcome::Cancelled, None),
            closed(5, true),
            closed(6, false),
        ] {
            harness.statistics.observe(observation);
        }
        let snapshot = harness.snapshot().await?;
        let prompts = snapshot.totals.acp_prompts;
        assert_eq!(
            (
                prompts.succeeded,
                prompts.failed,
                prompts.cancelled,
                prompts.unknown
            ),
            (2, 1, 2, 1)
        );
        assert_eq!(snapshot.totals.estimated.output_tokens.known, 0);
        assert_eq!(
            snapshot.totals.estimated.output_tokens.completeness,
            Completeness::Unknown
        );
        assert_eq!(
            snapshot.totals.measured.output_tokens.completeness,
            Completeness::Unknown
        );
        assert_eq!(snapshot.totals.native_api_attempts, Default::default());
        assert_eq!(
            snapshot.totals.known_internal_api_calls.completeness,
            Completeness::Unknown
        );
        assert_eq!(snapshot.active, None, "no live sample was reported");
        assert_eq!(
            snapshot
                .last_completed
                .as_ref()
                .map(|done| done.record_id.as_str()),
            Some(record(6).as_str())
        );

        // 每条终态的身份与判定全部来自事件本身。
        assert_eq!(
            history(&harness).await,
            vec![
                (
                    record(6),
                    Outcome::Unknown,
                    Evidence::Unknown,
                    Source::AcpProtocol,
                    None
                ),
                (
                    record(5),
                    Outcome::Cancelled,
                    Evidence::Unknown,
                    Source::AcpProtocol,
                    None
                ),
                (
                    record(4),
                    Outcome::Cancelled,
                    Evidence::Unknown,
                    Source::AcpProtocol,
                    None
                ),
                (
                    record(3),
                    Outcome::Failed,
                    Evidence::Unknown,
                    Source::AcpProtocol,
                    None
                ),
                (
                    record(2),
                    Outcome::Succeeded,
                    Evidence::Unknown,
                    Source::AcpProtocol,
                    None
                ),
                (
                    record(1),
                    Outcome::Succeeded,
                    Evidence::Unknown,
                    Source::AcpProtocol,
                    None
                ),
            ]
        );
        let page = harness
            .service
            .query_history(harness.agent.clone(), HistoryQuery::default())
            .await?;
        let first = &page.items[5].observation;
        assert_eq!(first.correlation.run_id.as_deref(), Some("7:1"));
        assert_eq!(first.completed_at, 1_700_000_012);
        assert_eq!(first.configured_model.as_deref(), Some(MODEL));
        assert_eq!(first.effort.as_deref(), Some("high"));
        assert_eq!(first.account_id.as_deref(), Some("agy"));
        assert_eq!(first.account_name.as_deref(), Some("Antigravity"));
        assert_eq!(first.timing.response_millis, Some(2_000));
        assert_eq!(first.usage.output_tokens, None);
        assert!(matches!(
            first.costs.actual.value,
            pl_studio_statistics::CostValue::Unknown { .. }
        ));
        assert!(first.call_count.is_none());
        // 工具轮仅报告实际耗时。
        let second = &page.items[4].observation;
        assert_eq!(second.timing.response_millis, Some(3_000));
        assert_eq!(second.usage.output_tokens, None);
        harness.close().await
    }

    #[tokio::test]
    async fn context_and_cost_reports_never_become_tokens() -> Result<()> {
        let harness = harness(AcpCostSessionOrigin::Fresh).await;
        harness.statistics.retain_remote_session("remote-1");
        // 第一轮：差分速度 + 上下文占用 + 对端累计费用。
        for observation in [
            started(1),
            usage_update(Some(1), 40_000, 200_000, Some(0.20)),
            usage_update(Some(1), 40_000, 200_000, Some(0.20)),
            completed(1, PromptOutcome::Succeeded, Some(2_000)),
        ] {
            harness.statistics.observe(observation);
        }
        let snapshot = harness.snapshot().await?;
        assert_eq!(
            snapshot.totals.estimated.output_tokens.known, 0,
            "context occupancy never contributes to token counts"
        );
        assert_eq!(
            snapshot.totals.measured.output_tokens.completeness,
            Completeness::Unknown
        );
        assert!(snapshot.costs.standard.amounts.is_empty());
        assert!(
            snapshot.costs.actual.amounts.is_empty(),
            "generic report does not attest to actual charge"
        );
        assert!(snapshot.costs.actual.coverage.has_unresolved_reports);
        // 累计快照只经 AcpCost 归属，从不写进单条终态。
        let rows = history(&harness).await;
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].0, record(1));

        // 第二轮只报告上下文，不生成速度。
        let mut subscription = harness
            .service
            .subscribe_agent_watch(harness.agent.clone())
            .await?;
        harness.statistics.observe(started(2));
        harness
            .statistics
            .observe(usage_update(Some(2), 40_000, 200_000, Some(0.35)));
        let live = wait_for(&mut subscription, |snapshot| {
            snapshot
                .active
                .as_ref()
                .is_some_and(|active| active.context_used_tokens == Some(40_000))
        })
        .await?;
        let active = live.active.as_ref().expect("active run");
        assert_eq!(active.context_size_tokens, Some(200_000));
        assert!(active.live_rate.is_none());
        assert_eq!(active.evidence, Evidence::Unknown);
        harness
            .statistics
            .observe(completed(2, PromptOutcome::Succeeded, Some(2_000)));
        let done = wait_for(&mut subscription, |snapshot| {
            snapshot.active.is_none()
                && snapshot
                    .last_completed
                    .as_ref()
                    .is_some_and(|done| done.record_id == record(2))
        })
        .await?;
        let done = done.last_completed.as_ref().expect("completed");
        assert_eq!(done.usage.output_tokens, None);
        assert_eq!(done.evidence, Evidence::Unknown);
        assert!(done.tokens_per_second.is_none());

        // prompt 之间的 usage_update：没有 run，不能附到任何 Live；费用照常归属。
        harness
            .statistics
            .observe(usage_update(None, 40_000, 200_000, Some(0.35)));
        let snapshot = harness.snapshot().await?;
        assert!(snapshot.costs.actual.amounts.is_empty());
        assert!(snapshot.costs.actual.coverage.has_unresolved_reports);
        assert_eq!(snapshot.totals.estimated.output_tokens.known, 0);
        assert_eq!(snapshot.totals.acp_prompts.succeeded, 2);
        drop(subscription);
        harness.close().await
    }

    #[tokio::test]
    async fn usage_update_before_start_is_reported_with_the_late_start() -> Result<()> {
        let harness = harness(AcpCostSessionOrigin::Fresh).await;
        let mut subscription = harness
            .service
            .subscribe_agent_watch(harness.agent.clone())
            .await?;
        // SDK 回调任务先于协议驱动任务报告占用：没有 start 就不附到任何 run，也不丢。
        harness
            .statistics
            .observe(usage_update(Some(1), 40_000, 200_000, None));
        harness
            .statistics
            .observe(usage_update(Some(1), 50_000, 200_000, None));
        assert!(
            harness.snapshot().await?.active.is_none(),
            "a usage report without its start is not attached to any run"
        );
        // 迟到的 start 只带出最新一份占用；run 从 0 起算，没有可差分的速率。
        harness.statistics.observe(started(1));
        let live = wait_for(&mut subscription, |snapshot| {
            snapshot
                .active
                .as_ref()
                .is_some_and(|active| active.context_used_tokens.is_some())
        })
        .await?;
        let active = live.active.as_ref().expect("active run");
        assert_eq!(active.run_id, "7:1");
        assert_eq!(active.context_used_tokens, Some(50_000));
        assert_eq!(active.context_size_tokens, Some(200_000));
        assert_eq!(active.elapsed_ms, 0);
        assert!(active.live_rate.is_none());
        // 先预留一个较小的序号，模拟旧样本晚于新样本交付。
        let delayed_sequence = harness.statistics.next_sequence();
        harness
            .statistics
            .observe(usage_update(Some(1), 51_000, 200_000, None));
        harness
            .statistics
            .submit_live(delayed_sequence, run(1), Some((50_000, 200_000)));
        let live = wait_for(&mut subscription, |snapshot| {
            snapshot
                .active
                .as_ref()
                .is_some_and(|active| active.context_used_tokens == Some(51_000))
        })
        .await?;
        let active = live.active.as_ref().expect("active run");
        assert_eq!(active.elapsed_ms, 0);
        assert_eq!(active.context_used_tokens, Some(51_000));
        assert_eq!(active.context_size_tokens, Some(200_000));
        harness
            .statistics
            .observe(completed(1, PromptOutcome::Succeeded, Some(2_000)));
        let snapshot = harness.snapshot().await?;
        assert!(!snapshot.health.statistics_gap);
        assert!(!snapshot.health.live_gap);
        assert_eq!(snapshot.totals.acp_prompts.succeeded, 1);
        drop(subscription);
        harness.close().await
    }

    #[tokio::test]
    async fn late_start_cannot_reopen_a_settled_measurement_window() -> Result<()> {
        let harness = harness(AcpCostSessionOrigin::Fresh).await;
        harness
            .statistics
            .observe(completed(1, PromptOutcome::Succeeded, Some(1000)));
        harness.statistics.observe(started(1));
        assert!(!harness.statistics.has_open_prompt());
        assert_eq!(harness.statistics.prompt_windows().len(), 1);
        harness.close().await
    }

    #[tokio::test]
    async fn stale_runs_cannot_reset_the_foreground_or_occupy_the_stash() -> Result<()> {
        let harness = harness(AcpCostSessionOrigin::Fresh).await;
        let mut subscription = harness
            .service
            .subscribe_agent_watch(harness.agent.clone())
            .await?;
        // run 1 已出终态：之后迟到的 start/占用不能把前台重新拉回 run 1。
        harness
            .statistics
            .observe(completed(1, PromptOutcome::Succeeded, Some(2_000)));
        wait_for(&mut subscription, |snapshot| {
            snapshot
                .last_completed
                .as_ref()
                .is_some_and(|done| done.record_id == record(1))
        })
        .await?;
        harness.statistics.observe(started(1));
        harness
            .statistics
            .observe(usage_update(Some(1), 40_000, 200_000, None));
        assert!(
            harness.snapshot().await?.active.is_none(),
            "an ended run is never revived"
        );
        // run 2 进行中：比它更旧的 start/占用被拒绝，前台保持 run 2 的最后样本。
        harness.statistics.observe(started(2));
        wait_for(&mut subscription, |snapshot| {
            snapshot
                .active
                .as_ref()
                .is_some_and(|active| active.run_id == "7:2")
        })
        .await?;
        harness.statistics.observe(started(1));
        harness
            .statistics
            .observe(usage_update(Some(1), 40_000, 200_000, None));
        let snapshot = harness.snapshot().await?;
        let active = snapshot.active.as_ref().expect("run 2 stays active");
        assert_eq!(active.run_id, "7:2");
        assert_eq!(active.elapsed_ms, 0);
        assert!(active.context_used_tokens.is_none());
        // 比当前 run 更新的占用照常暂存：不抢前台，等它的 start 到达再报告。
        harness
            .statistics
            .observe(usage_update(Some(3), 50_000, 200_000, None));
        let snapshot = harness.snapshot().await?;
        let active = snapshot.active.as_ref().expect("run 2 stays active");
        assert_eq!(active.run_id, "7:2");
        assert!(active.context_used_tokens.is_none());
        harness.statistics.observe(started(3));
        let live = wait_for(&mut subscription, |snapshot| {
            snapshot
                .active
                .as_ref()
                .is_some_and(|active| active.run_id == "7:3")
        })
        .await?;
        let active = live.active.as_ref().expect("run 3");
        assert_eq!(active.context_used_tokens, Some(50_000));
        assert_eq!(active.elapsed_ms, 0);
        // 被拒绝的旧事实不是账本丢失：没有缺口，终态仍恰好一条。
        harness
            .statistics
            .observe(completed(3, PromptOutcome::Succeeded, Some(2_000)));
        wait_for(&mut subscription, |snapshot| {
            snapshot.active.is_none()
                && snapshot
                    .last_completed
                    .as_ref()
                    .is_some_and(|done| done.record_id == record(3))
        })
        .await?;
        let snapshot = harness.snapshot().await?;
        assert!(!snapshot.health.statistics_gap);
        assert!(!snapshot.health.live_gap);
        assert_eq!(snapshot.totals.acp_prompts.succeeded, 2);
        drop(subscription);
        harness.close().await
    }

    #[tokio::test]
    async fn generic_cost_observation_is_diagnostic_for_both_session_origins() -> Result<()> {
        for origin in [AcpCostSessionOrigin::Fresh, AcpCostSessionOrigin::Adopted] {
            let harness = harness(origin).await;
            harness
                .statistics
                .observe(usage_update(Some(1), 1, 1, Some(0.25)));
            assert!(
                harness
                    .snapshot()
                    .await?
                    .costs
                    .actual
                    .coverage
                    .session_reports
                    .is_empty()
            );
            harness.statistics.retain_remote_session("remote-1");
            for amount in [0.25, 0.25, 0.50] {
                harness
                    .statistics
                    .observe(usage_update(Some(1), 1, 1, Some(amount)));
            }
            let snapshot = harness.snapshot().await?;
            assert!(snapshot.costs.standard.amounts.is_empty());
            assert!(snapshot.costs.actual.amounts.is_empty());
            assert!(snapshot.costs.actual.coverage.has_unresolved_reports);
            assert!(snapshot.costs.actual.coverage.session_reports.is_empty());
            harness.close().await?;
        }
        Ok(())
    }

    #[tokio::test]
    async fn generations_book_their_own_rows_without_prompt_estimates() -> Result<()> {
        let harness = harness(AcpCostSessionOrigin::Fresh).await;
        harness.statistics.observe(started(1));
        harness
            .statistics
            .observe(completed(1, PromptOutcome::Succeeded, Some(2_000)));
        harness.statistics.observe(started(2));
        harness
            .statistics
            .observe(completed(2, PromptOutcome::Succeeded, Some(2_000)));
        let snapshot = harness.snapshot().await?;
        assert_eq!(snapshot.totals.estimated.output_tokens.known, 0);

        // 生成明细只记入所属轮次，不新建轮次。
        let window = window_of(&harness, 1);
        harness
            .statistics
            .submit_generation(&window, &usage(0, 2, 120));
        let snapshot = harness.snapshot().await?;
        assert_eq!(snapshot.totals.measured.output_tokens.known, 120);
        assert_eq!(
            snapshot.totals.estimated.output_tokens.known, 0,
            "生成明细只计入实测值"
        );
        assert_eq!(
            snapshot.totals.measured.output_tokens.completeness,
            Completeness::Complete
        );
        assert_eq!(snapshot.totals.known_internal_api_calls.known, 1);
        assert_eq!(
            snapshot.totals.acp_prompts.succeeded, 2,
            "仍然是两轮 prompt"
        );
        assert!(!snapshot.health.statistics_gap);
        assert!(!snapshot.health.measurement_unavailable);

        // 明细先于终态，终态照常结算。
        harness.statistics.observe(started(3));
        let early = window_of(&harness, 3);
        harness
            .statistics
            .submit_generation(&early, &usage(1, 3, 60));
        harness
            .statistics
            .observe(completed(3, PromptOutcome::Succeeded, Some(2_000)));
        let snapshot = harness.snapshot().await?;
        assert_eq!(snapshot.totals.measured.output_tokens.known, 180);
        assert_eq!(snapshot.totals.estimated.output_tokens.known, 0);
        assert_eq!(snapshot.totals.acp_prompts.succeeded, 3);

        // 重放同一证据：no-op。
        harness
            .statistics
            .submit_generation(&window, &usage(0, 2, 120));
        let replayed = harness.snapshot().await?;
        assert_eq!(replayed.totals.measured.output_tokens.known, 180);
        assert!(!replayed.health.statistics_gap);

        // 已结算字段变化：冲突并标缺口，已结算账本不被覆盖。
        harness
            .statistics
            .submit_generation(&window, &usage(0, 2, 999));
        let conflicted = harness.snapshot().await?;
        assert!(conflicted.health.statistics_gap);
        assert_eq!(conflicted.totals.measured.output_tokens.known, 180);

        let rows = history(&harness).await;
        assert!(
            rows.iter().any(
                |(record, _, evidence, source, _)| record.starts_with("agy:")
                    && *evidence == Evidence::Measured
                    && *source == Source::AgYLog
            ),
            "{rows:?}"
        );
        harness.close().await
    }

    #[tokio::test]
    async fn an_unattributable_or_failed_measurement_only_marks_the_gap() -> Result<()> {
        let harness = harness(AcpCostSessionOrigin::Fresh).await;
        harness.statistics.observe(started(1));
        harness
            .statistics
            .observe(completed(1, PromptOutcome::Succeeded, Some(2_000)));
        let snapshot = harness.snapshot().await?;
        assert_eq!(snapshot.totals.estimated.output_tokens.known, 0);

        // 归属无法证明或读取失败时只标记测量缺口。
        harness.statistics.mark_measurement_gap();
        let snapshot = harness.snapshot().await?;
        assert!(snapshot.health.measurement_unavailable);
        assert!(!snapshot.health.statistics_gap, "没有持久事实丢失");
        assert_eq!(snapshot.totals.estimated.output_tokens.known, 0);
        assert_eq!(snapshot.totals.acp_prompts.succeeded, 1);

        // 关闭开始后不再准入新的明细；迟到的明细只记测量缺口。
        harness.cancellation.cancel();
        let window = window_of(&harness, 1);
        harness
            .statistics
            .submit_generation(&window, &usage(0, 2, 120));
        let snapshot = harness.snapshot().await?;
        assert_eq!(snapshot.totals.measured.output_tokens.known, 0);
        assert!(!snapshot.health.statistics_gap);
        harness.close().await
    }

    #[tokio::test]
    async fn ending_the_execution_closes_admission_for_every_input() -> Result<()> {
        let harness = harness(AcpCostSessionOrigin::Fresh).await;
        harness.statistics.retain_remote_session("remote-1");
        harness
            .statistics
            .observe(completed(1, PromptOutcome::Failed, None));
        harness.statistics.end_execution();
        // 迟到的协议事实：终态是账本丢失，Live 只是前台缺口，费用同样被拒绝。
        harness
            .statistics
            .observe(completed(2, PromptOutcome::Succeeded, Some(2_000)));
        harness.statistics.observe(started(3));
        harness
            .statistics
            .observe(usage_update(Some(3), 1, 1, Some(0.20)));
        // 重复结束不是新事实：不额外标记。
        harness.statistics.end_execution();
        let snapshot = harness.snapshot().await?;
        assert_eq!(snapshot.totals.acp_prompts.succeeded, 0);
        assert_eq!(snapshot.totals.acp_prompts.failed, 1);
        assert_eq!(
            snapshot.totals.estimated.output_tokens.completeness,
            Completeness::Unknown
        );
        assert!(snapshot.health.statistics_gap);
        assert!(snapshot.health.live_gap);
        assert!(snapshot.costs.actual.amounts.is_empty());
        assert_eq!(history(&harness).await.len(), 1);
        harness.close().await
    }
}

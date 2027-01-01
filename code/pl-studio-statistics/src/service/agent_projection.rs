//! 每个 Agent 至多一个可变 reducer 槽：Live 差分、已提交材料的缓存、订阅发布与脏标记。
//!
//! 槽内的已提交部分永远只是数据库的缓存：刷新时在同一读事务内读出材料再发布，
//! revision 随每次材料变化推进；没有观察者时只记 dirty、不读库，空闲槽整体释放。
//! 终态、错误、删除立即发布，Live 合并并最多每 100ms 发布一次，最后状态不丢。

use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering as AtomicOrdering};
use std::sync::{Arc, Mutex, MutexGuard, Weak};
use std::time::{Duration, Instant};

#[cfg(test)]
use crate::ActiveStatistics;
use crate::{
    AdmissionGapSummary, AgentKey, AgentStatisticsSnapshot, AgentUsageTotals, CompletedStatistics,
    ContextObservation, ContextStatistics, CostSummary, LiveIgnoredReason, LiveObservation,
    LiveRateReducer, LiveSampleOutcome, StatisticsGapKind, StatisticsHealth, StatisticsRecordKind,
};
use any_agent::thread::UsageSummary;
use tokio::sync::{Notify, watch};

use crate::ledger::calls::{AgentMaterial, CallAgentKey, CallsStore};
use crate::unix_seconds;

/// 同一 Agent 的 Live 快照最少发布间隔；终态/错误/删除不受节流。
pub(super) const LIVE_PUBLISH_INTERVAL: Duration = Duration::from_millis(100);

/// 槽向订阅者发布的最新值；`Deleted` 之后流结束。
#[derive(Clone)]
pub(super) enum Publication {
    Snapshot(Arc<AgentStatisticsSnapshot>, Option<NativeUsage>),
    Deleted(u64),
}

#[derive(Clone)]
pub(super) struct NativeUsage {
    pub(super) demand: Weak<ThreadUsageDemand>,
    pub(super) value: Arc<UsageSummary>,
}

#[derive(Clone)]
struct NativeRead {
    thread_id: String,
    demand: Weak<ThreadUsageDemand>,
}

pub(super) struct ThreadUsageDemand {
    thread_id: String,
    wake: Arc<Notify>,
}

impl Drop for ThreadUsageDemand {
    fn drop(&mut self) {
        self.wake.notify_one();
    }
}

/// 最近一次读事务得到的已提交材料。
#[derive(Debug, Default, Clone, PartialEq)]
struct Committed {
    revision: u64,
    totals: AgentUsageTotals,
    statistics_gap: bool,
    admission_gaps: Vec<AdmissionGapSummary>,
    cost: CostSummary,
    last_completed: Option<CompletedStatistics>,
    latest_acp_generation: Option<CompletedStatistics>,
    completed_run: Option<CompletedRun>,
}

/// 已提交终态的执行身份。ACP 在同一对端实例内按递增轮次关闭前台。
#[derive(Debug, Clone, PartialEq)]
struct CompletedRun {
    kind: StatisticsRecordKind,
    instance_id: String,
    run_id: String,
}

impl CompletedRun {
    fn covers(&self, instance_id: &str, run_id: &str) -> bool {
        if self.instance_id != instance_id {
            return false;
        }
        if self.run_id == run_id {
            return true;
        }
        if self.kind != StatisticsRecordKind::Acp {
            return false;
        }
        let Some(((completed_peer, completed), (peer, sequence))) =
            self.run_id.split_once(':').zip(run_id.split_once(':'))
        else {
            return false;
        };
        completed_peer == peer
            && completed
                .parse::<u64>()
                .ok()
                .zip(sequence.parse::<u64>().ok())
                .is_some_and(|(completed, sequence)| completed >= sequence)
    }
}

#[derive(Clone, Copy)]
struct ContextState {
    observation: ContextObservation,
    previous_used_tokens: Option<u64>,
}

impl ContextState {
    fn snapshot(self) -> ContextStatistics {
        ContextStatistics {
            used_tokens: self.observation.used_tokens.to_string(),
            size_tokens: self.observation.size_tokens.to_string(),
            previous_used_tokens: self.previous_used_tokens.map(|value| value.to_string()),
            observed_at: self.observation.observed_at,
        }
    }
}

struct AgentSlot {
    /// 同一槽的读事务到发布共用此锁；Live、删除及其他 Agent 不等待该槽的 I/O。
    refresh_lock: Arc<tokio::sync::Mutex<()>>,
    live: LiveRateReducer,
    context: Option<ContextState>,
    /// 当前绑定到 reducer 的执行实例；只有它的 `ExecutionEnded` 才能结束 live 状态。
    instance: Option<String>,
    last_ended_instance: Option<String>,
    committed: Committed,
    health: StatisticsHealth,
    storage_key: CallAgentKey,
    /// 只有 Thread 观察句柄持有强引用。旧读即使完成，也不能写进重新打开的观察代次。
    native_thread: Option<Weak<ThreadUsageDemand>>,
    native_usage: Option<Arc<UsageSummary>>,
    read_retry_at: Option<Instant>,
    loaded_commit: u64,
    revision: u64,
    published: Option<Arc<AgentStatisticsSnapshot>>,
    /// 至少成功读过一次已提交材料；之前的发布只是绑定时的空快照。
    refreshed: bool,
    watch: watch::Sender<Publication>,
    leases: usize,
    live_dirty: bool,
    flush_due: bool,
    last_live_publish: Option<Instant>,
}

impl AgentSlot {
    fn native_read(&self) -> Option<NativeRead> {
        let demand = self.native_thread.as_ref()?;
        Some(NativeRead {
            thread_id: demand.upgrade()?.thread_id.clone(),
            demand: demand.clone(),
        })
    }

    fn native_observed(&self) -> bool {
        self.native_thread
            .as_ref()
            .is_some_and(|demand| demand.strong_count() > 0)
    }

    fn release_expired_thread_usage(&mut self) {
        if self.native_thread.is_none() || self.native_observed() {
            return;
        }
        self.native_thread = None;
        self.native_usage = None;
        if self.read_retry_at.take().is_some() {
            self.loaded_commit = self.committed.revision;
        }
        // 公开统计快照没有变化，只释放无接收者的 Thread 明细。
        self.watch.send_if_modified(|published| {
            if let Publication::Snapshot(_, native) = published {
                *native = None;
            }
            false
        });
    }

    fn accepts_read(&self, read: Option<&NativeRead>) -> bool {
        match read {
            Some(read) => {
                self.native_observed()
                    && self
                        .native_thread
                        .as_ref()
                        .is_some_and(|demand| demand.ptr_eq(&read.demand))
            }
            None => !self.native_observed(),
        }
    }

    fn new(agent: &AgentKey, owner_epoch: &str, instance_id: &str) -> Self {
        let mut live = LiveRateReducer::default();
        live.start_execution(instance_id);
        Self {
            refresh_lock: Arc::default(),
            live,
            context: None,
            instance: Some(instance_id.to_owned()),
            last_ended_instance: None,
            committed: Committed::default(),
            health: StatisticsHealth::default(),
            storage_key: CallAgentKey {
                session_id: agent.session_id.as_str().to_owned(),
                agent_id: agent.agent_id.as_str().to_owned(),
            },
            loaded_commit: 0,
            native_thread: None,
            native_usage: None,
            read_retry_at: None,
            revision: 0,
            refreshed: false,
            published: Some(Arc::new(AgentStatisticsSnapshot::empty(
                agent.clone(),
                owner_epoch,
                unix_seconds(),
            ))),
            watch: watch::channel(Publication::Snapshot(
                Arc::new(AgentStatisticsSnapshot::empty(
                    agent.clone(),
                    owner_epoch,
                    unix_seconds(),
                )),
                None,
            ))
            .0,
            leases: 0,
            live_dirty: false,
            flush_due: false,
            last_live_publish: None,
        }
    }

    fn snapshot(&self, agent: &AgentKey, owner_epoch: &str, now: i64) -> AgentStatisticsSnapshot {
        AgentStatisticsSnapshot {
            agent: agent.clone(),
            owner_epoch: owner_epoch.to_owned(),
            revision: self.revision,
            committed_revision: self.committed.revision,
            updated_at: now,
            active: self.live.active().cloned(),
            context: self.context.map(ContextState::snapshot),
            last_completed: self.committed.last_completed.clone(),
            latest_acp_generation: self.committed.latest_acp_generation.clone(),
            totals: self.committed.totals,
            costs: self.committed.cost.clone(),
            health: StatisticsHealth {
                statistics_gap: self.health.statistics_gap
                    || self.committed.statistics_gap
                    || !self.committed.admission_gaps.is_empty(),
                admission_gaps: self.committed.admission_gaps.clone(),
                ..self.health.clone()
            },
        }
    }

    fn observed(&self) -> bool {
        self.watch.receiver_count() > 0
    }

    fn retainable(&self) -> bool {
        self.leases > 0 || self.observed()
    }
}

/// 全部 Agent 槽；一把锁保护，锁内不 await。
pub(super) struct AgentProjection {
    calls: CallsStore,
    owner_epoch: String,
    slots: Mutex<HashMap<AgentKey, AgentSlot>>,
    /// 测试观测：实际发生的按 Agent 读事务次数。
    reads: AtomicU64,
    #[cfg(test)]
    native_reads: AtomicU64,
}

impl AgentProjection {
    pub(super) fn new(calls: CallsStore, owner_epoch: String) -> Self {
        Self {
            calls,
            owner_epoch,
            slots: Mutex::new(HashMap::new()),
            reads: AtomicU64::new(0),
            #[cfg(test)]
            native_reads: AtomicU64::new(0),
        }
    }

    fn lock(&self) -> MutexGuard<'_, HashMap<AgentKey, AgentSlot>> {
        self.slots
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    pub(super) fn owner_epoch(&self) -> &str {
        &self.owner_epoch
    }

    /// 冷查询和槽刷新都从一次按 Agent 的读事务取得完整材料。
    pub(super) async fn read_material(&self, agent: &AgentKey) -> anyhow::Result<AgentMaterial> {
        self.read_scoped_material(agent, None).await
    }

    async fn read_scoped_material(
        &self,
        agent: &AgentKey,
        native: Option<NativeRead>,
    ) -> anyhow::Result<AgentMaterial> {
        let key = storage_key(agent)?;
        self.reads.fetch_add(1, AtomicOrdering::AcqRel);
        let native_thread = native.as_ref().map(|read| read.thread_id.as_str());
        #[cfg(test)]
        if native_thread.is_some() {
            self.native_reads.fetch_add(1, AtomicOrdering::AcqRel);
        }
        match native_thread {
            Some(thread) => {
                self.calls
                    .read_agent_material_for_thread(&key, Some(thread))
                    .await
            }
            None => self.calls.read_agent_material(&key).await,
        }
    }

    #[cfg(test)]
    pub(super) fn native_reads(&self) -> u64 {
        self.native_reads.load(AtomicOrdering::Acquire)
    }

    /// 测试观测：reducer 当前的前台状态，不经过节流发布。
    #[cfg(test)]
    pub(super) fn live_active(&self, agent: &AgentKey) -> Option<ActiveStatistics> {
        self.lock()
            .get(agent)
            .and_then(|slot| slot.live.active().cloned())
    }

    /// 测试观测：实际发生的按 Agent 读事务次数。
    #[cfg(test)]
    pub(super) fn reads(&self) -> u64 {
        self.reads.load(AtomicOrdering::Acquire)
    }

    /// 登记一次执行：reducer 从此只接受该实例的 Live 样本，上一实例的迟到样本被忽略。
    pub(super) fn bind(&self, agent: &AgentKey, instance_id: &str) {
        let mut slots = self.lock();
        match slots.get_mut(agent) {
            Some(slot) => {
                slot.live.start_execution(instance_id);
                slot.context = None;
                slot.instance = Some(instance_id.to_owned());
                slot.last_ended_instance = None;
                slot.leases += 1;
                self.publish(slot, agent, true);
            }
            None => {
                let mut slot = AgentSlot::new(agent, &self.owner_epoch, instance_id);
                slot.leases = 1;
                slots.insert(agent.clone(), slot);
            }
        }
    }

    /// 绑定切换与费用受理共用槽锁，旧执行不能在新绑定之后排入累计报告。
    pub(super) fn for_current_execution<T>(
        &self,
        agent: &AgentKey,
        instance_id: &str,
        submit: impl FnOnce() -> Result<T, crate::StatisticsAdmissionError>,
    ) -> Result<T, crate::StatisticsAdmissionError> {
        let slots = self.lock();
        if slots.get(agent).and_then(|slot| slot.instance.as_deref()) != Some(instance_id) {
            return Err(crate::StatisticsAdmissionError::Closed);
        }
        submit()
    }

    /// 最后一个 sink clone 释放：登记计数减一；仍是当前实例时结束其 live 状态。
    pub(super) fn release(&self, agent: &AgentKey, instance_id: &str) {
        let mut slots = self.lock();
        let Some(slot) = slots.get_mut(agent) else {
            return;
        };
        slot.leases = slot.leases.saturating_sub(1);
        if slot.instance.as_deref() == Some(instance_id) {
            slot.last_ended_instance = slot.instance.take();
            slot.live.end_execution();
            self.publish(slot, agent, true);
        }
        if !slot.retainable() {
            slots.remove(agent);
        }
    }

    /// `ExecutionEnded` 已受理：该实例的 live 状态结束、准入关闭，终态仍按 ticket 结算。
    pub(super) fn end_execution(&self, agent: &AgentKey, instance_id: &str) {
        let mut slots = self.lock();
        let Some(slot) = slots.get_mut(agent) else {
            return;
        };
        if slot.instance.as_deref() == Some(instance_id) {
            slot.last_ended_instance = slot.instance.take();
            slot.live.end_execution();
            self.publish(slot, agent, true);
        }
    }

    /// 折叠一条 Live 样本；只有当前实例的前台 attempt 会改变快照。终态已提交的 run 不再
    /// 接受迟到样本，否则它会被当成新尝试重新出现在前台。
    pub(super) fn observe_live(
        &self,
        agent: &AgentKey,
        observation: &LiveObservation,
    ) -> LiveSampleOutcome {
        let mut slots = self.lock();
        let Some(slot) = slots.get_mut(agent) else {
            return LiveSampleOutcome::Ignored(LiveIgnoredReason::ExecutionEnded);
        };
        if slot
            .committed
            .completed_run
            .as_ref()
            .is_some_and(|run| run.covers(&observation.instance_id, &observation.run_id))
        {
            return LiveSampleOutcome::Ignored(LiveIgnoredReason::ExecutionEnded);
        }
        let outcome = slot.live.observe(observation);
        if outcome == LiveSampleOutcome::Accepted {
            slot.live_dirty = true;
        }
        outcome
    }

    /// Merge the latest absolute context independently of prompt attempts.
    pub(super) fn observe_context(
        &self,
        agent: &AgentKey,
        instance_id: &str,
        observation: ContextObservation,
    ) {
        let mut slots = self.lock();
        let Some(slot) = slots.get_mut(agent) else {
            return;
        };
        if slot.instance.as_deref() != Some(instance_id)
            || slot.context.is_some_and(|context| {
                context.observation.source_sequence >= observation.source_sequence
            })
        {
            return;
        }
        let previous_used_tokens = slot.context.and_then(|context| {
            if context.observation.used_tokens == observation.used_tokens {
                context.previous_used_tokens
            } else {
                Some(context.observation.used_tokens)
            }
        });
        slot.context = Some(ContextState {
            observation,
            previous_used_tokens,
        });
        slot.live_dirty = true;
    }

    pub(super) fn context_reading(&self, agent: &AgentKey) -> Option<ContextObservation> {
        self.lock()
            .get(agent)?
            .context
            .map(|context| context.observation)
    }

    /// 本实例的 Live 样本被丢弃（订阅 Lagged）：差分基线作废，最近有效速率保留。
    pub(super) fn mark_lag(&self, agent: &AgentKey, instance_id: &str) {
        let mut slots = self.lock();
        let Some(slot) = slots.get_mut(agent) else {
            return;
        };
        // An ended execution may still report a late sample as a gap until
        // another execution takes over, even if that replacement later ends.
        if slot
            .instance
            .as_deref()
            .or(slot.last_ended_instance.as_deref())
            != Some(instance_id)
        {
            return;
        }
        slot.live.mark_lag();
        slot.health.mark(StatisticsGapKind::LiveGap);
        self.publish(slot, agent, true);
    }

    /// Clears the active live rate baseline when the foreground `ApiLiveCut` clears or
    /// clears. Does not affect cumulative usage or durable gaps.
    pub(super) fn clear_live_attempt(&self, agent: &AgentKey, instance_id: &str) {
        let mut slots = self.lock();
        let Some(slot) = slots.get_mut(agent) else {
            return;
        };
        if slot.instance.as_deref() != Some(instance_id) {
            return;
        }
        if let Some(active) = slot.live.active().cloned() {
            slot.live
                .finish_attempt(active.instance_id.as_str(), active.run_id.as_str());
            self.publish(slot, agent, true);
        }
    }

    /// Resets the live rate reducer when the observed Native `runtime_epoch` changes.
    pub(super) fn reset_live_epoch(&self, agent: &AgentKey, instance_id: &str) {
        let mut slots = self.lock();
        let Some(slot) = slots.get_mut(agent) else {
            return;
        };
        if slot.instance.as_deref() != Some(instance_id) {
            return;
        }
        slot.live.start_execution(instance_id);
        self.publish(slot, agent, true);
    }

    /// Returns agents currently holding active observers (for on-demand live sample attachment).
    pub(super) fn observed_agents(&self) -> Vec<AgentKey> {
        self.lock()
            .iter()
            .filter(|(_, slot)| slot.observed())
            .map(|(agent, _)| agent.clone())
            .collect()
    }

    /// 生产者侧或受理失败的缺口；永久标记不因之后的成功读取而清除。
    pub(super) fn mark_gap(&self, agent: &AgentKey, kind: StatisticsGapKind) {
        let mut slots = self.lock();
        let Some(slot) = slots.get_mut(agent) else {
            return;
        };
        slot.health.mark(kind);
        self.publish(slot, agent, true);
    }

    /// 永久删除：观察者收到 `Deleted` 后流结束，槽立即释放。
    pub(super) fn deleted(&self, agent: &AgentKey) {
        let mut slots = self.lock();
        let Some(mut slot) = slots.remove(agent) else {
            return;
        };
        slot.revision += 1;
        let _ = slot.watch.send_replace(Publication::Deleted(slot.revision));
    }

    /// 订阅前登记接收者；槽不存在时按空快照建立（基线由随后的刷新产生）。
    pub(super) fn subscribe(&self, agent: &AgentKey) -> watch::Receiver<Publication> {
        self.register(agent, None).0
    }

    pub(super) fn subscribe_thread(
        &self,
        agent: &AgentKey,
        thread_id: &str,
        wake: &Arc<Notify>,
    ) -> (watch::Receiver<Publication>, Arc<ThreadUsageDemand>) {
        let (receiver, demand) = self.register(agent, Some((thread_id, wake)));
        (
            receiver,
            demand.expect("Thread registration creates a demand"),
        )
    }

    fn register(
        &self,
        agent: &AgentKey,
        thread: Option<(&str, &Arc<Notify>)>,
    ) -> (watch::Receiver<Publication>, Option<Arc<ThreadUsageDemand>>) {
        let mut slots = self.lock();
        let slot = slots
            .entry(agent.clone())
            .or_insert_with(|| AgentSlot::new(agent, &self.owner_epoch, ""));
        let receiver = slot.watch.subscribe();
        let demand = thread.map(|(thread_id, wake)| {
            if let Some(demand) = slot.native_thread.as_ref().and_then(Weak::upgrade) {
                debug_assert_eq!(demand.thread_id, thread_id);
                return demand;
            }
            slot.release_expired_thread_usage();
            let demand = Arc::new(ThreadUsageDemand {
                thread_id: thread_id.to_owned(),
                wake: wake.clone(),
            });
            slot.native_thread = Some(Arc::downgrade(&demand));
            demand
        });
        // 无观察者期间收集的 Live 状态从未发布：新订阅者的基线必须带上当前前台状态，而不是
        // 等到下一条传输层样本。
        if slot.live.active().is_some()
            && slot
                .published
                .as_ref()
                .is_none_or(|published| published.active.is_none())
        {
            self.publish(slot, agent, true);
        }
        (receiver, demand)
    }

    fn apply(&self, slot: &mut AgentSlot, agent: &AgentKey, material: &AgentMaterial) {
        let native_changed = material.native_thread_usage.is_some()
            && material.native_thread_usage != slot.native_usage;
        if native_changed && let Some(usage) = &material.native_thread_usage {
            slot.native_usage = Some(Arc::clone(usage));
        }
        if !material.exists && material.committed_revision == 0 {
            // A first empty query leaves the unobserved live baseline in memory.
            slot.refreshed = true;
            let health = slot.health.clone();
            slot.health.read_failed = false;
            slot.health.gaps_stale = material.gaps_stale;
            let gaps_changed = slot.committed.admission_gaps != material.admission_gaps;
            slot.committed.admission_gaps = material.admission_gaps.clone();
            if material.gaps_stale {
                slot.read_retry_at = Some(Instant::now() + Duration::from_millis(50));
            }
            if health != slot.health || native_changed || gaps_changed {
                self.publish(slot, agent, true);
            }
            return;
        }
        let completed_run = material.completed.as_ref().and_then(|latest| {
            Some(CompletedRun {
                kind: latest.kind,
                instance_id: latest.instance_id.clone()?,
                run_id: latest.observation.correlation.run_id.clone()?,
            })
        });
        slot.committed.latest_acp_generation = material.latest_acp_generation.clone();
        slot.committed.last_completed = material
            .completed
            .as_ref()
            .map(|latest| CompletedStatistics::from_terminal(&latest.observation));
        slot.committed.revision = material.committed_revision;
        slot.committed.totals = material.totals;
        slot.committed.statistics_gap = committed_gap(material);
        slot.committed.admission_gaps = material.admission_gaps.clone();
        slot.committed.cost = material.cost.clone();
        slot.health.read_failed = false;
        slot.health.gaps_stale = material.gaps_stale;
        slot.refreshed = true;
        if material.gaps_stale {
            slot.read_retry_at = Some(Instant::now() + Duration::from_millis(50));
        }
        if let (Some(active), Some(run)) = (slot.live.active().cloned(), completed_run.as_ref())
            && run.covers(&active.instance_id, &active.run_id)
        {
            // 该 run 的终态已提交：前台 live 结束，last_completed 保持最近有效指标。
            slot.live
                .finish_attempt(active.instance_id.as_str(), active.run_id.as_str());
        }
        slot.committed.completed_run = completed_run;
        self.publish(slot, agent, true);
    }

    /// 根据各 Agent 的绝对水位更新健康状态。即使全局通知被合并，也能定位变化的成员。
    fn sync_progress(&self, slot: &mut AgentSlot) -> bool {
        let processed = self.calls.processed_ticket();
        let progress = self.calls.agent_progress(&slot.storage_key);
        let pending =
            progress.admitted > processed || progress.committed_revision > slot.loaded_commit;
        if progress.gap {
            slot.health.mark(StatisticsGapKind::StatisticsGap);
        }
        slot.health.statistics_pending = pending;
        progress.committed_revision > slot.loaded_commit
    }

    pub(super) fn take_dirty(&self) -> Vec<AgentKey> {
        let mut slots = self.lock();
        slots.retain(|_, slot| slot.retainable());
        slots
            .iter_mut()
            .filter_map(|(agent, slot)| {
                slot.release_expired_thread_usage();
                let health = slot.health.clone();
                let dirty = self.sync_progress(slot);
                if health != slot.health {
                    self.publish(slot, agent, true);
                }
                let native_baseline = slot.native_observed()
                    && slot.native_usage.is_none()
                    && slot.read_retry_at.is_none();
                let retry_due = slot.native_observed()
                    && slot.read_retry_at.is_some_and(|at| at <= Instant::now());
                (slot.observed() && (dirty || native_baseline || retry_due)).then(|| agent.clone())
            })
            .collect()
    }

    pub(super) fn next_read_retry(
        &self,
        refreshing: &std::collections::HashSet<AgentKey>,
    ) -> Option<Instant> {
        self.lock()
            .iter()
            .filter(|(agent, slot)| slot.native_observed() && !refreshing.contains(*agent))
            .filter_map(|(_, slot)| slot.read_retry_at)
            .min()
    }

    /// 查询使用同一槽与已提交水位，且可以重试之前失败的读取。
    pub(super) fn current(&self, agent: &AgentKey) -> Option<(Arc<AgentStatisticsSnapshot>, bool)> {
        let mut slots = self.lock();
        let slot = slots.get_mut(agent)?;
        let health = slot.health.clone();
        let dirty = self.sync_progress(slot);
        let unobserved_context_changed = !slot.observed()
            && slot
                .published
                .as_ref()
                .and_then(|value| value.context.as_ref())
                != slot.context.map(ContextState::snapshot).as_ref();
        if health != slot.health || unobserved_context_changed {
            self.publish(slot, agent, true);
        }
        let snapshot = slot.published.as_ref()?.clone();
        let needs_read = !slot.refreshed || slot.health.read_failed || dirty;
        Some((snapshot, needs_read))
    }

    /// Live 节流发布；返回最近一个待刷新槽还需要等待的时间。
    pub(super) fn publish_live(&self) -> Option<Duration> {
        let now = Instant::now();
        let mut slots = self.lock();
        let mut next: Option<Duration> = None;
        for (agent, slot) in slots.iter_mut() {
            if !slot.live_dirty || !slot.observed() {
                slot.live_dirty = false;
                continue;
            }
            let since = slot
                .last_live_publish
                .map_or(LIVE_PUBLISH_INTERVAL, |at| now - at);
            if since >= LIVE_PUBLISH_INTERVAL {
                self.publish(slot, agent, false);
                slot.live_dirty = false;
                continue;
            }
            slot.flush_due = true;
            let wait = LIVE_PUBLISH_INTERVAL - since;
            next = Some(next.map_or(wait, |earlier| earlier.min(wait)));
        }
        next
    }

    /// 节流窗口结束：补发最后状态，保证最终 live 值不丢。
    pub(super) fn flush_due(&self) {
        let mut slots = self.lock();
        for (agent, slot) in slots.iter_mut() {
            if slot.flush_due && slot.observed() {
                self.publish(slot, agent, true);
            }
            slot.flush_due = false;
        }
    }

    /// 关闭前仍有观察者的槽需要读取最后一份已提交材料。
    pub(super) fn settle(&self) -> Vec<AgentKey> {
        self.lock()
            .iter()
            .filter(|(_, slot)| slot.observed())
            .map(|(agent, _)| agent.clone())
            .collect()
    }

    /// 关闭：结束全部 live 状态并发最后快照，随后释放槽让订阅流自然结束。
    pub(super) fn close(&self) {
        let mut slots = self.lock();
        for (agent, slot) in slots.iter_mut() {
            slot.live.end_execution();
            self.publish(slot, agent, true);
        }
        slots.clear();
    }

    fn publish(&self, slot: &mut AgentSlot, agent: &AgentKey, immediate: bool) {
        if !immediate
            && slot
                .last_live_publish
                .is_some_and(|at| at.elapsed() < LIVE_PUBLISH_INTERVAL)
        {
            slot.flush_due = true;
            return;
        }
        let now = unix_seconds();
        let mut snapshot = slot.snapshot(agent, &self.owner_epoch, now);
        let unchanged = slot.published.as_ref().is_some_and(|published| {
            published.committed_revision == snapshot.committed_revision
                && published.active == snapshot.active
                && published.context == snapshot.context
                && published.last_completed == snapshot.last_completed
                && published.latest_acp_generation == snapshot.latest_acp_generation
                && published.totals == snapshot.totals
                && published.costs == snapshot.costs
                && published.health == snapshot.health
        });
        let native = slot
            .native_thread
            .as_ref()
            .zip(slot.native_usage.as_ref())
            .filter(|(demand, _)| demand.strong_count() > 0);
        let same_native_usage = match (&*slot.watch.borrow(), native) {
            (Publication::Snapshot(_, None), None) => true,
            (Publication::Snapshot(_, Some(previous)), Some((demand, usage))) => {
                previous.demand.ptr_eq(demand) && previous.value == *usage
            }
            _ => false,
        };
        if unchanged && same_native_usage {
            return;
        }
        slot.revision += 1;
        snapshot.revision = slot.revision;
        let snapshot = Arc::new(snapshot);
        slot.published = Some(Arc::clone(&snapshot));
        slot.flush_due = false;
        slot.last_live_publish = Some(Instant::now());
        slot.watch.send_replace(Publication::Snapshot(
            snapshot,
            native.map(|(demand, value)| NativeUsage {
                demand: demand.clone(),
                value: value.clone(),
            }),
        ));
    }

    /// 返回事务内的身份存在性，供订阅基线与冷查询使用同一套身份判断。
    pub(super) async fn refresh(&self, agent: &AgentKey) -> anyhow::Result<bool> {
        self.refresh_slot(agent, false).await
    }

    pub(super) async fn refresh_observed(&self, agent: &AgentKey) -> anyhow::Result<bool> {
        self.refresh_slot(agent, true).await
    }

    async fn refresh_slot(&self, agent: &AgentKey, observed: bool) -> anyhow::Result<bool> {
        loop {
            if let Some(exists) = self
                .refresh_scoped(agent, observed, |native| {
                    self.read_scoped_material(agent, native)
                })
                .await?
            {
                return Ok(exists);
            }
        }
    }

    #[cfg(test)]
    pub(super) async fn refresh_with(
        &self,
        agent: &AgentKey,
        read: impl Future<Output = anyhow::Result<AgentMaterial>>,
    ) -> anyhow::Result<bool> {
        self.refresh_scoped(agent, false, |_| read)
            .await
            .map(Option::unwrap_or_default)
    }

    async fn refresh_scoped<F>(
        &self,
        agent: &AgentKey,
        observed: bool,
        read: impl FnOnce(Option<NativeRead>) -> F,
    ) -> anyhow::Result<Option<bool>>
    where
        F: Future<Output = anyhow::Result<AgentMaterial>>,
    {
        let Some(refresh_lock) = self.lock().get(agent).map(|slot| slot.refresh_lock.clone())
        else {
            return Ok(Some(false));
        };
        // 先取得本槽的发布权，再启动读事务。同一终态的补证或费用变化也按快照顺序生效。
        let _guard = refresh_lock.lock().await;
        let native = {
            let slots = self.lock();
            let Some(slot) = slots.get(agent).filter(|slot| {
                Arc::ptr_eq(&slot.refresh_lock, &refresh_lock) && (!observed || slot.observed())
            }) else {
                return Ok(Some(false));
            };
            slot.native_read()
        };
        // Capture the watermark before starting the read. A commit during the read stays dirty.
        let commit = self
            .calls
            .agent_progress(&storage_key(agent)?)
            .committed_revision;
        if observed {
            let slots = self.lock();
            if let Some(slot) = slots.get(agent)
                && Arc::ptr_eq(&slot.refresh_lock, &refresh_lock)
                && slot.refreshed
                && slot.loaded_commit >= commit
                && !slot.health.read_failed
                && (native.is_none() || slot.native_usage.is_some())
            {
                return Ok(Some(slot.committed.revision > 0));
            }
        }
        let result = read(native.clone()).await;
        let mut slots = self.lock();
        // 删除或释放后即使同键已重新建槽，旧读取的成功和失败都只属于原槽。
        if let Some(slot) = slots.get_mut(agent)
            && Arc::ptr_eq(&slot.refresh_lock, &refresh_lock)
        {
            if !slot.accepts_read(native.as_ref()) {
                return Ok(None);
            }
            slot.loaded_commit = result
                .as_ref()
                .map_or(commit, |material| material.committed_revision);
            self.sync_progress(slot);
            match &result {
                Ok(material) => {
                    slot.read_retry_at = None;
                    self.apply(slot, agent, material);
                }
                Err(_) => {
                    slot.health.mark(StatisticsGapKind::ReadFailed);
                    if native.is_some() {
                        slot.read_retry_at = Some(Instant::now() + Duration::from_secs(1));
                    }
                    self.publish(slot, agent, true);
                }
            }
        }
        result.map(|material| Some(material.exists))
    }
}

fn committed_gap(material: &AgentMaterial) -> bool {
    material.usage_overflow
        || material.cost_source_gap
        || !material.admission_gaps.is_empty()
        || material.cost.standard.coverage.arithmetic_gap
        || material.cost.actual.coverage.arithmetic_gap
}

/// 冷查询：没有槽时直接从读事务材料构建快照；`revision` 为 0，不建立缓存。
pub(super) fn cold_snapshot(
    agent: &AgentKey,
    owner_epoch: &str,
    material: &AgentMaterial,
) -> AgentStatisticsSnapshot {
    let now = unix_seconds();
    AgentStatisticsSnapshot {
        agent: agent.clone(),
        owner_epoch: owner_epoch.to_owned(),
        revision: 0,
        committed_revision: material.committed_revision,
        updated_at: now,
        active: None,
        context: None,
        latest_acp_generation: material.latest_acp_generation.clone(),
        last_completed: material
            .completed
            .as_ref()
            .map(|latest| CompletedStatistics::from_terminal(&latest.observation)),
        totals: material.totals,
        costs: material.cost.clone(),
        health: StatisticsHealth {
            statistics_gap: committed_gap(material),
            gaps_stale: material.gaps_stale,
            admission_gaps: material.admission_gaps.clone(),
            ..StatisticsHealth::default()
        },
    }
}

/// 供调用方在刷新前判断是否需要读取；`AgentKey` 到账本身份的唯一转换点。
pub(super) fn storage_key(agent: &AgentKey) -> Result<CallAgentKey, anyhow::Error> {
    CallAgentKey::new(agent.session_id.as_str(), agent.agent_id.as_str())
}

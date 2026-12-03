//! 每个 Agent 至多一个可变 reducer 槽：Live 差分、已提交材料的缓存、订阅发布与脏标记。
//!
//! 槽内的已提交部分永远只是数据库的缓存：刷新时在同一读事务内读出材料再发布，
//! revision 随每次材料变化推进；没有观察者时只记 dirty、不读库，空闲槽整体释放。
//! 终态、错误、删除立即发布，Live 合并并最多每 100ms 发布一次，最后状态不丢。

use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering as AtomicOrdering};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, Instant};

#[cfg(test)]
use pl_studio_statistics::ActiveStatistics;
use pl_studio_statistics::{
    AgentCostSummary, AgentKey, AgentStatisticsSnapshot, AgentUsageTotals, CompletedStatistics,
    ContextObservation, ContextStatistics, CostObservation, CostSource, LiveIgnoredReason,
    LiveObservation, LiveRateReducer, LiveSampleOutcome, StatisticsGapKind, StatisticsHealth,
    StatisticsRecordKind,
};
use tokio::sync::watch;

use crate::studio::storage::calls::{AgentCostMaterial, AgentMaterial, CallAgentKey, CallsStore};
use crate::studio::unix_seconds;

/// 同一 Agent 的 Live 快照最少发布间隔；终态/错误/删除不受节流。
pub(super) const LIVE_PUBLISH_INTERVAL: Duration = Duration::from_millis(100);

/// 槽向订阅者发布的最新值；`Deleted` 之后流结束。
#[derive(Clone)]
pub(super) enum Publication {
    Snapshot(Arc<AgentStatisticsSnapshot>),
    Deleted(u64),
}

/// 最近一次读事务得到的已提交材料。
#[derive(Debug, Default, Clone, PartialEq)]
struct Committed {
    totals: AgentUsageTotals,
    cost: AgentCostSummary,
    last_completed: Option<CompletedStatistics>,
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
            revision: 0,
            refreshed: false,
            published: Some(Arc::new(AgentStatisticsSnapshot::empty(
                agent.clone(),
                owner_epoch,
                unix_seconds(),
            ))),
            watch: watch::channel(Publication::Snapshot(Arc::new(
                AgentStatisticsSnapshot::empty(agent.clone(), owner_epoch, unix_seconds()),
            )))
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
            updated_at: now,
            active: self.live.active().cloned(),
            context: self.context.map(ContextState::snapshot),
            last_completed: self.committed.last_completed.clone(),
            totals: self.committed.totals,
            cost: self.committed.cost.clone(),
            health: self.health,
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
}

impl AgentProjection {
    pub(super) fn new(calls: CallsStore, owner_epoch: String) -> Self {
        Self {
            calls,
            owner_epoch,
            slots: Mutex::new(HashMap::new()),
            reads: AtomicU64::new(0),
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
        let key = storage_key(agent)?;
        self.reads.fetch_add(1, AtomicOrdering::AcqRel);
        self.calls.read_agent_material(&key).await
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
        submit: impl FnOnce() -> Result<T, pl_studio_statistics::StatisticsAdmissionError>,
    ) -> Result<T, pl_studio_statistics::StatisticsAdmissionError> {
        let slots = self.lock();
        if slots.get(agent).and_then(|slot| slot.instance.as_deref()) != Some(instance_id) {
            return Err(pl_studio_statistics::StatisticsAdmissionError::Closed);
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
        let mut slots = self.lock();
        let slot = slots
            .entry(agent.clone())
            .or_insert_with(|| AgentSlot::new(agent, &self.owner_epoch, ""));
        let receiver = slot.watch.subscribe();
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
        receiver
    }

    fn apply(&self, slot: &mut AgentSlot, agent: &AgentKey, material: &AgentMaterial) {
        if !material.exists {
            // 已知但尚无账本行，或删除通知尚未到达。读成功可恢复健康标记，保留最后已知材料。
            slot.refreshed = true;
            slot.health.read_failed = false;
            if slot
                .published
                .as_ref()
                .is_some_and(|snapshot| snapshot.health != slot.health)
            {
                self.publish(slot, agent, true);
            }
            return;
        }
        let mut overflow = false;
        let (totals, cost) = fold_material(&material.totals, &material.cost, &mut overflow);
        if overflow {
            slot.health.mark(StatisticsGapKind::Overflow);
        }
        let mut completed_run = None;
        if let Some(latest) = &material.completed {
            completed_run = latest
                .instance_id
                .clone()
                .zip(latest.observation.correlation.run_id.clone())
                .map(|(instance_id, run_id)| CompletedRun {
                    kind: latest.kind,
                    instance_id,
                    run_id,
                });
            match &slot.committed.last_completed {
                Some(current) => {
                    if current.superseded_by(&latest.observation) {
                        slot.committed.last_completed =
                            Some(CompletedStatistics::from_terminal(&latest.observation));
                    }
                }
                None => {
                    slot.committed.last_completed =
                        Some(CompletedStatistics::from_terminal(&latest.observation))
                }
            }
        }
        slot.committed.totals = totals;
        slot.committed.cost = cost;
        slot.health.read_failed = false;
        slot.refreshed = true;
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
        let pending = progress.admitted > processed || progress.committed > slot.loaded_commit;
        if progress.gap {
            slot.health.mark(StatisticsGapKind::StatisticsGap);
        }
        slot.health.statistics_pending = pending;
        progress.committed > slot.loaded_commit
    }

    pub(super) fn take_dirty(&self) -> Vec<AgentKey> {
        let mut slots = self.lock();
        slots.retain(|_, slot| slot.retainable());
        slots
            .iter_mut()
            .filter_map(|(agent, slot)| {
                let health = slot.health;
                let dirty = self.sync_progress(slot);
                if health != slot.health {
                    self.publish(slot, agent, true);
                }
                (slot.observed() && dirty).then(|| agent.clone())
            })
            .collect()
    }

    /// 查询使用同一槽与已提交水位，且可以重试之前失败的读取。
    pub(super) fn current(&self, agent: &AgentKey) -> Option<(Arc<AgentStatisticsSnapshot>, bool)> {
        let mut slots = self.lock();
        let slot = slots.get_mut(agent)?;
        let health = slot.health;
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
            published.active == snapshot.active
                && published.context == snapshot.context
                && published.last_completed == snapshot.last_completed
                && published.totals == snapshot.totals
                && published.cost == snapshot.cost
                && published.health == snapshot.health
        });
        if unchanged {
            return;
        }
        slot.revision += 1;
        snapshot.revision = slot.revision;
        let snapshot = Arc::new(snapshot);
        slot.published = Some(Arc::clone(&snapshot));
        slot.flush_due = false;
        slot.last_live_publish = Some(Instant::now());
        slot.watch.send_replace(Publication::Snapshot(snapshot));
    }

    /// 返回事务内的身份存在性，供订阅基线与冷查询使用同一套身份判断。
    pub(super) async fn refresh(&self, agent: &AgentKey) -> anyhow::Result<bool> {
        self.refresh_with(agent, self.read_material(agent)).await
    }

    pub(super) async fn refresh_with(
        &self,
        agent: &AgentKey,
        read: impl Future<Output = anyhow::Result<AgentMaterial>>,
    ) -> anyhow::Result<bool> {
        let Some(refresh_lock) = self.lock().get(agent).map(|slot| slot.refresh_lock.clone())
        else {
            return Ok(false);
        };
        // 先取得本槽的发布权，再启动读事务。同一终态的补证或费用变化也按快照顺序生效。
        let _guard = refresh_lock.lock().await;
        // Capture the watermark before starting the read. A commit during the read stays dirty.
        let commit = self.calls.agent_progress(&storage_key(agent)?).committed;
        let result = read.await;
        let mut slots = self.lock();
        // 删除或释放后即使同键已重新建槽，旧读取的成功和失败都只属于原槽。
        if let Some(slot) = slots.get_mut(agent)
            && Arc::ptr_eq(&slot.refresh_lock, &refresh_lock)
        {
            slot.loaded_commit = commit;
            self.sync_progress(slot);
            match &result {
                Ok(material) => self.apply(slot, agent, material),
                Err(_) => {
                    slot.health.mark(StatisticsGapKind::ReadFailed);
                    self.publish(slot, agent, true);
                }
            }
        }
        result.map(|material| material.exists)
    }
}

/// 把一次读事务的材料折叠为快照字段；溢出只标记，不饱和、不猜测。
pub(super) fn fold_material(
    totals: &crate::studio::storage::calls::AgentTotalsRow,
    cost: &AgentCostMaterial,
    overflow: &mut bool,
) -> (AgentUsageTotals, AgentCostSummary) {
    let mut usage = AgentUsageTotals::default();
    for terminal in &totals.acp_terminals {
        if usage.record(terminal).is_err() {
            *overflow = true;
        }
    }
    for thread in &totals.native_threads {
        record_native_thread(&mut usage, thread, overflow);
    }
    let mut summary = AgentCostSummary::default();
    for row in &cost.rows {
        if let Some(native) = row.native_estimated
            && summary
                .record_terminal(Some(&CostObservation {
                    amount: Some(native),
                    currency: row.currency.clone(),
                    source: CostSource::PriceEstimate,
                }))
                .is_err()
        {
            *overflow = true;
        }
        if let (Some(attributed), Some(lifetime)) = (row.acp_attributed, row.acp_lifetime)
            && summary
                .record_acp_attributed(&row.currency, attributed, lifetime)
                .is_err()
        {
            *overflow = true;
        }
        if row.acp_incomplete {
            summary.mark_partial(&row.currency);
        }
    }
    if cost.native_unpriced {
        // 累计摘要只保留"存在未定价调用"的标记；它至少是一条没有费用的终态。
        for row in &cost.rows {
            if row.native_estimated.is_some() {
                summary.mark_partial(&row.currency);
            }
        }
        match summary.observations_without_cost.checked_add(1) {
            Some(count) => summary.observations_without_cost = count,
            None => *overflow = true,
        }
    }
    match summary
        .observations_without_cost
        .checked_add(cost.acp_terminals_without_cost)
    {
        Some(count) => summary.observations_without_cost = count,
        None => *overflow = true,
    }
    (usage, summary)
}

/// Native 线程累计用量：全部是实测 API 报告；用量不完整的调用让计数成为已知部分。
fn record_native_thread(
    usage: &mut AgentUsageTotals,
    thread: &any_agent::thread::UsageSummary,
    overflow: &mut bool,
) {
    let totals = &thread.totals;
    let calls = totals.inference_count;
    let complete = !thread.diagnostics.legacy_unknown
        && !thread.diagnostics.legacy_incomplete
        && !thread.diagnostics.counts_overflowed
        && thread.diagnostics.incomplete_calls == 0
        && thread.diagnostics.missing_calls == 0
        && thread.diagnostics.partial_calls == 0
        && thread.diagnostics.invalid_calls == 0;
    let measured = &mut usage.measured;
    let mut record = |counter: &mut pl_studio_statistics::KnownCounter,
                      value: u64,
                      name: pl_studio_statistics::StatisticsCounter| {
        let result = counter.record((calls > 0).then_some(value), name);
        if result.is_err() {
            *overflow = true;
        } else if calls > 0 && !complete {
            counter.completeness = pl_studio_statistics::Completeness::Partial;
        }
    };
    record(
        &mut measured.input_tokens,
        totals.prompt_tokens,
        pl_studio_statistics::StatisticsCounter::InputTokens,
    );
    record(
        &mut measured.output_tokens,
        totals.completion_tokens,
        pl_studio_statistics::StatisticsCounter::OutputTokens,
    );
    record(
        &mut measured.cache_read_tokens,
        totals.cached_prompt_tokens,
        pl_studio_statistics::StatisticsCounter::CacheReadTokens,
    );
    record(
        &mut measured.cache_write_tokens,
        totals.cache_write_tokens,
        pl_studio_statistics::StatisticsCounter::CacheWriteTokens,
    );
    record(
        &mut measured.reasoning_tokens,
        totals.reasoning_tokens,
        pl_studio_statistics::StatisticsCounter::ReasoningTokens,
    );
    for outcome in &thread.diagnostics.by_outcome {
        let target = match outcome.outcome {
            any_agent::usage::UsageOutcome::Succeeded => &mut usage.native_api_attempts.succeeded,
            any_agent::usage::UsageOutcome::Failed => &mut usage.native_api_attempts.failed,
            any_agent::usage::UsageOutcome::Cancelled => &mut usage.native_api_attempts.cancelled,
            any_agent::usage::UsageOutcome::Rejected
            | any_agent::usage::UsageOutcome::Interrupted => &mut usage.native_api_attempts.unknown,
        };
        match target.checked_add(outcome.calls) {
            Some(sum) => *target = sum,
            None => *overflow = true,
        }
    }
}

/// 冷查询：没有槽时直接从读事务材料构建快照；`revision` 为 0，不建立缓存。
pub(super) fn cold_snapshot(
    agent: &AgentKey,
    owner_epoch: &str,
    material: &AgentMaterial,
) -> AgentStatisticsSnapshot {
    let now = unix_seconds();
    if !material.exists {
        return AgentStatisticsSnapshot::empty(agent.clone(), owner_epoch, now);
    }
    let mut overflow = false;
    let (totals, cost) = fold_material(&material.totals, &material.cost, &mut overflow);
    let mut health = StatisticsHealth::default();
    if overflow {
        health.mark(StatisticsGapKind::Overflow);
    }
    AgentStatisticsSnapshot {
        agent: agent.clone(),
        owner_epoch: owner_epoch.to_owned(),
        revision: 0,
        updated_at: now,
        active: None,
        context: None,
        last_completed: material
            .completed
            .as_ref()
            .map(|latest| CompletedStatistics::from_terminal(&latest.observation)),
        totals,
        cost,
        health,
    }
}

/// 供调用方在刷新前判断是否需要读取；`AgentKey` 到账本身份的唯一转换点。
pub(super) fn storage_key(agent: &AgentKey) -> Result<CallAgentKey, anyhow::Error> {
    CallAgentKey::new(agent.session_id.as_str(), agent.agent_id.as_str())
}

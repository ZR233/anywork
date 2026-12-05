//! 全局模型性能/费用的产品投影；由唯一的 [`super::StatisticsService`] 持有。
//!
//! 会话 history.sqlite 的原子提交拥有累计用量与费用；calls.sqlite 只保存带 revision 的
//! 绝对统计投影和最多 3000 条性能摘要。调用正文位于有保留期限的 JSONL，日志淘汰不改变
//! 会话统计。SQLite 主键校验账本身份，执行恢复不依赖调用日志。
//!
//! 投影经 typed product topic 对外发布，进程内缓存修订号与更新时间。
//! 执行恢复（`load_cache`）只读取产品对象
//! 缓存，完全不读取调用库。
//!
//! 这里只保留原有全局算法、feed 与 cache：按 Agent 的快照、Live reducer 与订阅在
//! [`super::agent_projection`]，本模块不读取按 Agent 的材料，也不成为第二个统计 owner。
//!
//! 展示投影只由明确的前进点建立：startup 初始化、每秒合并的计费材料/状态变化、
//! 归档/恢复命令及关闭时的最终读取。全局性能与逐 root 会话费用由同一统计服务分别发布
//! （作用域 revision 按 root 独立单调，含清除与淘汰）；
//! 查询（snapshot/session_costs_snapshot/published_session_costs）只读已发布值：不写库、
//! 不推进 revision、不扫描补建作用域、不发事件。
//!
//! 同一 `StatisticsService` 持有投影、缓存和 feed publisher；`request_close`/`close` 只由统计服务在关机编排中调用。

mod cache;
#[cfg(test)]
mod refresh_tests;

use cache::PerformanceCache;
use std::collections::{BTreeMap, BTreeSet};
use std::sync::{Arc, Mutex};

use crate::{InferenceModelObservation, ModelMatchState};
use pl_studio_statistics::{
    StatisticsFeed, StatisticsPublisher, StudioModelPerformanceEffortSummary,
    StudioModelPerformanceSample, StudioModelPerformanceSnapshot, StudioModelPerformanceSummary,
};

use crate::studio::storage::calls::{
    CallsMaterialVersions, PerformanceSampleRow, PerformanceSummaryRow, PurposeCostRollup,
    SessionCostRollup, StatisticsReadRequest,
};
use crate::studio::{ProductEventBus, StudioStore, unix_seconds};
use crate::{PureError, StudioSessionCostSnapshot, StudioSessionCostsState};

/// 作用域费用缓存的条目上限；超限时优先淘汰已清除（`cost == None`）的最旧条目。
const SCOPED_COST_LIMIT: usize = 256;
const PROJECTION_REFRESH_INTERVAL: std::time::Duration = std::time::Duration::from_secs(1);
// Up to one global read and three root reads per retry pass. Once a pass
// spends its budget, let the next tick continue from the last attempted root.
const RESTORE_READS_PER_TICK: usize = 3;
const RETRY_PASS_BUDGET: std::time::Duration = std::time::Duration::from_millis(250);

#[derive(Clone)]
pub(crate) struct GlobalStatisticsProjection {
    cache: Arc<PerformanceCache>,
    store: StudioStore,
    product_events: ProductEventBus,
    /// Only external owners retain this cancellation/join owner. The observer's working clone
    /// carries None, so it cannot keep its own lifetime guard alive.
    observer: Option<Arc<PerformanceObserver>>,
    /// 串行化投影建立：调用库读取、提交与发布在同 owner 内按序完成。
    project_lock: Arc<tokio::sync::Mutex<()>>,
    /// 已发布的展示投影：全局性能与逐 root 费用同一次发布原子可见。
    published: Arc<tokio::sync::Mutex<PublishedProjection>>,
    /// Same-owner latest-value source for the independent GUI feed.
    statistics: StatisticsPublisher,
}

/// 当前已发布的展示投影；查询路径只 clone，不推进。
struct PublishedProjection {
    material_versions: Option<CallsMaterialVersions>,
    /// Failed requested categories are cleared only by adopting those actually read materials.
    failed_reads: StatisticsReadRequest,
    failed_material_versions: CallsMaterialVersions,
    pending_restores: BTreeSet<String>,
    global: StudioModelPerformanceSnapshot,
    native_summaries: Vec<StudioModelPerformanceSummary>,
    /// 费用发布水位独立于全局统计；跨缓存淘汰仍给每个 root 单调的展示版本。
    scoped_revision: u64,
    scoped_updated_at: i64,
    /// 每个 root 会话的作用域费用发布状态；revision 按 root 独立单调，互不覆盖。
    scoped: BTreeMap<String, ScopedCostEntry>,
}

impl PublishedProjection {
    fn update_directory_cost(
        &mut self,
        root: &str,
        cost: Option<StudioSessionCostSnapshot>,
        failed: bool,
    ) -> Option<StudioSessionCostsState> {
        if cost.is_none() && !failed && !self.scoped.contains_key(root) {
            return None;
        }
        let pending = self.global.statistics_pending;
        let gap = self.global.statistics_gap;
        let read_failed = self.global.read_failed || failed;
        let entry = self
            .scoped
            .entry(root.to_owned())
            .or_insert(ScopedCostEntry {
                revision: self.scoped_revision,
                updated_at: self.scoped_updated_at,
                statistics_pending: pending,
                statistics_gap: gap,
                read_failed: self.global.read_failed,
                cost: None,
            });
        if !entry.differs(pending, gap, read_failed, cost.as_ref()) {
            return None;
        }
        self.scoped_revision = self.scoped_revision.saturating_add(1);
        entry.update(self.scoped_revision, pending, gap, read_failed);
        self.scoped_updated_at = entry.updated_at;
        entry.cost = cost;
        Some(entry.state(root))
    }
}

/// 一次调用库投影读取得到的完整事实：全局性能与各 root 会话费用。
struct PerformanceProjection {
    performance: Option<PerformanceMaterial>,
    session_costs: Option<Vec<StudioSessionCostSnapshot>>,
    versions: CallsMaterialVersions,
}

#[derive(Debug)]
struct ProjectionReadFailure {
    request: StatisticsReadRequest,
    versions: CallsMaterialVersions,
    error: PureError,
}

struct PerformanceMaterial {
    summaries: Vec<StudioModelPerformanceSummary>,
    native_summaries: Vec<StudioModelPerformanceSummary>,
    history: Vec<StudioModelPerformanceSample>,
}

struct PerformanceObserver {
    stopping: tokio_util::sync::CancellationToken,
    task: Mutex<Option<tokio::task::JoinHandle<()>>>,
}

impl Drop for PerformanceObserver {
    fn drop(&mut self) {
        self.stopping.cancel();
    }
}

/// 单个 root 的作用域费用发布状态。
#[derive(Debug, Clone)]
struct ScopedCostEntry {
    revision: u64,
    updated_at: i64,
    statistics_pending: bool,
    statistics_gap: bool,
    read_failed: bool,
    cost: Option<StudioSessionCostSnapshot>,
}

impl ScopedCostEntry {
    fn differs(
        &self,
        pending: bool,
        gap: bool,
        read_failed: bool,
        cost: Option<&StudioSessionCostSnapshot>,
    ) -> bool {
        self.statistics_pending != pending
            || self.statistics_gap != gap
            || self.read_failed != read_failed
            || self.cost.as_ref() != cost
    }

    fn update(&mut self, revision: u64, pending: bool, gap: bool, read_failed: bool) {
        self.revision = revision;
        self.updated_at = unix_seconds();
        self.statistics_pending = pending;
        self.statistics_gap = gap;
        self.read_failed = read_failed;
    }

    fn state(&self, root_thread_id: &str) -> StudioSessionCostsState {
        StudioSessionCostsState {
            root_thread_id: root_thread_id.to_owned(),
            revision: self.revision,
            updated_at: self.updated_at,
            statistics_pending: self.statistics_pending,
            statistics_gap: self.statistics_gap,
            read_failed: self.read_failed,
            cost: self.cost.clone(),
        }
    }
}

impl GlobalStatisticsProjection {
    pub(in crate::studio) fn new(
        store: StudioStore,
        product_events: ProductEventBus,
        owner_epoch: String,
    ) -> Self {
        let global = StudioModelPerformanceSnapshot::default();
        let statistics = StatisticsPublisher::new(owner_epoch, &global);
        Self {
            cache: Arc::new(PerformanceCache::default()),
            store,
            product_events,
            observer: Some(Arc::new(PerformanceObserver {
                stopping: tokio_util::sync::CancellationToken::new(),
                task: Mutex::new(None),
            })),
            project_lock: Arc::new(tokio::sync::Mutex::new(())),
            published: Arc::new(tokio::sync::Mutex::new(PublishedProjection {
                material_versions: None,
                failed_reads: StatisticsReadRequest {
                    costs: false,
                    performance: false,
                },
                failed_material_versions: CallsMaterialVersions::default(),
                pending_restores: BTreeSet::new(),
                global,
                native_summaries: Vec::new(),
                scoped_revision: 0,
                scoped_updated_at: 0,
                scoped: BTreeMap::new(),
            })),
            statistics,
        }
    }

    pub(crate) fn subscribe_statistics(&self) -> StatisticsFeed {
        self.statistics.subscribe()
    }

    /// 恢复固定上限缓存；不读取调用库，执行恢复不依赖 calls。
    pub(crate) async fn load_cache(&self) -> anyhow::Result<()> {
        if let Some(revision) = self.cache.load(&self.store).await? {
            self.published.lock().await.global.revision = revision;
        }
        Ok(())
    }

    /// Returns only the owner-published scoped costs required by the GUI bootstrap.
    ///
    /// This narrow read does not clone the global summaries or retained history and does not
    /// mutate revisions, scan calls storage, or publish events.
    pub(crate) async fn published_session_costs(&self) -> Vec<StudioSessionCostsState> {
        let published = self.published.lock().await;
        published
            .scoped
            .iter()
            .map(|(root, entry)| entry.state(root))
            .collect()
    }

    /// 全局模型性能快照（已发布值；不含按 root 会话费用）。
    pub(crate) async fn snapshot(&self) -> StudioModelPerformanceSnapshot {
        self.published.lock().await.global.clone()
    }

    /// Small read projection for model selection; never clones the retained sample history.
    pub(crate) async fn model_summary(
        &self,
        account: &str,
        model: &str,
    ) -> Option<(i64, StudioModelPerformanceSummary)> {
        let published = self.published.lock().await;
        published
            .native_summaries
            .iter()
            .find(|summary| summary.account_id == account && summary.model_id == model)
            .cloned()
            .map(|summary| (published.global.updated_at, summary))
    }

    /// 单个 root 会话的作用域费用基线；纯读已发布缓存。
    ///
    /// 未缓存 root 返回当前费用水位的空基线，不落缓存、不扫描调用库；即使清除条目
    /// 已被淘汰，也可覆盖客户端更旧的费用。flags 来自同一次已发布投影。
    pub(crate) async fn session_costs_snapshot(
        &self,
        root_thread_id: &str,
    ) -> StudioSessionCostsState {
        let published = self.published.lock().await;
        if let Some(entry) = published.scoped.get(root_thread_id) {
            return entry.state(root_thread_id);
        }
        ScopedCostEntry {
            revision: published.scoped_revision,
            updated_at: published.scoped_updated_at,
            statistics_pending: published.global.statistics_pending,
            statistics_gap: published.global.statistics_gap,
            read_failed: published.global.read_failed
                || published.pending_restores.contains(root_thread_id),
            cost: None,
        }
        .state(root_thread_id)
    }

    /// 在同一次 `published` 锁内原子采用一次投影的全局与作用域费用。
    ///
    /// 作用域真值未变化的 root 不提升 revision、不发事件；已发布过费用但不在最新投影
    /// 中的 root 被显式清除（`cost == None`），归档/删除对该作用域消费者可见。返回
    /// 已采用的全局快照与需要发布的作用域事实；typed topic 发布由调用方在锁外完成。
    async fn commit_projection(
        &self,
        projection: PerformanceProjection,
        flags: (bool, bool),
    ) -> (
        Option<StudioModelPerformanceSnapshot>,
        Vec<StudioSessionCostsState>,
    ) {
        let mut events = Vec::new();
        let mut published = self.published.lock().await;
        if projection.performance.is_some() {
            published.failed_reads.performance = false;
        }
        if projection.session_costs.is_some() {
            published.failed_reads.costs = false;
            published.pending_restores.clear();
        }
        let read_failed = published.failed_reads.performance || published.failed_reads.costs;
        let flags_changed = (
            published.global.statistics_pending,
            published.global.statistics_gap,
            published.global.read_failed,
        ) != (flags.0, flags.1, read_failed);
        let mut performance_changed = false;
        if let Some(material) = projection.performance {
            published.native_summaries = material.native_summaries;
            if published.global.summaries.as_ref() != &material.summaries {
                published.global.summaries = Arc::new(material.summaries);
                performance_changed = true;
            }
            if published.global.history.as_ref() != &material.history {
                published.global.history = Arc::new(material.history);
                performance_changed = true;
            }
        }
        let global_changed =
            published.material_versions.is_none() || performance_changed || flags_changed;
        let scoped_revision = published.scoped_revision.saturating_add(1);
        if global_changed {
            published.global.revision = published.global.revision.saturating_add(1);
            published.global.updated_at = unix_seconds();
            published.global.statistics_pending = flags.0;
            published.global.statistics_gap = flags.1;
            published.global.read_failed = read_failed;
        }
        published.material_versions = Some(projection.versions);
        if let Some(fresh) = projection.session_costs {
            let mut seen = std::collections::BTreeSet::new();
            for cost in fresh {
                let root = cost.root_thread_id.clone();
                seen.insert(root.clone());
                let entry =
                    published
                        .scoped
                        .entry(root.clone())
                        .or_insert_with(|| ScopedCostEntry {
                            revision: 0,
                            updated_at: 0,
                            statistics_pending: flags.0,
                            statistics_gap: flags.1,
                            read_failed,
                            cost: None,
                        });
                if entry.differs(flags.0, flags.1, read_failed, Some(&cost)) {
                    entry.update(scoped_revision, flags.0, flags.1, read_failed);
                    entry.cost = Some(cost);
                    events.push(entry.state(&root));
                }
            }
            for (root, entry) in &mut published.scoped {
                if !seen.contains(root) && entry.differs(flags.0, flags.1, read_failed, None) {
                    entry.cost = None;
                    entry.update(scoped_revision, flags.0, flags.1, read_failed);
                    events.push(entry.state(root));
                }
            }
            evict_cleared(&mut published);
        } else if flags_changed {
            let PublishedProjection {
                scoped,
                pending_restores,
                ..
            } = &mut *published;
            for (root, entry) in scoped {
                let read_failed = read_failed || pending_restores.contains(root);
                if entry.differs(flags.0, flags.1, read_failed, entry.cost.as_ref()) {
                    entry.update(scoped_revision, flags.0, flags.1, read_failed);
                    events.push(entry.state(root));
                }
            }
        }
        if flags_changed || !events.is_empty() {
            published.scoped_revision = scoped_revision;
            published.scoped_updated_at = unix_seconds();
        }
        let global = global_changed.then(|| published.global.clone());
        (global, events)
    }

    /// 读失败时在同一次 `published` 锁内原子标记全局与各 root：保留最后可用数据，
    /// 只显式标记失败与 flags；返回需要发布的作用域事实供锁外发布。
    async fn commit_read_failure(
        &self,
        pending: bool,
        gap: bool,
        request: StatisticsReadRequest,
    ) -> (
        Option<StudioModelPerformanceSnapshot>,
        Vec<StudioSessionCostsState>,
    ) {
        let mut events = Vec::new();
        let global = {
            let mut published = self.published.lock().await;
            published.failed_reads.performance |= request.performance;
            published.failed_reads.costs |= request.costs;
            let flags_changed = (
                published.global.statistics_pending,
                published.global.statistics_gap,
                published.global.read_failed,
            ) != (pending, gap, true);
            if !flags_changed {
                return (None, events);
            }
            let scoped_revision = published.scoped_revision.saturating_add(1);
            published.global.revision = published.global.revision.saturating_add(1);
            published.global.updated_at = unix_seconds();
            published.global.statistics_pending = pending;
            published.global.statistics_gap = gap;
            published.global.read_failed = true;
            for (root, entry) in published.scoped.iter_mut() {
                if entry.differs(pending, gap, true, entry.cost.as_ref()) {
                    entry.update(scoped_revision, pending, gap, true);
                    events.push(entry.state(root));
                }
            }
            if flags_changed || !events.is_empty() {
                published.scoped_revision = scoped_revision;
                published.scoped_updated_at = unix_seconds();
            }
            published.global.clone()
        };
        (Some(global), events)
    }

    fn statistics_flags(&self) -> (bool, bool) {
        let calls = self.store.calls();
        (
            calls.admitted_ticket() > calls.processed_ticket(),
            calls.statistics_gap(),
        )
    }

    /// Directory visibility is already committed, independently of the call ledger.
    pub(crate) async fn hide_directory_costs(
        &self,
        roots: &[String],
        require_persistence: bool,
    ) -> Result<(), PureError> {
        let _guard = self.project_lock.lock().await;
        let events = {
            let mut published = self.published.lock().await;
            let mut events = Vec::new();
            for root in roots {
                published.pending_restores.remove(root);
                if published.scoped.contains_key(root) {
                    events.extend(published.update_directory_cost(root, None, false));
                }
            }
            evict_cleared(&mut published);
            events
        };
        self.publish_changes(None, events);
        let result = self.persist_directory_change().await;
        if require_persistence {
            result
        } else {
            if let Err(error) = result {
                tracing::warn!(%error, "model performance cache persist failed");
            }
            Ok(())
        }
    }

    pub(crate) async fn restore_directory_costs(&self, root: &str) {
        let _guard = self.project_lock.lock().await;
        self.adopt_restored_cost(root).await;
        if let Err(error) = self.persist_directory_change().await {
            tracing::warn!(%error, "model performance cache persist failed");
        }
    }

    async fn persist_directory_change(&self) -> Result<(), PureError> {
        self.cache.advance();
        self.cache.persist(&self.store).await
    }

    fn session_is_visible(&self, root: &str) -> bool {
        self.store
            .catalog()
            .get_session(root)
            .is_some_and(|session| !session.archived)
    }

    async fn adopt_restored_cost(&self, root: &str) {
        let read = if self.session_is_visible(root) {
            Some(self.store.calls().read_session_cost_rollup(root).await)
        } else {
            None
        };
        let mut published = self.published.lock().await;
        let (cost, failed) = match read {
            // A directory commit can land while SQLite is reading.
            Some(Ok(rollup)) if self.session_is_visible(root) => {
                published.pending_restores.remove(root);
                (rollup.as_ref().map(session_cost_snapshot), false)
            }
            Some(Err(error)) if self.session_is_visible(root) => {
                if published.pending_restores.insert(root.to_owned()) {
                    tracing::warn!(%error, root, "restored session costs could not be read");
                }
                (None, true)
            }
            _ => {
                published.pending_restores.remove(root);
                (None, false)
            }
        };
        let event = published.update_directory_cost(root, cost, failed);
        evict_cleared(&mut published);
        drop(published);
        self.publish_changes(None, event);
    }

    async fn retry_reads(
        &self,
        cursor: &mut Option<String>,
        dirty: bool,
        stopping: &tokio_util::sync::CancellationToken,
    ) -> (bool, bool) {
        let started = tokio::time::Instant::now();
        let (failed_before, roots_before);
        {
            let _guard = self.project_lock.lock().await;
            let published = self.published.lock().await;
            failed_before = published.failed_reads;
            roots_before = published.pending_restores.len();
            drop(published);
            if !stopping.is_cancelled()
                && (dirty || failed_before.costs || failed_before.performance)
            {
                self.publish_locked_projection(failed_before.costs, failed_before.performance)
                    .await;
            }
        }
        let mut attempted = BTreeSet::new();
        for index in 0..RESTORE_READS_PER_TICK {
            // Give scoped reads a turn even if the global read spent the budget.
            if index > 0 && started.elapsed() >= RETRY_PASS_BUDGET {
                break;
            }
            // Recheck under the same lock as archive, restore and full adoption.
            let _guard = self.project_lock.lock().await;
            if stopping.is_cancelled() {
                break;
            }
            let next = {
                let published = self.published.lock().await;
                let pending = &published.pending_restores;
                cursor
                    .as_ref()
                    .and_then(|last| {
                        pending
                            .range::<String, _>((
                                std::ops::Bound::Excluded(last),
                                std::ops::Bound::Unbounded,
                            ))
                            .next()
                    })
                    .or_else(|| pending.first())
                    .cloned()
            };
            let Some(next) = next else { break };
            if !attempted.insert(next.clone()) {
                break;
            }
            self.adopt_restored_cost(&next).await;
            *cursor = Some(next);
        }
        let published = self.published.lock().await;
        let remaining = published.failed_reads.costs
            || published.failed_reads.performance
            || !published.pending_restores.is_empty();
        let progressed = (failed_before.costs && !published.failed_reads.costs)
            || (failed_before.performance && !published.failed_reads.performance)
            || published.pending_restores.len() < roots_before;
        (remaining, progressed)
    }

    async fn read_projection(
        &self,
        force_costs: bool,
        force_performance: bool,
    ) -> Result<PerformanceProjection, ProjectionReadFailure> {
        let calls = self.store.calls();
        let versions = calls.subscribe_materials().borrow().versions;
        let request = {
            let published = self.published.lock().await;
            let needs_costs = published
                .material_versions
                .is_none_or(|old| old.costs != versions.costs)
                && (!published.failed_reads.costs
                    || published.failed_material_versions.costs != versions.costs);
            let needs_performance = published
                .material_versions
                .is_none_or(|old| old.performance != versions.performance)
                && (!published.failed_reads.performance
                    || published.failed_material_versions.performance != versions.performance);
            StatisticsReadRequest {
                costs: force_costs || needs_costs,
                performance: force_performance || needs_performance,
            }
        };
        if !request.costs && !request.performance {
            return Ok(PerformanceProjection {
                performance: None,
                session_costs: None,
                versions,
            });
        }
        #[cfg(feature = "benchmarks")]
        self.store
            .calls()
            .observation()
            .increment(crate::studio::storage::calls::observation::Metric::MaterializedRefresh);
        let read = calls
            .read_statistics(request)
            .await
            .map_err(|error| ProjectionReadFailure {
                request,
                versions,
                error: memory_error(error),
            })?;
        let performance = match (read.history, read.summary, read.native_summary) {
            (Some(history), Some(summary), Some(native_summary)) => Some(PerformanceMaterial {
                summaries: summary_snapshots(&summary),
                native_summaries: summary_snapshots(&native_summary),
                history: history.iter().map(history_sample).collect(),
            }),
            (None, None, None) => None,
            _ => {
                return Err(ProjectionReadFailure {
                    request,
                    versions,
                    error: PureError::MemoryError("incomplete statistics material read".into()),
                });
            }
        };
        let session_costs = read.costs.map(|costs| {
            let archived = self.store.catalog().archived_session_ids();
            costs
                .iter()
                .filter(|cost| !archived.contains(&cost.root_thread_id))
                .map(session_cost_snapshot)
                .collect()
        });
        Ok(PerformanceProjection {
            performance,
            session_costs,
            versions,
        })
    }

    fn start_observer(&self) {
        let Some(observer) = &self.observer else {
            return;
        };
        if observer.stopping.is_cancelled() {
            return;
        }
        let Ok(handle) = tokio::runtime::Handle::try_current() else {
            return;
        };
        let mut slot = observer
            .task
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if slot.is_some() {
            return;
        }
        let mut progress = self.store.calls().subscribe_materials();
        let stopping = observer.stopping.clone();
        let mut owner = self.clone();
        owner.observer = None;
        let mut refresh = tokio::time::interval_at(
            tokio::time::Instant::now() + PROJECTION_REFRESH_INTERVAL,
            PROJECTION_REFRESH_INTERVAL,
        );
        refresh.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
        *slot = Some(handle.spawn(async move {
            let mut dirty = false;
            let mut cursor = None;
            let mut retry_after = tokio::time::Instant::now();
            let mut backoff = PROJECTION_REFRESH_INTERVAL;
            loop {
                tokio::select! {
                    () = stopping.cancelled() => break,
                    change = progress.changed() => {
                        if change.is_err() { break; }
                        dirty = true;
                    },
                    _ = refresh.tick() => {
                        let retry_due = tokio::time::Instant::now() >= retry_after && {
                            let state = owner.published.lock().await;
                            state.failed_reads.costs || state.failed_reads.performance
                                || !state.pending_restores.is_empty()
                        };
                        let materials_changed = std::mem::take(&mut dirty);
                        if materials_changed {
                            // A commit racing the read stays unseen for the next period.
                            let _observed = progress.borrow_and_update().clone();
                        }
                        if retry_due {
                            let (remaining, progressed) =
                                owner.retry_reads(&mut cursor, materials_changed, &stopping).await;
                            if progressed || !remaining {
                                backoff = PROJECTION_REFRESH_INTERVAL;
                            }
                            if remaining {
                                retry_after = tokio::time::Instant::now() + backoff;
                                if !progressed {
                                    backoff = (backoff * 2).min(std::time::Duration::from_secs(8));
                                }
                            } else {
                                retry_after = tokio::time::Instant::now();
                            }
                        } else if materials_changed {
                            owner.publish_projection().await;
                        }
                    },
                }
            }
        }));
    }

    pub(crate) async fn close(&self) -> anyhow::Result<()> {
        self.request_close();
        if let Some(observer) = &self.observer {
            let task = observer
                .task
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .take();
            if let Some(task) = task {
                task.await?;
            }
        }
        // Studio stops calls admission after the Thread writers drain. Join that writer
        // while its database is still open, then adopt the committed summaries and flags.
        let calls = self.store.calls();
        if let Err(error) = calls.join_stopped_writer().await {
            calls.mark_statistics_gap();
            tracing::warn!(%error, "failed to finish call statistics before final publication");
        }
        let _guard = self.project_lock.lock().await;
        let failed = self.published.lock().await.failed_reads;
        self.publish_locked_projection(failed.costs, failed.performance)
            .await;
        Ok(())
    }

    pub(crate) fn request_close(&self) {
        if let Some(observer) = &self.observer {
            observer.stopping.cancel();
        }
    }

    /// startup 在 `load_cache` 之后显式建立一次投影：已有调用事实立即成为最新首帧。
    ///
    /// 这是查询之外的前进点之一（startup 初始化 / 计费 durability 与 flags 变化 /
    /// 归档命令）；读取失败只影响展示 flags，不影响 runtime 启动。
    pub(crate) async fn initialize_projection(&self) {
        let _guard = self.project_lock.lock().await;
        self.start_observer();
        self.publish_locked_projection(true, true).await;
    }

    /// 把一次投影读取发布到两个领域：全局性能事件 + 逐 root 作用域费用事件。
    ///
    /// 调用库读取、提交与发布在同 owner 内经 `project_lock` 串行：较旧的异步读取
    /// 不可能晚于较新的读取提交而覆盖新事实。
    async fn publish_projection(&self) {
        let _guard = self.project_lock.lock().await;
        self.publish_locked_projection(false, false).await;
    }

    async fn publish_locked_projection(&self, force_costs: bool, force_performance: bool) {
        self.project_locked(force_costs, force_performance).await;
        if let Err(error) = self.cache.persist(&self.store).await {
            tracing::warn!(error = %error, "model performance cache persist failed");
        }
    }

    /// 读取、在同一次 `published` 锁内原子采用、再在锁外按 typed topics 发布变化事实。
    ///
    /// 全局与作用域在同一次锁内采用；锁内不 send/await，发布事实全部在锁外发出。
    async fn project_locked(&self, force_costs: bool, force_performance: bool) {
        let projection = self.read_projection(force_costs, force_performance).await;
        let flags = self.statistics_flags();
        let (global, scoped_events) = match projection {
            Ok(projection) => self.commit_projection(projection, flags).await,
            Err(ProjectionReadFailure {
                error,
                request,
                versions,
            }) => {
                {
                    let mut published = self.published.lock().await;
                    if request.costs {
                        published.failed_material_versions.costs = versions.costs;
                    }
                    if request.performance {
                        published.failed_material_versions.performance = versions.performance;
                    }
                }
                tracing::warn!(error = %error, "model performance projection read failed");
                self.commit_read_failure(flags.0, flags.1, request).await
            }
        };
        self.publish_changes(global, scoped_events);
    }

    fn publish_changes(
        &self,
        global: Option<StudioModelPerformanceSnapshot>,
        scoped_events: impl IntoIterator<Item = StudioSessionCostsState>,
    ) {
        if let Some(global) = global {
            self.statistics.publish(&global);
            let _ = self.product_events.emit_model_performance_state(global);
        }
        for state in scoped_events {
            self.product_events.emit_session_costs(state);
        }
    }
}

/// 超出上限时淘汰最旧的已清除条目；有费用的条目不因容量被丢弃。
fn evict_cleared(published: &mut PublishedProjection) {
    let scoped = &mut published.scoped;
    if scoped.len() <= SCOPED_COST_LIMIT {
        return;
    }
    let mut cleared: Vec<(i64, String)> = scoped
        .iter()
        .filter(|(root, entry)| entry.cost.is_none() && !published.pending_restores.contains(*root))
        .map(|(root, entry)| (entry.updated_at, root.clone()))
        .collect();
    cleared.sort_unstable();
    let excess = scoped.len().saturating_sub(SCOPED_COST_LIMIT);
    for (_, root) in cleared.into_iter().take(excess) {
        scoped.remove(&root);
    }
}

fn memory_error(error: anyhow::Error) -> PureError {
    PureError::MemoryError(error.to_string())
}

fn session_cost_snapshot(rollup: &SessionCostRollup) -> StudioSessionCostSnapshot {
    StudioSessionCostSnapshot {
        root_thread_id: rollup.root_thread_id.clone(),
        purpose_costs: rollup
            .purpose_costs
            .iter()
            .map(purpose_cost_snapshot)
            .collect(),
        costs: rollup.costs.clone(),
    }
}

fn purpose_cost_snapshot(rollup: &PurposeCostRollup) -> crate::StudioPurposeCostSnapshot {
    crate::StudioPurposeCostSnapshot {
        purpose: rollup.purpose.clone(),
        costs: rollup.costs.clone(),
    }
}

/// 把 (account_id, model_id, effort, requested_service_tier) 分组折叠为唯一顶层汇总。
///
/// 同一账号模型在不同推理强度下的样本先在该组内累加得到顶层指标，再以
/// `effort_breakdowns` 提供推理强度与请求档位的交叉细分。调用库已按这些键稳定排序，
/// 沿相邻身份折叠即可；显示名保留有序输入中首个非空值，不参与身份。
fn summary_snapshots(rows: &[PerformanceSummaryRow]) -> Vec<StudioModelPerformanceSummary> {
    let mut groups: Vec<StudioModelPerformanceSummary> = Vec::new();
    for row in rows {
        if groups.last().is_none_or(|summary| {
            summary.account_id != row.account_id || summary.model_id != row.model_id
        }) {
            groups.push(StudioModelPerformanceSummary {
                account_id: row.account_id.clone(),
                account_display_name: row.account_display_name.clone(),
                model_id: row.model_id.clone(),
                sample_count: 0,
                completion_tokens: 0,
                total_ttft_millis: 0,
                ttft_sample_count: 0,
                total_response_millis: 0,
                tokens_per_second: 0.0,
                average_ttft_millis: None,
                average_response_millis: 0.0,
                effort_breakdowns: Vec::new(),
            });
        }
        let summary = groups
            .last_mut()
            .expect("group created for the current row");
        if summary.account_display_name.is_empty() && !row.account_display_name.is_empty() {
            summary.account_display_name = row.account_display_name.clone();
        }
        summary.sample_count = summary.sample_count.saturating_add(row.sample_count);
        summary.completion_tokens = summary
            .completion_tokens
            .saturating_add(row.completion_tokens);
        summary.total_ttft_millis = summary
            .total_ttft_millis
            .saturating_add(row.total_ttft_millis);
        summary.ttft_sample_count = summary
            .ttft_sample_count
            .saturating_add(row.ttft_sample_count);
        summary.total_response_millis = summary
            .total_response_millis
            .saturating_add(row.total_response_millis);
        summary
            .effort_breakdowns
            .push(StudioModelPerformanceEffortSummary {
                effort: row.effort.clone(),
                requested_service_tier: row.requested_service_tier.clone(),
                sample_count: row.sample_count,
                completion_tokens: row.completion_tokens,
                total_ttft_millis: row.total_ttft_millis,
                ttft_sample_count: row.ttft_sample_count,
                total_response_millis: row.total_response_millis,
                tokens_per_second: throughput(row.completion_tokens, row.total_response_millis),
                average_ttft_millis: average_ttft(row.total_ttft_millis, row.ttft_sample_count),
                average_response_millis: row.total_response_millis as f64 / row.sample_count as f64,
            });
    }
    groups
        .into_iter()
        .map(|mut summary| {
            let samples = summary.sample_count as f64;
            summary.tokens_per_second =
                throughput(summary.completion_tokens, summary.total_response_millis);
            summary.average_ttft_millis =
                average_ttft(summary.total_ttft_millis, summary.ttft_sample_count);
            summary.average_response_millis = summary.total_response_millis as f64 / samples;
            summary
        })
        .collect()
}

fn history_sample(row: &PerformanceSampleRow) -> StudioModelPerformanceSample {
    let observation = row
        .model_id
        .as_ref()
        .map(|model_id| InferenceModelObservation {
            configured_model: model_id.clone(),
            sent_model: row.sent_model.clone(),
            reported_model: row.reported_model.clone(),
        });
    StudioModelPerformanceSample {
        thread_id: row.thread_id.clone(),
        call_id: row.call_id.clone(),
        agent: row
            .session_id
            .as_ref()
            .zip(row.agent_id.as_ref())
            .and_then(|(session, agent)| {
                Some(pl_studio_statistics::AgentKey {
                    session_id: pl_protocol::SessionId::new(session.as_str()).ok()?,
                    agent_id: pl_protocol::AgentId::new(agent.as_str()).ok()?,
                })
            }),
        purpose: row.purpose.clone(),
        source: row.source,
        evidence: row.evidence,
        unit: row.unit,
        call_count: row.call_count,
        first_output_source: row.first_output_source,
        usage_status: crate::studio::thread_projection::usage_status(row.usage_status),
        ttft_availability: ttft_availability(row),
        throughput_availability: throughput_availability(row),
        completed_at: row.completed_at,
        account_id: row.account_id.clone(),
        account_display_name: row.account_display_name.clone(),
        model_id: row.model_id.clone(),
        sent_model: observation.as_ref().map(|value| value.sent_model.clone()),
        reported_model: if row.source == pl_studio_statistics::Source::AgYLog {
            row.reported_model.clone()
        } else {
            observation
                .as_ref()
                .and_then(|value| value.reported_model.clone())
        },
        model_match_state: observation
            .as_ref()
            .map_or(ModelMatchState::LegacyUnknown, |value| {
                ModelMatchState::from_observation(
                    &value.sent_model,
                    value.reported_model.as_deref(),
                )
            }),
        effort: row.effort.clone(),
        requested_service_tier: row.requested_service_tier.clone(),
        completion_tokens: row.completion_tokens,
        ttft_millis: row.ttft_millis,
        decode_millis: row.decode_millis,
        total_response_millis: row.response_millis,
        tokens_per_second: row
            .completion_tokens
            .zip(row.response_millis)
            .filter(|_| row.has_throughput_sample)
            .map(|(tokens, millis)| throughput(tokens, millis)),
    }
}

fn ttft_availability(row: &PerformanceSampleRow) -> crate::MetricAvailability {
    use crate::{FirstOutputSource, MetricAvailability as Availability};
    if row.source == pl_studio_statistics::Source::AcpTextEstimate {
        return Availability::NotCollected;
    }
    match (row.ttft_millis, row.decode_millis, row.response_millis) {
        (Some(ttft), Some(decode), Some(response))
            if ttft <= response && decode == response - ttft =>
        {
            Availability::Available
        }
        (None, None, _) if row.first_output_source == FirstOutputSource::LegacyUnknown => {
            Availability::LegacyUnknown
        }
        (None, None, None) => Availability::NotCollected,
        (None, None, Some(_)) => Availability::NoVisibleOutput,
        _ => Availability::InvalidTiming,
    }
}

fn throughput_availability(row: &PerformanceSampleRow) -> crate::MetricAvailability {
    use crate::MetricAvailability as Availability;
    use any_agent::usage::UsageStatus;
    if row.usage_status == UsageStatus::LegacyUnknown {
        return Availability::LegacyUnknown;
    }
    if row.usage_status == UsageStatus::Invalid {
        return Availability::InvalidUsage;
    }
    match row.completion_tokens {
        None => return Availability::MissingOutput,
        Some(0) => return Availability::ZeroOutput,
        Some(_) => {}
    }
    if row.response_millis.is_none() {
        return Availability::NotCollected;
    }
    if row.has_throughput_sample {
        Availability::Available
    } else {
        Availability::InvalidTiming
    }
}

/// 平均首字延迟只用真正测得首字的样本；没有此类样本时保持未知。
fn average_ttft(total_ttft_millis: u64, ttft_sample_count: u64) -> Option<f64> {
    (ttft_sample_count > 0).then(|| total_ttft_millis as f64 / ttft_sample_count as f64)
}

/// 含首字等待的输出吞吐：成对加权 output / 总响应耗时，不平均各次速率。
fn throughput(completion_tokens: u64, response_millis: u64) -> f64 {
    completion_tokens as f64 * 1_000.0 / response_millis as f64
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::InferenceBillingRecord;
    use crate::studio::storage::calls::{CallRetention, CallStatus};
    use crate::studio::storage::write_behind::ThreadWriteBehindWriter;

    fn summary_row(account: &str, model: &str, effort: Option<&str>) -> PerformanceSummaryRow {
        PerformanceSummaryRow {
            account_id: account.into(),
            account_display_name: "Shared label".into(),
            model_id: model.into(),
            effort: effort.map(str::to_owned),
            requested_service_tier: None,
            sample_count: 1,
            completion_tokens: 20,
            total_ttft_millis: 0,
            ttft_sample_count: 1,
            total_response_millis: 100,
        }
    }

    #[test]
    fn sorted_summary_groups_preserve_identity_order_and_weighted_metrics() {
        let mut unknown_effort = summary_row("account-a", "model-a", None);
        unknown_effort.account_display_name.clear();
        let mut high = summary_row("account-a", "model-a", Some("high"));
        high.completion_tokens = 4;
        high.total_response_millis = 900;
        high.ttft_sample_count = 0;
        let rows = [
            unknown_effort,
            high,
            summary_row("account-a", "model-b", Some("low")),
            summary_row("account-b", "model-a", None),
        ];
        let summaries = summary_snapshots(&rows);
        assert_eq!(
            summaries
                .iter()
                .map(|row| (row.account_id.as_str(), row.model_id.as_str()))
                .collect::<Vec<_>>(),
            [
                ("account-a", "model-a"),
                ("account-a", "model-b"),
                ("account-b", "model-a")
            ]
        );
        let first = &summaries[0];
        assert_eq!(first.account_display_name, "Shared label");
        assert_eq!(first.sample_count, 2);
        assert_eq!(first.completion_tokens, 24);
        assert_eq!(first.tokens_per_second, 24.0);
        assert_eq!(first.average_response_millis, 500.0);
        assert_eq!(first.ttft_sample_count, 1);
        assert_eq!(first.average_ttft_millis, Some(0.0));
        assert_eq!(
            first
                .effort_breakdowns
                .iter()
                .map(|row| row.effort.as_deref())
                .collect::<Vec<_>>(),
            [None, Some("high")]
        );
        assert_eq!(first.effort_breakdowns[1].average_ttft_millis, None);
        assert!(summary_snapshots(&[]).is_empty());
    }

    #[tokio::test]
    async fn request_tiers_keep_independent_weights_and_one_account_model_total()
    -> anyhow::Result<()> {
        use crate::studio::storage::calls::{
            AcpEstimateSample, AcpTerminalFact, CallAgentKey, CallsStore,
        };

        let temp = tempfile::tempdir()?;
        let path = temp.path().join("calls.sqlite");
        let store = CallsStore::open(&path).await?;
        let cases = [
            (None, 10, 100),
            (Some("notApplicable"), 20, 200),
            (Some("standard"), 30, 300),
            (Some("standard"), 60, 900),
            (Some("tier:priority"), 40, 400),
            (Some("tier:priority"), 20, 1_000),
            (Some("tier:ultrafast"), 50, 500),
            // An explicit ID called standard must not become the standard sentinel.
            (Some("tier:standard"), 5, 100),
        ];
        for (index, (tier, tokens, millis)) in cases.iter().enumerate() {
            let billing: InferenceBillingRecord = serde_json::from_value(serde_json::json!({
                "inferenceId": format!("call-{index}"),
                "accountId": "account", "modelId": "model", "effort": "high",
                "requestedServiceTier": tier,
                "accounting": crate::InferenceAccounting {
                    usage: crate::UsageReport { output_tokens: Some(*tokens), ..Default::default() },
                    ..Default::default()
                },
                "timing": crate::InferenceTiming { response_millis: *millis, ..Default::default() },
                "recordedAt": unix_seconds(),
            }))?;
            store.admit_billing(
                "root",
                "thread",
                &billing,
                CallStatus::Committed,
                CallRetention::Turn,
            )?;
        }
        // ACP 正文估算随同一 prompt 的终态写入：与 Native 样本同账号/模型/档位，但来源是
        // 估算，必须留在模型性能汇总之外。
        store.admit_acp_terminal(AcpTerminalFact {
            agent: CallAgentKey::new("session", "agent")?,
            instance_id: "instance".into(),
            root_thread_id: "root".into(),
            thread_id: "thread".into(),
            run_id: None,
            record_id: "acp".into(),
            completed_at: unix_seconds(),
            observation_json: serde_json::json!({
                "recordId": "acp", "outcome": "succeeded", "unit": "acpPrompt",
                "source": "acpTextEstimate", "completedAt": unix_seconds(),
                "accountId": "account", "configuredModel": "model", "correlation": {},
                "usage": {"outputTokens": 9999},
                "timing": pl_studio_statistics::TimingObservation {
                    response_millis: Some(1),
                    first_output_source: crate::FirstOutputSource::Unobserved,
                    ..Default::default()
                },
                "usageStatus": "partial", "evidence": "estimated",
                "costs": pl_studio_statistics::UsageCosts::default()
            })
            .to_string(),
            estimate: Some(AcpEstimateSample {
                account_id: "account".into(),
                account_display_name: "Account".into(),
                model_id: Some("model".into()),
                effort: Some("high".into()),
                output_tokens: 9_999,
                response_millis: 1,
            }),
        })?;
        store.close().await?;
        assert_eq!(store.last_error(), None);
        let store = CallsStore::open(&path).await?;
        let material = store
            .read_statistics(StatisticsReadRequest {
                costs: true,
                performance: true,
            })
            .await?;
        let summaries = summary_snapshots(&material.summary.unwrap());
        assert_eq!(summaries.len(), 1);
        let summary = &summaries[0];
        assert_eq!(summary.sample_count, 8);
        assert_eq!(summary.completion_tokens, 235);
        assert_eq!(summary.total_response_millis, 3_500);
        assert_eq!(summary.tokens_per_second, 235_000.0 / 3_500.0);
        let expected = [
            (None, 1, 10, 100),
            (Some("notApplicable"), 1, 20, 200),
            (Some("standard"), 2, 90, 1_200),
            (Some("tier:priority"), 2, 60, 1_400),
            (Some("tier:standard"), 1, 5, 100),
            (Some("tier:ultrafast"), 1, 50, 500),
        ];
        assert_eq!(summary.effort_breakdowns.len(), expected.len());
        for (group, (tier, count, tokens, millis)) in summary.effort_breakdowns.iter().zip(expected)
        {
            assert_eq!(group.effort.as_deref(), Some("high"));
            assert_eq!(group.requested_service_tier.as_deref(), tier);
            assert_eq!(group.sample_count, count, "{tier:?}");
            assert_eq!(group.completion_tokens, tokens, "{tier:?}");
            assert_eq!(group.total_response_millis, millis, "{tier:?}");
            assert_eq!(
                group.tokens_per_second,
                tokens as f64 * 1_000.0 / millis as f64,
                "{tier:?}"
            );
        }
        let history: Vec<_> = material
            .history
            .unwrap()
            .iter()
            .map(history_sample)
            .collect();
        assert_eq!(history.len(), 9);
        for (index, (tier, _, _)) in cases.iter().enumerate() {
            let sample = history
                .iter()
                .find(|sample| sample.call_id == format!("call-{index}"))
                .unwrap();
            assert_eq!(sample.requested_service_tier.as_deref(), *tier);
        }
        assert_eq!(
            history
                .iter()
                .find(|sample| sample.call_id == "acp")
                .unwrap()
                .requested_service_tier
                .as_deref(),
            Some("notApplicable")
        );
        store.close().await?;
        Ok(())
    }

    #[tokio::test]
    async fn owner_shares_frozen_material_and_only_publishes_visible_changes() -> anyhow::Result<()>
    {
        let temp = tempfile::tempdir()?;
        let store = StudioStore::open(temp.path().join("data/studio.sqlite")).await?;
        let writer = ThreadWriteBehindWriter::new(store.clone());
        let events = ProductEventBus::new(store.clone(), writer.clone());
        let owner =
            GlobalStatisticsProjection::new(store.clone(), events, "shared-material".into());
        let summaries = summary_snapshots(&[summary_row("account", "model", None)]);
        let projection = || PerformanceProjection {
            performance: Some(PerformanceMaterial {
                native_summaries: summaries.clone(),
                summaries: summaries.clone(),
                history: Vec::new(),
            }),
            session_costs: None,
            versions: CallsMaterialVersions::default(),
        };
        let (initial, scoped) = owner.commit_projection(projection(), (false, false)).await;
        let initial = initial.expect("first projection must publish");
        assert!(scoped.is_empty());
        owner.publish_changes(Some(initial.clone()), scoped);
        let feed = owner.subscribe_statistics();
        let first = feed.next().await?.expect("first publication");
        let scope = feed.open_scope(&first.owner_epoch, &first.feed_id, first.delivery_sequence)?;
        feed.acknowledge(first.delivery_sequence)?;

        let (unchanged, scoped) = owner.commit_projection(projection(), (false, false)).await;
        assert!(unchanged.is_none());
        assert!(scoped.is_empty());
        assert_eq!(owner.snapshot().await, initial);

        let mut costs = projection();
        costs.performance = None;
        costs.versions.costs = 1;
        costs.session_costs = Some(vec![StudioSessionCostSnapshot {
            root_thread_id: "root".into(),
            purpose_costs: Vec::new(),
            costs: pl_studio_statistics::CostSummary {
                standard: pl_studio_statistics::CostTotals {
                    completeness: pl_studio_statistics::CostCompleteness::Unknown,
                    coverage: pl_studio_statistics::CostCoverage {
                        unknown_records: 1,
                        ..Default::default()
                    },
                    ..Default::default()
                },
                ..Default::default()
            },
        }]);
        let (global, scoped) = owner.commit_projection(costs, (false, false)).await;
        assert!(
            global.is_none(),
            "cost-only changes do not republish global history"
        );
        assert_eq!(scoped.len(), 1);
        assert!(scoped[0].cost.is_some());

        let (pending, scoped) = owner.commit_projection(projection(), (true, false)).await;
        let pending = pending.expect("pending flag changes are public");
        owner.publish_changes(Some(pending.clone()), scoped);
        assert!(Arc::ptr_eq(&initial.summaries, &pending.summaries));
        assert!(Arc::ptr_eq(&initial.history, &pending.history));
        let next = feed.next().await?.expect("status publication");
        assert_eq!(next.summaries_revision, first.summaries_revision);
        assert_eq!(next.history_revision, first.history_revision);
        assert!(next.publication_revision > first.publication_revision);
        feed.acknowledge(next.delivery_sequence)?;

        let failed_request = StatisticsReadRequest {
            performance: true,
            costs: true,
        };
        let (failed, scoped) = owner.commit_read_failure(true, true, failed_request).await;
        let failed = failed.expect("failure must publish");
        owner.publish_changes(Some(failed.clone()), scoped);
        assert!(failed.read_failed);
        assert!(Arc::ptr_eq(&initial.summaries, &failed.summaries));
        let (duplicate_failure, scoped) =
            owner.commit_read_failure(true, true, failed_request).await;
        assert!(duplicate_failure.is_none());
        assert!(scoped.is_empty());
        let failed_header = feed.next().await?.expect("failure publication");
        feed.acknowledge(failed_header.delivery_sequence)?;
        let (partial, _) = owner.commit_projection(projection(), (false, true)).await;
        assert!(
            partial.expect("pending changed").read_failed,
            "performance success must not clear the cost-read failure"
        );
        let costs_read = owner
            .read_projection(true, false)
            .await
            .expect("actual cost read succeeds");
        assert!(costs_read.performance.is_none());
        let (recovered, scoped) = owner.commit_projection(costs_read, (false, true)).await;
        let recovered = recovered.expect("actual read recovery must publish");
        assert!(!recovered.read_failed);
        assert!(
            recovered.statistics_gap,
            "recovery does not clear a real gap"
        );

        assert_eq!(scoped.len(), 1);
        assert!(
            scoped[0].cost.is_none(),
            "directory removal must publish a clear"
        );

        let mut candidate = initial.clone();
        Arc::make_mut(&mut candidate.summaries).clear();
        assert_eq!(owner.snapshot().await.summaries.len(), 1);
        assert_eq!(scope.read_summaries(0, 128)?.items.len(), 1);
        let encoded = serde_json::to_value(&recovered)?;
        assert!(encoded["summaries"].is_array());
        assert!(encoded["history"].is_array());
        assert_eq!(
            serde_json::from_value::<StudioModelPerformanceSnapshot>(encoded)?,
            recovered
        );
        scope.close().await?;
        feed.close().await?;
        owner.close().await?;
        writer.shutdown().await?;
        store.close().await?;
        Ok(())
    }

    #[tokio::test]
    async fn forced_equal_read_does_not_emit_another_http_event() -> anyhow::Result<()> {
        let temp = tempfile::tempdir()?;
        let store = StudioStore::open(temp.path().join("data/studio.sqlite")).await?;
        let writer = ThreadWriteBehindWriter::new(store.clone());
        let events = ProductEventBus::new(store.clone(), writer.clone());
        let mut receiver = events.subscribe_topic(&crate::StudioProductTopic::ModelPerformance);
        let owner = GlobalStatisticsProjection::new(store.clone(), events, "http-no-change".into());
        owner.initialize_projection().await;
        let crate::StudioProductEventKind::ModelPerformanceStateChanged(initial) =
            receiver.try_recv()?.kind
        else {
            panic!("expected global model-performance event");
        };
        assert!(Arc::ptr_eq(
            &initial.summaries,
            &owner.snapshot().await.summaries
        ));
        owner.initialize_projection().await; // still forces the real SQLite read
        assert!(matches!(
            receiver.try_recv(),
            Err(tokio::sync::broadcast::error::TryRecvError::Empty)
        ));
        assert_eq!(owner.snapshot().await.revision, initial.revision);
        owner.close().await?;
        writer.shutdown().await?;
        store.close().await?;
        Ok(())
    }

    #[tokio::test]
    async fn no_read_wakeup_preserves_a_real_same_version_read_failure() -> anyhow::Result<()> {
        let temp = tempfile::tempdir()?;
        let store = StudioStore::open(temp.path().join("data/studio.sqlite")).await?;
        let writer = ThreadWriteBehindWriter::new(store.clone());
        let events = ProductEventBus::new(store.clone(), writer.clone());
        let owner = GlobalStatisticsProjection::new(store.clone(), events, "read-failure".into());
        // Use the production forced-read path without starting the background observer.
        owner.publish_locked_projection(true, true).await;
        let initial = owner.snapshot().await;
        assert!(!initial.read_failed);
        store.calls().close().await?;
        owner.publish_locked_projection(true, true).await;
        let failed = owner.snapshot().await;
        assert!(failed.read_failed);
        assert!(Arc::ptr_eq(&initial.history, &failed.history));

        // The DB is still actually closed. A status-only wake uses the no-SQL path and may
        // publish pending, but cannot assert that a material read recovered.
        let cached = owner
            .read_projection(false, false)
            .await
            .expect("unchanged material must not query the closed DB");
        assert!(cached.performance.is_none());
        assert!(cached.session_costs.is_none());
        let (pending, _) = owner.commit_projection(cached, (true, false)).await;
        let pending = pending.expect("pending status changes");
        assert!(pending.statistics_pending);
        assert!(pending.read_failed);
        assert!(Arc::ptr_eq(&failed.history, &pending.history));
        owner.publish_locked_projection(false, false).await;
        assert!(owner.snapshot().await.read_failed);
        owner.close().await?;
        writer.shutdown().await?;
        store.close().await?;
        Ok(())
    }
}

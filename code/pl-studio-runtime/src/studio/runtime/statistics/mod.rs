//! 每个 `StudioRuntime` 唯一的统计服务：写端（绑定执行实例的 sink）、按 Agent 的读端与
//! 订阅、全局性能/费用投影的唯一 owner。
//!
//! ```text
//! StatisticsSink.try_submit ─┬─ Live ──► 每执行实例最新值槽 ──► Agent 槽 reducer（节流发布）
//!                            └─ Terminal/Measurement/Cost ──► CallsStore admission（ticket）
//!                                                                  │ 唯一 writer commit
//! 材料水位 ──► 结算 ticket / 标脏 ──► 有观察者时按 Agent 读一个事务 ──► 发布快照
//! ```
//!
//! 受理与删除/关闭屏障线性化：删除先把 Agent 登记进写入器的墓碑集再排空在途 ticket，
//! `try_submit` 每次都对照同一墓碑；已经入队的迟到事实由 writer 在同一墓碑上丢弃。
//! 快照只来自已提交材料：先 commit、再推进水位、再按 dirty 读库发布，revision 随材料
//! 变化推进；Live 从不入账、不进入累计。

mod acp;
mod agent_projection;
pub(crate) mod events;
pub(crate) mod global_projection;
mod ingress;
mod native;
mod session_costs;
mod session_costs_observation;
mod sink;
#[cfg(test)]
mod tests;

use std::collections::{HashMap, HashSet};
use std::pin::Pin;
use std::sync::{Arc, Mutex, Weak};

use anyhow::{Context, Result};
use futures::stream::{FuturesUnordered, StreamExt};
use pl_protocol::{AgentId, SessionId, ThreadId};
use pl_studio_statistics::{
    AgentExecutionKey, AgentKey, AgentStatisticsPage, AgentStatisticsRecord,
    AgentStatisticsSnapshot, CostSummary, HistoryQuery, StatisticsAdmissionError, StatisticsError,
    StatisticsFeed, StatisticsInput,
};
use tokio::sync::Notify;
use tokio_util::sync::CancellationToken;

use crate::studio::storage::calls::{
    CALLS_READ_CONNECTIONS, CallAgentKey, CallsStore, ThreadAgentMapping,
};
use crate::studio::{ProductEventBus, StudioStore};

#[cfg(test)]
pub(super) use crate::studio::storage::calls::CallReadControl;
pub(crate) use global_projection::GlobalStatisticsProjection;
pub(super) use session_costs::SessionCostsObservation;
pub use session_costs_observation::{
    CommittedSessionCosts, SessionCostsFrame, SessionCostsSnapshot, TypedSessionCostsObservation,
};
pub(crate) use sink::StatisticsSink;

use agent_projection::{
    AgentProjection, Publication, ThreadUsageDemand, cold_snapshot, storage_key,
};
use ingress::Ingress;
use sink::Lease;

use crate::{StudioError, StudioErrorCode, StudioResult};

/// 每次物化执行唯一的实例 id；禁止用可重复的小序号。
fn new_instance_id() -> String {
    crate::studio::new_id("statistics-execution")
}

impl super::StudioRuntime {
    /// 唯一统计服务的句柄；独立宿主与 connector 据此绑定成员执行，不再直接拿 `CallsStore`
    /// 作为统计入口。
    pub(crate) fn statistics(&self) -> &StatisticsService {
        &self.statistics
    }

    /// 按 Agent 的统计快照：已提交材料加可选的最新实时观测，同版本发布。
    ///
    /// 未知 Agent 返回 `NotFound`；存在但无数据返回空快照（未知用量/费用，不伪造零消耗）。
    /// 冷查询不激活 Agent、不启动进程。
    pub async fn query_agent_statistics(
        &self,
        agent: AgentKey,
    ) -> StudioResult<AgentStatisticsSnapshot> {
        self.statistics
            .query_agent(agent)
            .await
            .map(|snapshot| (*snapshot).clone())
            .map_err(StudioError::from)
    }

    pub(in crate::studio::runtime) fn agent_context_reading(
        &self,
        agent: &AgentKey,
    ) -> Option<pl_studio_statistics::ContextObservation> {
        self.statistics.inner.projection.context_reading(agent)
    }

    /// 只读已保存的费用事实；不访问供应商、不按当前价目表重算。
    pub async fn query_agent_cost(&self, agent: AgentKey) -> StudioResult<CostSummary> {
        self.statistics
            .query_cost(agent)
            .await
            .map_err(StudioError::from)
    }

    /// Query committed dual costs without starting any Agent or fetching live prices.
    /// Time ranges are half-open UTC seconds; account/model/day grouping may replay
    /// the indexed facts because selection must precede filtering.
    pub async fn query_usage_costs(
        &self,
        query: &pl_studio_statistics::CostQuery<'_>,
    ) -> StudioResult<pl_studio_statistics::CostProjection> {
        self.statistics.ensure_open().map_err(StudioError::from)?;
        self.statistics
            .inner
            .calls
            .read_cost_query(query)
            .await
            .map_err(|error| {
                tracing::warn!(%error, "unable to read committed dual costs");
                StudioError::internal()
            })
    }

    /// 按 Agent 的 keyset 历史页：`recorded_at DESC, kind ASC, record_id DESC` 稳定排序，
    /// cursor 为上一页最后一条，limit 默认 64、上限 128。
    pub async fn query_agent_statistics_history(
        &self,
        agent: AgentKey,
        query: HistoryQuery,
    ) -> StudioResult<AgentStatisticsPage> {
        self.statistics
            .query_history(agent, query)
            .await
            .map_err(StudioError::from)
    }

    /// 打开一个 Agent 的 latest-value 只读订阅；首帧是注册时同 revision 的完整基线。
    pub async fn open_agent_statistics_feed(
        &self,
        agent: AgentKey,
    ) -> StudioResult<AgentStatisticsFeed> {
        self.statistics.open_agent_statistics_feed(agent).await
    }
}

/// 目录 owner 的只读身份切面：thread → 成员及其会话 root，以及成员是否存在于目录。
///
/// 只读已提交的目录摘要，不激活任何成员、不启动 ACP 进程；独立宿主（无桌面目录）的
/// 成员不在目录里，其身份由宿主自己显式构造。
pub(crate) trait AgentDirectory: Send + Sync {
    /// 解析 `thread_id` 所属成员与会话 root thread；未知 thread 返回 `None`。
    fn resolve(&self, thread_id: &str) -> Result<Option<ResolvedAgent>>;
    /// 目录是否认识该成员（冷查询不激活它）。
    fn knows(&self, agent: &AgentKey) -> bool;
}

/// 目录解析出的成员身份与会话 root；`root_thread_id` 只用于账本关联、run export 与删除。
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ResolvedAgent {
    pub(crate) agent: AgentKey,
    pub(crate) root_thread_id: ThreadId,
}

/// 产品目录（`ProductEventBus`）作为统计身份来源。
struct ProductDirectory {
    events: ProductEventBus,
}

impl ProductDirectory {
    fn root_thread_id(&self, session_id: &str, root_agent_id: &str) -> Option<ThreadId> {
        let session = SessionId::new(session_id).ok()?;
        let root = AgentId::new(root_agent_id).ok()?;
        self.events
            .member_identity(&session, &root)
            .map(|member| member.thread_id)
    }
}

impl AgentDirectory for ProductDirectory {
    fn resolve(&self, thread_id: &str) -> Result<Option<ResolvedAgent>> {
        let Some((session, agent)) = self.events.directory_facts(thread_id) else {
            return Ok(None);
        };
        // 目录中 root 成员的 thread 即会话 root；解析不到时退回成员自身 thread，不按字节
        // 相等推断会话归属。
        let root_thread_id = self
            .root_thread_id(&session.session_id, &session.root_agent_id)
            .or_else(|| ThreadId::new(agent.thread_id).ok())
            .context("directory thread identity is empty")?;
        Ok(Some(ResolvedAgent {
            agent: AgentKey {
                session_id: SessionId::new(session.session_id)
                    .context("directory session identity is empty")?,
                agent_id: AgentId::new(agent.agent_id)
                    .context("directory agent identity is empty")?,
            },
            root_thread_id,
        }))
    }

    fn knows(&self, agent: &AgentKey) -> bool {
        self.events
            .member_identity(&agent.session_id, &agent.agent_id)
            .is_some()
    }
}

/// 读端错误：未知身份、服务关闭、持久化读取失败或非法分页参数。
#[derive(Debug, thiserror::Error)]
pub(crate) enum StatisticsQueryError {
    #[error("agent {session_id}/{agent_id} has no statistics identity")]
    NotFound {
        session_id: String,
        agent_id: String,
    },
    #[error("statistics service is closed")]
    Closed,
    #[error(transparent)]
    Storage(#[from] anyhow::Error),
    #[error(transparent)]
    History(#[from] StatisticsError),
}

/// 订阅者得到的已处理事件；`Deleted` 之后流结束。
#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum AgentStatisticsEvent {
    Snapshot(Arc<AgentStatisticsSnapshot>),
    Deleted { agent: AgentKey, revision: u64 },
}

impl From<StatisticsQueryError> for StudioError {
    fn from(error: StatisticsQueryError) -> Self {
        match error {
            StatisticsQueryError::NotFound {
                session_id,
                agent_id,
            } => StudioError::new(
                StudioErrorCode::NotFound,
                format!("agent {session_id}/{agent_id} has no statistics identity"),
                false,
            )
            .with_details(serde_json::json!({ "sessionId": session_id, "agentId": agent_id })),
            StatisticsQueryError::Closed => {
                StudioError::new(StudioErrorCode::RuntimeStopped, error.to_string(), false)
            }
            StatisticsQueryError::Storage(error) => {
                crate::error_mapping::studio_error_from_anyhow(error)
            }
            StatisticsQueryError::History(error) => error.into(),
        }
    }
}

/// 统计读端的类型化失败 → 共享的 Studio 错误分类；不解析提示文本。
impl From<StatisticsError> for StudioError {
    fn from(error: StatisticsError) -> Self {
        let code = match error {
            StatisticsError::Closed => StudioErrorCode::RuntimeStopped,
            StatisticsError::InvalidPageLimit | StatisticsError::InvalidReference => {
                StudioErrorCode::InvalidArgument
            }
            StatisticsError::NextInFlight
            | StatisticsError::PageInFlight
            | StatisticsError::ScopeCapacity
            | StatisticsError::PageCapacity => StudioErrorCode::Internal,
        };
        StudioError::new(code, error.to_string(), false)
    }
}

/// 一个 Agent 的 latest-value 订阅：首帧是注册时同 revision 的完整基线，之后只推送
/// 更新的快照；中间 Live 可合并，最后状态不丢，关闭后返回 `None`。
pub(crate) struct AgentStatisticsSubscription {
    agent: AgentKey,
    receiver: tokio::sync::watch::Receiver<Publication>,
    baseline: Option<Arc<AgentStatisticsSnapshot>>,
    last_revision: Option<u64>,
}

pub(in crate::studio::runtime) struct ThreadStatisticsObservation {
    receiver: tokio::sync::watch::Receiver<Publication>,
    demand: Arc<ThreadUsageDemand>,
}

pub(in crate::studio::runtime) struct ThreadStatisticsFrame {
    pub(in crate::studio::runtime) statistics: Arc<AgentStatisticsSnapshot>,
    pub(in crate::studio::runtime) usage: Option<Arc<any_agent::thread::UsageSummary>>,
}

impl ThreadStatisticsObservation {
    pub(in crate::studio::runtime) async fn next(&mut self) -> Option<ThreadStatisticsFrame> {
        self.receiver.changed().await.ok()?;
        match &*self.receiver.borrow_and_update() {
            Publication::Snapshot(statistics, usage) => Some(ThreadStatisticsFrame {
                statistics: Arc::clone(statistics),
                usage: usage
                    .as_ref()
                    .filter(|usage| std::ptr::eq(usage.demand.as_ptr(), Arc::as_ptr(&self.demand)))
                    .map(|usage| Arc::clone(&usage.value)),
            }),
            Publication::Deleted(_) => None,
        }
    }
}

/// 一个 Agent 的 latest-value 只读订阅句柄：首帧是注册时同 revision 的完整基线，之后只
/// 推送更新的快照，永久删除以 `Deleted` 结束。关闭或释放句柄只结束本订阅，不取消 Agent、
/// 采集、持久化或其他订阅。
#[derive(Clone)]
pub struct AgentStatisticsFeed {
    inner: Arc<AgentStatisticsFeedInner>,
}

struct AgentStatisticsFeedInner {
    agent: AgentKey,
    subscription: tokio::sync::Mutex<Option<AgentStatisticsSubscription>>,
    cancellation: CancellationToken,
}

impl AgentStatisticsFeed {
    /// 本订阅观察的 Agent。
    pub fn agent(&self) -> &AgentKey {
        &self.inner.agent
    }

    /// 等待下一帧；`Ok(None)` 表示订阅已关闭、运行时已关闭或已收到 `Deleted`。
    pub async fn next(&self) -> StudioResult<Option<AgentStatisticsEvent>> {
        let mut subscription = self.inner.subscription.lock().await;
        tokio::select! {
            biased;
            () = self.inner.cancellation.cancelled() => Ok(None),
            event = async {
                match subscription.as_mut() {
                    Some(subscription) => subscription.next().await.map_err(StudioError::from),
                    None => Ok(None),
                }
            } => event,
        }
    }

    /// 同步封闭本订阅并唤醒等待者；之后的 `next` 返回 `None`。
    pub fn request_close(&self) {
        self.inner.cancellation.cancel();
    }

    /// 封闭并释放订阅；可重复调用。
    pub async fn close(&self) -> StudioResult<()> {
        self.request_close();
        self.inner.subscription.lock().await.take();
        Ok(())
    }
}

impl AgentStatisticsSubscription {
    pub(crate) fn take_baseline(&mut self) -> Option<Arc<AgentStatisticsSnapshot>> {
        let baseline = self.baseline.take()?;
        self.last_revision = Some(baseline.revision);
        Some(baseline)
    }

    pub(crate) async fn next(&mut self) -> Result<Option<AgentStatisticsEvent>, StatisticsError> {
        if let Some(baseline) = self.take_baseline() {
            return Ok(Some(AgentStatisticsEvent::Snapshot(baseline)));
        }
        loop {
            match self.receiver.changed().await {
                Ok(()) => {
                    let publication = (*self.receiver.borrow_and_update()).clone();
                    match publication {
                        Publication::Snapshot(snapshot, _) => {
                            if self.last_revision == Some(snapshot.revision) {
                                continue;
                            }
                            self.last_revision = Some(snapshot.revision);
                            return Ok(Some(AgentStatisticsEvent::Snapshot(snapshot)));
                        }
                        Publication::Deleted(revision) => {
                            return Ok(Some(AgentStatisticsEvent::Deleted {
                                agent: self.agent.clone(),
                                revision,
                            }));
                        }
                    }
                }
                Err(_) => {
                    // 发布端已关闭：先补发尚未看到的最后状态，再结束流。
                    let publication = (*self.receiver.borrow()).clone();
                    return match publication {
                        Publication::Snapshot(snapshot, _)
                            if self.last_revision != Some(snapshot.revision) =>
                        {
                            self.last_revision = Some(snapshot.revision);
                            Ok(Some(AgentStatisticsEvent::Snapshot(snapshot)))
                        }
                        Publication::Snapshot(..) | Publication::Deleted(_) => Ok(None),
                    };
                }
            }
        }
    }
}

struct Lifecycle {
    closed: bool,
    task: Option<tokio::task::JoinHandle<()>>,
}

struct ServiceInner {
    calls: CallsStore,
    directory: Arc<dyn AgentDirectory>,
    ingress: Ingress,
    projection: Arc<AgentProjection>,
    global: GlobalStatisticsProjection,
    /// 已登记的执行租约；永久删除、关闭按 Agent 撤销。
    leases: Mutex<HashMap<AgentExecutionKey, Arc<Lease>>>,
    /// thread → Agent 的不可变绑定：同一 thread 在本 owner 内只能属于一个 Agent，
    /// 目录或独立宿主给出不同成员时拒绝而不是悄悄改归属。
    bindings: Mutex<HashMap<ThreadId, AgentKey>>,
    lifecycle: Mutex<Lifecycle>,
    wake: Arc<Notify>,
    cancellation: CancellationToken,
    #[cfg(test)]
    after_cost_sql: Mutex<Option<Arc<tokio::sync::Barrier>>>,
}

impl Drop for ServiceInner {
    /// 未经 `close` 的释放也必须结束投影任务，不让后台任务持有已关闭的数据库。
    fn drop(&mut self) {
        self.cancellation.cancel();
    }
}

/// 服务内核的准入与租约收回；sink 只持有 `Weak<ServiceInner>`，服务释放即拒绝输入。
impl ServiceInner {
    /// 准入是否已封闭；`request_close` 之后单调为真。
    fn closed(&self) -> bool {
        self.lifecycle
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .closed
    }

    /// 同步受理；失败已在槽上标记 `AdmissionFailed`，生产者只需处理业务侧。
    fn submit(
        &self,
        lease: &Arc<Lease>,
        input: StatisticsInput,
    ) -> Result<(), StatisticsAdmissionError> {
        input.validate()?;
        if self.closed() {
            return Err(StatisticsAdmissionError::Closed);
        }
        let agent = lease.execution().agent.clone();
        let instance_id = lease.execution().instance_id.clone();
        {
            let mut state = lease.state();
            if let Some(rejection) = state.rejection {
                return Err(rejection);
            }
            if state.ended {
                return Err(StatisticsAdmissionError::Closed);
            }
            if let StatisticsInput::Live(observation) = &input {
                if observation.instance_id != instance_id {
                    return Err(StatisticsAdmissionError::Invalid {
                        reason: "live observation belongs to another execution instance",
                    });
                }
                if state
                    .live
                    .as_ref()
                    .is_none_or(|pending| observation.source_sequence > pending.source_sequence)
                {
                    state.live = Some(observation.clone());
                }
            }
        }
        // 删除屏障：墓碑与受理在同一写入器状态下线性化，迟到写入不能复活已删除 Agent。
        if let Ok(key) = storage_key(&agent)
            && self.calls.is_agent_deleted(&key)
        {
            return Err(StatisticsAdmissionError::Closed);
        }
        let admitted = match input {
            StatisticsInput::Live(_) => {
                self.wake.notify_one();
                return Ok(());
            }
            StatisticsInput::Context(observation) => {
                self.projection
                    .observe_context(&agent, &instance_id, observation);
                self.wake.notify_one();
                return Ok(());
            }
            StatisticsInput::ExecutionEnded => {
                self.end_execution(lease);
                return Ok(());
            }
            StatisticsInput::Terminal(observation) => {
                let fact = acp::terminal_fact(lease, &observation)?;
                if acp::measurement_candidate(&observation) {
                    lease.retain_candidate(*observation);
                }
                self.ingress.terminal(fact)
            }
            StatisticsInput::AcpMeasurement(measurement) => {
                let fact = acp::measurement_fact(lease, &measurement)?;
                self.ingress.measurement(fact)
            }
            StatisticsInput::AcpCost(observation) => {
                let fact = acp::cost_fact(lease, &observation)?;
                self.projection
                    .for_current_execution(&agent, &instance_id, || self.ingress.cost(fact))
            }
        };
        match admitted {
            Ok(_) => {
                self.wake.notify_one();
                Ok(())
            }
            Err(error) => {
                self.projection.mark_gap(
                    &agent,
                    pl_studio_statistics::StatisticsGapKind::AdmissionFailed,
                );
                self.wake.notify_one();
                Err(error)
            }
        }
    }

    fn end_execution(&self, lease: &Arc<Lease>) {
        lease.state().ended = true;
        self.remove_lease(lease);
        self.projection
            .end_execution(&lease.execution().agent, &lease.execution().instance_id);
        self.wake.notify_one();
    }

    fn remove_lease(&self, lease: &Arc<Lease>) {
        let mut leases = self
            .leases
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if leases
            .get(lease.execution())
            .is_some_and(|current| Arc::ptr_eq(current, lease))
        {
            leases.remove(lease.execution());
        }
    }

    /// 最后一个 sink clone 释放。登记表此时不可能仍持有同一租约（否则它不会释放）；
    /// 同一执行键若已被再次绑定，新租约保持登记，这里只结束旧实例的 live 状态。
    fn lease_dropped(&self, execution: &AgentExecutionKey) {
        self.projection
            .release(&execution.agent, &execution.instance_id);
    }

    fn producer_gap(&self, lease: &Arc<Lease>, kind: pl_studio_statistics::StatisticsGapKind) {
        let agent = &lease.execution().agent;
        if kind == pl_studio_statistics::StatisticsGapKind::LiveGap {
            // 丢样本只作废差分基线；最近有效速率保留，不升级为持久缺口。
            self.projection
                .mark_lag(agent, &lease.execution().instance_id);
        } else {
            self.projection.mark_gap(agent, kind);
        }
        self.wake.notify_one();
    }
}

/// 每个 StudioRuntime 唯一的统计服务；clone 共享同一 owner。
#[derive(Clone)]
pub(crate) struct StatisticsService {
    inner: Arc<ServiceInner>,
}

impl StatisticsService {
    /// 打开一个 Agent 的 latest-value 只读订阅；首帧是注册时同 revision 的完整基线。
    ///
    /// 唯一装配入口：Runtime 与 Owner 侧观察导出都经此构造句柄，不出现第二条
    /// 构造路径。
    pub(crate) async fn open_agent_statistics_feed(
        &self,
        agent: AgentKey,
    ) -> StudioResult<AgentStatisticsFeed> {
        let subscription = self
            .subscribe_agent(agent.clone())
            .await
            .map_err(StudioError::from)?;
        Ok(AgentStatisticsFeed {
            inner: Arc::new(AgentStatisticsFeedInner {
                agent,
                subscription: tokio::sync::Mutex::new(Some(subscription)),
                cancellation: CancellationToken::new(),
            }),
        })
    }

    #[cfg(test)]
    pub(in crate::studio::runtime) fn set_thread_read_control(
        &self,
        thread: &str,
        control: CallReadControl,
    ) {
        self.inner.calls.set_thread_read_control(thread, control);
    }

    pub(crate) fn new(
        store: StudioStore,
        product_events: ProductEventBus,
        owner_epoch: String,
    ) -> Self {
        Self::with_directory(
            store,
            product_events.clone(),
            owner_epoch,
            Arc::new(ProductDirectory {
                events: product_events,
            }),
        )
    }

    /// 测试装配：以调用方的 store 建立自己的产品事件总线。独立宿主与 connector 的测试不在
    /// `studio` 的可见范围内，拿不到总线与 write-behind writer 的私有构造。
    #[cfg(test)]
    pub(crate) fn open(store: StudioStore, owner_epoch: String) -> Self {
        use crate::studio::storage::write_behind::ThreadWriteBehindWriter;
        Self::new(
            store.clone(),
            ProductEventBus::new(store.clone(), ThreadWriteBehindWriter::new(store.clone())),
            owner_epoch,
        )
    }

    /// 以给定的目录切面装配；生产固定使用产品目录，测试注入确定性身份。
    pub(super) fn with_directory(
        store: StudioStore,
        product_events: ProductEventBus,
        owner_epoch: String,
        directory: Arc<dyn AgentDirectory>,
    ) -> Self {
        let calls = store.calls().clone();
        let global =
            GlobalStatisticsProjection::new(store, product_events.clone(), owner_epoch.clone());
        let inner = Arc::new(ServiceInner {
            ingress: Ingress::new(calls.clone()),
            projection: Arc::new(AgentProjection::new(calls.clone(), owner_epoch)),
            global,
            calls,
            directory,
            leases: Mutex::new(HashMap::new()),
            bindings: Mutex::new(HashMap::new()),
            lifecycle: Mutex::new(Lifecycle {
                closed: false,
                task: None,
            }),
            wake: Arc::new(Notify::new()),
            cancellation: CancellationToken::new(),
            #[cfg(test)]
            after_cost_sql: Mutex::new(None),
        });
        let task = tokio::spawn(run_projection(
            Arc::downgrade(&inner),
            inner.cancellation.clone(),
        ));
        inner
            .lifecycle
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .task = Some(task);
        Self { inner }
    }

    /// 全局性能/费用投影的句柄；与 `subscribe_global` 同一 owner、同一 cache。
    pub(crate) fn global(&self) -> &GlobalStatisticsProjection {
        &self.inner.global
    }

    /// 复用现有全局 feed。
    pub(crate) fn subscribe_global(&self) -> StatisticsFeed {
        self.inner.global.subscribe_statistics()
    }

    /// 为一次物化执行登记租约并交付写端；AgentKey 由调用方在装配前解析，此后不可修改。
    ///
    /// 会话 root 从目录解析，只作账本关联；目录不认识该 thread 时它是独立宿主的单成员
    /// 会话，自身的 thread 即 root。目录与调用方的 AgentKey 不一致时记录警告并以调用方
    /// 为准；同一 thread 若已绑定到另一个 Agent，租约被固定拒绝，归属冲突由写入器在
    /// 提交时显式拒绝，不悄悄改写。
    pub(crate) fn bind(&self, execution: AgentExecutionKey) -> StatisticsSink {
        let resolved = match self.inner.directory.resolve(execution.thread_id.as_str()) {
            Ok(resolved) => resolved,
            Err(error) => {
                tracing::warn!(%error, thread = execution.thread_id.as_str(), "statistics identity resolution failed");
                None
            }
        };
        if let Some(resolved) = &resolved
            && resolved.agent != execution.agent
        {
            tracing::warn!(
                thread = execution.thread_id.as_str(),
                bound = %execution.agent.agent_id,
                directory = %resolved.agent.agent_id,
                "bound statistics identity differs from the directory",
            );
        }
        let root_thread_id = resolved
            .map(|resolved| resolved.root_thread_id)
            .unwrap_or_else(|| execution.thread_id.clone());
        let lease = Arc::new(Lease::new(
            execution.clone(),
            root_thread_id,
            Arc::downgrade(&self.inner),
        ));
        if execution.instance_id.trim().is_empty() || native::call_identity(&execution).is_err() {
            lease.reject(StatisticsAdmissionError::Invalid {
                reason: "agent execution instance identity must not be empty",
            });
        }
        {
            let mut bindings = self
                .inner
                .bindings
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            match bindings.get(&execution.thread_id) {
                Some(bound) if *bound != execution.agent => {
                    let bound = bound.agent_id.to_string();
                    drop(bindings);
                    tracing::warn!(
                        thread = execution.thread_id.as_str(),
                        bound = %bound,
                        requested = %execution.agent.agent_id,
                        "statistics thread is already bound to another agent; refusing the lease",
                    );
                    lease.reject(StatisticsAdmissionError::Conflict {
                        reason: "thread is already bound to another agent",
                    });
                }
                _ => {
                    bindings.insert(execution.thread_id.clone(), execution.agent.clone());
                }
            }
        }
        let previous = self
            .inner
            .leases
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .insert(execution.clone(), Arc::clone(&lease));
        drop(previous);
        self.inner
            .projection
            .bind(&execution.agent, &execution.instance_id);
        StatisticsSink::new(lease)
    }

    /// 永久删除：撤销该 Agent 全部租约、发布 `Deleted` 并结束订阅；账本行由调用方随后
    /// 经 `CallsStore::delete_threads_and_agents` 删除，墓碑同时拒绝迟到写入。
    pub(crate) fn revoke_agent(&self, agent: &AgentKey) {
        let revoked: Vec<Arc<Lease>> = {
            let mut leases = self
                .inner
                .leases
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            let revoked = leases
                .values()
                .filter(|lease| lease.execution().agent == *agent)
                .cloned()
                .collect();
            leases.retain(|_, lease| lease.execution().agent != *agent);
            revoked
        };
        for lease in &revoked {
            lease.state().ended = true;
        }
        self.inner.projection.deleted(agent);
        self.inner.wake.notify_one();
    }

    /// 永久删除前的屏障：按目录把受控 thread 集合解析成 Agent，撤销其全部 producer 租约并
    /// 发布 `Deleted`，返回存储删除所需的归属键。
    ///
    /// 调用方必须先调用本入口，再经 `CallsStore::delete_threads_and_agents` 删除账本行；
    /// 租约拒绝新的受理，写入器墓碑丢弃已入队的迟到事实，二者共同保证删除不被复活。
    /// 目录不认识的 thread（私有准备身份、迁移后仍无法归属的旧行）不产生 Agent，只随
    /// thread 删除；会话归档与成员普通关闭不走这里。
    pub(crate) fn revoke_threads(&self, thread_ids: &[String]) -> Vec<CallAgentKey> {
        let mut agents = Vec::<AgentKey>::new();
        for thread_id in thread_ids {
            match self.inner.directory.resolve(thread_id) {
                Ok(Some(resolved)) => {
                    if !agents.contains(&resolved.agent) {
                        agents.push(resolved.agent);
                    }
                }
                Ok(None) => {}
                Err(error) => tracing::warn!(
                    %error,
                    thread = thread_id,
                    "statistics identity resolution failed before deletion"
                ),
            }
        }
        for agent in &agents {
            self.revoke_agent(agent);
        }
        agents
            .iter()
            .filter_map(|agent| match storage_key(agent) {
                Ok(key) => Some(key),
                Err(error) => {
                    tracing::warn!(%error, agent = %agent.agent_id, "deleted agent has no storage identity");
                    None
                }
            })
            .collect()
    }

    fn known(&self, agent: &AgentKey, exists_in_storage: bool) -> bool {
        exists_in_storage || self.inner.directory.knows(agent)
    }

    fn not_found(agent: &AgentKey) -> StatisticsQueryError {
        StatisticsQueryError::NotFound {
            session_id: agent.session_id.to_string(),
            agent_id: agent.agent_id.to_string(),
        }
    }

    fn ensure_open(&self) -> Result<(), StatisticsQueryError> {
        if self.inner.closed() {
            return Err(StatisticsQueryError::Closed);
        }
        Ok(())
    }

    /// 注册订阅：先登记接收者，再在同一 revision 上读取基线，之后只等待更新。
    pub(crate) async fn subscribe_agent(
        &self,
        agent: AgentKey,
    ) -> Result<AgentStatisticsSubscription, StatisticsQueryError> {
        self.ensure_open()?;
        let mut receiver = self.inner.projection.subscribe(&agent);
        let exists = self.inner.projection.refresh(&agent).await?;
        if !self.known(&agent, exists) {
            return Err(Self::not_found(&agent));
        }
        let baseline = match &*receiver.borrow_and_update() {
            Publication::Snapshot(snapshot, _) => Arc::clone(snapshot),
            Publication::Deleted(_) => return Err(Self::not_found(&agent)),
        };
        Ok(AgentStatisticsSubscription {
            agent,
            receiver,
            baseline: Some(baseline),
            last_revision: None,
        })
    }

    /// 通过目录绑定订阅已有统计槽。首读和重试由统计所有者完成，执行观察只借用快照。
    pub(in crate::studio::runtime) fn observe_thread(
        &self,
        thread_id: &str,
    ) -> Result<Option<ThreadStatisticsObservation>, StatisticsQueryError> {
        self.ensure_open()?;
        let agent = match self.inner.directory.resolve(thread_id) {
            Ok(resolved) => resolved.map(|resolved| resolved.agent),
            Err(error) => {
                tracing::warn!(
                    %error,
                    thread = thread_id,
                    "statistics identity resolution failed"
                );
                None
            }
        };
        let Some(agent) = agent else {
            return Ok(None);
        };
        let (mut receiver, demand) =
            self.inner
                .projection
                .subscribe_thread(&agent, thread_id, &self.inner.wake);
        receiver.mark_changed();
        self.inner.wake.notify_one();
        Ok(Some(ThreadStatisticsObservation { receiver, demand }))
    }

    /// 当前快照；未知 Agent 为 NotFound，存在但无数据为空快照（未知用量/费用，不伪造 0）。
    pub(crate) async fn query_agent(
        &self,
        agent: AgentKey,
    ) -> Result<Arc<AgentStatisticsSnapshot>, StatisticsQueryError> {
        self.ensure_open()?;
        // 先用当前水位结算 ticket：写入器已提交的事实立即可见，不必等后台投影循环。
        if let Some((snapshot, dirty)) = self.inner.projection.current(&agent) {
            if !dirty {
                return Ok(snapshot);
            }
            self.inner.projection.refresh(&agent).await?;
            return self
                .inner
                .projection
                .current(&agent)
                .map(|(snapshot, _)| snapshot)
                .ok_or(StatisticsQueryError::Closed);
        }
        let material = self.inner.projection.read_material(&agent).await?;
        if !self.known(&agent, material.exists) {
            return Err(Self::not_found(&agent));
        }
        let mut snapshot = cold_snapshot(&agent, self.inner.projection.owner_epoch(), &material);
        let progress = self.inner.calls.agent_progress(&storage_key(&agent)?);
        snapshot.health.statistics_pending =
            progress.admitted > self.inner.calls.processed_ticket();
        if progress.gap {
            snapshot
                .health
                .mark(pl_studio_statistics::StatisticsGapKind::StatisticsGap);
        }
        Ok(Arc::new(snapshot))
    }

    /// 只读已保存的费用事实；不访问供应商、不按当前价目表重算。
    pub(crate) async fn query_cost(
        &self,
        agent: AgentKey,
    ) -> Result<CostSummary, StatisticsQueryError> {
        self.ensure_open()?;
        let material = self.inner.projection.read_material(&agent).await?;
        if !self.known(&agent, material.exists) {
            return Err(Self::not_found(&agent));
        }
        Ok(material.cost)
    }

    /// Keyset 历史页：稳定排序，cursor 为最后一条，limit 默认 64、上限 128。
    pub(crate) async fn query_history(
        &self,
        agent: AgentKey,
        query: HistoryQuery,
    ) -> Result<AgentStatisticsPage, StatisticsQueryError> {
        self.ensure_open()?;
        query.validate()?;
        let material = self.inner.projection.read_material(&agent).await?;
        if !self.known(&agent, material.exists) {
            return Err(Self::not_found(&agent));
        }
        let key = storage_key(&agent)?;
        let rows = self
            .inner
            .calls
            .read_agent_history(&key, query.cursor.as_ref(), query.limit)
            .await?;
        let full_page = rows.len() == query.limit as usize;
        let items: Vec<AgentStatisticsRecord> = rows
            .into_iter()
            .map(|row| AgentStatisticsRecord {
                recorded_at: row.recorded_at,
                kind: row.kind,
                observation: row.observation,
            })
            .collect();
        let next_cursor = full_page.then(|| items.last().expect("full page").cursor());
        Ok(AgentStatisticsPage { items, next_cursor })
    }

    /// 启动期按目录映射回填旧记录的 Agent 身份；幂等，在 writer `start` 之前调用。
    ///
    /// 整批在一个事务内完成；若某个 thread 已归属给其他 Agent 导致整批回滚，则逐条
    /// 隔离出冲突项并记录，其余 thread 仍完成回填。无法确定归属的旧记录保持 `NULL`。
    pub(crate) async fn backfill_agent_identity(&self) -> Result<usize> {
        let threads = self.inner.calls.read_unattributed_threads().await?;
        let mut mappings = Vec::new();
        for thread in threads {
            let Some(resolved) = self.inner.directory.resolve(&thread)? else {
                continue;
            };
            let agent = CallAgentKey::new(
                resolved.agent.session_id.as_str(),
                resolved.agent.agent_id.as_str(),
            )?;
            mappings.push(ThreadAgentMapping::new(thread, agent)?);
        }
        match self.inner.calls.backfill_agent_identity(&mappings).await {
            Ok(updated) => Ok(updated),
            Err(error) => {
                tracing::warn!(%error, "agent identity backfill rolled back; isolating conflicts");
                let mut updated = 0;
                for mapping in mappings {
                    match self.inner.calls.backfill_agent_identity(&[mapping]).await {
                        Ok(count) => updated += count,
                        Err(error) => tracing::warn!(%error, "agent identity backfill skipped"),
                    }
                }
                Ok(updated)
            }
        }
    }

    /// 关闭准入、撤销租约并通知投影任务收束；可重复调用。
    pub(crate) fn request_close(&self) {
        {
            let mut lifecycle = self
                .inner
                .lifecycle
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            if lifecycle.closed {
                return;
            }
            lifecycle.closed = true;
        }
        let mut leases = self
            .inner
            .leases
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        for lease in leases.values() {
            lease.state().ended = true;
        }
        leases.clear();
        drop(leases);
        self.inner.cancellation.cancel();
        self.inner.wake.notify_one();
        self.inner.global.request_close();
    }

    /// 等待投影任务退出，用最终水位结算并发最后快照，再关闭全局投影。
    /// 写入器已封闭时先 join 它，最后快照因此覆盖已提交事实；超时由关机编排的阶段预算观察。
    pub(crate) async fn close(&self) -> Result<()> {
        self.request_close();
        let task = self
            .inner
            .lifecycle
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .task
            .take();
        if let Some(task) = task {
            task.await.context("statistics projection task panicked")?;
        }
        if let Err(error) = self.inner.calls.join_stopped_writer().await {
            tracing::warn!(%error, "call writer did not settle before the final agent snapshot");
            self.inner.calls.mark_statistics_gap();
        }
        for agent in self.inner.projection.settle() {
            if let Err(error) = self.inner.projection.refresh(&agent).await {
                tracing::warn!(%error, agent = %agent.agent_id, "final agent snapshot read failed");
            }
        }
        self.inner.projection.close();
        self.inner.global.close().await
    }
}

/// 投影循环：Live 最新值合并、ticket 结算、脏槽按观察者批量读库、Live 节流发布。
///
/// 任务只持 `Weak`：服务释放即退出，不留下持有已关闭数据库的后台任务。
async fn run_projection(weak: Weak<ServiceInner>, cancellation: CancellationToken) {
    let Some((mut materials, wake)) = weak
        .upgrade()
        .map(|inner| (inner.calls.subscribe_materials(), inner.wake.clone()))
    else {
        return;
    };
    let mut timer: Option<Pin<Box<tokio::time::Sleep>>> = None;
    let mut live_deadline: Option<std::time::Instant> = None;
    let mut refreshing = HashSet::new();
    let mut reads = FuturesUnordered::new();
    loop {
        let live_wait = async {
            match &mut timer {
                Some(sleep) => sleep.await,
                None => std::future::pending::<()>().await,
            }
        };
        let flush_live = tokio::select! {
            _ = cancellation.cancelled() => break,
            _ = wake.notified() => false,
            Some(agent) = reads.next(), if !reads.is_empty() => {
                refreshing.remove(&agent);
                false
            }
            changed = materials.changed() => {
                if changed.is_err() {
                    break;
                }
                materials.borrow_and_update();
                false
            }
            _ = live_wait => live_deadline.is_some_and(|deadline| deadline <= std::time::Instant::now()),
        };
        let Some(inner) = weak.upgrade() else {
            break;
        };
        if flush_live {
            inner.projection.flush_due();
        }
        drain_live(&inner);
        live_deadline = inner
            .projection
            .publish_live()
            .map(|wait| std::time::Instant::now() + wait);
        for agent in inner.projection.take_dirty() {
            if reads.len() == CALLS_READ_CONNECTIONS {
                break;
            }
            if refreshing.insert(agent.clone()) {
                let projection = inner.projection.clone();
                reads.push(async move {
                    if let Err(error) = projection.refresh_observed(&agent).await {
                        tracing::warn!(%error, agent = %agent.agent_id, "agent statistics refresh failed");
                    }
                    agent
                });
            }
        }
        let retry = (reads.len() < CALLS_READ_CONNECTIONS)
            .then(|| inner.projection.next_read_retry(&refreshing))
            .flatten();
        timer = live_deadline
            .into_iter()
            .chain(retry)
            .min()
            .map(|deadline| Box::pin(tokio::time::sleep_until(deadline.into())));
        if cancellation.is_cancelled() {
            break;
        }
    }
    // Storage remains owned by this service until every admitted read has returned.
    while reads.next().await.is_some() {}
}

/// 把每个执行实例的最新 Live 样本折叠进其 Agent 槽；中间样本可合并，最后值不丢。
fn drain_live(inner: &ServiceInner) {
    let mut samples = Vec::new();
    {
        let leases = inner
            .leases
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        for lease in leases.values() {
            if let Some(sample) = lease.state().live.take() {
                samples.push((lease.execution().agent.clone(), sample));
            }
        }
    }
    for (agent, sample) in samples {
        inner.projection.observe_live(&agent, &sample);
    }
}

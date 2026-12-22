//! 统计服务 owner：写端（绑定执行实例的 sink）、按 Agent 的读端与订阅、全局性能/费用
//! 投影的唯一 owner。Runtime 只装配目录身份并消费领域句柄。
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
pub(crate) mod global_projection;
mod ingress;
mod native;
mod session_costs;
mod sink;
#[cfg(test)]
mod tests;
mod wake;

use std::collections::{HashMap, HashSet};
use std::pin::Pin;
use std::sync::{Arc, Mutex, Weak};

use crate::{
    AdmissionGapReason, AdmissionTicket, AgentExecutionKey, AgentKey, AgentStatisticsPage,
    AgentStatisticsRecord, AgentStatisticsSnapshot, ContextObservation, CostSummary, HistoryQuery,
    StatisticsAdmissionError, StatisticsError, StatisticsFact, StatisticsFeed, StatisticsInput,
};
use anyhow::{Context, Result};
use futures::stream::{FuturesUnordered, StreamExt};
use pl_protocol::ThreadId;
use tokio::sync::Notify;
use tokio_util::sync::CancellationToken;

use crate::ledger::calls::{CALLS_READ_CONNECTIONS, CallAgentKey, CallsStore, ThreadAgentMapping};

#[cfg(any(test, feature = "test-support"))]
pub use crate::ledger::calls::CallReadControl;
pub use global_projection::GlobalStatisticsProjection;
pub use native::{NativeLiveSource, NativeStatisticsSink};
pub use sink::StatisticsSink;

use agent_projection::{
    AgentProjection, Publication, ThreadUsageDemand, cold_snapshot, storage_key,
};
use ingress::Ingress;
use sink::Lease;
use wake::{StatisticsWakeBus, StatisticsWakeScope};

/// 每次物化执行唯一的实例 id；禁止用可重复的小序号。
fn new_instance_id() -> String {
    crate::new_id("statistics-execution")
}

/// 目录 owner 的只读身份切面：thread → 成员及其会话 root，以及成员是否存在于目录。
///
/// 只读已提交的目录摘要，不激活任何成员、不启动 ACP 进程；独立宿主（无桌面目录）的
/// 成员不在目录里，其身份由宿主自己显式构造。
pub trait AgentDirectory: Send + Sync {
    /// 解析 `thread_id` 所属成员与会话 root thread；未知 thread 返回 `None`。
    fn resolve(&self, thread_id: &str) -> Result<Option<ResolvedAgent>>;
    /// 目录是否认识该成员（冷查询不激活它）。
    fn knows(&self, agent: &AgentKey) -> bool;
}

/// 目录解析出的成员身份与会话 root；`root_thread_id` 只用于账本关联、run export 与删除。
#[derive(Debug, Clone, PartialEq, Eq)]

pub struct ResolvedAgent {
    pub agent: AgentKey,
    pub root_thread_id: ThreadId,
}

/// 读端错误：未知身份、服务关闭、持久化读取失败或非法分页参数。
#[derive(Debug, thiserror::Error)]
pub enum StatisticsQueryError {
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

/// Direct handle to the single authoritative `AgentSlot` watch channel.
///
/// Shared by `TokenSpeedObservation` and FRB `AgentStatistics` observation adapters (never holds
/// a `watch::Ref` across `await`).
pub struct AgentStatisticsWatch {
    agent: AgentKey,
    receiver: tokio::sync::watch::Receiver<Publication>,
    wake: Arc<Notify>,
}

impl AgentStatisticsWatch {
    pub fn agent(&self) -> &AgentKey {
        &self.agent
    }

    /// Marks the current value as seen and returns a cloned [`AgentStatisticsEvent`].
    pub fn mark_current(&mut self) -> AgentStatisticsEvent {
        let publication = self.receiver.borrow_and_update().clone();
        self.convert(publication)
    }

    /// Reads the current value without clearing the pending notification bit.
    pub fn current(&self) -> AgentStatisticsEvent {
        let publication = self.receiver.borrow().clone();
        self.convert(publication)
    }

    /// Waits until the authoritative `AgentSlot` publishes a newer state or closes.
    pub async fn changed(&mut self) -> Result<(), tokio::sync::watch::error::RecvError> {
        self.receiver.changed().await
    }

    fn convert(&self, publication: Publication) -> AgentStatisticsEvent {
        match publication {
            Publication::Snapshot(snapshot, _) => AgentStatisticsEvent::Snapshot(snapshot),
            Publication::Deleted(revision) => AgentStatisticsEvent::Deleted {
                agent: self.agent.clone(),
                revision,
            },
        }
    }
}

impl Drop for AgentStatisticsWatch {
    fn drop(&mut self) {
        // Wake projection loop so on-demand `API_LIVE_CHANGED` subscriptions are dropped promptly
        // once the last observer leaves.
        self.wake.notify_one();
    }
}

/// 一个 Agent 的 latest-value 订阅：首帧是注册时同 revision 的完整基线，之后只推送
/// 更新的快照；中间 Live 可合并，最后状态不丢，关闭后返回 `None`。
#[cfg(test)]
pub(crate) struct AgentStatisticsSubscription {
    agent: AgentKey,
    receiver: tokio::sync::watch::Receiver<Publication>,
    baseline: Option<Arc<AgentStatisticsSnapshot>>,
    last_revision: Option<u64>,
}

pub struct ThreadStatisticsObservation {
    receiver: tokio::sync::watch::Receiver<Publication>,
    demand: Arc<ThreadUsageDemand>,
}

pub struct ThreadStatisticsFrame {
    pub statistics: Arc<AgentStatisticsSnapshot>,
    pub usage: Option<Arc<any_agent::thread::UsageSummary>>,
}

impl ThreadStatisticsObservation {
    pub async fn next(&mut self) -> Option<ThreadStatisticsFrame> {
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

#[cfg(test)]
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
    /// 提交与受理后的按域唤醒；信号不承载事实，观察者先登记再读取权威材料。
    wake_bus: StatisticsWakeBus,
    /// 已登记的执行租约；永久删除、关闭按 Agent 撤销。
    leases: Mutex<HashMap<AgentExecutionKey, Arc<Lease>>>,
    /// thread → Agent 的不可变绑定：同一 thread 在本 owner 内只能属于一个 Agent，
    /// 目录或独立宿主给出不同成员时拒绝而不是悄悄改归属。
    bindings: Mutex<HashMap<ThreadId, AgentKey>>,
    lifecycle: Mutex<Lifecycle>,
    wake: Arc<Notify>,
    /// Observer-count-only wakeup (attaching/dropping `API_LIVE_CHANGED` without waking global `Committed` readers).
    reclaim_wake: Arc<Notify>,
    cancellation: CancellationToken,
    /// 测试确定性接缝；不分配给生产读路径。
    #[cfg(any(test, feature = "test-support"))]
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

    /// Synchronously admits one durable [`StatisticsFact`] bound to this lease.
    ///
    /// Never awaits SQL or executes callbacks. Rejections record a bounded non-blocking
    /// admission gap with the exact reason and record ID (never masquerading as `LiveGap`).
    fn submit_fact(
        &self,
        lease: &Arc<Lease>,
        fact: StatisticsFact,
    ) -> Result<AdmissionTicket, StatisticsAdmissionError> {
        let agent = lease.execution().agent.clone();
        let instance_id = lease.execution().instance_id.clone();
        let storage_agent = storage_key(&agent).ok();
        let record_id = fact_record_id(&fact).map(str::to_owned);
        let run_id = fact_run_id(&fact).map(str::to_owned);
        let record_gap = |reason: AdmissionGapReason| {
            self.calls.record_admission_gap(
                storage_agent.as_ref(),
                run_id.as_deref(),
                reason,
                record_id.as_deref(),
            );
            self.projection
                .mark_gap(&agent, crate::StatisticsGapKind::AdmissionFailed);
            self.wake.notify_one();
        };
        if let Some(key) = &storage_agent
            && self.calls.is_agent_deleted(key)
        {
            return Err(StatisticsAdmissionError::Closed);
        }
        if let Err(error) = fact.validate() {
            record_gap(admission_error_reason(error));
            return Err(error);
        }
        if self.closed() {
            record_gap(AdmissionGapReason::WriterClosed);
            return Err(StatisticsAdmissionError::Closed);
        }
        {
            let state = lease.state();
            if let Some(rejection) = state.rejection {
                record_gap(admission_error_reason(rejection));
                return Err(rejection);
            }
            if state.ended {
                record_gap(AdmissionGapReason::PostLeaseRejected);
                return Err(StatisticsAdmissionError::Closed);
            }
        }
        let admitted = match fact {
            StatisticsFact::NativeReceipt { receipt, run_id } => {
                let identity = match native::call_identity(lease.execution()) {
                    Ok(identity) => identity,
                    Err(error) => {
                        record_gap(AdmissionGapReason::Unattributed);
                        return Err(error);
                    }
                };
                self.admit_for_execution(lease, run_id.as_deref(), record_id.as_deref(), || {
                    self.ingress.native_receipt(
                        lease.root_thread_id().as_str(),
                        lease.execution().thread_id.as_str(),
                        run_id.clone(),
                        Some(identity),
                        receipt,
                    )
                })
            }
            StatisticsFact::AcpTerminal(observation) => {
                let fact = match acp::terminal_fact(lease, &observation) {
                    Ok(fact) => fact,
                    Err(error) => {
                        record_gap(admission_error_reason(error));
                        return Err(error);
                    }
                };
                self.admit_for_execution(lease, run_id.as_deref(), record_id.as_deref(), || {
                    self.ingress.terminal(fact)
                })
            }
            StatisticsFact::AcpGeneration(generation) => {
                let fact = match acp::generation_fact(lease, &generation) {
                    Ok(fact) => fact,
                    Err(error) => {
                        record_gap(admission_error_reason(error));
                        return Err(error);
                    }
                };
                self.admit_for_execution(lease, run_id.as_deref(), record_id.as_deref(), || {
                    self.ingress.generation(fact)
                })
            }
            StatisticsFact::AcpCost(observation) => {
                let fact = match acp::cost_fact(lease, &observation) {
                    Ok(fact) => fact,
                    Err(error) => {
                        record_gap(admission_error_reason(error));
                        return Err(error);
                    }
                };
                self.admit_for_execution(lease, run_id.as_deref(), record_id.as_deref(), || {
                    self.projection
                        .for_current_execution(&agent, &instance_id, || self.ingress.cost(fact))
                })
            }
        };
        match admitted {
            Ok(ticket) => {
                self.wake.notify_one();
                Ok(AdmissionTicket(ticket))
            }
            Err(error) => {
                // Pre-queue rejections (`lifecycle.closed`, `state.ended`, `state.rejection`) and
                // writer-queue rejections (`QueueFull`, `QueueBytes`, `WriterClosed`) have already
                // recorded their exact gap once. Deleted-agent rejections intentionally record no
                // gap so permanent deletion never resurrects a gap row.
                let is_deleted = storage_agent
                    .as_ref()
                    .is_some_and(|key| self.calls.is_agent_deleted(key));
                if !is_deleted {
                    self.projection
                        .mark_gap(&agent, crate::StatisticsGapKind::AdmissionFailed);
                    self.wake.notify_one();
                }
                Err(error)
            }
        }
    }

    /// 同步受理非持久化观测（`Live` / `Context` / `ExecutionEnded`）。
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
        match input {
            StatisticsInput::Live(_) => {
                self.wake.notify_one();
                Ok(())
            }
            StatisticsInput::Context(observation) => {
                self.projection
                    .observe_context(&agent, &instance_id, observation);
                self.wake.notify_one();
                Ok(())
            }
            StatisticsInput::ExecutionEnded => {
                self.end_execution(lease);
                Ok(())
            }
        }
    }

    /// ACP preparation may read the lease, so prepare first and recheck the
    /// original gate at queue admission. Retirement and the handoff cannot cross.
    fn admit_for_execution(
        &self,
        lease: &Lease,
        run_id: Option<&str>,
        record_id: Option<&str>,
        admit: impl FnOnce() -> Result<u64, StatisticsAdmissionError>,
    ) -> Result<u64, StatisticsAdmissionError> {
        let lifecycle = self
            .lifecycle
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let state = lease.state();
        if lifecycle.closed || state.ended {
            let agent = storage_key(&lease.execution().agent).ok();
            let is_deleted = agent
                .as_ref()
                .is_some_and(|key| self.calls.is_agent_deleted(key));
            if !is_deleted {
                let reason = if lifecycle.closed {
                    AdmissionGapReason::WriterClosed
                } else {
                    AdmissionGapReason::PostLeaseRejected
                };
                self.calls
                    .record_admission_gap(agent.as_ref(), run_id, reason, record_id);
            }
            return Err(StatisticsAdmissionError::Closed);
        }
        if let Some(error) = state.rejection {
            let agent = storage_key(&lease.execution().agent).ok();
            self.calls.record_admission_gap(
                agent.as_ref(),
                run_id,
                admission_error_reason(error),
                record_id,
            );
            return Err(error);
        }
        admit()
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

    fn producer_gap(&self, lease: &Arc<Lease>, kind: crate::StatisticsGapKind) {
        let agent = &lease.execution().agent;
        if kind == crate::StatisticsGapKind::LiveGap {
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
pub struct StatisticsService {
    inner: Arc<ServiceInner>,
}

impl StatisticsService {
    /// Construct the single statistics owner around the already prepared calls ledger and shared
    /// [`pl_bus::Bus`]. The owner never closes the shared bus; the runtime closes it on shutdown.
    pub fn with_owner(
        calls: CallsStore,
        owner_epoch: String,
        directory: Arc<dyn AgentDirectory>,
        bus: pl_bus::Bus,
    ) -> Self {
        let wake_bus = StatisticsWakeBus::new(bus);
        let global = GlobalStatisticsProjection::with_wake(
            calls.clone(),
            owner_epoch.clone(),
            wake_bus.clone(),
        );
        let inner = Arc::new(ServiceInner {
            ingress: Ingress::new(calls.clone()),
            projection: Arc::new(AgentProjection::new(calls.clone(), owner_epoch)),
            global,
            wake_bus,
            calls,
            directory,
            leases: Mutex::new(HashMap::new()),
            bindings: Mutex::new(HashMap::new()),
            lifecycle: Mutex::new(Lifecycle {
                closed: false,
                task: None,
            }),
            wake: Arc::new(Notify::new()),
            reclaim_wake: Arc::new(Notify::new()),
            cancellation: CancellationToken::new(),
            #[cfg(any(test, feature = "test-support"))]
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

    /// 读取故障注入接缝：仅测试装配使用，生产路径不得调用。
    #[cfg(any(test, feature = "test-support"))]
    pub fn set_thread_read_control(&self, thread: &str, control: CallReadControl) {
        self.inner.calls.set_thread_read_control(thread, control);
    }

    /// 账本句柄：给需要线程用量或读控制接缝的既有调用方；写入仍只经 sink。
    pub fn calls(&self) -> &CallsStore {
        &self.inner.calls
    }

    /// 全局性能/费用投影的句柄；与 `subscribe_global` 同一 owner、同一 cache。
    pub fn global(&self) -> &GlobalStatisticsProjection {
        &self.inner.global
    }

    /// 从全局所有者采用的最新已提交性能材料打开 feed。
    pub async fn subscribe_global(&self) -> StatisticsFeed {
        self.inner.global.subscribe_statistics().await
    }

    /// 为一次物化执行登记租约并交付写端；AgentKey 由调用方在装配前解析，此后不可修改。
    ///
    /// 会话 root 从目录解析，只作账本关联；目录不认识该 thread 时它是独立宿主的单成员
    /// 会话，自身的 thread 即 root。目录与调用方的 AgentKey 不一致时记录警告并以调用方
    /// 为准；同一 thread 若已绑定到另一个 Agent，租约被固定拒绝，归属冲突由写入器在
    /// 提交时显式拒绝，不悄悄改写。
    pub fn bind(&self, execution: AgentExecutionKey) -> StatisticsSink {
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
    pub fn revoke_agent(&self, agent: &AgentKey) {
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
    pub fn revoke_threads(&self, thread_ids: &[String]) -> Vec<CallAgentKey> {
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

    pub fn ensure_open(&self) -> Result<(), StatisticsQueryError> {
        if self.inner.closed() {
            return Err(StatisticsQueryError::Closed);
        }
        Ok(())
    }

    /// Read the committed cost projection through the statistics owner.
    pub async fn read_cost_query(
        &self,
        query: &crate::CostQuery<'_>,
    ) -> Result<crate::CostProjection, StatisticsQueryError> {
        self.ensure_open()?;
        self.inner
            .calls
            .read_cost_query(query)
            .await
            .map_err(StatisticsQueryError::Storage)
    }

    /// Read one live context observation without exposing the projection internals.
    pub fn context_reading(&self, agent: &AgentKey) -> Option<ContextObservation> {
        self.inner.projection.context_reading(agent)
    }

    /// 注册订阅：先登记接收者，再在同一 revision 上读取基线，之后只等待更新。
    #[cfg(test)]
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
        self.inner.wake.notify_one();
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

    /// Registers a direct watch handle over the single authoritative `AgentSlot`.
    ///
    /// Shared by `TokenSpeedObservation` and FRB `AgentStatistics` adapters. Wakes the
    /// projection loop so any active Native execution's `API_LIVE_CHANGED` is attached on demand.
    pub async fn subscribe_agent_watch(
        &self,
        agent: AgentKey,
    ) -> Result<AgentStatisticsWatch, StatisticsQueryError> {
        self.ensure_open()?;
        let receiver = self.inner.projection.subscribe(&agent);
        let exists = self.inner.projection.refresh(&agent).await?;
        if !self.known(&agent, exists) {
            return Err(Self::not_found(&agent));
        }
        if matches!(&*receiver.borrow(), Publication::Deleted(_)) {
            return Err(Self::not_found(&agent));
        }
        self.inner.reclaim_wake.notify_one();
        Ok(AgentStatisticsWatch {
            agent,
            receiver,
            wake: self.inner.reclaim_wake.clone(),
        })
    }

    /// 通过目录绑定订阅已有统计槽。首读和重试由统计所有者完成，执行观察只借用快照。
    pub fn observe_thread(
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
    pub async fn query_agent(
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
                .mark(crate::StatisticsGapKind::StatisticsGap);
        }
        Ok(Arc::new(snapshot))
    }

    /// 只读已保存的费用事实；不访问供应商、不按当前价目表重算。
    pub async fn query_cost(&self, agent: AgentKey) -> Result<CostSummary, StatisticsQueryError> {
        self.ensure_open()?;
        let material = self.inner.projection.read_material(&agent).await?;
        if !self.known(&agent, material.exists) {
            return Err(Self::not_found(&agent));
        }
        Ok(material.cost)
    }

    /// Keyset 历史页：稳定排序，支持 `missing_only` 和按字段过滤诊断问题。
    pub async fn query_history(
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
        let (rows, has_more) = self
            .inner
            .calls
            .read_agent_history_filtered(
                &key,
                query.cursor.as_ref(),
                query.limit,
                query.missing_only,
                query.field,
            )
            .await?;
        let items: Vec<AgentStatisticsRecord> = rows
            .into_iter()
            .map(|row| AgentStatisticsRecord {
                recorded_at: row.recorded_at,
                kind: row.kind,
                observation: row.observation,
            })
            .collect();
        let next_cursor =
            has_more.then(|| items.last().expect("has_more implies non-empty").cursor());
        Ok(AgentStatisticsPage { items, next_cursor })
    }

    /// 启动期按目录映射回填旧记录的 Agent 身份；幂等，在 writer `start` 之前调用。
    ///
    /// 整批在一个事务内完成；若某个 thread 已归属给其他 Agent 导致整批回滚，则逐条
    /// 隔离出冲突项并记录，其余 thread 仍完成回填。无法确定归属的旧记录保持 `NULL`。
    pub async fn backfill_agent_identity(&self) -> Result<usize> {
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
    ///
    /// Never closes the injected shared `pl_bus::Bus`; the owning runtime closes it on shutdown.
    pub fn request_close(&self) {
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
            lease.set_live_source(None);
            lease.state().ended = true;
        }
        leases.clear();
        drop(leases);
        self.inner.cancellation.cancel();
        self.inner.wake.notify_one();
        self.inner.global.request_close();
    }

    /// 等待投影任务退出，用最终水位结算并发最后快照，再关闭全局投影。
    /// 写入器已封闭时先 join 它，最后快照因此覆盖已提交事实；账本仍可供关闭期导出读取。
    pub async fn close_projections(&self) -> Result<()> {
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
        }
        for agent in self.inner.projection.settle() {
            if let Err(error) = self.inner.projection.refresh(&agent).await {
                tracing::warn!(%error, agent = %agent.agent_id, "final agent snapshot read failed");
            }
        }
        self.inner.projection.close();
        self.inner.global.close().await
    }

    /// 关闭统计投影以及本服务拥有的账本。需要在关闭期导出的宿主先关闭投影，
    /// 等账本消费者结束后再通过同一个 CallsStore 释放数据库连接。
    pub async fn close(&self) -> Result<()> {
        self.close_projections().await?;
        self.inner.calls.close().await
    }
}

fn fact_record_id(fact: &StatisticsFact) -> Option<&str> {
    match fact {
        StatisticsFact::NativeReceipt { receipt, .. } => Some(receipt.attempt_id.as_str()),
        StatisticsFact::AcpTerminal(observation) => Some(observation.record_id.as_str()),
        StatisticsFact::AcpGeneration(generation) => Some(generation.record_id.as_str()),
        StatisticsFact::AcpCost(_) => None,
    }
}

fn fact_run_id(fact: &StatisticsFact) -> Option<&str> {
    match fact {
        StatisticsFact::NativeReceipt { run_id, .. } => run_id.as_deref(),
        StatisticsFact::AcpTerminal(observation) => observation.correlation.run_id.as_deref(),
        StatisticsFact::AcpGeneration(generation) => Some(generation.run_id.as_str()),
        StatisticsFact::AcpCost(_) => None,
    }
}

fn admission_error_reason(error: StatisticsAdmissionError) -> AdmissionGapReason {
    match error {
        StatisticsAdmissionError::QueueFull => AdmissionGapReason::QueueFull,
        StatisticsAdmissionError::Closed => AdmissionGapReason::WriterClosed,
        StatisticsAdmissionError::Unattributed { .. } => AdmissionGapReason::Unattributed,
        StatisticsAdmissionError::Invalid { .. } => AdmissionGapReason::Invalid,
        StatisticsAdmissionError::Conflict { .. } => AdmissionGapReason::Conflict,
    }
}

struct ActiveLiveSub {
    attachment_id: u64,
    execution: AgentExecutionKey,
    source: Arc<dyn NativeLiveSource>,
    last_cut: Option<(any_agent::thread::current::RuntimeEpoch, u64)>,
    sub: pl_bus::Subscription<(), pl_bus::Signal>,
    cancel: CancellationToken,
}

type LiveRecvResult = (ActiveLiveSub, Option<Result<(), pl_bus::RecvError>>);

async fn spawn_live_recv(mut entry: ActiveLiveSub) -> LiveRecvResult {
    let result = tokio::select! {
        biased;
        () = entry.cancel.cancelled() => None,
        changed = entry.sub.changed() => Some(changed),
    };
    (entry, result)
}

fn apply_live_cut(
    inner: &ServiceInner,
    entry: &mut ActiveLiveSub,
    cut: any_agent::thread::ApiLiveCut,
) {
    if let Some((prev_epoch, prev_rev)) = entry.last_cut {
        if prev_epoch != cut.runtime_epoch {
            inner
                .projection
                .reset_live_epoch(&entry.execution.agent, &entry.execution.instance_id);
        } else if cut.revision <= prev_rev {
            // Duplicate or stale cut: ignore without disturbing baseline.
            return;
        }
    }
    entry.last_cut = Some((cut.runtime_epoch, cut.revision));
    let Some(sample) = cut.sample else {
        // Explicit `None` cut clears foreground state and differential rate baseline synchronously.
        inner
            .projection
            .clear_live_attempt(&entry.execution.agent, &entry.execution.instance_id);
        return;
    };
    let usage_invalid = sample.usage_status.is_some_and(|status| {
        crate::usage_report_status(status) == crate::UsageReportStatus::Invalid
    });
    if usage_invalid {
        inner
            .projection
            .clear_live_attempt(&entry.execution.agent, &entry.execution.instance_id);
        return;
    }
    if let Some(observation) = native::live_sample_observation(&entry.execution, &sample) {
        inner
            .projection
            .observe_live(&entry.execution.agent, &observation);
    } else if !sample.foreground
        || matches!(sample.phase, any_agent::thread::ApiLivePhase::Finished(_))
    {
        inner
            .projection
            .clear_live_attempt(&entry.execution.agent, &entry.execution.instance_id);
    }
}

/// Keeps on-demand `API_LIVE_CHANGED` `Signal` subscriptions attached ONLY while an agent has
/// active observers and a bound Native execution source. Zero observers = zero subscriptions.
fn reconcile_live_subscriptions(
    inner: &ServiceInner,
    next_attachment_id: &mut u64,
    active_instances: &mut HashMap<AgentKey, (u64, String, CancellationToken)>,
    live_reads: &mut FuturesUnordered<
        Pin<Box<dyn std::future::Future<Output = LiveRecvResult> + Send>>,
    >,
) {
    let observed: HashSet<AgentKey> = inner.projection.observed_agents().into_iter().collect();
    // Collect desired `(agent, execution, live_source)` pairs without holding the leases lock.
    let desired: Vec<(AgentExecutionKey, Arc<dyn NativeLiveSource>)> = {
        let leases = inner
            .leases
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        leases
            .values()
            .filter(|lease| observed.contains(&lease.execution().agent))
            .filter_map(|lease| {
                let source = lease.live_source()?;
                Some((lease.execution().clone(), source))
            })
            .collect()
    };
    let desired_keys: HashMap<&AgentKey, &str> = desired
        .iter()
        .map(|(exec, _)| (&exec.agent, exec.instance_id.as_str()))
        .collect();
    // Cancel & remove unobserved or replaced agents immediately so `pl-bus` reclaims the channel.
    active_instances.retain(|agent, (_, instance_id, cancel)| {
        let keep = desired_keys
            .get(agent)
            .is_some_and(|want| *want == instance_id.as_str());
        if !keep {
            cancel.cancel();
        }
        keep
    });
    for (execution, source) in desired {
        if active_instances
            .get(&execution.agent)
            .is_some_and(|(_, existing, _)| existing == &execution.instance_id)
        {
            continue;
        }
        // Register Signal -> mark_current -> read authoritative Owner ApiLiveCut.
        let Ok(mut sub) = source.subscribe_api_live_signal() else {
            continue;
        };
        sub.mark_current();
        let cut = source.api_live_cut();
        let cancel = CancellationToken::new();
        let attachment_id = *next_attachment_id;
        *next_attachment_id = next_attachment_id.wrapping_add(1).max(1);
        let mut entry = ActiveLiveSub {
            attachment_id,
            execution: execution.clone(),
            source,
            last_cut: None,
            sub,
            cancel: cancel.clone(),
        };
        apply_live_cut(inner, &mut entry, cut);
        active_instances.insert(
            execution.agent,
            (attachment_id, execution.instance_id, cancel),
        );
        live_reads.push(Box::pin(spawn_live_recv(entry)));
    }
}

/// 投影循环：Live 最新值合并、按需 `API_LIVE_CHANGED` 切面拉取、ticket 结算、脏槽按观察者读库、
/// Live 节流发布。
///
/// 任务只持 `Weak`：服务释放即退出，不留下持有已关闭数据库的后台任务。
async fn run_projection(weak: Weak<ServiceInner>, cancellation: CancellationToken) {
    let Some((mut materials, wake, reclaim_wake, wake_bus)) = weak.upgrade().map(|inner| {
        (
            inner.calls.subscribe_materials(),
            inner.wake.clone(),
            inner.reclaim_wake.clone(),
            inner.wake_bus.clone(),
        )
    }) else {
        return;
    };
    let mut timer: Option<Pin<Box<tokio::time::Sleep>>> = None;
    let mut live_deadline: Option<std::time::Instant> = None;
    let mut refreshing = HashSet::new();
    let mut reads = FuturesUnordered::new();
    let mut next_attachment_id: u64 = 1;
    let mut active_live_instances: HashMap<AgentKey, (u64, String, CancellationToken)> =
        HashMap::new();
    let mut live_reads: FuturesUnordered<
        Pin<Box<dyn std::future::Future<Output = LiveRecvResult> + Send>>,
    > = FuturesUnordered::new();
    loop {
        let live_wait = async {
            match &mut timer {
                Some(sleep) => sleep.await,
                None => std::future::pending::<()>().await,
            }
        };
        let (flush_live, live_event) = tokio::select! {
            _ = cancellation.cancelled() => break,
            _ = wake.notified() => {
                // 受理与状态变化同样是本 owner 的提交事实：按域唤醒全局读端。
                wake_bus.notify(StatisticsWakeScope::Committed);
                (false, None)
            }
            _ = reclaim_wake.notified() => {
                // Observer attach/drop only reconciles on-demand `API_LIVE_CHANGED` subscriptions.
                (false, None)
            }
            Some(agent) = reads.next(), if !reads.is_empty() => {
                refreshing.remove(&agent);
                (false, None)
            }
            Some(event) = live_reads.next(), if !live_reads.is_empty() => {
                (false, Some(event))
            }
            changed = materials.changed() => {
                if changed.is_err() {
                    break;
                }
                materials.borrow_and_update();
                // 写入器完成实际事务后按域唤醒；信号可合并，不携带事实。
                wake_bus.notify(StatisticsWakeScope::Committed);
                (false, None)
            }
            _ = live_wait => (
                live_deadline.is_some_and(|deadline| deadline <= std::time::Instant::now()),
                None,
            ),
        };
        let Some(inner) = weak.upgrade() else {
            break;
        };
        if let Some((mut entry, Some(result))) = live_event {
            let still_active = active_live_instances
                .get(&entry.execution.agent)
                .is_some_and(|(active_id, instance_id, cancel)| {
                    *active_id == entry.attachment_id
                        && instance_id == &entry.execution.instance_id
                        && !cancel.is_cancelled()
                });
            if still_active {
                match result {
                    Ok(()) => {
                        entry.sub.mark_current();
                        let cut = entry.source.api_live_cut();
                        apply_live_cut(&inner, &mut entry, cut);
                        live_reads.push(Box::pin(spawn_live_recv(entry)));
                    }
                    Err(pl_bus::RecvError::Lagged { .. }) => {
                        entry.sub.mark_current();
                        inner
                            .projection
                            .mark_lag(&entry.execution.agent, &entry.execution.instance_id);
                        let cut = entry.source.api_live_cut();
                        apply_live_cut(&inner, &mut entry, cut);
                        live_reads.push(Box::pin(spawn_live_recv(entry)));
                    }
                    Err(pl_bus::RecvError::Closed) => {
                        active_live_instances.remove(&entry.execution.agent);
                        inner.projection.clear_live_attempt(
                            &entry.execution.agent,
                            &entry.execution.instance_id,
                        );
                    }
                }
            }
        }
        reconcile_live_subscriptions(
            &inner,
            &mut next_attachment_id,
            &mut active_live_instances,
            &mut live_reads,
        );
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
    drop(live_reads);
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

#[cfg(feature = "test-support")]
pub mod test_support;

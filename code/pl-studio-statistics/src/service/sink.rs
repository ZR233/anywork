//! 绑定到一次执行实例的写端：弱引用服务 + 可撤销租约；clone 共享同一执行租约。
//!
//! Durable facts go exclusively through [`StatisticsSink::try_submit_fact`] which returns
//! [`AdmissionTicket`] synchronously without awaiting SQL, reading logs, waiting on observers,
//! or executing arbitrary callbacks. Non-durable context/live/end notifications use
//! [`StatisticsSink::try_submit`].
//!
//! `LiveForwarder` is completely removed: Native live samples are observed on demand via
//! [`super::native::NativeLiveSource`] only while the agent has active observers.

use std::sync::{Arc, Mutex, MutexGuard, Weak};

use crate::{
    AdmissionTicket, AgentExecutionKey, LiveObservation, StatisticsAdmissionError,
    StatisticsFact, StatisticsGapKind, StatisticsInput,
};
use pl_protocol::ThreadId;

use super::ServiceInner;
use super::native::NativeLiveSource;

/// 一次物化执行的租约；由服务登记，sink 只持有 `Arc`。
pub(crate) struct Lease {
    execution: AgentExecutionKey,
    root_thread_id: ThreadId,
    pub(super) service: Weak<ServiceInner>,
    state: Mutex<LeaseState>,
    /// Optional on-demand Native live sample source (no per-execution forwarding task).
    pub(super) live_source: Mutex<Option<Arc<dyn NativeLiveSource>>>,
}

#[derive(Default)]
pub(crate) struct LeaseState {
    /// `ExecutionEnded` 已受理或租约被撤销：之后的全部输入都被拒绝。
    pub(super) ended: bool,
    /// 绑定身份非法时的固定拒绝原因；优先于其他状态返回。
    pub(super) rejection: Option<StatisticsAdmissionError>,
    /// 当前前台 attempt 的最新 Live 样本；只保留最新值，由投影任务合并。
    pub(super) live: Option<LiveObservation>,
}

impl Lease {
    pub(super) fn new(
        execution: AgentExecutionKey,
        root_thread_id: ThreadId,
        service: Weak<ServiceInner>,
    ) -> Self {
        Self {
            execution,
            root_thread_id,
            service,
            state: Mutex::new(LeaseState::default()),
            live_source: Mutex::new(None),
        }
    }

    pub(crate) fn execution(&self) -> &AgentExecutionKey {
        &self.execution
    }

    pub(crate) fn root_thread_id(&self) -> &ThreadId {
        &self.root_thread_id
    }

    pub(super) fn state(&self) -> MutexGuard<'_, LeaseState> {
        self.state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    pub(super) fn live_source(&self) -> Option<Arc<dyn NativeLiveSource>> {
        self.live_source
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone()
    }

    pub(super) fn set_live_source(&self, source: Option<Arc<dyn NativeLiveSource>>) {
        *self
            .live_source
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = source;
    }

    /// 登记绑定期的固定拒绝原因（例如执行实例身份为空）。
    pub(super) fn reject(&self, error: StatisticsAdmissionError) {
        self.state().rejection = Some(error);
    }
}

impl Drop for Lease {
    /// 最后一个 sink clone 释放即结束这次执行：登记被撤销，前台 live 状态随之结束。
    fn drop(&mut self) {
        if let Some(service) = self.service.upgrade() {
            service.lease_dropped(&self.execution);
        }
    }
}

/// 生产者持有的写端；`AgentKey` 绑定在租约上，不出现在任何输入事实里。
#[derive(Clone)]
pub struct StatisticsSink {
    lease: Arc<Lease>,
}

impl std::fmt::Debug for StatisticsSink {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("StatisticsSink")
            .field("execution", &self.lease.execution)
            .finish_non_exhaustive()
    }
}

impl StatisticsSink {
    pub(super) fn new(lease: Arc<Lease>) -> Self {
        Self { lease }
    }

    /// Synchronously admit one durable statistics fact bound to this execution lease.
    ///
    /// Never awaits, never executes caller callbacks, never blocks on observers or SQL.
    pub fn try_submit_fact(
        &self,
        fact: StatisticsFact,
    ) -> Result<AdmissionTicket, StatisticsAdmissionError> {
        let Some(service) = self.lease.service.upgrade() else {
            return Err(StatisticsAdmissionError::Closed);
        };
        service.submit_fact(&self.lease, fact)
    }

    /// Synchronously submit one non-durable observation (`Live` / `Context` / `ExecutionEnded`).
    pub fn try_submit(&self, input: StatisticsInput) -> Result<(), StatisticsAdmissionError> {
        let Some(service) = self.lease.service.upgrade() else {
            return Err(StatisticsAdmissionError::Closed);
        };
        service.submit(&self.lease, input)
    }

    /// 生产者自己发现的缺口（如 Live 订阅 Lagged、测量源不可用）；立即进入健康标记。
    ///
    /// `LiveGap` only resets the differential rate baseline and never enters
    /// `statistics_admission_gaps` or cumulative `FieldCoverage`.
    pub fn mark_gap(&self, kind: StatisticsGapKind) {
        if let Some(service) = self.lease.service.upgrade() {
            service.producer_gap(&self.lease, kind);
        }
    }

    pub fn execution(&self) -> &AgentExecutionKey {
        &self.lease.execution
    }

    pub(super) fn lease(&self) -> &Arc<Lease> {
        &self.lease
    }
}

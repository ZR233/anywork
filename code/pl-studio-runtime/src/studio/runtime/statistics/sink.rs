//! 绑定到一次执行实例的写端：弱引用服务 + 可撤销租约；clone 共享同一执行租约。
//!
//! `try_submit` 同步非阻塞：Live 只写入本实例的最新值槽，终态/测量/费用只做字段搬运并
//! 交回 `CallsStore` 的同步 admission（入队、分配 ticket），不在调用线程查 SQL、读日志、
//! 等待 GUI 或序列化大正文。租约随 `ExecutionEnded`、永久删除、服务关闭或最后一个 sink
//! clone 释放而结束；结束后全部输入返回 [`StatisticsAdmissionError::Closed`]。

use std::collections::VecDeque;
use std::sync::{Arc, Mutex, MutexGuard, Weak};

use pl_protocol::ThreadId;
use pl_studio_statistics::{
    AgentExecutionKey, LiveObservation, StatisticsAdmissionError, StatisticsGapKind,
    StatisticsInput, TerminalObservation,
};

use super::ServiceInner;

/// 每个执行实例为 AGY 补全保留的冻结终态数；与测量请求队列同量级，超出的最旧记录被淘汰。
pub(crate) const MEASUREMENT_CANDIDATES: usize = 32;

/// 一次物化执行的租约；由服务登记，sink 只持有 `Arc`。
pub(crate) struct Lease {
    execution: AgentExecutionKey,
    root_thread_id: ThreadId,
    pub(super) service: Weak<ServiceInner>,
    state: Mutex<LeaseState>,
}

#[derive(Default)]
pub(crate) struct LeaseState {
    /// `ExecutionEnded` 已受理或租约被撤销：之后的全部输入都被拒绝。
    pub(super) ended: bool,
    /// 绑定身份非法时的固定拒绝原因；优先于其他状态返回。
    pub(super) rejection: Option<StatisticsAdmissionError>,
    /// 当前前台 attempt 的最新 Live 样本；只保留最新值，由投影任务合并。
    pub(super) live: Option<LiveObservation>,
    /// 最近受理、可被 AGY 补全的终态冻结副本（有界）。
    candidates: VecDeque<(String, TerminalObservation)>,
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

    /// 登记绑定期的固定拒绝原因（例如执行实例身份为空）。
    pub(super) fn reject(&self, error: StatisticsAdmissionError) {
        self.state().rejection = Some(error);
    }

    /// 保留一条可补全的终态副本；同 record 只保留最新。
    pub(super) fn retain_candidate(&self, terminal: TerminalObservation) {
        let mut state = self.state();
        state
            .candidates
            .retain(|(record_id, _)| *record_id != terminal.record_id);
        state
            .candidates
            .push_back((terminal.record_id.clone(), terminal));
        while state.candidates.len() > MEASUREMENT_CANDIDATES {
            state.candidates.pop_front();
        }
    }
}

impl LeaseState {
    pub(super) fn measurement_candidate(&self, record_id: &str) -> Option<TerminalObservation> {
        self.candidates
            .iter()
            .find(|(candidate, _)| candidate == record_id)
            .map(|(_, terminal)| terminal.clone())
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
pub(crate) struct StatisticsSink {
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

    /// 同步受理一条事实；成功只代表 admission，durability 由唯一 writer 推进。
    #[cfg_attr(
        not(test),
        expect(
            dead_code,
            reason = "producers and readers are wired by the next stage"
        )
    )]
    pub(crate) fn try_submit(
        &self,
        input: StatisticsInput,
    ) -> Result<(), StatisticsAdmissionError> {
        let Some(service) = self.lease.service.upgrade() else {
            return Err(StatisticsAdmissionError::Closed);
        };
        service.submit(&self.lease, input)
    }

    /// 生产者自己发现的缺口（如 Live 订阅 Lagged、测量源不可用）；立即进入健康标记。
    #[cfg_attr(
        not(test),
        expect(
            dead_code,
            reason = "producers and readers are wired by the next stage"
        )
    )]
    pub(crate) fn mark_gap(&self, kind: StatisticsGapKind) {
        if let Some(service) = self.lease.service.upgrade() {
            service.producer_gap(&self.lease, kind);
        }
    }

    #[cfg_attr(
        not(test),
        expect(
            dead_code,
            reason = "producers and readers are wired by the next stage"
        )
    )]
    pub(crate) fn execution(&self) -> &AgentExecutionKey {
        &self.lease.execution
    }

    pub(super) fn lease(&self) -> &Arc<Lease> {
        &self.lease
    }
}

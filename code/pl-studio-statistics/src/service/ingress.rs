//! 统一 durable ingress：把已转换的存储事实同步交给 `CallsStore` 现有 admission。
//!
//! 不新建第二个队列：受理、ticket、4096 条/64 MiB 预算、批写、重试与诊断全部沿用
//! 唯一 writer。Native 与 ACP 事实统一经过本模块进入同一队列。

use std::sync::Arc;

use crate::StatisticsAdmissionError;
use crate::ledger::calls::{
    AcpCostFact, AcpGenerationFact, AcpTerminalFact, CallIdentity, CallsStore,
};

pub(super) struct Ingress {
    calls: CallsStore,
}

impl Ingress {
    pub(super) fn new(calls: CallsStore) -> Self {
        Self { calls }
    }

    /// 受理一条原生物理子尝试回执；与 ACP 事实共用同一有界队列。
    pub(super) fn native_receipt(
        &self,
        root_thread_id: &str,
        thread_id: &str,
        run_id: Option<Arc<str>>,
        identity: Option<CallIdentity>,
        receipt: any_agent::model::ApiCallEvent,
    ) -> Result<u64, StatisticsAdmissionError> {
        self.calls
            .admit_native_receipt(root_thread_id, thread_id, run_id, identity, receipt)
            .map_err(|error| self.classify(error))
    }

    /// 受理一个 ACP 终态；同一事实重放为 no-op，冲突由 writer 标记缺口而不覆盖。
    pub(super) fn terminal(&self, fact: AcpTerminalFact) -> Result<u64, StatisticsAdmissionError> {
        self.calls
            .admit_acp_terminal(fact)
            .map_err(|error| self.classify(error))
    }

    /// 受理一条已归属的 AGY 生成明细；它可以先于所属 prompt 终态。
    pub(super) fn generation(
        &self,
        fact: AcpGenerationFact,
    ) -> Result<u64, StatisticsAdmissionError> {
        self.calls
            .admit_acp_generation(fact)
            .map_err(|error| self.classify(error))
    }

    /// 受理对端累计费用的最新状态。
    pub(super) fn cost(&self, fact: AcpCostFact) -> Result<u64, StatisticsAdmissionError> {
        self.calls
            .admit_acp_cost(fact)
            .map_err(|error| self.classify(error))
    }

    /// `stopping` 单调且在队列锁内设置：受理因停机失败后它一定为真；否则只能是队列满。
    fn classify(&self, error: anyhow::Error) -> StatisticsAdmissionError {
        if let Some(reason) = error.downcast_ref::<StatisticsAdmissionError>() {
            return *reason;
        }
        if self.calls.is_stopping() {
            tracing::debug!(%error, "statistics admission rejected because the writer is stopping");
            StatisticsAdmissionError::Closed
        } else {
            tracing::warn!(%error, "statistics admission rejected");
            StatisticsAdmissionError::QueueFull
        }
    }
}

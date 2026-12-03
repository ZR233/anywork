//! 统一 durable ingress：把已转换的存储事实同步交给 `CallsStore` 现有 admission。
//!
//! 不新建第二个队列：受理、ticket、4096 条/64 MiB 预算、批写、重试与诊断全部沿用
//! 唯一 writer。这里只把存储层的失败归为两种生产者可区分的结论：写入器已封闭（关闭）
//! 或队列已满；事实本身的合法性在转换阶段已按合同校验过。

use pl_studio_statistics::StatisticsAdmissionError;

use crate::studio::storage::calls::{AcpCostFact, AcpMeasurementFact, AcpTerminalFact, CallsStore};

pub(super) struct Ingress {
    calls: CallsStore,
}

impl Ingress {
    pub(super) fn new(calls: CallsStore) -> Self {
        Self { calls }
    }

    /// 受理一个 ACP 终态；同一事实重放为 no-op，冲突由 writer 标记缺口而不覆盖。
    pub(super) fn terminal(&self, fact: AcpTerminalFact) -> Result<u64, StatisticsAdmissionError> {
        self.calls
            .admit_acp_terminal(fact)
            .map_err(|error| self.classify(error))
    }

    /// 受理同一终态的 AGY 补全。
    pub(super) fn measurement(
        &self,
        fact: AcpMeasurementFact,
    ) -> Result<u64, StatisticsAdmissionError> {
        self.calls
            .admit_acp_measurement(fact)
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
        if self.calls.is_stopping() {
            tracing::debug!(%error, "statistics admission rejected because the writer is stopping");
            StatisticsAdmissionError::Closed
        } else {
            tracing::warn!(%error, "statistics admission rejected");
            StatisticsAdmissionError::QueueFull
        }
    }
}

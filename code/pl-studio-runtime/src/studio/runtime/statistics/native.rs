//! Native 适配的共享边界：Agent 身份到存储层身份的转换，以及绑定 sink 交付原生
//! `ApiCallEventSink` 的入口。
//!
//! 本轮只准备转换与入口，不接 Native 生产者：receipt 仍在唯一 writer 内经既有
//! `model_sub_attempt_receipt`/`PreparedRecord` 落账本，读侧的 Terminal 派生在
//! `storage/calls/agent_read.rs`。生产者接线时只新增适配器与装配，不改持久化合同。

use std::sync::Arc;

use pl_studio_statistics::{AgentExecutionKey, AgentKey, StatisticsAdmissionError};

use crate::studio::storage::calls::{CallAgentKey, CallIdentity, NativeCallSink};

use super::sink::StatisticsSink;

/// 合同身份 → 账本身份；`SessionId`/`AgentId` 的构造已保证非空，这里只保留存储层的校验。
pub(super) fn call_agent_key(agent: &AgentKey) -> Result<CallAgentKey, StatisticsAdmissionError> {
    CallAgentKey::new(agent.session_id.as_str(), agent.agent_id.as_str()).map_err(|_| {
        StatisticsAdmissionError::Invalid {
            reason: "agent statistics identity must not be empty",
        }
    })
}

/// 一次物化执行 → 账本执行身份；`instance_id` 由绑定方保证唯一且非空。
pub(super) fn call_identity(
    execution: &AgentExecutionKey,
) -> Result<CallIdentity, StatisticsAdmissionError> {
    CallIdentity::new(
        call_agent_key(&execution.agent)?,
        execution.instance_id.clone(),
    )
    .map_err(|_| StatisticsAdmissionError::Invalid {
        reason: "agent execution instance identity must not be empty",
    })
}

impl StatisticsSink {
    /// 为同一执行实例交付原生 `ApiCallEventSink`：root/thread 来自绑定身份，身份随终态
    /// 一起进入账本、累计摘要与样本；服务已关闭时不再交付。
    ///
    /// 原生事件仍走 `CallsStore` 现有的 native 通道与唯一 writer，本入口不改变其受理语义。
    #[cfg_attr(
        not(test),
        expect(
            dead_code,
            reason = "Native producers bind through this in the next stage"
        )
    )]
    pub(crate) fn native_call_sink(
        &self,
        run_id: Option<Arc<str>>,
    ) -> Result<NativeCallSink, StatisticsAdmissionError> {
        let service = self
            .lease()
            .service
            .upgrade()
            .ok_or(StatisticsAdmissionError::Closed)?;
        service.native_call_sink(self.lease(), run_id)
    }
}

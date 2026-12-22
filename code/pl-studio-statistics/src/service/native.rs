//! Native 适配的共享边界：Agent 身份到存储层身份的转换、绑定 sink 交付原生
//! `ApiCallEventSink` 的入口，以及按需观察 `API_LIVE_CHANGED`（`Signal`）与读取 `ApiLiveCut` 的窄接口。
//!
//! `LiveForwarder` 及其每执行转发任务已完全删除。Native 终态与 ACP 事实统一经过
//! [`StatisticsSink::try_submit_fact`] 进入 `CallsStore` 唯一有界队列与 writer。
//! Live 速率仅在该 Agent 存在活跃观察者时按需订阅 `API_LIVE_CHANGED`（`Signal`）并拉取
//! Owner `api_live_cut()` 基线，无观察者零订阅零开销；`Lagged` 只清除 `LiveRateReducer`
//! 基线并标 `health.live_gap`，永不写入 `statistics_admission_gaps` 或污染 `FieldCoverage`。

use std::sync::Arc;

use crate::{
    AgentExecutionKey, AgentKey, Evidence, LiveObservation, StatisticsAdmissionError,
    StatisticsFact, StatisticsPhase,
};

use any_agent::model::ApiCallEvent;
use any_agent::thread::{AgentHost, ApiCallEventSink, ApiLivePhase, ApiLiveSample};
use anyhow::Context as _;
use pl_model_types::model::session::{ReceiptAdmissionError, ReceiptTicket};

use crate::ledger::calls::{CallAgentKey, CallIdentity};

use super::sink::StatisticsSink;
use super::{StatisticsService, new_instance_id};

use any_agent::thread::ApiLiveCut;

/// Narrow on-demand source for a Native execution's authoritative foreground [`ApiLiveCut`].
///
/// The statistics service attaches a coalescing `Signal` subscription on `API_LIVE_CHANGED`
/// only while the bound agent has active observers — zero forwarding tasks, zero dual `Latest`
/// cache, and zero work when unobserved.
pub trait NativeLiveSource: Send + Sync + std::fmt::Debug {
    /// Reads the owner's single authoritative foreground [`ApiLiveCut`] synchronously.
    fn api_live_cut(&self) -> ApiLiveCut;
    /// Registers a coalescing `Signal` subscription on `API_LIVE_CHANGED`.
    /// Call before `mark_current()` + [`Self::api_live_cut`] to avoid missing a concurrent transition.
    fn subscribe_api_live_signal(
        &self,
    ) -> Result<pl_bus::Subscription<(), pl_bus::Signal>, pl_bus::BusClosed>;
}

impl NativeLiveSource for AgentHost {
    fn api_live_cut(&self) -> ApiLiveCut {
        AgentHost::api_live_cut(self)
    }

    fn subscribe_api_live_signal(
        &self,
    ) -> Result<pl_bus::Subscription<(), pl_bus::Signal>, pl_bus::BusClosed> {
        AgentHost::subscribe_api_live_signal(self)
    }
}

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

/// 独立宿主（无桌面目录）的单成员执行身份：由其既有持久化 id 显式构造 session/agent/thread
/// 三种类型身份，字节互不相同，不冒充 Studio 目录成员；thread 即其会话 root。
///
/// # Errors
///
/// 持久化 id 为空时返回协议层的身份错误。
pub(super) fn isolated_identity(persisted_id: &str) -> anyhow::Result<AgentExecutionKey> {
    Ok(AgentExecutionKey {
        agent: AgentKey {
            session_id: pl_protocol::SessionId::new(format!("isolated-session:{persisted_id}"))?,
            agent_id: pl_protocol::AgentId::new(format!("isolated-agent:{persisted_id}"))?,
        },
        thread_id: pl_protocol::ThreadId::new(persisted_id)
            .context("isolated statistics thread identity")?,
        instance_id: new_instance_id(),
    })
}

/// Core receipt admission port delegating straight to [`StatisticsSink::try_submit_fact`].
///
/// Converges Native receipts with ACP facts onto one admission path and never swallows errors.
#[derive(Debug, Clone)]
pub struct NativeStatisticsSink {
    sink: StatisticsSink,
    run_id: Option<Arc<str>>,
}

impl ApiCallEventSink for NativeStatisticsSink {
    fn try_admit_receipt(
        &self,
        receipt: ApiCallEvent,
    ) -> Result<ReceiptTicket, ReceiptAdmissionError> {
        self.sink
            .try_submit_fact(StatisticsFact::NativeReceipt {
                receipt,
                run_id: self.run_id.clone(),
            })
            .map(|ticket| ReceiptTicket(ticket.0))
            .map_err(|error| match error {
                StatisticsAdmissionError::QueueFull => ReceiptAdmissionError::QueueFull,
                StatisticsAdmissionError::Closed => ReceiptAdmissionError::Closed,
                StatisticsAdmissionError::Unattributed { reason }
                | StatisticsAdmissionError::Invalid { reason }
                | StatisticsAdmissionError::Conflict { reason } => {
                    ReceiptAdmissionError::Rejected { reason }
                }
            })
    }
}

impl StatisticsSink {
    /// Delivers the narrow `ApiCallEventSink` delegating straight to [`Self::try_submit_fact`].
    pub(crate) fn native_call_sink(
        &self,
        run_id: Option<Arc<str>>,
    ) -> Result<NativeStatisticsSink, StatisticsAdmissionError> {
        let service = self
            .lease()
            .service
            .upgrade()
            .ok_or(StatisticsAdmissionError::Closed)?;
        let lease = self.lease();
        let state = lease.state();
        if let Some(error) = state.rejection {
            return Err(error);
        }
        let ended = state.ended;
        drop(state);
        if ended || service.closed() {
            return Err(StatisticsAdmissionError::Closed);
        }
        let _ = call_identity(lease.execution())?;
        Ok(NativeStatisticsSink {
            sink: self.clone(),
            run_id,
        })
    }
}

impl StatisticsService {
    /// Binds one materialized Native execution: registers the lease, records the on-demand
    /// [`NativeLiveSource`] (NO forwarding task is spawned!), and returns the unified
    /// [`NativeStatisticsSink`].
    ///
    /// # Errors
    ///
    /// Returns [`StatisticsAdmissionError`] if the service is closed or the identity is invalid.
    pub fn bind_native_execution(
        &self,
        execution: AgentExecutionKey,
        thread: &AgentHost,
        run_id: Option<Arc<str>>,
    ) -> Result<NativeStatisticsSink, StatisticsAdmissionError> {
        self.bind_native_execution_with_source(execution, Arc::new(thread.clone()), run_id)
    }

    /// Same as [`Self::bind_native_execution`], accepting any [`NativeLiveSource`].
    pub fn bind_native_execution_with_source(
        &self,
        execution: AgentExecutionKey,
        live_source: Arc<dyn NativeLiveSource>,
        run_id: Option<Arc<str>>,
    ) -> Result<NativeStatisticsSink, StatisticsAdmissionError> {
        let sink = self.bind(execution);
        sink.lease().set_live_source(Some(live_source));
        let native = sink.native_call_sink(run_id)?;
        self.inner.wake.notify_one();
        Ok(native)
    }

    /// 独立宿主成员的执行身份（见 [`isolated_identity`]）；实例 id 由服务统一分配。
    ///
    /// # Errors
    ///
    /// 持久化 id 为空时返回协议层的身份错误。
    pub fn isolated_execution(&self, persisted_id: &str) -> anyhow::Result<AgentExecutionKey> {
        isolated_identity(persisted_id)
    }

    /// Synchronously retires one Native execution lease, clears its on-demand live source,
    /// and ends foreground live state. No forwarding task exists to join.
    pub async fn end_native_execution(&self, execution: &AgentExecutionKey) {
        let Some(lease) = self
            .inner
            .leases
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .get(execution)
            .cloned()
        else {
            return;
        };
        lease.set_live_source(None);
        let _ = self
            .inner
            .submit(&lease, crate::StatisticsInput::ExecutionEnded);
    }
}

/// Converts a foreground [`ApiLiveSample`] into a [`LiveObservation`] for `LiveRateReducer`.
///
/// Returns `None` for non-foreground samples, finished attempts, or invalid usage (which should
/// clear the differential baseline instead of feeding a bogus sample).
pub(crate) fn live_sample_observation(
    execution: &AgentExecutionKey,
    sample: &ApiLiveSample,
) -> Option<LiveObservation> {
    if !sample.foreground || matches!(sample.phase, ApiLivePhase::Finished(_)) {
        return None;
    }
    let usage_status = sample
        .usage_status
        .map(crate::usage_report_status)
        .unwrap_or(crate::UsageReportStatus::Missing);
    if usage_status == crate::UsageReportStatus::Invalid {
        return None;
    }
    let phase = match sample.phase {
        ApiLivePhase::Connecting | ApiLivePhase::Submitted => StatisticsPhase::Preparing,
        ApiLivePhase::FirstOutput(_) | ApiLivePhase::Streaming => StatisticsPhase::Running,
        ApiLivePhase::Finished(_) => return None,
    };
    Some(LiveObservation {
        instance_id: execution.instance_id.clone(),
        run_id: sample.request_id.to_string(),
        turn_id: Some(sample.turn_id.to_string()),
        purpose: None,
        transport_attempt: sample.transport_attempt,
        source_sequence: sample.api_seq,
        elapsed_ms: sample.elapsed_ms,
        output_tokens: sample.cumulative_output_tokens,
        context_used_tokens: sample.context_used_tokens,
        context_size_tokens: sample.context_size_tokens,
        phase,
        usage_status,
        evidence: Evidence::Measured,
    })
}

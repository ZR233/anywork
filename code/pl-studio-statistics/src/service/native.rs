//! Native 适配的共享边界：Agent 身份到存储层身份的转换、绑定 sink 交付原生
//! `ApiCallEventSink` 的入口，以及每个物化 Native 执行的低层 Live 转发任务。
//!
//! 原生终态与 ACP 共用 `CallsStore` 的有界队列与唯一 writer（`kind='native'`，身份随回执进入
//! 账本行、累计摘要与样本）。Live 不由 GUI 或 ThreadObservation 计算：统计适配器为每个
//! 物化执行拥有一个订阅 Core `ApiTelemetryBus` 的转发任务，订阅先于执行建立，收到
//! `ApiStatsBatch` 后转成 `StatisticsInput::Live`；`Lagged` 清除本实例的差分基线并标记
//! live gap，后续两条有效同 attempt 观测重新计算。任务随执行实例关闭。

use std::sync::{Arc, Weak};

use crate::{
    AgentExecutionKey, AgentKey, Evidence, LiveObservation, StatisticsAdmissionError,
    StatisticsGapKind, StatisticsInput, StatisticsPhase,
};
use tokio::sync::broadcast;
use tokio::task::JoinHandle;
use tokio_util::sync::CancellationToken;

use any_agent::model::ApiCallEvent;
use any_agent::thread::{
    AgentHost, ApiCallEventSink, ApiStatsBatch, ApiStatsObservation, ApiStatsSubscription,
};
use any_agent::usage::{UsageStatus, analyze_usage};
use anyhow::Context as _;

use crate::ledger::calls::{CallAgentKey, CallIdentity, NativeCallSink};

use super::sink::{Lease, StatisticsSink};
use super::{ServiceInner, StatisticsService, new_instance_id};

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

/// Core 收据入口沿用所属执行的准入租约，在线程回调中只入队。
#[derive(Debug)]
pub struct NativeStatisticsSink {
    lease: Weak<Lease>,
    storage: NativeCallSink,
}

impl ApiCallEventSink for NativeStatisticsSink {
    fn publish(&self, receipt: ApiCallEvent) {
        let Some(lease) = self.lease.upgrade() else {
            self.storage.record_rejected_receipt();
            return;
        };
        let Some(service) = lease.service.upgrade() else {
            self.storage.record_rejected_receipt();
            return;
        };
        let lifecycle = service
            .lifecycle
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let state = lease.state();
        if !lifecycle.closed && !state.ended && state.rejection.is_none() {
            self.storage.publish(receipt);
        } else {
            self.storage.record_rejected_receipt();
        }
    }
}

impl StatisticsSink {
    /// 为同一执行实例交付原生 `ApiCallEventSink`：root/thread 来自绑定身份，身份随终态
    /// 一起进入账本、累计摘要与样本；服务已关闭时不再交付。
    ///
    /// 原始回执与 ACP 事实共用同一有界队列，由唯一 writer 解析并提交。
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
        let identity = call_identity(lease.execution())?;
        Ok(NativeStatisticsSink {
            lease: Arc::downgrade(lease),
            storage: service.calls.native_call_sink_for_agent(
                lease.root_thread_id().as_str(),
                lease.execution().thread_id.as_str(),
                run_id,
                Some(identity),
            ),
        })
    }
}

impl StatisticsService {
    /// 为一次物化 Native 执行绑定：登记租约、在该 Core owner 上建立 Live 订阅转发，并交付
    /// 带身份的原生回执入口。调用方在允许执行前调用；订阅先于任何模型调用建立。
    ///
    /// # Errors
    ///
    /// 服务已关闭或执行身份非法时返回 [`StatisticsAdmissionError`]，不交付任何入口。
    pub fn bind_native_execution(
        &self,
        execution: AgentExecutionKey,
        thread: &AgentHost,
        run_id: Option<Arc<str>>,
    ) -> Result<NativeStatisticsSink, StatisticsAdmissionError> {
        let sink = self.bind(execution);
        let native = sink.native_call_sink(run_id)?;
        if let Some(service) = sink.lease().service.upgrade() {
            let forwarder = LiveForwarder::start(
                Arc::downgrade(sink.lease()),
                Arc::downgrade(&service),
                thread,
            );
            *sink
                .lease()
                .forwarder
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner) = Some(forwarder);
        }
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

    /// 执行实例关闭：先撤销租约——停止该执行的 Live 转发、结束前台状态、关闭准入并移除
    /// 登记——再等待转发任务真实退出。
    ///
    /// 撤销不跨任何等待，在首次 poll 内同步完成：调用方即使在等待转发退出时被取消，租约
    /// 也已经结束，迟到输入被拒绝且不复活前台状态，重试是幂等 no-op，不丢任何收尾。转发
    /// 任务在等待开始前已收到取消令牌，脱离等待后自行退出，不需要任何一方补做 join。
    /// 未知或已结束的执行是 no-op；统计任务自身的问题只记录，不改变调用方的关闭结论。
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
        let forwarder = lease
            .forwarder
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .take();
        let _ = self.inner.submit(&lease, StatisticsInput::ExecutionEnded);
        if let Some(forwarder) = forwarder {
            forwarder.join().await;
        }
    }
}

/// 统计适配器拥有的低层订阅转发任务；`Drop` 取消，`join` 等待真实退出。
///
/// 任务只持租约与服务的弱引用：租约由服务登记表拥有，任务不会把执行实例留在内存里。
/// 等待被取消时任务已带取消令牌，下一次 poll 即退出，不需要任何一方补做 join。
pub(crate) struct LiveForwarder {
    cancellation: CancellationToken,
    task: Option<JoinHandle<()>>,
}

impl LiveForwarder {
    /// 先在该 owner 的 `ApiTelemetryBus` 登记读者，再启动任务；调用返回后执行才被允许开始。
    fn start(lease: Weak<Lease>, service: Weak<ServiceInner>, thread: &AgentHost) -> Self {
        let subscription = thread.subscribe_api_stats();
        let cancellation = CancellationToken::new();
        let task = tokio::spawn(forward(lease, service, subscription, cancellation.clone()));
        Self {
            cancellation,
            task: Some(task),
        }
    }

    /// 取消先于等待：即使等待方被取消，任务也会自行退出。
    async fn join(mut self) {
        self.cancellation.cancel();
        if let Some(task) = self.task.take()
            && let Err(error) = task.await
        {
            tracing::warn!(%error, "Native live statistics forwarding task panicked");
        }
    }
}

impl Drop for LiveForwarder {
    fn drop(&mut self) {
        self.cancellation.cancel();
    }
}

/// 把 Core 的传输层批量观测转成统计输入。
///
/// 服务或租约已释放即退出；订阅 `Lagged` 只作废本实例的差分基线并标记 live gap；Core
/// owner 关闭（订阅结束）意味着这次执行不会再有回执，任务自行结束租约后退出。
pub(super) async fn forward(
    lease: Weak<Lease>,
    service: Weak<ServiceInner>,
    mut stats: ApiStatsSubscription,
    cancellation: CancellationToken,
) {
    loop {
        let batch = tokio::select! {
            biased;
            () = cancellation.cancelled() => break,
            received = stats.receiver.recv() => match received {
                Ok(batch) => batch,
                Err(broadcast::error::RecvError::Lagged(skipped)) => {
                    let (Some(lease), Some(service)) = (lease.upgrade(), service.upgrade()) else {
                        break;
                    };
                    tracing::debug!(
                        skipped,
                        thread = %lease.execution().thread_id,
                        "Native live samples lagged; dropping the differential baseline",
                    );
                    service.producer_gap(&lease, StatisticsGapKind::LiveGap);
                    continue;
                }
                Err(broadcast::error::RecvError::Closed) => {
                    if let (Some(lease), Some(service)) = (lease.upgrade(), service.upgrade()) {
                        let _ = service.submit(&lease, StatisticsInput::ExecutionEnded);
                    }
                    break;
                }
            },
        };
        let (Some(lease), Some(service)) = (lease.upgrade(), service.upgrade()) else {
            break;
        };
        let Some(observation) = live_observation(lease.execution(), &batch) else {
            continue;
        };
        if service.submit(&lease, StatisticsInput::Live(observation))
            == Err(StatisticsAdmissionError::Closed)
        {
            break;
        }
    }
}

/// 一条传输层观测 → 前台 Live 事实。
///
/// 只转发非终态用量样本：终态由原生回执经账本落为 Terminal，`Finished` 不伪造事实；
/// 生产者报告无效用量时沿用原 reducer 口径直接忽略。`run_id` 是 domain 请求（物理 transport
/// sub-attempt 由 `transport_attempt` 分隔），差分因此不会跨越重试；Native 辅助调用不发布
/// 传输层遥测，`purpose` 恒为前台。
pub(crate) fn live_observation(
    execution: &AgentExecutionKey,
    batch: &ApiStatsBatch,
) -> Option<LiveObservation> {
    let ApiStatsObservation::Usage {
        totals,
        terminal: false,
    } = &batch.observation
    else {
        return None;
    };
    let analysis = analyze_usage(totals);
    if analysis.status == UsageStatus::Invalid {
        return None;
    }
    Some(LiveObservation {
        instance_id: execution.instance_id.clone(),
        run_id: batch.request_id.to_string(),
        turn_id: Some(batch.turn_id.to_string()),
        purpose: None,
        transport_attempt: batch.transport_attempt,
        source_sequence: batch.api_seq,
        elapsed_ms: batch.elapsed_ms,
        output_tokens: totals.output_tokens,
        context_used_tokens: analysis.total_tokens,
        context_size_tokens: None,
        phase: StatisticsPhase::Running,
        usage_status: crate::usage_report_status(analysis.status),
        evidence: Evidence::Measured,
    })
}

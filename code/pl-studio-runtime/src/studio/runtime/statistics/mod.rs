//! Runtime 侧统计装配与 FRB 观察入口。
//!
//! 服务 owner（写端、按 Agent 读端与订阅、全局投影）在 `pl-studio-statistics::service`；
//! 本模块只保留产品目录身份装配、`StudioRuntime` 的领域句柄与 Runtime 观察接线，
//! 不存在第二套统计实现。

pub(crate) mod events;
mod session_costs_observation;

use std::sync::Arc;

use anyhow::{Context, Result};
use pl_lifecycle::CancellationToken;
use pl_protocol::{AgentId, SessionId, ThreadId};

use pl_studio_statistics::{
    AgentKey, AgentStatisticsPage, AgentStatisticsSnapshot, CostSummary, HistoryQuery,
    StudioModelPerformanceSnapshot,
};

use crate::studio::StudioDirectoryState;
#[cfg(test)]
use crate::studio::StudioStore;
use crate::studio::runtime::latest_observation::LatestObservation;
use pl_studio_statistics::ledger::calls::CallsStore;

use pl_studio_statistics::service::AgentDirectory;
pub use pl_studio_statistics::service::{
    AgentStatisticsEvent, AgentStatisticsFeed, StatisticsQueryError,
};
pub(crate) use pl_studio_statistics::service::{
    GlobalStatisticsProjection, ResolvedAgent, StatisticsService, StatisticsSink,
};
pub use session_costs_observation::{
    CommittedSessionCosts, SessionCostsFrame, SessionCostsSnapshot, TypedSessionCostsObservation,
};

use crate::{StudioError, StudioErrorCode, StudioResult};

#[derive(Clone, Copy)]
pub struct StudioStatisticsHandle<'a> {
    runtime: &'a super::StudioRuntime,
}

impl super::StudioRuntime {
    pub fn statistics(&self) -> StudioStatisticsHandle<'_> {
        StudioStatisticsHandle { runtime: self }
    }

    /// Test fixtures use the canonical statistics owner.
    #[cfg(test)]
    pub(crate) fn statistics_service(&self) -> &StatisticsService {
        &self.statistics
    }
}

impl StudioStatisticsHandle<'_> {
    /// Refreshes committed performance materials and opens the native statistics feed.
    pub async fn open_feed(self) -> pl_studio_statistics::StatisticsFeed {
        self.runtime.statistics.subscribe_global().await
    }

    /// 打开 `statistics.token_speed.v1` 的 owner-backed latest 观察（key = `AgentKey`）。
    pub async fn observe_token_speed(
        self,
        agent: pl_studio_statistics::AgentKey,
        cancellation: pl_lifecycle::CancellationToken,
    ) -> crate::StudioResult<events::TokenSpeedObservation> {
        events::observe_token_speed(
            &self.runtime.statistics,
            agent,
            cancellation,
            self.runtime.lifecycle.observations.readers_cancellation(),
        )
        .await
    }

    pub fn observe_model_performance(
        self,
        cancellation: pl_lifecycle::CancellationToken,
    ) -> super::LatestObservation<pl_studio_statistics::StudioModelPerformanceSnapshot> {
        observe_global_model_performance(
            self.runtime.statistics.global(),
            self.runtime.owner_epoch(),
            cancellation,
            self.runtime.lifecycle.observations.readers_cancellation(),
        )
    }

    /// Opens a typed, demand-scoped observation of one session's committed costs.
    pub fn observe_session_costs(
        self,
        session_id: crate::SessionId,
        cancellation: pl_lifecycle::CancellationToken,
    ) -> TypedSessionCostsObservation {
        self.runtime
            .open_session_costs_observation_impl(session_id, cancellation)
    }

    /// 按 Agent 的统计快照：已提交材料加可选的最新实时观测，同版本发布。
    ///
    /// 未知 Agent 返回 `NotFound`；存在但无数据返回空快照（未知用量/费用，不伪造零消耗）。
    /// 冷查询不激活 Agent、不启动进程。
    pub async fn query_agent(self, agent: AgentKey) -> StudioResult<AgentStatisticsSnapshot> {
        self.runtime
            .statistics
            .query_agent(agent)
            .await
            .map(|snapshot| (*snapshot).clone())
            .map_err(studio_error_from_statistics)
    }

    /// 只读已保存的费用事实；不访问供应商、不按当前价目表重算。
    pub async fn query_agent_cost(self, agent: AgentKey) -> StudioResult<CostSummary> {
        self.runtime
            .statistics
            .query_cost(agent)
            .await
            .map_err(studio_error_from_statistics)
    }

    /// Query committed dual costs without starting any Agent or fetching live prices.
    /// Time ranges are half-open UTC seconds; account/model/day grouping may replay
    /// the indexed facts because selection must precede filtering.
    pub async fn query_usage_costs(
        self,
        query: &pl_studio_statistics::CostQuery<'_>,
    ) -> StudioResult<pl_studio_statistics::CostProjection> {
        self.runtime
            .statistics
            .ensure_open()
            .map_err(studio_error_from_statistics)?;
        self.runtime
            .statistics
            .read_cost_query(query)
            .await
            .map_err(|error| {
                tracing::warn!(%error, "unable to read committed dual costs");
                StudioError::internal()
            })
    }

    /// 按 Agent 的 keyset 历史页：`recorded_at DESC, kind ASC, record_id DESC` 稳定排序，
    /// cursor 为上一页最后一条，limit 默认 64、上限 128。
    pub async fn query_agent_history(
        self,
        agent: AgentKey,
        query: HistoryQuery,
    ) -> StudioResult<AgentStatisticsPage> {
        self.runtime
            .statistics
            .query_history(agent, query)
            .await
            .map_err(studio_error_from_statistics)
    }

    /// 打开一个 Agent 的 latest-value 只读订阅；首帧是注册时同 revision 的完整基线。
    pub async fn open_agent_feed(self, agent: AgentKey) -> StudioResult<AgentStatisticsFeed> {
        self.runtime
            .statistics
            .open_agent_statistics_feed(agent)
            .await
            .map_err(studio_error_from_statistics)
    }
}

/// 目录解析出的成员身份与会话 root；`root_thread_id` 只用于账本关联、run export 与删除。
#[derive(Clone)]

/// 产品目录（`StudioDirectoryState`）作为统计身份来源。
struct ProductDirectory {
    events: StudioDirectoryState,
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

pub(crate) fn studio_error_from_statistics(error: StatisticsQueryError) -> StudioError {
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

/// 装配唯一的统计服务：生产目录身份来自 `StudioDirectoryState`。
pub(crate) fn new_statistics_service(
    calls: CallsStore,
    directory_state: StudioDirectoryState,
    owner_epoch: String,
) -> StatisticsService {
    StatisticsService::with_owner(
        calls,
        owner_epoch,
        Arc::new(ProductDirectory {
            events: directory_state,
        }),
    )
}

/// 测试装配：与调用方 store 对应的目录 owner 与独立 calls 账本。
#[cfg(test)]
pub(crate) async fn open_statistics_service(
    store: &StudioStore,
    owner_epoch: String,
) -> anyhow::Result<StatisticsService> {
    use pl_studio_storage::write_behind::ThreadWriteBehindWriter;
    let directory_state = StudioDirectoryState::new(
        store.clone(),
        ThreadWriteBehindWriter::new(store.product().clone()),
    );
    let calls = CallsStore::open(&store.product().paths().calls_database()).await?;
    Ok(new_statistics_service(calls, directory_state, owner_epoch))
}

/// 全局性能投影的 Runtime 观察接线：`LatestObservation` 句柄保持在 Runtime 侧。
pub(crate) fn observe_global_model_performance(
    global: &GlobalStatisticsProjection,
    owner_epoch: &str,
    cancellation: CancellationToken,
    runtime_cancellation: CancellationToken,
) -> LatestObservation<StudioModelPerformanceSnapshot> {
    // 先登记按域唤醒，再由观察按需读取已发布投影；唤醒本身不承载事实。
    let signal = StatisticsWakeSignal::from(global.subscribe_wake());
    let owner = global.clone();
    LatestObservation::open(
        signal,
        owner_epoch,
        cancellation,
        runtime_cancellation,
        move |_| {
            let owner = owner.clone();
            async move { Ok(Some(owner.snapshot().await)) }
        },
        |value| value.revision,
    )
}

/// 统计所有者的按域唤醒：已关闭的 owner 不再等待，直接结束本次观察。
enum StatisticsWakeSignal {
    Registered(pl_bus::Subscription<(), pl_bus::Signal>),
    Closed,
}

impl From<Option<pl_bus::Subscription<(), pl_bus::Signal>>> for StatisticsWakeSignal {
    fn from(registration: Option<pl_bus::Subscription<(), pl_bus::Signal>>) -> Self {
        match registration {
            Some(subscription) => Self::Registered(subscription),
            None => Self::Closed,
        }
    }
}

impl pl_observation::PullSignal for StatisticsWakeSignal {
    async fn changed(&mut self) -> Result<(), pl_observation::SignalClosed> {
        match self {
            Self::Registered(subscription) => subscription
                .changed()
                .await
                .map_err(|_| pl_observation::SignalClosed),
            Self::Closed => Err(pl_observation::SignalClosed),
        }
    }

    fn mark_current(&mut self) {
        if let Self::Registered(subscription) = self {
            subscription.mark_current();
        }
    }
}

/// 协议 RunCapture 的账本适配：账本 owner 在 `pl-studio-statistics`，不能反向实现
/// 上层协议 trait，由装配层提供唯一的 trait 对象适配。
pub(crate) struct CallsRunLedgerSource {
    pub(crate) calls: CallsStore,
    pub(crate) settled_target: Option<pl_studio_statistics::ledger::calls::CallsWriteReceipt>,
}

impl pl_studio_protocol::run_capture::RunLedgerSource for CallsRunLedgerSource {
    fn has_statistics_gap(&self) -> bool {
        self.settled_target.is_none()
    }

    fn committed_ticket(&self) -> Option<u64> {
        self.settled_target
            .as_ref()
            .map(|receipt| receipt.through_ticket)
    }

    fn read_page<'a>(
        &'a self,
        thread_id: &'a str,
        run_id: &'a str,
        after: Option<&'a pl_studio_protocol::run_capture::LedgerPosition>,
        summary: &'a mut any_agent::thread::UsageSummary,
    ) -> pl_studio_protocol::run_capture::CaptureFuture<
        'a,
        anyhow::Result<Vec<pl_studio_protocol::run_capture::LedgerFact>>,
    > {
        use pl_studio_protocol::run_capture::{LedgerFact, LedgerPosition};
        let after = after.map(|pos| (pos.recorded_at, pos.inference_id.clone()));
        Box::pin(async move {
            let rows = self
                .calls
                .read_capture_page(thread_id, run_id, after.as_ref(), summary)
                .await?;
            Ok(rows
                .into_iter()
                .map(|row| LedgerFact {
                    position: LedgerPosition {
                        recorded_at: row.recorded_at,
                        inference_id: row.inference_id,
                    },
                    turn_id: row.turn_id,
                    billing: row.billing,
                    status: row.status,
                })
                .collect())
        })
    }
}

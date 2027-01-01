//! 统计 Owner 的公开观察导出：[`AgentStatisticsObservation`] 与 [`TokenSpeedObservation`]。
//!
//! 两者直接复用同一个权威 `AgentSlot` 的 [`AgentStatisticsWatch`] 与共享 [`ObservationGate`]：
//! 不再引入 `AgentStatisticsFeed` / `Pending` 中间适配层、第二 reducer 或仅供速度的 Bus family。
//!
//! 生命周期与单在途由 [`ObservationGate`] 承担：先登记信号、读取前经 `mark_current` 消费当前唤醒、
//! 关闭先撤销准入并唤醒等待者，`close` 再 join 已接纳读取并 drop 自己的接收端；不取消业务 Owner。

use std::sync::Arc;

use pl_lifecycle::CancellationToken;
use pl_observation::{ObservationGate, PullSignal, PullStep, SignalClosed};
use pl_studio_statistics::{AgentKey, AgentStatisticsSnapshot, Evidence};
use serde::{Deserialize, Serialize};

use super::{
    AgentStatisticsEvent, AgentStatisticsWatch, StatisticsService, studio_error_from_statistics,
};
use crate::studio::runtime::state_cell::StateCell;
use crate::{StudioError, StudioErrorCode, StudioResult};

/// `TokenSpeed` 的来源：原生实时速度、最近完成的生成或调用、未知。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum TokenSpeedSource {
    Live,
    LastCompleted,
    Unavailable,
}

/// 一个 Agent 的输出速度窄投影；未知不等于零。
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TokenSpeed {
    pub tokens_per_second: Option<f64>,
    pub source: TokenSpeedSource,
    pub evidence: Option<Evidence>,
}

impl TokenSpeed {
    /// 原生调用优先取实时速度，ACP 取最近完成的实测生成。没有有效速度时返回未知。
    pub fn from_snapshot(snapshot: &AgentStatisticsSnapshot) -> Self {
        if let Some(rate) = snapshot
            .active
            .as_ref()
            .and_then(|active| active.live_rate.as_ref())
        {
            return Self {
                tokens_per_second: Some(rate.tokens_per_second),
                source: TokenSpeedSource::Live,
                evidence: Some(rate.evidence),
            };
        }
        // ACP 生成可以先于整轮终态提交。旧的正文估算仅供历史查询。
        let completed = snapshot.latest_acp_generation.as_ref().or_else(|| {
            snapshot.last_completed.as_ref().filter(|sample| {
                sample.unit == pl_studio_statistics::ObservationUnit::ApiAttempt
                    || (sample.source == pl_studio_statistics::Source::AgYLog
                        && sample.evidence == Evidence::Measured)
            })
        });
        if let Some(speed) = completed.and_then(|completed| completed.tokens_per_second) {
            return Self {
                tokens_per_second: Some(speed),
                source: TokenSpeedSource::LastCompleted,
                evidence: completed.map(|completed| completed.evidence),
            };
        }
        Self {
            tokens_per_second: None,
            source: TokenSpeedSource::Unavailable,
            evidence: None,
        }
    }
}

/// 观察帧的印章：owner epoch 与 revision，随帧交付而不进入值本身。
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AgentStatisticsStamp {
    pub owner_epoch: String,
    pub revision: u64,
}

/// `TokenSpeed` 观察印章（与 [`AgentStatisticsStamp`] 同构）。
pub type TokenSpeedStamp = AgentStatisticsStamp;

/// 直接基于 `AgentSlot` watch 的完整 Agent 统计观察帧。
#[derive(Debug, Clone, PartialEq)]
pub enum AgentStatisticsFrame {
    /// 权威基线或后续更新。
    Snapshot {
        stamp: AgentStatisticsStamp,
        value: Arc<AgentStatisticsSnapshot>,
    },
    /// 领域终态：Agent 统计被永久删除；作为最后一帧交付，交付后门控原子封闭。
    Deleted {
        revision: u64,
        stamp: Option<AgentStatisticsStamp>,
    },
}

/// owner-backed latest 观察的一帧（`TokenSpeed` 窄投影）。
#[derive(Debug, Clone, PartialEq)]
pub enum TokenSpeedFrame {
    /// 权威基线或后续更新。
    Snapshot {
        stamp: TokenSpeedStamp,
        value: TokenSpeed,
    },
    /// 领域终态：Agent 统计被永久删除；作为最后一帧交付，交付后门控原子封闭。
    Deleted {
        revision: u64,
        stamp: Option<TokenSpeedStamp>,
    },
}

enum WatchSource {
    Live(AgentStatisticsWatch),
    #[cfg(test)]
    Test(tokio::sync::watch::Receiver<AgentStatisticsEvent>),
}

impl WatchSource {
    async fn changed(&mut self) -> Result<(), SignalClosed> {
        match self {
            Self::Live(watch) => watch.changed().await.map_err(|_| SignalClosed),
            #[cfg(test)]
            Self::Test(receiver) => receiver.changed().await.map_err(|_| SignalClosed),
        }
    }

    fn mark_current(&mut self) -> AgentStatisticsEvent {
        match self {
            Self::Live(watch) => watch.mark_current(),
            #[cfg(test)]
            Self::Test(receiver) => receiver.borrow_and_update().clone(),
        }
    }
}

/// 直接把 `AgentStatisticsWatch` 适配为 `PullSignal`；不经过 `AgentStatisticsFeed` 或错误状态机。
struct AgentWatchSignal {
    watch: WatchSource,
    latest: Arc<StateCell<Option<AgentStatisticsEvent>>>,
}

impl PullSignal for AgentWatchSignal {
    async fn changed(&mut self) -> Result<(), SignalClosed> {
        self.watch.changed().await
    }

    fn mark_current(&mut self) {
        let event = self.watch.mark_current();
        *self.latest.lock() = Some(event);
    }
}

struct AgentStatisticsState {
    latest: Arc<StateCell<Option<AgentStatisticsEvent>>>,
    delivered: Option<AgentStatisticsStamp>,
}

/// 一个 Agent 的完整统计观察：直接复用统计 Owner 的 `AgentStatisticsWatch` 与 `ObservationGate`。
pub struct AgentStatisticsObservation {
    agent: AgentKey,
    gate: ObservationGate<AgentWatchSignal, AgentStatisticsState>,
}

impl AgentStatisticsObservation {
    /// 本观察所属的 Agent。
    pub fn agent(&self) -> &AgentKey {
        &self.agent
    }

    /// 等待下一帧。
    ///
    /// `Ok(None)` 表示本观察已关闭、已取消，或领域终态 `Deleted` 已交付；并发调用返回 `Busy`。
    pub async fn next(&self) -> StudioResult<Option<AgentStatisticsFrame>> {
        self.gate
            .next_async_with_terminal(
                StudioError::new(
                    StudioErrorCode::Busy,
                    "An AgentStatistics observation read is already in flight",
                    true,
                ),
                |state| {
                    let event = state.latest.lock().take();
                    std::future::ready(Ok(event))
                },
                |state, event| {
                    let Some(event) = event else {
                        return Ok(PullStep::WaitAgain);
                    };
                    match event {
                        AgentStatisticsEvent::Snapshot(snapshot) => {
                            let stamp = AgentStatisticsStamp {
                                owner_epoch: snapshot.owner_epoch.clone(),
                                revision: snapshot.revision,
                            };
                            if let Some(last) = &state.delivered
                                && last.owner_epoch == stamp.owner_epoch
                                && last.revision >= stamp.revision
                            {
                                return Ok(PullStep::WaitAgain);
                            }
                            state.delivered = Some(stamp.clone());
                            Ok(PullStep::Deliver(AgentStatisticsFrame::Snapshot {
                                stamp,
                                value: snapshot,
                            }))
                        }
                        AgentStatisticsEvent::Deleted { revision, .. } => {
                            let stamp = state.delivered.as_ref().map(|last| AgentStatisticsStamp {
                                owner_epoch: last.owner_epoch.clone(),
                                revision,
                            });
                            Ok(PullStep::Deliver(AgentStatisticsFrame::Deleted {
                                revision,
                                stamp,
                            }))
                        }
                    }
                },
                |frame| matches!(frame, AgentStatisticsFrame::Deleted { .. }),
            )
            .await
    }

    /// 同步封闭本观察并唤醒等待者；不取消业务 Owner，也不影响其他观察者。
    pub fn request_close(&self) {
        self.gate.request_close();
    }

    /// 封闭本观察：join 已接纳读取并 drop 自己的接收端；可重复调用。
    pub async fn close(&self) -> StudioResult<()> {
        self.gate.close().await;
        Ok(())
    }
}

struct TokenSpeedState {
    latest: Arc<StateCell<Option<AgentStatisticsEvent>>>,
    delivered: Option<(TokenSpeedStamp, TokenSpeed)>,
}

/// 一个 Agent 的 `TokenSpeed` 观察：与 [`AgentStatisticsObservation`] 共用同一 `AgentSlot` watch。
pub struct TokenSpeedObservation {
    agent: AgentKey,
    gate: ObservationGate<AgentWatchSignal, TokenSpeedState>,
}

impl TokenSpeedObservation {
    /// 本观察所属的 Agent。
    pub fn agent(&self) -> &AgentKey {
        &self.agent
    }

    /// 等待下一帧。
    ///
    /// `Ok(None)` 表示本观察已关闭、已取消，或领域终态 `Deleted` 已交付；并发调用返回 `Busy`。
    pub async fn next(&self) -> StudioResult<Option<TokenSpeedFrame>> {
        self.gate
            .next_async_with_terminal(
                StudioError::new(
                    StudioErrorCode::Busy,
                    "A TokenSpeed observation read is already in flight",
                    true,
                ),
                |state| {
                    let event = state.latest.lock().take();
                    std::future::ready(Ok(event))
                },
                |state, event| {
                    let Some(event) = event else {
                        return Ok(PullStep::WaitAgain);
                    };
                    match event {
                        AgentStatisticsEvent::Snapshot(snapshot) => {
                            let value = TokenSpeed::from_snapshot(&snapshot);
                            let stamp = TokenSpeedStamp {
                                owner_epoch: snapshot.owner_epoch.clone(),
                                revision: snapshot.revision,
                            };
                            // 值去重只比较速度、evidence 与来源；owner epoch 改变必须可见。
                            if let Some((last_stamp, last_value)) = &state.delivered
                                && last_stamp.owner_epoch == stamp.owner_epoch
                                && *last_value == value
                            {
                                return Ok(PullStep::WaitAgain);
                            }
                            state.delivered = Some((stamp.clone(), value));
                            Ok(PullStep::Deliver(TokenSpeedFrame::Snapshot {
                                stamp,
                                value,
                            }))
                        }
                        AgentStatisticsEvent::Deleted { revision, .. } => {
                            let stamp =
                                state.delivered.as_ref().map(|(stamp, _)| TokenSpeedStamp {
                                    owner_epoch: stamp.owner_epoch.clone(),
                                    revision,
                                });
                            Ok(PullStep::Deliver(TokenSpeedFrame::Deleted {
                                revision,
                                stamp,
                            }))
                        }
                    }
                },
                |frame| matches!(frame, TokenSpeedFrame::Deleted { .. }),
            )
            .await
    }

    /// 同步封闭本观察并唤醒等待者；不取消业务 Owner，也不影响其他观察者。
    pub fn request_close(&self) {
        self.gate.request_close();
    }

    /// 封闭本观察：join 已接纳读取并 drop 自己的接收端；可重复调用。
    pub async fn close(&self) -> StudioResult<()> {
        self.gate.close().await;
        Ok(())
    }
}

/// 打开一个 Agent 的完整统计观察（直接复用 `AgentStatisticsWatch` + `ObservationGate`）。
pub(crate) async fn observe_agent_statistics(
    owner: &StatisticsService,
    key: AgentKey,
    cancellation: CancellationToken,
    runtime_cancellation: CancellationToken,
) -> StudioResult<AgentStatisticsObservation> {
    let watch = owner
        .subscribe_agent_watch(key.clone())
        .await
        .map_err(studio_error_from_statistics)?;
    let latest = Arc::new(StateCell::new(None));
    let signal = AgentWatchSignal {
        watch: WatchSource::Live(watch),
        latest: Arc::clone(&latest),
    };
    let state = AgentStatisticsState {
        latest,
        delivered: None,
    };
    Ok(AgentStatisticsObservation {
        agent: key,
        gate: ObservationGate::open(signal, state, cancellation.child_token())
            .with_runtime_cancellation(runtime_cancellation),
    })
}

/// 打开一个 Agent 的 `TokenSpeed` 观察（直接复用同一 `AgentStatisticsWatch` + `ObservationGate`）。
pub(crate) async fn observe_token_speed(
    owner: &StatisticsService,
    key: AgentKey,
    cancellation: CancellationToken,
    runtime_cancellation: CancellationToken,
) -> StudioResult<TokenSpeedObservation> {
    let watch = owner
        .subscribe_agent_watch(key.clone())
        .await
        .map_err(studio_error_from_statistics)?;
    let latest = Arc::new(StateCell::new(None));
    let signal = AgentWatchSignal {
        watch: WatchSource::Live(watch),
        latest: Arc::clone(&latest),
    };
    let state = TokenSpeedState {
        latest,
        delivered: None,
    };
    Ok(TokenSpeedObservation {
        agent: key,
        gate: ObservationGate::open(signal, state, cancellation.child_token())
            .with_runtime_cancellation(runtime_cancellation),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::studio::StudioStore;
    use pl_protocol::{AgentId, SessionId};
    use pl_studio_statistics::{
        ActiveStatistics, CompletedStatistics, LiveRate, ObservationUnit, Outcome, Source,
        StatisticsPhase, UsageCosts, UsageCounters, UsageReportStatus,
    };

    fn agent() -> AgentKey {
        AgentKey {
            session_id: SessionId::new("session-a").expect("session id"),
            agent_id: AgentId::new("agent-a").expect("agent id"),
        }
    }

    fn snapshot(epoch: &str, revision: u64) -> AgentStatisticsSnapshot {
        let mut snapshot = AgentStatisticsSnapshot::empty(agent(), epoch, 0);
        snapshot.revision = revision;
        snapshot
    }

    fn active(live: Option<(f64, Evidence)>) -> ActiveStatistics {
        ActiveStatistics {
            instance_id: "instance".into(),
            run_id: "run".into(),
            transport_attempt: 1,
            phase: StatisticsPhase::Running,
            live_rate: live.map(|(speed, evidence)| LiveRate {
                tokens_per_second: speed,
                interval_tokens: 1,
                interval_millis: 1,
                evidence,
            }),
            context_used_tokens: None,
            context_size_tokens: None,
            evidence: Evidence::Measured,
            source_sequence: 1,
            elapsed_ms: 1,
        }
    }

    fn completed(speed: Option<f64>, evidence: Evidence) -> CompletedStatistics {
        CompletedStatistics {
            record_id: "record".into(),
            source: Source::NativeApi,
            unit: ObservationUnit::ApiAttempt,
            outcome: Outcome::Succeeded,
            completed_at: 0,
            tokens_per_second: speed,
            ttft_millis: None,
            response_millis: None,
            usage: UsageCounters::default(),
            costs: UsageCosts::default(),
            usage_status: UsageReportStatus::Reported,
            evidence,
        }
    }

    struct TestPublisher(tokio::sync::watch::Sender<AgentStatisticsEvent>);

    impl TestPublisher {
        fn snapshot(&self, value: AgentStatisticsSnapshot) {
            self.0
                .send_replace(AgentStatisticsEvent::Snapshot(Arc::new(value)));
        }

        fn deleted(&self, revision: u64) {
            self.0.send_replace(AgentStatisticsEvent::Deleted {
                agent: agent(),
                revision,
            });
        }

        fn receiver_count(&self) -> usize {
            self.0.receiver_count()
        }
    }

    struct Harness {
        sender: Option<TestPublisher>,
        observation: TokenSpeedObservation,
        caller: CancellationToken,
        runtime: CancellationToken,
    }

    impl Harness {
        fn publish(&self, snapshot: AgentStatisticsSnapshot) {
            self.sender
                .as_ref()
                .expect("publisher is live")
                .snapshot(snapshot);
        }

        fn delete(&self, revision: u64) {
            self.sender
                .as_ref()
                .expect("publisher is live")
                .deleted(revision);
        }

        fn end_domain(&mut self) {
            self.sender = None;
        }
    }

    fn harness(baseline: AgentStatisticsSnapshot) -> Harness {
        let (sender, receiver) =
            tokio::sync::watch::channel(AgentStatisticsEvent::Snapshot(Arc::new(baseline)));
        let latest = Arc::new(StateCell::new(None));
        let signal = AgentWatchSignal {
            watch: WatchSource::Test(receiver),
            latest: Arc::clone(&latest),
        };
        let state = TokenSpeedState {
            latest,
            delivered: None,
        };
        let caller = CancellationToken::new();
        let runtime = CancellationToken::new();
        Harness {
            sender: Some(TestPublisher(sender)),
            observation: TokenSpeedObservation {
                agent: agent(),
                gate: ObservationGate::open(signal, state, caller.child_token())
                    .with_runtime_cancellation(runtime.clone()),
            },
            caller,
            runtime,
        }
    }

    fn agent_harness(
        baseline: AgentStatisticsSnapshot,
    ) -> (TestPublisher, AgentStatisticsObservation) {
        let (sender, receiver) =
            tokio::sync::watch::channel(AgentStatisticsEvent::Snapshot(Arc::new(baseline)));
        let latest = Arc::new(StateCell::new(None));
        let signal = AgentWatchSignal {
            watch: WatchSource::Test(receiver),
            latest: Arc::clone(&latest),
        };
        let state = AgentStatisticsState {
            latest,
            delivered: None,
        };
        (
            TestPublisher(sender),
            AgentStatisticsObservation {
                agent: agent(),
                gate: ObservationGate::open(signal, state, CancellationToken::new()),
            },
        )
    }

    #[tokio::test]
    async fn agent_statistics_observation_delivers_baseline_dedups_revision_and_seals_deleted() {
        let (publisher, obs) = agent_harness(snapshot("epoch-1", 3));
        match obs.next().await.expect("baseline").expect("frame") {
            AgentStatisticsFrame::Snapshot { stamp, value } => {
                assert_eq!(stamp.owner_epoch, "epoch-1");
                assert_eq!(stamp.revision, 3);
                assert_eq!(value.revision, 3);
            }
            other => panic!("unexpected frame: {other:?}"),
        }

        // Same epoch and older/equal revision is skipped.
        publisher.snapshot(snapshot("epoch-1", 3));
        let mut waiting = Box::pin(obs.next());
        assert!(futures::poll!(&mut waiting).is_pending());
        publisher.snapshot(snapshot("epoch-1", 4));
        match waiting.await.expect("update").expect("frame") {
            AgentStatisticsFrame::Snapshot { stamp, .. } => assert_eq!(stamp.revision, 4),
            other => panic!("unexpected frame: {other:?}"),
        }

        // Deleted seals the gate atomically; subsequent next() returns Ok(None).
        publisher.deleted(5);
        match obs.next().await.expect("deleted").expect("frame") {
            AgentStatisticsFrame::Deleted { revision, stamp } => {
                assert_eq!(revision, 5);
                assert_eq!(
                    stamp,
                    Some(AgentStatisticsStamp {
                        owner_epoch: "epoch-1".into(),
                        revision: 5,
                    })
                );
            }
            other => panic!("unexpected frame: {other:?}"),
        }
        assert!(obs.next().await.expect("after deleted").is_none());
    }

    #[test]
    fn historical_acp_estimates_never_become_the_status_bar_speed() {
        let mut current = snapshot("epoch-1", 1);
        for source in [Source::AcpProtocol, Source::AcpTextEstimate] {
            current.last_completed = Some(CompletedStatistics {
                source,
                unit: ObservationUnit::AcpPrompt,
                ..completed(Some(8.0), Evidence::Estimated)
            });
            assert_eq!(
                TokenSpeed::from_snapshot(&current).source,
                TokenSpeedSource::Unavailable
            );
        }
    }

    #[test]
    fn projection_prefers_live_then_falls_back_to_last_completed() {
        let mut current = snapshot("epoch-1", 1);
        current.active = Some(active(Some((12.5, Evidence::Estimated))));
        current.last_completed = Some(completed(Some(9.0), Evidence::Measured));
        let projected = TokenSpeed::from_snapshot(&current);
        assert_eq!(projected.source, TokenSpeedSource::Live);
        assert_eq!(projected.tokens_per_second, Some(12.5));
        assert_eq!(projected.evidence, Some(Evidence::Estimated));

        current.active = Some(active(None));
        let projected = TokenSpeed::from_snapshot(&current);
        assert_eq!(projected.source, TokenSpeedSource::LastCompleted);
        assert_eq!(projected.tokens_per_second, Some(9.0));
        assert_eq!(projected.evidence, Some(Evidence::Measured));

        current.last_completed = Some(completed(None, Evidence::Measured));
        let projected = TokenSpeed::from_snapshot(&current);
        assert_eq!(projected.source, TokenSpeedSource::Unavailable);
        assert_eq!(projected.tokens_per_second, None);
        assert_eq!(projected.evidence, None);

        assert_eq!(
            TokenSpeed::from_snapshot(&snapshot("epoch-1", 2)),
            TokenSpeed {
                tokens_per_second: None,
                source: TokenSpeedSource::Unavailable,
                evidence: None,
            }
        );
    }

    #[tokio::test]
    async fn baseline_is_delivered_with_its_stamp() {
        let mut baseline = snapshot("epoch-1", 7);
        baseline.active = Some(active(Some((3.0, Evidence::Measured))));
        let harness = harness(baseline);
        let frame = harness
            .observation
            .next()
            .await
            .expect("owner read")
            .expect("baseline frame");
        match frame {
            TokenSpeedFrame::Snapshot { stamp, value } => {
                assert_eq!(
                    stamp,
                    TokenSpeedStamp {
                        owner_epoch: "epoch-1".into(),
                        revision: 7,
                    }
                );
                assert_eq!(value.source, TokenSpeedSource::Live);
                assert_eq!(value.tokens_per_second, Some(3.0));
                assert_eq!(value.evidence, Some(Evidence::Measured));
            }
            other => panic!("unexpected frame: {other:?}"),
        }
    }

    #[tokio::test]
    async fn unchanged_projection_is_not_redelivered() {
        let mut baseline = snapshot("epoch-1", 1);
        baseline.active = Some(active(Some((3.0, Evidence::Estimated))));
        let harness = harness(baseline.clone());
        assert!(matches!(
            harness.observation.next().await.expect("owner read"),
            Some(TokenSpeedFrame::Snapshot { .. })
        ));

        let mut same = baseline;
        same.revision = 2;
        harness.publish(same);
        let mut waiting = Box::pin(harness.observation.next());
        assert!(
            futures::poll!(&mut waiting).is_pending(),
            "未变化的投影必须被去重"
        );
        drop(waiting);
    }

    #[tokio::test]
    async fn evidence_and_source_changes_stay_visible() {
        let mut baseline = snapshot("epoch-1", 1);
        baseline.active = Some(active(Some((3.0, Evidence::Estimated))));
        let harness = harness(baseline.clone());
        let _ = harness.observation.next().await.expect("owner read");

        let mut upgraded = baseline.clone();
        upgraded.revision = 2;
        upgraded.active = Some(active(Some((3.0, Evidence::Measured))));
        harness.publish(upgraded);
        let frame = harness
            .observation
            .next()
            .await
            .expect("owner read")
            .expect("evidence change frame");
        let TokenSpeedFrame::Snapshot { stamp, value } = frame else {
            panic!("expected snapshot frame");
        };
        assert_eq!(stamp.revision, 2);
        assert_eq!(value.evidence, Some(Evidence::Measured));

        let mut switched = baseline;
        switched.revision = 3;
        switched.active = Some(active(None));
        switched.last_completed = Some(completed(Some(3.0), Evidence::Measured));
        harness.publish(switched);
        let frame = harness
            .observation
            .next()
            .await
            .expect("owner read")
            .expect("source change frame");
        let TokenSpeedFrame::Snapshot { stamp, value } = frame else {
            panic!("expected snapshot frame");
        };
        assert_eq!(stamp.revision, 3);
        assert_eq!(value.source, TokenSpeedSource::LastCompleted);
    }

    #[tokio::test]
    async fn owner_epoch_change_is_delivered_even_when_the_projection_is_equal() {
        let mut baseline = snapshot("epoch-1", 1);
        baseline.active = Some(active(Some((3.0, Evidence::Measured))));
        let harness = harness(baseline.clone());
        let _ = harness.observation.next().await.expect("owner read");

        let mut rebuilt = baseline;
        rebuilt.owner_epoch = "epoch-2".into();
        rebuilt.revision = 2;
        harness.publish(rebuilt);
        let frame = harness
            .observation
            .next()
            .await
            .expect("owner read")
            .expect("epoch frame");
        let TokenSpeedFrame::Snapshot { stamp, value } = frame else {
            panic!("expected snapshot frame");
        };
        assert_eq!(stamp.owner_epoch, "epoch-2");
        assert_eq!(value.tokens_per_second, Some(3.0));
    }

    #[tokio::test]
    async fn deleted_is_the_last_frame_and_then_the_owner_ends_the_observation() {
        let mut harness = harness(snapshot("epoch-1", 1));
        let _ = harness.observation.next().await.expect("owner read");
        harness.delete(9);
        let frame = harness
            .observation
            .next()
            .await
            .expect("owner read")
            .expect("deleted frame");
        match frame {
            TokenSpeedFrame::Deleted { revision, stamp } => {
                assert_eq!(revision, 9);
                assert_eq!(
                    stamp,
                    Some(TokenSpeedStamp {
                        owner_epoch: "epoch-1".into(),
                        revision: 9,
                    })
                );
            }
            other => panic!("unexpected frame: {other:?}"),
        }
        harness.end_domain();
        assert!(
            harness
                .observation
                .next()
                .await
                .expect("owner read")
                .is_none()
        );
    }

    #[tokio::test]
    async fn concurrent_next_returns_busy_while_a_deleted_frame_is_pending() {
        let mut harness = harness(snapshot("epoch-1", 1));
        let _ = harness.observation.next().await.expect("owner read");
        let mut first = Box::pin(harness.observation.next());
        assert!(futures::poll!(&mut first).is_pending());
        match harness.observation.next().await {
            Err(error) => assert_eq!(error.code, StudioErrorCode::Busy),
            Ok(frame) => panic!("concurrent read must be busy, got {frame:?}"),
        }
        harness.delete(9);
        let frame = first.await.expect("owner read").expect("deleted frame");
        assert!(matches!(
            frame,
            TokenSpeedFrame::Deleted { revision: 9, .. }
        ));
        harness.end_domain();
        assert!(
            harness
                .observation
                .next()
                .await
                .expect("owner read")
                .is_none()
        );
    }

    #[tokio::test]
    async fn request_close_ends_the_observation_and_close_releases_it() {
        let harness = harness(snapshot("epoch-1", 1));
        let _ = harness.observation.next().await.expect("owner read");
        harness.observation.request_close();
        assert!(
            harness
                .observation
                .next()
                .await
                .expect("owner read")
                .is_none()
        );
        harness.observation.close().await.expect("release");
        assert!(
            harness
                .observation
                .next()
                .await
                .expect("owner read")
                .is_none()
        );
    }

    #[tokio::test]
    async fn close_before_the_baseline_is_consumed_delivers_nothing() {
        let harness = harness(snapshot("epoch-1", 1));
        harness.observation.request_close();
        assert!(
            harness
                .observation
                .next()
                .await
                .expect("owner read")
                .is_none(),
            "关闭后不得再交付未消费的基线"
        );
    }

    #[tokio::test]
    async fn close_after_an_owner_update_delivers_nothing() {
        let harness = harness(snapshot("epoch-1", 1));
        let _ = harness.observation.next().await.expect("owner read");
        let mut updated = snapshot("epoch-1", 2);
        updated.active = Some(active(Some((5.0, Evidence::Measured))));
        harness.publish(updated);
        harness.observation.request_close();
        assert!(
            harness
                .observation
                .next()
                .await
                .expect("owner read")
                .is_none(),
            "关闭后 Owner 的新状态不得再交付"
        );
    }

    #[tokio::test]
    async fn close_joins_a_pending_read_and_the_observation_stays_closed() {
        let harness = harness(snapshot("epoch-1", 1));
        let _ = harness.observation.next().await.expect("owner read");
        let mut waiting = Box::pin(harness.observation.next());
        assert!(futures::poll!(&mut waiting).is_pending());
        harness.observation.request_close();
        assert!(
            waiting.await.expect("owner read").is_none(),
            "关闭必须唤醒挂起的读取"
        );
        harness.observation.close().await.expect("release");
        assert!(
            harness
                .observation
                .next()
                .await
                .expect("owner read")
                .is_none()
        );
    }

    #[tokio::test]
    async fn real_owner_rejects_an_unknown_agent() -> anyhow::Result<()> {
        let temp = tempfile::tempdir()?;
        let store = StudioStore::open(temp.path().join("data/studio.sqlite")).await?;
        let service = super::super::open_statistics_service(&store, "epoch-1".into()).await?;
        let Err(error) = observe_token_speed(
            &service,
            agent(),
            CancellationToken::new(),
            CancellationToken::new(),
        )
        .await
        else {
            panic!("unknown agent must be rejected by the owner");
        };
        assert_eq!(error.code, StudioErrorCode::NotFound);
        Ok(())
    }

    #[tokio::test]
    async fn runtime_readers_cancellation_ends_a_pending_read_without_cancelling_the_caller_token()
    {
        let harness = harness(snapshot("epoch-1", 1));
        let sender = harness.sender.as_ref().expect("publisher still exists");
        let _ = harness.observation.next().await.expect("owner read");
        let mut waiting = Box::pin(harness.observation.next());
        assert!(futures::poll!(&mut waiting).is_pending());
        harness.runtime.cancel();
        assert!(
            waiting.await.expect("owner read").is_none(),
            "runtime 读者关闭必须唤醒等待中的读取"
        );
        assert!(!harness.caller.is_cancelled());
        assert_eq!(sender.receiver_count(), 1, "waking is not releasing");
        harness.observation.close().await.expect("release");
        assert_eq!(
            sender.receiver_count(),
            0,
            "explicit close drops the receiver"
        );
        assert!(
            harness
                .observation
                .next()
                .await
                .expect("owner read")
                .is_none()
        );
    }

    #[tokio::test]
    async fn runtime_cancellation_prevents_the_first_read_from_delivering_the_baseline() {
        let harness = harness(snapshot("epoch-1", 1));
        harness.runtime.cancel();
        assert!(
            harness
                .observation
                .next()
                .await
                .expect("owner read")
                .is_none(),
            "runtime 已关闭时不得交付旧基线"
        );
    }

    #[tokio::test]
    async fn closing_the_handle_does_not_cancel_the_runtime_readers_token() {
        let harness = harness(snapshot("epoch-1", 1));
        let _ = harness.observation.next().await.expect("owner read");
        harness.observation.request_close();
        harness.observation.close().await.expect("release");
        assert!(!harness.runtime.is_cancelled());
    }
}

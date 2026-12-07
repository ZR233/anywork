//! 统计 Owner 的公开观察导出：`TokenSpeed` 窄投影（#802 §6.2 / §8）。
//!
//! 本模块只提供 Owner 侧的真实能力：DTO、纯投影，以及一个可被后续唯一跨桥
//! 观察句柄使用的 owner-backed latest 入口。`export_observation!` 声明、FRB
//! 请求/值联合与 Dart 绑定尚未接入，这里不放置占位声明、假宏或生成物。
//!
//! 生命周期与单在途由共享的 [`ObservationGate`] 承担：先登记信号、读取前消费
//! 当前唤醒、关闭先撤销准入并唤醒等待者，`close` 再 join 已接纳读取并 drop
//! 自己的接收端；不取消业务 Owner。每次 `next` 都先经门控准入：并发调用返回
//! `Busy`，不存在绕过单在途判定的 gate 外终态短路。
//!
//! 待声明宏接入后由生成器消费的稳定导出语义：
//! `id = "statistics.token_speed.v1"`、`domain = statistics`、`key = AgentKey`、
//! `delivery = Latest`、`expose = [frb]`。

use std::sync::{Arc, Mutex, PoisonError};

use pl_lifecycle::CancellationToken;
use pl_observation::{ObservationGate, PullSignal, PullStep, SignalClosed};
use pl_studio_statistics::{AgentKey, AgentStatisticsSnapshot, Evidence};
use serde::{Deserialize, Serialize};

use super::{AgentStatisticsEvent, AgentStatisticsFeed, StatisticsService};
use crate::{StudioError, StudioErrorCode, StudioResult};

/// `TokenSpeed` 的来源：live rate 优先，其次最近终态；两者都不可用时为未知。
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
    /// 从权威快照做纯投影：live rate 存在即用；否则回退最近终态；两者都没有
    /// 可用速率时为未知（不伪造 `0`）。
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
        let completed = snapshot.last_completed.as_ref();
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

/// 观察帧的印章：owner epoch 与 revision，随帧交付而不进入 [`TokenSpeed`] 值。
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TokenSpeedStamp {
    pub owner_epoch: String,
    pub revision: u64,
}

/// owner-backed latest 观察的一帧。
#[derive(Debug, Clone, PartialEq)]
pub enum TokenSpeedFrame {
    /// 权威基线或后续更新。
    Snapshot {
        stamp: TokenSpeedStamp,
        value: TokenSpeed,
    },
    /// 领域终态：Agent 统计被永久删除；作为最后一帧交付，交付后本观察结束。
    /// 删除事件本身只携带 revision，`stamp` 仅在本次观察已交付过快照（已知
    /// owner epoch）时为 `Some`。
    Deleted {
        revision: u64,
        stamp: Option<TokenSpeedStamp>,
    },
}

/// 统计 feed 适配为拉取信号：等待期间只取下一事件，读取期间到达的事件仍留在
/// feed 中未读。
struct AgentStatisticsSignal {
    feed: AgentStatisticsFeed,
    pending: Arc<Mutex<Option<Pending>>>,
}

enum Pending {
    Event(AgentStatisticsEvent),
    Failed(StudioError),
}

impl AgentStatisticsSignal {
    fn store(&self, pending: Pending) {
        *self.pending.lock().unwrap_or_else(PoisonError::into_inner) = Some(pending);
    }
}

impl PullSignal for AgentStatisticsSignal {
    async fn changed(&mut self) -> Result<(), SignalClosed> {
        match self.feed.next().await {
            Ok(Some(event)) => {
                self.store(Pending::Event(event));
                Ok(())
            }
            // Owner 侧终态（Deleted 之后或订阅关闭）：信号结束，观察随之结束。
            Ok(None) => Err(SignalClosed),
            Err(error) => {
                self.store(Pending::Failed(error));
                Ok(())
            }
        }
    }

    fn mark_current(&mut self) {
        // 唤醒已由 `changed` 消费为 pending 事件；读取期间的新事件仍留在 feed 未读。
    }
}

struct TokenSpeedState {
    pending: Arc<Mutex<Option<Pending>>>,
    delivered: Option<(TokenSpeedStamp, TokenSpeed)>,
}

/// 一个 Agent 的 `TokenSpeed` 观察：复用统计 Owner 的登记、基线与 watch。
pub struct TokenSpeedObservation {
    agent: AgentKey,
    gate: ObservationGate<AgentStatisticsSignal, TokenSpeedState>,
}

impl TokenSpeedObservation {
    /// 本观察所属的 Agent。
    pub fn agent(&self) -> &AgentKey {
        &self.agent
    }

    /// 等待下一帧。
    ///
    /// `Ok(None)` 表示本观察已关闭、已取消，或领域终态之后结束；`Deleted` 作为
    /// 最后一帧交付，交付后的 `next` 由 Owner 侧终态结束。错误不参与值去重。
    /// 并发调用先经门控准入，返回 `Busy`。
    pub async fn next(&self) -> StudioResult<Option<TokenSpeedFrame>> {
        self.gate
            .next(
                StudioError::new(
                    StudioErrorCode::Busy,
                    "A TokenSpeed observation read is already in flight",
                    true,
                ),
                Self::step,
            )
            .await
    }

    fn step(state: &mut TokenSpeedState) -> Result<PullStep<TokenSpeedFrame>, StudioError> {
        let pending = state
            .pending
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .take();
        let Some(pending) = pending else {
            return Ok(PullStep::WaitAgain);
        };
        match pending {
            Pending::Failed(error) => Err(error),
            Pending::Event(AgentStatisticsEvent::Snapshot(snapshot)) => {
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
            Pending::Event(AgentStatisticsEvent::Deleted { revision, .. }) => {
                let stamp = state.delivered.as_ref().map(|(stamp, _)| TokenSpeedStamp {
                    owner_epoch: stamp.owner_epoch.clone(),
                    revision,
                });
                Ok(PullStep::Deliver(TokenSpeedFrame::Deleted {
                    revision,
                    stamp,
                }))
            }
        }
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

/// 打开一个 Agent 的 `TokenSpeed` 观察。
///
/// 经统计 Owner 的唯一装配入口取得订阅（先登记接收者、刷新并取同 revision 的
/// 权威基线），之后复用同一 AgentSlot/watch；不创建仅供速度的 Bus family、第二
/// reducer 或常驻中转，也不持有整套 Runtime。`cancellation` 只作为本观察的父
/// 令牌：关闭只取消本观察自己的子令牌。
pub(crate) async fn observe_token_speed(
    owner: &StatisticsService,
    key: AgentKey,
    cancellation: CancellationToken,
    runtime_cancellation: CancellationToken,
) -> StudioResult<TokenSpeedObservation> {
    let feed = owner.open_agent_statistics_feed(key.clone()).await?;
    let pending = Arc::new(Mutex::new(None));
    let signal = AgentStatisticsSignal {
        feed,
        pending: Arc::clone(&pending),
    };
    let state = TokenSpeedState {
        pending,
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
    use super::super::agent_projection::Publication;
    use super::super::{AgentStatisticsFeedInner, AgentStatisticsSubscription};
    use super::*;
    use crate::studio::StudioStore;
    use pl_protocol::{AgentId, SessionId};
    use pl_studio_statistics::{
        ActiveStatistics, CompletedStatistics, LiveRate, ObservationUnit, Outcome, Source,
        StatisticsPhase, UsageCosts, UsageCounters, UsageReportStatus,
    };
    use tokio::sync::watch;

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

    struct Harness {
        sender: Option<watch::Sender<Publication>>,
        observation: TokenSpeedObservation,
        caller: CancellationToken,
        runtime: CancellationToken,
    }

    impl Harness {
        /// AgentSlot 的下一次发布。
        fn publish(&self, publication: Publication) {
            if let Some(sender) = &self.sender {
                sender.send_replace(publication);
            }
        }

        /// 领域终态之后槽被释放、发布端退役：`AgentStatisticsFeed` 稳定返回
        /// `Ok(None)`，观察随之结束。
        fn end_domain(&mut self) {
            self.sender = None;
        }
    }

    /// 以真实订阅类型与共享门控装配观察；发布源是 AgentSlot 实际使用的同一
    /// watch 通道。
    fn harness(baseline: AgentStatisticsSnapshot) -> Harness {
        let (sender, receiver) =
            watch::channel(Publication::Snapshot(Arc::new(baseline.clone()), None));
        let subscription = AgentStatisticsSubscription {
            agent: agent(),
            receiver,
            baseline: Some(Arc::new(baseline)),
            last_revision: None,
        };
        let feed = AgentStatisticsFeed {
            inner: Arc::new(AgentStatisticsFeedInner {
                agent: agent(),
                subscription: tokio::sync::Mutex::new(Some(subscription)),
                cancellation: CancellationToken::new(),
            }),
        };
        let pending = Arc::new(Mutex::new(None));
        let signal = AgentStatisticsSignal {
            feed,
            pending: Arc::clone(&pending),
        };
        let state = TokenSpeedState {
            pending,
            delivered: None,
        };
        let caller = CancellationToken::new();
        let runtime = CancellationToken::new();
        Harness {
            sender: Some(sender),
            observation: TokenSpeedObservation {
                agent: agent(),
                gate: ObservationGate::open(signal, state, caller.child_token())
                    .with_runtime_cancellation(runtime.clone()),
            },
            caller,
            runtime,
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

        // active 存在但尚无 live rate：回退最近终态。
        current.active = Some(active(None));
        let projected = TokenSpeed::from_snapshot(&current);
        assert_eq!(projected.source, TokenSpeedSource::LastCompleted);
        assert_eq!(projected.tokens_per_second, Some(9.0));
        assert_eq!(projected.evidence, Some(Evidence::Measured));

        // 终态没有有效速率：未知，不伪造 0。
        current.last_completed = Some(completed(None, Evidence::Measured));
        let projected = TokenSpeed::from_snapshot(&current);
        assert_eq!(projected.source, TokenSpeedSource::Unavailable);
        assert_eq!(projected.tokens_per_second, None);
        assert_eq!(projected.evidence, None);

        // 完全没有统计：同样未知。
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

        // 同 epoch、投影未变（revision 变化）：不得重复交付。
        let mut same = baseline;
        same.revision = 2;
        harness.publish(Publication::Snapshot(Arc::new(same), None));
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

        // 数值相同但 evidence 变化（estimated → measured）必须可见。
        let mut upgraded = baseline.clone();
        upgraded.revision = 2;
        upgraded.active = Some(active(Some((3.0, Evidence::Measured))));
        harness.publish(Publication::Snapshot(Arc::new(upgraded), None));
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

        // 数值与 evidence 相同但来源变化（live → lastCompleted）必须可见。
        let mut switched = baseline;
        switched.revision = 3;
        switched.active = Some(active(None));
        switched.last_completed = Some(completed(Some(3.0), Evidence::Measured));
        harness.publish(Publication::Snapshot(Arc::new(switched), None));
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
        harness.publish(Publication::Snapshot(Arc::new(rebuilt), None));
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
        harness.publish(Publication::Deleted(9));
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
        // 领域终态之后发布端退役：feed 稳定返回 `Ok(None)`，观察结束。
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
        // 单在途优先：另一个 next 必须先经门控准入并得到 Busy。
        match harness.observation.next().await {
            Err(error) => assert_eq!(error.code, StudioErrorCode::Busy),
            Ok(frame) => panic!("concurrent read must be busy, got {frame:?}"),
        }
        harness.publish(Publication::Deleted(9));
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
        harness.publish(Publication::Snapshot(Arc::new(updated), None));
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
        let service = StatisticsService::open(store, "epoch-1".into());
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

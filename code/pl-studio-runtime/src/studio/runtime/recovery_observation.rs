//! Recovery Owner 的窄观察（`recovery.state.v1`）：复用共享 `pl-observation` 门控。
//!
//! 先订阅 revision，再在门控内读取权威 `state()`；读取前消费当前唤醒，读取期间
//! 的变化保留为未读。关闭先撤销准入并唤醒等待者，`close` 再 join 已接纳读取并
//! drop 自己的接收端；不取消业务 Owner，也不影响其他观察者。
//!
//! 待声明宏接入后由生成器消费的稳定导出语义：`id = "recovery.state.v1"`、
//! `domain = recovery`、`key = ()`、`delivery = Latest`。

use pl_lifecycle::CancellationToken;
use pl_observation::{ObservationGate, PullStep};
use tokio::sync::watch;

use crate::studio::{StudioRecoveryIssue, StudioRecoveryRegistry};
use crate::{ObservedResource, StudioError, StudioErrorCode, StudioResult};

/// 一帧 Recovery 观察。
///
/// 对外印章由真实 runtime owner epoch 与**值自身**的 `state.revision()` 组成：
/// 不用 watch 的原始 owner revision，`Checking`/`Failed` 等派生状态因此不会出现
/// 两套编号；runtime 重建后 epoch 改变、新 registry 的 revision 从头开始。
#[derive(Debug, Clone, PartialEq)]
pub struct RecoveryStateFrame {
    /// 本观察所属 runtime 的真实 owner epoch。
    pub owner_epoch: String,
    /// 值自身的领域 revision（`ObservedResource::revision()`）。
    pub revision: u64,
    pub state: ObservedResource<Vec<StudioRecoveryIssue>>,
}

/// Recovery 状态观察：单在途，关闭可 join。
pub struct RecoveryStateObservation {
    registry: StudioRecoveryRegistry,
    owner_epoch: String,
    gate: ObservationGate<watch::Receiver<u64>, Option<u64>>,
}

impl RecoveryStateObservation {
    /// 打开观察：先订阅 revision，再按需读取权威 `state()`。
    pub(crate) fn open(
        registry: StudioRecoveryRegistry,
        owner_epoch: String,
        cancellation: CancellationToken,
        runtime_cancellation: CancellationToken,
    ) -> Self {
        let signal = registry.subscribe();
        Self {
            registry,
            owner_epoch,
            gate: ObservationGate::open(signal, None, cancellation.child_token())
                .with_runtime_cancellation(runtime_cancellation),
        }
    }

    /// 等待下一帧；`Ok(None)` 表示本观察已关闭或已取消。
    ///
    /// 领域 `Failed`/`Stopped` 是值，不是传输 `Closed`；并发调用返回 `Busy`。
    pub async fn next(&self) -> StudioResult<Option<RecoveryStateFrame>> {
        let registry = &self.registry;
        let owner_epoch = &self.owner_epoch;
        self.gate
            .next(
                StudioError::new(
                    StudioErrorCode::Busy,
                    "A recovery observation read is already in flight",
                    true,
                ),
                |last| {
                    let state = registry.state();
                    let revision = state.revision();
                    if *last == Some(revision) {
                        return Ok(PullStep::WaitAgain);
                    }
                    *last = Some(revision);
                    Ok(PullStep::Deliver(RecoveryStateFrame {
                        owner_epoch: owner_epoch.clone(),
                        revision,
                        state,
                    }))
                },
            )
            .await
    }

    /// 同步封闭本观察并唤醒等待者；不取消业务 Owner。
    pub fn request_close(&self) {
        self.gate.request_close();
    }

    /// 封闭本观察：join 已接纳读取并 drop 自己的接收端；可重复调用。
    pub async fn close(&self) -> StudioResult<()> {
        self.gate.close().await;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        StudioRecoveryImpact, StudioRecoveryIssueAction, StudioRecoveryIssueCategory,
        StudioRecoveryIssueScope,
    };

    fn issue(id: &str) -> StudioRecoveryIssue {
        StudioRecoveryIssue {
            id: id.into(),
            scope: StudioRecoveryIssueScope::Application,
            category: StudioRecoveryIssueCategory::Storage,
            impact: StudioRecoveryImpact::Advisory,
            action: StudioRecoveryIssueAction::None,
            workspace_id: None,
            thread_id: None,
            message: "storage needs recovery".into(),
            worktree: None,
        }
    }

    fn open(registry: &StudioRecoveryRegistry) -> RecoveryStateObservation {
        RecoveryStateObservation::open(
            registry.clone(),
            "runtime-epoch".into(),
            CancellationToken::new(),
            CancellationToken::new(),
        )
    }

    #[tokio::test]
    async fn empty_baseline_then_problem_then_clear_are_delivered_with_matching_stamps() {
        let registry = StudioRecoveryRegistry::new();
        let observation = open(&registry);

        let baseline = observation
            .next()
            .await
            .expect("owner read")
            .expect("baseline frame");
        assert!(baseline.state.value().expect("baseline value").is_empty());
        assert_eq!(baseline.owner_epoch, "runtime-epoch");
        assert_eq!(baseline.revision, baseline.state.revision());

        registry.replace(vec![issue("storage")]);
        let problem = observation
            .next()
            .await
            .expect("owner read")
            .expect("problem frame");
        assert!(problem.revision > baseline.revision);
        assert_eq!(problem.state.value().expect("value").len(), 1);
        assert_eq!(problem.revision, problem.state.revision());

        registry.replace(Vec::new());
        let cleared = observation
            .next()
            .await
            .expect("owner read")
            .expect("cleared frame");
        assert!(cleared.revision > problem.revision);
        assert!(cleared.state.value().expect("value").is_empty());
        assert_eq!(cleared.revision, cleared.state.revision());
    }

    #[tokio::test]
    async fn stopped_is_a_value_and_not_a_transport_close() {
        let registry = StudioRecoveryRegistry::new();
        let observation = open(&registry);
        let _ = observation
            .next()
            .await
            .expect("owner read")
            .expect("baseline frame");

        registry.stop();
        let stopped = observation
            .next()
            .await
            .expect("owner read")
            .expect("stopped frame");
        assert!(matches!(stopped.state, ObservedResource::Stopped(_)));
        assert_eq!(stopped.revision, stopped.state.revision());

        // 领域终态之后观察仍可继续交付新状态，而不是结束。
        registry.replace(vec![issue("storage")]);
        let after = observation
            .next()
            .await
            .expect("owner read")
            .expect("frame after stopped");
        assert!(after.revision > stopped.revision);
    }

    #[tokio::test]
    async fn close_before_the_baseline_is_consumed_delivers_nothing() {
        let registry = StudioRecoveryRegistry::new();
        let observation = open(&registry);
        observation.request_close();
        assert!(
            observation.next().await.expect("owner read").is_none(),
            "关闭后不得再交付未消费的基线"
        );
    }

    #[tokio::test]
    async fn close_after_an_owner_update_delivers_nothing() {
        let registry = StudioRecoveryRegistry::new();
        let observation = open(&registry);
        let _ = observation
            .next()
            .await
            .expect("owner read")
            .expect("baseline frame");
        registry.replace(vec![issue("storage")]);
        observation.request_close();
        assert!(
            observation.next().await.expect("owner read").is_none(),
            "关闭后 Owner 的新状态不得再交付"
        );
    }

    #[tokio::test]
    async fn concurrent_next_returns_busy() {
        let registry = StudioRecoveryRegistry::new();
        let observation = open(&registry);
        let _ = observation
            .next()
            .await
            .expect("owner read")
            .expect("baseline frame");
        let mut waiting = Box::pin(observation.next());
        assert!(futures::poll!(&mut waiting).is_pending());
        match observation.next().await {
            Err(error) => assert_eq!(error.code, StudioErrorCode::Busy),
            Ok(frame) => panic!("concurrent read must be busy, got {frame:?}"),
        }
        drop(waiting);
    }

    #[tokio::test]
    async fn close_joins_a_pending_read_and_the_observation_stays_closed() {
        let registry = StudioRecoveryRegistry::new();
        let observation = open(&registry);
        let _ = observation
            .next()
            .await
            .expect("owner read")
            .expect("baseline frame");
        let mut waiting = Box::pin(observation.next());
        assert!(futures::poll!(&mut waiting).is_pending());
        observation.request_close();
        assert!(
            waiting.await.expect("owner read").is_none(),
            "关闭必须唤醒挂起的读取"
        );
        observation.close().await.expect("release");
        assert!(observation.next().await.expect("owner read").is_none());
    }

    #[tokio::test]
    async fn a_rebuilt_runtime_changes_the_epoch_while_the_new_registry_restarts_revisions() {
        let first_registry = StudioRecoveryRegistry::new();
        let first = RecoveryStateObservation::open(
            first_registry.clone(),
            "runtime-epoch-a".into(),
            CancellationToken::new(),
            CancellationToken::new(),
        );
        let first_frame = first
            .next()
            .await
            .expect("owner read")
            .expect("baseline frame");

        // runtime 重建：新的 owner epoch 与新的 registry（revision 从头开始）。
        let second_registry = StudioRecoveryRegistry::new();
        let second = RecoveryStateObservation::open(
            second_registry.clone(),
            "runtime-epoch-b".into(),
            CancellationToken::new(),
            CancellationToken::new(),
        );
        let second_frame = second
            .next()
            .await
            .expect("owner read")
            .expect("baseline frame");

        assert_eq!(first_frame.owner_epoch, "runtime-epoch-a");
        assert_eq!(second_frame.owner_epoch, "runtime-epoch-b");
        assert_ne!(first_frame.owner_epoch, second_frame.owner_epoch);
        // 同一资源在新 epoch 下可以拥有相同 revision 编号；epoch 区分两代。
        assert_eq!(first_frame.revision, second_frame.revision);
        assert_eq!(second_frame.revision, second_frame.state.revision());
    }

    #[tokio::test]
    async fn closing_the_observation_does_not_cancel_the_owner_registry() {
        let registry = StudioRecoveryRegistry::new();
        let observation = open(&registry);
        let _ = observation
            .next()
            .await
            .expect("owner read")
            .expect("baseline frame");
        observation.request_close();
        observation.close().await.expect("release");

        // Owner 仍可写入并被其他读者看到：观察关闭不取消业务 Owner。
        registry.replace(vec![issue("storage")]);
        assert_eq!(registry.snapshot().len(), 1);
    }

    #[tokio::test]
    async fn runtime_readers_cancellation_ends_a_pending_read_and_leaves_the_caller_token_alone() {
        let registry = StudioRecoveryRegistry::new();
        let caller = CancellationToken::new();
        let runtime = CancellationToken::new();
        let observation = RecoveryStateObservation::open(
            registry.clone(),
            "runtime-epoch".into(),
            caller.clone(),
            runtime.clone(),
        );
        let _ = observation
            .next()
            .await
            .expect("owner read")
            .expect("baseline frame");
        let mut waiting = Box::pin(observation.next());
        assert!(futures::poll!(&mut waiting).is_pending());
        runtime.cancel();
        assert!(
            waiting.await.expect("owner read").is_none(),
            "runtime 读者关闭必须唤醒等待中的读取"
        );
        // runtime 关闭不取消调用方令牌，也不取消业务 Owner。
        assert!(!caller.is_cancelled());
        registry.replace(vec![issue("storage")]);
        assert_eq!(registry.snapshot().len(), 1);
        // 最终资源释放由明确句柄关闭负责：join 已接纳读取并 drop receiver。
        observation.close().await.expect("release");
        assert!(observation.next().await.expect("owner read").is_none());
    }

    #[tokio::test]
    async fn runtime_cancellation_prevents_the_first_read_from_delivering_a_baseline() {
        let registry = StudioRecoveryRegistry::new();
        let runtime = CancellationToken::new();
        let observation = RecoveryStateObservation::open(
            registry.clone(),
            "runtime-epoch".into(),
            CancellationToken::new(),
            runtime.clone(),
        );
        runtime.cancel();
        assert!(
            observation.next().await.expect("owner read").is_none(),
            "runtime 已关闭时不得交付旧基线"
        );
        observation.close().await.expect("release");
    }

    #[tokio::test]
    async fn closing_the_handle_does_not_cancel_the_runtime_readers_token() {
        let registry = StudioRecoveryRegistry::new();
        let runtime = CancellationToken::new();
        let observation = RecoveryStateObservation::open(
            registry.clone(),
            "runtime-epoch".into(),
            CancellationToken::new(),
            runtime.clone(),
        );
        let _ = observation
            .next()
            .await
            .expect("owner read")
            .expect("baseline frame");
        observation.request_close();
        observation.close().await.expect("release");
        assert!(!runtime.is_cancelled());
    }
}

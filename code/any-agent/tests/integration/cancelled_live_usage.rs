//! Public-API coverage of the live measurement a stopped attempt may publish.
//!
//! A cancelled or interrupted attempt produces no speed sample. These cases drive the real mailbox
//! cancellation entry points against a model that is parked mid-call, so the immediate snapshot and
//! the later in-flight watch updates are both observed while the attempt is still resident: the live
//! pair must already be unavailable while the partial body stays visible.

use std::sync::Arc;
use std::time::Duration;

use any_agent::context::ContextContent;
use any_agent::model::{
    DynModelSession, Model, ModelError, ModelFactory, ModelFailureKind, ModelRequest, ModelSession,
    ModelTextChannel, ModelUsage, ObservedItemKind, ObservedPart, ObservedPartIdentity,
    ObservedPartKind, PreparedModelCall, ProviderPartIdentity,
};
use any_agent::thread::{AgentHost, ModelStepLimit, ThreadError, ThreadSnapshot, TurnInput};
use tokio::sync::Notify;
use tokio_util::sync::CancellationToken;

/// A cancellation with an original billing envelope, rather than synthetic counters in Current.
/// This follows the existing model failure/settlement wire format and exercises the real decoder.
fn billed_steer_cancellation(request: &ModelRequest) -> ModelError {
    use pl_model::model::{
        CostAssessment, CostEvidence, CostValue, InferenceAccounting, Money, UsageCosts,
        UsageReport, usage::model_usage,
    };
    let money: Money = serde_json::from_value(serde_json::json!({
        "currency": "USD", "amount": "0.125",
    }))
    .unwrap();
    let accounting = InferenceAccounting {
        usage: UsageReport {
            input_tokens: Some(4),
            output_tokens: Some(2),
            total_tokens: Some(6),
            cache_read_tokens: Some(0),
            cache_write_tokens: Some(0),
            ..Default::default()
        },
        costs: UsageCosts {
            standard: Default::default(),
            actual: CostAssessment {
                value: CostValue::Known {
                    amount: money,
                    evidence: CostEvidence::ProviderConfirmed,
                },
                tariff_snapshot: None,
                breakdown: None,
            },
        },
        ..Default::default()
    };
    let logical = format!("logical:{}", request.attempt_id);
    let settlement = any_agent::context::OpaquePayload::new(
        "pl.model.sub-attempt-settlement",
        3,
        serde_json::json!({
            "turnId": request.turn_id,
            "attemptId": request.attempt_id,
            "logicalRequestId": logical,
            "generation": 0,
            "retry": 0,
            "billing": {
                "inferenceId": pl_model::runtime::model_sub_attempt_id(&request.attempt_id, 0),
                "attempt": {
                    "logicalRequestId": logical,
                    "coreAttemptId": request.attempt_id,
                    "generation": 0,
                    "stage": "stream",
                    "outcome": "cancelled",
                    "usageIsTerminal": false,
                },
                "accountId": "fixture",
                "accounting": accounting,
                "recordedAt": 1,
            },
        })
        .to_string(),
    )
    .unwrap();
    ModelError {
        context_recovery: None,
        details: Some(Box::new(
            any_agent::context::OpaquePayload::new(
                "pl.model.failure",
                8,
                serde_json::json!({
                    "binding": {
                        "accountId": "fixture",
                        "modelId": "model",
                        "protocol": "open_ai",
                        "wireApi": "responses",
                        "isolation": "fixture",
                        "purpose": "turn",
                    },
                    "accounting": accounting,
                    "settlements": [settlement],
                })
                .to_string(),
            )
            .unwrap(),
        )),
        kind: ModelFailureKind::Cancelled,
        usage: Box::new(model_usage(&accounting.usage)),
        source: None,
    }
}

struct SteeredCurrentSession {
    started: Option<tokio::sync::oneshot::Sender<()>>,
    next_prepare: Option<tokio::sync::oneshot::Sender<()>>,
    next_release: Option<tokio::sync::oneshot::Receiver<()>>,
    executes: Arc<std::sync::Mutex<Vec<any_agent::context::ContextSnapshot>>>,
}

impl ModelSession for SteeredCurrentSession {
    async fn prepare(&mut self, request: ModelRequest) -> Result<PreparedModelCall, ModelError> {
        let first = self.started.take();
        if first.is_none() {
            self.next_prepare
                .take()
                .expect("only one replacement preparation")
                .send(())
                .unwrap();
            self.next_release.take().unwrap().await.unwrap();
        }
        let executes = self.executes.clone();
        Ok(PreparedModelCall::new(async move {
            executes.lock().unwrap().push(request.context.clone());
            if let Some(started) = first {
                let stream = request.stream.as_ref().unwrap();
                // Counters without output parts do not cross the first-content boundary.
                stream.observe_usage(Some(2), Some(120));
                stream.observe_response_millis(1_500);
                started.send(()).unwrap();
                request.cancellation.cancelled().await;
                return Err(billed_steer_cancellation(&request));
            }
            Ok(crate::support::response(&request, Vec::new()))
        }))
    }

    async fn close(&mut self) -> Result<(), ModelError> {
        Ok(())
    }
}

pub(super) async fn capture_between_steered_attempts() -> any_agent::thread::current::ThreadCurrent
{
    use crate::context_preparation::{batch_idle, batch_input, user_ids};
    use any_agent::thread::{
        AttemptOutcome, ContinuationReason, TurnState,
        current::SavedModelPhase,
        input::{InputDriverOptions, InputState},
    };
    let (started, start_wait) = tokio::sync::oneshot::channel();
    let (next_prepare, next_wait) = tokio::sync::oneshot::channel();
    let (release, next_release) = tokio::sync::oneshot::channel();
    let executes = Arc::new(std::sync::Mutex::new(Vec::new()));
    let thread = crate::support::start_current(
        "steered-current".into(),
        Some(DynModelSession::new(SteeredCurrentSession {
            started: Some(started),
            next_prepare: Some(next_prepare),
            next_release: Some(next_release),
            executes: executes.clone(),
        })),
    )
    .await
    .unwrap();
    thread
        .submit_input(
            batch_input("original"),
            Some(InputDriverOptions {
                max_model_steps: ModelStepLimit::Limited(8.try_into().unwrap()),
            }),
        )
        .await
        .unwrap();
    tokio::time::timeout(Duration::from_secs(5), start_wait)
        .await
        .unwrap()
        .unwrap();
    thread
        .submit_input(batch_input("inserted"), None)
        .await
        .unwrap();
    tokio::time::timeout(Duration::from_secs(5), next_wait)
        .await
        .unwrap()
        .unwrap();
    let saved = thread
        .capture_current(CancellationToken::new())
        .await
        .unwrap();
    assert!(matches!(
        saved.model_call.as_ref().unwrap().phase,
        SavedModelPhase::Preparing { .. }
    ));
    assert_eq!(user_ids(&saved.state.context), ["input:original"]);
    assert!(
        saved
            .state
            .inputs
            .iter()
            .any(|record| record.input.id == "inserted" && record.state == InputState::Pending)
    );
    assert_ne!(
        saved
            .state
            .continuation
            .as_ref()
            .and_then(|point| point.reason),
        Some(ContinuationReason::UserStop)
    );
    assert_eq!(saved.state.usage_summary.totals.inference_count, 1);
    assert_eq!(saved.state.usage_summary.totals.prompt_tokens, 4);
    assert_eq!(saved.state.usage_summary.totals.completion_tokens, 2);
    assert_eq!(saved.state.usage_summary.throughput.completion_tokens, 0);
    assert_eq!(saved.state.usage_summary.throughput.response_millis, 0);
    assert_eq!(saved.state.usage_summary.pricing.actual.known_calls, 1);
    assert_eq!(
        serde_json::to_value(&saved.state.usage_summary.pricing.actual.confirmed_costs).unwrap(),
        serde_json::json!([{"currency": "USD", "amount": "0.125"}])
    );
    assert_eq!(
        executes.lock().unwrap().len(),
        1,
        "new request is not admitted yet"
    );
    let effects = thread.effects().await.unwrap();
    assert_eq!(
        effects
            .iter()
            .filter_map(|effect| effect.attempt.as_ref())
            .filter(|attempt| matches!(attempt.outcome, AttemptOutcome::Cancelled { .. }))
            .count(),
        1
    );
    assert!(
        effects
            .iter()
            .filter_map(|effect| effect.turn.as_ref())
            .all(|turn| turn.state == TurnState::Running)
    );
    release.send(()).unwrap();
    batch_idle(&thread).await;
    assert_eq!(executes.lock().unwrap().len(), 2);
    assert_eq!(
        user_ids(&executes.lock().unwrap()[1]),
        ["input:original", "input:inserted"]
    );
    assert_eq!(
        thread.snapshot().usage_summary.pricing.actual.known_calls,
        1
    );
    assert_eq!(thread.snapshot().usage_summary.totals.inference_count, 2);
    thread.close().await.unwrap();
    saved
}

#[tokio::test(start_paused = true)]
async fn steered_cancellation_preserves_known_cost_once_without_a_success_speed_or_user_stop() {
    capture_between_steered_attempts().await;
}

#[tokio::test(start_paused = true)]
async fn member_rejection_while_steering_does_not_start_a_replacement() {
    struct RejectedMember {
        started: Option<tokio::sync::oneshot::Sender<()>>,
        executions: Arc<std::sync::atomic::AtomicUsize>,
    }
    impl ModelSession for RejectedMember {
        async fn prepare(
            &mut self,
            request: ModelRequest,
        ) -> Result<PreparedModelCall, ModelError> {
            let started = self
                .started
                .take()
                .expect("member rejection must not continue");
            let executions = self.executions.clone();
            Ok(PreparedModelCall::new(async move {
                executions.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                started.send(()).unwrap();
                request.cancellation.cancelled().await;
                let error = request
                    .stream
                    .as_ref()
                    .unwrap()
                    .submit(
                        1,
                        "wrong-generation".into(),
                        any_agent::context::OpaquePayload::text("invalid"),
                        None,
                    )
                    .await
                    .unwrap_err();
                assert!(matches!(
                    error,
                    any_agent::model::ModelMemberError::Rejected(_)
                ));
                Err(ModelError {
                    context_recovery: None,
                    kind: ModelFailureKind::Cancelled,
                    usage: Default::default(),
                    details: None,
                    source: None,
                })
            }))
        }
        async fn close(&mut self) -> Result<(), ModelError> {
            Ok(())
        }
    }
    use crate::context_preparation::batch_input;
    let (started, wait) = tokio::sync::oneshot::channel();
    let executions = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let thread = crate::support::start_current(
        "reject-during-steer".into(),
        Some(DynModelSession::new(RejectedMember {
            started: Some(started),
            executions: executions.clone(),
        })),
    )
    .await
    .unwrap();
    thread
        .submit_input(
            batch_input("original"),
            Some(any_agent::thread::input::InputDriverOptions {
                max_model_steps: ModelStepLimit::Limited(8.try_into().unwrap()),
            }),
        )
        .await
        .unwrap();
    tokio::time::timeout(Duration::from_secs(5), wait)
        .await
        .unwrap()
        .unwrap();
    thread
        .submit_input(batch_input("inserted"), None)
        .await
        .unwrap();
    let mut updates = thread.subscribe();
    tokio::time::timeout(Duration::from_secs(5), async {
        while let Some(snapshot) = updates.next().await {
            if snapshot.execution.is_none() {
                return;
            }
        }
        panic!("member rejection must settle the active execution");
    })
    .await
    .unwrap();
    assert_eq!(executions.load(std::sync::atomic::Ordering::SeqCst), 1);
    let snapshot = thread.snapshot();
    assert!(
        snapshot
            .inputs
            .iter()
            .any(|record| record.input.id == "inserted"
                && record.state == any_agent::thread::input::InputState::Pending)
    );
    assert_ne!(
        snapshot.continuation.and_then(|point| point.reason),
        Some(any_agent::thread::ContinuationReason::UserStop)
    );
    let effects = thread.effects().await.unwrap();
    assert_eq!(
        effects
            .iter()
            .filter_map(|effect| effect.attempt.as_ref())
            .filter(|attempt| !matches!(
                attempt.outcome,
                any_agent::thread::AttemptOutcome::Running
            ))
            .count(),
        1
    );
    assert_eq!(
        effects
            .iter()
            .filter_map(|effect| effect.turn.as_ref())
            .filter(|turn| turn.state != any_agent::thread::TurnState::Running)
            .count(),
        1
    );
    thread.close().await.unwrap();
}

fn turn(cancellation: CancellationToken) -> TurnInput {
    TurnInput {
        turn_id: "live-turn".into(),
        attempt_prefix: "live-attempt".into(),
        content: vec![ContextContent::Text {
            text: Arc::from("stop this live attempt"),
        }],
        max_model_steps: ModelStepLimit::Limited(1.try_into().expect("one step is a valid limit")),
        cancellation,
    }
}

fn partial_part() -> ObservedPart {
    ObservedPart::new(ObservedPartIdentity::Provider(ProviderPartIdentity {
        item_id: Arc::from("message-1"),
        output_index: Some(0),
        item_kind: ObservedItemKind::Text(ModelTextChannel::Final),
        part: ObservedPartKind::OutputText,
        content_index: 0,
    }))
    .authorized("partial body")
}

/// Whether a snapshot presents a usable output/decode pair for this live channel.
fn has_live_pair(snapshot: &ThreadSnapshot) -> bool {
    snapshot
        .model_progress
        .as_ref()
        .and_then(|active| active.progress.usage_observation())
        .is_some_and(|usage| usage.completion_tokens.is_some() && usage.response_millis.is_some())
}

fn live_usage(snapshot: &ThreadSnapshot) -> Option<any_agent::model::ModelUsageObservation> {
    snapshot
        .model_progress
        .as_ref()
        .and_then(|active| active.progress.usage_observation())
        .cloned()
}

#[derive(Debug, Clone)]
enum Stop {
    CancelRunningTurn,
    InterruptTurn,
    /// 直接取消 Turn 输入自带的代次 token：不经过 mailbox，也不记录 interrupted Turn。
    TurnToken {
        cancellation: CancellationToken,
    },
    /// 直接取消 Thread 当前 active 代次：同样不经过 mailbox。
    ThreadInterrupt,
}

impl Stop {
    /// The token the Turn must be submitted with, so the stop can hit the real generation.
    fn cancellation(&self) -> CancellationToken {
        match self {
            Self::TurnToken { cancellation } => cancellation.clone(),
            Self::CancelRunningTurn | Self::InterruptTurn | Self::ThreadInterrupt => {
                CancellationToken::new()
            }
        }
    }

    async fn apply(&self, thread: &AgentHost) {
        match self {
            Self::CancelRunningTurn => {
                thread
                    .cancel_running_turn("live-turn".into())
                    .await
                    .expect("the running turn accepts cancellation");
            }
            Self::InterruptTurn => {
                thread
                    .interrupt_turn(None)
                    .await
                    .expect("the running turn accepts interruption");
            }
            Self::TurnToken { cancellation } => cancellation.cancel(),
            Self::ThreadInterrupt => {
                assert!(
                    thread.interrupt(),
                    "a resident generation is the target of a direct interrupt"
                );
            }
        }
    }

    fn label(&self) -> &'static str {
        match self {
            Self::CancelRunningTurn => "cancel",
            Self::InterruptTurn => "interrupt",
            Self::TurnToken { .. } => "turn token",
            Self::ThreadInterrupt => "thread interrupt",
        }
    }
}

/// Signals letting the test hold the model call open on both sides of the cancellation.
#[derive(Default)]
struct Barriers {
    seeded: Arc<Notify>,
    released: Arc<Notify>,
    republished: Arc<Notify>,
    finished: Arc<Notify>,
}

struct HangingLiveModel {
    barriers: Arc<Barriers>,
}

impl Model for HangingLiveModel {
    async fn open_session(&self) -> Result<DynModelSession, ModelError> {
        Ok(DynModelSession::new(HangingLiveSession {
            barriers: self.barriers.clone(),
        }))
    }
}

/// A session that publishes one live pair, parks, republishes after the test releases it, and only
/// then returns a cancelled failure. It never observes the cancellation token itself, so the test
/// owns the window in which snapshots are published.
struct HangingLiveSession {
    barriers: Arc<Barriers>,
}

impl ModelSession for HangingLiveSession {
    async fn prepare(&mut self, request: ModelRequest) -> Result<PreparedModelCall, ModelError> {
        let progress = request
            .stream
            .clone()
            .expect("core attaches a live observation channel");
        let seeded = self.barriers.seeded.clone();
        let released = self.barriers.released.clone();
        let republished = self.barriers.republished.clone();
        let finished = self.barriers.finished.clone();
        let call = PreparedModelCall::new(async move {
            progress.edit_parts(|parts| parts.push(partial_part()));
            progress.observe_usage(Some(8), Some(120));
            progress.observe_response_millis(1_500);
            seeded.notify_one();
            released.notified().await;
            // 取消之后仍然到达的在途观察：它们不得把已停止代次的 pair 复活。
            progress.observe_usage(Some(9), Some(140));
            progress.observe_response_millis(1_800);
            republished.notify_one();
            finished.notified().await;
            Err(ModelError {
                context_recovery: None,
                details: None,
                kind: ModelFailureKind::Cancelled,
                usage: Box::new(ModelUsage {
                    output_tokens: Some(9),
                    ..Default::default()
                }),
                source: None,
            })
        });
        Ok(call)
    }

    async fn close(&mut self) -> Result<(), ModelError> {
        Ok(())
    }
}

/// Reads the snapshot the Thread would hand a new subscriber right now.
async fn current_snapshot(thread: &AgentHost) -> ThreadSnapshot {
    let mut subscription = thread.subscribe();
    tokio::time::timeout(Duration::from_secs(10), subscription.next())
        .await
        .expect("the Thread publishes a snapshot")
        .expect("the Thread stays open")
}

async fn stopped_attempt_never_publishes_a_live_pair(stop: Stop) {
    let barriers = Arc::new(Barriers::default());
    let model = HangingLiveModel {
        barriers: barriers.clone(),
    };
    let session = ModelFactory::new(model)
        .open_session()
        .await
        .expect("model session opens");
    let thread = crate::support::start("live-thread".into(), session)
        .await
        .expect("thread starts");
    let mut subscription = thread.subscribe();
    let running = thread.run_turn(turn(stop.cancellation()));
    tokio::pin!(running);

    // 先确认成对样本真的出现过：取消前的 live 预览必须可用。
    let observed_pair = tokio::time::timeout(Duration::from_secs(10), async {
        loop {
            let snapshot = tokio::select! {
                result = &mut running => panic!("the turn ended before the live pair arrived: {result:?}"),
                snapshot = subscription.next() => snapshot.expect("thread stays open"),
            };
            if has_live_pair(&snapshot) {
                break snapshot;
            }
        }
    })
    .await
    .expect("the live pair is observable before the stop");
    assert_eq!(
        live_usage(&observed_pair)
            .expect("the live identity is published")
            .completion_tokens,
        Some(8)
    );

    stop.apply(&thread).await;
    // 无论停止来自 mailbox 还是直接取消 token，都必须有一份**新的**撤销快照：生产者此刻
    // 没有任何新观察，model 调用仍被暂停，所以 attempt 仍是 Running。
    let immediate = tokio::time::timeout(Duration::from_secs(10), subscription.next())
        .await
        .unwrap_or_else(|_| {
            panic!(
                "{} must publish a withdrawal snapshot without a new observation",
                stop.label()
            )
        })
        .expect("the Thread stays open");
    assert!(immediate.observation_revision > observed_pair.observation_revision);
    assert!(
        immediate.model_progress.is_some(),
        "the stopped attempt keeps its observation identity and partial content"
    );
    assert!(
        !has_live_pair(&immediate),
        "{} must withdraw the live pair in its immediate snapshot",
        stop.label()
    );
    let usage = live_usage(&immediate).expect("the live identity survives the withdrawal");
    assert_eq!(usage.completion_tokens, None, "{} numerator", stop.label());
    assert_eq!(usage.response_millis, None, "{} denominator", stop.label());
    assert!(
        immediate
            .model_progress
            .as_ref()
            .is_some_and(|active| active
                .progress
                .parts()
                .iter()
                .any(|part| part.text() == "partial body")),
        "{} must keep the partial body",
        stop.label()
    );

    // 在途观察继续到达：生产者重新发布一组完整 pair，但已停止的代次不得复活它。
    barriers.released.notify_one();
    barriers.republished.notified().await;
    let after_republish = tokio::time::timeout(Duration::from_secs(10), subscription.next())
        .await
        .expect("the republished observation is published")
        .expect("the Thread stays open");
    assert!(
        !has_live_pair(&after_republish),
        "{} let an in-flight observation resurrect the stopped attempt's live pair",
        stop.label()
    );

    barriers.finished.notify_one();
    let completion = tokio::time::timeout(Duration::from_secs(30), running)
        .await
        .expect("the cancelled call returns");
    match completion {
        Ok(_) | Err(ThreadError::Cancelled) => {}
        // 直接取消 active token 时输入代次本身没有被标记取消，core 按既有策略把这个失败
        // 归类为模型失败；本用例只保证不发布速度样本。
        Err(ThreadError::Model(error)) if error.kind == ModelFailureKind::Cancelled => {}
        Err(other) => panic!("unexpected stopped-turn result: {other:?}"),
    }
    let final_snapshot = current_snapshot(&thread).await;
    assert!(
        final_snapshot.model_progress.is_none(),
        "the settled attempt publishes no live observation"
    );
    assert!(
        after_republish.model_progress.is_some(),
        "the observed frame still belonged to the resident attempt"
    );
}

#[tokio::test]
async fn cancelling_a_running_turn_withdraws_the_live_pair_immediately() {
    stopped_attempt_never_publishes_a_live_pair(Stop::CancelRunningTurn).await;
}

#[tokio::test]
async fn interrupting_the_running_turn_withdraws_the_live_pair_immediately() {
    stopped_attempt_never_publishes_a_live_pair(Stop::InterruptTurn).await;
}

#[tokio::test]
async fn cancelling_the_turn_token_withdraws_the_live_pair_immediately() {
    stopped_attempt_never_publishes_a_live_pair(Stop::TurnToken {
        cancellation: CancellationToken::new(),
    })
    .await;
}

#[tokio::test]
async fn interrupting_the_thread_withdraws_the_live_pair_immediately() {
    stopped_attempt_never_publishes_a_live_pair(Stop::ThreadInterrupt).await;
}

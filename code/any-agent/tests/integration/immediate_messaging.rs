use crate::support;
use crate::tool_support::prepare_text;

use std::{
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering},
    },
    time::{Duration, Instant},
};

use any_agent::{
    context::{ContextContent, ContextSnapshot, ContextSource, OpaquePayload},
    model::{
        DynModelSession, ModelError, ModelFailureKind, ModelProgress, ModelRequest, ModelSession,
        ModelStepOutput, ModelTextChannel, ObservedItemKind, ObservedPart, ObservedPartIdentity,
        ObservedPartKind, PreparedModelCall, ProviderPartIdentity, ToolProgressUpdate,
    },
    thread::{
        AgentHost, ContinuationReason, CoreLiveEvent, ExecutionPhase, ModelStepLimit,
        ResumeRequest, TaskAccess, ThreadError, TurnOutcome, TurnState,
        current::{RuntimeEpoch, ThreadCurrent},
        input::{InputDriverOptions, InputExecution, InputPurpose, InputState, ThreadInput},
        task::TaskStatus,
    },
    tool::{
        ToolOutput,
        opaque::{CallContext, Registration, ToolError},
    },
};
use pl_agent_tool::Tool;
use tokio::sync::{Notify, watch};

use support::{response, text};

fn msg(id: &str, body: &str) -> ThreadInput {
    ThreadInput {
        id: id.into(),
        purpose: InputPurpose::Message,
        payload: OpaquePayload::text(body),
        context: vec![text(body)],
    }
}

fn driver() -> InputDriverOptions {
    InputDriverOptions {
        max_model_steps: ModelStepLimit::Limited(8.try_into().unwrap()),
    }
}

pub(crate) fn provider_output_text(item_id: &str, text_chunk: &str) -> ObservedPart {
    let identity = ObservedPartIdentity::Provider(ProviderPartIdentity {
        item_id: Arc::from(item_id),
        output_index: Some(0),
        item_kind: ObservedItemKind::Text(ModelTextChannel::Commentary),
        part: ObservedPartKind::OutputText,
        content_index: 0,
    });
    ObservedPart::new(identity).appended(text_chunk)
}

async fn wait_for(thread: &AgentHost, pred: impl Fn(&any_agent::thread::ThreadSnapshot) -> bool) {
    let mut updates = thread.subscribe();
    if pred(&thread.snapshot()) {
        return;
    }
    tokio::time::timeout(Duration::from_secs(5), async {
        while let Some(snapshot) = updates.next().await {
            if pred(&snapshot) {
                return;
            }
        }
        panic!("thread closed before condition became true");
    })
    .await
    .expect("timed out waiting for snapshot condition");
}

#[tokio::test]
async fn resubmission_during_preparation_and_after_consumption_never_restarts_work() {
    use crate::context_preparation::{
        InputBatchFixture, batch_idle, batch_input, receive_frozen, user_ids,
    };

    let mut fixture = InputBatchFixture::start(true).await;
    let thread = &fixture.thread;
    let (preview, release) = receive_frozen(&mut fixture.gates).await;
    let initial = thread.snapshot().inputs[0].clone();
    let submit = || thread.submit_input(batch_input("initial"), Some(driver()));
    assert_eq!(submit().await.unwrap(), initial);
    assert!(matches!(
        thread.submit_input(msg("initial", "changed"), None).await,
        Err(ThreadError::InvalidIdentity)
    ));
    release.send(()).unwrap();
    let (executed, release) = receive_frozen(&mut fixture.executes).await;
    assert_eq!(preview, executed);
    assert_eq!(user_ids(&executed), ["input:initial"]);
    release.send(()).unwrap();
    batch_idle(thread).await;

    let commit = thread.snapshot().commit_sequence;
    let receipt = submit().await.unwrap();
    assert_eq!(receipt.ordinal, initial.ordinal);
    assert!(matches!(receipt.state, InputState::Consumed { .. }));
    assert!(matches!(
        thread.submit_input(msg("initial", "changed"), None).await,
        Err(ThreadError::InvalidIdentity)
    ));
    assert_eq!(thread.snapshot().commit_sequence, commit);
    assert_eq!(fixture.prepared.load(Ordering::SeqCst), 1);
    assert!(fixture.gates.try_recv().is_err());
    thread.close().await.unwrap();
}

#[tokio::test]
async fn interrupting_input_starts_its_own_turn_before_queued_input() {
    struct HeldFirstModel {
        first: bool,
        started: Arc<Notify>,
    }

    impl ModelSession for HeldFirstModel {
        async fn prepare(
            &mut self,
            request: ModelRequest,
        ) -> Result<PreparedModelCall, ModelError> {
            let first = std::mem::take(&mut self.first);
            let started = Arc::clone(&self.started);
            Ok(PreparedModelCall::new(async move {
                if first {
                    started.notify_one();
                    request.cancellation.cancelled().await;
                }
                Ok(response(&request, Vec::new()))
            }))
        }

        async fn close(&mut self) -> Result<(), ModelError> {
            Ok(())
        }
    }

    let started = Arc::new(Notify::new());
    let host = crate::support::start_current(
        "serial-input".into(),
        Some(DynModelSession::new(HeldFirstModel {
            first: true,
            started: Arc::clone(&started),
        })),
    )
    .await
    .unwrap();
    let (_, mut events) = host.observe();
    host.submit_input(msg("active", "First"), Some(driver()))
        .await
        .unwrap();
    tokio::time::timeout(Duration::from_secs(5), started.notified())
        .await
        .unwrap();

    let mut queued = msg("queued", "Queued");
    queued.purpose = InputPurpose::Queued;
    let queued = host.submit_input(queued, Some(driver())).await.unwrap();
    assert_eq!(queued.state, InputState::Pending);
    let mut interrupt = msg("interrupt", "Interrupt");
    interrupt.purpose = InputPurpose::Interrupt;
    host.submit_input(interrupt, Some(driver())).await.unwrap();

    let turns = tokio::time::timeout(Duration::from_secs(5), async {
        let mut turns = Vec::new();
        while turns.len() < 3 {
            let event = events.next().await.unwrap().unwrap();
            if let Some(turn) = event.effect.turn.as_ref()
                && turn.state != TurnState::Running
            {
                turns.push(turn.clone());
            }
        }
        turns
    })
    .await
    .unwrap();
    assert_eq!(
        turns
            .iter()
            .map(|turn| turn.input_id.as_deref().unwrap())
            .collect::<Vec<_>>(),
        ["active", "interrupt", "queued"]
    );
    assert!(matches!(
        turns[0].state,
        TurnState::Cancelled | TurnState::Interrupted
    ));
    assert_eq!(turns[1].state, TurnState::Finished(TurnOutcome::Completed));
    assert_eq!(turns[2].state, TurnState::Finished(TurnOutcome::Completed));
    assert_ne!(turns[1].turn_id, turns[2].turn_id);
    host.close().await.unwrap();
}

#[tokio::test]
async fn stale_targeted_interrupt_does_not_pause_the_input_driver() {
    let (model, _) = support::ScriptedModel::new(&[]);
    let host =
        crate::support::start_current("stale-interrupt".into(), Some(DynModelSession::new(model)))
            .await
            .unwrap();
    host.drive_pending(driver()).await.unwrap();
    assert!(matches!(
        host.snapshot().input_execution,
        InputExecution::Ready
    ));
    assert!(
        !host
            .interrupt_turn(Some("ended-turn".into()))
            .await
            .unwrap()
    );
    assert!(matches!(
        host.snapshot().input_execution,
        InputExecution::Ready
    ));
    host.close().await.unwrap();
}

#[tokio::test]
async fn input_during_streaming_waits_for_the_committed_step() {
    struct StreamingPreemptModel {
        requests: Arc<Mutex<Vec<ContextSnapshot>>>,
        streaming_started: Arc<Notify>,
        calls: std::sync::atomic::AtomicUsize,
        release: Arc<Notify>,
    }

    impl ModelSession for StreamingPreemptModel {
        async fn prepare(
            &mut self,
            request: ModelRequest,
        ) -> Result<PreparedModelCall, ModelError> {
            self.requests.lock().unwrap().push(request.context.clone());
            let idx = self.calls.fetch_add(1, Ordering::SeqCst);
            let started = self.streaming_started.clone();
            let release = self.release.clone();
            Ok(PreparedModelCall::new(async move {
                if idx == 0 {
                    if let Some(progress) = &request.stream {
                        progress.publish(ModelProgress::new(
                            1,
                            vec![provider_output_text("item-stream-0", "First half...")],
                        ));
                    }
                    started.notify_one();
                    release.notified().await;
                    let mut completed = response(&request, Vec::new());
                    completed.content = vec![text("First half... and the complete response")];
                    return Ok(completed);
                }
                Ok(response(&request, Vec::new()))
            }))
        }

        async fn close(&mut self) -> Result<(), ModelError> {
            Ok(())
        }
    }

    let requests = Arc::new(Mutex::new(Vec::new()));
    let streaming_started = Arc::new(Notify::new());
    let release = Arc::new(Notify::new());
    let thread = crate::support::start(
        "stream-preempt".into(),
        DynModelSession::new(StreamingPreemptModel {
            requests: requests.clone(),
            streaming_started: streaming_started.clone(),
            calls: Default::default(),
            release: release.clone(),
        }),
    )
    .await
    .unwrap();

    thread
        .submit_input(msg("m1", "Tell a long story"), Some(driver()))
        .await
        .unwrap();
    streaming_started.notified().await;
    thread
        .submit_input(msg("m2", "Pivot immediately"), Some(driver()))
        .await
        .unwrap();

    assert_eq!(requests.lock().unwrap().len(), 1);
    assert!(
        thread
            .snapshot()
            .inputs
            .iter()
            .any(|record| record.input.id == "m2" && record.state == InputState::Pending)
    );
    release.notify_one();
    wait_for(&thread, |s| s.execution.is_none() && s.inputs.is_empty()).await;
    {
        let observed = requests.lock().unwrap();
        assert_eq!(observed.len(), 2);
        assert!(
            observed[0]
                .records
                .iter()
                .all(|record| record.id != "input:m2")
        );
        let second = &observed[1].records;
        assert!(second.iter().any(|record| record.id == "input:m2"));
        assert!(
            second
                .iter()
                .any(|record| record.content == [text("First half... and the complete response")])
        );
    }
    thread.close().await.unwrap();
}

#[tokio::test]
async fn tool_batch_injection_does_not_cancel_running_tool_and_continues_same_turn() {
    struct SlowTool {
        started: Arc<Notify>,
        release: Arc<Notify>,
        was_cancelled: Arc<AtomicBool>,
    }

    impl Tool for SlowTool {
        type Input = OpaquePayload;
        type Context = CallContext;
        type Output = ToolOutput;
        type Error = ToolError;

        fn definition(&self) -> &pl_agent_tool::ToolDefinition {
            static DEF: std::sync::LazyLock<pl_agent_tool::ToolDefinition> =
                std::sync::LazyLock::new(|| {
                    pl_agent_tool::ToolDefinition::text("slow", "slow tool").unwrap()
                });
            &DEF
        }

        async fn execute(
            &self,
            _: OpaquePayload,
            context: CallContext,
        ) -> Result<ToolOutput, ToolError> {
            self.started.notify_one();
            tokio::select! {
                _ = self.release.notified() => {}
                _ = context.cancellation.cancelled() => {
                    self.was_cancelled.store(true, Ordering::SeqCst);
                    return Err(ToolError::new(ThreadError::Cancelled));
                }
            }
            Ok(ToolOutput::from_data(
                serde_json::Value::String("ok".into()),
                vec![text("slow completed cleanly")],
            ))
        }
    }

    let (model, requests) = support::ScriptedModel::new(&["slow"]);
    let started = Arc::new(Notify::new());
    let release = Arc::new(Notify::new());
    let was_cancelled = Arc::new(AtomicBool::new(false));
    let thread = crate::support::start("tool-inject".into(), DynModelSession::new(model))
        .await
        .unwrap();
    thread
        .register_tools(crate::native_program::controls(vec![
            prepare_text("slow", "slow").unwrap().attach(
                any_agent::tool::opaque::RuntimeTool::new(SlowTool {
                    started: started.clone(),
                    release: release.clone(),
                    was_cancelled: was_cancelled.clone(),
                }),
            ),
        ]))
        .await
        .unwrap();

    thread
        .submit_input(msg("m1", "Run slow tool"), Some(driver()))
        .await
        .unwrap();
    started.notified().await;
    thread
        .submit_input(msg("m2", "Use slow output too"), Some(driver()))
        .await
        .unwrap();
    tokio::task::yield_now().await;
    assert!(
        !was_cancelled.load(Ordering::SeqCst),
        "immediate input during ToolBatch must not cancel regular tools"
    );

    release.notify_one();
    wait_for(&thread, |s| s.execution.is_none() && s.inputs.is_empty()).await;
    assert!(!was_cancelled.load(Ordering::SeqCst));
    let effects = thread.effects().await.unwrap();
    let turns: Vec<_> = effects.iter().filter_map(|e| e.turn.as_ref()).collect();
    assert!(turns.iter().all(|t| t.turn_id == turns[0].turn_id));
    assert_eq!(
        turns.last().unwrap().state,
        TurnState::Finished(TurnOutcome::Completed)
    );

    {
        let reqs = requests.lock().unwrap();
        assert!(reqs.len() >= 2);
        let next = &reqs[1].records;
        assert!(next.iter().any(|record| record.id == "input:m2"));
        assert!(
            next.iter()
                .any(|record| matches!(record.source, ContextSource::ToolResult { .. }))
        );
        assert!(
            reqs.last()
                .unwrap()
                .records
                .iter()
                .any(|record| record.content.contains(&text("slow completed cleanly")))
        );
    }
    thread.close().await.unwrap();
}

#[tokio::test]
async fn rapid_multi_message_preserves_strict_fifo_distinct_context_records() {
    struct FifoModel {
        requests: Arc<Mutex<Vec<ContextSnapshot>>>,
        entered: Arc<Notify>,
        release: Arc<Notify>,
        first: bool,
    }
    impl ModelSession for FifoModel {
        async fn prepare(
            &mut self,
            request: ModelRequest,
        ) -> Result<PreparedModelCall, ModelError> {
            self.requests.lock().unwrap().push(request.context.clone());
            let first = std::mem::take(&mut self.first);
            let entered = self.entered.clone();
            let release = self.release.clone();
            Ok(PreparedModelCall::new(async move {
                if first {
                    // This test protects FIFO across committed steps. Preparation refresh has its
                    // own coverage; nonempty output makes this candidate non-replayable.
                    request.stream.as_ref().unwrap().publish(ModelProgress::new(
                        1,
                        vec![provider_output_text("fifo-started", "answer started")],
                    ));
                    entered.notify_one();
                    release.notified().await;
                }
                Ok(response(&request, Vec::new()))
            }))
        }
        async fn close(&mut self) -> Result<(), ModelError> {
            Ok(())
        }
    }

    let requests = Arc::new(Mutex::new(Vec::new()));
    let entered = Arc::new(Notify::new());
    let release = Arc::new(Notify::new());
    let thread = crate::support::start(
        "fifo-multi".into(),
        DynModelSession::new(FifoModel {
            requests: requests.clone(),
            entered: entered.clone(),
            release: release.clone(),
            first: true,
        }),
    )
    .await
    .unwrap();

    thread
        .submit_input(msg("m1", "first"), Some(driver()))
        .await
        .unwrap();
    entered.notified().await;
    thread
        .submit_input(msg("m2", "second"), Some(driver()))
        .await
        .unwrap();
    thread
        .submit_input(msg("m3", "third"), Some(driver()))
        .await
        .unwrap();
    release.notify_one();

    wait_for(&thread, |s| s.execution.is_none() && s.inputs.is_empty()).await;
    {
        let reqs = requests.lock().unwrap();
        assert_eq!(reqs.len(), 2);
        assert!(!reqs[0].records.iter().any(|record| record.id == "input:m2"));
        let users: Vec<_> = reqs[1]
            .records
            .iter()
            .filter(|r| matches!(r.source, ContextSource::User))
            .collect();
        assert_eq!(
            users.len(),
            3,
            "three rapid inputs must remain 3 distinct records"
        );
        assert_eq!(users[0].id, "input:m1");
        assert_eq!(users[0].content, vec![text("first")]);
        assert_eq!(users[1].id, "input:m2");
        assert_eq!(users[1].content, vec![text("second")]);
        assert_eq!(users[2].id, "input:m3");
        assert_eq!(users[2].content, vec![text("third")]);
    }
    thread.close().await.unwrap();
}

#[tokio::test]
async fn concurrent_input_near_turn_completion_continues_same_turn() {
    struct GateModel {
        requests: Arc<Mutex<Vec<ContextSnapshot>>>,
        entered: Arc<Notify>,
        release: Arc<Notify>,
        calls: std::sync::atomic::AtomicUsize,
    }
    impl ModelSession for GateModel {
        async fn prepare(
            &mut self,
            request: ModelRequest,
        ) -> Result<PreparedModelCall, ModelError> {
            self.requests.lock().unwrap().push(request.context.clone());
            let idx = self.calls.fetch_add(1, Ordering::SeqCst);
            let entered = self.entered.clone();
            let release = self.release.clone();
            Ok(PreparedModelCall::new(async move {
                if idx == 0 {
                    entered.notify_one();
                    release.notified().await;
                }
                Ok(response(&request, Vec::new()))
            }))
        }
        async fn close(&mut self) -> Result<(), ModelError> {
            Ok(())
        }
    }

    let requests = Arc::new(Mutex::new(Vec::new()));
    let entered = Arc::new(Notify::new());
    let release = Arc::new(Notify::new());
    let thread = crate::support::start(
        "finish-race".into(),
        DynModelSession::new(GateModel {
            requests: requests.clone(),
            entered: entered.clone(),
            release: release.clone(),
            calls: Default::default(),
        }),
    )
    .await
    .unwrap();

    thread
        .submit_input(msg("m1", "initial"), Some(driver()))
        .await
        .unwrap();
    entered.notified().await;
    // Submit m2 and immediately release m1 completion without cancelling (no preempt wait needed).
    thread
        .submit_input(msg("m2", "right at finish"), Some(driver()))
        .await
        .unwrap();
    release.notify_one();

    wait_for(&thread, |s| s.execution.is_none() && s.inputs.is_empty()).await;
    let effects = thread.effects().await.unwrap();
    let turns: Vec<_> = effects.iter().filter_map(|e| e.turn.as_ref()).collect();
    assert!(turns.iter().all(|t| t.turn_id == turns[0].turn_id));
    assert_eq!(
        turns.last().unwrap().state,
        TurnState::Finished(TurnOutcome::Completed)
    );
    {
        let reqs = requests.lock().unwrap();
        assert_eq!(reqs.len(), 2);
        assert!(reqs[1].records.iter().any(|r| r.id == "input:m2"));
    }
    thread.close().await.unwrap();
}

#[tokio::test]
async fn explicit_stop_sets_interrupted_and_resume_continues() {
    struct HeldModel {
        entered: Arc<Notify>,
        calls: std::sync::atomic::AtomicUsize,
    }
    impl ModelSession for HeldModel {
        async fn prepare(
            &mut self,
            request: ModelRequest,
        ) -> Result<PreparedModelCall, ModelError> {
            let idx = self.calls.fetch_add(1, Ordering::SeqCst);
            let entered = self.entered.clone();
            Ok(PreparedModelCall::new(async move {
                if idx == 0 {
                    entered.notify_one();
                    request.cancellation.cancelled().await;
                    return Err(ModelError {
                        context_recovery: None,
                        details: None,
                        kind: ModelFailureKind::Cancelled,
                        usage: Default::default(),
                        source: None,
                    });
                }
                Ok(ModelStepOutput {
                    turn_action: Default::default(),
                    attempt_id: request.attempt_id,
                    base_context_revision: request.context.revision,
                    content: vec![text("resumed ok")],
                    tool_calls: Vec::new(),
                    private_context: None,
                    usage: Default::default(),
                })
            }))
        }
        async fn close(&mut self) -> Result<(), ModelError> {
            Ok(())
        }
    }

    let entered = Arc::new(Notify::new());
    let thread = crate::support::start(
        "explicit-stop".into(),
        DynModelSession::new(HeldModel {
            entered: entered.clone(),
            calls: Default::default(),
        }),
    )
    .await
    .unwrap();
    let mut live = thread.subscribe_events();
    thread
        .submit_input(msg("m1", "stop me"), Some(driver()))
        .await
        .unwrap();
    entered.notified().await;
    let exec_id = thread.snapshot().execution.unwrap().id;
    assert!(thread.interrupt_execution(exec_id.clone()).await.unwrap());
    wait_for(&thread, |s| {
        s.execution.is_none() && matches!(s.input_execution, InputExecution::Paused)
    })
    .await;
    assert!(
        support::drain_loop_events(&mut live)
            .iter()
            .any(|ev| matches!(
                ev,
                CoreLiveEvent::RunActivity {
                    execution: Some(exec)
                } if exec.id == exec_id && exec.phase == ExecutionPhase::Stopping
            )),
        "explicit stop must emit CoreLiveEvent::RunActivity(ExecutionPhase::Stopping)"
    );
    let snap = thread.snapshot();
    let effects = thread.effects().await.unwrap();
    assert!(
        effects.iter().any(|e| {
            e.turn
                .as_ref()
                .is_some_and(|t| t.state == TurnState::Interrupted)
        }),
        "explicit stop must commit TurnState::Interrupted"
    );
    let point = snap.continuation.expect("user stop continuation point");
    assert_eq!(point.reason, Some(ContinuationReason::UserStop));

    thread
        .resume_execution(
            ResumeRequest {
                operation_id: "op-resume-stop".into(),
                expected_continuation_token: point.id,
                request_digest: None,
            },
            driver(),
        )
        .await
        .unwrap();
    wait_for(&thread, |s| {
        s.execution.is_none() && s.continuation.is_none()
    })
    .await;
    let effects = thread.effects().await.unwrap();
    let completed = effects
        .iter()
        .filter_map(|e| e.turn.as_ref())
        .next_back()
        .unwrap();
    assert_eq!(completed.state, TurnState::Finished(TurnOutcome::Completed));
    thread.close().await.unwrap();
}

#[derive(Clone, Copy, Debug)]
enum FirstPacketEnding {
    Cancelled,
    SuccessWithTool,
    IgnoresCancellation,
    Failure,
    ReturnControl,
}

/// A provider with no output at all before its explicit gate. The cancellation observation and
/// provider completion are separate barriers, so input withdrawal and real stop can be placed
/// between them without racing the owner or depending on the scheduler.
struct FirstPacketModel {
    ending: FirstPacketEnding,
    prepared: usize,
    executed: Arc<Mutex<Vec<(String, String, ContextSnapshot)>>>,
    entered: tokio::sync::mpsc::UnboundedSender<usize>,
    cancellation_seen: Arc<Notify>,
    gates: Arc<[Notify; 8]>,
    tokens: Arc<Mutex<Vec<tokio_util::sync::CancellationToken>>>,
    concurrent: Arc<std::sync::atomic::AtomicUsize>,
    maximum: Arc<std::sync::atomic::AtomicUsize>,
}

struct ActiveRequest(Arc<std::sync::atomic::AtomicUsize>);

impl Drop for ActiveRequest {
    fn drop(&mut self) {
        assert_eq!(self.0.fetch_sub(1, Ordering::SeqCst), 1);
    }
}

impl ModelSession for FirstPacketModel {
    async fn prepare(&mut self, request: ModelRequest) -> Result<PreparedModelCall, ModelError> {
        let index = self.prepared;
        self.prepared += 1;
        let ending = self.ending;
        let executed = self.executed.clone();
        let entered = self.entered.clone();
        let cancellation_seen = self.cancellation_seen.clone();
        let gates = self.gates.clone();
        let concurrent = self.concurrent.clone();
        let maximum = self.maximum.clone();
        self.tokens
            .lock()
            .unwrap()
            .push(request.cancellation.clone());
        Ok(PreparedModelCall::new(async move {
            let active = concurrent.fetch_add(1, Ordering::SeqCst) + 1;
            maximum.fetch_max(active, Ordering::SeqCst);
            let _active = ActiveRequest(concurrent);
            executed.lock().unwrap().push((
                request.turn_id.clone(),
                request.attempt_id.clone(),
                request.context.clone(),
            ));
            if index == 0 && matches!(ending, FirstPacketEnding::ReturnControl) {
                request.stream.as_ref().unwrap().publish(ModelProgress::new(
                    1,
                    vec![provider_output_text("ending", "returning control")],
                ));
            }
            entered.send(index).unwrap();
            if index == 0
                && matches!(
                    ending,
                    FirstPacketEnding::Cancelled
                        | FirstPacketEnding::SuccessWithTool
                        | FirstPacketEnding::Failure
                )
            {
                request.cancellation.cancelled().await;
                cancellation_seen.notify_one();
            }
            gates[index].notified().await;
            if index == 0 {
                let kind = match ending {
                    FirstPacketEnding::Cancelled => Some(ModelFailureKind::Cancelled),
                    FirstPacketEnding::Failure => Some(ModelFailureKind::Unavailable),
                    _ => None,
                };
                if let Some(kind) = kind {
                    return Err(ModelError {
                        context_recovery: None,
                        kind,
                        details: None,
                        usage: Default::default(),
                        source: None,
                    });
                }
            }
            let calls = if index == 0 && matches!(ending, FirstPacketEnding::ReturnControl) {
                vec![any_agent::model::ModelToolCall {
                    call_id: "return-control".into(),
                    tool_id: "return_control_now".into(),
                    arguments: OpaquePayload::new("application/json", 1, "{}").unwrap(),
                    rejection: None,
                    presentation_contract: None,
                }]
            } else if index == 0 && matches!(ending, FirstPacketEnding::SuccessWithTool) {
                vec![support::program_call(any_agent::model::ModelToolCall {
                    call_id: "successful-after-cancel".into(),
                    tool_id: "record".into(),
                    arguments: OpaquePayload::text("run once"),
                    rejection: None,
                    presentation_contract: None,
                })]
            } else {
                Vec::new()
            };
            Ok(response(&request, calls))
        }))
    }

    async fn close(&mut self) -> Result<(), ModelError> {
        Ok(())
    }
}

struct FirstPacketFixture {
    thread: AgentHost,
    entered: tokio::sync::mpsc::UnboundedReceiver<usize>,
    cancellation_seen: Arc<Notify>,
    gates: Arc<[Notify; 8]>,
    executed: Arc<Mutex<Vec<(String, String, ContextSnapshot)>>>,
    tokens: Arc<Mutex<Vec<tokio_util::sync::CancellationToken>>>,
    maximum: Arc<std::sync::atomic::AtomicUsize>,
    tool_calls: Arc<Mutex<Vec<String>>>,
}

impl FirstPacketFixture {
    async fn start(ending: FirstPacketEnding, limit: u32) -> Self {
        let executed = Arc::new(Mutex::new(Vec::new()));
        let (entered, receiver) = tokio::sync::mpsc::unbounded_channel();
        let cancellation_seen = Arc::new(Notify::new());
        let gates = Arc::new(std::array::from_fn(|_| Notify::new()));
        let tokens = Arc::new(Mutex::new(Vec::new()));
        let maximum = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let thread = support::start(
            format!("first-packet-{ending:?}"),
            DynModelSession::new(FirstPacketModel {
                ending,
                prepared: 0,
                executed: executed.clone(),
                entered,
                cancellation_seen: cancellation_seen.clone(),
                gates: gates.clone(),
                tokens: tokens.clone(),
                concurrent: Default::default(),
                maximum: maximum.clone(),
            }),
        )
        .await
        .unwrap();
        let tool_calls = Arc::new(Mutex::new(Vec::new()));
        thread
            .register_tools(crate::native_program::controls(vec![
                crate::tool_support::tool("record", &tool_calls),
            ]))
            .await
            .unwrap();
        thread
            .submit_input(
                msg("first", "original requirement"),
                Some(InputDriverOptions {
                    max_model_steps: ModelStepLimit::Limited(limit.try_into().unwrap()),
                }),
            )
            .await
            .unwrap();
        let mut fixture = Self {
            thread,
            entered: receiver,
            cancellation_seen,
            gates,
            executed,
            tokens,
            maximum,
            tool_calls,
        };
        fixture.next(0).await;
        fixture
    }

    async fn next(&mut self, index: usize) {
        assert_eq!(
            tokio::time::timeout(Duration::from_secs(5), self.entered.recv())
                .await
                .expect("the next provider execute must enter"),
            Some(index)
        );
    }

    async fn insert(&self, id: &str) {
        let receipt = self
            .thread
            .submit_input(msg(id, id), Some(driver()))
            .await
            .unwrap();
        assert_eq!(receipt.state, InputState::Pending);
    }

    async fn cancelled(&self) {
        tokio::time::timeout(Duration::from_secs(5), self.cancellation_seen.notified())
            .await
            .expect("the original provider must observe request-level cancellation");
        assert_eq!(self.executed.lock().unwrap().len(), 1);
    }

    async fn finish(&self, expected: &[&str], attempts: usize) {
        wait_for(&self.thread, |s| {
            s.execution.is_none() && s.inputs.is_empty()
        })
        .await;
        assert_eq!(self.maximum.load(Ordering::SeqCst), 1);
        let effects = self.thread.effects().await.unwrap();
        let terminals: Vec<_> = effects
            .iter()
            .filter_map(|effect| effect.attempt.as_ref())
            .filter(|attempt| {
                !matches!(attempt.outcome, any_agent::thread::AttemptOutcome::Running)
            })
            .collect();
        assert_eq!(terminals.len(), attempts);
        assert!(
            terminals.iter().all(|attempt| attempt.retry_of.is_none()),
            "steering continues the turn without manufacturing a retry"
        );
        let ids: std::collections::BTreeSet<_> = terminals
            .iter()
            .map(|attempt| &attempt.attempt_id)
            .collect();
        assert_eq!(
            ids.len(),
            attempts,
            "each admitted attempt settles only once"
        );
        let turns: Vec<_> = effects
            .iter()
            .filter_map(|effect| effect.turn.as_ref())
            .collect();
        assert!(turns.iter().all(|turn| turn.turn_id == turns[0].turn_id));
        assert_eq!(
            turns
                .iter()
                .filter(|turn| turn.state != TurnState::Running)
                .count(),
            1
        );
        assert_eq!(
            turns.last().unwrap().state,
            TurnState::Finished(TurnOutcome::Completed)
        );
        assert_ne!(
            self.thread
                .snapshot()
                .continuation
                .and_then(|point| point.reason),
            Some(ContinuationReason::UserStop)
        );
        let executed = self.executed.lock().unwrap();
        assert_eq!(executed.len(), attempts);
        for (_, _, context) in executed.iter() {
            let mut ids = std::collections::BTreeSet::new();
            for record in context
                .records
                .iter()
                .filter(|record| record.source == ContextSource::User)
            {
                assert!(ids.insert(&record.id), "duplicate user input {}", record.id);
            }
        }
        let last = &executed.last().unwrap().2;
        let ids: Vec<_> = last
            .records
            .iter()
            .filter(|record| record.source == ContextSource::User)
            .map(|record| record.id.as_str())
            .collect();
        assert_eq!(ids, expected);
    }
}

#[tokio::test(start_paused = true)]
async fn input_before_first_packet_cancels_sampling_and_replaces_it_in_the_same_turn() {
    let mut fixture = FirstPacketFixture::start(FirstPacketEnding::Cancelled, 8).await;
    fixture.insert("second").await;
    fixture.cancelled().await;
    fixture.gates[0].notify_one();
    fixture.next(1).await;
    fixture.gates[1].notify_one();
    fixture.finish(&["input:first", "input:second"], 2).await;
    let effects = fixture.thread.effects().await.unwrap();
    let terminal = effects
        .iter()
        .filter_map(|effect| effect.attempt.as_ref())
        .find(|attempt| !matches!(attempt.outcome, any_agent::thread::AttemptOutcome::Running))
        .unwrap();
    assert!(matches!(
        terminal.outcome,
        any_agent::thread::AttemptOutcome::Cancelled { .. }
    ));
    fixture.thread.close().await.unwrap();
}

#[tokio::test(start_paused = true)]
async fn successful_result_after_sampling_cancel_dispatches_its_tool_exactly_once() {
    let mut fixture = FirstPacketFixture::start(FirstPacketEnding::SuccessWithTool, 8).await;
    fixture.insert("second").await;
    fixture.cancelled().await;
    fixture.gates[0].notify_one();
    // Program acknowledgement and completion can legitimately reach different step boundaries.
    // Service both without requiring the owner to wait for all background work before advancing.
    let mut updates = fixture.thread.subscribe();
    let mut admitted = 1;
    tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            tokio::select! {
                index = fixture.entered.recv() => {
                    let index = index.expect("the model stays open");
                    assert_eq!(index, admitted);
                    admitted += 1;
                    fixture.gates[index].notify_one();
                }
                snapshot = updates.next() => {
                    let snapshot = snapshot.expect("owner stays open");
                    if snapshot.execution.is_none() && snapshot.inputs.is_empty() {
                        return;
                    }
                }
            }
        }
    })
    .await
    .unwrap();
    fixture
        .finish(&["input:first", "input:second"], admitted)
        .await;
    assert_eq!(fixture.tool_calls.lock().unwrap().len(), 1);
    assert!(
        fixture
            .thread
            .effects()
            .await
            .unwrap()
            .iter()
            .filter_map(|effect| effect.attempt.as_ref())
            .filter(|attempt| !matches!(
                attempt.outcome,
                any_agent::thread::AttemptOutcome::Running
            ))
            .all(|attempt| matches!(
                attempt.outcome,
                any_agent::thread::AttemptOutcome::Committed(_)
            ))
    );
    fixture.thread.close().await.unwrap();
}

#[tokio::test(start_paused = true)]
async fn provider_ignoring_sampling_cancel_is_not_dropped_or_run_concurrently() {
    let mut fixture = FirstPacketFixture::start(FirstPacketEnding::IgnoresCancellation, 8).await;
    fixture.insert("second").await;
    let token = fixture.tokens.lock().unwrap()[0].clone();
    tokio::time::timeout(Duration::from_secs(5), token.cancelled())
        .await
        .unwrap();
    assert_eq!(fixture.executed.lock().unwrap().len(), 1);
    fixture.gates[0].notify_one();
    fixture.next(1).await;
    fixture.gates[1].notify_one();
    fixture.finish(&["input:first", "input:second"], 2).await;
    fixture.thread.close().await.unwrap();
}

#[tokio::test(start_paused = true)]
async fn non_cancel_failure_after_steer_is_not_reclassified_as_a_continuation() {
    let fixture = FirstPacketFixture::start(FirstPacketEnding::Failure, 8).await;
    fixture.insert("second").await;
    fixture.cancelled().await;
    fixture.gates[0].notify_one();
    wait_for(&fixture.thread, |snapshot| snapshot.execution.is_none()).await;
    assert_eq!(fixture.executed.lock().unwrap().len(), 1);
    assert_eq!(fixture.maximum.load(Ordering::SeqCst), 1);
    assert!(
        fixture
            .thread
            .snapshot()
            .inputs
            .iter()
            .any(|record| record.input.id == "second" && record.state == InputState::Pending)
    );
    let effects = fixture.thread.effects().await.unwrap();
    let terminals: Vec<_> = effects
        .iter()
        .filter_map(|effect| effect.attempt.as_ref())
        .filter(|attempt| !matches!(attempt.outcome, any_agent::thread::AttemptOutcome::Running))
        .collect();
    assert_eq!(terminals.len(), 1);
    assert!(
        matches!(&terminals[0].outcome, any_agent::thread::AttemptOutcome::Failed(error)
        if error.kind == ModelFailureKind::Unavailable)
    );
    assert_eq!(
        fixture
            .thread
            .snapshot()
            .continuation
            .and_then(|point| point.reason),
        Some(ContinuationReason::ExecutionFailed)
    );
    fixture.thread.close().await.unwrap();
}

#[tokio::test(start_paused = true)]
async fn real_stop_wins_while_sampling_cancellation_is_settling() {
    let fixture = FirstPacketFixture::start(FirstPacketEnding::Cancelled, 8).await;
    fixture.insert("second").await;
    fixture.cancelled().await;
    let execution_id = fixture
        .thread
        .snapshot()
        .execution
        .expect("the first request owns an active execution")
        .id;
    assert!(
        fixture
            .thread
            .interrupt_execution(execution_id)
            .await
            .unwrap()
    );
    fixture.gates[0].notify_one();
    wait_for(&fixture.thread, |snapshot| snapshot.execution.is_none()).await;
    assert_eq!(fixture.executed.lock().unwrap().len(), 1);
    assert_eq!(fixture.maximum.load(Ordering::SeqCst), 1);
    assert_eq!(
        fixture
            .thread
            .snapshot()
            .continuation
            .and_then(|point| point.reason),
        Some(ContinuationReason::UserStop)
    );
    assert!(
        fixture
            .thread
            .snapshot()
            .inputs
            .iter()
            .any(|record| record.input.id == "second" && record.state == InputState::Pending)
    );
    let effects = fixture.thread.effects().await.unwrap();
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
            .filter(|turn| turn.state != TurnState::Running)
            .count(),
        1
    );
    fixture.thread.close().await.unwrap();
}

#[tokio::test(start_paused = true)]
async fn an_insert_withdrawn_before_preemption_does_not_cancel_the_original_request() {
    let fixture = FirstPacketFixture::start(FirstPacketEnding::IgnoresCancellation, 8).await;
    // Both futures synchronously enqueue before this current-thread runtime yields to the owner.
    // The first command may be the Wait item, but the next prefix includes its withdrawal before
    // the owner reaches maybe_preempt_sampling.
    let (accepted, discarded) = futures::join!(
        fixture
            .thread
            .submit_input(msg("withdrawn", "not needed"), None),
        fixture.thread.discard_input("withdrawn".into()),
    );
    assert_eq!(accepted.unwrap().state, InputState::Pending);
    assert_eq!(discarded.unwrap().state, InputState::Discarded);
    fixture
        .thread
        .capture_current(Default::default())
        .await
        .unwrap();
    assert!(!fixture.tokens.lock().unwrap()[0].is_cancelled());
    assert_eq!(fixture.executed.lock().unwrap().len(), 1);
    fixture.gates[0].notify_one();
    fixture.finish(&["input:first"], 1).await;
    fixture.thread.close().await.unwrap();
}

#[tokio::test(start_paused = true)]
async fn repeated_inserts_and_withdrawal_do_not_cancel_the_protected_replacement() {
    let mut fixture = FirstPacketFixture::start(FirstPacketEnding::Cancelled, 8).await;
    fixture.insert("withdrawn").await;
    fixture.cancelled().await;
    fixture
        .thread
        .discard_input("withdrawn".into())
        .await
        .unwrap();
    fixture.insert("second").await;
    fixture.gates[0].notify_one();
    fixture.next(1).await;
    fixture.insert("third").await;
    fixture.insert("fourth").await;
    // Capture is an owner round trip, not a guessed scheduling delay.
    fixture
        .thread
        .capture_current(Default::default())
        .await
        .unwrap();
    assert!(!fixture.tokens.lock().unwrap()[1].is_cancelled());
    assert_eq!(fixture.executed.lock().unwrap().len(), 2);
    fixture.gates[1].notify_one();
    fixture.next(2).await;
    fixture.gates[2].notify_one();
    fixture
        .finish(
            &["input:first", "input:second", "input:third", "input:fourth"],
            3,
        )
        .await;
    assert!(
        fixture
            .executed
            .lock()
            .unwrap()
            .iter()
            .all(|(_, _, context)| context
                .records
                .iter()
                .all(|record| record.id != "input:withdrawn"))
    );
    fixture.thread.close().await.unwrap();
}

#[tokio::test(start_paused = true)]
async fn the_last_budgeted_request_is_not_cancelled_by_an_insert() {
    let fixture = FirstPacketFixture::start(FirstPacketEnding::IgnoresCancellation, 1).await;
    fixture.insert("second").await;
    fixture
        .thread
        .capture_current(Default::default())
        .await
        .unwrap();
    assert!(!fixture.tokens.lock().unwrap()[0].is_cancelled());
    fixture.gates[0].notify_one();
    wait_for(&fixture.thread, |snapshot| snapshot.execution.is_none()).await;
    assert_eq!(fixture.executed.lock().unwrap().len(), 1);
    assert_eq!(fixture.maximum.load(Ordering::SeqCst), 1);
    let snapshot = fixture.thread.snapshot();
    assert!(
        snapshot
            .inputs
            .iter()
            .any(|record| record.input.id == "second" && record.state == InputState::Pending)
    );
    assert_eq!(
        snapshot.continuation.and_then(|point| point.reason),
        Some(ContinuationReason::StepLimit)
    );
    fixture.thread.close().await.unwrap();
}

#[tokio::test(start_paused = true)]
async fn accepted_user_input_wins_over_return_control_now_without_a_second_turn() {
    let mut fixture = FirstPacketFixture::start(FirstPacketEnding::ReturnControl, 8).await;
    fixture.insert("second").await;
    fixture
        .thread
        .capture_current(Default::default())
        .await
        .unwrap();
    assert!(!fixture.tokens.lock().unwrap()[0].is_cancelled());
    fixture.gates[0].notify_one();
    fixture.next(1).await;
    fixture.gates[1].notify_one();
    fixture.finish(&["input:first", "input:second"], 2).await;
    let effects = fixture.thread.effects().await.unwrap();
    assert_eq!(
        effects
            .iter()
            .flat_map(|effect| effect.deliveries.iter())
            .filter(|delivery| delivery.call_id == "return-control")
            .count(),
        1
    );
    fixture.thread.close().await.unwrap();
}

#[tokio::test(start_paused = true)]
async fn passive_mailbox_does_not_override_return_control_now() {
    let fixture = FirstPacketFixture::start(FirstPacketEnding::ReturnControl, 8).await;
    let sequence = fixture
        .thread
        .send_message(any_agent::thread::inbox::ThreadMessage {
            id: "passive-at-end".into(),
            source_id: "child".into(),
            kind: any_agent::context::AgentMessageKind::Report,
            payload: OpaquePayload::text("store only"),
            context: vec![text("passive-at-end")],
        })
        .await
        .unwrap();
    fixture.gates[0].notify_one();
    fixture.finish(&["input:first"], 1).await;
    assert_eq!(fixture.thread.snapshot().consumed_messages, 0);
    assert!(
        fixture
            .thread
            .snapshot()
            .inbox
            .iter()
            .any(|record| record.sequence == sequence)
    );
    fixture.thread.close().await.unwrap();
}

#[tokio::test]
async fn legacy_current_json_with_delivery_field_deserializes_cleanly() {
    let mut legacy_json = serde_json::to_value(ThreadCurrent::new(
        "legacy-thread".into(),
        RuntimeEpoch::new(),
    ))
    .unwrap();
    legacy_json["state"]["inputs"] = serde_json::json!([
        {
            "delivery": { "kind": "nextTurn" },
            "input": {
                "id": "legacy-m1",
                "purpose": "message",
                "payload": { "format": "text/plain", "version": 1, "content": "hi" },
                "context": [{ "kind": "text", "text": "hi" }]
            },
            "ordinal": 1,
            "revision": 1,
            "state": { "kind": "pending" }
        }
    ]);
    legacy_json["state"]["terminalInputs"] = serde_json::json!([
        {
            "digest": "sha256:00",
            "delivery": { "kind": "currentTurn", "value": { "turnId": "t0" } },
            "id": "legacy-m0",
            "ordinal": 0,
            "purpose": "message",
            "revision": 2,
            "state": { "kind": "consumed", "turnId": "t0", "attemptId": "a0" }
        }
    ]);
    legacy_json["state"]["inputOrdinal"] = serde_json::json!(1);
    let parsed: ThreadCurrent = serde_json::from_value(legacy_json)
        .expect("legacy current.json must ignore removed delivery field");
    assert_eq!(parsed.state.inputs.len(), 1);
    assert_eq!(parsed.state.terminal_inputs.len(), 1);
    let thread = crate::support::restore_current(parsed, None).await.unwrap();
    assert_eq!(thread.snapshot().inputs.len(), 1);
    thread.close().await.unwrap();
}

// ---------------------------------------------------------------------------
// Ignored performance reports
//
// These reports measure real wall-clock behaviour instead of logical ordering. They never run
// in the ordinary test binary: `-- --ignored --nocapture --test-threads=1` prints their table
// rows, and each report prints the parameters it really used before its first row.
// ---------------------------------------------------------------------------

/// Reads the single scenario filter shared by every report in this file.
///
/// `ANYWORK_REPORT_SCENARIO` holds a comma separated list of scenario names; an unset, empty or
/// `all` value runs every scenario. Each scenario therefore also runs alone in its own process,
/// which is what the memory and pressure comparisons need.
fn scenario_filter() -> Option<Vec<String>> {
    let raw = std::env::var("ANYWORK_REPORT_SCENARIO").ok()?;
    let raw = raw.trim();
    if raw.is_empty() || raw.eq_ignore_ascii_case("all") {
        return None;
    }
    Some(
        raw.split(',')
            .map(str::trim)
            .filter(|name| !name.is_empty())
            .map(str::to_owned)
            .collect(),
    )
}

/// Whether the named scenario belongs to the active filter.
fn scenario_enabled(name: &str) -> bool {
    match scenario_filter() {
        None => true,
        Some(names) => names.iter().any(|candidate| candidate == name),
    }
}

fn env_usize(name: &str, default: usize) -> usize {
    std::env::var(name)
        .ok()
        .and_then(|value| value.trim().parse::<usize>().ok())
        .unwrap_or(default)
}

fn env_u64(name: &str, default: u64) -> u64 {
    std::env::var(name)
        .ok()
        .and_then(|value| value.trim().parse::<u64>().ok())
        .unwrap_or(default)
}

/// Exact buckets below this many nanoseconds; above it every octave keeps 256 sub-buckets.
const HIST_EXACT_NS: u64 = 256;
const HIST_SUB_BITS: u32 = 8;
/// 2^40 ns is about 18 minutes, far beyond any single latency this file measures.
const HIST_MAX_EXP: u32 = 40;
const HIST_BUCKETS: usize =
    HIST_EXACT_NS as usize + (HIST_MAX_EXP as usize - HIST_SUB_BITS as usize + 1) * 256;

/// Fixed-size latency accumulator.
///
/// The reports must never grow with the number of samples or keep message bodies alive, so a
/// report records into a constant bucket array instead of a sample vector. The array is
/// allocated once per histogram, and every percentile is read back from it in nanoseconds; a
/// bucket is at most 1/256 of its octave wide, so a reported percentile is an upper bound within
/// 0.4% of the true sample.
#[derive(Clone, Debug)]
struct LatencyHistogram {
    buckets: Box<[u64]>,
    count: u64,
    max_ns: u64,
    sum_ns: u128,
}

impl Default for LatencyHistogram {
    fn default() -> Self {
        Self::new()
    }
}

impl LatencyHistogram {
    fn new() -> Self {
        Self {
            buckets: vec![0_u64; HIST_BUCKETS].into_boxed_slice(),
            count: 0,
            max_ns: 0,
            sum_ns: 0,
        }
    }

    fn bucket_of(nanos: u64) -> usize {
        if nanos < HIST_EXACT_NS {
            return nanos as usize;
        }
        let exponent = (63 - nanos.leading_zeros()).min(HIST_MAX_EXP);
        let shift = exponent - HIST_SUB_BITS;
        let sub = ((nanos >> shift) & 0xFF) as usize;
        let index =
            HIST_EXACT_NS as usize + (exponent as usize - HIST_SUB_BITS as usize) * 256 + sub;
        index.min(HIST_BUCKETS - 1)
    }

    /// Upper bound in nanoseconds of one bucket.
    fn bucket_upper_ns(index: usize) -> u64 {
        if index < HIST_EXACT_NS as usize {
            return index as u64;
        }
        let offset = index - HIST_EXACT_NS as usize;
        let exponent = (offset / 256) as u32 + HIST_SUB_BITS;
        let sub = (offset % 256) as u64;
        let shift = exponent - HIST_SUB_BITS;
        let lower = (1_u64 << exponent) + (sub << shift);
        lower + (1_u64 << shift) - 1
    }

    fn record(&mut self, duration: Duration) {
        let nanos = u64::try_from(duration.as_nanos()).unwrap_or(u64::MAX);
        let index = Self::bucket_of(nanos);
        self.buckets[index] += 1;
        self.count += 1;
        self.max_ns = self.max_ns.max(nanos);
        self.sum_ns += u128::from(nanos);
    }

    fn percentile_ns(&self, percent: f64) -> Option<u64> {
        if self.count == 0 {
            return None;
        }
        let rank = ((self.count as f64) * percent).ceil().max(1.0) as u64;
        let mut seen = 0_u64;
        for (index, bucket) in self.buckets.iter().enumerate() {
            if *bucket == 0 {
                continue;
            }
            seen += *bucket;
            if seen >= rank {
                return Some(Self::bucket_upper_ns(index).min(self.max_ns));
            }
        }
        Some(self.max_ns)
    }

    fn mean_ns(&self) -> u64 {
        if self.count == 0 {
            return 0;
        }
        u64::try_from(self.sum_ns / u128::from(self.count)).unwrap_or(u64::MAX)
    }

    /// Adds every bucket and counter of another fixed-size histogram into this one.
    fn absorb(&mut self, other: &Self) {
        for (slot, count) in self.buckets.iter_mut().zip(other.buckets.iter()) {
            *slot += *count;
        }
        self.count += other.count;
        self.max_ns = self.max_ns.max(other.max_ns);
        self.sum_ns += other.sum_ns;
    }
}

/// Prints one `group=... metric=...` row in nanoseconds, microseconds and milliseconds.
///
/// The nanosecond columns are the raw values; the millisecond columns exist only so a reader can
/// compare against the issue thresholds, and a sub-microsecond sample never prints as `0`.
fn histogram_row(group: &str, metric: &str, histogram: &LatencyHistogram, extra: &str) {
    let count = histogram.count;
    if count == 0 {
        println!(
            "group={group} metric={metric} count=0 p50_ns=N/A p95_ns=N/A p99_ns=N/A max_ns=N/A p95_us=N/A p95_ms=N/A{extra}"
        );
        return;
    }
    let p50_ns = histogram.percentile_ns(0.50).unwrap_or_default();
    let p95_ns = histogram.percentile_ns(0.95).unwrap_or_default();
    let p99_ns = histogram.percentile_ns(0.99).unwrap_or_default();
    let max_ns = histogram.max_ns;
    let mean_ns = histogram.mean_ns();
    let p50_us = p50_ns as f64 / 1000.0;
    let p95_us = p95_ns as f64 / 1000.0;
    let p99_us = p99_ns as f64 / 1000.0;
    let max_us = max_ns as f64 / 1000.0;
    let p95_ms = p95_ns as f64 / 1_000_000.0;
    let p99_ms = p99_ns as f64 / 1_000_000.0;
    let max_ms = max_ns as f64 / 1_000_000.0;
    println!(
        "group={group} metric={metric} count={count} p50_ns={p50_ns} p95_ns={p95_ns} p99_ns={p99_ns} max_ns={max_ns} mean_ns={mean_ns} p50_us={p50_us:.3} p95_us={p95_us:.3} p99_us={p99_us:.3} max_us={max_us:.3} p95_ms={p95_ms:.4} p99_ms={p99_ms:.4} max_ms={max_ms:.4}{extra}"
    );
}

/// One accepted or rejected acceptance threshold, kept so a report prints every row first and
/// fails afterwards with the complete list instead of hiding segmented data behind the first
/// violated limit.
#[derive(Debug, Clone)]
struct ThresholdCheck {
    label: String,
    limit_ns: u64,
    observed_ns: Option<u64>,
    required: bool,
    passed: bool,
}

#[derive(Debug, Default)]
struct ThresholdLedger {
    checks: Vec<ThresholdCheck>,
}

impl ThresholdLedger {
    /// Records one percentile against one limit. A required metric without any sample fails:
    /// only metrics whose event does not exist in the scenario may print `N/A`.
    fn check(&mut self, label: &str, limit: Duration, observed_ns: Option<u64>, required: bool) {
        let limit_ns = u64::try_from(limit.as_nanos()).unwrap_or(u64::MAX);
        let passed = match observed_ns {
            Some(observed) => observed <= limit_ns,
            None => !required,
        };
        let observed = match observed_ns {
            Some(value) => value.to_string(),
            None => "N/A".to_owned(),
        };
        let status = if observed_ns.is_none() && !required {
            "NA"
        } else if passed {
            "PASS"
        } else {
            "FAIL"
        };
        println!("check={label} limit_ns={limit_ns} observed_ns={observed} status={status}");
        self.checks.push(ThresholdCheck {
            label: label.to_owned(),
            limit_ns,
            observed_ns,
            required,
            passed,
        });
    }

    /// Fails the report when any threshold was missed or a required metric had no sample.
    fn finish(&self, report: &str) {
        let failures: Vec<&ThresholdCheck> =
            self.checks.iter().filter(|check| !check.passed).collect();
        let total = self.checks.len();
        let failed = failures.len();
        let status = if failures.is_empty() { "PASS" } else { "FAIL" };
        println!("report={report} thresholds total={total} failed={failed} status={status}");
        for failure in &failures {
            let observed = failure
                .observed_ns
                .map_or_else(|| "N/A".to_owned(), |value| value.to_string());
            let label = &failure.label;
            let limit_ns = failure.limit_ns;
            let required = failure.required;
            println!(
                "report={report} threshold_failure label={label} limit_ns={limit_ns} observed_ns={observed} required={required}"
            );
        }
        assert!(
            failures.is_empty(),
            "{report} missed {failed} acceptance threshold(s); see the threshold_failure rows"
        );
    }
}

/// Nearest-rank summary of one latency sample set.
#[derive(Debug, Clone, Copy)]
pub(crate) struct LatencySummary {
    pub(crate) count: usize,
    pub(crate) p50_ms: f64,
    pub(crate) p95_ms: f64,
    pub(crate) p99_ms: f64,
    pub(crate) max_ms: f64,
}

/// Sorts the samples in place and returns their nearest-rank percentiles.
pub(crate) fn summarize(samples: &mut [Duration]) -> LatencySummary {
    if samples.is_empty() {
        return LatencySummary {
            count: 0,
            p50_ms: f64::NAN,
            p95_ms: f64::NAN,
            p99_ms: f64::NAN,
            max_ms: f64::NAN,
        };
    }
    samples.sort_unstable();
    let last = samples.len() - 1;
    let pick = |percent: f64| {
        let rank = (last as f64 * percent).round() as usize;
        samples[rank.min(last)].as_secs_f64() * 1000.0
    };
    LatencySummary {
        count: samples.len(),
        p50_ms: pick(0.50),
        p95_ms: pick(0.95),
        p99_ms: pick(0.99),
        max_ms: samples[last].as_secs_f64() * 1000.0,
    }
}

/// Prints one readable `group=... metric=...` table row. An empty set prints `N/A`.
pub(crate) fn report_row(group: &str, metric: &str, samples: &mut [Duration], extra: &str) {
    let summary = summarize(samples);
    if summary.count == 0 {
        println!(
            "group={group} metric={metric} count=0 p50_ms=N/A p95_ms=N/A p99_ms=N/A max_ms=N/A{extra}"
        );
        return;
    }
    let count = summary.count;
    let p50 = summary.p50_ms;
    let p95 = summary.p95_ms;
    let p99 = summary.p99_ms;
    let max = summary.max_ms;
    println!(
        "group={group} metric={metric} count={count} p50_ms={p50:.3} p95_ms={p95:.3} p99_ms={p99:.3} max_ms={max:.3}{extra}"
    );
}

const STEER_WARMUP: usize = 10;
const STEER_REPEATS: usize = 100;
const STEER_OLD_DELAY: Duration = Duration::from_secs(1);
const STEER_LONG_WAIT: Duration = Duration::from_secs(10);
const STEER_BURST_MESSAGES: usize = 20;
const STEER_PROGRESS_UPDATES: u64 = 1000;
/// One source update every millisecond, scheduled against an absolute deadline instead of a
/// relative sleep so the fixture really produces 1000 updates per second.
const STEER_PROGRESS_INTERVAL: Duration = Duration::from_millis(1);
const STEER_SETTLE_TIMEOUT: Duration = Duration::from_secs(30);
/// Extra context blocks the entry supplement attaches before it submits, so the report can list
/// attachment preparation separately from the entry-to-execute latency.
const STEER_ENTRY_ATTACHMENTS: usize = 4;

/// The in-flight states a user message can meet. Each one keeps its own fixture.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum SteerGroup {
    /// Nothing runs when the measured message arrives.
    IdleWait,
    /// The old candidate is still inside `prepare`.
    Preparing,
    /// The old request waits for its first packet.
    FirstPacket,
    /// The Turn is parked on an explicit wait timer, its backoff window.
    Backoff,
    /// The old request already published streamed text.
    StreamingText,
    /// The old request publishes 1000 progress updates per second.
    ProgressUpdates,
    /// Twenty messages arrive back to back.
    ConsecutiveMessages,
    /// An SDK-shaped entry that builds its attachments before it submits.
    EntrySupplement,
}

impl SteerGroup {
    const ALL: [Self; 8] = [
        Self::IdleWait,
        Self::Preparing,
        Self::FirstPacket,
        Self::Backoff,
        Self::StreamingText,
        Self::ProgressUpdates,
        Self::ConsecutiveMessages,
        Self::EntrySupplement,
    ];

    fn name(self) -> &'static str {
        match self {
            Self::IdleWait => "idle_wait",
            Self::Preparing => "arrive_in_prepare",
            Self::FirstPacket => "first_packet_wait",
            Self::Backoff => "backoff_wait",
            Self::StreamingText => "streamed_text",
            Self::ProgressUpdates => "progress_1000_per_second",
            Self::ConsecutiveMessages => "consecutive_20_messages",
            Self::EntrySupplement => "sdk_entry_supplement",
        }
    }

    /// Whether the scenario first owns an in-flight request of its own.
    fn has_old_request(self) -> bool {
        !matches!(self, Self::IdleWait | Self::EntrySupplement)
    }
}

/// The request the fixture owns before the measured message arrives, or any later request.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum SteerRole {
    Old,
    /// Admitted after the message arrived: it publishes its first output immediately.
    Landing,
}

#[derive(Debug, Default)]
struct SteerMarks {
    old_pending: bool,
    /// Whether the first request admitted after the old one already executed.
    landing_seen: bool,
    /// When the old provider observed its request cancellation.
    cancel_observed: Option<Instant>,
    /// When the old request settled on its own.
    old_settled: Option<Instant>,
    /// When the old candidate entered `prepare` and when the report released that barrier.
    prepare_entered: Option<Instant>,
    prepare_released: Option<Instant>,
    /// When a request whose frozen context already carries the target entered `execute`.
    target_execute: Option<Instant>,
    /// When that same request published its first output. It stays unset when the request never
    /// published anything, so a missing T3 is reported as missing instead of being replaced by a
    /// preparation or history timestamp.
    target_output: Option<Instant>,
    /// Context record identities of the newest executed request, for loss and duplicate checks.
    /// Only the newest request is kept, so the probe never grows with the number of rounds.
    last_context_ids: Vec<String>,
    /// Progress group accounting: published updates, ticks that missed their absolute deadline,
    /// the newest published version and the wall time the source really needed.
    progress_published: u64,
    progress_missed_ticks: u64,
    progress_last_version: u64,
    progress_elapsed: Option<Duration>,
}

#[derive(Debug)]
struct SteerProbe {
    marks: Mutex<SteerMarks>,
    target: Mutex<String>,
    prepared: AtomicUsize,
    executed: AtomicUsize,
    cancels: AtomicUsize,
    active: AtomicUsize,
    maximum: AtomicUsize,
    landing_cancelled: AtomicUsize,
    content_ready: Notify,
    prepare_entered: Notify,
    /// Released by the report so the prepare group measures from the barrier and not from the
    /// fixture's own natural duration.
    prepare_release: Arc<tokio::sync::Semaphore>,
}

impl SteerProbe {
    fn new() -> Arc<Self> {
        Arc::new(Self {
            marks: Mutex::new(SteerMarks::default()),
            target: Mutex::new(String::new()),
            prepared: AtomicUsize::new(0),
            executed: AtomicUsize::new(0),
            cancels: AtomicUsize::new(0),
            active: AtomicUsize::new(0),
            maximum: AtomicUsize::new(0),
            landing_cancelled: AtomicUsize::new(0),
            content_ready: Notify::new(),
            prepare_entered: Notify::new(),
            prepare_release: Arc::new(tokio::sync::Semaphore::new(0)),
        })
    }

    /// Starts one iteration: the next request claim belongs to the old request.
    fn reset(&self, target: &str, old_pending: bool) {
        *self.marks.lock().unwrap() = SteerMarks {
            old_pending,
            ..SteerMarks::default()
        };
        *self.target.lock().unwrap() = target.to_owned();
    }

    fn claim(&self) -> SteerRole {
        let mut marks = self.marks.lock().unwrap();
        if marks.old_pending {
            marks.old_pending = false;
            SteerRole::Old
        } else {
            SteerRole::Landing
        }
    }

    /// The target is recognized by content only: prepare, old stream deltas and UI echoes of a
    /// pending input never carry the frozen record identity.
    fn is_target(&self, context: &ContextSnapshot) -> bool {
        let record_id = format!("input:{}", *self.target.lock().unwrap());
        context.records.iter().any(|record| record.id == record_id)
    }
}

/// Counts concurrent provider calls so the report can assert a single owner serializes them.
struct SteerActive(Arc<SteerProbe>);

impl Drop for SteerActive {
    fn drop(&mut self) {
        self.0.active.fetch_sub(1, Ordering::SeqCst);
    }
}

struct SteerProvider {
    group: SteerGroup,
    probe: Arc<SteerProbe>,
    old_delay: Duration,
}

impl ModelSession for SteerProvider {
    async fn prepare(&mut self, request: ModelRequest) -> Result<PreparedModelCall, ModelError> {
        let probe = Arc::clone(&self.probe);
        let group = self.group;
        let old_delay = self.old_delay;
        probe.prepared.fetch_add(1, Ordering::SeqCst);
        let role = probe.claim();
        if role == SteerRole::Old && group == SteerGroup::Preparing {
            // The old candidate stays inside prepare until the report releases the barrier. The
            // owner can only refresh it after this future returns, so the message waits for the
            // freeze; timing from the release keeps the fixture's own duration out of the
            // scheduling latency.
            probe.marks.lock().unwrap().prepare_entered = Some(Instant::now());
            probe.prepare_entered.notify_one();
            let _permit = probe
                .prepare_release
                .acquire()
                .await
                .expect("the prepare barrier stays open");
            probe.marks.lock().unwrap().prepare_released = Some(Instant::now());
        }
        Ok(PreparedModelCall::new(async move {
            let active = probe.active.fetch_add(1, Ordering::SeqCst) + 1;
            probe.maximum.fetch_max(active, Ordering::SeqCst);
            let _active = SteerActive(Arc::clone(&probe));
            probe.executed.fetch_add(1, Ordering::SeqCst);
            let is_target = probe.is_target(&request.context);
            probe.marks.lock().unwrap().last_context_ids = request
                .context
                .records
                .iter()
                .map(|record| record.id.clone())
                .collect();
            match role {
                SteerRole::Landing => {
                    // Only the replacement of the withdrawn request is protected from a second
                    // steering cancellation. Later steps keep the ordinary steering rules, so
                    // only the first landing request is checked here.
                    let first_landing = {
                        let mut marks = probe.marks.lock().unwrap();
                        let first = !marks.landing_seen;
                        marks.landing_seen = true;
                        first
                    };
                    if first_landing && request.cancellation.is_cancelled() {
                        probe.landing_cancelled.fetch_add(1, Ordering::SeqCst);
                    }
                    // Only the first execute whose frozen context really carries the target marks
                    // T2. A later request that merely replays the same history must not overwrite
                    // it, and the first output of that same execute marks T3.
                    let first_target_execute =
                        is_target && probe.marks.lock().unwrap().target_execute.is_none();
                    if first_target_execute {
                        probe.marks.lock().unwrap().target_execute = Some(Instant::now());
                    }
                    publish_steer_output(&request, 1);
                    if first_target_execute {
                        probe.marks.lock().unwrap().target_output = Some(Instant::now());
                    }
                    Ok(response(&request, Vec::new()))
                }
                SteerRole::Old => old_steer_request(group, old_delay, &probe, &request).await,
            }
        }))
    }

    async fn close(&mut self) -> Result<(), ModelError> {
        Ok(())
    }
}

async fn old_steer_request(
    group: SteerGroup,
    old_delay: Duration,
    probe: &Arc<SteerProbe>,
    request: &ModelRequest,
) -> Result<ModelStepOutput, ModelError> {
    match group {
        SteerGroup::Backoff => Ok(response(
            request,
            vec![any_agent::model::ModelToolCall {
                // The thread context keeps every earlier wait receipt, so a fixed call id would
                // collide with the one from the previous iteration and be rejected as a duplicate.
                call_id: format!("steer-backoff-wait-{}", request.context.records.len()),
                tool_id: "wait".into(),
                arguments: OpaquePayload::new("application/json", 1, r#"{"delayMs":1000}"#)
                    .expect("valid wait control payload"),
                presentation_contract: None,
                rejection: None,
            }],
        )),
        SteerGroup::StreamingText => {
            publish_steer_output(request, 1);
            probe.content_ready.notify_one();
            tokio::time::sleep(old_delay).await;
            probe.marks.lock().unwrap().old_settled = Some(Instant::now());
            Ok(response(request, Vec::new()))
        }
        SteerGroup::ProgressUpdates => {
            // Absolute deadlines against a monotonic clock: a relative sleep after each publish
            // drifts with the publish cost and never reaches 1000 updates per second.
            let started = Instant::now();
            let interval_ns = u64::try_from(STEER_PROGRESS_INTERVAL.as_nanos())
                .expect("the progress interval fits a u64");
            let mut missed = 0_u64;
            for version in 1..=STEER_PROGRESS_UPDATES {
                let deadline = started + Duration::from_nanos(version * interval_ns);
                if Instant::now() < deadline {
                    tokio::time::sleep_until(tokio::time::Instant::from_std(deadline)).await;
                } else {
                    missed += 1;
                }
                publish_steer_output(request, version);
                if version == 1 {
                    probe.content_ready.notify_one();
                }
            }
            {
                let mut marks = probe.marks.lock().unwrap();
                marks.old_settled = Some(Instant::now());
                marks.progress_published = STEER_PROGRESS_UPDATES;
                marks.progress_missed_ticks = missed;
                marks.progress_last_version = STEER_PROGRESS_UPDATES;
                marks.progress_elapsed = Some(started.elapsed());
            }
            Ok(response(request, Vec::new()))
        }
        // The remaining scenarios model a provider that honors its request token, so the owner
        // can withdraw the candidate before its first output.
        _ => tokio::select! {
            () = request.cancellation.cancelled() => {
                probe.cancels.fetch_add(1, Ordering::SeqCst);
                probe.marks.lock().unwrap().cancel_observed = Some(Instant::now());
                Err(ModelError {
                    context_recovery: None,
                    kind: ModelFailureKind::Cancelled,
                    details: None,
                    usage: Default::default(),
                    source: None,
                })
            }
            () = tokio::time::sleep(old_delay) => {
                probe.marks.lock().unwrap().old_settled = Some(Instant::now());
                Ok(response(request, Vec::new()))
            }
        },
    }
}

fn publish_steer_output(request: &ModelRequest, version: u64) {
    if let Some(stream) = &request.stream {
        stream.publish(ModelProgress::new(
            version,
            vec![provider_output_text("steer-item", "streaming")],
        ));
    }
}

fn steer_driver(group: SteerGroup) -> InputDriverOptions {
    if group == SteerGroup::ConsecutiveMessages {
        InputDriverOptions {
            max_model_steps: ModelStepLimit::Unlimited,
        }
    } else {
        driver()
    }
}

async fn wait_counter(counter: &AtomicUsize, target: usize, timeout: Duration, what: &str) {
    let deadline = Instant::now() + timeout;
    while counter.load(Ordering::SeqCst) < target {
        assert!(Instant::now() < deadline, "timed out waiting for {what}");
        tokio::time::sleep(Duration::from_millis(1)).await;
    }
}

async fn wait_execution_phase(host: &AgentHost, phase: ExecutionPhase, timeout: Duration) {
    let reached = |snapshot: &any_agent::thread::ThreadSnapshot| {
        snapshot
            .execution
            .as_ref()
            .is_some_and(|execution| execution.phase == phase)
    };
    let mut updates = host.subscribe();
    if reached(&host.snapshot()) {
        return;
    }
    tokio::time::timeout(timeout, async {
        while let Some(snapshot) = updates.next().await {
            if reached(&snapshot) {
                return;
            }
        }
        panic!("the owner closed before the execution reached {phase:?}");
    })
    .await
    .expect("timed out waiting for the execution phase");
}

async fn settle_report_thread(host: &AgentHost, timeout: Duration) {
    let mut updates = host.subscribe();
    if host.snapshot().execution.is_none() && host.snapshot().inputs.is_empty() {
        return;
    }
    tokio::time::timeout(timeout, async {
        while let Some(snapshot) = updates.next().await {
            if snapshot.execution.is_none() && snapshot.inputs.is_empty() {
                return;
            }
        }
        panic!("the owner closed before its work settled");
    })
    .await
    .expect("timed out waiting for the owner to settle");
}

#[derive(Debug, Default)]
struct SteerSamples {
    accept: LatencyHistogram,
    cancel: LatencyHistogram,
    execute: LatencyHistogram,
    output: LatencyHistogram,
    old_to_execute: LatencyHistogram,
    prepare_release_to_execute: LatencyHistogram,
    entry_to_execute: LatencyHistogram,
    input_build: LatencyHistogram,
    burst_total: LatencyHistogram,
    iterations: usize,
    prepared: usize,
    requests: usize,
    cancels: usize,
    duplicate: usize,
    lost: usize,
    max_concurrency: usize,
    landing_cancelled: usize,
    progress_rate_per_second: f64,
    progress_missed_ticks: u64,
    progress_last_version: u64,
}

impl SteerSamples {
    fn absorb(&mut self, outcome: SteerOutcome) {
        if let Some(value) = outcome.accept {
            self.accept.record(value);
        }
        if let Some(value) = outcome.cancel {
            self.cancel.record(value);
        }
        if let Some(value) = outcome.execute {
            self.execute.record(value);
        }
        if let Some(value) = outcome.output {
            self.output.record(value);
        }
        if let Some(value) = outcome.old_to_execute {
            self.old_to_execute.record(value);
        }
        if let Some(value) = outcome.prepare_release_to_execute {
            self.prepare_release_to_execute.record(value);
        }
        if let Some(value) = outcome.entry_to_execute {
            self.entry_to_execute.record(value);
        }
        if let Some(value) = outcome.input_build {
            self.input_build.record(value);
        }
        if let Some(value) = outcome.burst_total {
            self.burst_total.record(value);
        }
        self.iterations += 1;
        self.prepared += outcome.prepared;
        self.requests += outcome.executed;
        self.cancels += outcome.cancels;
        self.duplicate += outcome.duplicate;
        self.lost += outcome.lost;
        self.max_concurrency = self.max_concurrency.max(outcome.max_concurrency);
        self.landing_cancelled += outcome.landing_cancelled;
        if let Some(rate) = outcome.progress_rate_per_second {
            self.progress_rate_per_second = rate;
        }
        self.progress_missed_ticks += outcome.progress_missed_ticks;
        self.progress_last_version = self
            .progress_last_version
            .max(outcome.progress_last_version);
    }
}

/// One measured round.
///
/// Every round owns a fresh Thread and a fresh probe, so each round starts from the same history
/// size, the thread creation and close stay outside every timed region, and nothing in the probe
/// accumulates across rounds.
#[derive(Debug, Default)]
struct SteerOutcome {
    accept: Option<Duration>,
    cancel: Option<Duration>,
    execute: Option<Duration>,
    output: Option<Duration>,
    old_to_execute: Option<Duration>,
    prepare_release_to_execute: Option<Duration>,
    entry_to_execute: Option<Duration>,
    input_build: Option<Duration>,
    burst_total: Option<Duration>,
    prepared: usize,
    executed: usize,
    cancels: usize,
    duplicate: usize,
    lost: usize,
    max_concurrency: usize,
    landing_cancelled: usize,
    progress_rate_per_second: Option<f64>,
    progress_missed_ticks: u64,
    progress_last_version: u64,
}

/// Builds the measured input. The entry supplement attaches extra context blocks so the report can
/// list attachment preparation separately from the entry-to-execute latency.
fn steer_target_input(group: SteerGroup, target: &str, iteration: usize) -> ThreadInput {
    let mut input = msg(target, &format!("target {iteration}"));
    if group == SteerGroup::EntrySupplement {
        for attachment in 0..STEER_ENTRY_ATTACHMENTS {
            input
                .context
                .push(text(&format!("attachment-{attachment}")));
        }
    }
    input
}

async fn steer_iteration(group: SteerGroup, iteration: usize, old_delay: Duration) -> SteerOutcome {
    let probe = SteerProbe::new();
    let host = support::start(
        format!("steer-{}-{iteration}", group.name()),
        DynModelSession::new(SteerProvider {
            group,
            probe: Arc::clone(&probe),
            old_delay,
        }),
    )
    .await
    .expect("the report thread starts");
    let target = format!("target-{iteration}");
    let base = format!("base-{iteration}");
    probe.reset(&target, group.has_old_request());
    let mut prepare_release_at: Option<Instant> = None;

    match group {
        SteerGroup::IdleWait | SteerGroup::ConsecutiveMessages | SteerGroup::EntrySupplement => {}
        SteerGroup::Backoff => {
            host.submit_input(msg(&base, "base"), Some(steer_driver(group)))
                .await
                .expect("base input accepted");
            wait_execution_phase(&host, ExecutionPhase::Waiting, Duration::from_secs(5)).await;
        }
        SteerGroup::Preparing => {
            host.submit_input(msg(&base, "base"), Some(steer_driver(group)))
                .await
                .expect("base input accepted");
            tokio::time::timeout(Duration::from_secs(10), probe.prepare_entered.notified())
                .await
                .expect("the old candidate enters prepare");
            // The fixture keeps its natural duration; the report times from the release.
            let entered = probe
                .marks
                .lock()
                .unwrap()
                .prepare_entered
                .expect("the old candidate entered prepare");
            let natural = entered + old_delay;
            if Instant::now() < natural {
                tokio::time::sleep_until(tokio::time::Instant::from_std(natural)).await;
            }
            prepare_release_at = Some(Instant::now());
            probe.prepare_release.add_permits(1);
        }
        SteerGroup::FirstPacket => {
            host.submit_input(msg(&base, "base"), Some(steer_driver(group)))
                .await
                .expect("base input accepted");
            wait_counter(
                &probe.executed,
                1,
                Duration::from_secs(5),
                "the old execute",
            )
            .await;
        }
        SteerGroup::StreamingText | SteerGroup::ProgressUpdates => {
            host.submit_input(msg(&base, "base"), Some(steer_driver(group)))
                .await
                .expect("base input accepted");
            tokio::time::timeout(Duration::from_secs(5), probe.content_ready.notified())
                .await
                .expect("the old request must publish content before the message arrives");
        }
    }

    let entry = Instant::now();
    let (t0, t1, burst_total, build_done) = if group == SteerGroup::ConsecutiveMessages {
        let first = entry;
        let mut target_t0 = first;
        let mut last_receipt = first;
        for index in 0..STEER_BURST_MESSAGES {
            let id = if index + 1 == STEER_BURST_MESSAGES {
                target.clone()
            } else {
                format!("burst-{iteration}-{index}")
            };
            let started = Instant::now();
            let receipt = host
                .submit_input(
                    msg(&id, &format!("burst {index}")),
                    Some(steer_driver(group)),
                )
                .await
                .expect("burst input accepted");
            assert_eq!(receipt.state, InputState::Pending);
            if index + 1 == STEER_BURST_MESSAGES {
                target_t0 = started;
            }
            last_receipt = Instant::now();
        }
        (
            target_t0,
            last_receipt,
            Some(last_receipt.saturating_duration_since(first)),
            first,
        )
    } else {
        let input = steer_target_input(group, &target, iteration);
        let build_done = Instant::now();
        let t0 = Instant::now();
        let receipt = host
            .submit_input(input, Some(steer_driver(group)))
            .await
            .expect("target input accepted");
        assert_eq!(receipt.state, InputState::Pending);
        (t0, Instant::now(), None, build_done)
    };
    settle_report_thread(&host, STEER_SETTLE_TIMEOUT).await;

    let (
        cancel_observed,
        old_settled,
        target_execute,
        target_output,
        last_ids,
        progress_published,
        progress_missed_ticks,
        progress_last_version,
        progress_elapsed,
    ) = {
        let marks = probe.marks.lock().unwrap();
        (
            marks.cancel_observed,
            marks.old_settled,
            marks.target_execute,
            marks.target_output,
            marks.last_context_ids.clone(),
            marks.progress_published,
            marks.progress_missed_ticks,
            marks.progress_last_version,
            marks.progress_elapsed,
        )
    };
    let prepared = probe.prepared.load(Ordering::SeqCst);
    let executed = probe.executed.load(Ordering::SeqCst);
    let cancels = probe.cancels.load(Ordering::SeqCst);
    let max_concurrency = probe.maximum.load(Ordering::SeqCst);
    let landing_cancelled = probe.landing_cancelled.load(Ordering::SeqCst);

    // Loss and duplicate checks: the target identity (all twenty identities of the burst) must
    // appear exactly once in the newest frozen request context.
    let expected: Vec<String> = if group == SteerGroup::ConsecutiveMessages {
        (0..STEER_BURST_MESSAGES)
            .map(|index| {
                if index + 1 == STEER_BURST_MESSAGES {
                    format!("input:{target}")
                } else {
                    format!("input:burst-{iteration}-{index}")
                }
            })
            .collect()
    } else {
        vec![format!("input:{target}")]
    };
    let mut positions = Vec::new();
    let mut lost = 0_usize;
    let mut duplicate = 0_usize;
    for id in &expected {
        let count = last_ids.iter().filter(|record| *record == id).count();
        if count == 0 {
            lost += 1;
        } else if count > 1 {
            duplicate += 1;
        }
        if let Some(position) = last_ids.iter().position(|record| record == id) {
            positions.push(position);
        }
    }
    if group == SteerGroup::ConsecutiveMessages {
        assert_eq!(
            positions.len(),
            expected.len(),
            "every message of the burst must be consumed inside one frozen request"
        );
        assert!(
            positions.windows(2).all(|pair| pair[0] < pair[1]),
            "the burst must enter the context in submission order"
        );
    }

    let outcome = SteerOutcome {
        accept: Some(t1.saturating_duration_since(t0)),
        cancel: cancel_observed.map(|observed| observed.saturating_duration_since(t0)),
        execute: target_execute.map(|execute| execute.saturating_duration_since(t0)),
        output: target_output.map(|output| output.saturating_duration_since(t0)),
        old_to_execute: match (old_settled, target_execute) {
            (Some(old), Some(execute)) if group == SteerGroup::StreamingText => {
                Some(execute.saturating_duration_since(old))
            }
            _ => None,
        },
        prepare_release_to_execute: match (prepare_release_at, target_execute) {
            (Some(released), Some(execute)) => Some(execute.saturating_duration_since(released)),
            _ => None,
        },
        entry_to_execute: target_execute.map(|execute| execute.saturating_duration_since(entry)),
        input_build: Some(build_done.saturating_duration_since(entry)),
        burst_total,
        prepared,
        executed,
        cancels,
        duplicate,
        lost,
        max_concurrency,
        landing_cancelled,
        progress_rate_per_second: progress_elapsed.map(|elapsed| {
            let seconds = elapsed.as_secs_f64().max(f64::EPSILON);
            progress_published as f64 / seconds
        }),
        progress_missed_ticks,
        progress_last_version,
    };
    host.close().await.expect("the report thread closes");
    outcome
}

async fn run_steer_group(
    group: SteerGroup,
    old_delay: Duration,
    label: &str,
    warmup: usize,
    repeats: usize,
    ledger: &mut ThresholdLedger,
) {
    let mut samples = SteerSamples::default();
    for iteration in 0..(warmup + repeats) {
        let outcome = steer_iteration(group, iteration, old_delay).await;
        if iteration >= warmup {
            samples.absorb(outcome);
        }
    }
    histogram_row(label, "T1_minus_T0", &samples.accept, "");
    histogram_row(label, "Tc_minus_T0", &samples.cancel, "");
    histogram_row(label, "T2_minus_T0", &samples.execute, "");
    histogram_row(label, "T3_minus_T0", &samples.output, "");
    if group == SteerGroup::StreamingText {
        histogram_row(label, "old_complete_to_T2", &samples.old_to_execute, "");
    }
    if group == SteerGroup::Preparing {
        histogram_row(
            label,
            "prepare_release_to_T2",
            &samples.prepare_release_to_execute,
            "",
        );
    }
    if group == SteerGroup::ConsecutiveMessages {
        histogram_row(
            label,
            "burst_first_T0_to_last_receipt",
            &samples.burst_total,
            " note=whole_group_of_twenty_not_one_message",
        );
    }
    if group == SteerGroup::EntrySupplement {
        histogram_row(label, "attachment_prepare", &samples.input_build, "");
        histogram_row(label, "entry_to_T2", &samples.entry_to_execute, "");
    }
    if group == SteerGroup::ProgressUpdates {
        let rate = samples.progress_rate_per_second;
        let missed = samples.progress_missed_ticks;
        let last_version = samples.progress_last_version;
        println!(
            "group={label} progress source_updates_per_second={rate:.1} missed_ticks={missed} final_preview_version={last_version} note=absolute_deadline_schedule"
        );
    }

    let iterations = samples.iterations;
    let prepared = samples.prepared;
    let requests = samples.requests;
    let cancels = samples.cancels;
    let duplicate = samples.duplicate;
    let lost = samples.lost;
    let max_concurrency = samples.max_concurrency;
    let landing_cancelled = samples.landing_cancelled;
    let old_delay_ms = old_delay.as_millis();
    println!(
        "group={label} summary iterations={iterations} prepared={prepared} requests={requests} cancels={cancels} duplicate={duplicate} lost={lost} max_concurrency={max_concurrency} landing_cancelled={landing_cancelled} warmup={warmup} repeats={repeats} old_delay_ms={old_delay_ms} history=fresh_thread_per_round"
    );

    // Acceptance thresholds. T1 and T2 exist in every group and may never print N/A; Tc only
    // exists where the scenario really withdraws an old request, so it may.
    let accept_limit = match group {
        SteerGroup::ProgressUpdates | SteerGroup::ConsecutiveMessages => Duration::from_millis(30),
        _ => Duration::from_millis(10),
    };
    ledger.check(
        &format!("{label}/T1_p95"),
        accept_limit,
        samples.accept.percentile_ns(0.95),
        true,
    );
    ledger.check(
        &format!("{label}/T1_p99"),
        Duration::from_millis(100),
        samples.accept.percentile_ns(0.99),
        true,
    );
    // T2/T3 are acceptance thresholds only where the measured message is supposed to preempt an
    // old request that is still waiting, preparing or parked. When the old request already
    // published streamed text or progress, or when twenty messages arrive back to back, the old
    // request finishes on its own schedule; the issue states those groups' own limits instead of a
    // first-packet deadline, so a check there would fail by design.
    let preemption_expected = matches!(
        group,
        SteerGroup::IdleWait
            | SteerGroup::Preparing
            | SteerGroup::FirstPacket
            | SteerGroup::Backoff
            | SteerGroup::EntrySupplement
    );
    if preemption_expected {
        ledger.check(
            &format!("{label}/T2_p95"),
            Duration::from_millis(100),
            samples.execute.percentile_ns(0.95),
            true,
        );
        ledger.check(
            &format!("{label}/T2_p99"),
            Duration::from_millis(250),
            samples.execute.percentile_ns(0.99),
            true,
        );
        ledger.check(
            &format!("{label}/T3_p95"),
            Duration::from_secs(1),
            samples.output.percentile_ns(0.95),
            true,
        );
    } else {
        let p95 = samples
            .execute
            .percentile_ns(0.95)
            .map_or_else(|| "N/A".to_owned(), |value| value.to_string());
        let p99 = samples
            .execute
            .percentile_ns(0.99)
            .map_or_else(|| "N/A".to_owned(), |value| value.to_string());
        println!(
            "group={label} metric=T2_minus_T0 note=observed_only_no_first_packet_threshold old_request_finishes_on_its_own_schedule p95_ns={p95} p99_ns={p99}"
        );
    }
    ledger.check(
        &format!("{label}/Tc_p95"),
        Duration::from_millis(100),
        samples.cancel.percentile_ns(0.95),
        false,
    );
    if group == SteerGroup::Backoff {
        // The insertion must wake the parked turn and reach the next model call.
        ledger.check(
            &format!("{label}/join_next_T2_p95"),
            Duration::from_millis(30),
            samples.execute.percentile_ns(0.95),
            true,
        );
    }
    if group == SteerGroup::Preparing {
        ledger.check(
            &format!("{label}/prepare_release_to_T2_p95"),
            Duration::from_millis(100),
            samples.prepare_release_to_execute.percentile_ns(0.95),
            true,
        );
    }
    if group == SteerGroup::StreamingText {
        ledger.check(
            &format!("{label}/old_complete_to_T2_p95"),
            Duration::from_millis(30),
            samples.old_to_execute.percentile_ns(0.95),
            true,
        );
    }

    assert_eq!(samples.lost, 0, "{label} lost a target context record");
    assert_eq!(samples.duplicate, 0, "{label} consumed a target twice");
    assert_eq!(
        samples.max_concurrency, 1,
        "{label} ran two provider requests at once"
    );
    assert_eq!(
        samples.landing_cancelled, 0,
        "{label} withdrew a replacement request that already owned the admission"
    );
}

#[test]
#[ignore = "real-clock steering latency report; run with -- --ignored --nocapture --test-threads=1"]
fn steer_latency_report() {
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()
        .expect("a two worker runtime");
    runtime.block_on(async {
        let warmup = env_usize("ANYWORK_STEER_WARMUP", STEER_WARMUP);
        let repeats = env_usize("ANYWORK_STEER_REPEATS", STEER_REPEATS);
        let old_delay_ms = STEER_OLD_DELAY.as_millis();
        let long_wait_ms = STEER_LONG_WAIT.as_millis();
        let progress_interval_ms = STEER_PROGRESS_INTERVAL.as_millis();
        let filter = scenario_filter().map_or_else(|| "all".to_owned(), |names| names.join("+"));
        println!(
            "report=steer_latency workers=2 warmup={warmup} repeats={repeats} old_delay_ms={old_delay_ms} long_wait_ms={long_wait_ms} burst_messages={STEER_BURST_MESSAGES} progress_updates={STEER_PROGRESS_UPDATES} progress_interval_ms={progress_interval_ms} history=fresh_thread_per_round scenario_filter={filter}"
        );
        let mut ledger = ThresholdLedger::default();
        for group in SteerGroup::ALL {
            if !scenario_enabled(group.name()) {
                let name = group.name();
                println!("group={name} skipped=scenario_filter");
                continue;
            }
            run_steer_group(
                group,
                STEER_OLD_DELAY,
                group.name(),
                warmup,
                repeats,
                &mut ledger,
            )
            .await;
        }
        if scenario_enabled("long_wait_10s") {
            run_steer_group(
                SteerGroup::FirstPacket,
                STEER_LONG_WAIT,
                "long_wait_10s",
                0,
                1,
                &mut ledger,
            )
            .await;
        } else {
            println!("group=long_wait_10s skipped=scenario_filter");
        }
        println!(
            "group=sdk_entry_supplement note=the_studio_submitPrompt_entry_is_measured_in_pl-studio-runtime/tests/runtime_conversation_feed.rs; this_file_covers_the_any-agent_entry_only"
        );
        ledger.finish("steer_latency");
    });
}

const PRESSURE_PAYLOAD_BYTES: usize = 1024;
const PRESSURE_SINGLE_LOOP_UPDATES: usize = 1000;
const PRESSURE_MANY_LOOPS: usize = 100;
/// The 1/100 loop phases consume what they send, so the Inbox stays small and both dimensions
/// keep their full size. The accumulating StoreOnly backlog stays a separate supplement.
const PRESSURE_MANY_LOOP_UPDATES: usize = 1000;
const PRESSURE_STORE_ONLY_LOOPS: usize = 100;
const PRESSURE_STORE_ONLY_UPDATES: usize = 100;
const PRESSURE_AUTHORIZATION_NOTIFICATIONS: usize = 100_000;
/// Reliable 1 KiB reports one burst publishes under unique identities. They are immutable Inbox
/// facts, not live previews.
const PRESSURE_RELIABLE_REPORT_BURST: usize = 1000;
/// Bounded preview updates one real watch source reports under one fixed part identity.
const PRESSURE_WATCH_PREVIEW_UPDATES: usize = 1000;
const PRESSURE_CALLERS: usize = 16;
const PRESSURE_PER_CALLER: usize = 16;
const PRESSURE_COMMAND_BURST: usize = 10_000;
/// Messages inside the mixed command burst. The remaining commands are stale interrupts, so the
/// burst measures the command queue instead of turning into an Inbox copy benchmark.
const PRESSURE_COMMAND_BURST_MESSAGES: usize = 1000;
const PRESSURE_PAUSED_MESSAGES: usize = PRESSURE_CALLERS * PRESSURE_PER_CALLER;
const PRESSURE_PAUSED_INPUTS: usize = PRESSURE_CALLERS * PRESSURE_PER_CALLER;
const PRESSURE_SERIAL_MESSAGES: usize = 256;
const PRESSURE_SERIAL_INPUTS: usize = 256;
const PRESSURE_SUSTAINED_MESSAGES: usize = 200;
const PRESSURE_MODEL_GATE: Duration = Duration::from_secs(5);
/// Bounded safety net for every asynchronous pause gate. The report always releases a held model
/// call explicitly; this bound only turns a missed release into a failure instead of a hang.
const PRESSURE_PAUSE_TIMEOUT: Duration = Duration::from_secs(600);

/// A provider that answers every request immediately and asks for no tool.
struct QuietModel;

impl ModelSession for QuietModel {
    async fn prepare(&mut self, request: ModelRequest) -> Result<PreparedModelCall, ModelError> {
        Ok(PreparedModelCall::new(async move {
            Ok(response(&request, Vec::new()))
        }))
    }

    async fn close(&mut self) -> Result<(), ModelError> {
        Ok(())
    }
}

fn unlimited_driver() -> InputDriverOptions {
    InputDriverOptions {
        max_model_steps: ModelStepLimit::Unlimited,
    }
}

fn pressure_payload(id: &str) -> String {
    let mut payload = String::from(id);
    while payload.len() < PRESSURE_PAYLOAD_BYTES {
        payload.push('x');
    }
    assert_eq!(
        payload.len(),
        PRESSURE_PAYLOAD_BYTES,
        "the report payload stays exactly one KiB"
    );
    payload
}

fn pressure_message(
    id: &str,
    source: String,
    payload: String,
) -> any_agent::thread::inbox::ThreadMessage {
    any_agent::thread::inbox::ThreadMessage {
        id: id.to_owned(),
        source_id: source,
        kind: any_agent::context::AgentMessageKind::Report,
        payload: OpaquePayload::text(payload),
        context: vec![text(id)],
    }
}

/// Result of one "model paused, Owner still serving" phase.
struct PressurePhase {
    /// Send-to-receipt latency of every answered command. The pause covers only the model call, so
    /// it never spans this latency: the Owner answers regardless of the paused model call.
    receipt: LatencyHistogram,
    /// Commands (reports or burst commands) the Owner answered while the model call was paused.
    answered_while_paused: usize,
    /// Admitted Inbox reports the phase produced.
    accepted: usize,
    /// Inbox records the snapshot still held while the model call was paused.
    pending_inbox_records: usize,
    /// Highest Inbox admission sequence the serving Owner already reached while paused.
    inbox_sequence_while_paused: u64,
    /// Model execution phase the snapshot exposed while the model call was paused.
    model_execution_phase: Option<any_agent::thread::ModelExecutionPhase>,
    /// When the report released the model call; every release measurement starts here.
    release: Instant,
    /// Time from the release to the first provider execute after it.
    release_to_first_execute: Option<Duration>,
    /// Time from the release to the provider execute carrying the inserted input.
    release_to_input_execute: Option<Duration>,
    /// The unique user input inserted while the model call was paused.
    input_id: Option<String>,
    /// Whether that insertion was answered while the model call was still paused.
    input_receipt_while_paused: bool,
    /// Whether the phase leaves its accepted backlog pending after the release because nothing
    /// wakes a consumer for it.
    backlog_stays_pending: bool,
    /// Whether the phase sends StoreOnly reports instead of wake-requesting ones.
    store_only: bool,
    /// The provider boundary the gate paused the model call at.
    pause_point: ModelPausePoint,
    /// A bounded sample of admission sequences; correctness uses counters, not this sample.
    sampled_sequences: Vec<u64>,
    /// The largest number of unconfirmed commands one reliable caller held at any moment.
    max_unconfirmed_per_source: usize,
}

/// How many frozen request contexts one paused phase keeps for its execute checks.
const PRESSURE_CONTEXT_SAMPLES: usize = 16;
/// How many admission sequences one phase keeps as a readable sample.
const PRESSURE_SEQUENCE_SAMPLES: usize = 1024;

/// Where the asynchronous model pause gate awaits inside the provider.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ModelPausePoint {
    /// The pause awaits inside `ModelSession::prepare`, before the provider call exists.
    Prepare,
    /// The pause awaits at the first step of the prepared call the driver already dispatched.
    Execute,
}

impl ModelPausePoint {
    fn name(self) -> &'static str {
        match self {
            Self::Prepare => "prepare",
            Self::Execute => "execute",
        }
    }
}

/// Observable state of one pause gate.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ModelPauseState {
    /// The next model call pauses when it reaches the configured boundary.
    Armed,
    /// The model call is paused at the gate.
    Held,
    /// The report released the model call; later calls pass through.
    Released,
}

/// Asynchronous gate that pauses one model call at a provider boundary.
///
/// The pause is an `await` inside the model future the Owner polls from its own event select: no
/// Tokio worker blocks, so the Owner keeps serving commands, receipts and Inbox admission while
/// the model call is paused. Releasing is an explicit state change the waiting future observes,
/// and the bounded timeout only turns a missed release into a failure instead of a hang. The pause
/// covers the model call alone, so a latency measured from the release never contains the pause.
struct ModelPauseGate {
    state: watch::Sender<ModelPauseState>,
}

impl ModelPauseGate {
    fn new() -> Self {
        let (state, _) = watch::channel(ModelPauseState::Released);
        Self { state }
    }

    fn state(&self) -> ModelPauseState {
        *self.state.borrow()
    }

    fn arm(&self) {
        self.state.send_replace(ModelPauseState::Armed);
    }

    fn release(&self) {
        self.state.send_replace(ModelPauseState::Released);
    }

    /// Waits until the model call really reached the gate, within the bounded pause timeout.
    async fn wait_held(&self) {
        let mut state = self.state.subscribe();
        let reached = async {
            loop {
                if *state.borrow_and_update() == ModelPauseState::Held {
                    return true;
                }
                if state.changed().await.is_err() {
                    return false;
                }
            }
        };
        assert!(
            tokio::time::timeout(PRESSURE_PAUSE_TIMEOUT, reached)
                .await
                .expect("the model call reaches its pause gate within the bound"),
            "the pause gate stays open until the model call reaches it"
        );
    }

    /// Pauses the calling model future until the report releases the gate.
    async fn hold(&self) {
        let mut state = self.state.subscribe();
        if *state.borrow_and_update() != ModelPauseState::Armed {
            return;
        }
        self.state.send_replace(ModelPauseState::Held);
        let released = async {
            loop {
                if *state.borrow_and_update() == ModelPauseState::Released {
                    return true;
                }
                if state.changed().await.is_err() {
                    return false;
                }
            }
        };
        assert!(
            tokio::time::timeout(PRESSURE_PAUSE_TIMEOUT, released)
                .await
                .expect("the model pause gate is released within the bound"),
            "the pause gate stays open until the report releases it"
        );
    }
}

/// Gate plus the bounded observation one paused-model phase needs.
struct OwnerGateProbe {
    gate: ModelPauseGate,
    pause_point: ModelPausePoint,
    executes: AtomicUsize,
    first_execute: Mutex<Option<Instant>>,
    contexts: Mutex<Vec<(Instant, Vec<String>)>>,
}

impl OwnerGateProbe {
    fn new(pause_point: ModelPausePoint) -> Arc<Self> {
        Arc::new(Self {
            gate: ModelPauseGate::new(),
            pause_point,
            executes: AtomicUsize::new(0),
            first_execute: Mutex::new(None),
            contexts: Mutex::new(Vec::new()),
        })
    }

    fn first_execute(&self) -> Option<Instant> {
        *self.first_execute.lock().unwrap()
    }
}

/// A quiet provider whose next model call pauses asynchronously at the configured boundary.
struct PausingModel {
    probe: Arc<OwnerGateProbe>,
}

impl ModelSession for PausingModel {
    async fn prepare(&mut self, request: ModelRequest) -> Result<PreparedModelCall, ModelError> {
        let probe = Arc::clone(&self.probe);
        if probe.pause_point == ModelPausePoint::Prepare {
            probe.gate.hold().await;
        }
        let pause_at_execute = probe.pause_point == ModelPausePoint::Execute;
        Ok(PreparedModelCall::new(async move {
            if pause_at_execute {
                probe.gate.hold().await;
            }
            let at = Instant::now();
            probe.executes.fetch_add(1, Ordering::SeqCst);
            {
                let mut first = probe.first_execute.lock().unwrap();
                if first.is_none() {
                    *first = Some(at);
                }
            }
            {
                let mut contexts = probe.contexts.lock().unwrap();
                if contexts.len() < PRESSURE_CONTEXT_SAMPLES {
                    contexts.push((
                        at,
                        request
                            .context
                            .records
                            .iter()
                            .map(|record| record.id.clone())
                            .collect(),
                    ));
                }
            }
            Ok(response(&request, Vec::new()))
        }))
    }

    async fn close(&mut self) -> Result<(), ModelError> {
        Ok(())
    }
}

/// Starts a Thread whose first model call pauses at `pause_point`, and waits until it really is
/// parked at that gate. While it is held the Owner stays in its event select, so it answers
/// commands, receipts and Inbox admission; the phase functions below observe exactly that.
async fn paused_model_thread(
    label: &str,
    pause_point: ModelPausePoint,
) -> (AgentHost, Arc<OwnerGateProbe>) {
    let probe = OwnerGateProbe::new(pause_point);
    let host = support::start(
        format!("pressure-{label}"),
        DynModelSession::new(PausingModel {
            probe: Arc::clone(&probe),
        }),
    )
    .await
    .expect("the report thread starts");
    probe.gate.arm();
    host.submit_input(
        msg("model-pause", "pause the first model call"),
        Some(unlimited_driver()),
    )
    .await
    .expect("the pause input is accepted");
    probe.gate.wait_held().await;
    (host, probe)
}

/// Runs `loops` reliable callers while the model call is paused: every caller awaits each receipt
/// before its next update, so it holds at most one unconfirmed command.
///
/// The pause covers the model call only. Every receipt returns while the gate is still held, which
/// the phase proves by joining every caller before it releases; the latency histogram therefore
/// never contains a paused interval, and the release measurements start at the release instant.
async fn paused_model_loops(
    host: &AgentHost,
    probe: &Arc<OwnerGateProbe>,
    loops: usize,
    updates: usize,
    store_only: bool,
) -> PressurePhase {
    assert_eq!(
        probe.gate.state(),
        ModelPauseState::Held,
        "the model call is paused before the phase starts"
    );
    let receipt = Arc::new(Mutex::new(LatencyHistogram::new()));
    let sequences = Arc::new(Mutex::new(Vec::with_capacity(PRESSURE_SEQUENCE_SAMPLES)));
    let max_unconfirmed = Arc::new(AtomicUsize::new(0));
    let mut callers = Vec::with_capacity(loops);
    for loop_index in 0..loops {
        let host = host.clone();
        let receipt = Arc::clone(&receipt);
        let sequences = Arc::clone(&sequences);
        let max_unconfirmed = Arc::clone(&max_unconfirmed);
        callers.push(tokio::spawn(async move {
            let mut previous: Option<u64> = None;
            for update in 0..updates {
                let id = format!("report-{loop_index}-{update}");
                let message = pressure_message(
                    &id,
                    format!("tool:report-{loop_index}"),
                    pressure_payload(&id),
                );
                // A reliable caller awaits every receipt, so it holds at most one unconfirmed
                // command at any moment.
                max_unconfirmed.fetch_max(1, Ordering::SeqCst);
                let started = Instant::now();
                let sequence = if store_only {
                    host.send_message(message)
                        .await
                        .expect("every update is accepted")
                } else {
                    host.send_message_and_resume(message, unlimited_driver())
                        .await
                        .expect("every update is accepted")
                };
                receipt.lock().unwrap().record(started.elapsed());
                if let Some(previous) = previous {
                    assert!(
                        sequence > previous,
                        "one source never receives an admission sequence twice"
                    );
                }
                previous = Some(sequence);
                {
                    let mut sampled = sequences.lock().unwrap();
                    if sampled.len() < PRESSURE_SEQUENCE_SAMPLES {
                        sampled.push(sequence);
                    }
                }
            }
        }));
    }
    for caller in callers {
        caller
            .await
            .expect("a reliable caller finishes while the model call is paused");
    }
    // Every receipt came back before the release: the Owner served the whole phase.
    assert_eq!(
        probe.gate.state(),
        ModelPauseState::Held,
        "the model call stays paused while the Owner answers every receipt"
    );
    let accepted = loops * updates;
    let paused = host.snapshot();
    let pending_inbox_records = paused.inbox.len();
    let inbox_sequence_while_paused = paused.inbox_sequence;
    let model_execution_phase = paused.model_execution;
    // Insert one unique user input while the model call is still paused. Its receipt returns
    // before the release, and its execute after the release is this phase's T2.
    let input_id = format!("paused-input-{loops}-{updates}");
    let input_receipt = host
        .submit_input(
            msg(&input_id, "inserted while the model call was paused"),
            Some(unlimited_driver()),
        )
        .await
        .expect("the paused insertion is accepted");
    assert_eq!(input_receipt.state, InputState::Pending);
    let input_receipt_while_paused = probe.gate.state() == ModelPauseState::Held;
    let release = Instant::now();
    probe.gate.release();
    settle_report_thread(host, PRESSURE_PAUSE_TIMEOUT).await;
    let release_to_first_execute = probe
        .first_execute()
        .map(|at| at.saturating_duration_since(release));
    let release_to_input_execute = {
        let record = format!("input:{input_id}");
        let contexts = probe.contexts.lock().unwrap();
        contexts
            .iter()
            .find(|(_, ids)| ids.contains(&record))
            .map(|(instant, _)| instant.saturating_duration_since(release))
    };
    PressurePhase {
        receipt: receipt.lock().unwrap().clone(),
        answered_while_paused: accepted + 1,
        accepted,
        pending_inbox_records,
        inbox_sequence_while_paused,
        model_execution_phase,
        release,
        release_to_first_execute,
        release_to_input_execute,
        input_id: Some(input_id),
        input_receipt_while_paused,
        backlog_stays_pending: false,
        store_only,
        pause_point: probe.pause_point,
        sampled_sequences: sequences.lock().unwrap().clone(),
        max_unconfirmed_per_source: max_unconfirmed.load(Ordering::SeqCst),
    }
}

/// Issues a mixed burst of lightweight commands while the model call is paused. Every command is
/// answered before the release: the pause never reaches the command path of the Owner.
async fn paused_owner_command_burst(
    host: &AgentHost,
    probe: &Arc<OwnerGateProbe>,
) -> PressurePhase {
    assert_eq!(
        probe.gate.state(),
        ModelPauseState::Held,
        "the model call is paused before the burst starts"
    );
    let receipt = Arc::new(Mutex::new(LatencyHistogram::new()));
    let rejected = Arc::new(AtomicUsize::new(0));
    let mut tasks = Vec::with_capacity(PRESSURE_COMMAND_BURST);
    for index in 0..PRESSURE_COMMAND_BURST {
        let host = host.clone();
        let receipt = Arc::clone(&receipt);
        let rejected = Arc::clone(&rejected);
        tasks.push(tokio::spawn(async move {
            let started = Instant::now();
            if index < PRESSURE_COMMAND_BURST_MESSAGES {
                let id = format!("burst-message-{index}");
                host.send_message(pressure_message(
                    &id,
                    format!("tool:burst-{}", index % 16),
                    pressure_payload(&id),
                ))
                .await
                .expect("a burst message is accepted");
            } else {
                // A stop naming an execution nobody owns is answered with the identity error. The
                // command still travels the Owner queue, it just cannot stop a Turn it does not
                // match.
                let error = host
                    .interrupt_turn(Some(format!("stale-{index}")))
                    .await
                    .expect_err("a stale interrupt answers without stopping anything");
                assert!(
                    matches!(error, ThreadError::InvalidIdentity),
                    "a stale interrupt is rejected by identity, not by another failure: {error:?}"
                );
                rejected.fetch_add(1, Ordering::SeqCst);
            }
            receipt.lock().unwrap().record(started.elapsed());
        }));
    }
    for task in tasks {
        task.await
            .expect("the burst command finished while the model call is paused");
    }
    assert_eq!(
        probe.gate.state(),
        ModelPauseState::Held,
        "the model call stays paused while the Owner answers the whole burst"
    );
    assert_eq!(
        rejected.load(Ordering::SeqCst),
        PRESSURE_COMMAND_BURST - PRESSURE_COMMAND_BURST_MESSAGES,
        "every stale interrupt answers the identity error while the Owner serves"
    );
    let accepted = PRESSURE_COMMAND_BURST_MESSAGES;
    let paused = host.snapshot();
    let pending_inbox_records = paused.inbox.len();
    let inbox_sequence_while_paused = paused.inbox_sequence;
    let model_execution_phase = paused.model_execution;
    let release = Instant::now();
    probe.gate.release();
    settle_report_thread(host, PRESSURE_PAUSE_TIMEOUT).await;
    let release_to_first_execute = probe
        .first_execute()
        .map(|at| at.saturating_duration_since(release));
    println!(
        "group=command_burst summary burst_commands={PRESSURE_COMMAND_BURST} admitted_messages={accepted} stale_interrupts_rejected_invalid_identity={} note=every_command_is_answered_while_the_model_call_is_paused",
        rejected.load(Ordering::SeqCst)
    );
    PressurePhase {
        receipt: receipt.lock().unwrap().clone(),
        answered_while_paused: PRESSURE_COMMAND_BURST,
        accepted,
        pending_inbox_records,
        inbox_sequence_while_paused,
        model_execution_phase,
        release,
        release_to_first_execute,
        release_to_input_execute: None,
        input_id: None,
        input_receipt_while_paused: false,
        backlog_stays_pending: true,
        store_only: true,
        pause_point: probe.pause_point,
        sampled_sequences: Vec::new(),
        max_unconfirmed_per_source: PRESSURE_COMMAND_BURST,
    }
}

/// Checks one "model paused, Owner still serving" phase against the commands it issued.
fn check_pressure_phase(host: &AgentHost, phase: &PressurePhase) {
    assert!(
        phase.answered_while_paused >= phase.accepted,
        "every command of the phase was answered while the model call was paused"
    );
    assert_eq!(
        phase.pending_inbox_records, phase.accepted,
        "every admitted report stayed pending while the model call that consumes it was paused"
    );
    assert_eq!(
        phase.inbox_sequence_while_paused, phase.accepted as u64,
        "the serving Owner reached the whole admission watermark while the model call was paused"
    );
    assert_eq!(
        phase.model_execution_phase,
        Some(match phase.pause_point {
            ModelPausePoint::Prepare => {
                any_agent::thread::ModelExecutionPhase::PreparingRequest
            }
            ModelPausePoint::Execute => any_agent::thread::ModelExecutionPhase::Running,
        }),
        "the snapshot names the paused model boundary while the Owner keeps serving"
    );
    assert!(
        phase.release_to_first_execute.is_some(),
        "a provider execute follows the release of the paused model call"
    );
    let mut sorted = phase.sampled_sequences.clone();
    sorted.sort_unstable();
    sorted.dedup();
    assert_eq!(
        sorted.len(),
        phase.sampled_sequences.len(),
        "no sampled update is admitted twice"
    );
    if let Some(id) = &phase.input_id {
        assert!(
            phase.input_receipt_while_paused,
            "the insertion {id} was accepted while the model call was still paused"
        );
        assert!(
            phase.release_to_input_execute.is_some(),
            "the insertion {id} reaches an execute after the release"
        );
    }
    let snapshot = host.snapshot();
    if phase.backlog_stays_pending {
        assert_eq!(
            snapshot.inbox.len(),
            phase.accepted,
            "the released model leaves the StoreOnly backlog pending"
        );
        let newest = snapshot
            .inbox
            .last()
            .expect("the pending Inbox keeps every accepted report");
        assert_eq!(newest.sequence, phase.accepted as u64);
        assert_eq!(
            newest.message.payload.content().len(),
            PRESSURE_PAYLOAD_BYTES
        );
    } else {
        assert!(
            snapshot.inbox.is_empty(),
            "the released model consumes every accepted report"
        );
        assert_eq!(
            snapshot.consumed_messages, phase.accepted as u64,
            "every accepted report is consumed exactly once after the release"
        );
    }
}

/// Prints the readable name of one model execution phase.
fn model_execution_phase_name(phase: any_agent::thread::ModelExecutionPhase) -> &'static str {
    use any_agent::thread::ModelExecutionPhase;
    match phase {
        ModelExecutionPhase::PreparingContext => "preparing_context",
        ModelExecutionPhase::CompactingContext => "compacting_context",
        ModelExecutionPhase::BuildingRequest => "building_request",
        ModelExecutionPhase::PreparingRequest => "preparing_request",
        ModelExecutionPhase::Admitting => "admitting",
        ModelExecutionPhase::Running => "running",
    }
}

fn print_pressure_phase(label: &str, phase: &PressurePhase, note: &str) {
    histogram_row(
        label,
        "answer_to_receipt",
        &phase.receipt,
        " note=the_pause_covers_the_model_call_only_and_never_spans_this_latency",
    );
    let answered = phase.answered_while_paused;
    let accepted = phase.accepted;
    let per_source = phase.max_unconfirmed_per_source;
    let pending = phase.pending_inbox_records;
    let watermark = phase.inbox_sequence_while_paused;
    let phase_name = phase
        .model_execution_phase
        .map_or("N/A", model_execution_phase_name);
    let first_execute_ms = phase
        .release_to_first_execute
        .map_or(f64::NAN, |value| value.as_secs_f64() * 1000.0);
    let settled_ms = phase.release.elapsed().as_secs_f64() * 1000.0;
    let store_only = phase.store_only;
    println!(
        "group={label} pause summary pause_point={} model_call_paused=true owner_serving=true answered_while_paused={answered} accepted={accepted} store_only={store_only} pending_inbox_records={pending} inbox_sequence_while_paused={watermark} model_execution_phase={phase_name} max_unconfirmed_per_source={per_source} release_to_first_execute_ms={first_execute_ms:.3} release_to_settled_ms={settled_ms:.3}{note}",
        phase.pause_point.name(),
    );
    // The insertion issued while the model call was paused is a required metric of every phase
    // that issues one, so the row is printed even when a timestamp is missing: a gap must never
    // hide behind an absent row.
    if let Some(id) = &phase.input_id {
        let receipt_while_paused = phase.input_receipt_while_paused;
        let execute_ns = phase
            .release_to_input_execute
            .map_or_else(|| "N/A".to_owned(), nanos_or_max);
        println!(
            "group={label} paused_input id={id} receipt_while_model_paused={receipt_while_paused} release_to_T2_ns={execute_ns}"
        );
    }
}
/// Prints one duration as nanoseconds, saturating instead of wrapping past 18 minutes.
fn nanos_or_max(duration: Duration) -> String {
    u64::try_from(duration.as_nanos())
        .unwrap_or(u64::MAX)
        .to_string()
}

#[derive(Debug)]
struct GatedModelProbe {
    requests: AtomicUsize,
    entered: Notify,
    release: Notify,
    gate: Duration,
    contexts: GatedContexts,
}

/// Request start and frozen context identities of every prepared request.
type GatedContexts = Mutex<Vec<(Instant, Vec<String>)>>;

/// A provider whose first request waits at the first-packet barrier until the host releases it.
struct GatedModel {
    probe: Arc<GatedModelProbe>,
}

impl ModelSession for GatedModel {
    async fn prepare(&mut self, request: ModelRequest) -> Result<PreparedModelCall, ModelError> {
        let probe = Arc::clone(&self.probe);
        Ok(PreparedModelCall::new(async move {
            let index = probe.requests.fetch_add(1, Ordering::SeqCst);
            probe.contexts.lock().unwrap().push((
                Instant::now(),
                request
                    .context
                    .records
                    .iter()
                    .map(|record| record.id.clone())
                    .collect(),
            ));
            if index == 0 {
                probe.entered.notify_one();
                tokio::select! {
                    () = probe.release.notified() => {}
                    () = tokio::time::sleep(probe.gate) => {}
                }
            }
            Ok(response(&request, Vec::new()))
        }))
    }

    async fn close(&mut self) -> Result<(), ModelError> {
        Ok(())
    }
}

/// A paused model keeps every accepted identity unconsumed; releasing it must consume each one
/// exactly once.
async fn paused_model_pressure_variant(
    label: &str,
    callers: usize,
    per_caller: usize,
    with_messages: bool,
    with_inputs: bool,
) {
    let expected_messages = if with_messages {
        callers * per_caller
    } else {
        0
    };
    let expected_inputs = if with_inputs { callers * per_caller } else { 0 };
    let probe = Arc::new(GatedModelProbe {
        requests: AtomicUsize::new(0),
        entered: Notify::new(),
        release: Notify::new(),
        gate: PRESSURE_MODEL_GATE,
        contexts: Mutex::new(Vec::new()),
    });
    let host = support::start(
        format!("pressure-paused-model-{label}"),
        DynModelSession::new(GatedModel {
            probe: Arc::clone(&probe),
        }),
    )
    .await
    .expect("the report thread starts");
    host.submit_input(msg("paused-initial", "initial"), Some(unlimited_driver()))
        .await
        .expect("the initial input is accepted");
    tokio::time::timeout(Duration::from_secs(5), probe.entered.notified())
        .await
        .expect("the gated request reaches its first-packet barrier");
    let hold = host
        .hold_turn_admission()
        .await
        .expect("the owner holds Turn admission");

    let message_sequences = Arc::new(Mutex::new(Vec::new()));
    let input_ids = Arc::new(Mutex::new(Vec::new()));
    let mut tasks = Vec::with_capacity(callers);
    for caller in 0..callers {
        let host = host.clone();
        let message_sequences = Arc::clone(&message_sequences);
        let input_ids = Arc::clone(&input_ids);
        tasks.push(tokio::spawn(async move {
            for index in 0..per_caller {
                if with_messages {
                    let id = format!("paused-message-{caller}-{index}");
                    let message =
                        pressure_message(&id, "tool:paused".into(), pressure_payload(&id));
                    let receipt = host
                        .deliver_message(message, any_agent::WakePolicy::StoreOnly)
                        .await
                        .expect("a paused model still accepts StoreOnly messages");
                    message_sequences
                        .lock()
                        .unwrap()
                        .push(receipt.accepted_sequence);
                }
                if with_inputs {
                    let input_id = format!("paused-input-{caller}-{index}");
                    let receipt = host
                        .submit_input(
                            msg(&input_id, &pressure_payload(&input_id)),
                            Some(unlimited_driver()),
                        )
                        .await
                        .expect("a paused model still accepts user input");
                    assert_eq!(receipt.state, InputState::Pending);
                    input_ids.lock().unwrap().push(input_id);
                }
            }
        }));
    }
    for task in tasks {
        task.await.expect("the SDK caller finished");
    }

    let snapshot = host.snapshot();
    let unconsumed: Vec<_> = snapshot
        .inbox
        .iter()
        .filter(|record| record.sequence > snapshot.consumed_messages)
        .collect();
    let message_bytes: usize = unconsumed
        .iter()
        .map(|record| record.message.payload.content().len())
        .sum();
    let pending: Vec<_> = snapshot
        .inputs
        .iter()
        .filter(|record| record.state == InputState::Pending)
        .collect();
    let input_bytes: usize = pending
        .iter()
        .map(|record| record.input.payload.content().len())
        .sum();
    assert_eq!(unconsumed.len(), expected_messages);
    assert_eq!(message_bytes, expected_messages * PRESSURE_PAYLOAD_BYTES);
    assert_eq!(pending.len(), expected_inputs);
    assert_eq!(input_bytes, expected_inputs * PRESSURE_PAYLOAD_BYTES);
    assert_eq!(snapshot.consumed_messages, 0);

    let release = Instant::now();
    probe.release.notify_one();
    // Barrier instead of a sleep: wait until the released request really executed before the
    // Turn-admission hold drops.
    tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            if probe
                .contexts
                .lock()
                .unwrap()
                .last()
                .is_some_and(|(at, _)| *at >= release)
            {
                break;
            }
            tokio::task::yield_now().await;
        }
    })
    .await
    .expect("the released model request executes before the admission hold drops");
    drop(hold);
    settle_report_thread(&host, Duration::from_secs(60)).await;
    let settled = release.elapsed();

    let contexts = probe.contexts.lock().unwrap().clone();
    let consumed_ids: Vec<String> = contexts
        .iter()
        .flat_map(|(_, ids)| ids.iter().cloned())
        .collect();
    let mut expected: Vec<String> = message_sequences
        .lock()
        .unwrap()
        .iter()
        .map(|sequence| format!("inbox:{sequence}"))
        .collect();
    for id in input_ids.lock().unwrap().iter() {
        expected.push(format!("input:{id}"));
    }
    assert_eq!(expected.len(), expected_messages + expected_inputs);
    let mut missing = 0;
    let mut duplicated = 0;
    for id in &expected {
        let count = consumed_ids
            .iter()
            .filter(|candidate| *candidate == id)
            .count();
        if count == 0 {
            missing += 1;
        }
        if count > 1 {
            duplicated += 1;
        }
    }
    assert_eq!(duplicated, 0, "no accepted identity is consumed twice");
    // A StoreOnly message never admits a Turn on its own, so its waiting count is reported
    // separately from the final number of identities the released Turns really consumed.
    let mut store_only_waiting = 0;
    if with_inputs {
        assert_eq!(missing, 0, "every accepted identity is consumed once");
    } else {
        // Releasing the model cannot consume a StoreOnly message: it waits for the next Turn. One
        // more input wakes the thread, and that Turn has to consume every stored message once.
        assert_eq!(
            missing, expected_messages,
            "a StoreOnly message waits for the next Turn instead of admitting one"
        );
        store_only_waiting = missing;
        host.submit_input(msg("paused-wake", "paused wake"), Some(unlimited_driver()))
            .await
            .expect("the wake input is accepted");
        settle_report_thread(&host, Duration::from_secs(60)).await;
        let contexts = probe.contexts.lock().unwrap().clone();
        let consumed_ids: Vec<String> = contexts
            .iter()
            .flat_map(|(_, ids)| ids.iter().cloned())
            .collect();
        missing = 0;
        for id in &expected {
            let count = consumed_ids
                .iter()
                .filter(|candidate| *candidate == id)
                .count();
            assert!(count <= 1, "no stored message is consumed twice: {id}");
            if count == 0 {
                missing += 1;
            }
        }
        assert_eq!(
            missing, 0,
            "the next Turn consumes every stored message once"
        );
    }
    let after_release = contexts
        .iter()
        .find(|(instant, _)| *instant >= release)
        .map(|(instant, _)| instant.saturating_duration_since(release));
    let unconsumed_len = unconsumed.len();
    let model_gate_ms = PRESSURE_MODEL_GATE.as_millis();
    let request_ms = after_release.map_or_else(
        || "N/A".to_owned(),
        |value| format!("{:.3}", value.as_secs_f64() * 1000.0),
    );
    let settled_ms = settled.as_secs_f64() * 1000.0;
    let consumed = consumed_ids.len();
    println!(
        "group=paused_model_{label} callers={callers} per_caller={per_caller} accepted_messages={expected_messages} message_bytes={message_bytes} accepted_inputs={expected_inputs} input_bytes={input_bytes} unconsumed_while_paused={unconsumed_len} model_gate_ms={model_gate_ms} release_to_request_ms={request_ms} release_to_settled_ms={settled_ms:.3} consumed_identities={consumed} store_only_waiting={store_only_waiting} missing={missing} duplicated={duplicated}"
    );
    host.close().await.expect("the report thread closes");
}

/// A source that waits for consumption before it sends the next message: the backlog must not
/// grow with the number of messages it already sent.
async fn sustained_producer_pressure() {
    let host = support::start(
        "pressure-sustained".into(),
        DynModelSession::new(QuietModel),
    )
    .await
    .expect("the report thread starts");
    let mut updates = host.subscribe();
    let mut durations = Vec::with_capacity(PRESSURE_SUSTAINED_MESSAGES);
    let mut maximum_depth = 0;
    for index in 0..PRESSURE_SUSTAINED_MESSAGES {
        let id = format!("sustained-{index}");
        let message = pressure_message(&id, "tool:sustained".into(), pressure_payload(&id));
        let started = Instant::now();
        let sequence = host
            .send_message_and_resume(message, unlimited_driver())
            .await
            .expect("the sustained source is accepted");
        loop {
            if host.snapshot().consumed_messages >= sequence {
                break;
            }
            let _ = tokio::time::timeout(Duration::from_secs(5), updates.next())
                .await
                .expect("the owner consumes the sustained message")
                .expect("the owner stays open");
        }
        durations.push(started.elapsed());
        maximum_depth = maximum_depth.max(host.snapshot().inbox.len());
    }
    report_row("sustained_source", "send_to_consumed", &mut durations, "");
    let consumed_through = host.snapshot().consumed_messages;
    println!(
        "group=sustained_source summary messages={PRESSURE_SUSTAINED_MESSAGES} maximum_inbox_depth={maximum_depth} consumed_through={consumed_through}"
    );
    assert!(
        maximum_depth <= 2,
        "a source that waits for consumption keeps a bounded backlog"
    );
    host.close().await.expect("the report thread closes");
}

/// Installs a bundle after the authorization burst and returns the binding the reader observes, so
/// the report can prove the scan ended on the newest authorization instead of an older
/// notification.
async fn apply_final_authorization(host: &AgentHost) -> Option<&'static str> {
    #[derive(Debug)]
    struct Binding(&'static str);

    let reader = host.runtime_binding();
    let bundle = any_agent::thread::RuntimeBundle {
        base: host.runtime_bundle_base(&host.snapshot()),
        desired: "final-authorization".into(),
        model: None,
        require_idle: false,
        wait_for_model_before_input: false,
        model_context_revision: None,
        tools: Some(any_agent::thread::RuntimeTools {
            registrations: crate::native_program::controls(Vec::new()),
            binding: any_agent::thread::RuntimeBinding::new(Binding("final-authorization")),
            facts: vec![any_agent::thread::RuntimeFact {
                source_id: "fixture".into(),
                content: vec![text("final-authorization")],
            }],
        }),
        application: None,
        is_current: Arc::new(|| true),
    };
    let receipt = host
        .apply_runtime_update(bundle)
        .await
        .expect("the final bundle applies");
    tokio::time::timeout(Duration::from_secs(10), receipt.installed())
        .await
        .expect("the final bundle installs")
        .expect("the final bundle installs cleanly");
    reader.with_binding::<Binding, _>(|binding| binding.map(|binding| binding.0))
}

async fn owner_pressure_report_async() {
    let model_gate_ms = PRESSURE_MODEL_GATE.as_millis();
    let pause_timeout_ms = PRESSURE_PAUSE_TIMEOUT.as_millis();
    let filter = scenario_filter().map_or_else(|| "all".to_owned(), |names| names.join("+"));
    println!(
        "report=owner_pressure runtime=multi_thread workers=2 payload_bytes={PRESSURE_PAYLOAD_BYTES} single_loop_updates={PRESSURE_SINGLE_LOOP_UPDATES} many_loops={PRESSURE_MANY_LOOPS} many_loop_updates={PRESSURE_MANY_LOOP_UPDATES} store_only_loops={PRESSURE_STORE_ONLY_LOOPS} store_only_updates={PRESSURE_STORE_ONLY_UPDATES} authorization_notifications={PRESSURE_AUTHORIZATION_NOTIFICATIONS} reliable_report_burst={PRESSURE_RELIABLE_REPORT_BURST} watch_preview_updates={PRESSURE_WATCH_PREVIEW_UPDATES} command_burst={PRESSURE_COMMAND_BURST} command_burst_messages={PRESSURE_COMMAND_BURST_MESSAGES} callers={PRESSURE_CALLERS} paused_messages={PRESSURE_PAUSED_MESSAGES} paused_inputs={PRESSURE_PAUSED_INPUTS} serial_messages={PRESSURE_SERIAL_MESSAGES} serial_inputs={PRESSURE_SERIAL_INPUTS} sustained_messages={PRESSURE_SUSTAINED_MESSAGES} model_gate_ms={model_gate_ms} pause_timeout_ms={pause_timeout_ms} pause_points=prepare+execute scenario_filter={filter} note=every_gate_pauses_the_model_call_asynchronously_and_the_owner_keeps_serving"
    );
    for (label, loops, updates, store_only, pause_point) in [
        (
            "loops_1",
            1,
            PRESSURE_SINGLE_LOOP_UPDATES,
            false,
            ModelPausePoint::Prepare,
        ),
        (
            "loops_100",
            PRESSURE_MANY_LOOPS,
            PRESSURE_MANY_LOOP_UPDATES,
            false,
            ModelPausePoint::Prepare,
        ),
        (
            "store_only_backlog",
            PRESSURE_STORE_ONLY_LOOPS,
            PRESSURE_STORE_ONLY_UPDATES,
            true,
            ModelPausePoint::Execute,
        ),
    ] {
        if !scenario_enabled(label) {
            println!("group={label} skipped=scenario_filter");
            continue;
        }
        let (host, probe) = paused_model_thread(label, pause_point).await;
        let delivery = host.subscribe_delivery();
        let before = delivery.version();
        let phase = paused_model_loops(&host, &probe, loops, updates, store_only).await;
        check_pressure_phase(&host, &phase);
        let moved = delivery.version().wrapping_sub(before);
        assert!(
            moved >= phase.accepted as u64,
            "every accepted update moves the delivery watch"
        );
        print_pressure_phase(label, &phase, "");
        println!(
            "group={label} summary loops={loops} updates_per_loop={updates} store_only={store_only} delivery_version_delta={moved} pause_point={} note=the_owner_serves_every_receipt_while_the_model_call_is_paused",
            pause_point.name()
        );
        host.close().await.expect("the report thread closes");
    }
    if scenario_enabled("authorization") {
        let (host, probe) = paused_model_thread("authorization", ModelPausePoint::Prepare).await;
        let reader = host.runtime_binding();
        let started = Instant::now();
        for _ in 0..PRESSURE_AUTHORIZATION_NOTIFICATIONS {
            reader.authorization_changed();
        }
        // A second producer keeps changing the authorization while the Owner scans, so the final
        // state cannot come from an older notification.
        let racer = {
            let reader = host.runtime_binding();
            std::thread::spawn(move || {
                for _ in 0..(PRESSURE_AUTHORIZATION_NOTIFICATIONS / 100) {
                    reader.authorization_changed();
                }
            })
        };
        racer.join().expect("the authorization racer joins");
        let authorization = started.elapsed();
        assert_eq!(
            probe.gate.state(),
            ModelPauseState::Held,
            "the model call stays paused while the authorization burst coalesces"
        );
        probe.gate.release();
        let binding = apply_final_authorization(&host).await;
        assert_eq!(
            binding,
            Some("final-authorization"),
            "the scan ends on the newest authorization"
        );
        settle_report_thread(&host, PRESSURE_PAUSE_TIMEOUT).await;
        let burst_ms = authorization.as_secs_f64() * 1000.0;
        println!(
            "group=authorization summary notifications={PRESSURE_AUTHORIZATION_NOTIFICATIONS} burst_ms={burst_ms:.3} model_call_paused=true final_binding={} owner_responsive=true note=authorization_dirty_coalescing_only",
            binding.unwrap_or("N/A")
        );
        host.close().await.expect("the report thread closes");
    } else {
        println!("group=authorization skipped=scenario_filter");
    }
    if scenario_enabled("reliable_report_burst") {
        let (host, probe) =
            paused_model_thread("reliable_report_burst", ModelPausePoint::Execute).await;
        let mut durations = LatencyHistogram::new();
        let mut newest = String::new();
        for index in 0..PRESSURE_RELIABLE_REPORT_BURST {
            let id = format!("reliable-report-{index}");
            let message = pressure_message(&id, "tool:report".into(), pressure_payload(&id));
            let started = Instant::now();
            host.publish_external_report(message, Vec::new(), false)
                .await
                .expect("the reliable report is accepted");
            durations.record(started.elapsed());
            newest = id;
        }
        assert_eq!(
            probe.gate.state(),
            ModelPauseState::Held,
            "the model call stays paused while every reliable report receipt returns"
        );
        histogram_row("reliable_report_burst", "report_to_receipt", &durations, "");
        let snapshot = host.snapshot();
        assert!(
            snapshot.inbox_sequence >= PRESSURE_RELIABLE_REPORT_BURST as u64,
            "every reliable report reached the admission watermark"
        );
        let newest_identity = snapshot
            .inbox
            .last()
            .map_or_else(|| "N/A".to_owned(), |record| record.message.id.clone());
        assert_eq!(
            newest_identity, newest,
            "the newest reliable report is the one the Inbox holds last"
        );
        println!(
            "group=reliable_report_burst summary reports={PRESSURE_RELIABLE_REPORT_BURST} payload_bytes={PRESSURE_PAYLOAD_BYTES} inbox_sequence={} newest_identity={newest_identity} model_call_paused=true owner_serving=true note=every_report_is_a_reliable_immutable_inbox_fact",
            snapshot.inbox_sequence
        );
        probe.gate.release();
        settle_report_thread(&host, PRESSURE_PAUSE_TIMEOUT).await;
        let drained = host.snapshot();
        assert!(
            drained.inbox.len() >= PRESSURE_RELIABLE_REPORT_BURST,
            "released non-actionable reports stay pending in the Inbox"
        );
        host.close().await.expect("the report thread closes");
    } else {
        println!("group=reliable_report_burst skipped=scenario_filter");
    }
    if scenario_enabled("watch_updates") {
        preview_watch_updates().await;
    } else {
        println!("group=watch_updates skipped=scenario_filter");
    }
    if scenario_enabled("command_burst") {
        let (host, probe) = paused_model_thread("command_burst", ModelPausePoint::Execute).await;
        let phase = paused_owner_command_burst(&host, &probe).await;
        check_pressure_phase(&host, &phase);
        print_pressure_phase(
            "command_burst",
            &phase,
            " note=backlog_depth_not_observable_from_public_api",
        );
        host.close().await.expect("the report thread closes");
    } else {
        println!("group=command_burst skipped=scenario_filter");
    }
    for (label, callers, per_caller, with_messages, with_inputs) in [
        (
            "paused_model_concurrent",
            PRESSURE_CALLERS,
            PRESSURE_PER_CALLER,
            true,
            true,
        ),
        (
            "paused_model_serial",
            1,
            PRESSURE_SERIAL_MESSAGES,
            true,
            true,
        ),
        (
            "paused_model_messages",
            PRESSURE_CALLERS,
            PRESSURE_PER_CALLER,
            true,
            false,
        ),
        (
            "paused_model_inputs",
            PRESSURE_CALLERS,
            PRESSURE_PER_CALLER,
            false,
            true,
        ),
    ] {
        if !scenario_enabled(label) {
            println!("group={label} skipped=scenario_filter");
            continue;
        }
        paused_model_pressure_variant(label, callers, per_caller, with_messages, with_inputs).await;
    }
    if scenario_enabled("sustained_source") {
        sustained_producer_pressure().await;
    } else {
        println!("group=sustained_source skipped=scenario_filter");
    }
}

#[test]
#[ignore = "real-clock owner pressure report; run with -- --ignored --nocapture --test-threads=1"]
fn owner_pressure_report() {
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()
        .expect("a two worker runtime");
    runtime.block_on(owner_pressure_report_async());
}

const MEMORY_SAMPLE_INTERVAL: Duration = Duration::from_millis(100);
const MEMORY_SMALL_PAYLOAD: usize = 1024;
const MEMORY_LARGE_PAYLOAD: usize = 64 * 1024;
const MEMORY_MESSAGES: usize = 256;
const MEMORY_STABLE_WINDOW: Duration = Duration::from_secs(5);
const MEMORY_TAIL_WINDOW: Duration = Duration::from_secs(2);
const MEMORY_WARMUP_ROUNDS: usize = 2;
const MEMORY_LEAK_ROUNDS: usize = 10;
const MEMORY_CHECK_ROUNDS: usize = 3;
const MEMORY_LEAK_FLOOR_BYTES: u64 = 16 * 1024 * 1024;
const MEMORY_LEAK_RATIO: f64 = 0.10;
/// Upper bound on the resident-memory samples one report keeps. The measurement itself only
/// needs counts and peaks, so the sampler never grows without limit.
const MEMORY_MAX_SAMPLES: usize = 100_000;

/// `VmRSS` and `VmHWM` of this process in bytes.
#[cfg(target_os = "linux")]
fn process_memory_bytes() -> Option<(u64, u64)> {
    let status = std::fs::read_to_string("/proc/self/status").ok()?;
    let mut rss = None;
    let mut hwm = None;
    for line in status.lines() {
        if let Some(value) = line.strip_prefix("VmRSS:") {
            rss = value
                .split_whitespace()
                .next()
                .and_then(|kib| kib.parse::<u64>().ok())
                .map(|kib| kib * 1024);
        } else if let Some(value) = line.strip_prefix("VmHWM:") {
            hwm = value
                .split_whitespace()
                .next()
                .and_then(|kib| kib.parse::<u64>().ok())
                .map(|kib| kib * 1024);
        }
    }
    Some((rss?, hwm?))
}

#[cfg(not(target_os = "linux"))]
fn process_memory_bytes() -> Option<(u64, u64)> {
    None
}

fn mib(bytes: u64) -> f64 {
    bytes as f64 / (1024.0 * 1024.0)
}

fn median_of(samples: &[u64]) -> u64 {
    if samples.is_empty() {
        return 0;
    }
    let mut sorted = samples.to_vec();
    sorted.sort_unstable();
    sorted[sorted.len() / 2]
}

/// Samples the process memory from an OS thread so the blocking reads never disturb the runtime.
struct MemorySampler {
    samples: Arc<Mutex<Vec<(Instant, u64, u64)>>>,
    stop: Arc<AtomicBool>,
    thread: Option<std::thread::JoinHandle<()>>,
}

impl MemorySampler {
    fn start() -> Self {
        let samples = Arc::new(Mutex::new(Vec::new()));
        let stop = Arc::new(AtomicBool::new(false));
        let thread = {
            let samples = Arc::clone(&samples);
            let stop = Arc::clone(&stop);
            std::thread::spawn(move || {
                while !stop.load(Ordering::SeqCst) {
                    if let Some((rss, hwm)) = process_memory_bytes() {
                        let mut samples = samples.lock().unwrap();
                        if samples.len() < MEMORY_MAX_SAMPLES {
                            samples.push((Instant::now(), rss, hwm));
                        }
                    }
                    std::thread::sleep(MEMORY_SAMPLE_INTERVAL);
                }
            })
        };
        Self {
            samples,
            stop,
            thread: Some(thread),
        }
    }

    fn peak_since(&self, since: Instant) -> Option<(u64, u64)> {
        self.samples
            .lock()
            .unwrap()
            .iter()
            .filter(|(at, _, _)| *at >= since)
            .fold(None, |peak: Option<(u64, u64)>, (_, rss, hwm)| match peak {
                Some((peak_rss, peak_hwm)) => Some((peak_rss.max(*rss), peak_hwm.max(*hwm))),
                None => Some((*rss, *hwm)),
            })
    }

    fn stop(mut self) -> Vec<(Instant, u64, u64)> {
        self.stop.store(true, Ordering::SeqCst);
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
        self.samples.lock().unwrap().clone()
    }
}

fn memory_payload(id: &str, bytes: usize) -> String {
    let mut payload = String::from(id);
    while payload.len() < bytes {
        payload.push('x');
    }
    assert_eq!(
        payload.len(),
        bytes,
        "the report payload keeps its configured size"
    );
    payload
}

/// Waits until the Thread consumed its pending messages and settled.
async fn settle_memory_thread(host: &AgentHost, timeout: Duration) {
    let settled = |snapshot: &any_agent::thread::ThreadSnapshot| {
        snapshot.execution.is_none() && snapshot.inputs.is_empty() && snapshot.inbox.is_empty()
    };
    let mut updates = host.subscribe();
    if settled(&host.snapshot()) {
        return;
    }
    tokio::time::timeout(timeout, async {
        while let Some(snapshot) = updates.next().await {
            if settled(&snapshot) {
                return;
            }
        }
        panic!("the owner closed before its pending messages drained");
    })
    .await
    .expect("timed out waiting for the pending messages to drain");
}

async fn memory_scenario(sampler: &MemorySampler, label: &str, payload_bytes: usize) {
    let idle_before = process_memory_bytes().expect("the platform exposes process memory");
    let host = support::start(format!("memory-{label}"), DynModelSession::new(QuietModel))
        .await
        .expect("the report thread starts");
    let thread_idle = process_memory_bytes().expect("the platform exposes process memory");
    let inject_start = Instant::now();
    for index in 0..MEMORY_MESSAGES {
        let id = format!("{label}-{index}");
        let message = pressure_message(
            &id,
            format!("tool:{label}"),
            memory_payload(&id, payload_bytes),
        );
        host.send_message(message)
            .await
            .expect("the payload message is accepted");
    }
    let injected = process_memory_bytes().expect("the platform exposes process memory");
    let peak = sampler.peak_since(inject_start).unwrap_or(injected);
    let drain = format!("{label}-drain");
    host.send_message_and_resume(
        pressure_message(
            &drain,
            format!("tool:{label}"),
            memory_payload(&drain, payload_bytes),
        ),
        unlimited_driver(),
    )
    .await
    .expect("the draining message is accepted");
    settle_memory_thread(&host, Duration::from_secs(30)).await;
    let drained = process_memory_bytes().expect("the platform exposes process memory");
    tokio::time::sleep(MEMORY_STABLE_WINDOW).await;
    let drained_stable = process_memory_bytes().expect("the platform exposes process memory");
    host.close().await.expect("the report thread closes");
    drop(host);
    tokio::time::sleep(MEMORY_STABLE_WINDOW).await;
    let closed_stable = process_memory_bytes().expect("the platform exposes process memory");
    println!(
        "group=memory_{label} payload_bytes={payload_bytes} messages={MEMORY_MESSAGES} injected_bytes={} queue_vec=unobservable note=the_owner_command_buffers_are_crate_internal idle_before_mib={:.2} thread_idle_mib={:.2} backlog_peak_rss_mib={:.2} backlog_peak_hwm_mib={:.2} drained_mib={:.2} drained_after_5s_mib={:.2} closed_after_5s_mib={:.2}",
        MEMORY_MESSAGES * payload_bytes,
        mib(idle_before.0),
        mib(thread_idle.0),
        mib(peak.0),
        mib(peak.1),
        mib(drained.0),
        mib(drained_stable.0),
        mib(closed_stable.0),
    );
}

/// Creates one Thread, injects the workload, drains it, closes it and releases every handle.
async fn memory_leak_round(round: usize) {
    let host = support::start(
        format!("memory-leak-{round}"),
        DynModelSession::new(QuietModel),
    )
    .await
    .expect("the report thread starts");
    for index in 0..MEMORY_MESSAGES {
        let id = format!("leak-{round}-{index}");
        let message = pressure_message(
            &id,
            "tool:leak".into(),
            memory_payload(&id, MEMORY_SMALL_PAYLOAD),
        );
        host.send_message(message)
            .await
            .expect("the workload is accepted");
    }
    let drain = format!("leak-drain-{round}");
    host.send_message_and_resume(
        pressure_message(
            &drain,
            "tool:leak".into(),
            memory_payload(&drain, MEMORY_SMALL_PAYLOAD),
        ),
        unlimited_driver(),
    )
    .await
    .expect("the drain message is accepted");
    settle_memory_thread(&host, Duration::from_secs(30)).await;
    host.close().await.expect("the report thread closes");
    drop(host);
}

/// Median resident memory over the last two seconds after five seconds of stability.
async fn stable_rss_median() -> u64 {
    tokio::time::sleep(MEMORY_STABLE_WINDOW).await;
    let mut samples = Vec::new();
    let started = Instant::now();
    while started.elapsed() < MEMORY_TAIL_WINDOW {
        if let Some((rss, _)) = process_memory_bytes() {
            samples.push(rss);
        }
        tokio::time::sleep(MEMORY_SAMPLE_INTERVAL).await;
    }
    median_of(&samples)
}

async fn memory_leak_report() {
    let mut measured = Vec::with_capacity(MEMORY_LEAK_ROUNDS);
    for round in 0..(MEMORY_WARMUP_ROUNDS + MEMORY_LEAK_ROUNDS) {
        memory_leak_round(round).await;
        let median = stable_rss_median().await;
        let counted = round >= MEMORY_WARMUP_ROUNDS;
        if counted {
            measured.push(median);
        }
        println!(
            "group=leak round={round} counted={counted} rss_median_mib={:.2} after_close_s={} window_s={}",
            mib(median),
            MEMORY_STABLE_WINDOW.as_secs(),
            MEMORY_TAIL_WINDOW.as_secs(),
        );
    }
    let baseline = median_of(&measured[..MEMORY_CHECK_ROUNDS]);
    let tail = median_of(&measured[measured.len() - MEMORY_CHECK_ROUNDS..]);
    let allowed = MEMORY_LEAK_FLOOR_BYTES.max((baseline as f64 * MEMORY_LEAK_RATIO) as u64);
    println!(
        "group=leak summary baseline_median_mib={:.2} tail_median_mib={:.2} growth_mib={:.2} allowed_mib={:.2}",
        mib(baseline),
        mib(tail),
        mib(tail.saturating_sub(baseline)),
        mib(allowed),
    );
    assert!(
        tail <= baseline + allowed,
        "closed Threads must not keep growing resident memory"
    );
}

async fn owner_memory_report_async() {
    let platform = std::env::consts::OS;
    if process_memory_bytes().is_none() {
        println!(
            "report=owner_memory platform={platform} skipped=/proc/self/status_is_unavailable"
        );
        return;
    }
    let sample_interval_ms = MEMORY_SAMPLE_INTERVAL.as_millis();
    let stable_window_s = MEMORY_STABLE_WINDOW.as_secs();
    let tail_window_s = MEMORY_TAIL_WINDOW.as_secs();
    let filter = scenario_filter().map_or_else(|| "all".to_owned(), |names| names.join("+"));
    println!(
        "report=owner_memory platform={platform} sample_interval_ms={sample_interval_ms} messages={MEMORY_MESSAGES} small_payload_bytes={MEMORY_SMALL_PAYLOAD} large_payload_bytes={MEMORY_LARGE_PAYLOAD} leak_warmup_rounds={MEMORY_WARMUP_ROUNDS} leak_rounds={MEMORY_LEAK_ROUNDS} stable_window_s={stable_window_s} tail_window_s={tail_window_s} sample_cap={MEMORY_MAX_SAMPLES} scenario_filter={filter} note=run_each_scenario_in_its_own_process_for_a_clean_comparison"
    );
    let sampler = MemorySampler::start();
    for (label, payload_bytes) in [
        ("small_1k", MEMORY_SMALL_PAYLOAD),
        ("large_64k", MEMORY_LARGE_PAYLOAD),
    ] {
        let scenario = format!("memory_{label}");
        if !scenario_enabled(&scenario) {
            println!("group={scenario} skipped=scenario_filter");
            continue;
        }
        memory_scenario(&sampler, label, payload_bytes).await;
    }
    if scenario_enabled("memory_leak") {
        memory_leak_report().await;
    } else {
        println!("group=memory_leak skipped=scenario_filter");
    }
    let samples = sampler.stop();
    let sample_count = samples.len();
    let peak_rss = mib(samples
        .iter()
        .map(|(_, rss, _)| *rss)
        .max()
        .unwrap_or_default());
    let peak_hwm = mib(samples
        .iter()
        .map(|(_, _, hwm)| *hwm)
        .max()
        .unwrap_or_default());
    println!(
        "group=memory_samples count={sample_count} peak_rss_mib={peak_rss:.2} peak_hwm_mib={peak_hwm:.2}"
    );
}

#[test]
#[ignore = "real-clock owner memory report; run with -- --ignored --nocapture --test-threads=1"]
fn owner_memory_report() {
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("a current-thread runtime");
    runtime.block_on(owner_memory_report_async());
}

// ---------------------------------------------------------------------------
// Sustained stress report
// ---------------------------------------------------------------------------

/// Independent preview sources that keep reporting live output during the sustained run.
const SUSTAINED_SOURCES: usize = 100;
/// Total preview versions generated per second across every source.
const SUSTAINED_UPDATES_PER_SECOND: usize = 1000;
/// Wall-clock length of the preview window unless `ANYWORK_SUSTAINED_SECONDS` overrides it. The
/// accepted sustained window is three minutes: a hundred real Program sources report a thousand
/// live previews per second for 180 seconds.
const SUSTAINED_SECONDS: u64 = 180;
/// Trials of each insertion or stop variant unless `ANYWORK_SUSTAINED_VARIANT_TRIALS` overrides it.
const SUSTAINED_VARIANT_TRIALS: usize = 100;
/// How often the preview window prints depth, rates, RSS and its counters.
const SUSTAINED_PROGRESS_INTERVAL: Duration = Duration::from_secs(60);
/// How long the old request waits for its first packet before it settles on its own. A round that
/// never steers therefore appears as a missed round instead of a silent timeout.
const SUSTAINED_FIRST_PACKET_WAIT: Duration = Duration::from_secs(30);
/// Upper bound on every wait one round performs.
const SUSTAINED_ROUND_TIMEOUT: Duration = Duration::from_secs(60);
const SUSTAINED_NS_PER_SECOND: u64 = 1_000_000_000;
/// Fixed producer-chosen output identity every preview source reports under.
const SUSTAINED_PREVIEW_PART: &str = "live-preview";
/// Bounded preview body: every accepted replace keeps the live window at exactly this size
/// instead of growing a reliable history record.
const SUSTAINED_PREVIEW_BYTES: usize = 256;
/// Upper bound on confirming the last preview, releasing every source and waiting for their
/// terminal states, the Inbox consumption and the natural end of the Turn.
const SUSTAINED_SETTLE_TIMEOUT: Duration = Duration::from_secs(180);

/// One generated preview version and its bounded body.
#[derive(Debug)]
struct PreviewVersion {
    version: u64,
    text: Arc<str>,
}

/// Builds the bounded preview body of one source version.
fn preview_text(source: usize, version: u64) -> Arc<str> {
    let mut body = format!("source={source} version={version} ");
    while body.len() < SUSTAINED_PREVIEW_BYTES {
        body.push('x');
    }
    assert_eq!(
        body.len(),
        SUSTAINED_PREVIEW_BYTES,
        "the preview body keeps its bounded size"
    );
    Arc::from(body)
}

/// Fixed-size counters of one preview source. Nothing here grows with the number of reports.
#[derive(Debug, Default)]
struct PreviewCounters {
    generated: AtomicU64,
    attempted: AtomicU64,
    enqueued: AtomicU64,
    acked: AtomicU64,
    refused: AtomicU64,
    coalesced: AtomicU64,
    missed_ticks: AtomicU64,
    last_generated_version: AtomicU64,
    last_accepted_version: AtomicU64,
}

/// Fixed-size totals over every preview source of one pressure fixture.
#[derive(Debug, Default, Clone, Copy)]
struct PreviewTotals {
    generated: u64,
    attempted: u64,
    enqueued: u64,
    acked: u64,
    refused: u64,
    coalesced: u64,
    missed_ticks: u64,
    last_generated_version: u64,
    last_accepted_version: u64,
}

/// One live preview source: a real `run_code` Program task owns the call identity and its report
/// pump replaces one fixed part with the newest generated version.
struct PreviewSource {
    index: usize,
    part: Arc<str>,
    counters: PreviewCounters,
    latency: Mutex<LatencyHistogram>,
    watch_tx: watch::Sender<PreviewVersion>,
    access: Mutex<Option<TaskAccess>>,
    task_id: Mutex<Option<String>>,
    release: tokio_util::sync::CancellationToken,
}

impl PreviewSource {
    fn new(index: usize) -> Self {
        let (watch_tx, _) = watch::channel(PreviewVersion {
            version: 0,
            text: preview_text(index, 0),
        });
        Self {
            index,
            part: Arc::from(SUSTAINED_PREVIEW_PART),
            counters: PreviewCounters::default(),
            latency: Mutex::new(LatencyHistogram::new()),
            watch_tx,
            access: Mutex::new(None),
            task_id: Mutex::new(None),
            release: tokio_util::sync::CancellationToken::new(),
        }
    }

    fn access(&self) -> TaskAccess {
        self.access
            .lock()
            .unwrap()
            .clone()
            .expect("the preview Program task access exists after the preparation barrier")
    }

    fn task_id(&self) -> String {
        self.task_id
            .lock()
            .unwrap()
            .clone()
            .expect("the preview Program task identity exists after the preparation barrier")
    }
}

/// The whole preview source set shared by the Program tool, the parent model and the report.
struct PreviewFixture {
    sources: Vec<Arc<PreviewSource>>,
    started: AtomicUsize,
}

impl PreviewFixture {
    fn new(sources: usize) -> Arc<Self> {
        Arc::new(Self {
            sources: (0..sources)
                .map(|index| Arc::new(PreviewSource::new(index)))
                .collect(),
            started: AtomicUsize::new(0),
        })
    }

    fn totals(&self) -> PreviewTotals {
        let mut totals = PreviewTotals::default();
        for source in &self.sources {
            let counters = &source.counters;
            totals.generated += counters.generated.load(Ordering::Relaxed);
            totals.attempted += counters.attempted.load(Ordering::Relaxed);
            totals.enqueued += counters.enqueued.load(Ordering::Relaxed);
            totals.acked += counters.acked.load(Ordering::Relaxed);
            totals.refused += counters.refused.load(Ordering::Relaxed);
            totals.coalesced += counters.coalesced.load(Ordering::Relaxed);
            totals.missed_ticks += counters.missed_ticks.load(Ordering::Relaxed);
            totals.last_generated_version = totals
                .last_generated_version
                .max(counters.last_generated_version.load(Ordering::Relaxed));
            totals.last_accepted_version = totals
                .last_accepted_version
                .max(counters.last_accepted_version.load(Ordering::Relaxed));
        }
        totals
    }
}

/// Merges every source's fixed-size report histogram into one report row.
fn merged_preview_latency(fixture: &PreviewFixture) -> LatencyHistogram {
    let mut merged = LatencyHistogram::new();
    for source in &fixture.sources {
        merged.absorb(&source.latency.lock().unwrap());
    }
    merged
}

/// The real `run_code` Program of one preview source: it publishes its task access, holds the same
/// Turn while the window runs and returns when the report releases every source.
struct PreviewSourceTool {
    fixture: Arc<PreviewFixture>,
}

impl Tool for PreviewSourceTool {
    type Input = OpaquePayload;
    type Context = CallContext;
    type Output = ToolOutput;
    type Error = ToolError;

    fn definition(&self) -> &pl_agent_tool::ToolDefinition {
        crate::native_program::definition()
    }

    async fn execute(
        &self,
        input: OpaquePayload,
        context: CallContext,
    ) -> Result<ToolOutput, ToolError> {
        let arguments: serde_json::Value =
            serde_json::from_str(input.content()).map_err(ToolError::new)?;
        let index = arguments["arguments"]["source"]
            .as_u64()
            .ok_or_else(|| ToolError::new(std::io::Error::other("expected preview source index")))?
            as usize;
        let source = self
            .fixture
            .sources
            .get(index)
            .ok_or_else(|| ToolError::new(std::io::Error::other("unknown preview source")))?;
        let access = context.tasks.clone().expect("Program task access");
        *source.task_id.lock().unwrap() = Some(access.current_task_id().to_owned());
        *source.access.lock().unwrap() = Some(access);
        self.fixture.started.fetch_add(1, Ordering::SeqCst);
        tokio::select! {
            () = source.release.cancelled() => Ok(ToolOutput::json(
                serde_json::json!({"source": index, "released": true})
            )),
            () = context.cancellation.cancelled() => Err(ToolError::new(ThreadError::TaskInterrupted)),
        }
    }
}

/// Registers the preview source `run_code` Program through the shared Program registration. Its
/// default timing leaves the Program a real long-running background call: no artificial wake clock
/// and no timeout.
fn preview_source_program(fixture: Arc<PreviewFixture>) -> Registration {
    crate::native_program::program(PreviewSourceTool { fixture })
}

/// Real watch latest-value coverage: one running Program task reports a bounded preview under one
/// fixed part identity and the consumer only ever reads the newest accepted value from the
/// snapshot, never a replayed delta queue.
async fn preview_watch_updates() {
    let fixture = PreviewFixture::new(1);
    let probe = SustainedProbe::new(Some(Arc::clone(&fixture)));
    let host = support::start(
        "pressure-watch-updates".into(),
        DynModelSession::new(SustainedProvider {
            probe: Arc::clone(&probe),
        }),
    )
    .await
    .expect("the watch updates thread starts");
    host.register_tools(crate::native_program::controls(vec![
        preview_source_program(Arc::clone(&fixture)),
    ]))
    .await
    .expect("the watch source Program registers");
    probe.begin_startup();
    host.submit_input(
        msg("watch-start", "start the watch source"),
        Some(unlimited_driver()),
    )
    .await
    .expect("the watch startup input is accepted");
    wait_counter(
        &fixture.started,
        1,
        SUSTAINED_ROUND_TIMEOUT,
        "the watch source Program task access",
    )
    .await;
    let source = Arc::clone(&fixture.sources[0]);
    let access = source.access();
    let updates = PRESSURE_WATCH_PREVIEW_UPDATES as u64;
    let mut durations = LatencyHistogram::new();
    for version in 1..=updates {
        let started = Instant::now();
        access
            .report_output(ToolProgressUpdate::replace(
                Arc::clone(&source.part),
                preview_text(source.index, version),
            ))
            .await
            .expect("every watch preview update is accepted");
        durations.record(started.elapsed());
    }
    let snapshot = host.snapshot();
    let task_id = source.task_id();
    let progress = snapshot
        .tool_progress
        .get(&task_id)
        .expect("the running watch source keeps its bounded live window");
    let part = progress
        .part(&source.part)
        .expect("the fixed watch part identity exists");
    assert_eq!(
        progress.version(),
        updates,
        "every accepted replace advanced the shared live window once"
    );
    assert_eq!(
        part.version(),
        updates,
        "the fixed part version is the newest accepted update"
    );
    assert_eq!(
        progress.parts().len(),
        1,
        "one fixed identity owns exactly one live part"
    );
    assert_eq!(
        part.len(),
        SUSTAINED_PREVIEW_BYTES,
        "the live window keeps its bounded body"
    );
    assert_eq!(
        part.text(),
        preview_text(source.index, updates).to_string(),
        "the consumer reads the newest preview value"
    );
    histogram_row("watch_updates", "report_to_receipt", &durations, "");
    println!(
        "group=watch_updates summary updates={updates} parts=1 part={} latest_part_version={} bounded_bytes={} latest_value_source=snapshot_latest_progress note=same_source_same_identity_reads_the_newest_preview_only",
        source.part,
        part.version(),
        part.len(),
    );
    source.release.cancel();
    settle_report_thread(&host, SUSTAINED_ROUND_TIMEOUT).await;
    host.close().await.expect("the watch updates thread closes");
}

/// One running source: the stop tokens of its generator and its report pump.
struct PreviewRuntime {
    generation_stop: tokio_util::sync::CancellationToken,
    pump_stop: tokio_util::sync::CancellationToken,
}

/// What finishing one pressure fixture measured, beside its fixed-size totals.
struct PreviewDrain {
    confirm_last: Duration,
    drain: Duration,
    totals: PreviewTotals,
    report_latency: LatencyHistogram,
    pending_inbox_records: usize,
    retained_context_records: usize,
}

/// Which shape the old request of a round takes.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
enum SustainedOldShape {
    /// The old request waits for its first packet and stops when the runtime withdraws it.
    #[default]
    FirstPacket,
    /// The new input wakes a turn parked by an explicit wait tool call.
    WaitTool,
}

/// Which side of one round a request belongs to.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum SustainedRole {
    /// The step that starts every preview source Program.
    Startup,
    /// The request that was already in flight when the measured insertion arrived.
    Old,
    /// Any later request, including the first one that carries the measured input.
    Landing,
}

#[derive(Debug, Default)]
struct SustainedMarks {
    old_pending: bool,
    shape: SustainedOldShape,
    /// When the old provider observed that its request was withdrawn.
    cancel_observed: Option<Instant>,
    /// First execute of a request whose frozen context carries the measured input.
    target_execute: Option<Instant>,
    /// First output of that same request; stays unset when it published nothing.
    target_output: Option<Instant>,
    /// Attempt identity of that first target-carrying request, so the report can prove its step
    /// result really committed instead of guessing from a scheduling delay.
    target_attempt: Option<String>,
    /// How many times the measured input record appears in the newest executed context. A count
    /// instead of a copied identity list keeps the probe independent of the retained history
    /// size, which a long preview window must not duplicate into the report itself.
    target_occurrences: usize,
}

/// Bounded observation of one sustained thread. Only counters and a constant number of
/// timestamps are kept, so a long preview window cannot grow the report itself.
struct SustainedProbe {
    marks: Mutex<SustainedMarks>,
    target: Mutex<String>,
    fixture: Option<Arc<PreviewFixture>>,
    /// Per preview source: whether its own completion report reached the parent model with a
    /// successful terminal status. The snapshot keeps only a bounded tail of terminal task
    /// identities, so per-source success is observed in every frozen request context instead;
    /// this ledger is sized by the source count and never grows with the window length.
    completed: Mutex<Vec<bool>>,
    startup: AtomicBool,
    empty_steps: AtomicUsize,
    prepared: AtomicUsize,
    executed: AtomicUsize,
    cancels: AtomicUsize,
    active: AtomicUsize,
    maximum: AtomicUsize,
}

impl SustainedProbe {
    fn new(fixture: Option<Arc<PreviewFixture>>) -> Arc<Self> {
        let sources = fixture.as_ref().map_or(0, |fixture| fixture.sources.len());
        Arc::new(Self {
            marks: Mutex::new(SustainedMarks::default()),
            target: Mutex::new(String::new()),
            fixture,
            completed: Mutex::new(vec![false; sources]),
            startup: AtomicBool::new(false),
            empty_steps: AtomicUsize::new(0),
            prepared: AtomicUsize::new(0),
            executed: AtomicUsize::new(0),
            cancels: AtomicUsize::new(0),
            active: AtomicUsize::new(0),
            maximum: AtomicUsize::new(0),
        })
    }

    /// The next model step starts every preview source Program.
    fn begin_startup(&self) {
        self.startup.store(true, Ordering::SeqCst);
    }

    /// Starts one round: the next request claim belongs to an old request of this shape.
    fn reset(&self, target: &str, shape: SustainedOldShape, old_pending: bool) {
        *self.marks.lock().unwrap() = SustainedMarks {
            old_pending,
            shape,
            ..SustainedMarks::default()
        };
        *self.target.lock().unwrap() = target.to_owned();
    }

    fn claim(&self) -> (SustainedRole, SustainedOldShape) {
        if self.startup.swap(false, Ordering::SeqCst) {
            return (SustainedRole::Startup, SustainedOldShape::FirstPacket);
        }
        let mut marks = self.marks.lock().unwrap();
        let shape = marks.shape;
        if marks.old_pending {
            marks.old_pending = false;
            (SustainedRole::Old, shape)
        } else {
            (SustainedRole::Landing, shape)
        }
    }

    /// The measured input is recognized by content only: prepares, previews and UI echoes never
    /// carry the frozen record identity.
    fn target_occurrences(&self, context: &ContextSnapshot) -> usize {
        let target = self.target.lock().unwrap();
        if target.is_empty() {
            return 0;
        }
        let record_id = format!("input:{target}");
        context
            .records
            .iter()
            .filter(|record| record.id == record_id)
            .count()
    }

    /// Records each preview source whose own completion report the parent model really saw with a
    /// successful terminal status.
    ///
    /// A finished task leaves `tasks` only after its terminal status and its delivery, while the
    /// snapshot's terminal ledger keeps only its newest bounded tail. One snapshot therefore
    /// cannot prove per-source success for a hundred sources, so every frozen request context is
    /// observed instead and the ledger is sized by the source count, not the window length.
    fn observe_completions(&self, context: &ContextSnapshot) {
        if self.fixture.is_none() {
            return;
        }
        let mut completed = self.completed.lock().unwrap();
        for record in context.records.iter() {
            match &record.source {
                ContextSource::AgentMessage {
                    purpose: any_agent::context::AgentMessageKind::Report,
                    ..
                } => {
                    let Some(ContextContent::Text { text }) = record.content.first() else {
                        continue;
                    };
                    let Ok(event) = serde_json::from_str::<serde_json::Value>(text) else {
                        continue;
                    };
                    if event["event"] != "task_completed"
                        || !event["status"]
                            .as_str()
                            .is_some_and(|status| status.eq_ignore_ascii_case("succeeded"))
                    {
                        continue;
                    }
                    if let Some(index) = event["id"].as_str().and_then(preview_source_index)
                        && index < completed.len()
                    {
                        completed[index] = true;
                    }
                }
                ContextSource::ToolResult { call_id, tool_id } => {
                    let Some(index) = call_id
                        .strip_prefix("preview-source-")
                        .and_then(|index| index.parse::<usize>().ok())
                    else {
                        continue;
                    };
                    let released = record.content.iter().any(|content| {
                        matches!(
                            content,
                            ContextContent::Text { text } if text.contains("\"released\":true")
                        )
                    });
                    if tool_id == "run_code" && released && index < completed.len() {
                        completed[index] = true;
                    }
                }
                _ => {}
            }
        }
    }

    /// Whether every preview source delivered its own successful completion report.
    fn all_sources_completed(&self) -> bool {
        let completed = self.completed.lock().unwrap();
        !completed.is_empty() && completed.iter().all(|source| *source)
    }
}

/// Source index of one preview source task identity, `task:preview-source-{index}`.
fn preview_source_index(task_id: &str) -> Option<usize> {
    task_id.strip_prefix("task:preview-source-")?.parse().ok()
}

/// Counts concurrent provider calls so the report can assert a single owner serializes them.
struct SustainedActive(Arc<SustainedProbe>);

impl Drop for SustainedActive {
    fn drop(&mut self) {
        self.0.active.fetch_sub(1, Ordering::SeqCst);
    }
}

/// The real `run_code` calls one startup step emits: one Program per preview source.
fn preview_source_calls(sources: usize) -> Vec<any_agent::model::ModelToolCall> {
    (0..sources)
        .map(|index| any_agent::model::ModelToolCall {
            call_id: format!("preview-source-{index}"),
            tool_id: "run_code".into(),
            arguments: OpaquePayload::new(
                "application/json",
                1,
                serde_json::json!({
                    "tool": "preview_source",
                    "arguments": {"source": index},
                    "spawn": false,
                })
                .to_string(),
            )
            .expect("valid preview source program arguments"),
            presentation_contract: None,
            rejection: None,
        })
        .collect()
}

struct SustainedProvider {
    probe: Arc<SustainedProbe>,
}

impl ModelSession for SustainedProvider {
    async fn prepare(&mut self, request: ModelRequest) -> Result<PreparedModelCall, ModelError> {
        let probe = Arc::clone(&self.probe);
        probe.prepared.fetch_add(1, Ordering::SeqCst);
        probe.observe_completions(&request.context);
        let (role, shape) = probe.claim();
        Ok(PreparedModelCall::new(async move {
            let active = probe.active.fetch_add(1, Ordering::SeqCst) + 1;
            probe.maximum.fetch_max(active, Ordering::SeqCst);
            let _active = SustainedActive(Arc::clone(&probe));
            probe.executed.fetch_add(1, Ordering::SeqCst);
            if role == SustainedRole::Startup {
                let sources = probe
                    .fixture
                    .as_ref()
                    .expect("the startup step belongs to a preview pressure thread")
                    .sources
                    .len();
                return Ok(response(&request, preview_source_calls(sources)));
            }
            let occurrences = probe.target_occurrences(&request.context);
            let is_target = occurrences > 0;
            {
                let mut marks = probe.marks.lock().unwrap();
                marks.target_occurrences = occurrences;
                if is_target && marks.target_execute.is_none() {
                    marks.target_execute = Some(Instant::now());
                    marks.target_attempt = Some(request.attempt_id.clone());
                }
            }
            match role {
                SustainedRole::Old => match shape {
                    SustainedOldShape::WaitTool => Ok(response(
                        &request,
                        vec![any_agent::model::ModelToolCall {
                            // The thread keeps every earlier wait receipt, so the identity has to
                            // follow the growing context instead of repeating one fixed call id.
                            call_id: format!("sustained-wait-{}", request.context.records.len()),
                            tool_id: "wait".into(),
                            arguments: OpaquePayload::new(
                                "application/json",
                                1,
                                r#"{"delayMs":1000}"#,
                            )
                            .expect("valid wait control payload"),
                            presentation_contract: None,
                            rejection: None,
                        }],
                    )),
                    SustainedOldShape::FirstPacket => tokio::select! {
                        () = request.cancellation.cancelled() => {
                            probe.cancels.fetch_add(1, Ordering::SeqCst);
                            probe.marks.lock().unwrap().cancel_observed = Some(Instant::now());
                            Err(ModelError {
                                context_recovery: None,
                                kind: ModelFailureKind::Cancelled,
                                details: None,
                                usage: Default::default(),
                                source: None,
                            })
                        }
                        () = tokio::time::sleep(SUSTAINED_FIRST_PACKET_WAIT) => {
                            Ok(response(&request, Vec::new()))
                        }
                    },
                },
                SustainedRole::Landing | SustainedRole::Startup => {
                    probe.empty_steps.fetch_add(1, Ordering::SeqCst);
                    publish_steer_output(&request, 1);
                    if is_target {
                        let mut marks = probe.marks.lock().unwrap();
                        if marks.target_output.is_none() {
                            marks.target_output = Some(Instant::now());
                        }
                    }
                    Ok(response(&request, Vec::new()))
                }
            }
        }))
    }

    async fn close(&mut self) -> Result<(), ModelError> {
        Ok(())
    }
}

/// Waits until the Owner publishes a snapshot that satisfies `pred`, within `timeout`.
async fn wait_snapshot(
    host: &AgentHost,
    timeout: Duration,
    what: &str,
    pred: impl Fn(&any_agent::thread::ThreadSnapshot) -> bool,
) {
    let mut updates = host.subscribe();
    if pred(&host.snapshot()) {
        return;
    }
    tokio::time::timeout(timeout, async {
        while let Some(snapshot) = updates.next().await {
            if pred(&snapshot) {
                return;
            }
        }
        panic!("the owner closed before {what}");
    })
    .await
    .unwrap_or_else(|_| panic!("timed out waiting for {what}"));
}

/// Waits for one measured insertion to settle inside preview pressure.
///
/// The window keeps its Program tasks running, so `execution` never becomes `None` and the old
/// "owner has no execution" settle helper can never return inside the pressure window. The settled
/// state is: the request carrying the measured input finished its execute and first output, its
/// step result is committed, and the Owner is back in the inter-step `Waiting` phase with no
/// foreground input left.
async fn settle_preview_trial(
    host: &AgentHost,
    probe: &Arc<SustainedProbe>,
    timeout: Duration,
    what: &str,
) {
    wait_snapshot(host, timeout, what, |snapshot| {
        let marks = probe.marks.lock().unwrap();
        let committed = marks.target_attempt.as_ref().is_some_and(|attempt| {
            snapshot
                .context
                .records
                .contains_id(&format!("{attempt}:output"))
        });
        marks.target_execute.is_some()
            && marks.target_output.is_some()
            && committed
            && snapshot.inputs.is_empty()
            && snapshot
                .execution
                .as_ref()
                .is_some_and(|execution| execution.phase == ExecutionPhase::Waiting)
    })
    .await;
}

/// A live preview pressure fixture: one Thread whose Turn holds every preview source Program.
struct PreviewPressure {
    host: AgentHost,
    probe: Arc<SustainedProbe>,
    fixture: Arc<PreviewFixture>,
    runtimes: Vec<PreviewRuntime>,
    generators: Vec<tokio::task::JoinHandle<()>>,
    pumps: Vec<tokio::task::JoinHandle<()>>,
    started: Instant,
}

impl PreviewPressure {
    /// Starts `sources` real preview Program tasks on a fresh Thread and waits for the preparation
    /// barrier: every source owns its `TaskAccess`, the parent model returned its empty tool calls
    /// and the Owner is back in the inter-step `Waiting` phase. Only then does the clock start.
    async fn start(label: &str, sources: usize, updates_per_second: usize) -> Self {
        let per_source = updates_per_second / sources;
        assert!(
            per_source > 0,
            "every preview source generates at least one version per second"
        );
        let fixture = PreviewFixture::new(sources);
        let probe = SustainedProbe::new(Some(Arc::clone(&fixture)));
        let host = support::start(
            format!("preview-{label}"),
            DynModelSession::new(SustainedProvider {
                probe: Arc::clone(&probe),
            }),
        )
        .await
        .expect("the preview report thread starts");
        host.register_tools(crate::native_program::controls(vec![
            preview_source_program(Arc::clone(&fixture)),
        ]))
        .await
        .expect("the preview source Program registers");
        // Preparation barrier: one startup model step starts every real source Program.
        probe.begin_startup();
        host.submit_input(
            msg("preview-start", "start every preview source"),
            Some(unlimited_driver()),
        )
        .await
        .expect("the preview startup input is accepted");
        wait_counter(
            &fixture.started,
            sources,
            SUSTAINED_ROUND_TIMEOUT,
            "every preview source Program task access",
        )
        .await;
        // The parent model then returns its empty tool calls and the Owner parks between steps
        // while the Programs keep the same Turn open.
        host.submit_input(
            msg("preview-ready", "the preview sources are ready"),
            Some(unlimited_driver()),
        )
        .await
        .expect("the preview ready input is accepted");
        wait_snapshot(
            &host,
            SUSTAINED_ROUND_TIMEOUT,
            "the parent model to return its empty tool calls and park between steps",
            |snapshot| {
                probe.empty_steps.load(Ordering::SeqCst) > 0
                    && snapshot.inputs.is_empty()
                    && snapshot
                        .execution
                        .as_ref()
                        .is_some_and(|execution| execution.phase == ExecutionPhase::Waiting)
            },
        )
        .await;
        let started = Instant::now();
        let interval_ns = SUSTAINED_NS_PER_SECOND / per_source as u64;
        let mut runtimes = Vec::with_capacity(sources);
        let mut generators = Vec::with_capacity(sources);
        let mut pumps = Vec::with_capacity(sources);
        for source in &fixture.sources {
            let source = Arc::clone(source);
            let access = source.access();
            let generation_stop = tokio_util::sync::CancellationToken::new();
            let pump_stop = tokio_util::sync::CancellationToken::new();
            generators.push({
                let source = Arc::clone(&source);
                let stop = generation_stop.clone();
                tokio::spawn(async move {
                    // Absolute deadlines on a monotonic clock: a relative sleep after each
                    // generation would drift with its cost and never reach the target rate.
                    let mut tick = 0_u64;
                    let mut missed = 0_u64;
                    loop {
                        tick += 1;
                        let deadline = started + Duration::from_nanos(interval_ns * tick);
                        if Instant::now() < deadline {
                            tokio::select! {
                                () = stop.cancelled() => break,
                                () = tokio::time::sleep_until(tokio::time::Instant::from_std(deadline)) => {}
                            }
                        } else {
                            // The generator reached this deadline after it had already passed, so
                            // this tick really missed its absolute schedule.
                            missed += 1;
                        }
                        source.counters.generated.fetch_add(1, Ordering::Relaxed);
                        source
                            .counters
                            .last_generated_version
                            .store(tick, Ordering::Relaxed);
                        source.watch_tx.send_replace(PreviewVersion {
                            version: tick,
                            text: preview_text(source.index, tick),
                        });
                    }
                    source.counters.missed_ticks.store(missed, Ordering::Relaxed);
                })
            });
            pumps.push({
                let source = Arc::clone(&source);
                let stop = pump_stop.clone();
                tokio::spawn(async move {
                    let mut receiver = source.watch_tx.subscribe();
                    let mut last_reported = 0_u64;
                    loop {
                        tokio::select! {
                            () = stop.cancelled() => break,
                            changed = receiver.changed() => {
                                if changed.is_err() {
                                    break;
                                }
                            }
                        }
                        // Only the newest value is read; the pump awaits its own receipt before it
                        // reports again, so one source never has two commands in flight and never
                        // spawns per tick.
                        let (version, text) = {
                            let latest = receiver.borrow_and_update();
                            (latest.version, Arc::clone(&latest.text))
                        };
                        if version <= last_reported {
                            continue;
                        }
                        let skipped = version.saturating_sub(last_reported).saturating_sub(1);
                        source
                            .counters
                            .coalesced
                            .fetch_add(skipped, Ordering::Relaxed);
                        last_reported = version;
                        source.counters.attempted.fetch_add(1, Ordering::Relaxed);
                        source.counters.enqueued.fetch_add(1, Ordering::Relaxed);
                        let report_started = Instant::now();
                        match access
                            .report_output(ToolProgressUpdate::replace(
                                Arc::clone(&source.part),
                                Arc::clone(&text),
                            ))
                            .await
                        {
                            Ok(()) => {
                                source
                                    .latency
                                    .lock()
                                    .unwrap()
                                    .record(report_started.elapsed());
                                source.counters.acked.fetch_add(1, Ordering::Relaxed);
                                source
                                    .counters
                                    .last_accepted_version
                                    .store(version, Ordering::Relaxed);
                            }
                            Err(_) => {
                                source.counters.refused.fetch_add(1, Ordering::Relaxed);
                            }
                        }
                    }
                })
            });
            runtimes.push(PreviewRuntime {
                generation_stop,
                pump_stop,
            });
        }
        Self {
            host,
            probe,
            fixture,
            runtimes,
            generators,
            pumps,
            started,
        }
    }

    fn totals(&self) -> PreviewTotals {
        self.fixture.totals()
    }

    /// Stops generation first, confirms every last preview through its own receipt, then releases
    /// every source and waits for their terminal states, the Inbox consumption and the natural end
    /// of the Turn. Confirming and draining are timed separately.
    async fn finish(self) -> PreviewDrain {
        let PreviewPressure {
            host,
            probe,
            fixture,
            runtimes,
            generators,
            pumps,
            ..
        } = self;
        let confirm_started = Instant::now();
        for runtime in &runtimes {
            runtime.generation_stop.cancel();
        }
        for generator in generators {
            generator
                .await
                .expect("a preview source generator task joins");
        }
        // Every source confirms its last generated version through its own report receipt.
        let confirm_deadline = Instant::now() + SUSTAINED_SETTLE_TIMEOUT;
        loop {
            let pending = fixture.sources.iter().any(|source| {
                source
                    .counters
                    .last_accepted_version
                    .load(Ordering::Relaxed)
                    < source
                        .counters
                        .last_generated_version
                        .load(Ordering::Relaxed)
            });
            if !pending {
                break;
            }
            assert!(
                Instant::now() < confirm_deadline,
                "every preview source confirms its last generated version"
            );
            tokio::time::sleep(Duration::from_millis(1)).await;
        }
        let confirm_last = confirm_started.elapsed();
        // The newest accepted value is the single bounded live window of its own running call.
        let snapshot = host.snapshot();
        for source in &fixture.sources {
            let last_generated = source
                .counters
                .last_generated_version
                .load(Ordering::Relaxed);
            if last_generated == 0 {
                continue;
            }
            let task_id = source.task_id();
            let progress = snapshot
                .tool_progress
                .get(&task_id)
                .expect("a running preview source keeps its bounded live window");
            let part = progress
                .part(&source.part)
                .expect("the fixed preview part identity exists");
            assert_eq!(
                part.len(),
                SUSTAINED_PREVIEW_BYTES,
                "the preview body stays bounded"
            );
            assert_eq!(
                part.version(),
                source.counters.acked.load(Ordering::Relaxed),
                "every acknowledged replace advanced the part once"
            );
            assert_eq!(
                part.text(),
                preview_text(source.index, last_generated).to_string(),
                "the newest preview is the last generated version"
            );
        }
        let drain_started = Instant::now();
        for runtime in &runtimes {
            runtime.pump_stop.cancel();
        }
        for pump in pumps {
            pump.await.expect("a preview source report pump joins");
        }
        for source in &fixture.sources {
            source.release.cancel();
        }
        let task_ids: Vec<String> = fixture
            .sources
            .iter()
            .map(|source| source.task_id())
            .collect();
        wait_snapshot(
            &host,
            SUSTAINED_SETTLE_TIMEOUT,
            "every preview source task to finish and deliver its own completion report, the Inbox \
             to drain and the Turn to end",
            |snapshot| {
                // A finished task leaves the live map only after its terminal status and its
                // delivery to model context, so no live preview task means nothing is still owed.
                // The terminal ledger keeps only its newest bounded tail, so per-source success is
                // proven by the completion report each source delivered to the parent model.
                !task_ids
                    .iter()
                    .any(|task_id| snapshot.tasks.contains_key(task_id))
                    && snapshot
                        .terminal_tasks
                        .iter()
                        .filter(|task| task_ids.contains(&task.id))
                        .all(|task| task.status == TaskStatus::Succeeded)
                    && probe.all_sources_completed()
                    && snapshot.inbox.is_empty()
                    && snapshot.inputs.is_empty()
                    && snapshot.execution.is_none()
            },
        )
        .await;
        let drain = drain_started.elapsed();
        let totals = fixture.totals();
        let report_latency = merged_preview_latency(&fixture);
        let snapshot = host.snapshot();
        assert!(
            probe.all_sources_completed(),
            "every preview source delivered its own successful completion report"
        );
        assert!(
            !task_ids
                .iter()
                .any(|task_id| snapshot.tasks.contains_key(task_id)),
            "no preview source task is still live or owes its result"
        );
        assert_eq!(
            totals.refused, 0,
            "every preview report was accepted while its source task ran"
        );
        assert!(
            snapshot
                .turns
                .iter()
                .all(|turn| !matches!(turn.state, TurnState::Running)),
            "the preview Turn ends naturally after every source is released"
        );
        let pending_inbox_records = snapshot.inbox.len();
        let retained_context_records = snapshot.context.records.len();
        host.close()
            .await
            .expect("the preview report thread closes");
        PreviewDrain {
            confirm_last,
            drain,
            totals,
            report_latency,
            pending_inbox_records,
            retained_context_records,
        }
    }

    /// Closes an interrupted pressure thread: a stop already withdrew its Turn, so this only
    /// stops the local generators and pumps, releases the sources and waits for the Thread to
    /// close.
    async fn abort(self) -> PreviewTotals {
        let PreviewPressure {
            host,
            fixture,
            runtimes,
            generators,
            pumps,
            ..
        } = self;
        for runtime in &runtimes {
            runtime.generation_stop.cancel();
            runtime.pump_stop.cancel();
        }
        for source in &fixture.sources {
            source.release.cancel();
        }
        for generator in generators {
            generator
                .await
                .expect("a preview source generator task joins");
        }
        for pump in pumps {
            pump.await.expect("a preview source report pump joins");
        }
        let totals = fixture.totals();
        host.close()
            .await
            .expect("the preview pressure thread closes");
        totals
    }
}

/// One measured insertion trial: every timestamp is relative to the T0 taken right before the
/// measured input was submitted.
#[derive(Debug, Default)]
struct SustainedTrial {
    accept: Option<Duration>,
    cancel: Option<Duration>,
    execute: Option<Duration>,
    output: Option<Duration>,
    lost: usize,
    duplicate: usize,
    max_concurrency: usize,
    /// Cumulative requests and cancellations of the observed thread at the end of the round.
    requests: usize,
    cancels: usize,
    prepared: usize,
}

/// Fixed-size aggregation of one sustained group.
#[derive(Debug, Default)]
struct SustainedSamples {
    accept: LatencyHistogram,
    cancel: LatencyHistogram,
    execute: LatencyHistogram,
    output: LatencyHistogram,
    rounds: u64,
    missed_rounds: u64,
    requests: u64,
    cancels: u64,
    prepared: u64,
    lost: u64,
    duplicate: u64,
    max_concurrency: usize,
}

impl SustainedSamples {
    fn absorb(&mut self, trial: SustainedTrial) {
        if let Some(value) = trial.accept {
            self.accept.record(value);
        }
        if let Some(value) = trial.cancel {
            self.cancel.record(value);
        }
        if let Some(value) = trial.execute {
            self.execute.record(value);
        }
        if let Some(value) = trial.output {
            self.output.record(value);
        }
        self.rounds += 1;
        self.requests = self.requests.max(trial.requests as u64);
        self.cancels = self.cancels.max(trial.cancels as u64);
        self.prepared = self.prepared.max(trial.prepared as u64);
        self.lost += trial.lost as u64;
        self.duplicate += trial.duplicate as u64;
        self.max_concurrency = self.max_concurrency.max(trial.max_concurrency);
    }
}

/// One insertion trial: the old request waits for its first packet or parks on the explicit wait
/// tool, the measured input arrives and the next admitted request carries it.
async fn sustained_trial(
    host: AgentHost,
    probe: Arc<SustainedProbe>,
    index: u64,
    target: String,
    shape: SustainedOldShape,
) -> SustainedTrial {
    probe.reset(&target, shape, true);
    let base = format!("sustained-base-{index}");
    let executed_before = probe.executed.load(Ordering::SeqCst);
    host.submit_input(msg(&base, "sustained base"), Some(unlimited_driver()))
        .await
        .expect("the sustained base input is accepted");
    // T0 is taken only once the old request really reached its execute, otherwise the round would
    // measure the fixture's own start-up instead of the insertion.
    wait_counter(
        &probe.executed,
        executed_before + 1,
        SUSTAINED_ROUND_TIMEOUT,
        "the sustained old request execute",
    )
    .await;
    let t0 = Instant::now();
    let receipt = host
        .submit_input(msg(&target, "sustained target"), Some(unlimited_driver()))
        .await
        .expect("the sustained target input is accepted");
    assert_eq!(receipt.state, InputState::Pending);
    let t1 = Instant::now();
    settle_preview_trial(
        &host,
        &probe,
        SUSTAINED_ROUND_TIMEOUT,
        "the sustained trial settles between steps",
    )
    .await;

    let (cancel_observed, target_execute, target_output, occurrences) = {
        let marks = probe.marks.lock().unwrap();
        (
            marks.cancel_observed,
            marks.target_execute,
            marks.target_output,
            marks.target_occurrences,
        )
    };
    SustainedTrial {
        accept: Some(t1.saturating_duration_since(t0)),
        cancel: cancel_observed.map(|at| at.saturating_duration_since(t0)),
        execute: target_execute.map(|at| at.saturating_duration_since(t0)),
        output: target_output.map(|at| at.saturating_duration_since(t0)),
        lost: usize::from(occurrences == 0),
        duplicate: usize::from(occurrences > 1),
        max_concurrency: probe.maximum.load(Ordering::SeqCst),
        requests: probe.executed.load(Ordering::SeqCst),
        cancels: probe.cancels.load(Ordering::SeqCst),
        prepared: probe.prepared.load(Ordering::SeqCst),
    }
}

/// Prints one preview window sample row and keeps the interval it measured.
///
/// The same row is printed at every [`SUSTAINED_PROGRESS_INTERVAL`] boundary and once more when the
/// window closes, before production stops, so the last interval of the window is reported too. The
/// window throughput therefore always has a window-only denominator: the closing sample is taken
/// before the last trial is awaited and before the drain starts.
struct PreviewSampler {
    sources: usize,
    window_started: Instant,
    last_sample: Instant,
    index: u64,
    reported_generated: u64,
}

impl PreviewSampler {
    fn new(sources: usize, window_started: Instant) -> Self {
        Self {
            sources,
            window_started,
            last_sample: window_started,
            index: 0,
            reported_generated: 0,
        }
    }

    /// Prints one sample row for the elapsed window and returns its sampled totals.
    fn sample(
        &mut self,
        window_end: bool,
        pressure: &PreviewPressure,
        probe: &Arc<SustainedProbe>,
        host: &AgentHost,
        trials: u64,
        missed_rounds: u64,
    ) -> PreviewTotals {
        let totals = pressure.totals();
        let delta = totals.generated.saturating_sub(self.reported_generated);
        self.reported_generated = totals.generated;
        let now = Instant::now();
        let elapsed_s = now
            .saturating_duration_since(self.window_started)
            .as_secs_f64();
        let interval_s = now
            .saturating_duration_since(self.last_sample)
            .as_secs_f64()
            .max(f64::EPSILON);
        self.last_sample = now;
        let rate = delta as f64 / interval_s;
        let snapshot = host.snapshot();
        let (rss, hwm) = process_memory_bytes().unwrap_or((0, 0));
        let requests = probe.executed.load(Ordering::SeqCst);
        let cancels = probe.cancels.load(Ordering::SeqCst);
        println!(
            "group=preview_sustained minute={} elapsed_s={elapsed_s:.0} window_end={window_end} sources={} preview_versions_generated={} preview_versions_this_minute={delta} preview_versions_per_second={rate:.1} reports_attempted={} reports_enqueued={} reports_acked={} previews_coalesced={} pending_inbox_records={} pending_inputs={} retained_context_records={} rss_mib={:.2} hwm_mib={:.2} requests={requests} cancels={cancels} trials={trials} missed_rounds={missed_rounds}",
            self.index,
            self.sources,
            totals.generated,
            totals.attempted,
            totals.enqueued,
            totals.acked,
            totals.coalesced,
            snapshot.inbox.len(),
            snapshot.inputs.len(),
            snapshot.context.records.len(),
            mib(rss),
            mib(hwm),
        );
        self.index += 1;
        totals
    }
}

/// Runs the preview window: many real report Programs keep reporting bounded live previews while
/// one cooperative first-packet insertion trial runs every second. A tick that arrives while the
/// previous trial is still unfinished is counted as a missed round instead of overlapping it.
///
/// The window is half-open, so `seconds` seconds of window schedule `seconds - 1` trial ticks
/// (`t = 1 ..= seconds - 1`) and the report names that planned count. Throughput is taken from the
/// closing sample of the window alone; the last trial still in flight when the window closes, the
/// last acknowledgement confirmation and the drain are timed apart and never divided into the
/// window's seconds.
async fn preview_sustained(
    sources: usize,
    seconds: u64,
    updates_per_second: usize,
    ledger: &mut ThresholdLedger,
) {
    let pressure = PreviewPressure::start("sustained", sources, updates_per_second).await;
    let host = pressure.host.clone();
    let probe = Arc::clone(&pressure.probe);
    let window_started = pressure.started;
    let window_end = window_started + Duration::from_secs(seconds);
    let planned_trials = seconds.saturating_sub(1);
    let mut sampler = PreviewSampler::new(sources, window_started);
    let mut samples = SustainedSamples::default();
    let mut pending: Option<tokio::task::JoinHandle<SustainedTrial>> = None;
    let mut tick = 0_u64;
    let mut next_report = window_started + SUSTAINED_PROGRESS_INTERVAL;
    loop {
        let scheduled = window_started + Duration::from_secs(tick + 1);
        let wake = scheduled.min(window_end);
        if Instant::now() < wake {
            tokio::time::sleep_until(tokio::time::Instant::from_std(wake)).await;
        }
        if Instant::now() >= window_end {
            break;
        }
        tick += 1;
        let previous_finished = pending
            .as_ref()
            .is_none_or(tokio::task::JoinHandle::is_finished);
        if previous_finished {
            if let Some(handle) = pending.take() {
                let trial = handle.await.expect("the preview trial task finished");
                samples.absorb(trial);
            }
            let target = format!("preview-target-{tick}");
            pending = Some(tokio::spawn(sustained_trial(
                host.clone(),
                Arc::clone(&probe),
                tick,
                target,
                SustainedOldShape::FirstPacket,
            )));
        } else {
            samples.missed_rounds += 1;
        }
        if Instant::now() >= next_report {
            sampler.sample(
                false,
                &pressure,
                &probe,
                &host,
                samples.rounds,
                samples.missed_rounds,
            );
            next_report += SUSTAINED_PROGRESS_INTERVAL;
        }
    }
    // The window closes here. The closing sample is taken while production still runs, so the
    // window row and the window throughput cover exactly the window and never the drain.
    let window_closed_at = Instant::now();
    let window_totals = sampler.sample(
        true,
        &pressure,
        &probe,
        &host,
        samples.rounds,
        samples.missed_rounds,
    );
    // The last trial of the window still owes its outcome.
    let final_trial_started = Instant::now();
    if let Some(handle) = pending.take() {
        let trial = handle.await.expect("the preview trial task finished");
        samples.absorb(trial);
    }
    let final_trial = final_trial_started.elapsed();
    let drain = pressure.finish().await;
    let after_window = window_closed_at.elapsed();
    let totals = drain.totals;
    let window_elapsed = window_closed_at.saturating_duration_since(window_started);
    let seconds_elapsed = window_elapsed.as_secs_f64().max(f64::EPSILON);
    let per_second = window_totals.generated as f64 / seconds_elapsed;
    let enqueued_per_second = window_totals.enqueued as f64 / seconds_elapsed;
    let acked_per_second = window_totals.acked as f64 / seconds_elapsed;
    histogram_row(
        "preview_sustained",
        "report_to_ack",
        &drain.report_latency,
        "",
    );
    histogram_row("preview_sustained", "T1_minus_T0", &samples.accept, "");
    histogram_row("preview_sustained", "Tc_minus_T0", &samples.cancel, "");
    histogram_row("preview_sustained", "T2_minus_T0", &samples.execute, "");
    histogram_row("preview_sustained", "T3_minus_T0", &samples.output, "");
    println!(
        "group=preview_sustained summary planned_trials={planned_trials} window_elapsed_s={:.1} sources={sources} updates_per_second_target={updates_per_second} preview_versions_generated={} preview_versions_per_second={per_second:.1} reports_attempted={} reports_enqueued={} reports_acked={} enqueued_per_second={enqueued_per_second:.1} acked_per_second={acked_per_second:.1} previews_coalesced={} missed_ticks={} report_refused={} last_generated_version={} last_accepted_version={} trials={} missed_rounds={} prepared={} requests={} cancels={} lost={} duplicate={} max_concurrency={} final_preview_versions_generated={} final_reports_acked={} final_trial_ms={:.3} confirm_last_ms={:.3} drain_ms={:.3} after_window_ms={:.3} pending_inbox_records={} retained_context_records={} note=window_counters_divide_only_by_the_window_and_the_last_trial_the_last_ack_confirmation_and_the_drain_are_reported_apart",
        window_elapsed.as_secs_f64(),
        window_totals.generated,
        window_totals.attempted,
        window_totals.enqueued,
        window_totals.acked,
        window_totals.coalesced,
        window_totals.missed_ticks,
        window_totals.refused,
        window_totals.last_generated_version,
        window_totals.last_accepted_version,
        samples.rounds,
        samples.missed_rounds,
        samples.prepared,
        samples.requests,
        samples.cancels,
        samples.lost,
        samples.duplicate,
        samples.max_concurrency,
        totals.generated,
        totals.acked,
        final_trial.as_secs_f64() * 1000.0,
        drain.confirm_last.as_secs_f64() * 1000.0,
        drain.drain.as_secs_f64() * 1000.0,
        after_window.as_secs_f64() * 1000.0,
        drain.pending_inbox_records,
        drain.retained_context_records,
    );

    // A required metric may only be N/A where its event does not exist. In this window every
    // trial has a receipt, an execute and a cancellation of the withdrawn old request.
    assert_eq!(
        samples.rounds + samples.missed_rounds,
        planned_trials,
        "every planned trial tick either ran its trial or was counted as missed"
    );
    assert_eq!(
        samples.accept.count, samples.rounds,
        "every preview trial reports its receipt"
    );
    assert_eq!(
        samples.execute.count, samples.rounds,
        "every preview trial reaches an execute that carries the measured input"
    );
    assert_eq!(
        samples.cancel.count, samples.rounds,
        "every preview trial withdraws its old request"
    );
    assert_eq!(samples.lost, 0, "a preview trial lost its context record");
    assert_eq!(
        samples.duplicate, 0,
        "a preview trial consumed its context record twice"
    );
    assert_eq!(
        samples.max_concurrency, 1,
        "the preview thread ran two provider requests at once"
    );
    assert_eq!(
        totals.refused, 0,
        "every preview report was accepted while its source task ran"
    );
    assert!(
        totals.generated > 0,
        "the preview window generated at least one version"
    );
    if samples.cancels < samples.rounds {
        println!(
            "group=preview_sustained warning=cancellations_below_trials trials={} cancels={}",
            samples.rounds, samples.cancels
        );
    }
    ledger.check(
        "preview_sustained/T1_p95",
        Duration::from_millis(30),
        samples.accept.percentile_ns(0.95),
        true,
    );
    ledger.check(
        "preview_sustained/T1_p99",
        Duration::from_millis(100),
        samples.accept.percentile_ns(0.99),
        true,
    );
    ledger.check(
        "preview_sustained/T2_p95",
        Duration::from_millis(100),
        samples.execute.percentile_ns(0.95),
        true,
    );
    ledger.check(
        "preview_sustained/T2_p99",
        Duration::from_millis(250),
        samples.execute.percentile_ns(0.99),
        true,
    );
    ledger.check(
        "preview_sustained/Tc_p95",
        Duration::from_millis(100),
        samples.cancel.percentile_ns(0.95),
        true,
    );
}

/// Explicit wait backoff variant: every round parks the old request on the explicit `wait` tool
/// call and measures how long an insertion needs to reach the execute that carries it.
///
/// An explicit timer proves the wall-clock backoff and its own cancellation path only; it never
/// exercises the automatic suspension the Thread really uses between steps, which `auto_wait_steer`
/// measures separately.
async fn explicit_wait_backoff(iterations: usize, ledger: &mut ThresholdLedger) {
    let mut accept = LatencyHistogram::new();
    let mut execute = LatencyHistogram::new();
    let mut output = LatencyHistogram::new();
    let mut requests = 0_usize;
    let mut lost = 0_usize;
    let mut duplicate = 0_usize;
    let mut max_concurrency = 0_usize;
    for iteration in 0..iterations {
        let probe = SustainedProbe::new(None);
        let host = support::start(
            format!("explicit-wait-backoff-{iteration}"),
            DynModelSession::new(SustainedProvider {
                probe: Arc::clone(&probe),
            }),
        )
        .await
        .expect("the explicit wait backoff thread starts");
        let target = format!("explicit-wait-target-{iteration}");
        probe.reset(&target, SustainedOldShape::WaitTool, true);
        host.submit_input(
            msg(&format!("explicit-wait-base-{iteration}"), "backoff base"),
            Some(unlimited_driver()),
        )
        .await
        .expect("the backoff base input is accepted");
        wait_execution_phase(&host, ExecutionPhase::Waiting, Duration::from_secs(10)).await;
        let t0 = Instant::now();
        let receipt = host
            .submit_input(msg(&target, "backoff target"), Some(unlimited_driver()))
            .await
            .expect("the backoff target input is accepted");
        assert_eq!(receipt.state, InputState::Pending);
        let t1 = Instant::now();
        settle_report_thread(&host, SUSTAINED_ROUND_TIMEOUT).await;
        let (target_execute, target_output, occurrences) = {
            let marks = probe.marks.lock().unwrap();
            (
                marks.target_execute,
                marks.target_output,
                marks.target_occurrences,
            )
        };
        accept.record(t1.saturating_duration_since(t0));
        if let Some(at) = target_execute {
            execute.record(at.saturating_duration_since(t0));
        }
        if let Some(at) = target_output {
            output.record(at.saturating_duration_since(t0));
        }
        if occurrences == 0 {
            lost += 1;
        }
        if occurrences > 1 {
            duplicate += 1;
        }
        requests = requests.max(probe.executed.load(Ordering::SeqCst));
        max_concurrency = max_concurrency.max(probe.maximum.load(Ordering::SeqCst));
        host.close().await.expect("the backoff thread closes");
    }
    histogram_row("explicit_wait_backoff", "T1_minus_T0", &accept, "");
    histogram_row("explicit_wait_backoff", "T2_minus_T0", &execute, "");
    histogram_row("explicit_wait_backoff", "T3_minus_T0", &output, "");
    println!(
        "group=explicit_wait_backoff summary trials={iterations} requests={requests} lost={lost} duplicate={duplicate} max_concurrency={max_concurrency} history=fresh_thread_per_round note=explicit_wait_timer_only_it_cannot_replace_the_automatic_suspension"
    );
    assert_eq!(
        accept.count, iterations as u64,
        "every backoff round reports its receipt"
    );
    assert_eq!(
        execute.count, iterations as u64,
        "every backoff round reaches its execute"
    );
    assert_eq!(lost, 0, "a backoff round lost its measured input");
    assert_eq!(
        duplicate, 0,
        "a backoff round consumed its measured input twice"
    );
    assert_eq!(
        max_concurrency, 1,
        "the backoff thread ran two provider requests at once"
    );
    ledger.check(
        "explicit_wait_backoff/T2_p95",
        Duration::from_millis(30),
        execute.percentile_ns(0.95),
        true,
    );
}

/// Which real automatic suspension keeps the Turn open without an explicit wait tool.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum AutoWaitShape {
    /// A host-owned wake lease keeps the Turn parked between steps.
    LeaseOnly,
    /// A real running Program task keeps the same Turn open.
    ProgramSuspend,
}

impl AutoWaitShape {
    fn name(self) -> &'static str {
        match self {
            Self::LeaseOnly => "lease_only",
            Self::ProgramSuspend => "program_suspend",
        }
    }
}

/// Automatic wait insertion variant: the Owner parks in `Waiting` because of a real wake source
/// instead of an explicit wait tool, and the measured input has to reach the next execute that
/// carries it. No old provider request exists to withdraw, so `Tc` only prints `N/A` when the round
/// really observed no cancellation event.
async fn auto_wait_steer(shape: AutoWaitShape, iterations: usize, ledger: &mut ThresholdLedger) {
    let label = shape.name();
    let mut accept = LatencyHistogram::new();
    let mut cancel = LatencyHistogram::new();
    let mut execute = LatencyHistogram::new();
    let mut output = LatencyHistogram::new();
    let mut cancelled_rounds = 0_usize;
    let mut lost = 0_usize;
    let mut duplicate = 0_usize;
    let mut requests = 0_usize;
    let mut max_concurrency = 0_usize;
    for iteration in 0..iterations {
        let fixture = match shape {
            AutoWaitShape::LeaseOnly => None,
            AutoWaitShape::ProgramSuspend => Some(PreviewFixture::new(1)),
        };
        let probe = SustainedProbe::new(fixture.clone());
        let host = support::start(
            format!("auto-wait-{label}-{iteration}"),
            DynModelSession::new(SustainedProvider {
                probe: Arc::clone(&probe),
            }),
        )
        .await
        .expect("the automatic wait thread starts");
        if let Some(fixture) = &fixture {
            host.register_tools(crate::native_program::controls(vec![
                preview_source_program(Arc::clone(fixture)),
            ]))
            .await
            .expect("the automatic wait Program registers");
        }
        let lease = match shape {
            AutoWaitShape::LeaseOnly => Some(
                host.acquire_wake_lease("auto-wait")
                    .expect("the wake lease is issued"),
            ),
            AutoWaitShape::ProgramSuspend => {
                probe.begin_startup();
                None
            }
        };
        host.submit_input(
            msg(&format!("auto-wait-base-{iteration}"), "auto wait base"),
            Some(unlimited_driver()),
        )
        .await
        .expect("the automatic wait base input is accepted");
        if let Some(fixture) = &fixture {
            wait_counter(
                &fixture.started,
                1,
                SUSTAINED_ROUND_TIMEOUT,
                "the automatic wait Program task access",
            )
            .await;
        }
        wait_snapshot(
            &host,
            SUSTAINED_ROUND_TIMEOUT,
            "the Owner to park in Waiting between steps",
            |snapshot| {
                snapshot.inputs.is_empty()
                    && snapshot
                        .execution
                        .as_ref()
                        .is_some_and(|execution| execution.phase == ExecutionPhase::Waiting)
            },
        )
        .await;
        let target = format!("auto-wait-target-{iteration}");
        probe.reset(&target, SustainedOldShape::FirstPacket, false);
        let t0 = Instant::now();
        let receipt = host
            .submit_input(msg(&target, "auto wait target"), Some(unlimited_driver()))
            .await
            .expect("the automatic wait target input is accepted");
        assert_eq!(receipt.state, InputState::Pending);
        let t1 = Instant::now();
        settle_preview_trial(
            &host,
            &probe,
            SUSTAINED_ROUND_TIMEOUT,
            "the automatic wait insertion settles",
        )
        .await;
        let (cancel_observed, target_execute, target_output, occurrences) = {
            let marks = probe.marks.lock().unwrap();
            (
                marks.cancel_observed,
                marks.target_execute,
                marks.target_output,
                marks.target_occurrences,
            )
        };
        accept.record(t1.saturating_duration_since(t0));
        if let Some(at) = target_execute {
            execute.record(at.saturating_duration_since(t0));
        }
        if let Some(at) = target_output {
            output.record(at.saturating_duration_since(t0));
        }
        if let Some(at) = cancel_observed {
            cancelled_rounds += 1;
            cancel.record(at.saturating_duration_since(t0));
        }
        if occurrences == 0 {
            lost += 1;
        }
        if occurrences > 1 {
            duplicate += 1;
        }
        requests = requests.max(probe.executed.load(Ordering::SeqCst));
        max_concurrency = max_concurrency.max(probe.maximum.load(Ordering::SeqCst));
        assert_eq!(
            probe.cancels.load(Ordering::SeqCst),
            0,
            "an automatic wait insertion withdraws no provider request"
        );
        drop(lease);
        if let Some(fixture) = &fixture {
            fixture.sources[0].release.cancel();
        }
        settle_report_thread(&host, SUSTAINED_ROUND_TIMEOUT).await;
        host.close()
            .await
            .expect("the automatic wait thread closes");
    }
    let group = format!("auto_wait_steer_{label}");
    histogram_row(&group, "T1_minus_T0", &accept, "");
    histogram_row(
        &group,
        "Tc_minus_T0",
        &cancel,
        " note=N/A_only_because_no_cancellation_event_exists",
    );
    histogram_row(&group, "T2_minus_T0", &execute, "");
    histogram_row(&group, "T3_minus_T0", &output, "");
    println!(
        "group={group} summary trials={iterations} shape={label} requests={requests} cancelled_rounds={cancelled_rounds} lost={lost} duplicate={duplicate} max_concurrency={max_concurrency} history=fresh_thread_per_round note=automatic_suspension_not_an_explicit_wait_tool"
    );
    assert_eq!(
        accept.count, iterations as u64,
        "{label} automatic wait round reports its receipt"
    );
    assert_eq!(
        execute.count, iterations as u64,
        "{label} automatic wait round reaches its execute"
    );
    assert_eq!(
        output.count, iterations as u64,
        "{label} automatic wait round publishes its first output"
    );
    assert_eq!(
        cancelled_rounds, 0,
        "{label} automatic wait insertion cancels no old request"
    );
    assert_eq!(
        lost, 0,
        "{label} automatic wait round lost its measured input"
    );
    assert_eq!(
        duplicate, 0,
        "{label} automatic wait round consumed its measured input twice"
    );
    assert_eq!(
        max_concurrency, 1,
        "{label} automatic wait thread ran two provider requests at once"
    );
    ledger.check(
        &format!("{group}/T2_p95"),
        Duration::from_millis(30),
        execute.percentile_ns(0.95),
        true,
    );
}

/// Insertion into a waiting turn under preview pressure. The real preview Program sources
/// keep reporting while every round parks the old request on the explicit `wait` tool call and
/// measures how long an insertion needs to reach the execute that carries it.
async fn sustained_join_next_pressure(
    sources: usize,
    updates_per_second: usize,
    iterations: usize,
    ledger: &mut ThresholdLedger,
) {
    let pressure = PreviewPressure::start("join-next", sources, updates_per_second).await;
    let host = pressure.host.clone();
    let probe = Arc::clone(&pressure.probe);
    let mut accept = LatencyHistogram::new();
    let mut execute = LatencyHistogram::new();
    let mut output = LatencyHistogram::new();
    let mut lost = 0_usize;
    let mut duplicate = 0_usize;
    let mut max_concurrency = 0_usize;
    let mut requests = 0_usize;
    for iteration in 0..iterations {
        let target = format!("join-next-target-{iteration}");
        let trial = sustained_trial(
            host.clone(),
            Arc::clone(&probe),
            iteration as u64,
            target,
            SustainedOldShape::WaitTool,
        )
        .await;
        if let Some(value) = trial.accept {
            accept.record(value);
        }
        if let Some(value) = trial.execute {
            execute.record(value);
        }
        if let Some(value) = trial.output {
            output.record(value);
        }
        lost += trial.lost;
        duplicate += trial.duplicate;
        max_concurrency = max_concurrency.max(trial.max_concurrency);
        requests = requests.max(trial.requests);
    }
    let drain = pressure.finish().await;
    histogram_row("join_next", "T1_minus_T0", &accept, "");
    histogram_row("join_next", "T2_minus_T0", &execute, "");
    histogram_row("join_next", "T3_minus_T0", &output, "");
    println!(
        "group=join_next summary trials={iterations} sources={sources} requests={requests} lost={lost} duplicate={duplicate} max_concurrency={max_concurrency} preview_reports_acked={} confirm_last_ms={:.3} drain_ms={:.3} history=one_pressure_thread_for_every_round",
        drain.totals.acked,
        drain.confirm_last.as_secs_f64() * 1000.0,
        drain.drain.as_secs_f64() * 1000.0,
    );
    assert_eq!(
        accept.count, iterations as u64,
        "every join round reports its receipt"
    );
    assert_eq!(
        execute.count, iterations as u64,
        "every join round reaches its execute"
    );
    assert_eq!(lost, 0, "a join round lost its measured input");
    assert_eq!(
        duplicate, 0,
        "a join round consumed its measured input twice"
    );
    assert_eq!(
        max_concurrency, 1,
        "the join thread ran two provider requests at once"
    );
    assert_eq!(
        drain.totals.refused, 0,
        "every pressure preview report was accepted while the join rounds ran"
    );
    ledger.check(
        "join_next/T2_p95",
        Duration::from_millis(30),
        execute.percentile_ns(0.95),
        true,
    );
}

/// Which stop path one round measures.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum SustainedStop {
    /// `interrupt_turn` names the running Turn and answers its acceptance.
    Turn,
    /// `interrupt()` withdraws the active execution generation without a receipt.
    Interrupt,
}

/// Targeted stop variant under actual preview pressure: real preview Program sources report while
/// the old request waits for its first packet, then the report stops its Turn and measures both the
/// confirmation and the moment the provider observes the withdrawal.
async fn sustained_stop_variant(
    stop: SustainedStop,
    sources: usize,
    updates_per_second: usize,
    iterations: usize,
    ledger: &mut ThresholdLedger,
) {
    let label = match stop {
        SustainedStop::Turn => "interrupt_turn",
        SustainedStop::Interrupt => "direct_interrupt",
    };
    let mut confirm = LatencyHistogram::new();
    let mut provider_stop = LatencyHistogram::new();
    let mut observed_cancels = 0_u64;
    let mut max_concurrency = 0_usize;
    let mut pressure_reports = 0_u64;
    for iteration in 0..iterations {
        let pressure = PreviewPressure::start(label, sources, updates_per_second).await;
        let host = pressure.host.clone();
        let probe = Arc::clone(&pressure.probe);
        probe.reset("", SustainedOldShape::FirstPacket, true);
        let executed_before = probe.executed.load(Ordering::SeqCst);
        host.submit_input(
            msg(&format!("sustained-stop-base-{iteration}"), "stop base"),
            Some(unlimited_driver()),
        )
        .await
        .expect("the stop base input is accepted");
        wait_counter(
            &probe.executed,
            executed_before + 1,
            SUSTAINED_ROUND_TIMEOUT,
            "the stop old request execute",
        )
        .await;
        // The stop is measured under live preview pressure: at least one source confirms its
        // preview receipt while the old request still waits for its first packet.
        let pressure_deadline = Instant::now() + SUSTAINED_ROUND_TIMEOUT;
        while pressure.totals().acked == 0 {
            assert!(
                Instant::now() < pressure_deadline,
                "a preview source confirms a report while {label} waits to stop"
            );
            tokio::time::sleep(Duration::from_millis(1)).await;
        }
        let (started_at, confirm_at) = match stop {
            SustainedStop::Turn => {
                let running = host
                    .snapshot()
                    .turns
                    .iter()
                    .rev()
                    .find(|turn| turn.state == TurnState::Running)
                    .map(|turn| turn.turn_id.clone());
                let started_at = Instant::now();
                let accepted = host
                    .interrupt_turn(running)
                    .await
                    .expect("the targeted turn stop is answered");
                let confirm_at = Instant::now();
                assert!(accepted, "the running Turn is stopped by its own identity");
                (started_at, confirm_at)
            }
            SustainedStop::Interrupt => {
                let started_at = Instant::now();
                assert!(
                    host.interrupt(),
                    "the active execution generation is withdrawn"
                );
                (started_at, started_at)
            }
        };
        if stop == SustainedStop::Turn {
            confirm.record(confirm_at.saturating_duration_since(started_at));
        }
        let deadline = Instant::now() + SUSTAINED_ROUND_TIMEOUT;
        let observed = loop {
            let observed = probe.marks.lock().unwrap().cancel_observed;
            if let Some(observed) = observed {
                break observed;
            }
            assert!(
                Instant::now() < deadline,
                "the provider observes the stop of {label}"
            );
            tokio::time::sleep(Duration::from_millis(1)).await;
        };
        provider_stop.record(observed.saturating_duration_since(started_at));
        observed_cancels += probe.cancels.load(Ordering::SeqCst) as u64;
        max_concurrency = max_concurrency.max(probe.maximum.load(Ordering::SeqCst));
        let totals = pressure.abort().await;
        pressure_reports += totals.acked;
    }
    if stop == SustainedStop::Turn {
        histogram_row(label, "start_to_confirm", &confirm, "");
    }
    histogram_row(label, "start_to_provider_stop", &provider_stop, "");
    println!(
        "group={label} summary trials={iterations} sources={sources} preview_reports_acked={pressure_reports} provider_cancels={observed_cancels} max_concurrency={max_concurrency} history=fresh_pressure_thread_per_round"
    );
    assert_eq!(
        provider_stop.count, iterations as u64,
        "every stop round reaches the provider"
    );
    assert_eq!(
        observed_cancels, iterations as u64,
        "every stop round cancels its old request exactly once"
    );
    assert_eq!(
        max_concurrency, 1,
        "the stop thread ran two provider requests at once"
    );
    if stop == SustainedStop::Turn {
        ledger.check(
            &format!("{label}/confirm_p95"),
            Duration::from_millis(100),
            confirm.percentile_ns(0.95),
            true,
        );
    }
    ledger.check(
        &format!("{label}/provider_stop_p95"),
        Duration::from_millis(100),
        provider_stop.percentile_ns(0.95),
        true,
    );
}

// ---------------------------------------------------------------------------
// Reliable Inbox stress
// ---------------------------------------------------------------------------

/// Independent reliable report sources that keep admitting unique Inbox facts.
const RELIABLE_INBOX_SOURCES: usize = 100;
/// Total unique Inbox facts admitted per second across every source.
const RELIABLE_INBOX_UPDATES_PER_SECOND: usize = 1000;
/// Wall-clock production limit unless `ANYWORK_RELIABLE_INBOX_SECONDS` overrides it.
const RELIABLE_INBOX_SECONDS: u64 = 60;
/// Fixed admitted fact total; `0` selects the wall-clock limit instead.
const RELIABLE_INBOX_TOTAL: u64 = 10_000;
/// Facts admitted before one qualified input consumes the whole pending backlog.
const RELIABLE_INBOX_ROUND: u64 = 10_000;
/// Pre-declared test-only memory safety cutoff on the pending backlog: the fixture stops starting
/// new sends once this many payload bytes are accepted and still unconsumed. It belongs to this
/// fixture alone, never to the product queue, and a hit is reported as a cutoff instead of a pass.
const RELIABLE_INBOX_BACKLOG_BYTES_LIMIT: u64 = 256 * 1024 * 1024;
/// Pre-declared test-only memory safety cutoff on the process RSS, so a wrong parameter can never
/// exhaust the host while rounds wait and consume. It is reported like the backlog cutoff and is
/// never read as product backpressure or as a performance result.
const RELIABLE_INBOX_RSS_LIMIT_BYTES: u64 = 1536 * 1024 * 1024;
/// How long already submitted sends may still settle after a time budget's deadline. A longer tail
/// means production ignored its own deadline.
const RELIABLE_INBOX_PRODUCTION_GRACE: Duration = Duration::from_secs(30);
/// How often the fixture's monitor compares the pending backlog and the RSS with the cutoffs above
/// while a round waits for facts or consumes them.
const RELIABLE_INBOX_MONITOR_INTERVAL: Duration = Duration::from_millis(25);
/// Upper bound on one round's consumption.
const RELIABLE_INBOX_CONSUME_TIMEOUT: Duration = Duration::from_secs(600);

/// Fixed-size bit set over Inbox admission sequences.
#[derive(Debug, Default, Clone)]
struct SequenceSet {
    words: Vec<u64>,
    max: u64,
    duplicates: usize,
}

impl SequenceSet {
    fn insert(&mut self, sequence: u64) -> bool {
        if sequence == 0 {
            return false;
        }
        let index = (sequence - 1) as usize;
        let word = index / 64;
        let bit = 1_u64 << (index % 64);
        if self.words.len() <= word {
            self.words.resize(word + 1, 0);
        }
        if self.words[word] & bit != 0 {
            self.duplicates += 1;
            return false;
        }
        self.words[word] |= bit;
        self.max = self.max.max(sequence);
        true
    }

    fn contains(&self, sequence: u64) -> bool {
        sequence > 0 && {
            let index = (sequence - 1) as usize;
            self.words
                .get(index / 64)
                .is_some_and(|word| word & (1_u64 << (index % 64)) != 0)
        }
    }
}

/// The Inbox sequence a consumed context record carries, if it is one.
fn inbox_record_sequence(id: &str) -> Option<u64> {
    id.strip_prefix("inbox:")?.parse::<u64>().ok()
}

/// What the consuming model steps observed in their frozen contexts.
#[derive(Debug, Default)]
struct InboxObservation {
    /// How many context records were already scanned for consumed Inbox sequences.
    scanned: usize,
    /// Bit per admitted sequence: set once when a consumed context record carries it.
    consumed: Vec<u64>,
    duplicate: u64,
    attempts: u64,
    last_attempt: Option<String>,
}

impl InboxObservation {
    fn mark(&mut self, sequence: u64) -> bool {
        if sequence == 0 {
            return false;
        }
        let index = (sequence - 1) as usize;
        let word = index / 64;
        let bit = 1_u64 << (index % 64);
        if self.consumed.len() <= word {
            self.consumed.resize(word + 1, 0);
        }
        if self.consumed[word] & bit != 0 {
            return false;
        }
        self.consumed[word] |= bit;
        true
    }

    fn is_consumed(&self, sequence: u64) -> bool {
        sequence > 0 && {
            let index = (sequence - 1) as usize;
            self.consumed
                .get(index / 64)
                .is_some_and(|word| word & (1_u64 << (index % 64)) != 0)
        }
    }
}

/// A quiet provider that proves every consumed Inbox fact exactly once from its frozen context.
struct InboxStressModel {
    observation: Arc<Mutex<InboxObservation>>,
}

impl ModelSession for InboxStressModel {
    async fn prepare(&mut self, request: ModelRequest) -> Result<PreparedModelCall, ModelError> {
        let observation = Arc::clone(&self.observation);
        Ok(PreparedModelCall::new(async move {
            {
                let mut observation = observation.lock().unwrap();
                for record in request.context.records.iter().skip(observation.scanned) {
                    if let Some(sequence) = inbox_record_sequence(&record.id)
                        && !observation.mark(sequence)
                    {
                        observation.duplicate += 1;
                    }
                }
                observation.scanned = request.context.records.len();
                observation.attempts += 1;
                observation.last_attempt = Some(request.attempt_id.clone());
            }
            Ok(response(&request, Vec::new()))
        }))
    }

    async fn close(&mut self) -> Result<(), ModelError> {
        Ok(())
    }
}

/// Which budget ends the reliable Inbox production.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ReliableInboxBudget {
    Facts(u64),
    Seconds(u64),
}

impl ReliableInboxBudget {
    /// Facts this budget plans for: the fixed total itself, or the fact count the time budget
    /// would reach if production kept up with its rate. A plan is never a floor the run chases:
    /// the time budget stops at its deadline and reports what it really accepted.
    fn planned_facts(self) -> u64 {
        match self {
            Self::Facts(total) => total,
            Self::Seconds(seconds) => seconds * RELIABLE_INBOX_UPDATES_PER_SECOND as u64,
        }
    }

    /// Monotonic deadline of a time budget. A fixed total has none and stops on its quota instead.
    fn production_deadline(self, started: Instant) -> Option<Instant> {
        match self {
            Self::Facts(_) => None,
            Self::Seconds(seconds) => Some(started + Duration::from_secs(seconds)),
        }
    }

    fn name(self) -> &'static str {
        match self {
            Self::Facts(_) => "total",
            Self::Seconds(_) => "seconds",
        }
    }
}

/// Sends one source of a fixed total may start: every source sends the same base amount and the
/// remainder goes to the lowest source indices, so the quotas sum to exactly the requested total
/// and no two producers can overshoot it together.
fn reliable_inbox_quota(total: u64, source: usize, sources: usize) -> u64 {
    let sources = sources as u64;
    total / sources + u64::from((source as u64) < total % sources)
}

/// First declared test-only stop condition the fixture observed, with the numbers at that moment.
#[derive(Debug, Clone)]
struct ReliableInboxCutoff {
    trigger: &'static str,
    accepted: u64,
    consumed: u64,
    pending_bytes: u64,
    rss: u64,
}

/// One consumed round: its real consumption watermark, consuming attempt and timings.
#[derive(Debug, Default, Clone)]
struct ReliableInboxRound {
    accepted: u64,
    consumed: u64,
    consumed_this_round: u64,
    pending: u64,
    pending_inbox_records: usize,
    consume: Duration,
    snapshot_lookup: Duration,
    consuming_attempt: Option<String>,
    source_attempts: u64,
}

/// Evidence of the real effect stream, folded as its batches commit.
///
/// The live effect window keeps only its newest bounded tail (512 batches and 16 MiB), and a round
/// that consumes ten thousand records commits a context append larger than that, so a finished
/// round can no longer be read back from the window. The fixture subscribes to the ordered durable
/// domain events before production starts and folds every committed batch into this record: the
/// highest consumption watermark, the `inbox:{sequence}` records that entered model context, the
/// input-to-attempt transition of every consumed input and the attempt identities. A subscriber gap
/// is counted instead of hidden, and the proof fails on it.
#[derive(Debug, Default)]
struct ReliableInboxEvidence {
    watermark: u64,
    seen: SequenceSet,
    consuming: std::collections::BTreeMap<String, Vec<String>>,
    attempts: std::collections::BTreeSet<String>,
    batches: u64,
    lagged: u64,
}

impl ReliableInboxEvidence {
    fn fold(&mut self, batch: &any_agent::thread::ThreadEffectBatch) {
        self.batches += 1;
        if let Some(watermark) = batch.consumed_messages {
            self.watermark = self.watermark.max(watermark);
        }
        for change in batch.inputs.iter() {
            if let any_agent::thread::input::InputChange::Transition {
                id,
                state: InputState::Consumed { attempt_id, .. },
                ..
            } = change
            {
                self.consuming
                    .entry(id.clone())
                    .or_default()
                    .push(attempt_id.clone());
            }
        }
        if let Some(attempt) = &batch.attempt {
            self.attempts.insert(attempt.attempt_id.clone());
        }
        if let Some(any_agent::thread::journal::ContextChange::Append { records, .. }) =
            &batch.context
        {
            for record in records.iter() {
                if let Some(sequence) = inbox_record_sequence(&record.id) {
                    self.seen.insert(sequence);
                }
            }
        }
    }
}

/// Consumes the whole pending backlog with one qualified input and proves, sequence by sequence,
/// that every accepted fact is consumed exactly once below the real consumption watermark and still
/// pending above it. The proof reads the real effect stream of the round as it was recorded by the
/// fixture: its consumption watermark, the consuming input's attempt identity and the appended
/// `inbox:{sequence}` context records.
async fn reliable_inbox_round(
    host: &AgentHost,
    observation: &Arc<Mutex<InboxObservation>>,
    accepted: &Arc<Mutex<SequenceSet>>,
    evidence: &Arc<Mutex<ReliableInboxEvidence>>,
    input_id: &str,
    consumed_through: &mut u64,
) -> ReliableInboxRound {
    let lookup_started = Instant::now();
    let before = host.snapshot();
    let pending_inbox_records = before.inbox.len();
    let snapshot_lookup = lookup_started.elapsed();
    let asked_through = before.inbox_sequence;
    let consume_started = Instant::now();
    host.submit_input(
        msg(input_id, "consume every pending reliable report"),
        Some(unlimited_driver()),
    )
    .await
    .expect("the qualified consumer input is accepted");
    wait_snapshot(
        host,
        RELIABLE_INBOX_CONSUME_TIMEOUT,
        "the qualified input consumes the pending reliable backlog and ends its Turn",
        |snapshot| {
            snapshot.consumed_messages >= asked_through
                && snapshot.inputs.is_empty()
                && snapshot.execution.is_none()
        },
    )
    .await;
    let consume = consume_started.elapsed();
    let snapshot = host.snapshot();
    let consumed_now = snapshot.consumed_messages;
    // The real effect stream, folded as its batches committed. The fixture waits until the stream
    // really reported this round's watermark, then proves the round from the recorded facts.
    tokio::time::timeout(RELIABLE_INBOX_CONSUME_TIMEOUT, async {
        loop {
            if evidence.lock().unwrap().watermark >= consumed_now {
                break;
            }
            tokio::time::sleep(Duration::from_millis(1)).await;
        }
    })
    .await
    .expect("the real effect stream reports this round's consumption watermark");
    let (effect_seen, effect_watermark, consuming_attempts, effect_attempts, lagged) = {
        let evidence = evidence.lock().unwrap();
        (
            evidence.seen.clone(),
            evidence.watermark,
            evidence
                .consuming
                .get(input_id)
                .cloned()
                .unwrap_or_default(),
            evidence.attempts.clone(),
            evidence.lagged,
        )
    };
    assert_eq!(
        lagged, 0,
        "the fixture received every durable batch instead of missing part of the effect stream"
    );
    assert_eq!(
        effect_seen.duplicates, 0,
        "no consumed Inbox fact is appended to context twice"
    );
    assert_eq!(
        effect_watermark, consumed_now,
        "the real effect stream reports the same consumption watermark as the snapshot"
    );
    let accepted_snapshot = accepted.lock().unwrap().clone();
    assert_eq!(
        accepted_snapshot.duplicates, 0,
        "every admitted fact owns one unique admission sequence"
    );
    for sequence in (*consumed_through + 1)..=consumed_now {
        assert!(
            effect_seen.contains(sequence),
            "the real effect stream appends consumed sequence {sequence} to context"
        );
    }
    let (consumed_count, pending, duplicate, source_attempts) = {
        let observation = observation.lock().unwrap();
        assert_eq!(
            observation.duplicate, 0,
            "no consumed Inbox fact appears twice in model context"
        );
        let mut consumed_count = 0_u64;
        let mut pending = 0_u64;
        for sequence in 1..=accepted_snapshot.max {
            assert!(
                accepted_snapshot.contains(sequence),
                "admission sequence {sequence} was never handed out"
            );
            if observation.is_consumed(sequence) {
                assert!(
                    sequence <= consumed_now,
                    "sequence {sequence} is consumed above the real watermark"
                );
                consumed_count += 1;
            } else {
                assert!(
                    sequence > consumed_now,
                    "sequence {sequence} below the real watermark was never consumed"
                );
                pending += 1;
            }
        }
        (
            consumed_count,
            pending,
            observation.duplicate,
            observation.attempts,
        )
    };
    assert_eq!(
        consumed_count, consumed_now,
        "every consumed sequence appears exactly once in model context"
    );
    assert_eq!(
        consumed_count + pending,
        accepted_snapshot.max,
        "every admitted sequence is either consumed once or still pending"
    );
    assert_eq!(duplicate, 0, "no consumed fact is observed twice");
    let consuming_attempt = {
        let observation = observation.lock().unwrap();
        observation.last_attempt.clone()
    };
    assert!(
        !consuming_attempts.is_empty(),
        "the real effect stream names the attempt that consumed the qualified input"
    );
    assert!(
        consuming_attempts
            .iter()
            .all(|attempt| Some(attempt) == consuming_attempt.as_ref()),
        "the consumption watermark and the model attempt identity name the same step"
    );
    if let Some(attempt) = &consuming_attempt {
        assert!(
            effect_attempts.contains(attempt),
            "the effect stream reports the consuming attempt"
        );
    }
    let consumed_this_round = consumed_now.saturating_sub(*consumed_through);
    *consumed_through = consumed_now;
    ReliableInboxRound {
        accepted: accepted_snapshot.max,
        consumed: consumed_now,
        consumed_this_round,
        pending,
        pending_inbox_records,
        consume,
        snapshot_lookup,
        consuming_attempt,
        source_attempts,
    }
}

/// Merges every producer's fixed-size send histogram into one report row.
fn merge_source_latencies(histograms: &[Arc<Mutex<LatencyHistogram>>]) -> LatencyHistogram {
    let mut merged = LatencyHistogram::new();
    for histogram in histograms {
        merged.absorb(&histogram.lock().unwrap());
    }
    merged
}

/// Process CPU time in seconds, `None` when the platform does not expose `/proc/self/stat`.
#[cfg(target_os = "linux")]
fn process_cpu_seconds() -> Option<f64> {
    let stat = std::fs::read_to_string("/proc/self/stat").ok()?;
    let close = stat.rfind(')')?;
    let fields: Vec<&str> = stat[close + 2..].split_whitespace().collect();
    // Field 3 is the process state, so utime (field 14) is index 11 and stime (field 15) is 12.
    let utime: u64 = fields.get(11)?.parse().ok()?;
    let stime: u64 = fields.get(12)?.parse().ok()?;
    Some((utime + stime) as f64 / 100.0)
}

#[cfg(not(target_os = "linux"))]
fn process_cpu_seconds() -> Option<f64> {
    None
}

/// Prints one reliable Inbox round row from its measured facts.
///
/// The send columns are the publish path of every fact admitted so far: one public receipt covers
/// the append, the publish and the caller's acknowledgement, so it is reported as one measure.
fn print_reliable_inbox_round(
    round: usize,
    outcome: &ReliableInboxRound,
    send: &LatencyHistogram,
    backlog_bytes_limit: u64,
    backlog_cutoff_hit: bool,
    peak_hwm: u64,
    final_drain: bool,
) {
    let cpu = process_cpu_seconds();
    let (rss, _) = process_memory_bytes().unwrap_or((0, 0));
    let backlog_bytes = outcome.pending * PRESSURE_PAYLOAD_BYTES as u64;
    let send_ms = |nanos: Option<u64>| {
        nanos.map_or_else(
            || "N/A".to_owned(),
            |nanos| format!("{:.3}", nanos as f64 / 1_000_000.0),
        )
    };
    let send_p50_ms = send_ms(send.percentile_ns(0.50));
    let send_p95_ms = send_ms(send.percentile_ns(0.95));
    let send_p99_ms = send_ms(send.percentile_ns(0.99));
    let send_max_ms = send_ms((send.count > 0).then_some(send.max_ns));
    println!(
        "group=reliable_inbox_stress round={round} accepted={} consumed={} consumed_this_round={} pending={} pending_inbox_records={} backlog_bytes={backlog_bytes} backlog_bytes_limit={backlog_bytes_limit} backlog_cutoff_hit={backlog_cutoff_hit} send_count={} send_p50_ms={send_p50_ms} send_p95_ms={send_p95_ms} send_p99_ms={send_p99_ms} send_max_ms={send_max_ms} consume_ms={:.3} snapshot_lookup_us={:.3} cpu_s={} rss_mib={:.2} peak_hwm_mib={:.2} consuming_attempt={} source_attempts={} final_drain={final_drain} note=send_measures_append_publish_and_receipt_as_one_public_receipt",
        outcome.accepted,
        outcome.consumed,
        outcome.consumed_this_round,
        outcome.pending,
        outcome.pending_inbox_records,
        send.count,
        outcome.consume.as_secs_f64() * 1000.0,
        outcome.snapshot_lookup.as_secs_f64() * 1_000_000.0,
        cpu.map_or_else(|| "N/A".to_owned(), |value| format!("{value:.3}")),
        mib(rss),
        mib(peak_hwm),
        outcome.consuming_attempt.as_deref().unwrap_or("N/A"),
        outcome.source_attempts,
    );
}

/// Reliable Inbox stress kept as its own scenario: unique 1 KiB facts from many sources at a fixed
/// rate, a continuously growing StoreOnly backlog consumed in rounds, and a per-sequence proof from
/// the real effect stream instead of counters.
///
/// The two budgets end production differently and both honestly. A fixed total splits into one
/// deterministic send quota per source, so concurrent producers cannot overshoot it. A time budget
/// stops starting new sends at its monotonic deadline, waits for the receipt of every send it
/// already submitted and then drains what was accepted; the report states the production time, the
/// drain time, the planned facts and what was really accepted instead of extending production to
/// reach a target. The declared cutoffs above belong to this fixture alone: they cancel further
/// production and complete what was accepted, and they are reported as a cutoff, never as product
/// backpressure or as a performance result.
async fn reliable_inbox_stress() {
    let total = env_u64("ANYWORK_RELIABLE_INBOX_TOTAL", RELIABLE_INBOX_TOTAL);
    let seconds = env_u64("ANYWORK_RELIABLE_INBOX_SECONDS", RELIABLE_INBOX_SECONDS).max(1);
    let budget = if total == 0 {
        ReliableInboxBudget::Seconds(seconds)
    } else {
        ReliableInboxBudget::Facts(total)
    };
    let planned_facts = budget.planned_facts().max(1);
    // The fixture's own memory cutoff. Its default is the declared constant above; the override
    // exists so the cutoff path itself can be exercised and reported as a sample.
    let backlog_bytes_limit = env_u64(
        "ANYWORK_RELIABLE_INBOX_BACKLOG_BYTES_LIMIT",
        RELIABLE_INBOX_BACKLOG_BYTES_LIMIT,
    )
    .max(1);
    let observation = Arc::new(Mutex::new(InboxObservation::default()));
    let host = support::start(
        "reliable-inbox-stress".into(),
        DynModelSession::new(InboxStressModel {
            observation: Arc::clone(&observation),
        }),
    )
    .await
    .expect("the reliable Inbox stress thread starts");
    println!(
        "group=reliable_inbox_stress budget={} planned_facts={planned_facts} sources={RELIABLE_INBOX_SOURCES} updates_per_second_target={RELIABLE_INBOX_UPDATES_PER_SECOND} payload_bytes={PRESSURE_PAYLOAD_BYTES} round_facts={RELIABLE_INBOX_ROUND} backlog_bytes_limit={backlog_bytes_limit} rss_limit_bytes={RELIABLE_INBOX_RSS_LIMIT_BYTES} production_grace_s={} monitor_ms={} note=unique_reliable_inbox_facts_with_store_only_backlog_and_round_consumption",
        budget.name(),
        RELIABLE_INBOX_PRODUCTION_GRACE.as_secs(),
        RELIABLE_INBOX_MONITOR_INTERVAL.as_millis(),
    );
    let accepted = Arc::new(Mutex::new(SequenceSet::default()));
    let accepted_total = Arc::new(AtomicU64::new(0));
    let consumed_total = Arc::new(AtomicU64::new(0));
    let producers_done = Arc::new(AtomicUsize::new(RELIABLE_INBOX_SOURCES));
    let produce_stop = Arc::new(tokio_util::sync::CancellationToken::new());
    let cutoff = Arc::new(AtomicBool::new(false));
    let cutoff_sample: Arc<Mutex<Option<ReliableInboxCutoff>>> = Arc::new(Mutex::new(None));
    let started = Instant::now();
    let production_deadline = budget.production_deadline(started);
    let quotas = match budget {
        ReliableInboxBudget::Facts(total) => {
            let quotas: Vec<u64> = (0..RELIABLE_INBOX_SOURCES)
                .map(|source| reliable_inbox_quota(total, source, RELIABLE_INBOX_SOURCES))
                .collect();
            assert_eq!(
                quotas.iter().sum::<u64>(),
                total,
                "the fixed total splits exactly over its sources"
            );
            Some(quotas)
        }
        ReliableInboxBudget::Seconds(_) => None,
    };
    let per_source = RELIABLE_INBOX_UPDATES_PER_SECOND / RELIABLE_INBOX_SOURCES;
    let interval_ns = SUSTAINED_NS_PER_SECOND / per_source as u64;
    let latencies: Vec<Arc<Mutex<LatencyHistogram>>> = (0..RELIABLE_INBOX_SOURCES)
        .map(|_| Arc::new(Mutex::new(LatencyHistogram::new())))
        .collect();
    // The durable batches of the effect stream, folded as they commit: the live effect window is
    // bounded, so the round proof reads this stream instead of reading the window back later.
    let evidence = Arc::new(Mutex::new(ReliableInboxEvidence::default()));
    let (_start, mut commit_stream) = host.observe();
    let collector = tokio::spawn({
        let evidence = Arc::clone(&evidence);
        async move {
            loop {
                match commit_stream.next().await {
                    Ok(Some(commit)) => {
                        evidence.lock().unwrap().fold(&commit.effect);
                    }
                    Ok(None) => break,
                    Err(any_agent::thread::EventReadError::EventGap { next_available, .. }) => {
                        evidence.lock().unwrap().lagged += 1;
                        commit_stream.seek(next_available.saturating_sub(1));
                    }
                    Err(_) => break,
                }
            }
        }
    });
    let mut producers = Vec::with_capacity(RELIABLE_INBOX_SOURCES);
    for (source, latency) in latencies.iter().enumerate() {
        let host = host.clone();
        let accepted = Arc::clone(&accepted);
        let accepted_total = Arc::clone(&accepted_total);
        let producers_done = Arc::clone(&producers_done);
        let produce_stop = Arc::clone(&produce_stop);
        let cutoff = Arc::clone(&cutoff);
        let latency = Arc::clone(latency);
        let quota = quotas.as_ref().map_or(u64::MAX, |quotas| quotas[source]);
        producers.push(tokio::spawn(async move {
            let mut sent = 0_u64;
            loop {
                // Every stop is a plan or a declared fixture cutoff: this source's quota of the
                // fixed total, the monotonic deadline of the time budget, or the memory cutoff.
                if produce_stop.is_cancelled() || cutoff.load(Ordering::SeqCst) || sent >= quota {
                    break;
                }
                let next = sent + 1;
                let deadline = started + Duration::from_nanos(interval_ns * next);
                let wake = match production_deadline {
                    Some(limit) => deadline.min(limit),
                    None => deadline,
                };
                tokio::select! {
                    () = produce_stop.cancelled() => break,
                    () = tokio::time::sleep_until(tokio::time::Instant::from_std(wake)) => {}
                }
                if produce_stop.is_cancelled() || cutoff.load(Ordering::SeqCst) {
                    break;
                }
                // The time budget stops starting new sends at its deadline: the tick that woke at
                // the deadline belongs to the drain, not to production.
                if production_deadline.is_some_and(|limit| Instant::now() >= limit) {
                    break;
                }
                sent = next;
                let id = format!("reliable-report-{source}-{sent}");
                let message = pressure_message(
                    &id,
                    format!("tool:reliable-{source}"),
                    pressure_payload(&id),
                );
                let send_started = Instant::now();
                let sequence = host
                    .send_message(message)
                    .await
                    .expect("every reliable report is accepted");
                latency.lock().unwrap().record(send_started.elapsed());
                {
                    let mut accepted = accepted.lock().unwrap();
                    assert!(
                        accepted.insert(sequence),
                        "an admission sequence is handed out exactly once"
                    );
                }
                accepted_total.fetch_add(1, Ordering::SeqCst);
            }
            producers_done.fetch_sub(1, Ordering::SeqCst);
        }));
    }

    // Test-only monitor: while a round waits for facts and while it consumes, both the pending
    // backlog and the process RSS keep growing. It compares them with the declared cutoffs and
    // cancels further production as soon as one is reached, so a slow round can never exhaust the
    // host. The already accepted facts are still consumed and reported as usual.
    let monitor = tokio::spawn({
        let accepted_total = Arc::clone(&accepted_total);
        let consumed_total = Arc::clone(&consumed_total);
        let produce_stop = Arc::clone(&produce_stop);
        let cutoff = Arc::clone(&cutoff);
        let cutoff_sample = Arc::clone(&cutoff_sample);
        async move {
            loop {
                tokio::time::sleep(RELIABLE_INBOX_MONITOR_INTERVAL).await;
                if produce_stop.is_cancelled() {
                    break;
                }
                let accepted = accepted_total.load(Ordering::SeqCst);
                let consumed = consumed_total.load(Ordering::SeqCst);
                let pending_bytes = accepted
                    .saturating_sub(consumed)
                    .saturating_mul(PRESSURE_PAYLOAD_BYTES as u64);
                let (rss, _) = process_memory_bytes().unwrap_or((0, 0));
                let trigger = if pending_bytes >= backlog_bytes_limit {
                    Some("pending_backlog_bytes")
                } else if rss >= RELIABLE_INBOX_RSS_LIMIT_BYTES {
                    Some("process_rss")
                } else {
                    None
                };
                let Some(trigger) = trigger else {
                    continue;
                };
                cutoff_sample
                    .lock()
                    .unwrap()
                    .get_or_insert(ReliableInboxCutoff {
                        trigger,
                        accepted,
                        consumed,
                        pending_bytes,
                        rss,
                    });
                cutoff.store(true, Ordering::SeqCst);
                produce_stop.cancel();
                break;
            }
        }
    });

    let mut round = 0_usize;
    let mut consumed_through = 0_u64;
    let mut peak_hwm = process_memory_bytes().unwrap_or((0, 0)).1;
    let mut send_histogram = LatencyHistogram::new();
    let mut consume_histogram = LatencyHistogram::new();

    // Production keeps running while rounds consume the full blocks it admits.
    loop {
        if producers_done.load(Ordering::SeqCst) == 0 {
            break;
        }
        let target = consumed_through + RELIABLE_INBOX_ROUND;
        let deadline = Instant::now() + RELIABLE_INBOX_CONSUME_TIMEOUT;
        while accepted_total.load(Ordering::SeqCst) < target
            && producers_done.load(Ordering::SeqCst) > 0
        {
            assert!(
                Instant::now() < deadline,
                "the reliable sources keep admitting facts inside the consume bound"
            );
            tokio::time::sleep(Duration::from_millis(1)).await;
        }
        if accepted_total.load(Ordering::SeqCst) <= consumed_through {
            continue;
        }
        round += 1;
        let input_id = format!("reliable-consume-{round}");
        let outcome = reliable_inbox_round(
            &host,
            &observation,
            &accepted,
            &evidence,
            &input_id,
            &mut consumed_through,
        )
        .await;
        consumed_total.store(consumed_through, Ordering::SeqCst);
        send_histogram = merge_source_latencies(&latencies);
        consume_histogram.record(outcome.consume);
        peak_hwm = peak_hwm.max(process_memory_bytes().unwrap_or((0, peak_hwm)).1);
        print_reliable_inbox_round(
            round,
            &outcome,
            &send_histogram,
            backlog_bytes_limit,
            cutoff.load(Ordering::SeqCst),
            peak_hwm,
            false,
        );
    }

    // Production is over: join every producer so no send is still in flight, and time the
    // production phase apart from the drain that follows.
    for producer in producers {
        producer.await.expect("a reliable producer task joins");
    }
    let production_finished = Instant::now();
    let production_elapsed = production_finished.saturating_duration_since(started);
    let production_accepted = accepted_total.load(Ordering::SeqCst);
    let production_rate =
        production_accepted as f64 / production_elapsed.as_secs_f64().max(f64::EPSILON);
    let production_target_met = production_accepted >= planned_facts;

    // Qualified inputs drain every fact still pending after production stopped.
    let drain_started = Instant::now();
    let mut final_accepted = production_accepted;
    while consumed_through < final_accepted {
        round += 1;
        let input_id = format!("reliable-consume-{round}");
        let outcome = reliable_inbox_round(
            &host,
            &observation,
            &accepted,
            &evidence,
            &input_id,
            &mut consumed_through,
        )
        .await;
        consumed_total.store(consumed_through, Ordering::SeqCst);
        send_histogram = merge_source_latencies(&latencies);
        consume_histogram.record(outcome.consume);
        peak_hwm = peak_hwm.max(process_memory_bytes().unwrap_or((0, peak_hwm)).1);
        final_accepted = outcome.accepted;
        let final_drain = consumed_through >= final_accepted;
        print_reliable_inbox_round(
            round,
            &outcome,
            &send_histogram,
            backlog_bytes_limit,
            cutoff.load(Ordering::SeqCst),
            peak_hwm,
            final_drain,
        );
    }
    let drain_elapsed = drain_started.elapsed();
    produce_stop.cancel();
    monitor
        .await
        .expect("the reliable Inbox monitor task joins");

    let snapshot = host.snapshot();
    assert!(
        snapshot.inbox.is_empty(),
        "the final qualified input drains the pending reliable Inbox"
    );
    assert_eq!(
        consumed_through, final_accepted,
        "every admitted fact is consumed before the report ends"
    );
    let cutoff_sample = cutoff_sample.lock().unwrap().clone();
    let backlog_cutoff_hit = cutoff_sample.is_some();
    match budget {
        ReliableInboxBudget::Facts(total) => assert!(
            final_accepted == total || backlog_cutoff_hit,
            "the fixed total budget admits exactly its per-source quota unless the declared test cutoff stops it: accepted={final_accepted} planned={total}"
        ),
        ReliableInboxBudget::Seconds(seconds) => assert!(
            production_elapsed <= Duration::from_secs(seconds) + RELIABLE_INBOX_PRODUCTION_GRACE,
            "the time budget stops starting sends at its deadline: production took {production_elapsed:?} for a {seconds} second budget"
        ),
    }
    let cpu = process_cpu_seconds();
    let elapsed = started.elapsed();
    histogram_row(
        "reliable_inbox_stress",
        "send_to_receipt",
        &send_histogram,
        " note=append_publish_and_receipt_are_one_public_receipt",
    );
    histogram_row(
        "reliable_inbox_stress",
        "round_consume",
        &consume_histogram,
        "",
    );
    let cutoff_fields = match &cutoff_sample {
        Some(sample) => format!(
            "cutoff_trigger={} cutoff_accepted={} cutoff_consumed={} cutoff_pending_bytes={} cutoff_rss_mib={:.2}",
            sample.trigger,
            sample.accepted,
            sample.consumed,
            sample.pending_bytes,
            mib(sample.rss),
        ),
        None => "cutoff_trigger=none cutoff_accepted=0 cutoff_consumed=0 cutoff_pending_bytes=0 cutoff_rss_mib=0.00".to_owned(),
    };
    let (effect_batches, effect_lagged) = {
        let evidence = evidence.lock().unwrap();
        (evidence.batches, evidence.lagged)
    };
    println!(
        "group=reliable_inbox_stress summary budget={} planned_facts={planned_facts} production_accepted={production_accepted} final_accepted={final_accepted} consumed={consumed_through} pending=0 rounds={round} production_elapsed_s={:.3} production_rate_per_second={production_rate:.1} production_target_met={production_target_met} drain_ms={:.3} elapsed_s={:.1} backlog_cutoff_hit={backlog_cutoff_hit} {cutoff_fields} effect_batches={effect_batches} effect_lagged={effect_lagged} cpu_s={} peak_hwm_mib={:.2} note=every_sequence_is_proven_by_the_real_consumption_watermark_each_effect_batch_and_the_consuming_attempt_id",
        budget.name(),
        production_elapsed.as_secs_f64(),
        drain_elapsed.as_secs_f64() * 1000.0,
        elapsed.as_secs_f64(),
        cpu.map_or_else(|| "N/A".to_owned(), |value| format!("{value:.3}")),
        mib(peak_hwm),
    );
    host.close()
        .await
        .expect("the reliable Inbox stress thread closes");
    collector
        .await
        .expect("the reliable Inbox event collector joins");
    let closed = host.snapshot();
    let (rss, hwm) = process_memory_bytes().unwrap_or((0, 0));
    println!(
        "group=reliable_inbox_stress closed lifecycle={:?} pending_inbox_records={} pending_inputs={} live_tasks={} terminal_tasks={} deliveries={} retained_context_records={} rss_mib={:.2} hwm_mib={:.2}",
        closed.lifecycle,
        closed.inbox.len(),
        closed.inputs.len(),
        closed.tasks.len(),
        closed.terminal_tasks.len(),
        closed.deliveries.len(),
        closed.context.records.len(),
        mib(rss),
        mib(hwm),
    );
}

async fn owner_sustained_stress_report_async() {
    let sources = env_usize("ANYWORK_SUSTAINED_SOURCES", SUSTAINED_SOURCES).max(1);
    let seconds = env_u64("ANYWORK_SUSTAINED_SECONDS", SUSTAINED_SECONDS).max(1);
    let updates_per_second = env_usize(
        "ANYWORK_SUSTAINED_UPDATES_PER_SECOND",
        SUSTAINED_UPDATES_PER_SECOND,
    )
    .max(sources);
    let variant_trials = env_usize("ANYWORK_SUSTAINED_VARIANT_TRIALS", SUSTAINED_VARIANT_TRIALS);
    let filter = scenario_filter().map_or_else(|| "all".to_owned(), |names| names.join("+"));
    println!(
        "report=owner_sustained_stress runtime=multi_thread workers=2 sources={sources} seconds={seconds} updates_per_second={updates_per_second} variant_trials={variant_trials} trial_period_s=1 report_interval_s={} first_packet_wait_s={} preview_bytes={SUSTAINED_PREVIEW_BYTES} scenario_filter={filter} note=ignored_run_alone_in_release_because_it_drives_the_real_clock",
        SUSTAINED_PROGRESS_INTERVAL.as_secs(),
        SUSTAINED_FIRST_PACKET_WAIT.as_secs(),
    );
    let mut ledger = ThresholdLedger::default();
    if scenario_enabled("preview_sustained") {
        preview_sustained(sources, seconds, updates_per_second, &mut ledger).await;
    } else {
        println!("group=preview_sustained skipped=scenario_filter");
    }
    if scenario_enabled("join_next") {
        sustained_join_next_pressure(sources, updates_per_second, variant_trials, &mut ledger)
            .await;
    } else {
        println!("group=join_next skipped=scenario_filter");
    }
    if scenario_enabled("interrupt_turn") {
        sustained_stop_variant(
            SustainedStop::Turn,
            sources,
            updates_per_second,
            variant_trials,
            &mut ledger,
        )
        .await;
    } else {
        println!("group=interrupt_turn skipped=scenario_filter");
    }
    if scenario_enabled("direct_interrupt") {
        sustained_stop_variant(
            SustainedStop::Interrupt,
            sources,
            updates_per_second,
            variant_trials,
            &mut ledger,
        )
        .await;
    } else {
        println!("group=direct_interrupt skipped=scenario_filter");
    }
    if scenario_enabled("explicit_wait_backoff") {
        explicit_wait_backoff(variant_trials, &mut ledger).await;
    } else {
        println!("group=explicit_wait_backoff skipped=scenario_filter");
    }
    if scenario_enabled("auto_wait_steer") {
        for shape in [AutoWaitShape::LeaseOnly, AutoWaitShape::ProgramSuspend] {
            auto_wait_steer(shape, variant_trials, &mut ledger).await;
        }
    } else {
        println!("group=auto_wait_steer skipped=scenario_filter");
    }
    if scenario_enabled("reliable_inbox_stress") {
        reliable_inbox_stress().await;
    } else {
        println!("group=reliable_inbox_stress skipped=scenario_filter");
    }
    ledger.finish("owner_sustained_stress");
}

#[test]
#[ignore = "180 second sustained preview stress report; run with -- --ignored --nocapture --test-threads=1"]
fn owner_sustained_stress_report() {
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()
        .expect("a two worker runtime");
    runtime.block_on(owner_sustained_stress_report_async());
}

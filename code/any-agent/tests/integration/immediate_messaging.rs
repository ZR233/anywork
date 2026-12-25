use crate::support;
use crate::tool_support::prepare_text;

use std::{
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
    },
    time::Duration,
};

use any_agent::{
    context::{ContextSnapshot, ContextSource, OpaquePayload},
    model::{
        DynModelSession, ModelError, ModelFailureKind, ModelProgress, ModelRequest, ModelSession,
        ModelStepOutput, PreparedModelCall,
    },
    thread::{
        AgentHost, ContinuationReason, CoreLiveEvent, ExecutionPhase, ModelStepLimit,
        ResumeRequest, ThreadError, TurnOutcome, TurnState,
        current::{RuntimeEpoch, ThreadCurrent},
        input::{InputDriverOptions, InputExecution, InputPurpose, InputState},
    },
    tool::{
        ToolOutput,
        opaque::{CallContext, ToolError},
    },
};
use pl_agent_tool::Tool;
use tokio::sync::Notify;

use support::{response, text};

#[path = "../support/messaging.rs"]
mod messages;
use messages::{driver, msg, provider_output_text};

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
async fn successful_stream_settles_even_if_the_model_ignores_cancellation() {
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

    wait_for(&thread, |snapshot| {
        snapshot.model_execution == Some(any_agent::thread::ModelExecutionPhase::Steering)
    })
    .await;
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
        assert_eq!(
            second
                .iter()
                .filter(|record| record.source == ContextSource::Assistant)
                .count(),
            1
        );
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
            if index == 0
                || (matches!(ending, FirstPacketEnding::Cancelled)
                    && request.cancellation.is_cancelled())
            {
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
async fn later_inserts_interrupt_the_replacement_and_coalesce_while_it_settles() {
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
    assert!(fixture.tokens.lock().unwrap()[1].is_cancelled());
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
    assert!(fixture.tokens.lock().unwrap()[0].is_cancelled());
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

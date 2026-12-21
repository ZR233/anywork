use crate::support;
use crate::tool_support::prepare_text;

use std::{
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, AtomicUsize, Ordering},
    },
    time::{Duration, Instant},
};

use any_agent::{
    context::{ContextSnapshot, ContextSource, OpaquePayload},
    model::{
        DynModelSession, ModelError, ModelFailureKind, ModelProgress, ModelRequest, ModelSession,
        ModelStepOutput, ModelTextChannel, ObservedItemKind, ObservedPart, ObservedPartIdentity,
        ObservedPartKind, PreparedModelCall, ProviderPartIdentity,
    },
    thread::{
        AgentHost, ContinuationReason, CoreEvent, CoreLiveEvent, ExecutionPhase, ModelStepLimit,
        ResumeRequest, ThreadError, TurnOutcome, TurnState,
        current::{RuntimeEpoch, ThreadCurrent},
        input::{InputDriverOptions, InputExecution, InputPurpose, InputState, ThreadInput},
    },
    tool::{
        ToolOutput,
        opaque::{CallContext, ToolError},
    },
};
use pl_agent_tool::Tool;
use tokio::sync::Notify;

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
                CoreEvent::Live(CoreLiveEvent::RunActivity {
                    execution: Some(exec)
                }) if exec.id == exec_id && exec.phase == ExecutionPhase::Stopping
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
const STEER_SETTLE_TIMEOUT: Duration = Duration::from_secs(30);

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
}

impl SteerGroup {
    const ALL: [Self; 7] = [
        Self::IdleWait,
        Self::Preparing,
        Self::FirstPacket,
        Self::Backoff,
        Self::StreamingText,
        Self::ProgressUpdates,
        Self::ConsecutiveMessages,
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
        }
    }

    /// Whether the scenario first owns an in-flight request of its own.
    fn has_old_request(self) -> bool {
        self != Self::IdleWait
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
    /// When a request whose frozen context already carries the target entered `execute`.
    target_execute: Option<Instant>,
    /// When that request published its first output.
    target_output: Option<Instant>,
    /// Context record identities of the newest executed request, for loss and duplicate checks.
    last_context_ids: Vec<String>,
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
            // The old candidate stays inside prepare for its whole natural duration. The owner
            // can only refresh it after this future returns, so the message waits for the freeze.
            tokio::time::sleep(old_delay).await;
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
                    if is_target {
                        probe.marks.lock().unwrap().target_execute = Some(Instant::now());
                    }
                    publish_steer_output(&request, 1);
                    if is_target {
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
            for version in 1..=STEER_PROGRESS_UPDATES {
                publish_steer_output(request, version);
                if version == 1 {
                    probe.content_ready.notify_one();
                }
                tokio::time::sleep(Duration::from_millis(1)).await;
            }
            probe.marks.lock().unwrap().old_settled = Some(Instant::now());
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
    accept: Vec<Duration>,
    cancel: Vec<Duration>,
    execute: Vec<Duration>,
    output: Vec<Duration>,
    old_to_execute: Vec<Duration>,
    requests: usize,
    cancels: usize,
    duplicate: usize,
    lost: usize,
}

async fn steer_iteration(
    host: &AgentHost,
    probe: &Arc<SteerProbe>,
    group: SteerGroup,
    iteration: usize,
    measured: bool,
    samples: &mut SteerSamples,
) {
    let target = format!("target-{iteration}");
    let base = format!("base-{iteration}");
    probe.reset(&target, group.has_old_request());
    let prepared_before = probe.prepared.load(Ordering::SeqCst);
    let executed_before = probe.executed.load(Ordering::SeqCst);
    let cancels_before = probe.cancels.load(Ordering::SeqCst);

    match group {
        SteerGroup::IdleWait | SteerGroup::ConsecutiveMessages => {}
        SteerGroup::Backoff => {
            host.submit_input(msg(&base, "base"), Some(steer_driver(group)))
                .await
                .expect("base input accepted");
            wait_execution_phase(host, ExecutionPhase::Waiting, Duration::from_secs(5)).await;
        }
        SteerGroup::Preparing => {
            host.submit_input(msg(&base, "base"), Some(steer_driver(group)))
                .await
                .expect("base input accepted");
            wait_counter(
                &probe.prepared,
                prepared_before + 1,
                Duration::from_secs(5),
                "the old prepare",
            )
            .await;
        }
        SteerGroup::FirstPacket => {
            host.submit_input(msg(&base, "base"), Some(steer_driver(group)))
                .await
                .expect("base input accepted");
            wait_counter(
                &probe.executed,
                executed_before + 1,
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

    let (t0, t1) = if group == SteerGroup::ConsecutiveMessages {
        let t0 = Instant::now();
        for index in 0..STEER_BURST_MESSAGES {
            let id = if index + 1 == STEER_BURST_MESSAGES {
                target.clone()
            } else {
                format!("burst-{iteration}-{index}")
            };
            let receipt = host
                .submit_input(
                    msg(&id, &format!("burst {index}")),
                    Some(steer_driver(group)),
                )
                .await
                .expect("burst input accepted");
            assert_eq!(receipt.state, InputState::Pending);
        }
        (t0, Instant::now())
    } else {
        let t0 = Instant::now();
        let receipt = host
            .submit_input(
                msg(&target, &format!("target {iteration}")),
                Some(steer_driver(group)),
            )
            .await
            .expect("target input accepted");
        assert_eq!(receipt.state, InputState::Pending);
        (t0, Instant::now())
    };
    settle_report_thread(host, STEER_SETTLE_TIMEOUT).await;

    let (cancel_observed, old_settled, target_execute, target_output, last_ids) = {
        let marks = probe.marks.lock().unwrap();
        (
            marks.cancel_observed,
            marks.old_settled,
            marks.target_execute,
            marks.target_output,
            marks.last_context_ids.clone(),
        )
    };
    let cancels = probe.cancels.load(Ordering::SeqCst) - cancels_before;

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
    for id in &expected {
        let count = last_ids.iter().filter(|record| *record == id).count();
        if count == 0 {
            samples.lost += 1;
        } else if count > 1 {
            samples.duplicate += 1;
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

    if measured {
        samples.accept.push(t1 - t0);
        if let Some(observed) = cancel_observed {
            samples.cancel.push(observed.saturating_duration_since(t0));
        }
        if let Some(execute) = target_execute {
            samples.execute.push(execute.saturating_duration_since(t0));
        }
        if let Some(output) = target_output {
            samples.output.push(output.saturating_duration_since(t0));
        }
        if group == SteerGroup::StreamingText
            && let (Some(old), Some(execute)) = (old_settled, target_execute)
        {
            samples
                .old_to_execute
                .push(execute.saturating_duration_since(old));
        }
        samples.requests += 1;
        samples.cancels += cancels;
    }
}

async fn run_steer_group(
    group: SteerGroup,
    old_delay: Duration,
    label: &str,
    warmup: usize,
    repeats: usize,
) {
    let probe = SteerProbe::new();
    let host = support::start(
        format!("steer-{label}"),
        DynModelSession::new(SteerProvider {
            group,
            probe: Arc::clone(&probe),
            old_delay,
        }),
    )
    .await
    .expect("the report thread starts");
    let mut samples = SteerSamples::default();
    for iteration in 0..(warmup + repeats) {
        steer_iteration(
            &host,
            &probe,
            group,
            iteration,
            iteration >= warmup,
            &mut samples,
        )
        .await;
    }
    report_row(label, "T1_minus_T0", &mut samples.accept, "");
    report_row(label, "Tc_minus_T0", &mut samples.cancel, "");
    report_row(label, "T2_minus_T0", &mut samples.execute, "");
    report_row(label, "T3_minus_T0", &mut samples.output, "");
    if group == SteerGroup::StreamingText {
        report_row(label, "old_complete_to_T2", &mut samples.old_to_execute, "");
    }
    let requests = samples.requests;
    let cancels = samples.cancels;
    let duplicate = samples.duplicate;
    let lost = samples.lost;
    let max_concurrency = probe.maximum.load(Ordering::SeqCst);
    let old_delay_ms = old_delay.as_millis();
    println!(
        "group={label} summary requests={requests} cancels={cancels} duplicate={duplicate} lost={lost} max_concurrency={max_concurrency} warmup={warmup} repeats={repeats} old_delay_ms={old_delay_ms}"
    );
    assert_eq!(samples.lost, 0, "{label} lost a target context record");
    assert_eq!(samples.duplicate, 0, "{label} consumed a target twice");
    assert_eq!(
        probe.maximum.load(Ordering::SeqCst),
        1,
        "{label} ran two provider requests at once"
    );
    assert_eq!(
        probe.landing_cancelled.load(Ordering::SeqCst),
        0,
        "{label} withdrew a replacement request that already owned the admission"
    );
    host.close().await.expect("the report thread closes");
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
        let old_delay_ms = STEER_OLD_DELAY.as_millis();
        let long_wait_ms = STEER_LONG_WAIT.as_millis();
        println!(
            "report=steer_latency workers=2 warmup={STEER_WARMUP} repeats={STEER_REPEATS} old_delay_ms={old_delay_ms} long_wait_ms={long_wait_ms} burst_messages={STEER_BURST_MESSAGES} progress_updates={STEER_PROGRESS_UPDATES}"
        );
        for group in SteerGroup::ALL {
            run_steer_group(
                group,
                STEER_OLD_DELAY,
                group.name(),
                STEER_WARMUP,
                STEER_REPEATS,
            )
            .await;
        }
        run_steer_group(
            SteerGroup::FirstPacket,
            STEER_LONG_WAIT,
            "long_wait_10s",
            0,
            1,
        )
        .await;
    });
}

const PRESSURE_PAYLOAD_BYTES: usize = 1024;
const PRESSURE_SINGLE_LOOP_UPDATES: usize = 1000;
const PRESSURE_MANY_LOOPS: usize = 100;
/// Every admitted message copies the whole unconsumed Inbox, so 100 loops × 1000 messages would
/// copy about 5e9 records. The default keeps both dimensions and only scales the per-loop count;
/// the report prints the counts it used.
const PRESSURE_MANY_LOOP_UPDATES: usize = 100;
const PRESSURE_AUTHORIZATION_NOTIFICATIONS: usize = 100_000;
const PRESSURE_WATCH_REPORTS: usize = 1000;
const PRESSURE_CALLERS: usize = 16;
const PRESSURE_PER_CALLER: usize = 16;
const PRESSURE_COMMAND_BURST: usize = 10_000;
const PRESSURE_PAUSED_MESSAGES: usize = PRESSURE_CALLERS * PRESSURE_PER_CALLER;
const PRESSURE_PAUSED_INPUTS: usize = PRESSURE_CALLERS * PRESSURE_PER_CALLER;
const PRESSURE_SUSTAINED_MESSAGES: usize = 200;
const PRESSURE_MODEL_GATE: Duration = Duration::from_secs(5);
const PRESSURE_BARRIER_GRACE: Duration = Duration::from_millis(200);
const PRESSURE_DRAIN_TIMEOUT: Duration = Duration::from_secs(300);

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

/// Result of one paused-Owner producer phase.
struct PressurePhase {
    durations: Vec<Duration>,
    /// Time from the barrier release until the first receipt came back.
    first_receipt: Duration,
    /// Time from the barrier release until every receipt came back.
    recovery: Duration,
    sequences: Vec<u64>,
    accepted: usize,
}

/// Synchronous Owner barrier.
///
/// On a current-thread runtime the Owner is a task that only runs while the report task awaits.
/// This synchronous section therefore holds the Owner without blocking anything but the callers
/// it deliberately waits for, while producers on their own OS threads keep enqueuing.
fn owner_barrier(expected_entered: usize, entered: &AtomicUsize, settled: &AtomicUsize) {
    let deadline = Instant::now() + Duration::from_secs(30);
    while entered.load(Ordering::SeqCst) < expected_entered {
        assert!(
            Instant::now() < deadline,
            "producers reach their first send"
        );
        std::thread::sleep(Duration::from_millis(1));
    }
    std::thread::sleep(PRESSURE_BARRIER_GRACE);
    assert_eq!(
        entered.load(Ordering::SeqCst),
        expected_entered,
        "one reliable caller keeps at most one unconfirmed command"
    );
    assert_eq!(
        settled.load(Ordering::SeqCst),
        0,
        "a paused Owner answers no receipt"
    );
}

/// Waits until every producer of one phase settled and returns its timings.
async fn drain_pressure_phase(
    settled: &AtomicUsize,
    accepted: usize,
    release: Instant,
) -> (Duration, Duration) {
    let mut drained = 0;
    let mut first = None;
    while drained < accepted {
        tokio::time::sleep(Duration::from_millis(1)).await;
        drained = settled.load(Ordering::SeqCst);
        if first.is_none() && drained > 0 {
            first = Some(release.elapsed());
        }
        assert!(
            release.elapsed() < PRESSURE_DRAIN_TIMEOUT,
            "a released Owner drains the backlog"
        );
    }
    (first.unwrap_or_default(), release.elapsed())
}

/// Pauses the Owner while `loops` independent tool report loops each send 1 KiB updates and
/// await every receipt before the next one.
async fn paused_owner_loops(host: &AgentHost, loops: usize, updates: usize) -> PressurePhase {
    let entered = Arc::new(AtomicUsize::new(0));
    let settled = Arc::new(AtomicUsize::new(0));
    let durations = Arc::new(Mutex::new(Vec::with_capacity(loops * updates)));
    let sequences = Arc::new(Mutex::new(Vec::with_capacity(loops * updates)));
    let mut threads = Vec::with_capacity(loops);
    for loop_index in 0..loops {
        let host = host.clone();
        let entered = Arc::clone(&entered);
        let settled = Arc::clone(&settled);
        let durations = Arc::clone(&durations);
        let sequences = Arc::clone(&sequences);
        threads.push(std::thread::spawn(move || {
            for update in 0..updates {
                let id = format!("report-{loop_index}-{update}");
                let message = pressure_message(
                    &id,
                    format!("tool:report-{loop_index}"),
                    pressure_payload(&id),
                );
                entered.fetch_add(1, Ordering::SeqCst);
                let started = Instant::now();
                let sequence = futures::executor::block_on(host.send_message(message))
                    .expect("every update is accepted");
                durations.lock().unwrap().push(started.elapsed());
                sequences.lock().unwrap().push(sequence);
                settled.fetch_add(1, Ordering::SeqCst);
            }
        }));
    }
    owner_barrier(loops, &entered, &settled);
    let release = Instant::now();
    let (first_receipt, recovery) = drain_pressure_phase(&settled, loops * updates, release).await;
    for thread in threads {
        thread.join().expect("the producer thread joins");
    }
    let durations = durations.lock().unwrap().clone();
    let sequences = sequences.lock().unwrap().clone();
    PressurePhase {
        durations,
        first_receipt,
        recovery,
        sequences,
        accepted: loops * updates,
    }
}

/// Pauses the Owner while every caller sends small commands and awaits their receipts.
async fn paused_owner_commands(host: &AgentHost) -> PressurePhase {
    let per_caller = PRESSURE_COMMAND_BURST / PRESSURE_CALLERS;
    let accepted = per_caller * PRESSURE_CALLERS;
    let entered = Arc::new(AtomicUsize::new(0));
    let settled = Arc::new(AtomicUsize::new(0));
    let durations = Arc::new(Mutex::new(Vec::with_capacity(accepted)));
    let mut threads = Vec::with_capacity(PRESSURE_CALLERS);
    for caller in 0..PRESSURE_CALLERS {
        let host = host.clone();
        let entered = Arc::clone(&entered);
        let settled = Arc::clone(&settled);
        let durations = Arc::clone(&durations);
        threads.push(std::thread::spawn(move || {
            for index in 0..per_caller {
                entered.fetch_add(1, Ordering::SeqCst);
                let started = Instant::now();
                futures::executor::block_on(
                    host.interrupt_turn(Some(format!("stale-{caller}-{index}"))),
                )
                .expect("a stale interrupt is answered without an active Turn");
                durations.lock().unwrap().push(started.elapsed());
                settled.fetch_add(1, Ordering::SeqCst);
            }
        }));
    }
    owner_barrier(PRESSURE_CALLERS, &entered, &settled);
    let release = Instant::now();
    let (first_receipt, recovery) = drain_pressure_phase(&settled, accepted, release).await;
    for thread in threads {
        thread.join().expect("the command caller joins");
    }
    PressurePhase {
        durations: durations.lock().unwrap().clone(),
        first_receipt,
        recovery,
        sequences: Vec::new(),
        accepted,
    }
}

/// Checks one paused-Owner message phase against the updates it sent.
fn check_pressure_phase(host: &AgentHost, phase: &PressurePhase) {
    let snapshot = host.snapshot();
    assert_eq!(
        snapshot.inbox.len(),
        phase.accepted,
        "no accepted update may be lost"
    );
    assert_eq!(
        snapshot.inbox_sequence, phase.accepted as u64,
        "the admission watermark follows the accepted updates"
    );
    let mut sorted = phase.sequences.clone();
    sorted.sort_unstable();
    sorted.dedup();
    assert_eq!(sorted.len(), phase.accepted, "no update is admitted twice");
    // The live preview is the newest accepted fact, not an older publication.
    let newest = snapshot
        .inbox
        .last()
        .expect("the pending Inbox keeps every update");
    assert_eq!(newest.sequence, phase.accepted as u64);
    assert_eq!(
        newest.message.payload.content().len(),
        PRESSURE_PAYLOAD_BYTES
    );
}

fn print_pressure_phase(label: &str, phase: &PressurePhase, note: &str) {
    report_row(
        label,
        "enqueue_to_receipt",
        &mut phase.durations.clone(),
        " note=includes_owner_barrier",
    );
    let seconds = phase.recovery.as_secs_f64().max(0.001);
    let accepted = phase.accepted;
    let first_receipt_ms = phase.first_receipt.as_secs_f64() * 1000.0;
    let drained_ms = phase.recovery.as_secs_f64() * 1000.0;
    let throughput = accepted as f64 / seconds;
    println!(
        "group={label} summary accepted={accepted} peak_unconfirmed_per_caller=1 release_to_first_receipt_ms={first_receipt_ms:.3} release_to_drained_ms={drained_ms:.3} throughput_per_second={throughput:.0}{note}"
    );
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
async fn paused_model_pressure() {
    let probe = Arc::new(GatedModelProbe {
        requests: AtomicUsize::new(0),
        entered: Notify::new(),
        release: Notify::new(),
        gate: PRESSURE_MODEL_GATE,
        contexts: Mutex::new(Vec::new()),
    });
    let host = support::start(
        "pressure-paused-model".into(),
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
    let mut callers = Vec::with_capacity(PRESSURE_CALLERS);
    for caller in 0..PRESSURE_CALLERS {
        let host = host.clone();
        let message_sequences = Arc::clone(&message_sequences);
        let input_ids = Arc::clone(&input_ids);
        callers.push(tokio::spawn(async move {
            for index in 0..PRESSURE_PER_CALLER {
                let id = format!("paused-message-{caller}-{index}");
                let message = pressure_message(&id, "tool:paused".into(), pressure_payload(&id));
                let receipt = host
                    .deliver_message(message, any_agent::WakePolicy::StoreOnly)
                    .await
                    .expect("a paused model still accepts StoreOnly messages");
                message_sequences
                    .lock()
                    .unwrap()
                    .push(receipt.accepted_sequence);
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
        }));
    }
    for caller in callers {
        caller.await.expect("the SDK caller finished");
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
    assert_eq!(unconsumed.len(), PRESSURE_PAUSED_MESSAGES);
    assert_eq!(
        message_bytes,
        PRESSURE_PAUSED_MESSAGES * PRESSURE_PAYLOAD_BYTES
    );
    assert_eq!(pending.len(), PRESSURE_PAUSED_INPUTS);
    assert_eq!(input_bytes, PRESSURE_PAUSED_INPUTS * PRESSURE_PAYLOAD_BYTES);
    assert_eq!(snapshot.consumed_messages, 0);

    let release = Instant::now();
    probe.release.notify_one();
    tokio::time::sleep(Duration::from_millis(1)).await;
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
    assert_eq!(
        expected.len(),
        PRESSURE_PAUSED_MESSAGES + PRESSURE_PAUSED_INPUTS
    );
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
    assert_eq!(missing, 0, "every accepted identity is consumed once");
    assert_eq!(duplicated, 0, "no accepted identity is consumed twice");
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
        "group=paused_model accepted_messages={PRESSURE_PAUSED_MESSAGES} message_bytes={message_bytes} accepted_inputs={PRESSURE_PAUSED_INPUTS} input_bytes={input_bytes} unconsumed_while_paused={unconsumed_len} model_gate_ms={model_gate_ms} release_to_request_ms={request_ms} release_to_settled_ms={settled_ms:.3} consumed_identities={consumed} missing={missing} duplicated={duplicated}"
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

async fn owner_pressure_report_async() {
    let model_gate_ms = PRESSURE_MODEL_GATE.as_millis();
    println!(
        "report=owner_pressure runtime=current_thread payload_bytes={PRESSURE_PAYLOAD_BYTES} single_loop_updates={PRESSURE_SINGLE_LOOP_UPDATES} many_loops={PRESSURE_MANY_LOOPS} many_loop_updates={PRESSURE_MANY_LOOP_UPDATES} authorization_notifications={PRESSURE_AUTHORIZATION_NOTIFICATIONS} watch_reports={PRESSURE_WATCH_REPORTS} command_burst={PRESSURE_COMMAND_BURST} callers={PRESSURE_CALLERS} paused_messages={PRESSURE_PAUSED_MESSAGES} paused_inputs={PRESSURE_PAUSED_INPUTS} sustained_messages={PRESSURE_SUSTAINED_MESSAGES} model_gate_ms={model_gate_ms}"
    );
    for (label, loops, updates) in [
        ("loops_1", 1, PRESSURE_SINGLE_LOOP_UPDATES),
        ("loops_100", PRESSURE_MANY_LOOPS, PRESSURE_MANY_LOOP_UPDATES),
    ] {
        let host = support::start(
            format!("pressure-{label}"),
            DynModelSession::new(QuietModel),
        )
        .await
        .expect("the report thread starts");
        let delivery = host.subscribe_delivery();
        let before = delivery.version();
        let phase = paused_owner_loops(&host, loops, updates).await;
        check_pressure_phase(&host, &phase);
        let moved = delivery.version().wrapping_sub(before);
        assert!(
            moved >= phase.accepted as u64,
            "every accepted update moves the delivery watch"
        );
        print_pressure_phase(label, &phase, "");
        println!(
            "group={label} summary loops={loops} updates_per_loop={updates} delivery_version_delta={moved} note=inbox_depth_equals_accepted_while_owner_is_paused"
        );
        host.close().await.expect("the report thread closes");
    }
    {
        let host = support::start(
            "pressure-authorization".into(),
            DynModelSession::new(QuietModel),
        )
        .await
        .expect("the report thread starts");
        let reader = host.runtime_binding();
        let started = Instant::now();
        for _ in 0..PRESSURE_AUTHORIZATION_NOTIFICATIONS {
            reader.authorization_changed();
        }
        let authorization = started.elapsed();
        let mut durations = Vec::with_capacity(PRESSURE_WATCH_REPORTS);
        for index in 0..PRESSURE_WATCH_REPORTS {
            let id = format!("watch-{index}");
            let message = pressure_message(&id, "tool:watch".into(), pressure_payload(&id));
            let started = Instant::now();
            host.publish_external_report(message, Vec::new(), false)
                .await
                .expect("the watch report is accepted");
            durations.push(started.elapsed());
        }
        report_row("watch_updates", "report_to_receipt", &mut durations, "");
        let snapshot = host.snapshot();
        assert_eq!(
            snapshot.inbox_sequence, PRESSURE_WATCH_REPORTS as u64,
            "the owner drained every watch report after the authorization burst"
        );
        let burst_ms = authorization.as_secs_f64() * 1000.0;
        let newest = snapshot
            .inbox
            .last()
            .map_or_else(|| "N/A".to_owned(), |record| record.message.id.clone());
        println!(
            "group=authorization summary notifications={PRESSURE_AUTHORIZATION_NOTIFICATIONS} burst_ms={burst_ms:.3} watch_reports={PRESSURE_WATCH_REPORTS} newest_identity={newest} owner_responsive=true"
        );
        host.close().await.expect("the report thread closes");
    }
    {
        let host = support::start("pressure-commands".into(), DynModelSession::new(QuietModel))
            .await
            .expect("the report thread starts");
        let phase = paused_owner_commands(&host).await;
        print_pressure_phase(
            "command_burst",
            &phase,
            " note=backlog_depth_not_observable_from_public_api",
        );
        host.close().await.expect("the report thread closes");
    }
    paused_model_pressure().await;
    sustained_producer_pressure().await;
}

#[test]
#[ignore = "real-clock owner pressure report; run with -- --ignored --nocapture --test-threads=1"]
fn owner_pressure_report() {
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("a current-thread runtime");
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
                        samples.lock().unwrap().push((Instant::now(), rss, hwm));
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
    println!(
        "report=owner_memory platform={platform} sample_interval_ms={sample_interval_ms} messages={MEMORY_MESSAGES} small_payload_bytes={MEMORY_SMALL_PAYLOAD} large_payload_bytes={MEMORY_LARGE_PAYLOAD} leak_warmup_rounds={MEMORY_WARMUP_ROUNDS} leak_rounds={MEMORY_LEAK_ROUNDS} stable_window_s={stable_window_s} tail_window_s={tail_window_s}"
    );
    let sampler = MemorySampler::start();
    for (label, payload_bytes) in [
        ("small_1k", MEMORY_SMALL_PAYLOAD),
        ("large_64k", MEMORY_LARGE_PAYLOAD),
    ] {
        memory_scenario(&sampler, label, payload_bytes).await;
    }
    memory_leak_report().await;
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

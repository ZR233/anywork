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
        ModelStepOutput, ModelTextChannel, ObservedItemKind, ObservedPart, ObservedPartIdentity,
        ObservedPartKind, PreparedModelCall, ProviderPartIdentity,
    },
    thread::{
        AgentHost, ContinuationReason, CoreEvent, CoreLiveEvent, ExecutionPhase, ModelStepLimit,
        ResumeRequest, ThreadError, TurnOutcome, TurnState,
        context_preparation::{
            ContextPreparation, ContextPreparationHook, ContextPreparationRequest, ContextPreparer,
        },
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

fn provider_output_text(item_id: &str, text_chunk: &str) -> ObservedPart {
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
    if pred(&thread.snapshot()) {
        return;
    }
    let mut updates = thread.subscribe();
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
                    if let Some(progress) = &request.progress {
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
    let effects = thread.effects().await.unwrap();
    assert!(
        effects
            .iter()
            .all(|effect| effect.step_preemptions.is_empty())
    );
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
    #[derive(Debug)]
    struct GatePrep {
        entered: Arc<Notify>,
        release: Arc<Notify>,
        used: AtomicBool,
    }
    impl ContextPreparationHook for GatePrep {
        async fn before_step(&self, _: ContextPreparationRequest) -> ContextPreparation {
            if !self.used.swap(true, Ordering::SeqCst) {
                self.entered.notify_one();
                self.release.notified().await;
            }
            ContextPreparation::Unchanged
        }
    }

    let (model, requests) = support::ScriptedModel::new(&[]);
    let thread = crate::support::start("fifo-multi".into(), DynModelSession::new(model))
        .await
        .unwrap();
    let entered = Arc::new(Notify::new());
    let release = Arc::new(Notify::new());
    thread
        .set_context_preparation(Some(ContextPreparer::new(GatePrep {
            entered: entered.clone(),
            release: release.clone(),
            used: AtomicBool::new(false),
        })))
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

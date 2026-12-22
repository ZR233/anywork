//! Contracts for the single-loop Thread owner and single ordered CoreEvent exit.
use crate::support;

use std::sync::Arc;

use any_agent::{
    context::{ContextContent, OpaquePayload},
    model::{
        AggregateChannel, DynModelSession, ModelError, ModelMemberError, ModelProgress,
        ModelRequest, ModelSession, ModelStepOutput, ObservedPart, ObservedPartIdentity,
        PreparedModelCall, ToolProgressUpdate,
    },
    thread::{
        AttemptOutcome, ModelStepLimit, TurnOutcome, TurnState,
        events::{CoreEvent, CoreLiveEvent},
        inbox::ThreadMessage,
        interactions::{InteractionRequest, InteractionResolution, InteractionResponse},
    },
    tool::{
        ToolOutput,
        opaque::{CallContext, ToolError},
    },
};
use tokio::sync::Notify;
use tokio_util::sync::CancellationToken;

use support::turn;

#[derive(Debug)]
struct ProgressTool {
    started: Arc<Notify>,
    release: CancellationToken,
}

impl pl_agent_tool::Tool for ProgressTool {
    type Input = OpaquePayload;
    type Context = CallContext;
    type Output = ToolOutput;
    type Error = ToolError;

    fn definition(&self) -> &pl_agent_tool::ToolDefinition {
        static DEFINITION: std::sync::LazyLock<pl_agent_tool::ToolDefinition> =
            std::sync::LazyLock::new(|| {
                pl_agent_tool::ToolDefinition::text("progress_tool", "Emits live tool progress")
                    .unwrap()
            });
        &DEFINITION
    }

    async fn execute(
        &self,
        _: OpaquePayload,
        context: CallContext,
    ) -> Result<ToolOutput, ToolError> {
        let _ = context
            .tasks
            .as_ref()
            .unwrap()
            .report_output(ToolProgressUpdate::append("stdout", "running tool step"))
            .await;
        self.started.notify_one();
        self.release.cancelled().await;
        Ok(ToolOutput::from_data(
            serde_json::Value::String("tool result payload".into()),
            vec![support::text("tool result content")],
        ))
    }
}

struct StreamingToolAndTextModel {
    step: usize,
    tool_started: Arc<Notify>,
    tool_release: CancellationToken,
}

impl ModelSession for StreamingToolAndTextModel {
    async fn prepare(&mut self, request: ModelRequest) -> Result<PreparedModelCall, ModelError> {
        let step = self.step;
        self.step += 1;
        let tool_started = self.tool_started.clone();
        let tool_release = self.tool_release.clone();
        Ok(PreparedModelCall::new(async move {
            let sender = request.stream.as_ref().unwrap();
            let progress = sender;
            if step == 0 {
                progress.publish(ModelProgress::new(
                    1,
                    vec![
                        ObservedPart::new(ObservedPartIdentity::Aggregate {
                            channel: AggregateChannel::Reasoning,
                        })
                        .appended("thinking first"),
                        ObservedPart::new(ObservedPartIdentity::Aggregate {
                            channel: AggregateChannel::Text,
                        })
                        .appended("calling tool"),
                    ],
                ));
                tokio::task::yield_now().await;
                Ok(ModelStepOutput {
                    turn_action: Default::default(),
                    attempt_id: request.attempt_id,
                    base_context_revision: request.context.revision,
                    content: vec![ContextContent::Text {
                        text: Arc::from("calling tool"),
                    }],
                    tool_calls: vec![any_agent::model::ModelToolCall {
                        call_id: "call-1".into(),
                        tool_id: "run_code".into(),
                        arguments: OpaquePayload::text("{}"),
                        presentation_contract: None,
                        rejection: None,
                    }],
                    private_context: None,
                    usage: Default::default(),
                })
            } else {
                let _ = (tool_started, tool_release, sender);
                progress.publish(ModelProgress::new(
                    1,
                    vec![
                        ObservedPart::new(ObservedPartIdentity::Aggregate {
                            channel: AggregateChannel::Text,
                        })
                        .appended("final response"),
                    ],
                ));
                tokio::task::yield_now().await;
                Ok(ModelStepOutput {
                    turn_action: Default::default(),
                    attempt_id: request.attempt_id,
                    base_context_revision: request.context.revision,
                    content: vec![ContextContent::Text {
                        text: Arc::from("final response"),
                    }],
                    tool_calls: vec![],
                    private_context: None,
                    usage: Default::default(),
                })
            }
        }))
    }

    async fn close(&mut self) -> Result<(), ModelError> {
        Ok(())
    }
}

#[tokio::test]
async fn fair_event_loop_settles_concurrent_commands_under_event_backlog() {
    let thread = crate::support::start_current("fair-backlog".into(), None)
        .await
        .unwrap();
    thread
        .request_interaction(InteractionRequest {
            id: "fair-interaction".into(),
            turn_id: "fair-turn".into(),
            payload: OpaquePayload::text("confirm"),
        })
        .await
        .unwrap();
    let mut subscription = thread.subscribe_events();

    // Queue a sustained event_rx backlog concurrently with a user_rx command before yielding.
    let messages = futures::future::join_all((0..40).map(|index| {
        thread.send_message(ThreadMessage {
            id: format!("msg-{index}"),
            source_id: "test".into(),
            kind: Default::default(),
            payload: OpaquePayload::text(format!("msg-{index}")),
            context: vec![],
        })
    }));
    let mut messages = std::pin::pin!(messages);
    assert!(futures::poll!(&mut messages).is_pending());
    let resolution = thread.resolve_interaction(InteractionResolution {
        continuation: None,
        id: "fair-interaction".into(),
        expected_revision: 1,
        response: InteractionResponse {
            payload: OpaquePayload::text("approve"),
            context: vec![],
        },
        mutations: vec![],
    });
    let mut resolution = std::pin::pin!(resolution);
    assert!(futures::poll!(&mut resolution).is_pending());
    resolution.await.unwrap();
    for result in messages.await {
        result.unwrap();
    }

    let live_events = support::drain_loop_events(&mut subscription);
    assert!(
        live_events
            .iter()
            .all(|event| matches!(event, CoreEvent::Live(_))),
        "lossy domain ring must not retain full Durable commits"
    );
    let durable = thread.effects().await.unwrap();
    assert!(
        durable.iter().any(|commit| commit
            .interactions
            .iter()
            .any(|row| row.request.id == "fair-interaction")),
        "ResolveInteraction must settle alongside the concurrent SendMessage backlog"
    );
    assert_eq!(
        thread.snapshot().inbox.len(),
        40,
        "all 40 reliable inbox messages must settle without drops"
    );
    thread.close().await.unwrap();
}

#[tokio::test(start_paused = true)]
async fn idle_owner_does_not_poll_or_advance_steps_until_reliable_event_wakes_it() {
    let (model, requests) = support::ScriptedModel::new(&[]);
    let thread =
        crate::support::start_current("idle-wait".into(), Some(DynModelSession::new(model)))
            .await
            .unwrap();
    let mut subscription = thread.subscribe_events();

    let first = thread.run_turn(turn("turn-1")).await.unwrap();
    assert_eq!(first.outcome, TurnOutcome::Completed);
    assert_eq!(first.model_steps, 1);
    assert_eq!(requests.lock().unwrap().len(), 1);
    let _ = support::drain_loop_events(&mut subscription);
    let idle_commit = thread.snapshot().commit_sequence;

    // Advance virtual time substantially while idle: no polling tick, no extra model steps,
    // and no spurious commits or live events may occur.
    tokio::time::advance(std::time::Duration::from_secs(60)).await;
    for _ in 0..8 {
        tokio::task::yield_now().await;
    }
    assert_eq!(requests.lock().unwrap().len(), 1);
    assert_eq!(thread.snapshot().commit_sequence, idle_commit);
    assert!(support::drain_loop_events(&mut subscription).is_empty());

    // Reliable inbox message wakes the parked Owner cleanly without launching a model step.
    thread
        .send_message(ThreadMessage {
            id: "wake-msg".into(),
            source_id: "test".into(),
            kind: Default::default(),
            payload: OpaquePayload::text("hello after idle"),
            context: vec![],
        })
        .await
        .unwrap();
    assert_eq!(thread.snapshot().inbox.len(), 1);
    assert_eq!(requests.lock().unwrap().len(), 1);

    // Explicit follow-up turn wakes the Owner and runs exactly one additional model step.
    let second = thread.run_turn(turn("turn-2")).await.unwrap();
    assert_eq!(second.outcome, TurnOutcome::Completed);
    assert_eq!(second.model_steps, 1);
    assert_eq!(requests.lock().unwrap().len(), 2);
    thread.close().await.unwrap();
}

#[tokio::test]
async fn core_event_stream_emits_live_and_durable_events_in_strict_order() {
    let tool_started = Arc::new(Notify::new());
    let tool_release = CancellationToken::new();
    let model = StreamingToolAndTextModel {
        step: 0,
        tool_started: tool_started.clone(),
        tool_release: tool_release.clone(),
    };
    let thread = crate::support::start("ordered-events".into(), DynModelSession::new(model))
        .await
        .unwrap();
    let mut subscription = thread.subscribe_events();
    thread
        .register_tools(crate::native_program::controls(vec![
            crate::native_program::program(ProgressTool {
                started: tool_started.clone(),
                release: tool_release.clone(),
            }),
        ]))
        .await
        .unwrap();

    let runner = {
        let thread = thread.clone();
        tokio::spawn(async move {
            let mut input = turn("turn-ordered");
            input.max_model_steps = ModelStepLimit::Limited(4.try_into().unwrap());
            thread.run_turn(input).await
        })
    };

    tool_started.notified().await;
    tool_release.cancel();
    let completion = runner.await.unwrap().unwrap();
    assert_eq!(completion.outcome, TurnOutcome::Completed);

    let events = support::drain_loop_events(&mut subscription);
    assert!(
        events
            .iter()
            .all(|event| matches!(event, CoreEvent::Live(_))),
        "lossy domain ring must not retain full Durable commits"
    );
    let run_started_pos = events
        .iter()
        .position(|e| {
            matches!(
                e,
                CoreEvent::Live(CoreLiveEvent::RunActivity { execution: Some(_) })
            )
        })
        .expect("RunActivity(Some) emitted");
    let reasoning_pos = events
        .iter()
        .position(|e| matches!(e, CoreEvent::Live(CoreLiveEvent::ReasoningDelta { .. })))
        .expect("ReasoningDelta emitted");
    let text_start_pos = events
        .iter()
        .position(|e| matches!(e, CoreEvent::Live(CoreLiveEvent::TextStreamStarted { .. })))
        .expect("TextStreamStarted emitted");
    let text_delta_pos = events
        .iter()
        .position(|e| matches!(e, CoreEvent::Live(CoreLiveEvent::TextStreamDelta { .. })))
        .expect("TextStreamDelta emitted");
    let text_end_pos = events
        .iter()
        .position(|e| matches!(e, CoreEvent::Live(CoreLiveEvent::TextStreamEnded { .. })))
        .expect("TextStreamEnded emitted");
    let tool_progress_pos = events
        .iter()
        .position(|e| matches!(e, CoreEvent::Live(CoreLiveEvent::ToolProgress { .. })))
        .expect("ToolProgress emitted");
    let CoreEvent::Live(CoreLiveEvent::RunActivity {
        execution: Some(started),
    }) = &events[run_started_pos]
    else {
        unreachable!("matched the start event")
    };
    let run_cleared_pos = events
        .iter()
        .rposition(|event| {
            matches!(
                event,
                CoreEvent::Live(CoreLiveEvent::ExecutionEnded { execution_id })
                    if execution_id == &started.id
            )
        })
        .expect("matching ExecutionEnded emitted");

    assert!(run_started_pos < reasoning_pos);
    assert!(reasoning_pos <= text_start_pos);
    assert!(text_start_pos < text_delta_pos);
    assert!(text_delta_pos < text_end_pos);
    assert!(text_end_pos < tool_progress_pos);
    assert!(tool_progress_pos < run_cleared_pos);

    let durable = thread.effects().await.unwrap();
    let first_attempt_commit_pos = durable
        .iter()
        .position(|commit| {
            commit
                .attempt
                .as_ref()
                .is_some_and(|a| matches!(a.outcome, AttemptOutcome::Committed(_)))
        })
        .expect("AttemptCommitted durable commit emitted");
    let turn_finished_pos = durable
        .iter()
        .position(|commit| {
            commit
                .turn
                .as_ref()
                .is_some_and(|t| t.state == TurnState::Finished(TurnOutcome::Completed))
        })
        .expect("TurnFinished durable commit emitted");
    assert!(first_attempt_commit_pos < turn_finished_pos);

    let _ = ModelMemberError::Closed;
    thread.close().await.unwrap();
}

#[tokio::test]
async fn shared_bus_survives_first_owner_close_and_reclaims_key_on_drop() {
    let bus = pl_bus::Bus::new();
    let first =
        any_agent::AgentHost::start_current_with_bus("shared-bus-first".into(), None, bus.clone())
            .unwrap();
    let second =
        any_agent::AgentHost::start_current_with_bus("shared-bus-second".into(), None, bus.clone())
            .unwrap();
    let first_key = first.execution_key();
    let second_key = second.execution_key();
    assert_ne!(first_key.runtime_epoch, second_key.runtime_epoch);

    let mut first_sub = first.subscribe_events();
    let mut first_sig = first.subscribe_api_live_signal().unwrap();
    first_sig.mark_current();
    let mut second_sub = second.subscribe_events();
    assert!(bus.has_subscribers(&any_agent::thread::THREAD_LIVE_EVENTS.at(first_key.clone())));
    assert!(bus.has_subscribers(&any_agent::thread::THREAD_LIVE_EVENTS.at(second_key.clone())));

    // Buffer an unread frame on `first_sub` right before close: close().await must already
    // have retired both keys before returning Ok(()).
    first
        .send_message(ThreadMessage {
            id: "buffered-before-close".into(),
            source_id: "test".into(),
            kind: Default::default(),
            payload: OpaquePayload::text("stale"),
            context: vec![],
        })
        .await
        .unwrap();

    first.close().await.unwrap();
    assert!(matches!(
        first_sub.receiver.try_recv(),
        Err(pl_bus::TryRecvError::Closed)
    ));
    assert!(matches!(
        first_sub.receiver.recv().await,
        Err(pl_bus::RecvError::Closed)
    ));
    assert_eq!(first_sig.changed().await, Err(pl_bus::RecvError::Closed));
    assert!(!bus.has_subscribers(&any_agent::thread::THREAD_LIVE_EVENTS.at(first_key)));
    drop((first_sub, first_sig));

    // Second owner sharing the same Bus continues delivering events cleanly.
    second
        .send_message(ThreadMessage {
            id: "after-first-close".into(),
            source_id: "test".into(),
            kind: Default::default(),
            payload: OpaquePayload::text("still alive"),
            context: vec![],
        })
        .await
        .unwrap();
    let batch = second_sub.receiver.recv().await.unwrap();
    assert_eq!(batch.runtime_epoch, second_key.runtime_epoch);
    assert!(batch.event_seq > second_sub.last_event_seq);

    drop(second_sub);
    assert!(!bus.has_subscribers(&any_agent::thread::THREAD_LIVE_EVENTS.at(second_key)));
    second.close().await.unwrap();
    bus.close();
}

#[tokio::test]
async fn slow_subscriber_lags_past_ring_512_without_blocking_owner_or_fast_reader() {
    let thread = crate::support::start_current("lag-isolation".into(), None)
        .await
        .unwrap();
    let mut slow = thread.subscribe_events();
    let mut fast = thread.subscribe_events();

    for index in 0..560usize {
        thread
            .send_message(ThreadMessage {
                id: format!("burst-{index}"),
                source_id: "test".into(),
                kind: Default::default(),
                payload: OpaquePayload::text("x"),
                context: vec![],
            })
            .await
            .unwrap();
        let batch = fast.receiver.recv().await.unwrap();
        assert_eq!(batch.event_seq, fast.last_event_seq + 1);
        fast.last_event_seq = batch.event_seq;
    }

    assert!(matches!(
        slow.receiver.try_recv(),
        Err(pl_bus::TryRecvError::Lagged { .. })
    ));
    assert!(slow.resync());
    assert_eq!(slow.view.inbox.len(), 560);
    assert!(thread.api_live_cut().sample.is_none());
    thread.close().await.unwrap();
}

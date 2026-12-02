use crate::support;
use crate::tool_support;
use crate::tool_support::prepare_text;

use std::sync::{
    Arc, Mutex,
    atomic::{AtomicBool, Ordering},
};

use any_agent::context::{ContextContent, ContextSource, OpaquePayload};
use any_agent::model::DynModelSession;
use any_agent::thread::{
    ModelStepLimit, ThreadError, TurnOutcome, TurnState, inbox::ThreadMessage,
    input::InputDriverOptions,
};
use any_agent::tool::{
    ToolOutput,
    opaque::{CallContext, Registration, ToolError},
};

use support::{ScriptedModel, turn};
use tool_support::tool;

#[derive(Debug)]
struct RetiringTool(tokio::sync::mpsc::UnboundedSender<&'static str>);

impl pl_agent_tool::Tool for RetiringTool {
    type Input = any_agent::context::OpaquePayload;
    type Context = any_agent::tool::opaque::CallContext;
    type Output = any_agent::tool::ToolOutput;
    type Error = any_agent::tool::opaque::ToolError;

    fn definition(&self) -> &pl_agent_tool::ToolDefinition {
        static DEFINITION: std::sync::LazyLock<pl_agent_tool::ToolDefinition> =
            std::sync::LazyLock::new(|| {
                pl_agent_tool::ToolDefinition::text(
                    "RetiringTool",
                    "Text tool for core runtime tests",
                )
                .expect("valid definition")
            });
        &DEFINITION
    }

    async fn execute(&self, input: OpaquePayload, _: CallContext) -> Result<ToolOutput, ToolError> {
        Ok(ToolOutput::from_data(
            serde_json::Value::String(input.content().to_owned()),
            vec![],
        ))
    }
    async fn close(&self) -> Result<(), ToolError> {
        let _ = self.0.send("closed");
        Ok(())
    }
}

impl Drop for RetiringTool {
    fn drop(&mut self) {
        let _ = self.0.send("dropped");
    }
}

#[tokio::test]
async fn empty_identity_preparation_keeps_resources_available_for_valid_registration() {
    let (events, mut received) = tokio::sync::mpsc::unbounded_channel();
    let tool = RetiringTool(events);
    assert!(matches!(
        Registration::prepare(
            String::new(),
            pl_agent_tool::ToolDefinition::text("retiring", "Retiring fixture").unwrap(),
            false,
        ),
        Err(any_agent::tool::opaque::RegistryError::EmptyIdentity)
    ));
    assert!(
        received.try_recv().is_err(),
        "preparation consumed resources"
    );

    let prepared = prepare_text("retiring", "retiring").unwrap();
    let (model, _) = ScriptedModel::new(&[]);
    let thread = crate::support::start("prepare-resource".into(), DynModelSession::new(model))
        .await
        .unwrap();
    thread
        .register_tools(crate::native_program::controls(vec![
            prepared.attach(any_agent::tool::opaque::RuntimeTool::new(tool)),
        ]))
        .await
        .unwrap();
    thread.close().await.unwrap();
    assert_eq!(received.recv().await, Some("closed"));
    assert_eq!(received.recv().await, Some("dropped"));
    assert_eq!(received.recv().await, None);
}

#[tokio::test]
async fn replaced_tool_resources_are_closed_and_released_before_thread_close() {
    let (model, _) = ScriptedModel::new(&[]);
    let thread = crate::support::start("retirement".into(), DynModelSession::new(model))
        .await
        .unwrap();
    for _ in 0..50 {
        let (events, mut received) = tokio::sync::mpsc::unbounded_channel();
        thread
            .register_tools(crate::native_program::controls(vec![
                prepare_text("retiring", "retiring").unwrap().attach(
                    any_agent::tool::opaque::RuntimeTool::new(RetiringTool(events)),
                ),
            ]))
            .await
            .unwrap();
        thread
            .register_tools(crate::native_program::controls(Vec::new()))
            .await
            .unwrap();
        let closed = tokio::time::timeout(std::time::Duration::from_secs(2), received.recv())
            .await
            .expect("replaced executor was retained until thread close");
        assert_eq!(closed, Some("closed"));
        assert_eq!(received.recv().await, Some("dropped"));
        assert_eq!(received.recv().await, None);
    }
    let mut rejected_events = Vec::new();
    let candidates = (0..2)
        .map(|_| {
            let (events, received) = tokio::sync::mpsc::unbounded_channel();
            rejected_events.push(received);
            prepare_text("duplicate", "duplicate").unwrap().attach(
                any_agent::tool::opaque::RuntimeTool::new(RetiringTool(events)),
            )
        })
        .collect();
    assert!(
        thread
            .register_tools(crate::native_program::controls(candidates))
            .await
            .is_err()
    );
    tokio::time::timeout(std::time::Duration::from_secs(2), async {
        for mut received in rejected_events {
            assert_eq!(received.recv().await, Some("closed"));
            assert_eq!(received.recv().await, Some("dropped"));
            assert_eq!(received.recv().await, None);
        }
    })
    .await
    .expect("duplicate batch lost rejected candidates");

    let (events, mut received) = tokio::sync::mpsc::unbounded_channel();
    let authorization = any_agent::tool::opaque::ToolAuthorization::unique();
    authorization.revoke();
    let rejected_tool = prepare_text("rejected", "rejected")
        .unwrap()
        .attach(any_agent::tool::opaque::RuntimeTool::new(RetiringTool(
            events,
        )))
        .with_authorization(authorization);
    let mut rejected =
        Box::pin(thread.register_tools(crate::native_program::controls(vec![rejected_tool])));
    assert!(futures::poll!(&mut rejected).is_pending());
    drop(rejected);
    tokio::time::timeout(std::time::Duration::from_secs(2), async {
        assert_eq!(received.recv().await, Some("closed"));
        assert_eq!(received.recv().await, Some("dropped"));
    })
    .await
    .expect("cancelled transfer lost rejected candidates");
    thread.close().await.unwrap();
}

#[derive(Debug)]
struct FenceTool(Arc<Mutex<Vec<u64>>>);

#[tokio::test]
async fn revoked_late_registration_is_rejected_and_closed_by_original_owner() {
    use any_agent::tool::opaque::ToolAuthorization;
    let (model, _) = ScriptedModel::new(&[]);
    let thread = crate::support::start("late-revoked".into(), DynModelSession::new(model))
        .await
        .unwrap();
    let authorization = ToolAuthorization::unique();
    let (events, mut received) = tokio::sync::mpsc::unbounded_channel();
    let candidate = prepare_text("late", "late")
        .unwrap()
        .attach(any_agent::tool::opaque::RuntimeTool::new(RetiringTool(
            events,
        )))
        .with_authorization(authorization.clone());
    authorization.revoke();
    assert!(matches!(
        thread
            .register_tools(crate::native_program::controls(vec![candidate]))
            .await,
        Err(ThreadError::ToolPermissionRevoked)
    ));
    tokio::time::timeout(std::time::Duration::from_secs(2), async {
        assert_eq!(received.recv().await, Some("closed"));
        assert_eq!(received.recv().await, Some("dropped"));
    })
    .await
    .expect("revoked candidate lost its cleanup owner");
    thread.close().await.unwrap();
}

#[derive(Debug)]
struct FailingClose {
    first: AtomicBool,
    panic_on_first: bool,
    events: tokio::sync::mpsc::UnboundedSender<&'static str>,
}
impl pl_agent_tool::Tool for FailingClose {
    type Input = any_agent::context::OpaquePayload;
    type Context = any_agent::tool::opaque::CallContext;
    type Output = any_agent::tool::ToolOutput;
    type Error = any_agent::tool::opaque::ToolError;

    fn definition(&self) -> &pl_agent_tool::ToolDefinition {
        static DEFINITION: std::sync::LazyLock<pl_agent_tool::ToolDefinition> =
            std::sync::LazyLock::new(|| {
                pl_agent_tool::ToolDefinition::text(
                    "FailingClose",
                    "Text tool for core runtime tests",
                )
                .expect("valid definition")
            });
        &DEFINITION
    }

    async fn execute(&self, input: OpaquePayload, _: CallContext) -> Result<ToolOutput, ToolError> {
        Ok(ToolOutput::from_data(
            serde_json::Value::String(input.content().to_owned()),
            vec![],
        ))
    }
    fn close(&self) -> impl Future<Output = Result<(), ToolError>> + Send {
        let failed = self.first.swap(false, Ordering::SeqCst);
        if failed && self.panic_on_first {
            panic!("synthetic close construction failure");
        }
        let result = if failed {
            Err(ToolError::new(std::io::Error::other(
                "synthetic close failure",
            )))
        } else {
            let _ = self.events.send("closed");
            Ok(())
        };
        std::future::ready(result)
    }
}
impl Drop for FailingClose {
    fn drop(&mut self) {
        let _ = self.events.send("dropped");
    }
}

#[tokio::test]
async fn tool_cleanup_retains_original_failure_and_retries_only_unfinished_instances() {
    for panic_on_first in [false, true] {
        let (model, _) = ScriptedModel::new(&[]);
        let thread = crate::support::start("cleanup-failure".into(), DynModelSession::new(model))
            .await
            .unwrap();
        let (events, mut received) = tokio::sync::mpsc::unbounded_channel();
        thread
            .register_tools(crate::native_program::controls(vec![
                prepare_text("failed", "failed").unwrap().attach(
                    any_agent::tool::opaque::RuntimeTool::new(FailingClose {
                        first: AtomicBool::new(true),
                        panic_on_first,
                        events: events.clone(),
                    }),
                ),
                prepare_text("successful", "successful").unwrap().attach(
                    any_agent::tool::opaque::RuntimeTool::new(RetiringTool(events)),
                ),
            ]))
            .await
            .unwrap();
        assert!(thread.close().await.is_err());
        let snapshot = thread.snapshot();
        assert_eq!(snapshot.tool_cleanup.pending, 1);
        assert_eq!(snapshot.tool_cleanup.failures.len(), 1);
        assert_eq!(snapshot.tool_cleanup.failures[0].tool_id, "failed");
        let error = snapshot.tool_cleanup.failures[0].error.to_string();
        assert!(
            error.contains("synthetic close"),
            "original failure was lost: {error}"
        );
        assert_eq!(received.recv().await, Some("closed"));
        assert_eq!(received.recv().await, Some("dropped"));
        thread.close().await.unwrap();
        assert_eq!(received.recv().await, Some("closed"));
        assert_eq!(received.recv().await, Some("dropped"));
        assert_eq!(received.recv().await, None);
        assert_eq!(thread.snapshot().tool_cleanup.pending, 0);
    }
}

#[derive(Debug)]
struct InFlightTool {
    events: tokio::sync::mpsc::UnboundedSender<&'static str>,
    release: Arc<tokio::sync::Notify>,
}
impl pl_agent_tool::Tool for InFlightTool {
    type Input = any_agent::context::OpaquePayload;
    type Context = any_agent::tool::opaque::CallContext;
    type Output = any_agent::tool::ToolOutput;
    type Error = any_agent::tool::opaque::ToolError;

    fn definition(&self) -> &pl_agent_tool::ToolDefinition {
        static DEFINITION: std::sync::LazyLock<pl_agent_tool::ToolDefinition> =
            std::sync::LazyLock::new(|| {
                pl_agent_tool::ToolDefinition::text(
                    "InFlightTool",
                    "Text tool for core runtime tests",
                )
                .expect("valid definition")
            });
        &DEFINITION
    }

    async fn execute(&self, input: OpaquePayload, _: CallContext) -> Result<ToolOutput, ToolError> {
        self.events.send("executing").unwrap();
        self.release.notified().await;
        Ok(ToolOutput::from_data(
            serde_json::Value::String(input.content().to_owned()),
            vec![],
        ))
    }
    async fn close(&self) -> Result<(), ToolError> {
        let _ = self.events.send("closed");
        Ok(())
    }
}
impl Drop for InFlightTool {
    fn drop(&mut self) {
        let _ = self.events.send("dropped");
    }
}

#[tokio::test(start_paused = true)]
async fn direct_tool_segment_starts_together_before_waiting_for_results() {
    let (model, _) = ScriptedModel::new(&["first", "second"]);
    let thread = crate::support::start("concurrent-segment".into(), DynModelSession::new(model))
        .await
        .unwrap();
    let (events, mut received) = tokio::sync::mpsc::unbounded_channel();
    let release = Arc::new(tokio::sync::Notify::new());
    thread
        .register_tools(crate::native_program::controls(
            ["first", "second"]
                .into_iter()
                .map(|id| {
                    prepare_text(id, id)
                        .unwrap()
                        .attach(any_agent::tool::opaque::RuntimeTool::new(InFlightTool {
                            events: events.clone(),
                            release: release.clone(),
                        }))
                })
                .collect(),
        ))
        .await
        .unwrap();
    let started_at = tokio::time::Instant::now();
    let running = {
        let thread = thread.clone();
        tokio::spawn(async move { thread.run_turn(turn("concurrent")).await })
    };
    assert_eq!(received.recv().await, Some("executing"));
    assert_eq!(received.recv().await, Some("executing"));
    let spread = started_at.elapsed();
    release.notify_waiters();
    let result = running.await.unwrap();
    thread.close().await.unwrap();
    assert!(result.is_ok(), "{result:?}");
    assert!(
        spread == std::time::Duration::ZERO,
        "second task only started after {spread:?}"
    );
}

#[tokio::test]
async fn the_first_program_completion_wakes_the_model_with_its_sibling_still_running() {
    let (model, requests) = ScriptedModel::new(&["held", "quick"]);
    let thread = crate::support::start("program-wakeup".into(), DynModelSession::new(model))
        .await
        .unwrap();
    let (events, mut received) = tokio::sync::mpsc::unbounded_channel();
    let release = Arc::new(tokio::sync::Notify::new());
    thread
        .register_tools(crate::native_program::controls(vec![
            prepare_text("held", "Held fixture").unwrap().attach(
                any_agent::tool::opaque::RuntimeTool::new(InFlightTool {
                    events,
                    release: release.clone(),
                }),
            ),
            tool("quick", &Default::default()),
        ]))
        .await
        .unwrap();
    let mut updates = thread.subscribe();
    let running = tokio::spawn({
        let thread = thread.clone();
        async move { thread.run_turn(turn("wakeup")).await }
    });
    let deadline = std::time::Duration::from_secs(5);
    assert_eq!(
        tokio::time::timeout(deadline, received.recv())
            .await
            .unwrap(),
        Some("executing")
    );
    tokio::time::timeout(deadline, async {
        loop {
            let snapshot = updates.next().await.unwrap();
            let seen = requests.lock().unwrap();
            if seen.len() >= 2 {
                assert_eq!(seen.len(), 2);
                assert!(seen[1].records.iter().any(|record| matches!(&record.source, ContextSource::AgentMessage {source_id, ..} if source_id == "task:wakeup-quick")));
                assert_eq!(snapshot.tasks["task:wakeup-held"].status, any_agent::thread::task::TaskStatus::Running);
                break;
            }
        }
    }).await.unwrap();
    release.notify_one();
    assert_eq!(
        tokio::time::timeout(deadline, running)
            .await
            .unwrap()
            .unwrap()
            .unwrap()
            .model_steps,
        3
    );
    thread.close().await.unwrap();
}

#[tokio::test]
async fn a_replaced_executor_lives_until_its_in_flight_result_is_committed() {
    replaced_executor_result_is_committed(false).await;
}

#[tokio::test]
async fn an_accepted_result_survives_authority_revocation() {
    replaced_executor_result_is_committed(true).await;
}

async fn replaced_executor_result_is_committed(revoke: bool) {
    let authority = any_agent::tool::opaque::ToolAuthorization::unique();
    let (model, _) = ScriptedModel::program("leased");
    let thread = crate::support::start("frozen-tool".into(), DynModelSession::new(model))
        .await
        .unwrap();
    let (events, mut received) = tokio::sync::mpsc::unbounded_channel();
    let release = Arc::new(tokio::sync::Notify::new());
    thread
        .register_tools(crate::native_program::controls(vec![
            crate::native_program::program(InFlightTool {
                events,
                release: release.clone(),
            })
            .with_authorization(authority.clone()),
        ]))
        .await
        .unwrap();
    let running = {
        let thread = thread.clone();
        tokio::spawn(async move { thread.run_turn(turn("lease")).await })
    };
    assert_eq!(received.recv().await, Some("executing"));
    if revoke {
        authority.revoke();
    }
    thread
        .register_tools(crate::native_program::controls(Vec::new()))
        .await
        .unwrap();
    assert!(
        received.try_recv().is_err(),
        "retirement closed a running executor"
    );
    release.notify_one();
    running.await.unwrap().unwrap();
    tokio::time::timeout(std::time::Duration::from_secs(2), async {
        assert_eq!(received.recv().await, Some("closed"));
        assert_eq!(received.recv().await, Some("dropped"));
    })
    .await
    .unwrap();
    thread.close().await.unwrap();
}

impl pl_agent_tool::Tool for FenceTool {
    type Input = any_agent::context::OpaquePayload;
    type Context = any_agent::tool::opaque::CallContext;
    type Output = any_agent::tool::ToolOutput;
    type Error = any_agent::tool::opaque::ToolError;

    fn definition(&self) -> &pl_agent_tool::ToolDefinition {
        static DEFINITION: std::sync::LazyLock<pl_agent_tool::ToolDefinition> =
            std::sync::LazyLock::new(|| {
                pl_agent_tool::ToolDefinition::text("FenceTool", "Text tool for core runtime tests")
                    .expect("valid definition")
            });
        &DEFINITION
    }

    async fn execute(
        &self,
        input: OpaquePayload,
        context: CallContext,
    ) -> Result<ToolOutput, ToolError> {
        self.0.lock().unwrap().push(context.history_fence);
        Ok(ToolOutput::from_data(
            serde_json::Value::String(input.content().to_owned()),
            vec![],
        ))
    }
}

#[tokio::test]
async fn program_records_start_after_the_model_history_fence() {
    let (model, _) = ScriptedModel::program("fenced");
    let thread = crate::support::start("fence".into(), DynModelSession::new(model))
        .await
        .unwrap();
    let fences = Arc::new(Mutex::new(Vec::new()));
    thread
        .register_tools(crate::native_program::controls(vec![
            crate::native_program::program(FenceTool(fences.clone())),
        ]))
        .await
        .unwrap();
    thread.run_turn(turn("fenced-turn")).await.unwrap();

    let started = thread
        .effects()
        .await
        .unwrap()
        .into_iter()
        .find(|effect| {
            effect
                .tasks
                .iter()
                .any(|task| task.call_id == "fenced-turn-fenced" && task.started_sequence.is_some())
        })
        .map(|effect| effect.sequence)
        .unwrap();
    assert_eq!(*fences.lock().unwrap(), vec![started - 1]);
    thread.close().await.unwrap();
}

#[tokio::test]
async fn a_turn_commits_user_model_and_tool_facts_in_call_order() {
    let (model, requests) = ScriptedModel::new(&["first", "second"]);
    let thread = crate::support::start("conversation".into(), DynModelSession::new(model))
        .await
        .unwrap();
    let log = Arc::new(Mutex::new(Vec::new()));
    thread
        .register_tools(crate::native_program::controls(vec![
            tool("first", &log),
            tool("second", &log),
        ]))
        .await
        .unwrap();

    let completion = thread.run_turn(turn("question")).await.unwrap();
    assert_eq!(completion.outcome, TurnOutcome::Completed);
    assert_eq!(completion.model_steps, 2);
    assert_eq!(log.lock().unwrap().len(), 2);
    {
        let seen = requests.lock().unwrap();
        assert_eq!(seen.len(), 2);
        let results: Vec<_> = seen[1]
            .records
            .iter()
            .filter_map(|record| match &record.source {
                ContextSource::ToolResult { call_id, .. } => Some(call_id.as_str()),
                _ => None,
            })
            .collect();
        assert_eq!(results, ["question-first", "question-second"]);
        let calls: Vec<_> = seen[1]
            .records
            .iter()
            .flat_map(|record| record.tool_calls.iter())
            .map(|call| serde_json::from_str::<serde_json::Value>(call.arguments.content()).unwrap()["arguments"].as_str().unwrap().to_owned())
            .collect();
        assert_eq!(calls, ["  raw first\n", "  raw second\n"]);
    }

    let deliveries: Vec<_> = thread
        .effects()
        .await
        .unwrap()
        .into_iter()
        .flat_map(|effect| effect.deliveries.to_vec())
        .filter(|delivery| {
            matches!(
                delivery.target,
                any_agent::thread::ToolDeliveryTarget::Inbox { .. }
            )
        })
        .collect();
    assert_eq!(deliveries.len(), 2);
    assert_eq!(
        deliveries[0]
            .output
            .data()
            .and_then(serde_json::Value::as_str),
        Some("  raw first\n")
    );
    assert_eq!(
        deliveries[1]
            .output
            .data()
            .and_then(serde_json::Value::as_str),
        Some("  raw second\n")
    );
    assert!(thread.snapshot().context.records.iter().any(|record| {
        record.source == ContextSource::Assistant
            && record.content.contains(&ContextContent::Text {
                text: Arc::from("Answer completed"),
            })
    }));
    assert!(thread.effects().await.unwrap().iter().any(|effect| {
        effect.turn.as_ref().is_some_and(|turn| {
            turn.turn_id == "question" && turn.state == TurnState::Finished(TurnOutcome::Completed)
        })
    }));
    thread.close().await.unwrap();
}

#[tokio::test]
async fn a_durable_message_receipt_wakes_only_its_unconsumed_message() {
    let (model, requests) = ScriptedModel::new(&[]);
    let thread = crate::support::start("parent".into(), DynModelSession::new(model))
        .await
        .unwrap();
    let message = ThreadMessage {
        kind: any_agent::context::AgentMessageKind::Report,
        id: "child-report".into(),
        source_id: "child".into(),
        payload: OpaquePayload::text("finished"),
        context: vec![support::text("finished")],
    };
    let sequence = thread.send_message(message).await.unwrap();
    let options = InputDriverOptions {
        max_model_steps: ModelStepLimit::Limited(2.try_into().unwrap()),
    };
    assert!(matches!(
        thread
            .wake_accepted_message("other", sequence, options)
            .await,
        Err(ThreadError::InvalidIdentity)
    ));
    assert_eq!(thread.snapshot().inbox.len(), 1);
    assert!(
        thread
            .wake_accepted_message("child-report", sequence, options)
            .await
            .unwrap()
    );
    tokio::time::timeout(std::time::Duration::from_secs(5), async {
        while thread.snapshot().consumed_messages < sequence {
            tokio::task::yield_now().await;
        }
    })
    .await
    .unwrap();
    assert!(
        !thread
            .wake_accepted_message("child-report", sequence, options)
            .await
            .unwrap()
    );
    assert_eq!(thread.snapshot().inbox_sequence, sequence);
    {
        let requests = requests.lock().unwrap();
        assert_eq!(requests.len(), 1);
        assert!(requests[0].records.iter().any(|record| {
            record.source
                == ContextSource::AgentMessage {
                    source_id: "child".into(),
                    purpose: any_agent::context::AgentMessageKind::Report,
                }
        }));
    }
    thread.close().await.unwrap();
}

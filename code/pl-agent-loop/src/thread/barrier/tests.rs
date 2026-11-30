use super::*;
use crate::{
    model::{
        DynModelSession, ModelError, ModelRequest, ModelSession, ModelStepOutput, ModelToolCall,
        PreparedModelCall,
    },
    thread::{
        ModelStepLimit, ThreadHandle, TurnInput,
        inbox::ThreadMessage,
        input::{InputPurpose, ThreadInput},
        task::TaskStatus,
    },
    tool::{
        PlanSkipReason,
        opaque::{CallContext, Registration},
    },
};
use pl_agent_tool::{ToolDefinition, ToolHandle};
use serde_json::{Value, json};
use std::{io::Write, path::PathBuf, sync::Arc};
use tokio_util::sync::CancellationToken;

struct OnePlan(Vec<ModelToolCall>);

const GATE_TOOL: &str = "dependency_gate";

#[derive(Debug)]
struct Gate;

impl pl_agent_tool::Tool for Gate {
    type Input = OpaquePayload;
    type Context = CallContext;
    type Output = ToolOutput;
    type Error = ToolError;

    fn definition(&self) -> &ToolDefinition {
        static DEFINITION: std::sync::LazyLock<ToolDefinition> = std::sync::LazyLock::new(|| {
            ToolDefinition::json(GATE_TOOL, "Observe a dependency", json!({"type":"object"}))
                .unwrap()
        });
        &DEFINITION
    }

    async fn execute(&self, _: OpaquePayload, _: CallContext) -> Result<ToolOutput, ToolError> {
        panic!("the Thread must execute the barrier through its codec")
    }
}

#[derive(Deserialize)]
#[serde(tag = "observe", rename_all = "snake_case")]
enum GateInput {
    Timer {
        millis: u64,
    },
    Predecessors {
        indices: Vec<usize>,
    },
    Message {
        cursor: Option<u64>,
        sender: Option<String>,
    },
}

#[derive(Debug, PartialEq, Eq, thiserror::Error)]
#[error("gate could not format {0:?}")]
struct GateFormatError(BarrierSignal);

#[derive(Debug, Default)]
struct GateCodec {
    format_error: Option<BarrierSignal>,
}

impl PlanBarrierCodec for GateCodec {
    fn decode_barrier(
        &self,
        arguments: &OpaquePayload,
        ctx: &BarrierResolveContext<'_>,
    ) -> Result<BarrierPlan, ToolError> {
        let input: GateInput = serde_json::from_str(arguments.content()).map_err(ToolError::new)?;
        let (condition, duration_ms) = match input {
            GateInput::Timer { millis } => (BarrierCondition::Delay, millis),
            GateInput::Message { cursor, sender } => (
                BarrierCondition::Inbox {
                    after_cursor: cursor.unwrap_or_else(|| ctx.inbox_cursor()),
                    source_id: sender,
                },
                60_000,
            ),
            GateInput::Predecessors { indices } => {
                let ids = indices
                    .into_iter()
                    .map(|index| {
                        ctx.preceding_task(index).ok_or_else(|| {
                            ToolError::new(std::io::Error::other("unknown predecessor"))
                        })
                    })
                    .collect::<Result<Vec<_>, _>>()?;
                (
                    BarrierCondition::Tasks {
                        ids,
                        mode: TaskWaitMode::All,
                    },
                    60_000,
                )
            }
        };
        Ok(BarrierPlan {
            condition,
            duration_ms,
        })
    }

    fn format_outcome(&self, outcome: BarrierOutcome) -> Result<ToolOutput, ToolError> {
        let (status, skip, cursor) = match outcome {
            BarrierOutcome::Tasks(ref tasks) if tasks.user_inputs_ready => (
                "interrupted_by_input",
                Some(PlanSkipReason::InterruptedByInput),
                None,
            ),
            BarrierOutcome::Tasks(ref tasks) if tasks.timed_out => {
                ("timed_out", Some(PlanSkipReason::WaitTimedOut), None)
            }
            BarrierOutcome::Tasks(ref tasks)
                if tasks
                    .tasks
                    .iter()
                    .all(|task| task.status == TaskStatus::Succeeded) =>
            {
                ("all_succeeded", None, None)
            }
            BarrierOutcome::Tasks(_) => ("failed", Some(PlanSkipReason::WaitFailed), None),
            BarrierOutcome::Signal(signal) => {
                if self.format_error == Some(signal) {
                    return Err(ToolError::operation(
                        GateFormatError(signal),
                        ToolOutput::json(json!({"unformatted": true})),
                    ));
                }
                match signal {
                    BarrierSignal::Interrupted => (
                        "interrupted_by_input",
                        Some(PlanSkipReason::InterruptedByInput),
                        None,
                    ),
                    BarrierSignal::DelayElapsed => ("delay_elapsed", None, None),
                    BarrierSignal::Event(cursor) => ("event_received", None, Some(cursor)),
                    BarrierSignal::EventSourceGap => {
                        ("event_source_gap", Some(PlanSkipReason::WaitFailed), None)
                    }
                    BarrierSignal::TimedOut => {
                        ("timed_out", Some(PlanSkipReason::WaitTimedOut), None)
                    }
                }
            }
        };
        let mut data = json!({"gate": status});
        if let Some(cursor) = cursor {
            data["matched"] = json!(cursor);
        }
        if let BarrierOutcome::Tasks(tasks) = outcome {
            data["observed"] = json!(
                tasks
                    .tasks
                    .iter()
                    .map(|task| task.id.as_str())
                    .collect::<Vec<_>>()
            );
        }
        let output = ToolOutput::json(data);
        Ok(match skip {
            Some(reason) => output.skipping_remaining(reason),
            None => output,
        })
    }
}

fn gate_registration(codec: GateCodec) -> Registration {
    Registration::prepare(
        GATE_TOOL.into(),
        pl_agent_tool::Tool::definition(&Gate).clone(),
        false,
    )
    .unwrap()
    .attach(ToolHandle::new(Gate))
    .with_plan_barrier(Arc::new(codec))
}

#[derive(Debug)]
struct AppendMarker {
    path: PathBuf,
    definition: ToolDefinition,
}

#[derive(Debug)]
struct DeferredResult {
    definition: ToolDefinition,
    release: Arc<tokio::sync::Notify>,
}

fn deferred_result(tool_id: &str, release: Arc<tokio::sync::Notify>) -> Registration {
    let definition =
        ToolDefinition::json(tool_id, "Deferred result", json!({"type":"object"})).unwrap();
    Registration::prepare(tool_id.into(), definition.clone(), false)
        .unwrap()
        .attach(ToolHandle::new(DeferredResult {
            definition,
            release,
        }))
        .with_background_request(|_| true)
}

struct RecordNextRequest(Arc<std::sync::Mutex<Vec<crate::context::ContextSnapshot>>>);

impl ModelSession for RecordNextRequest {
    async fn prepare(&mut self, request: ModelRequest) -> Result<PreparedModelCall, ModelError> {
        self.0.lock().unwrap().push(request.context.clone());
        OnePlan(Vec::new()).prepare(request).await
    }

    async fn close(&mut self) -> Result<(), ModelError> {
        Ok(())
    }
}

impl pl_agent_tool::Tool for DeferredResult {
    type Input = OpaquePayload;
    type Context = CallContext;
    type Output = ToolOutput;
    type Error = ToolError;

    fn definition(&self) -> &ToolDefinition {
        &self.definition
    }

    async fn execute(
        &self,
        _: OpaquePayload,
        context: CallContext,
    ) -> Result<ToolOutput, ToolError> {
        tokio::select! {
            biased;
            () = context.cancellation.cancelled() => Err(ToolError::new(super::super::ThreadError::Cancelled)),
            () = self.release.notified() => Ok(ToolOutput::json(json!({"status":"released"}))),
        }
    }
}

impl pl_agent_tool::Tool for AppendMarker {
    type Input = OpaquePayload;
    type Context = CallContext;
    type Output = ToolOutput;
    type Error = ToolError;

    fn definition(&self) -> &ToolDefinition {
        &self.definition
    }

    async fn execute(&self, _: OpaquePayload, _: CallContext) -> Result<ToolOutput, ToolError> {
        std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(&self.path)
            .and_then(|mut file| file.write_all(b"started\n"))
            .map_err(ToolError::new)?;
        Ok(ToolOutput::json(json!({"status":"written"})))
    }
}

fn append_marker(path: PathBuf) -> Registration {
    let definition =
        ToolDefinition::json("append_marker", "Append a marker", json!({"type":"object"})).unwrap();
    Registration::prepare("append_marker".into(), definition.clone(), false)
        .unwrap()
        .attach(ToolHandle::new(AppendMarker { path, definition }))
        .foreground_coexisting()
}

impl ModelSession for OnePlan {
    async fn prepare(&mut self, request: ModelRequest) -> Result<PreparedModelCall, ModelError> {
        let calls = std::mem::take(&mut self.0);
        Ok(PreparedModelCall::new(async move {
            Ok(ModelStepOutput {
                attempt_id: request.attempt_id,
                base_context_revision: request.context.revision,
                tool_calls: calls,
                content: vec![],
                turn_action: Default::default(),
                private_context: None,
                usage: Default::default(),
            })
        }))
    }

    async fn close(&mut self) -> Result<(), ModelError> {
        Ok(())
    }
}

fn call(id: &str, tool: &str, input: Value) -> ModelToolCall {
    ModelToolCall {
        call_id: id.into(),
        tool_id: tool.into(),
        arguments: OpaquePayload::new("application/json", 1, input.to_string()).unwrap(),
        presentation_contract: None,
        rejection: None,
    }
}

async fn a_wait(input: Value, with_dependent: bool) -> ThreadHandle {
    let mut calls = vec![call("wait", GATE_TOOL, input)];
    if with_dependent {
        calls.push(call(
            "dependent",
            GATE_TOOL,
            json!({"observe":"timer","millis":1}),
        ));
    }
    start_plan(calls, vec![]).await
}

async fn start_plan(calls: Vec<ModelToolCall>, mut tools: Vec<Registration>) -> ThreadHandle {
    tools.push(gate_registration(GateCodec::default()));
    start_thread(calls, tools).await
}

async fn start_thread(calls: Vec<ModelToolCall>, tools: Vec<Registration>) -> ThreadHandle {
    let thread =
        ThreadHandle::start("plan-wait".into(), DynModelSession::new(OnePlan(calls))).unwrap();
    thread.register_tools(tools).await.unwrap();
    thread
}

fn run_wait(
    thread: &ThreadHandle,
) -> tokio::task::JoinHandle<Result<crate::thread::TurnCompletion, super::super::ThreadError>> {
    let thread = thread.clone();
    tokio::spawn(async move {
        thread
            .run_turn(TurnInput {
                turn_id: "turn".into(),
                attempt_prefix: "turn".into(),
                content: vec![],
                max_model_steps: ModelStepLimit::Limited(1.try_into().unwrap()),
                cancellation: CancellationToken::new(),
            })
            .await
    })
}

async fn wait_started(thread: &ThreadHandle) {
    let mut snapshots = thread.subscribe();
    tokio::time::timeout(Duration::from_secs(2), async {
        while !snapshots
            .next()
            .await
            .unwrap()
            .tasks
            .values()
            .any(|task| task.call_id == "wait")
        {}
    })
    .await
    .unwrap();
}

async fn result_of(thread: &ThreadHandle, id: &str) -> Value {
    thread
        .effects()
        .await
        .unwrap()
        .into_iter()
        .flat_map(|effect| effect.deliveries.to_vec())
        .find(|delivery| delivery.call_id == id)
        .unwrap()
        .output
        .data()
        .unwrap()
        .clone()
}

async fn send(thread: &ThreadHandle, id: &str, source_id: &str) -> u64 {
    thread
        .send_message(ThreadMessage {
            id: id.into(),
            source_id: source_id.into(),
            kind: crate::context::AgentMessageKind::Unclassified,
            payload: OpaquePayload::text(id),
            context: vec![],
        })
        .await
        .unwrap()
}

#[tokio::test(start_paused = true)]
async fn delay_releases_the_plan_only_when_its_timer_elapses() {
    let thread = a_wait(json!({"observe":"timer","millis":5000}), true).await;
    let run = run_wait(&thread);
    wait_started(&thread).await;
    let current = thread
        .capture_current(CancellationToken::new())
        .await
        .unwrap();
    let encoded = serde_json::to_value(&current).unwrap();
    assert_eq!(encoded["state"]["planWait"]["callId"], "wait");
    assert_eq!(encoded["state"]["planWait"]["condition"]["kind"], "delay");
    let until_ms = encoded["state"]["planWait"]["untilMs"].as_i64().unwrap();
    assert!(until_ms > current.saved_at);
    let decoded: super::super::current::ThreadCurrent = serde_json::from_value(encoded).unwrap();
    let restored = ThreadHandle::restore_current(decoded, None).unwrap();
    assert_ne!(restored.runtime_epoch(), thread.runtime_epoch());
    let resumed = restored
        .capture_current(CancellationToken::new())
        .await
        .unwrap();
    let bound = resumed.state.plan_wait.as_ref().unwrap();
    assert_eq!(bound.until_ms, until_ms);
    assert_eq!(
        bound.deadline(until_ms + 1).unwrap(),
        tokio::time::Instant::now()
    );
    restored.close().await.unwrap();
    thread
        .register_tools(vec![gate_registration(GateCodec {
            format_error: Some(BarrierSignal::DelayElapsed),
        })])
        .await
        .unwrap();
    tokio::time::advance(Duration::from_secs(4)).await;
    assert!(!run.is_finished());
    assert!(
        !thread
            .snapshot()
            .tasks
            .values()
            .any(|task| task.call_id == "dependent")
    );
    run.await.unwrap().unwrap();
    assert_eq!(result_of(&thread, "wait").await["gate"], "delay_elapsed");
    assert_eq!(
        result_of(&thread, "dependent").await["gate"],
        "delay_elapsed"
    );
    let current = thread
        .capture_current(CancellationToken::new())
        .await
        .unwrap();
    assert!(current.state.plan_wait.is_none());
    thread.close().await.unwrap();
}

#[tokio::test(start_paused = true)]
async fn formatter_failure_commits_the_original_error_and_clears_the_barrier() {
    use crate::{thread::ToolOutcome, tool::opaque::ToolFailureKind};

    for signal in [BarrierSignal::Interrupted, BarrierSignal::DelayElapsed] {
        let directory = tempfile::tempdir().unwrap();
        let marker = directory.path().join("unexpected-tail");
        let thread = start_thread(
            vec![
                call("wait", GATE_TOOL, json!({"observe":"timer","millis":10})),
                call("dependent", "append_marker", json!({})),
            ],
            vec![
                gate_registration(GateCodec {
                    format_error: Some(signal),
                }),
                append_marker(marker.clone()),
            ],
        )
        .await;
        run_wait(&thread).await.unwrap().unwrap();
        let deliveries = thread
            .effects()
            .await
            .unwrap()
            .into_iter()
            .flat_map(|effect| effect.deliveries.to_vec())
            .collect::<Vec<_>>();
        let delivery = deliveries
            .iter()
            .find(|delivery| delivery.call_id == "wait")
            .unwrap();
        let ToolOutcome::Failed(error) = &delivery.outcome else {
            panic!("expected formatter failure, got {:?}", delivery.outcome);
        };
        assert_eq!(error.kind(), ToolFailureKind::Operation);
        assert_eq!(
            error.source.downcast_ref::<GateFormatError>(),
            Some(&GateFormatError(signal))
        );
        assert_eq!(delivery.output.data(), Some(&json!({"unformatted":true})));
        assert_eq!(
            result_of(&thread, "dependent").await,
            json!({"status":"skipped","reason":"wait_failed"})
        );
        assert!(!marker.exists());
        let current = thread
            .capture_current(CancellationToken::new())
            .await
            .unwrap();
        assert!(current.state.plan_wait.is_none());
        assert!(current.state.plan_tail.is_none());
        current.state.context.validate_complete().unwrap();
        thread.close().await.unwrap();
    }
}

#[tokio::test(start_paused = true)]
async fn saved_tail_intent_gates_the_first_dependent_call() {
    use super::super::{
        ThreadError,
        cold::{ColdStoreError, DurableToolTask},
        current::{CurrentSaveGate, ThreadCurrent},
    };

    for permit in [true, false] {
        let directory = tempfile::tempdir().unwrap();
        let marker = directory.path().join("effect");
        let thread = start_plan(
            vec![
                call("wait", GATE_TOOL, json!({"observe":"timer","millis":60000})),
                call("dependent", "append_marker", json!({})),
            ],
            vec![append_marker(marker.clone())],
        )
        .await;
        let (requested, mut requests) = tokio::sync::mpsc::channel(1);
        thread
            .attach_current_save_gate(CurrentSaveGate::new(move |epoch, revision| {
                let requested = requested.clone();
                Box::pin(async move {
                    let (send, receive) = tokio::sync::oneshot::channel();
                    requested.send((epoch, revision, send)).await.unwrap();
                    receive.await.unwrap()
                })
            }))
            .await
            .unwrap();
        let run = run_wait(&thread);
        wait_started(&thread).await;
        let waiting = thread
            .capture_current(CancellationToken::new())
            .await
            .unwrap();
        let (epoch, revision, confirm) = requests.recv().await.unwrap();
        assert_eq!(epoch, thread.runtime_epoch());
        let captured = thread
            .capture_current(CancellationToken::new())
            .await
            .unwrap();
        assert!(captured.snapshot_revision >= revision);
        assert!(captured.state.plan_wait.is_none());
        let tail = captured.state.plan_tail.as_ref().unwrap();
        assert_eq!(tail.wait_call_id, "wait");
        assert_eq!(tail.call_ids, ["dependent"]);
        assert!(!run.is_finished());
        assert!(!marker.exists());
        assert!(
            captured
                .state
                .tasks
                .values()
                .all(|task| task.call_id != "dependent")
        );

        if permit {
            let redirected =
                ThreadHandle::restore_current(waiting, Some(DynModelSession::new(OnePlan(vec![]))))
                    .unwrap();
            redirected
                .register_tools(vec![append_marker(marker.clone())])
                .await
                .unwrap();
            redirected
                .submit_input(
                    ThreadInput {
                        id: "after-restart".into(),
                        purpose: InputPurpose::Message,
                        payload: OpaquePayload::text("skip old plan"),
                        context: vec![],
                    },
                    None,
                )
                .await
                .unwrap();
            redirected
                .resume_current(
                    "redirected".into(),
                    ModelStepLimit::Limited(1.try_into().unwrap()),
                    CancellationToken::new(),
                )
                .await
                .unwrap();
            let state = redirected.snapshot();
            let receipts: Vec<_> = state
                .context
                .records
                .iter()
                .filter(|record| record.id.starts_with("current:redirect:"))
                .map(|record| record.id.as_str())
                .collect();
            assert_eq!(
                receipts,
                ["current:redirect:wait", "current:redirect:dependent"]
            );
            redirected.close().await.unwrap();
            assert!(!marker.exists());

            confirm.send(Ok(())).unwrap();
            run.await.unwrap().unwrap();
            assert_eq!(result_of(&thread, "dependent").await["status"], "written");
            // Losing the newer Current leaves only the dispatch intent. The old call's
            // identity is conservatively paired with the unknown-result diagnostic.
            let mut recovered: ThreadCurrent =
                serde_json::from_slice(&serde_json::to_vec(&captured).unwrap()).unwrap();
            recovered.validate("plan-wait").unwrap();
            let effects = thread.effects().await.unwrap();
            let original = effects
                .iter()
                .find_map(|effect| {
                    let delivery = effect
                        .deliveries
                        .iter()
                        .find(|delivery| delivery.call_id == "dependent")?;
                    let task = effect
                        .tasks
                        .iter()
                        .find(|task| task.call_id == "dependent")?;
                    Some(DurableToolTask {
                        task: task.clone(),
                        delivery: Some(delivery.clone()),
                    })
                })
                .unwrap();
            let mut known = recovered.clone();
            assert_eq!(known.pending_plan_tail_results().unwrap(), ["dependent"]);
            known.add_plan_tail_result(original.clone()).unwrap();
            known.add_plan_tail_result(original).unwrap();
            assert!(known.pending_plan_tail_results().unwrap().is_empty());
            known.reconcile_saved_local_state().unwrap();
            assert!(
                known
                    .state
                    .context
                    .records
                    .iter()
                    .any(|record| record.id == "current:result:dependent")
            );
            let restored = ThreadHandle::restore_current(
                recovered.clone(),
                Some(DynModelSession::new(OnePlan(vec![]))),
            )
            .unwrap();
            restored
                .register_tools(vec![append_marker(marker.clone())])
                .await
                .unwrap();
            restored
                .resume_current(
                    "recovery".into(),
                    ModelStepLimit::Limited(1.try_into().unwrap()),
                    CancellationToken::new(),
                )
                .await
                .unwrap();
            restored.close().await.unwrap();
            assert_eq!(std::fs::read_to_string(&marker).unwrap(), "started\n");
            recovered.reconcile_saved_local_state().unwrap();
            assert!(
                recovered
                    .state
                    .context
                    .records
                    .iter()
                    .any(|record| record.id == "current:unknown:dependent")
            );
        } else {
            confirm
                .send(Err(ColdStoreError {
                    source: Box::new(std::io::Error::other("intent save failed")),
                }))
                .unwrap();
            assert!(matches!(run.await.unwrap(), Err(ThreadError::Storage(_))));
            let started = thread
                .effects()
                .await
                .unwrap()
                .iter()
                .any(|effect| effect.tasks.iter().any(|task| task.call_id == "dependent"));
            assert!(!started);
            assert!(!marker.exists());
        }
        thread.close().await.unwrap();
    }
}

#[tokio::test(start_paused = true)]
async fn interrupt_preserves_wait_and_background_task_until_the_new_execution_resumes() {
    use super::super::{
        ContinuationDisposition, ResumeRequest, ThreadError, input::InputDriverOptions,
    };
    let directory = tempfile::tempdir().unwrap();
    let marker = directory.path().join("effect");
    let release = Arc::new(tokio::sync::Notify::new());
    let background = deferred_result("deferred", release.clone());
    let thread = start_plan(
        vec![
            call("background", "deferred", json!({})),
            call(
                "wait",
                GATE_TOOL,
                json!({"observe":"predecessors","indices":[0]}),
            ),
            call("dependent", "append_marker", json!({})),
        ],
        vec![background, append_marker(marker.clone())],
    )
    .await;
    let original = run_wait(&thread);
    wait_started(&thread).await;
    let execution = thread.snapshot().execution.as_ref().unwrap().id.clone();
    assert!(thread.interrupt_execution(execution.clone()).await.unwrap());
    let paused_run = tokio::time::timeout(Duration::from_secs(2), original)
        .await
        .unwrap()
        .unwrap();
    assert!(matches!(paused_run, Err(ThreadError::Cancelled)));
    let paused = thread
        .capture_current(CancellationToken::new())
        .await
        .unwrap();
    let wait = paused.state.plan_wait.as_ref().unwrap();
    assert_eq!(wait.call_id, "wait");
    assert!(
        paused
            .state
            .deliveries
            .iter()
            .all(|delivery| delivery.call_id != "wait")
    );
    assert!(!marker.exists());
    release.notify_one();
    let background = thread
        .wait_task("task:background", CancellationToken::new())
        .await
        .unwrap();
    assert_eq!(background.output.data().unwrap()["status"], "released");
    assert!(!marker.exists());

    let token = thread.snapshot().continuation.as_ref().unwrap().id.clone();
    let request = ResumeRequest {
        expected_continuation_token: token,
        operation_id: "resume-paused-plan".into(),
        request_digest: None,
    };
    let options = InputDriverOptions {
        max_model_steps: ModelStepLimit::Limited(1.try_into().unwrap()),
    };
    let accepted = thread
        .resume_execution(request.clone(), options)
        .await
        .unwrap();
    assert_ne!(accepted.execution_id, execution);
    assert_ne!(accepted.turn_id, "turn");
    let mut observed = thread.subscribe();
    let finished = tokio::time::timeout(Duration::from_secs(2), async {
        loop {
            let snapshot = observed.next().await.unwrap();
            if snapshot.execution.is_none() {
                break snapshot;
            }
        }
    })
    .await
    .unwrap();
    finished.context.validate_complete().unwrap();
    assert_eq!(
        result_of(&thread, "wait").await,
        json!({"gate":"all_succeeded", "observed":["task:background"]})
    );
    assert_eq!(std::fs::read_to_string(&marker).unwrap(), "started\n");
    let repeat = thread.resume_execution(request, options).await.unwrap();
    assert_eq!(repeat.disposition, ContinuationDisposition::Effective);
    assert_eq!(repeat.execution_id, accepted.execution_id);
    thread.close().await.unwrap();
}

#[tokio::test(start_paused = true)]
async fn cold_resume_with_one_completed_task_preserves_its_body_and_does_not_repeat_unknown_work() {
    use super::super::current::{CurrentSaveGate, ThreadCurrent};
    use crate::context::{ContextContent, ContextSource};
    let directory = tempfile::tempdir().unwrap();
    let marker = directory.path().join("unexpected-tail");
    let quick = Arc::new(tokio::sync::Notify::new());
    quick.notify_one();
    let source = start_plan(
        vec![
            call("a", "slow", json!({})),
            call("b", "quick", json!({})),
            call(
                "wait",
                GATE_TOOL,
                json!({"observe":"predecessors","indices":[0,1]}),
            ),
            call("dependent", "append_marker", json!({})),
        ],
        vec![
            deferred_result("slow", Arc::new(tokio::sync::Notify::new())),
            deferred_result("quick", quick),
            append_marker(marker.clone()),
        ],
    )
    .await;
    source
        .attach_current_save_gate(CurrentSaveGate::new(|_, _| Box::pin(async { Ok(()) })))
        .await
        .unwrap();
    let run = run_wait(&source);
    wait_started(&source).await;
    source
        .wait_task("task:b", CancellationToken::new())
        .await
        .unwrap();
    let saved = source
        .capture_current(CancellationToken::new())
        .await
        .unwrap();
    let domain_epoch = source.subscribe_events().runtime_epoch;
    assert!(
        saved
            .state
            .tasks
            .values()
            .any(|task| task.call_id == "a" && task.status == TaskStatus::Running)
    );
    assert!(
        saved
            .state
            .inbox
            .iter()
            .any(|record| record.message.source_id == "task:b")
    );
    let encoded = serde_json::to_value(&saved).unwrap();
    assert_eq!(
        encoded["state"]["planWait"]["condition"],
        json!({
            "kind":"tasks", "ids":["task:a","task:b"], "mode":"all"
        })
    );
    source.close().await.unwrap();
    assert!(run.await.unwrap().is_err());

    for (add_input, legacy) in [(false, false), (true, false), (true, true)] {
        let seen = Arc::new(std::sync::Mutex::new(Vec::new()));
        let mut checkpoint = encoded.clone();
        if legacy {
            checkpoint["state"]["planWait"]
                .as_object_mut()
                .unwrap()
                .remove("interruptedOutput")
                .unwrap();
        }
        let restored = ThreadHandle::restore_current(
            serde_json::from_value::<ThreadCurrent>(checkpoint).unwrap(),
            Some(DynModelSession::new(RecordNextRequest(seen.clone()))),
        )
        .unwrap();
        if !add_input {
            restored
                .register_tools(vec![
                    gate_registration(GateCodec::default()),
                    append_marker(marker.clone()),
                ])
                .await
                .unwrap();
        }
        restored
            .attach_current_save_gate(CurrentSaveGate::new(|_, _| Box::pin(async { Ok(()) })))
            .await
            .unwrap();
        assert_ne!(restored.runtime_epoch(), source.runtime_epoch());
        assert_ne!(restored.subscribe_events().runtime_epoch, domain_epoch);
        assert!(restored.snapshot().continuation.is_some());
        assert!(
            restored
                .snapshot()
                .inbox
                .iter()
                .any(|record| record.message.source_id == "task:b")
        );
        if add_input {
            restored
                .submit_input(
                    ThreadInput {
                        id: "only-b".into(),
                        purpose: InputPurpose::Message,
                        payload: OpaquePayload::text("only use B"),
                        context: vec![ContextContent::Text {
                            text: Arc::from("only use B"),
                        }],
                    },
                    None,
                )
                .await
                .unwrap();
        }
        restored
            .resume_current(
                "resumed".into(),
                ModelStepLimit::Limited(1.try_into().unwrap()),
                CancellationToken::new(),
            )
            .await
            .unwrap();
        let context = seen.lock().unwrap().pop().unwrap();
        let paired: Vec<_> = context
            .records
            .iter()
            .filter_map(|record| {
                let ContextSource::ToolResult { call_id, .. } = &record.source else {
                    return None;
                };
                Some(call_id.as_str())
            })
            .collect();
        assert_eq!(paired, ["a", "b", "wait", "dependent"]);
        let b: Vec<_> = context.records.iter().enumerate().filter(|(_, record)| {
            matches!(&record.source, ContextSource::AgentMessage { source_id, .. } if source_id == "task:b")
        }).collect();
        assert_eq!(b.len(), 1);
        assert!(b[0].1.content.iter().any(|content| matches!(content,
            ContextContent::Text { text } if text.contains("released"))));
        if add_input {
            let receipts = context
                .records
                .iter()
                .filter(|record| record.id.starts_with("current:redirect:"))
                .collect::<Vec<_>>();
            let skipped = json!({"status":"skipped","reason":"interrupted_by_input"});
            let expected = if legacy {
                skipped.clone()
            } else {
                json!({"gate":"interrupted_by_input"})
            };
            assert_eq!(receipts.len(), 2);
            assert_eq!(
                receipts[0].source,
                ContextSource::ToolResult {
                    call_id: "wait".into(),
                    tool_id: GATE_TOOL.into()
                }
            );
            assert_eq!(
                receipts[0].tool_data,
                pl_agent_tool::ToolData::Value(expected.clone())
            );
            assert_eq!(receipts[0].content, ToolOutput::json(expected).content());
            assert_eq!(
                receipts[1].source,
                ContextSource::ToolResult {
                    call_id: "dependent".into(),
                    tool_id: "append_marker".into()
                }
            );
            assert_eq!(
                receipts[1].tool_data,
                pl_agent_tool::ToolData::Value(skipped)
            );
            let current = restored
                .capture_current(CancellationToken::new())
                .await
                .unwrap();
            assert!(current.state.plan_wait.is_none());
            assert!(current.state.plan_tail.is_none());
            assert!(
                b[0].0
                    < context
                        .records
                        .iter()
                        .position(|record| record.source == ContextSource::User)
                        .unwrap()
            );
        }
        assert!(!marker.exists());
        restored.close().await.unwrap();
    }
}

#[tokio::test(start_paused = true)]
async fn a_paused_direct_join_reuses_the_completed_call_and_preserves_its_tail() {
    use super::super::{ResumeRequest, input::InputDriverOptions};
    let directory = tempfile::tempdir().unwrap();
    let marker = directory.path().join("effect");
    let release = Arc::new(tokio::sync::Notify::new());
    let thread = start_plan(
        vec![
            call("direct", "direct_probe", json!({})),
            call("dependent", "append_marker", json!({})),
        ],
        vec![
            deferred_result("direct_probe", release.clone()).with_background_request(|_| false),
            append_marker(marker.clone()),
        ],
    )
    .await;
    let running = run_wait(&thread);
    let mut snapshots = thread.subscribe();
    let execution = tokio::time::timeout(Duration::from_secs(2), async {
        loop {
            let view = snapshots.next().await.unwrap();
            if view.tasks.contains_key("task:direct") {
                break view.execution.as_ref().unwrap().id.clone();
            }
        }
    })
    .await
    .unwrap();
    assert!(thread.interrupt_execution(execution.clone()).await.unwrap());
    assert!(
        tokio::time::timeout(Duration::from_secs(2), running)
            .await
            .unwrap()
            .unwrap()
            .is_err()
    );
    assert!(!marker.exists());
    let token = thread.snapshot().continuation.as_ref().unwrap().id.clone();
    let resumed = thread
        .resume_execution(
            ResumeRequest {
                expected_continuation_token: token,
                operation_id: "direct-resume".into(),
                request_digest: None,
            },
            InputDriverOptions {
                max_model_steps: ModelStepLimit::Limited(1.try_into().unwrap()),
            },
        )
        .await
        .unwrap();
    assert_ne!(resumed.execution_id, execution);
    release.notify_one();
    tokio::time::timeout(Duration::from_secs(2), async {
        loop {
            if snapshots.next().await.unwrap().execution.is_none() {
                break;
            }
        }
    })
    .await
    .unwrap();
    assert_eq!(result_of(&thread, "direct").await["status"], "released");
    assert_eq!(std::fs::read_to_string(&marker).unwrap(), "started\n");
    thread.close().await.unwrap();
}

#[tokio::test(start_paused = true)]
async fn a_paused_plan_accepts_new_input_or_stops_without_dispatching_the_tail() {
    use super::super::input::InputDriverOptions;
    for stop in [true, false] {
        let thread = a_wait(json!({"observe":"timer","millis":60000}), true).await;
        let run = run_wait(&thread);
        wait_started(&thread).await;
        let id = thread.snapshot().execution.as_ref().unwrap().id.clone();
        thread.interrupt_execution(id).await.unwrap();
        assert!(
            tokio::time::timeout(Duration::from_secs(2), run)
                .await
                .unwrap()
                .unwrap()
                .is_err()
        );
        if stop {
            assert!(thread.interrupt_turn(Some("turn".into())).await.unwrap());
            let current = thread
                .capture_current(CancellationToken::new())
                .await
                .unwrap();
            assert!(current.state.plan_wait.is_none());
            current.state.context.validate_complete().unwrap();
            assert!(
                !current
                    .state
                    .tasks
                    .values()
                    .any(|task| task.call_id == "dependent")
            );
        } else {
            thread
                .submit_input(
                    ThreadInput {
                        id: "new-while-paused".into(),
                        purpose: InputPurpose::Message,
                        payload: OpaquePayload::text("change intent"),
                        context: vec![],
                    },
                    Some(InputDriverOptions {
                        max_model_steps: ModelStepLimit::Limited(1.try_into().unwrap()),
                    }),
                )
                .await
                .unwrap();
            let mut observed = thread.subscribe();
            tokio::time::timeout(Duration::from_secs(2), async {
                loop {
                    let snapshot = observed.next().await.unwrap();
                    if snapshot.execution.is_none() && snapshot.inputs.is_empty() {
                        break;
                    }
                }
            })
            .await
            .unwrap();
            assert_eq!(
                result_of(&thread, "wait").await["gate"],
                "interrupted_by_input"
            );
            assert_eq!(result_of(&thread, "dependent").await["status"], "skipped");
        }
        thread.close().await.unwrap();
    }
}

#[tokio::test(start_paused = true)]
async fn cold_resume_rechecks_saved_deadline_and_inbox_before_releasing_the_original_tail() {
    use super::super::{
        ContinuationDisposition, ResumeRequest,
        current::{CurrentSaveGate, ThreadCurrent},
        input::InputDriverOptions,
    };

    for (parameters, expected, executes_tail) in [
        (
            json!({"observe":"timer","millis":60000}),
            "delay_elapsed",
            true,
        ),
        (
            json!({"observe":"message","cursor":0}),
            "event_source_gap",
            false,
        ),
    ] {
        let directory = tempfile::tempdir().unwrap();
        let marker = directory.path().join("effect");
        let source = start_plan(
            vec![
                call("wait", GATE_TOOL, parameters),
                call("dependent", "append_marker", json!({})),
            ],
            vec![append_marker(marker.clone())],
        )
        .await;
        source
            .attach_current_save_gate(CurrentSaveGate::new(|_, _| Box::pin(async { Ok(()) })))
            .await
            .unwrap();
        let original = run_wait(&source);
        wait_started(&source).await;
        let waiting = source
            .capture_current(CancellationToken::new())
            .await
            .unwrap();
        source.close().await.unwrap();
        assert!(original.await.unwrap().is_err());
        assert!(!marker.exists());

        let mut waiting_json = serde_json::to_value(&waiting).unwrap();
        if executes_tail {
            waiting_json["state"]["planWait"]["untilMs"] = json!(waiting.saved_at - 1);
        } else {
            waiting_json["state"]["consumedMessages"] = json!(1);
            waiting_json["state"]["inboxSequence"] = json!(1);
        }
        let restored = ThreadHandle::restore_current(
            serde_json::from_value::<ThreadCurrent>(waiting_json).unwrap(),
            Some(DynModelSession::new(OnePlan(vec![]))),
        )
        .unwrap();
        restored
            .register_tools(vec![
                gate_registration(GateCodec::default()),
                append_marker(marker.clone()),
            ])
            .await
            .unwrap();
        restored
            .attach_current_save_gate(CurrentSaveGate::new(|_, _| Box::pin(async { Ok(()) })))
            .await
            .unwrap();
        assert_ne!(restored.runtime_epoch(), source.runtime_epoch());
        let token = restored
            .snapshot()
            .continuation
            .as_ref()
            .unwrap()
            .id
            .clone();
        let resume = ResumeRequest {
            expected_continuation_token: token,
            operation_id: "resume-after-restart".into(),
            request_digest: None,
        };
        let options = InputDriverOptions {
            max_model_steps: ModelStepLimit::Limited(1.try_into().unwrap()),
        };
        let accepted = restored
            .resume_execution(resume.clone(), options)
            .await
            .unwrap();
        assert_ne!(accepted.turn_id, "turn");
        let mut snapshots = restored.subscribe();
        let terminal = tokio::time::timeout(Duration::from_secs(2), async {
            loop {
                let snapshot = snapshots.next().await.unwrap();
                if snapshot.execution.is_none() {
                    break snapshot;
                }
            }
        })
        .await
        .unwrap_or_else(|error| {
            let state = restored.snapshot();
            panic!(
                "{error}: {:?} {:?} {:?}",
                state.execution, state.input_execution, state.tasks
            );
        });
        assert_eq!(result_of(&restored, "wait").await["gate"], expected);
        let repeated = restored.resume_execution(resume, options).await.unwrap();
        assert_eq!(repeated.execution_id, accepted.execution_id);
        assert_eq!(repeated.disposition, ContinuationDisposition::Effective);
        terminal.context.validate_complete().unwrap();
        if executes_tail {
            assert_eq!(std::fs::read_to_string(&marker).unwrap(), "started\n");
        } else {
            assert_eq!(result_of(&restored, "dependent").await["status"], "skipped");
            assert!(!marker.exists());
        }
        restored.close().await.unwrap();
    }
}

#[tokio::test(start_paused = true)]
async fn user_input_interrupts_delay_and_skips_its_dependency_once() {
    let thread = a_wait(json!({"observe":"timer","millis":5000}), true).await;
    let run = run_wait(&thread);
    wait_started(&thread).await;
    let input = ThreadInput {
        id: "redirect".into(),
        purpose: InputPurpose::Message,
        payload: OpaquePayload::text("skip timer"),
        context: vec![],
    };
    thread.submit_input(input, None).await.unwrap();
    run.await.unwrap().unwrap();
    assert_eq!(
        result_of(&thread, "wait").await["gate"],
        "interrupted_by_input"
    );
    assert_eq!(result_of(&thread, "dependent").await["status"], "skipped");
    tokio::time::advance(Duration::from_secs(6)).await;
    let outcomes = thread
        .effects()
        .await
        .unwrap()
        .into_iter()
        .flat_map(|effect| effect.deliveries.to_vec())
        .filter(|delivery| matches!(delivery.call_id.as_str(), "wait" | "dependent"))
        .count();
    assert_eq!(outcomes, 2);
    thread.close().await.unwrap();
}

#[tokio::test(start_paused = true)]
async fn inbox_wait_uses_a_matching_event_or_reports_an_expired_cursor() {
    for (expired, anchored) in [(false, false), (true, false), (false, true)] {
        let mut arguments = json!({
                "observe":"message","cursor":0,"sender":"wanted"
        });
        if anchored {
            arguments.as_object_mut().unwrap().remove("cursor");
        }
        let thread = a_wait(arguments, false).await;
        if expired || anchored {
            send(&thread, "before-wait", "wanted").await;
        }
        let run = run_wait(&thread);
        if !expired {
            wait_started(&thread).await;
            send(&thread, "other-event", "other").await;
            assert!(!run.is_finished());
            let cursor = send(&thread, "matching-event", "wanted").await;
            run.await.unwrap().unwrap();
            assert_eq!(result_of(&thread, "wait").await["matched"], cursor);
            assert_eq!(result_of(&thread, "wait").await["gate"], "event_received");
        } else {
            run.await.unwrap().unwrap();
            assert_eq!(result_of(&thread, "wait").await["gate"], "event_source_gap");
        }
        thread.close().await.unwrap();
    }
}

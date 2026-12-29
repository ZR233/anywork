//! Controlled model and author futures around the real serial Thread Owner.
use super::*;
use crate::{
    control::{ProgramTiming, api, register_run_code, return_control_now, task_control, wait},
    model::{ModelSession, ModelToolCall, PreparedModelCall},
    tool::{
        ToolOutput,
        opaque::{CallContext, ProcessAdmission, ProcessBootstrap, Registration, ToolError},
    },
};
use pl_agent_tool::{Tool, ToolDefinition, ToolHandle};
use serde_json::{Value, json};
use std::{future::Future, sync::LazyLock, time::Duration};

struct ProgramAuthor<F>(F);

impl<F, Fut> Tool for ProgramAuthor<F>
where
    F: Fn(OpaquePayload, CallContext) -> Fut + Send + Sync + 'static,
    Fut: Future<Output = Result<ToolOutput, ToolError>> + Send,
{
    type Input = OpaquePayload;
    type Context = CallContext;
    type Output = ToolOutput;
    type Error = ToolError;

    fn definition(&self) -> &ToolDefinition {
        static DEFINITION: LazyLock<ToolDefinition> = LazyLock::new(|| {
            ToolDefinition::json("run_code", "Controlled program author for Owner tests", json!({
                "type": "object", "properties": {"code": {"type": "string"}, "idle": {"type": "boolean"}, "wakeIntervalMs": {"type": "integer"}, "timeoutMs": {"type": "integer"}},
                "required": ["code"], "additionalProperties": false
            })).unwrap()
        });
        &DEFINITION
    }

    async fn execute(
        &self,
        input: OpaquePayload,
        context: CallContext,
    ) -> Result<ToolOutput, ToolError> {
        (self.0)(input, context).await
    }
}

pub(super) async fn install<F, Fut>(thread: &AgentHost, program: F, extra: Vec<Registration>)
where
    F: Fn(OpaquePayload, CallContext) -> Fut + Send + Sync + 'static,
    Fut: Future<Output = Result<ToolOutput, ToolError>> + Send + 'static,
{
    let author = ProgramAuthor(program);
    let prepared =
        Registration::prepare("run_code".into(), author.definition().clone(), false).unwrap();
    let run_code = register_run_code(prepared.attach(ToolHandle::new(author)), |arguments| {
        let input: Value = serde_json::from_str(arguments.content()).map_err(ToolError::new)?;
        let interval = input["wakeIntervalMs"].as_i64().unwrap_or(300_000);
        let wake_interval = match interval {
            -1 => None,
            interval if interval > 0 => Some(Duration::from_millis(interval as u64)),
            _ => {
                return Err(ToolError::new(std::io::Error::other(
                    "invalid test interval",
                )));
            }
        };
        Ok(ProgramTiming {
            wake: match wake_interval {
                None => crate::control::ProgramWake::Disabled,
                Some(delay) if input["defaultIdle"] == true => {
                    crate::control::ProgramWake::DefaultIdle(delay)
                }
                Some(delay) if input["idle"] == true => crate::control::ProgramWake::Idle(delay),
                Some(delay) => crate::control::ProgramWake::Periodic(delay),
            },
            timeout: input["timeoutMs"].as_u64().map(Duration::from_millis),
        })
    })
    .unwrap();
    let controls = [
        run_code,
        api::register().unwrap(),
        task_control::register().unwrap(),
        return_control_now::register().unwrap(),
        wait::register().unwrap(),
    ];
    thread
        .register_tools(controls.into_iter().chain(extra).collect())
        .await
        .unwrap();
}

pub(super) async fn install_idle_controls(thread: &AgentHost) {
    install(
        thread,
        |_, _| async { panic!("test must not admit a program") },
        vec![],
    )
    .await;
}

struct ScriptedModel(mpsc::UnboundedSender<ModelStep>);

impl crate::model::Model for ScriptedModel {
    async fn open_session(&self) -> Result<DynModelSession, ModelError> {
        Ok(DynModelSession::new(Self(self.0.clone())))
    }
}

struct ModelStep {
    request: ModelRequest,
    respond: oneshot::Sender<Vec<ModelToolCall>>,
}

impl ModelSession for ScriptedModel {
    async fn prepare(&mut self, request: ModelRequest) -> Result<PreparedModelCall, ModelError> {
        let (respond, response) = oneshot::channel();
        let attempt_id = request.attempt_id.clone();
        let base_context_revision = request.context.revision;
        let cancellation = request.cancellation.clone();
        let steps = self.0.clone();
        Ok(PreparedModelCall::new(async move {
            steps.send(ModelStep { request, respond }).unwrap();
            let tool_calls = tokio::select! {
                calls = response => calls.expect("scripted response"),
                () = cancellation.cancelled() => return Err(ModelError {
                    context_recovery: None, kind: crate::model::ModelFailureKind::Cancelled,
                    details: None, usage: Box::default(), source: None,
                }),
            };
            Ok(ModelStepOutput {
                attempt_id,
                base_context_revision,
                tool_calls,
                content: vec![ContextContent::Text {
                    text: "scripted response".into(),
                }],
                private_context: None,
                usage: Default::default(),
                turn_action: Default::default(),
            })
        }))
    }

    async fn close(&mut self) -> Result<(), ModelError> {
        Ok(())
    }
}

fn model_thread() -> (AgentHost, mpsc::UnboundedReceiver<ModelStep>) {
    let (steps, received) = mpsc::unbounded_channel();
    let thread =
        AgentHost::start("native".into(), DynModelSession::new(ScriptedModel(steps))).unwrap();
    (thread, received)
}

fn run(thread: &AgentHost) -> tokio::task::JoinHandle<Result<TurnCompletion, ThreadError>> {
    run_with_limit(thread, "turn", ModelStepLimit::Unlimited)
}

fn run_with_limit(
    thread: &AgentHost,
    turn_id: &'static str,
    max_model_steps: ModelStepLimit,
) -> tokio::task::JoinHandle<Result<TurnCompletion, ThreadError>> {
    let thread = thread.clone();
    tokio::spawn(async move {
        thread
            .run_turn(TurnInput {
                turn_id: turn_id.into(),
                attempt_prefix: if turn_id == "turn" {
                    "request"
                } else {
                    turn_id
                }
                .into(),
                content: vec![ContextContent::Text {
                    text: "run the program".into(),
                }],
                max_model_steps,
                cancellation: CancellationToken::new(),
            })
            .await
    })
}

async fn complete(
    running: tokio::task::JoinHandle<Result<TurnCompletion, ThreadError>>,
) -> TurnCompletion {
    tokio::time::timeout(Duration::from_secs(1), running)
        .await
        .expect("Turn settled")
        .unwrap()
        .unwrap()
}

async fn next_step(steps: &mut mpsc::UnboundedReceiver<ModelStep>) -> ModelStep {
    let step = tokio::time::timeout(Duration::from_secs(1), steps.recv())
        .await
        .expect("model request")
        .unwrap();
    let mut names = step
        .request
        .tools
        .iter()
        .map(|tool| tool.definition.name())
        .collect::<Vec<_>>();
    names.sort_unstable();
    assert_eq!(
        names,
        ["api", "return_control_now", "run_code", "task", "wait"]
    );
    step
}

fn call(id: &str, tool_id: &str, arguments: Value) -> ModelToolCall {
    ModelToolCall {
        call_id: id.into(),
        tool_id: tool_id.into(),
        arguments: OpaquePayload::new("application/json", 1, arguments.to_string()).unwrap(),
        presentation_contract: None,
        rejection: None,
    }
}

async fn observe(
    thread: &AgentHost,
    predicate: impl Fn(&ThreadSnapshot) -> bool,
) -> ThreadSnapshot {
    observe_within(thread, Duration::from_secs(1), predicate).await
}

async fn observe_within(
    thread: &AgentHost,
    timeout: Duration,
    predicate: impl Fn(&ThreadSnapshot) -> bool,
) -> ThreadSnapshot {
    let mut updates = thread.subscribe();
    tokio::time::timeout(timeout, async {
        let current = thread.snapshot();
        if predicate(&current) {
            return current;
        }
        loop {
            let observed = updates.next().await.expect("live Thread");
            if predicate(&observed) {
                return observed;
            }
        }
    })
    .await
    .expect("owner publication")
}

async fn waiting(thread: &AgentHost) -> ThreadSnapshot {
    observe(thread, |snapshot| {
        snapshot
            .execution
            .as_ref()
            .is_some_and(|execution| execution.phase == ExecutionPhase::Waiting)
    })
    .await
}

fn receipts(context: &ContextSnapshot) -> Vec<(&str, Value)> {
    context
        .records
        .iter()
        .filter_map(|record| match &record.source {
            ContextSource::ToolResult { call_id, tool_id } if tool_id == "run_code" => {
                let [ContextContent::Text { text }] = record.content.as_slice() else {
                    panic!("malformed receipt");
                };
                Some((call_id.as_str(), serde_json::from_str(text).unwrap()))
            }
            _ => None,
        })
        .collect()
}

fn reports(context: &ContextSnapshot) -> Vec<Value> {
    context
        .records
        .iter()
        .filter(|record| {
            matches!(
                record.source,
                ContextSource::AgentMessage {
                    purpose: crate::context::AgentMessageKind::Report,
                    ..
                }
            )
        })
        .filter_map(|record| match record.content.split_first() {
            Some((ContextContent::Text { text }, body)) => {
                let mut event: Value = serde_json::from_str(text).expect("structured report");
                if event["event"] == "task_completed" {
                    assert!(event.get("preview").is_none());
                    assert!(event.get("resultRef").is_none());
                    event["output"] = json!(
                        body.iter()
                            .filter_map(|item| match item {
                                ContextContent::Text { text } => Some(text.as_ref()),
                                _ => None,
                            })
                            .collect::<Vec<_>>()
                            .join("\n")
                    );
                }
                Some(event)
            }
            _ => None,
        })
        .collect()
}

fn assert_no_step(steps: &mut mpsc::UnboundedReceiver<ModelStep>) {
    let observed = steps.try_recv();
    // A closed Thread drops its model session, which drops the sender; buffered requests are
    // still returned before the channel reports disconnection, so a real extra request is still
    // caught while "the model is gone" never reads as a request.
    assert!(
        matches!(
            observed,
            Err(mpsc::error::TryRecvError::Empty | mpsc::error::TryRecvError::Disconnected)
        ),
        "unexpected model request"
    );
}

#[derive(Debug)]
struct ChildEffect {
    calls: Arc<std::sync::atomic::AtomicUsize>,
    task_ids: Arc<std::sync::Mutex<Vec<String>>>,
    fail: bool,
}

impl Tool for ChildEffect {
    type Input = OpaquePayload;
    type Context = CallContext;
    type Output = ToolOutput;
    type Error = ToolError;

    fn definition(&self) -> &ToolDefinition {
        static DEFINITION: LazyLock<ToolDefinition> = LazyLock::new(|| {
            ToolDefinition::text("child_effect", "Committed child effect").unwrap()
        });
        &DEFINITION
    }

    async fn execute(
        &self,
        _: OpaquePayload,
        context: CallContext,
    ) -> Result<ToolOutput, ToolError> {
        self.calls.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        let task_id = context
            .tasks
            .as_ref()
            .expect("child task access")
            .current_task_id()
            .to_owned();
        self.task_ids
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .push(task_id);
        if self.fail {
            return Err(ToolError::new(std::io::Error::other(
                "child operation failed",
            )));
        }
        Ok(ToolOutput::text("child result payload".into()))
    }
}

struct FailingChild {
    task_ids: Arc<std::sync::Mutex<Vec<String>>>,
}

impl Tool for FailingChild {
    type Input = OpaquePayload;
    type Context = CallContext;
    type Output = ToolOutput;
    type Error = ToolError;

    fn definition(&self) -> &ToolDefinition {
        static DEFINITION: LazyLock<ToolDefinition> = LazyLock::new(|| {
            ToolDefinition::text("failing_child", "Controlled failing nested tool").unwrap()
        });
        &DEFINITION
    }

    async fn execute(
        &self,
        _: OpaquePayload,
        context: CallContext,
    ) -> Result<ToolOutput, ToolError> {
        self.task_ids
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .push(
                context
                    .tasks
                    .as_ref()
                    .expect("child task access")
                    .current_task_id()
                    .to_owned(),
            );
        Err(ToolError::new(std::io::Error::other("failure fixture")))
    }
}

#[tokio::test]
async fn successful_nested_effect_survives_program_failure_and_is_queryable_without_replay() {
    use crate::control::task_control::{TaskControl, TaskInput};
    use pl_agent_tool::typed::TypedTool;
    use std::sync::atomic::{AtomicUsize, Ordering};

    let (thread, mut steps) = model_thread();
    let calls = Arc::new(AtomicUsize::new(0));
    let task_ids = Arc::new(std::sync::Mutex::new(Vec::new()));
    let (queried, mut query_results) = mpsc::unbounded_channel();
    let child = Registration::prepare(
        "child_effect".into(),
        ChildEffect {
            calls: calls.clone(),
            task_ids: task_ids.clone(),
            fail: false,
        }
        .definition()
        .clone(),
        false,
    )
    .unwrap()
    .attach(ToolHandle::new(ChildEffect {
        calls: calls.clone(),
        task_ids: task_ids.clone(),
        fail: false,
    }));
    let observed_task_ids = task_ids.clone();
    install(
        &thread,
        move |_, context| {
            let queried = queried.clone();
            let task_ids = observed_task_ids.clone();
            async move {
                let access = context.tasks.as_ref().expect("Program task access");
                let completion = access
                    .call_nested(
                        "child_effect".into(),
                        OpaquePayload::text("perform once"),
                        context.cancellation.clone(),
                    )
                    .await
                    .map_err(ToolError::new)?;
                assert!(matches!(completion.outcome(), ToolOutcome::Succeeded));
                let child_id = task_ids
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner)
                    .last()
                    .cloned()
                    .expect("child fixture observed its Owner task ID");
                let get = TaskControl
                    .execute(
                        TaskInput::Get {
                            id: child_id.clone(),
                        },
                        context.clone(),
                    )
                    .await
                    .map_err(ToolError::new)?
                    .data()
                    .cloned()
                    .expect("task get JSON result");
                let read = TaskControl
                    .execute(
                        TaskInput::Read {
                            id: child_id.clone(),
                            cursor: None,
                            limit: None,
                        },
                        context,
                    )
                    .await
                    .map_err(ToolError::new)?
                    .data()
                    .cloned()
                    .expect("task read JSON result");
                queried
                    .send((child_id, get, read))
                    .expect("test receiver remains open");
                Err(ToolError::new(std::io::Error::other(
                    "program failed after child effect",
                )))
            }
        },
        vec![child],
    )
    .await;

    let running = run(&thread);
    next_step(&mut steps)
        .await
        .respond
        .send(vec![call(
            "effect-then-fail",
            "run_code",
            json!({"code":"perform effect, then fail", "wakeIntervalMs":-1}),
        )])
        .unwrap();
    let program_id = "task:effect-then-fail";
    let terminal = next_step(&mut steps).await;
    let child_task_id = task_ids
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .last()
        .cloned()
        .unwrap_or_else(|| {
            panic!(
                "child wasn't executed: receipts={:?}",
                receipts(&terminal.request.context)
            )
        });
    let events = reports(&terminal.request.context);
    let completed = events
        .iter()
        .find(|event| event["event"] == "task_completed" && event["id"] == program_id)
        .expect("Program completion is delivered through the Inbox");
    let preview = completed["output"].as_str().expect("preview text");
    for fragment in [
        "WARNING:",
        "do not blindly replay",
        child_task_id.as_str(),
        "tool_id=child_effect",
        "status=succeeded",
    ] {
        assert!(
            preview.contains(fragment),
            "missing {fragment:?}: {preview}"
        );
    }
    let call_result = receipts(&terminal.request.context)
        .into_iter()
        .find(|(call_id, _)| *call_id == "effect-then-fail")
        .map(|(_, result)| result)
        .expect("synchronous run_code result is retained");
    assert!(
        call_result.is_object(),
        "CallResult is available to the model"
    );
    assert_eq!(completed["status"], "failed");
    assert_eq!(
        calls.load(Ordering::SeqCst),
        1,
        "side effect is never replayed"
    );

    let (queried_id, get, read) = query_results
        .try_recv()
        .expect("get/read queries completed");
    assert_eq!(queried_id, child_task_id);
    assert_eq!(get["id"], queried_id);
    assert_eq!(get["status"], "succeeded");
    assert!(
        read["content"]
            .as_str()
            .unwrap()
            .contains("child result payload")
    );
    terminal.respond.send(vec![]).unwrap();
    assert_eq!(complete(running).await.model_steps, 2);
    assert_no_step(&mut steps);
    thread.close().await.unwrap();
}

#[tokio::test]
async fn program_failure_without_admitted_children_has_no_replay_warning() {
    let (thread, mut steps) = model_thread();
    install(
        &thread,
        |_, _| async {
            Err(ToolError::new(std::io::Error::other(
                "compile-like failure",
            )))
        },
        vec![],
    )
    .await;

    let running = run(&thread);
    next_step(&mut steps)
        .await
        .respond
        .send(vec![call(
            "empty-program",
            "run_code",
            json!({"code":"fail before child admission", "wakeIntervalMs":-1}),
        )])
        .unwrap();
    let terminal = next_step(&mut steps).await;
    let completed = reports(&terminal.request.context)
        .into_iter()
        .find(|event| event["event"] == "task_completed" && event["id"] == "task:empty-program")
        .expect("Program completion is delivered");
    let preview = completed["output"].as_str().expect("preview text");
    assert!(!preview.contains("Admitted child operations:"));
    assert!(!preview.contains("do not blindly replay"));
    terminal.respond.send(vec![]).unwrap();
    complete(running).await;
    thread.close().await.unwrap();
}

#[tokio::test]
async fn failed_nested_child_is_reported_and_queryable_after_program_failure() {
    use crate::control::task_control::{TaskControl, TaskInput};
    use pl_agent_tool::typed::TypedTool;
    use std::sync::atomic::{AtomicUsize, Ordering};

    let (thread, mut steps) = model_thread();
    let calls = Arc::new(AtomicUsize::new(0));
    let task_ids = Arc::new(std::sync::Mutex::new(Vec::new()));
    let child_tool = ChildEffect {
        calls: calls.clone(),
        task_ids: task_ids.clone(),
        fail: true,
    };
    let child = Registration::prepare(
        "child_effect".into(),
        child_tool.definition().clone(),
        false,
    )
    .unwrap()
    .attach(ToolHandle::new(child_tool));
    let observed_task_ids = task_ids.clone();
    let (query_sender, mut query_receiver) = mpsc::unbounded_channel();
    install(
        &thread,
        move |_, context| {
            let task_ids = observed_task_ids.clone();
            let query_sender = query_sender.clone();
            async move {
                let access = context.tasks.as_ref().expect("Program task access");
                let completion = access
                    .call_nested(
                        "child_effect".into(),
                        OpaquePayload::text("fail child"),
                        context.cancellation.clone(),
                    )
                    .await
                    .map_err(ToolError::new)?;
                assert!(matches!(completion.outcome(), ToolOutcome::Failed(_)));
                let child_id = task_ids
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner)
                    .last()
                    .cloned()
                    .expect("Owner assigned the child ID");
                let get = TaskControl
                    .execute(
                        TaskInput::Get {
                            id: child_id.clone(),
                        },
                        context.clone(),
                    )
                    .await
                    .map_err(ToolError::new)?
                    .data()
                    .cloned()
                    .expect("task get result");
                let read = TaskControl
                    .execute(
                        TaskInput::Read {
                            id: child_id.clone(),
                            cursor: None,
                            limit: None,
                        },
                        context,
                    )
                    .await
                    .map_err(ToolError::new)?
                    .data()
                    .cloned()
                    .expect("task read result");
                query_sender.send((child_id, get, read)).unwrap();
                Err(ToolError::new(std::io::Error::other("parent failed")))
            }
        },
        vec![child],
    )
    .await;

    let running = run(&thread);
    next_step(&mut steps)
        .await
        .respond
        .send(vec![call(
            "child-failed-program",
            "run_code",
            json!({"code":"call failing child", "wakeIntervalMs":-1}),
        )])
        .unwrap();
    let terminal = next_step(&mut steps).await;
    let child_id = task_ids
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .last()
        .cloned()
        .expect("child executed");
    let preview = reports(&terminal.request.context)
        .into_iter()
        .find(|event| {
            event["event"] == "task_completed" && event["id"] == "task:child-failed-program"
        })
        .and_then(|event| event["output"].as_str().map(str::to_owned))
        .expect("Program completion preview");
    for fragment in [child_id.as_str(), "status=failed", "child operation failed"] {
        assert!(
            preview.contains(fragment),
            "missing {fragment:?}: {preview}"
        );
    }
    assert_eq!(calls.load(Ordering::SeqCst), 1);
    let (queried_id, get, read) = query_receiver.try_recv().expect("child get/read");
    assert_eq!(queried_id, child_id);
    assert_eq!(get["status"], "failed");
    assert!(get["error"].to_string().contains("child operation failed"));
    assert!(read.to_string().contains("child operation failed"));
    terminal.respond.send(vec![]).unwrap();
    complete(running).await;
    thread.close().await.unwrap();
}

#[tokio::test]
async fn long_program_output_starts_with_nested_failure_summary() {
    use std::sync::atomic::{AtomicUsize, Ordering};

    let (thread, mut steps) = model_thread();
    let calls = Arc::new(AtomicUsize::new(0));
    let task_ids = Arc::new(std::sync::Mutex::new(Vec::new()));
    let child_tool = ChildEffect {
        calls: calls.clone(),
        task_ids: task_ids.clone(),
        fail: false,
    };
    let child = Registration::prepare(
        "child_effect".into(),
        child_tool.definition().clone(),
        false,
    )
    .unwrap()
    .attach(ToolHandle::new(child_tool));
    let observed_task_ids = task_ids.clone();
    install(
        &thread,
        move |_, context| {
            let task_ids = observed_task_ids.clone();
            async move {
                context
                    .tasks
                    .as_ref()
                    .expect("Program task access")
                    .call_nested(
                        "child_effect".into(),
                        OpaquePayload::text("commit child"),
                        context.cancellation.clone(),
                    )
                    .await
                    .map_err(ToolError::new)?;
                let child_id = task_ids
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner)
                    .last()
                    .cloned()
                    .expect("child task ID recorded");
                let _ = child_id;
                Err(
                    ToolError::new(std::io::Error::other("failure after huge output"))
                        .with_output(ToolOutput::text("x".repeat(12_000))),
                )
            }
        },
        vec![child],
    )
    .await;

    let running = run(&thread);
    next_step(&mut steps)
        .await
        .respond
        .send(vec![call(
            "long-output-program",
            "run_code",
            json!({"code":"child, long output, then fail", "wakeIntervalMs":-1}),
        )])
        .unwrap();
    let terminal = next_step(&mut steps).await;
    let child_id = task_ids
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .last()
        .cloned()
        .expect("child ID is real");
    let preview = reports(&terminal.request.context)
        .into_iter()
        .find(|event| {
            event["event"] == "task_completed" && event["id"] == "task:long-output-program"
        })
        .and_then(|event| event["output"].as_str().map(str::to_owned))
        .expect("task completion output");
    let preview = super::background::utf8_prefix(&preview, 4096);
    for fragment in [
        "do not blindly replay",
        child_id.as_str(),
        "status=succeeded",
    ] {
        assert!(preview.contains(fragment), "missing {fragment:?}");
    }
    assert_eq!(calls.load(Ordering::SeqCst), 1);
    terminal.respond.send(vec![]).unwrap();
    complete(running).await;
    thread.close().await.unwrap();
}

#[tokio::test]
async fn cancelled_and_timed_out_programs_keep_admitted_child_summaries() {
    use std::sync::atomic::{AtomicUsize, Ordering};

    for cancel_parent in [true, false] {
        let (thread, mut steps) = model_thread();
        let calls = Arc::new(AtomicUsize::new(0));
        let task_ids = Arc::new(std::sync::Mutex::new(Vec::new()));
        let child_tool = ChildEffect {
            calls: calls.clone(),
            task_ids: task_ids.clone(),
            fail: false,
        };
        let child = Registration::prepare(
            "child_effect".into(),
            child_tool.definition().clone(),
            false,
        )
        .unwrap()
        .attach(ToolHandle::new(child_tool));
        let observed_task_ids = task_ids.clone();
        install(
            &thread,
            move |_, context| {
                let task_ids = observed_task_ids.clone();
                async move {
                    let completion = context
                        .tasks
                        .as_ref()
                        .expect("Program task access")
                        .call_nested(
                            "child_effect".into(),
                            OpaquePayload::text("commit child"),
                            context.cancellation.clone(),
                        )
                        .await
                        .map_err(ToolError::new)?;
                    assert!(matches!(completion.outcome(), ToolOutcome::Succeeded));
                    let child_id = task_ids
                        .lock()
                        .unwrap_or_else(std::sync::PoisonError::into_inner)
                        .last()
                        .cloned()
                        .expect("child task ID recorded");
                    let _ = child_id;
                    if cancel_parent {
                        context.cancellation.cancel();
                        Err(ToolError::new(ThreadError::Cancelled))
                    } else {
                        Err(ToolError::new(ThreadError::TaskTimedOut))
                    }
                }
            },
            vec![child],
        )
        .await;

        let running = run(&thread);
        let call_id = if cancel_parent {
            "cancel-child-parent"
        } else {
            "timeout-child-parent"
        };
        next_step(&mut steps)
            .await
            .respond
            .send(vec![call(
                call_id,
                "run_code",
                if cancel_parent {
                    json!({"code":"child then wait for cancel", "wakeIntervalMs":-1})
                } else {
                    json!({"code":"child then deadline", "wakeIntervalMs":300, "timeoutMs":300})
                },
            )])
            .unwrap();
        let terminal = next_step(&mut steps).await;
        let child_id = task_ids
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .last()
            .cloned()
            .expect("child was admitted before terminal error");
        let completion = reports(&terminal.request.context)
            .into_iter()
            .find(|event| {
                event["event"] == "task_completed" && event["id"] == format!("task:{call_id}")
            })
            .expect("terminal Inbox event");
        let preview = completion["output"].as_str().expect("preview text");
        assert!(preview.contains(&child_id), "{preview}");
        assert!(preview.contains("do not blindly replay"), "{preview}");
        assert_eq!(
            completion["status"],
            if cancel_parent {
                "cancelled"
            } else {
                "timedOut"
            }
        );
        assert_eq!(calls.load(Ordering::SeqCst), 1);
        terminal.respond.send(vec![]).unwrap();
        complete(running).await;
        thread.close().await.unwrap();
    }
}

#[tokio::test]
async fn program_failure_summarizes_success_failure_and_running_process_children() {
    use std::sync::atomic::AtomicUsize;

    let (thread, mut steps) = model_thread();
    let success_calls = Arc::new(AtomicUsize::new(0));
    let success_ids = Arc::new(std::sync::Mutex::new(Vec::new()));
    let success_tool = ChildEffect {
        calls: success_calls.clone(),
        task_ids: success_ids.clone(),
        fail: false,
    };
    let success = Registration::prepare(
        "child_effect".into(),
        success_tool.definition().clone(),
        false,
    )
    .unwrap()
    .attach(ToolHandle::new(success_tool));
    let failed_ids = Arc::new(std::sync::Mutex::new(Vec::new()));
    let failing_tool = FailingChild {
        task_ids: failed_ids.clone(),
    };
    let failing = Registration::prepare(
        "failing_child".into(),
        failing_tool.definition().clone(),
        false,
    )
    .unwrap()
    .attach(ToolHandle::new(failing_tool));
    let process_started = CancellationToken::new();
    let process_finish = CancellationToken::new();
    let (process_id_tx, mut process_id_rx) = mpsc::unbounded_channel();
    install(
        &thread,
        move |_, context| {
            let process_id_tx = process_id_tx.clone();
            async move {
                let tasks = context.tasks.as_ref().expect("Program task access");
                let success = tasks
                    .call_nested(
                        "child_effect".into(),
                        OpaquePayload::text("succeed"),
                        context.cancellation.clone(),
                    )
                    .await
                    .map_err(ToolError::new)?;
                assert!(matches!(success.outcome(), ToolOutcome::Succeeded));
                let failure = tasks
                    .call_nested(
                        "failing_child".into(),
                        OpaquePayload::text("fail"),
                        context.cancellation.clone(),
                    )
                    .await
                    .map_err(ToolError::new)?;
                assert!(matches!(failure.outcome(), ToolOutcome::Failed(_)));
                let process = tasks
                    .spawn_nested("probe_process".into(), OpaquePayload::text("hold"))
                    .await
                    .map_err(ToolError::new)?;
                process_id_tx.send(process.id).unwrap();
                Err(ToolError::new(std::io::Error::other("parent failed")))
            }
        },
        vec![
            success,
            failing,
            ProbeProcess {
                started: process_started.clone(),
                finish: process_finish.clone(),
            }
            .registration(),
        ],
    )
    .await;

    let running = run(&thread);
    next_step(&mut steps)
        .await
        .respond
        .send(vec![call(
            "mixed-children",
            "run_code",
            json!({"code":"admit three distinct children", "wakeIntervalMs":-1}),
        )])
        .unwrap();
    let process_id = tokio::time::timeout(Duration::from_secs(1), process_id_rx.recv())
        .await
        .expect("Process was admitted")
        .unwrap();
    tokio::time::timeout(Duration::from_secs(1), process_started.cancelled())
        .await
        .expect("Process author is running");
    let terminal = next_step(&mut steps).await;
    let success_id = success_ids
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .last()
        .cloned()
        .unwrap();
    let failure_id = failed_ids
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .last()
        .cloned()
        .unwrap();
    let preview = reports(&terminal.request.context)
        .into_iter()
        .find(|event| event["event"] == "task_completed" && event["id"] == "task:mixed-children")
        .and_then(|event| event["output"].as_str().map(str::to_owned))
        .expect("Program completion preview");
    for fragment in [
        success_id.as_str(),
        "kind=tool status=succeeded",
        failure_id.as_str(),
        "kind=tool status=failed",
        process_id.as_str(),
        "kind=process status=running",
    ] {
        assert!(
            preview.contains(fragment),
            "missing {fragment:?}: {preview}"
        );
    }
    terminal.respond.send(vec![]).unwrap();
    complete(running).await;
    process_finish.cancel();
    thread.close().await.unwrap();
}

#[tokio::test]
async fn external_host_reads_owned_nested_tasks_and_keeps_management_program_only() {
    use crate::{
        control::task_control::{TaskInput, execute_external},
        thread::external::ExternalProgram,
    };
    use std::sync::atomic::{AtomicUsize, Ordering};

    let host = AgentHost::start_external("external-nested-query".into()).unwrap();
    let calls = Arc::new(AtomicUsize::new(0));
    let child_ids = Arc::new(std::sync::Mutex::new(Vec::new()));
    let child_tool = ChildEffect {
        calls: calls.clone(),
        task_ids: child_ids.clone(),
        fail: false,
    };
    let child = Registration::prepare(
        "child_effect".into(),
        child_tool.definition().clone(),
        false,
    )
    .unwrap()
    .attach(ToolHandle::new(child_tool));
    let observed_child_ids = child_ids.clone();
    install(
        &host,
        move |_, context| {
            let observed_child_ids = observed_child_ids.clone();
            async move {
                context
                    .tasks
                    .as_ref()
                    .expect("External Program task access")
                    .call_nested(
                        "child_effect".into(),
                        OpaquePayload::text("external child"),
                        context.cancellation.clone(),
                    )
                    .await
                    .map_err(ToolError::new)?;
                let child_id = observed_child_ids
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner)
                    .last()
                    .cloned()
                    .expect("nested child ID");
                Ok(ToolOutput::json(json!({"childId": child_id})))
            }
        },
        vec![child],
    )
    .await;

    let receipt = host
        .submit_external(
            ExternalProgram {
                input: OpaquePayload::new(
                    "application/json",
                    1,
                    json!({"code":"external program", "wakeIntervalMs":-1}).to_string(),
                )
                .unwrap(),
                client_request_id: None,
                prompt_id: Some("external-scope".into()),
            },
            CancellationToken::new(),
        )
        .await
        .unwrap();
    let child_id = tokio::time::timeout(Duration::from_secs(1), async {
        loop {
            if let Some(id) = child_ids
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .last()
                .cloned()
            {
                break id;
            }
            tokio::task::yield_now().await;
        }
    })
    .await
    .expect("External nested operation was admitted");
    host.wait_task(&receipt.id, CancellationToken::new())
        .await
        .unwrap();

    let get = execute_external(
        &host,
        TaskInput::Get {
            id: child_id.clone(),
        },
        None,
        CancellationToken::new(),
    )
    .await
    .unwrap();
    assert_eq!(get.data().unwrap()["status"], "succeeded");
    let read = execute_external(
        &host,
        TaskInput::Read {
            id: child_id.clone(),
            cursor: None,
            limit: None,
        },
        None,
        CancellationToken::new(),
    )
    .await
    .unwrap();
    assert!(
        read.data()
            .unwrap()
            .to_string()
            .contains("child result payload")
    );

    let list = execute_external(
        &host,
        TaskInput::List {
            status: None,
            cursor: None,
            limit: None,
        },
        None,
        CancellationToken::new(),
    )
    .await
    .unwrap();
    assert!(!list.data().unwrap().to_string().contains(&child_id));
    let cancel = execute_external(
        &host,
        TaskInput::Cancel {
            id: child_id.clone(),
        },
        None,
        CancellationToken::new(),
    )
    .await;
    assert!(
        cancel.is_err(),
        "nested child IDs are not cancellable via task"
    );

    let other_host = AgentHost::start_external("external-other-owner".into()).unwrap();
    let denied = execute_external(
        &other_host,
        TaskInput::Get { id: child_id },
        None,
        CancellationToken::new(),
    )
    .await;
    assert!(
        denied.is_err(),
        "another External host cannot read this child"
    );
    host.close().await.unwrap();
    other_host.close().await.unwrap();
    assert_eq!(calls.load(Ordering::SeqCst), 1);
}

#[tokio::test(start_paused = true)]
async fn receipts_pair_once_and_second_program_completion_wakes_before_first() {
    let (thread, mut steps) = model_thread();
    let a = CancellationToken::new();
    let b = CancellationToken::new();
    install(
        &thread,
        {
            let a = a.clone();
            let b = b.clone();
            move |arguments, context| {
                let token = if context.call_id == "a" {
                    a.clone()
                } else {
                    b.clone()
                };
                async move {
                    token.cancelled().await;
                    let input: Value = serde_json::from_str(arguments.content()).unwrap();
                    Ok(ToolOutput::json(
                        json!({"output": input["code"], "error": null}),
                    ))
                }
            }
        },
        vec![],
    )
    .await;
    let running = run(&thread);
    next_step(&mut steps)
        .await
        .respond
        .send(vec![
            call(
                "a",
                "run_code",
                json!({"code":"first", "wakeIntervalMs": -1}),
            ),
            call(
                "b",
                "run_code",
                json!({"code":"second", "wakeIntervalMs": -1}),
            ),
        ])
        .unwrap();
    let snapshot = waiting(&thread).await;
    assert_eq!(
        receipts(&snapshot.context),
        [
            ("a", json!({"id":"task:a","status":"running"})),
            ("b", json!({"id":"task:b","status":"running"}))
        ]
    );
    assert_eq!(snapshot.wake_messages_through, snapshot.consumed_messages);
    tokio::time::advance(Duration::from_secs(900)).await;
    assert_no_step(&mut steps);

    b.cancel();
    let second = next_step(&mut steps).await;
    let event = reports(&second.request.context);
    assert_eq!(event.len(), 1);
    assert_eq!(event[0]["event"], "task_completed");
    assert_eq!(event[0]["id"], "task:b");
    assert_eq!(event[0]["status"], "succeeded");
    assert_eq!(
        thread.snapshot().tasks["task:a"].status,
        task::TaskStatus::Running
    );
    second.respond.send(vec![]).unwrap();
    waiting(&thread).await;
    assert_no_step(&mut steps);

    a.cancel();
    let third = next_step(&mut steps).await;
    assert_eq!(
        reports(&third.request.context)
            .iter()
            .map(|event| event["id"].as_str().unwrap())
            .collect::<Vec<_>>(),
        ["task:b", "task:a"]
    );
    assert_eq!(receipts(&third.request.context).len(), 2);
    third.respond.send(vec![]).unwrap();
    assert_eq!(complete(running).await.model_steps, 3);
    assert_no_step(&mut steps);
    thread.close().await.unwrap();
}

#[tokio::test(start_paused = true)]
async fn external_idle_wake_ignores_output_and_rearms_on_tool_completion() {
    use crate::thread::{
        external::ExternalProgram,
        observe::{JoinCondition, ObservationReason, ObserveRequest, ObserveTarget},
    };

    let host = AgentHost::start_external("idle-progress".into()).unwrap();
    let (send, mut access) = mpsc::unbounded_channel();
    let finish = CancellationToken::new();
    let child = ChildEffect {
        calls: Default::default(),
        task_ids: Default::default(),
        fail: false,
    };
    let child = Registration::prepare("child_effect".into(), child.definition().clone(), false)
        .unwrap()
        .attach(ToolHandle::new(child));
    install(
        &host,
        {
            let finish = finish.clone();
            move |_, context| {
                let finish = finish.clone();
                send.send(context.tasks.unwrap()).unwrap();
                async move {
                    finish.cancelled().await;
                    Ok(ToolOutput::json(json!({"output":"done"})))
                }
            }
        },
        vec![child],
    )
    .await;
    let task = host
        .submit_external(
            ExternalProgram {
                input: OpaquePayload::new(
                    "application/json",
                    1,
                    r#"{"code":"held","idle":true,"wakeIntervalMs":30000}"#,
                )
                .unwrap(),
                client_request_id: None,
                prompt_id: Some("quiet".into()),
            },
            CancellationToken::new(),
        )
        .await
        .unwrap();
    let progress = access.recv().await.unwrap();
    let mut cursor = None;
    for round in 0..2 {
        if round == 1 {
            tokio::time::advance(Duration::from_secs(60)).await;
            progress
                .call_nested(
                    "child_effect".into(),
                    OpaquePayload::text("checkpoint"),
                    CancellationToken::new(),
                )
                .await
                .unwrap();
        }
        let since = tokio::time::Instant::now();
        for chunk in ["a", "b"] {
            tokio::time::advance(Duration::from_secs(14)).await;
            progress
                .report_output(crate::model::ToolProgressUpdate::append("stdout", chunk))
                .await
                .unwrap();
        }
        // Explicit idle reminders still break a precise All join.
        let query = ObserveRequest::new(JoinCondition::All)
            .with_targets(vec![ObserveTarget::Task(task.id.clone())])
            .with_cursor(cursor)
            .with_deadline(Some(since + Duration::from_secs(35)));
        let event = host
            .observe_join(query, CancellationToken::new())
            .await
            .unwrap();
        assert_eq!(event.reason, ObservationReason::Actionable);
        assert_eq!(since.elapsed(), Duration::from_secs(30));
        assert!(!event.satisfied);
        assert_eq!(event.batch.events.len(), 1);
        assert_eq!(event.batch.events[0]["type"], "task_tick");
        assert_eq!(event.batch.events[0]["reason"], "idle");
        cursor = Some(event.batch.cursor);
    }
    finish.cancel();
    host.wait_task(&task.id, CancellationToken::new())
        .await
        .unwrap();
    host.close().await.unwrap();
}

#[tokio::test(start_paused = true)]
async fn external_all_wait_does_not_break_on_the_default_idle_reminder() {
    use crate::thread::{
        external::ExternalProgram,
        observe::{
            JoinCondition, ObservationQuery, ObservationReason, ObserveRequest, ObserveTarget,
        },
    };

    let host = AgentHost::start_external("wait-all-default-idle".into()).unwrap();
    let started = CancellationToken::new();
    let finish = CancellationToken::new();
    install(
        &host,
        {
            let started = started.clone();
            let finish = finish.clone();
            move |_, _| {
                let finish = finish.clone();
                started.cancel();
                async move {
                    finish.cancelled().await;
                    Ok(ToolOutput::json(json!({"output":"done"})))
                }
            }
        },
        vec![],
    )
    .await;
    let task = host
        .submit_external(
            ExternalProgram {
                input: OpaquePayload::new(
                    "application/json",
                    1,
                    r#"{"code":"held","defaultIdle":true,"wakeIntervalMs":30000}"#,
                )
                .unwrap(),
                client_request_id: None,
                prompt_id: Some("park-origin".into()),
            },
            CancellationToken::new(),
        )
        .await
        .unwrap();
    started.cancelled().await;
    let all = ObserveRequest::new(JoinCondition::All)
        .with_targets(vec![ObserveTarget::Task(task.id.clone())]);
    assert_eq!(
        host.initial_observation(&all).await.unwrap().reason,
        ObservationReason::Pending
    );

    tokio::time::advance(Duration::from_secs(30)).await;
    observe(&host, |snapshot| {
        snapshot
            .inbox
            .iter()
            .any(|record| record.is_program_tick() && record.message.source_id == task.id)
    })
    .await;
    // The tick actually exists and Any can see its eligibility without offering
    // an independent batch that All would then correctly have to replay.
    let any = ObserveRequest {
        condition: JoinCondition::Any,
        ..all.clone()
    };
    assert_eq!(
        host.check_condition(&any).await.unwrap().reason,
        ObservationReason::Actionable
    );
    assert_eq!(
        host.check_condition(&all).await.unwrap().reason,
        ObservationReason::Pending
    );
    let pending = host.initial_observation(&all).await.unwrap();
    assert_eq!(pending.reason, ObservationReason::Pending);
    assert!(pending.batch.events.is_empty());

    let mut delivery = host.subscribe_delivery().into_watch();
    finish.cancel();
    let completed = host
        .observe_join(all.clone(), CancellationToken::new())
        .await
        .unwrap();
    assert_eq!(completed.reason, ObservationReason::Condition);
    assert!(delivery.has_changed().unwrap());
    delivery.changed().await.unwrap();
    assert_eq!(completed.settled.len(), 1);
    assert_eq!(
        completed.settled[0].target,
        ObserveTarget::Task(task.id.clone())
    );
    assert_eq!(completed.settled[0].status, task::TaskStatus::Succeeded);
    assert_eq!(
        completed.batch.events.len(),
        1,
        "terminal result supersedes the unoffered tick"
    );
    assert_eq!(completed.batch.events[0]["type"], "task_completed");
    assert_eq!(
        completed.batch.events[0]["id"].as_str(),
        Some(task.id.as_str())
    );

    let replay = host
        .observe_once(all, ObservationQuery::Batch, CancellationToken::new())
        .await
        .unwrap();
    assert_eq!(replay.batch.cursor, completed.batch.cursor);
    assert_eq!(replay.batch.events, completed.batch.events);
    host.close().await.unwrap();
}

#[tokio::test(start_paused = true)]
async fn idle_program_wake_does_not_repeat_without_progress_or_cancel() {
    let (thread, mut steps) = model_thread();
    let finish = CancellationToken::new();
    install(
        &thread,
        {
            let finish = finish.clone();
            move |_, _| {
                let finish = finish.clone();
                async move {
                    finish.cancelled().await;
                    Ok(ToolOutput::json(json!({"output":"finished","error":null})))
                }
            }
        },
        vec![],
    )
    .await;
    let running = run(&thread);
    next_step(&mut steps)
        .await
        .respond
        .send(vec![call(
            "program",
            "run_code",
            json!({"code":"held","idle":true,"wakeIntervalMs":30000}),
        )])
        .unwrap();
    waiting(&thread).await;
    tokio::time::advance(Duration::from_millis(29_999)).await;
    assert_no_step(&mut steps);
    tokio::time::advance(Duration::from_millis(1)).await;
    let tick = next_step(&mut steps).await;
    let delivered = reports(&tick.request.context);
    assert_eq!(delivered.len(), 1);
    assert_eq!(delivered[0]["event"], "task_tick");
    assert_eq!(delivered[0]["elapsedMs"], 30_000);
    assert_eq!(delivered[0]["status"], "running");
    assert_eq!(delivered[0]["reason"], "idle");
    assert_no_step(&mut steps);
    tick.respond.send(vec![]).unwrap();
    waiting(&thread).await;
    tokio::time::advance(Duration::from_secs(1_200)).await;
    assert_no_step(&mut steps);
    finish.cancel();
    let terminal = next_step(&mut steps).await;
    let delivered = reports(&terminal.request.context);
    assert_eq!(delivered.len(), 2);
    assert_eq!(delivered[1]["event"], "task_completed");
    terminal.respond.send(vec![]).unwrap();
    assert_eq!(complete(running).await.model_steps, 3);
    thread.close().await.unwrap();
}

#[tokio::test(start_paused = true)]
async fn program_ticks_respect_the_deadline_and_yield_to_terminal_during_model_work() {
    let (thread, mut steps) = model_thread();
    let finish = CancellationToken::new();
    install(
        &thread,
        {
            let finish = finish.clone();
            move |_, _| {
                let finish = finish.clone();
                async move {
                    finish.cancelled().await;
                    Ok(ToolOutput::json(json!({"output":"finished","error":null})))
                }
            }
        },
        vec![],
    )
    .await;
    let running = run(&thread);
    next_step(&mut steps)
        .await
        .respond
        .send(vec![call("program", "run_code", json!({"code":"held"}))])
        .unwrap();
    waiting(&thread).await;
    tokio::time::advance(Duration::from_millis(299_999)).await;
    assert_no_step(&mut steps);
    tokio::time::advance(Duration::from_millis(1)).await;
    let tick = next_step(&mut steps).await;
    let delivered = reports(&tick.request.context);
    assert_eq!(delivered.len(), 1);
    assert_eq!(delivered[0]["event"], "task_tick");
    assert_eq!(delivered[0]["elapsedMs"], 300_000);
    assert_eq!(delivered[0]["reason"], "periodic");
    assert_eq!(delivered[0]["status"], "running");
    assert_no_step(&mut steps);
    tick.respond.send(vec![]).unwrap();
    let parked = waiting(&thread).await;
    assert_eq!(parked.attempts.len(), 2);
    assert_no_step(&mut steps);
    tokio::time::advance(Duration::from_secs(300)).await;
    let tick = next_step(&mut steps).await;
    let delivered = reports(&tick.request.context);
    assert_eq!(delivered.len(), 2);
    assert_eq!(delivered[1]["event"], "task_tick");
    assert_eq!(delivered[1]["elapsedMs"], 600_000);
    tokio::time::advance(Duration::from_secs(1_200)).await;
    finish.cancel();
    observe(&thread, |snapshot| {
        snapshot
            .inbox
            .iter()
            .any(|record| record.message.id == "task-result:task:program")
    })
    .await;
    assert_no_step(&mut steps);
    tick.respond.send(vec![]).unwrap();
    let terminal = next_step(&mut steps).await;
    let delivered = reports(&terminal.request.context);
    assert_eq!(
        delivered
            .iter()
            .map(|event| event["event"].as_str().unwrap())
            .collect::<Vec<_>>(),
        ["task_tick", "task_tick", "task_completed"]
    );
    terminal.respond.send(vec![]).unwrap();
    assert_eq!(complete(running).await.model_steps, 4);
    assert_no_step(&mut steps);
    thread.close().await.unwrap();
}

#[tokio::test(start_paused = true)]
async fn completion_at_the_second_period_replaces_an_undelivered_tick() {
    for input in [
        json!({"code":"held"}),
        json!({"code":"held","wakeIntervalMs":1500}),
    ] {
        let period_ms = input["wakeIntervalMs"].as_u64().unwrap_or(300_000);
        let (thread, mut steps) = model_thread();
        let finish = CancellationToken::new();
        install(
            &thread,
            {
                let finish = finish.clone();
                move |_, _| {
                    let finish = finish.clone();
                    async move {
                        finish.cancelled().await;
                        Ok(ToolOutput::json(json!({"output":"finished","error":null})))
                    }
                }
            },
            vec![],
        )
        .await;
        let running = run(&thread);
        next_step(&mut steps)
            .await
            .respond
            .send(vec![call("program", "run_code", input)])
            .unwrap();
        waiting(&thread).await;
        tokio::time::advance(Duration::from_millis(period_ms - 1)).await;
        assert_no_step(&mut steps);
        tokio::time::advance(Duration::from_millis(1)).await;
        let tick = next_step(&mut steps).await;
        let delivered = reports(&tick.request.context);
        assert_eq!(delivered.len(), 1);
        assert_eq!(delivered[0]["event"], "task_tick");
        assert_eq!(delivered[0]["elapsedMs"], period_ms);

        // Hold the API request so the due tick and completion can both reach the Owner
        // in the same clock interval before the next model request freezes its input.
        tokio::time::advance(Duration::from_millis(period_ms)).await;
        finish.cancel();
        observe(&thread, |snapshot| {
            snapshot
                .inbox
                .iter()
                .any(|record| record.message.id == "task-result:task:program")
        })
        .await;
        assert_no_step(&mut steps);
        tick.respond.send(vec![]).unwrap();
        let terminal = next_step(&mut steps).await;
        let delivered = reports(&terminal.request.context);
        assert_eq!(delivered.len(), 2);
        assert_eq!(delivered[0]["event"], "task_tick");
        assert_eq!(delivered[1]["event"], "task_completed");
        assert_eq!(delivered[1]["id"], "task:program");
        terminal.respond.send(vec![]).unwrap();
        assert_eq!(complete(running).await.model_steps, 3);
        assert_no_step(&mut steps);
        thread.close().await.unwrap();
    }
}

struct ProbeProcess {
    started: CancellationToken,
    finish: CancellationToken,
}

impl ProbeProcess {
    fn registration(self) -> Registration {
        self.with_admission(ProcessAdmission::new(
            |_| Ok("workspace".into()),
            |context, domain| {
                Ok(ProcessBootstrap::new(
                    domain.to_owned(),
                    context.task_id.to_owned(),
                ))
            },
        ))
    }

    fn with_admission(self, admission: ProcessAdmission) -> Registration {
        Registration::prepare("probe_process".into(), self.definition().clone(), false)
            .unwrap()
            .attach(ToolHandle::new(self))
            .with_process_spawn(admission)
    }
}

impl Tool for ProbeProcess {
    type Input = OpaquePayload;
    type Context = CallContext;
    type Output = ToolOutput;
    type Error = ToolError;

    fn definition(&self) -> &ToolDefinition {
        static DEFINITION: LazyLock<ToolDefinition> = LazyLock::new(|| {
            ToolDefinition::text("probe_process", "Controlled managed process author").unwrap()
        });
        &DEFINITION
    }

    async fn execute(
        &self,
        _: OpaquePayload,
        context: CallContext,
    ) -> Result<ToolOutput, ToolError> {
        let access = context.tasks.as_ref().unwrap();
        let bootstrap = access.take_process_bootstrap().expect("reserved process");
        let id = bootstrap.into_reservation::<String>().unwrap();
        assert_eq!(id, access.current_task_id());
        assert!(access.take_process_bootstrap().is_none());
        self.started.cancel();
        tokio::select! {
            () = self.finish.cancelled() => Ok(ToolOutput::json(json!({"exitCode": 0}))),
            () = context.cancellation.cancelled() => Err(ToolError::new(ThreadError::Cancelled)),
        }
    }
}

#[tokio::test(start_paused = true)]
async fn process_wait_timeout_resumes_program_and_leaves_one_later_process_notice() {
    process_wait_with_idle_reminder(true).await;
}

#[tokio::test(start_paused = true)]
async fn bounded_process_wait_defers_only_the_default_reminder() {
    process_wait_with_idle_reminder(false).await;
}

async fn process_wait_with_idle_reminder(explicit: bool) {
    let (thread, mut steps) = model_thread();
    let process_started = CancellationToken::new();
    let process_finish = CancellationToken::new();
    let resume = CancellationToken::new();
    let release = resume.clone();
    let (started, mut pid_received) = mpsc::unbounded_channel();
    install(
        &thread,
        move |_, context| {
            let started = started.clone();
            let resume = resume.clone();
            async move {
                let tasks = context.tasks.unwrap();
                let receipt = tasks
                    .spawn_nested("probe_process".into(), OpaquePayload::text("launch"))
                    .await
                    .map_err(ToolError::new)?;
                let deadline = tokio::time::Instant::now() + Duration::from_millis(20);
                started.send(receipt.id.clone()).unwrap();
                let result = tasks
                    .wait_terminal(&receipt.id, Some("workspace"), Some(deadline))
                    .await
                    .map_err(ToolError::new)?;
                let ProcessWait::TimedOut(process) = result else {
                    panic!("physical process was held: {result:?}")
                };
                assert_eq!(process.id, receipt.id);
                assert!(!process.cancel_requested);
                // Hold the program past expiry to check that implicit reminders resume.
                resume.cancelled().await;
                Ok(ToolOutput::json(
                    json!({"output": "wait expired", "error": null}),
                ))
            }
        },
        vec![
            ProbeProcess {
                started: process_started.clone(),
                finish: process_finish.clone(),
            }
            .registration(),
        ],
    )
    .await;
    let running = run(&thread);
    next_step(&mut steps)
        .await
        .respond
        .send(vec![call(
            "waiter",
            "run_code",
            json!({"code":"wait", "wakeIntervalMs": 10, "idle": explicit, "defaultIdle": !explicit}),
        )])
        .unwrap();
    let pid = tokio::time::timeout(Duration::from_secs(1), pid_received.recv())
        .await
        .unwrap()
        .unwrap();
    tokio::time::timeout(Duration::from_secs(1), process_started.cancelled())
        .await
        .expect("process author started");
    waiting(&thread).await;
    tokio::time::advance(Duration::from_millis(10)).await;
    if !explicit {
        tokio::task::yield_now().await;
        assert_no_step(&mut steps);
    }
    let reminder = next_step(&mut steps).await;
    let tick = &reports(&reminder.request.context)[0];
    assert_eq!(tick["event"], "task_tick");
    assert_eq!(tick["activeTools"][0]["pid"], pid);
    if explicit {
        assert_eq!(tick["activeTools"][0]["alreadyWaiting"], true);
    } else {
        // The first default reminder follows the timed wait plus a fresh idle interval.
        assert!(tick["elapsedMs"].as_u64().unwrap() >= 30, "{tick}");
        assert!(tick["activeTools"][0].get("alreadyWaiting").is_none());
    }
    reminder.respond.send(vec![]).unwrap();
    waiting(&thread).await;
    release.cancel();
    if explicit {
        tokio::time::advance(Duration::from_millis(9)).await;
        assert_no_step(&mut steps);
        tokio::time::advance(Duration::from_millis(1)).await;
    }
    let second = next_step(&mut steps).await;
    let program_delivery = reports(&second.request.context);
    assert_eq!(program_delivery.len(), 2);
    assert_eq!(program_delivery[1]["id"], "task:waiter");
    assert_eq!(program_delivery[1]["status"], "succeeded");
    assert!(
        program_delivery[1]["output"]
            .as_str()
            .unwrap()
            .contains("wait expired")
    );
    let process = &thread.snapshot().tasks[&pid];
    assert_eq!(process.kind, task::TaskKind::Process);
    assert_eq!(process.lifetime_owner, task::LifetimeOwner::Thread);
    assert_eq!(process.status, task::TaskStatus::Running);
    assert!(!process.cancel_requested);

    process_finish.cancel();
    observe(&thread, |snapshot| {
        snapshot
            .inbox
            .iter()
            .any(|record| record.message.source_id == pid)
    })
    .await;
    assert_no_step(&mut steps);
    second.respond.send(vec![]).unwrap();
    let third = next_step(&mut steps).await;
    let delivered = reports(&third.request.context);
    assert_eq!(delivered.len(), 3);
    assert_eq!(delivered[2]["id"], pid);
    assert_eq!(delivered[2]["kind"], "process");
    assert_eq!(delivered[2]["status"], "succeeded");
    third.respond.send(vec![]).unwrap();
    assert_eq!(complete(running).await.model_steps, 4);
    assert_no_step(&mut steps);
    thread.close().await.unwrap();
}

#[tokio::test(start_paused = true)]
async fn later_program_can_wait_for_an_existing_process_without_an_extra_default_tick() {
    let (thread, mut steps) = model_thread();
    let finish = CancellationToken::new();
    let (started, mut pid) = mpsc::unbounded_channel();
    install(
        &thread,
        move |input, context| {
            let started = started.clone();
            async move {
                let input: Value = serde_json::from_str(input.content()).unwrap();
                let tasks = context.tasks.unwrap();
                if let Some(pid) = input["pid"].as_str() {
                    let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
                    let ProcessWait::Terminal(result) = tasks
                        .wait_terminal(pid, None, Some(deadline))
                        .await
                        .unwrap()
                    else {
                        panic!("process wait expired")
                    };
                    result.observed().await.unwrap();
                } else {
                    let receipt = tasks
                        .spawn_nested("probe_process".into(), OpaquePayload::text("launch"))
                        .await
                        .unwrap();
                    started.send(receipt.id).unwrap();
                }
                Ok(ToolOutput::json(json!({"output": "ok", "error": null})))
            }
        },
        vec![
            ProbeProcess {
                started: CancellationToken::new(),
                finish: finish.clone(),
            }
            .registration(),
        ],
    )
    .await;
    let running = run(&thread);
    next_step(&mut steps)
        .await
        .respond
        .send(vec![call("launch", "run_code", json!({"code":"start"}))])
        .unwrap();
    let pid = pid.recv().await.unwrap();
    next_step(&mut steps)
        .await
        .respond
        .send(vec![call(
            "observe",
            "run_code",
            json!({"code":"wait","pid":pid, "wakeIntervalMs":10, "defaultIdle":true}),
        )])
        .unwrap();
    waiting(&thread).await;
    tokio::time::advance(Duration::from_millis(30)).await;
    finish.cancel();
    let done = next_step(&mut steps).await;
    let delivered = reports(&done.request.context);
    assert_eq!(delivered.len(), 2);
    assert_eq!(delivered[1]["id"], "task:observe");
    assert_eq!(delivered[1]["status"], "succeeded");
    done.respond.send(vec![]).unwrap();
    assert_eq!(complete(running).await.model_steps, 3);
    thread.close().await.unwrap();
}

#[tokio::test(start_paused = true)]
async fn process_completed_before_registration_of_wait_is_observed_without_extra_notice() {
    let (thread, mut steps) = model_thread();
    let finish_process = CancellationToken::new();
    let begin_wait = CancellationToken::new();
    let observed = CancellationToken::new();
    let finish_program = CancellationToken::new();
    let (pid, mut handle) = mpsc::unbounded_channel();
    install(
        &thread,
        {
            let begin_wait = begin_wait.clone();
            let observed = observed.clone();
            let finish_program = finish_program.clone();
            move |_, context| {
                let begin_wait = begin_wait.clone();
                let observed = observed.clone();
                let finish_program = finish_program.clone();
                let pid = pid.clone();
                async move {
                    let tasks = context.tasks.unwrap();
                    let receipt = tasks
                        .spawn_nested("probe_process".into(), OpaquePayload::text("launch"))
                        .await
                        .map_err(ToolError::new)?;
                    pid.send(receipt.id.clone()).unwrap();
                    begin_wait.cancelled().await;
                    let ProcessWait::Terminal(observation) = tasks
                        .wait_terminal(&receipt.id, None, None)
                        .await
                        .map_err(ToolError::new)?
                    else {
                        panic!("no deadline")
                    };
                    let data = observation.delivery().output.data().unwrap().clone();
                    observation.observed().await.map_err(ToolError::new)?;
                    observed.cancel();
                    finish_program.cancelled().await;
                    Ok(ToolOutput::json(json!({"output": data, "error": null})))
                }
            }
        },
        vec![
            ProbeProcess {
                started: CancellationToken::new(),
                finish: finish_process.clone(),
            }
            .registration(),
        ],
    )
    .await;
    let running = run(&thread);
    next_step(&mut steps)
        .await
        .respond
        .send(vec![call(
            "observer",
            "run_code",
            json!({"code":"observe", "wakeIntervalMs": -1}),
        )])
        .unwrap();
    let pid = tokio::time::timeout(Duration::from_secs(1), handle.recv())
        .await
        .unwrap()
        .unwrap();
    finish_process.cancel();
    let committed = tokio::time::timeout(
        Duration::from_secs(1),
        thread.wait_task(&pid, CancellationToken::new()),
    )
    .await
    .unwrap()
    .unwrap();
    assert!(matches!(committed.outcome, ToolOutcome::Succeeded));
    assert_no_step(&mut steps);
    assert!(thread.snapshot().inbox.is_empty());
    waiting(&thread).await;
    let mut current_dirty = thread.subscribe_current_dirty();
    let pending_cut = thread
        .capture_current(CancellationToken::new())
        .await
        .unwrap();
    assert_eq!(
        *current_dirty.borrow_and_update(),
        pending_cut.snapshot_revision
    );
    begin_wait.cancel();
    tokio::time::timeout(Duration::from_secs(1), observed.cancelled())
        .await
        .unwrap();
    assert!(
        current_dirty.has_changed().unwrap(),
        "the observed notice must mark Current dirty before acknowledging Lua"
    );
    let observed_cut = thread
        .capture_current(CancellationToken::new())
        .await
        .unwrap();
    assert!(observed_cut.snapshot_revision > pending_cut.snapshot_revision);
    assert_no_step(&mut steps);
    assert_eq!(
        thread.snapshot().tasks["task:observer"].status,
        task::TaskStatus::Running
    );

    for (cut, expects_process_notice) in [(pending_cut, true), (observed_cut, false)] {
        let bytes = serde_json::to_vec(&cut).unwrap();
        let saved: current::ThreadCurrent = serde_json::from_slice(&bytes).unwrap();
        let restored = saved.activate_paused("native").unwrap();
        assert_eq!(
            restored
                .state
                .inbox
                .iter()
                .any(|record| record.message.source_id == pid),
            expects_process_notice
        );
        assert_eq!(
            restored.state.tasks["task:observer"].status,
            task::TaskStatus::Interrupted
        );
    }
    finish_program.cancel();

    let second = next_step(&mut steps).await;
    let delivered = reports(&second.request.context);
    assert_eq!(delivered.len(), 1);
    assert_eq!(delivered[0]["id"], "task:observer");
    assert!(
        delivered[0]["output"]
            .as_str()
            .unwrap()
            .contains("exitCode")
    );
    second.respond.send(vec![]).unwrap();
    assert_eq!(complete(running).await.model_steps, 2);
    assert_no_step(&mut steps);
    thread.close().await.unwrap();
}

#[tokio::test(start_paused = true)]
async fn ephemeral_wait_delivers_its_receipt_with_the_next_inbox_event_and_cancels_timer() {
    for event_already_ready in [false, true] {
        let (thread, mut steps) = model_thread();
        install_idle_controls(&thread).await;
        let running = run(&thread);
        let first = next_step(&mut steps).await;
        let send_event = || async {
            thread
                .send_message_and_resume(
                    inbox::ThreadMessage {
                        id: "wake".into(),
                        source_id: "peer".into(),
                        kind: crate::context::AgentMessageKind::Report,
                        payload: OpaquePayload::text("external event"),
                        context: vec![ContextContent::Text {
                            text: r#"{"event":"external"}"#.into(),
                        }],
                    },
                    input::InputDriverOptions {
                        max_model_steps: ModelStepLimit::Unlimited,
                    },
                )
                .await
                .unwrap()
        };
        let ready_sequence = if event_already_ready {
            Some(send_event().await)
        } else {
            None
        };
        first
            .respond
            .send(vec![call("wait", "wait", json!({"delayMs": 600_000}))])
            .unwrap();
        let sequence = match ready_sequence {
            Some(sequence) => sequence,
            None => {
                let parked = waiting(&thread).await;
                assert_no_step(&mut steps);
                assert!(!running.is_finished());
                assert_eq!(parked.consumed_messages, 0);
                tokio::time::advance(Duration::from_secs(120)).await;
                assert_no_step(&mut steps);
                send_event().await
            }
        };
        let second = next_step(&mut steps).await;
        assert_eq!(
            reports(&second.request.context),
            [json!({"event": "external"})]
        );
        let receipt = second
            .request
            .context
            .records
            .iter()
            .find(|record| {
                matches!(&record.source, ContextSource::ToolResult { call_id, tool_id }
                if call_id == "wait" && tool_id == "wait")
            })
            .expect("paired wait receipt");
        let [ContextContent::Text { text }] = receipt.content.as_slice() else {
            panic!("wait receipt must contain exactly one text item");
        };
        assert_eq!(
            serde_json::from_str::<Value>(text).expect("wait receipt should be JSON"),
            json!({"delayMs":600000,"status":"timer_scheduled"})
        );
        second.respond.send(vec![]).unwrap();
        assert_eq!(complete(running).await.model_steps, 2);
        assert_eq!(thread.snapshot().consumed_messages, sequence);
        tokio::time::advance(Duration::from_secs(600)).await;
        assert_no_step(&mut steps);
        thread.close().await.unwrap();
    }
}

#[tokio::test(start_paused = true)]
async fn passive_receipts_in_a_batch_allow_an_active_receipt_to_wake_once() {
    let (thread, mut steps) = model_thread();
    install_idle_controls(&thread).await;
    let running = run(&thread);
    next_step(&mut steps)
        .await
        .respond
        .send(vec![
            call("wait-first", "wait", json!({"delayMs": 60_000})),
            call("list", "task", json!({"op": "list"})),
            call("wait-last", "wait", json!({"delayMs": 60_000})),
        ])
        .unwrap();
    let resumed = next_step(&mut steps).await;
    let paired = resumed
        .request
        .context
        .records
        .iter()
        .filter_map(|record| {
            let ContextSource::ToolResult { call_id, tool_id } = &record.source else {
                return None;
            };
            let [ContextContent::Text { text }] = record.content.as_slice() else {
                panic!("malformed task receipt");
            };
            Some((
                call_id.as_str(),
                tool_id.as_str(),
                serde_json::from_str::<Value>(text).unwrap(),
            ))
        })
        .collect::<Vec<_>>();
    assert_eq!(
        paired
            .iter()
            .map(|(id, tool, _)| (*id, *tool))
            .collect::<Vec<_>>(),
        [
            ("wait-first", "wait"),
            ("list", "task"),
            ("wait-last", "wait")
        ]
    );
    assert_eq!(
        paired[0].2,
        json!({"delayMs": 60_000, "status": "timer_scheduled"})
    );
    assert_eq!(paired[1].2, json!({"tasks": [], "nextCursor": null}));
    assert_eq!(paired[2].2, paired[0].2);
    assert_eq!(thread.snapshot().consumed_messages, 0);
    assert_no_step(&mut steps);
    resumed.respond.send(vec![]).unwrap();
    assert_eq!(complete(running).await.model_steps, 2);
    tokio::time::advance(Duration::from_secs(60)).await;
    assert_no_step(&mut steps);
    thread.close().await.unwrap();
}

async fn ask_colour(context: CallContext) -> Result<ToolCompletion, ThreadError> {
    context
        .tasks
        .unwrap()
        .call_nested(
            "request_user_input".into(),
            OpaquePayload::new(
                "application/json",
                1,
                r#"{"questions":[{"id":"colour","header":"Colour","question":"Which colour?"}]}"#,
            )
            .unwrap(),
            context.cancellation,
        )
        .await
}

async fn pending_question(thread: &AgentHost) -> interactions::InteractionRecord {
    observe(thread, |snapshot| {
        snapshot
            .interactions
            .values()
            .any(|record| record.state == interactions::InteractionState::Pending)
    })
    .await
    .interactions
    .values()
    .next()
    .unwrap()
    .clone()
}

#[tokio::test(start_paused = true)]
async fn interaction_pauses_program_clocks_until_the_original_program_resumes() {
    use interactions::{InteractionResolution, InteractionResponse, InteractionState};
    let (thread, mut steps) = model_thread();
    let ask = CancellationToken::new();
    let finish = CancellationToken::new();
    let (answered, mut answers) = mpsc::unbounded_channel();
    install(
        &thread,
        {
            let ask = ask.clone();
            let finish = finish.clone();
            move |_, context| {
                let ask = ask.clone();
                let finish = finish.clone();
                let answered = answered.clone();
                async move {
                    ask.cancelled().await;
                    let completion = ask_colour(context).await.map_err(ToolError::new)?;
                    assert!(matches!(completion.outcome(), ToolOutcome::Succeeded));
                    let data = completion.output().unwrap().data().unwrap().clone();
                    answered.send(data.clone()).unwrap();
                    finish.cancelled().await;
                    Ok(ToolOutput::json(json!({"output": data, "error": null})))
                }
            }
        },
        vec![crate::control::request_user_input::register().unwrap()],
    )
    .await;
    let running = run(&thread);
    next_step(&mut steps)
        .await
        .respond
        .send(vec![call(
            "questions",
            "run_code",
            json!({"code":"ask", "wakeIntervalMs": 1_000, "timeoutMs": 2_000}),
        )])
        .unwrap();
    waiting(&thread).await;
    tokio::time::advance(Duration::from_millis(250)).await;
    ask.cancel();
    let pending = pending_question(&thread).await;
    tokio::time::advance(Duration::from_secs(10)).await;
    tokio::task::yield_now().await;
    assert_no_step(&mut steps);
    assert_eq!(
        thread.snapshot().tasks["task:questions"].status,
        task::TaskStatus::Running
    );
    let answer = json!({"answers": {"colour": "green"}});
    let resolved = thread
        .resolve_interaction(InteractionResolution {
            continuation: Some(input::ThreadInput {
                id: "legacy-answer-input".into(),
                purpose: input::InputPurpose::Message,
                payload: OpaquePayload::text("legacy continuation"),
                context: vec![],
            }),
            id: pending.request.id.clone(),
            expected_revision: pending.revision,
            response: InteractionResponse {
                payload: OpaquePayload::new("application/json", 1, answer.to_string()).unwrap(),
                context: vec![],
            },
            mutations: vec![],
        })
        .await
        .unwrap();
    assert!(matches!(resolved.state, InteractionState::Resolved(_)));
    assert!(resolved.continuation_id.is_none());
    assert_eq!(
        tokio::time::timeout(Duration::from_secs(1), answers.recv())
            .await
            .unwrap(),
        Some(answer)
    );
    assert_no_step(&mut steps);
    assert!(thread.snapshot().inputs.is_empty());

    let resumed_at = tokio::time::Instant::now();
    tokio::time::advance(Duration::from_millis(749)).await;
    assert_no_step(&mut steps);
    let (tick, ()) = tokio::join!(
        next_step(&mut steps),
        tokio::time::advance(Duration::from_millis(1))
    );
    assert_eq!(resumed_at.elapsed(), Duration::from_millis(750));
    let delivered = reports(&tick.request.context);
    assert_eq!(delivered.len(), 1);
    assert_eq!(delivered[0]["event"], "task_tick");
    assert_eq!(delivered[0]["id"], "task:questions");
    tick.respond.send(vec![]).unwrap();

    finish.cancel();
    let terminal = next_step(&mut steps).await;
    let delivered = reports(&terminal.request.context);
    assert_eq!(delivered.len(), 2);
    assert_eq!(delivered[1]["event"], "task_completed");
    assert_eq!(delivered[1]["id"], "task:questions");
    assert!(delivered[1]["output"].as_str().unwrap().contains("green"));
    terminal.respond.send(vec![]).unwrap();
    assert_eq!(complete(running).await.model_steps, 3);
    thread.close().await.unwrap();
}

#[tokio::test(start_paused = true)]
async fn interaction_during_model_preparation_preserves_inbox_until_answer() {
    interaction_during_model_preparation(None, false, false).await;
}

#[tokio::test(start_paused = true)]
async fn interaction_during_model_preparation_preserves_provider_error() {
    interaction_during_model_preparation(
        Some(crate::model::ModelFailureKind::Unavailable),
        false,
        false,
    )
    .await;
}

#[tokio::test(start_paused = true)]
async fn interaction_during_model_preparation_defers_context_limit_recovery() {
    for hold_admitted_compaction in [false, true] {
        interaction_during_model_preparation(
            Some(crate::model::ModelFailureKind::ContextLimit),
            hold_admitted_compaction,
            false,
        )
        .await;
    }
}

#[tokio::test(start_paused = true)]
async fn answered_interaction_invalidates_a_provider_request_still_in_preparation() {
    interaction_during_model_preparation(None, false, true).await;
}

async fn interaction_during_model_preparation(
    failure_kind: Option<crate::model::ModelFailureKind>,
    hold_admitted_compaction: bool,
    answer_while_preparing: bool,
) {
    use context_preparation::{
        ContextPreparation, ContextPreparationHook, ContextPreparationRequest, ContextPreparer,
    };
    use extensions::{ExtensionInputs, ExtensionMutation};
    use interactions::{InteractionResolution, InteractionResponse};

    const CONFIRMATION: &str = "confirmation";
    #[derive(Debug)]
    struct CompactionGate {
        dispatched: mpsc::UnboundedSender<String>,
        finish: CancellationToken,
    }

    #[derive(Debug)]
    struct ProjectConfirmation(Option<CompactionGate>);

    impl ContextPreparationHook for ProjectConfirmation {
        async fn before_step(&self, request: ContextPreparationRequest) -> ContextPreparation {
            if request.force_compaction
                && let Some(gate) = &self.0
            {
                let (attempt_id, _) = request.enter_model_compacting().await.unwrap();
                gate.dispatched.send(attempt_id).unwrap();
                gate.finish.cancelled().await;
            }
            let replacement = request.force_compaction.then(|| ReplaceContext {
                expected_revision: request.committed_context.revision,
                reason: ContextReplacementReason::Compaction,
                records: request
                    .committed_context
                    .records
                    .iter()
                    .filter(|record| record.source == ContextSource::User)
                    .cloned()
                    .collect(),
            });
            ContextPreparation::Prepared {
                inputs: ExtensionInputs::capture(&request.extensions, &[CONFIRMATION]),
                instruction_binding: None,
                rejected_mutations: vec![],
                replacement,
                facts: vec![RuntimeFact {
                    source_id: CONFIRMATION.into(),
                    content: vec![ContextContent::Text {
                        text: request.extensions[CONFIRMATION].payload.content().into(),
                    }],
                }],
                mutations: vec![],
                excluded_tool_ids: vec![],
            }
        }
    }

    struct PreparationGate {
        entered: oneshot::Sender<String>,
        release: oneshot::Receiver<Result<(), ModelError>>,
    }

    struct HeldPreparation {
        model: ScriptedModel,
        calls: usize,
        gate: Option<PreparationGate>,
    }
    impl ModelSession for HeldPreparation {
        async fn prepare(
            &mut self,
            request: ModelRequest,
        ) -> Result<PreparedModelCall, ModelError> {
            self.calls += 1;
            if self.calls == 2 {
                let attempt_id = request.attempt_id.clone();
                let prepared = self.model.prepare(request).await?;
                let PreparationGate { entered, release } = self.gate.take().unwrap();
                entered.send(attempt_id).unwrap();
                release.await.unwrap()?;
                Ok(prepared)
            } else {
                self.model.prepare(request).await
            }
        }

        async fn close(&mut self) -> Result<(), ModelError> {
            Ok(())
        }
    }

    let (model_steps, mut steps) = mpsc::unbounded_channel();
    let (entered, preparing) = oneshot::channel();
    let (release, released) = oneshot::channel();
    let thread = AgentHost::start(
        "preparation-race".into(),
        DynModelSession::new(HeldPreparation {
            model: ScriptedModel(model_steps),
            calls: 0,
            gate: Some(PreparationGate {
                entered,
                release: released,
            }),
        }),
    )
    .unwrap();
    let extensions = thread
        .mutate_extensions(vec![ExtensionMutation::Put {
            id: CONFIRMATION.into(),
            expected_revision: None,
            payload: OpaquePayload::text("awaiting confirmation"),
        }])
        .await
        .unwrap();
    let (dispatched, mut compactions) = mpsc::unbounded_channel();
    let finish_compaction = CancellationToken::new();
    thread
        .set_context_preparation(Some(ContextPreparer::new(ProjectConfirmation(
            hold_admitted_compaction.then_some(CompactionGate {
                dispatched,
                finish: finish_compaction.clone(),
            }),
        ))))
        .await
        .unwrap();
    let ask = CancellationToken::new();
    let finish_first = CancellationToken::new();
    let finish_sibling = CancellationToken::new();
    let finish_asking = CancellationToken::new();
    let (answered, mut answers) = mpsc::unbounded_channel();
    install(
        &thread,
        {
            let ask = ask.clone();
            let finish_first = finish_first.clone();
            let finish_sibling = finish_sibling.clone();
            let finish_asking = finish_asking.clone();
            move |input, context| {
                let ask = ask.clone();
                let finish_first = finish_first.clone();
                let finish_sibling = finish_sibling.clone();
                let finish_asking = finish_asking.clone();
                let answered = answered.clone();
                async move {
                    let input: Value = serde_json::from_str(input.content()).unwrap();
                    match input["code"].as_str().unwrap() {
                        "first" => finish_first.cancelled().await,
                        "sibling" => finish_sibling.cancelled().await,
                        "ask" => {
                            ask.cancelled().await;
                            let completion = ask_colour(context).await.map_err(ToolError::new)?;
                            if !matches!(completion.outcome(), ToolOutcome::Succeeded) {
                                return Err(ToolError::new(ThreadError::Cancelled));
                            }
                            let data = completion.output().unwrap().data().unwrap().clone();
                            answered.send(data).unwrap();
                            finish_asking.cancelled().await;
                        }
                        code => panic!("unexpected Program {code}"),
                    }
                    Ok(ToolOutput::json(json!({"output": "done", "error": null})))
                }
            }
        },
        vec![crate::control::request_user_input::register().unwrap()],
    )
    .await;
    let running = run(&thread);
    next_step(&mut steps)
        .await
        .respond
        .send(
            ["ask", "sibling", "first"]
                .into_iter()
                .map(|code| {
                    call(
                        code,
                        "run_code",
                        json!({"code": code, "wakeIntervalMs": if code == "first" { 1_000 } else { -1 }}),
                    )
                })
                .collect(),
        )
        .unwrap();
    waiting(&thread).await;
    tokio::time::advance(Duration::from_secs(1)).await;
    let prepared_attempt = tokio::time::timeout(Duration::from_secs(1), preparing)
        .await
        .unwrap()
        .unwrap();
    let failure = failure_kind.map(|kind| ModelError {
        kind,
        context_recovery: None,
        details: None,
        usage: Default::default(),
        source: Some(Box::new(std::io::Error::other(
            "provider preparation refused",
        ))),
    });
    let release_preparation = if hold_admitted_compaction {
        release.send(Err(failure.unwrap())).unwrap();
        let admitted = tokio::time::timeout(Duration::from_secs(1), compactions.recv())
            .await
            .expect("capacity recovery reaches compaction admission")
            .unwrap();
        assert!(!admitted.is_empty());
        None
    } else {
        Some((release, failure.map_or(Ok(()), Err)))
    };
    ask.cancel();
    let pending = pending_question(&thread).await;
    finish_first.cancel();
    observe(&thread, |snapshot| {
        snapshot.tasks["task:first"].status == task::TaskStatus::Succeeded
    })
    .await;
    finish_sibling.cancel();
    let buffered = observe(&thread, |snapshot| {
        snapshot.tasks["task:sibling"].status == task::TaskStatus::Succeeded
    })
    .await;
    assert_eq!(buffered.consumed_messages, 0);
    assert_eq!(buffered.wake_messages_through, 3);
    assert_eq!(
        buffered.model_execution,
        Some(if hold_admitted_compaction {
            ModelExecutionPhase::CompactingContext
        } else {
            ModelExecutionPhase::PreparingRequest
        })
    );
    let switched = if failure_kind.is_none() && !answer_while_preparing {
        let (steps, received) = mpsc::unbounded_channel();
        let mut update = RuntimeBundle::model_only(
            &thread,
            &thread.snapshot(),
            RuntimeModel::new(
                "confirmed-route".into(),
                crate::model::ModelFactory::new(ScriptedModel(steps)),
                Some(ContextPreparer::new(ProjectConfirmation(None))),
            ),
        );
        update.wait_for_model_before_input = true;
        Some((thread.apply_runtime_update(update).await.unwrap(), received))
    } else {
        None
    };
    let answer = json!({"answers": {"colour": "green"}});
    let respond = || {
        thread.resolve_interaction(InteractionResolution {
            continuation: None,
            id: pending.request.id.clone(),
            expected_revision: pending.revision,
            response: InteractionResponse {
                payload: OpaquePayload::new("application/json", 1, answer.to_string()).unwrap(),
                context: vec![],
            },
            mutations: vec![ExtensionMutation::Put {
                id: CONFIRMATION.into(),
                expected_revision: Some(extensions[CONFIRMATION].revision),
                payload: OpaquePayload::text("confirmed"),
            }],
        })
    };
    if answer_while_preparing {
        respond().await.unwrap();
        assert_eq!(thread.snapshot().consumed_messages, 0);
        assert_no_step(&mut steps);
    }
    if let Some((release, result)) = release_preparation {
        release.send(result).unwrap();
    } else {
        finish_compaction.cancel();
    }
    if failure_kind == Some(crate::model::ModelFailureKind::Unavailable) {
        let result = tokio::time::timeout(Duration::from_secs(1), running)
            .await
            .expect("provider preparation failure must settle without an answer")
            .unwrap();
        let Err(ThreadError::Model(error)) = result else {
            panic!("expected the original provider failure, got {result:?}");
        };
        assert_eq!(error.kind, crate::model::ModelFailureKind::Unavailable);
        assert_eq!(
            error.source.as_ref().unwrap().to_string(),
            "provider preparation refused"
        );
        assert_eq!(thread.snapshot().consumed_messages, 0);
        assert_no_step(&mut steps);
        thread.close().await.unwrap();
        return;
    }
    if !answer_while_preparing {
        let deferred = observe(&thread, |snapshot| snapshot.model_execution.is_none()).await;
        assert!(deferred.active_context_compaction.is_none());
        assert_eq!(deferred.consumed_messages, 0);
        if hold_admitted_compaction {
            assert!(deferred.context.revision > buffered.context.revision);
        }
        if let Some((installed, routed_steps)) = switched {
            tokio::time::timeout(Duration::from_secs(1), installed.installed())
                .await
                .expect("deferred provider call released the previous route")
                .unwrap();
            assert!(matches!(
                steps.try_recv(),
                Err(mpsc::error::TryRecvError::Empty | mpsc::error::TryRecvError::Disconnected)
            ));
            steps = routed_steps;
        }
        assert_no_step(&mut steps);

        respond().await.unwrap();
    }
    assert_eq!(
        tokio::time::timeout(Duration::from_secs(1), answers.recv())
            .await
            .unwrap()
            .unwrap(),
        answer
    );
    let resumed = next_step(&mut steps).await;
    assert_eq!(resumed.request.attempt_id, prepared_attempt);
    let confirmation = resumed.request.context.records.iter().rfind(|record| {
        matches!(&record.source, ContextSource::RuntimeFact { source_id } if source_id == CONFIRMATION)
    }).expect("confirmation fact projected by before_step");
    assert_eq!(
        confirmation.content,
        vec![ContextContent::Text {
            text: "confirmed".into()
        }]
    );
    if failure_kind == Some(crate::model::ModelFailureKind::ContextLimit) {
        assert!(
            !resumed
                .request
                .context
                .records
                .iter()
                .any(|record| record.source == ContextSource::Assistant)
        );
        assert!(
            thread
                .effects()
                .await
                .unwrap()
                .iter()
                .flat_map(|effect| effect.context_compactions.iter())
                .any(|event| matches!(
                    event,
                    ContextCompactionEvent::Finished {
                        outcome: ContextCompactionOutcome::Changed { .. },
                        ..
                    }
                ))
        );
    } else {
        assert_eq!(receipts(&resumed.request.context).len(), 3);
    }
    let reports = reports(&resumed.request.context);
    assert_eq!(
        reports
            .iter()
            .map(|event| event["id"].as_str().unwrap())
            .collect::<Vec<_>>(),
        ["task:first", "task:sibling"]
    );
    assert_eq!(
        thread.snapshot().consumed_messages,
        buffered.wake_messages_through
    );
    resumed.respond.send(vec![]).unwrap();
    finish_asking.cancel();
    next_step(&mut steps).await.respond.send(vec![]).unwrap();
    assert_eq!(complete(running).await.model_steps, 3);
    assert_no_step(&mut steps);
    if hold_admitted_compaction {
        assert!(matches!(
            compactions.try_recv(),
            Err(mpsc::error::TryRecvError::Empty)
        ));
        let effects = thread.effects().await.unwrap();
        let events = effects
            .iter()
            .flat_map(|effect| effect.context_compactions.iter())
            .collect::<Vec<_>>();
        assert!(matches!(events.as_slice(), [
            ContextCompactionEvent::Started { operation_id: started, .. },
            ContextCompactionEvent::Finished { operation_id: finished, outcome: ContextCompactionOutcome::Changed { .. } },
        ] if started == finished));
    }
    thread.close().await.unwrap();
}

#[tokio::test(start_paused = true)]
async fn interaction_deferral_keeps_the_preparation_conflict_budget() {
    use context_preparation::{
        ContextPreparation, ContextPreparationHook, ContextPreparationRequest, ContextPreparer,
    };
    use extensions::{ExtensionInputs, ExtensionMutation};
    use interactions::{InteractionResolution, InteractionResponse};

    const INPUT: &str = "projection-input";

    #[derive(Debug)]
    struct HeldProjection(mpsc::UnboundedSender<(String, oneshot::Sender<()>)>);

    impl ContextPreparationHook for HeldProjection {
        async fn before_step(&self, request: ContextPreparationRequest) -> ContextPreparation {
            if request.committed_context.records.is_empty() {
                return ContextPreparation::Unchanged;
            }
            let (release, released) = oneshot::channel();
            self.0.send((request.model.attempt_id, release)).unwrap();
            released.await.unwrap();
            ContextPreparation::Prepared {
                inputs: ExtensionInputs::capture(&request.extensions, &[INPUT]),
                instruction_binding: None,
                rejected_mutations: vec![],
                replacement: None,
                facts: vec![RuntimeFact {
                    source_id: INPUT.into(),
                    content: vec![ContextContent::Text {
                        text: request.extensions[INPUT].payload.content().into(),
                    }],
                }],
                mutations: vec![],
                excluded_tool_ids: vec![],
            }
        }
    }

    for defer_first_refresh in [false, true] {
        let (thread, mut steps) = model_thread();
        let update = |revision, value| {
            vec![ExtensionMutation::Put {
                id: INPUT.into(),
                expected_revision: revision,
                payload: OpaquePayload::text(value),
            }]
        };
        let initial = thread
            .mutate_extensions(update(None, "first"))
            .await
            .unwrap();
        let (entered, mut preparations) = mpsc::unbounded_channel();
        thread
            .set_context_preparation(Some(ContextPreparer::new(HeldProjection(entered))))
            .await
            .unwrap();
        let ask = CancellationToken::new();
        install(
            &thread,
            {
                let ask = ask.clone();
                move |_, context| {
                    let ask = ask.clone();
                    async move {
                        let cancellation = context.cancellation.clone();
                        ask.cancelled().await;
                        ask_colour(context).await.map_err(ToolError::new)?;
                        cancellation.cancelled().await;
                        Err(ToolError::new(ThreadError::Cancelled))
                    }
                }
            },
            vec![crate::control::request_user_input::register().unwrap()],
        )
        .await;

        let mut running = run(&thread);
        next_step(&mut steps)
            .await
            .respond
            .send(vec![call(
                "questions",
                "run_code",
                json!({"code": "ask", "wakeIntervalMs": 1_000}),
            )])
            .unwrap();
        waiting(&thread).await;
        tokio::time::advance(Duration::from_secs(1)).await;
        let (attempt_id, release) =
            tokio::time::timeout(Duration::from_secs(1), preparations.recv())
                .await
                .unwrap()
                .unwrap();
        let revised = thread
            .mutate_extensions(update(Some(initial[INPUT].revision), "second"))
            .await
            .unwrap();
        let pending = if defer_first_refresh {
            ask.cancel();
            let pending = pending_question(&thread).await;
            release.send(()).unwrap();
            pending
        } else {
            release.send(()).unwrap();
            let (refreshed, release) =
                tokio::time::timeout(Duration::from_secs(1), preparations.recv())
                    .await
                    .unwrap()
                    .unwrap();
            assert_eq!(refreshed, attempt_id);
            ask.cancel();
            let pending = pending_question(&thread).await;
            release.send(()).unwrap();
            pending
        };
        let deferred = observe(&thread, |snapshot| snapshot.model_execution.is_none()).await;
        assert_eq!(deferred.consumed_messages, 0);
        assert_eq!(deferred.wake_messages_through, 1);
        assert_no_step(&mut steps);
        thread
            .resolve_interaction(InteractionResolution {
                continuation: None,
                id: pending.request.id,
                expected_revision: pending.revision,
                response: InteractionResponse {
                    payload: OpaquePayload::new(
                        "application/json",
                        1,
                        r#"{"answers":{"colour":"green"}}"#.to_owned(),
                    )
                    .unwrap(),
                    context: vec![],
                },
                mutations: vec![],
            })
            .await
            .unwrap();
        let (resumed, release) = tokio::time::timeout(Duration::from_secs(1), preparations.recv())
            .await
            .unwrap()
            .unwrap();
        assert_eq!(resumed, attempt_id);
        let actual = thread
            .mutate_extensions(update(Some(revised[INPUT].revision), "third"))
            .await
            .unwrap();
        release.send(()).unwrap();
        let result = tokio::time::timeout(Duration::from_secs(1), async {
            tokio::select! {
                next = preparations.recv() => panic!("the same attempt received an extra refresh after its second conflict: {next:?}"),
                result = &mut running => result.unwrap(),
            }
        }).await.unwrap();
        assert!(
            matches!(result, Err(ThreadError::ExtensionConflict { id, expected, actual: revision })
            if id == INPUT && expected == Some(revised[INPUT].revision) && revision == Some(actual[INPUT].revision))
        );
        assert_eq!(thread.snapshot().consumed_messages, 0);
        let effects = thread.effects().await.unwrap();
        let dispatched = effects
            .iter()
            .filter_map(|effect| effect.attempt.as_ref())
            .filter(|attempt| matches!(attempt.outcome, AttemptOutcome::Running))
            .count();
        assert_eq!(dispatched, 1);
        assert_no_step(&mut steps);
        thread.close().await.unwrap();
    }
}

#[tokio::test]
async fn an_auxiliary_output_refusal_fails_the_turn_and_retains_its_accepted_member() {
    use context_preparation::{
        ContextPreparation, ContextPreparationHook, ContextPreparationRequest, ContextPreparer,
    };

    #[derive(Debug)]
    struct OverBudget;

    impl ContextPreparationHook for OverBudget {
        async fn before_step(&self, request: ContextPreparationRequest) -> ContextPreparation {
            let (_, members) = request.enter_model_compacting().await.unwrap();
            // A retained member uses its logical size once even when the history
            // handoff also holds the payload. Three quarters of the budget must fit.
            let limit = cold::MAX_OPERATION_OUTPUT_BYTES as usize;
            members
                .submit(
                    0,
                    "retained".into(),
                    OpaquePayload::text("x".repeat(limit / 4 * 3)),
                    None,
                )
                .await
                .unwrap();
            let refused = members
                .submit(
                    0,
                    "refused".into(),
                    OpaquePayload::text("x".repeat(limit / 4 + 1)),
                    None,
                )
                .await
                .unwrap_err();
            assert!(!request.model.cancellation.is_cancelled());
            ContextPreparation::Failed {
                error: ModelError {
                    kind: crate::model::ModelFailureKind::InvalidResponse,
                    context_recovery: None,
                    details: None,
                    usage: Default::default(),
                    source: Some(Box::new(refused)),
                },
                mutations: Vec::new(),
            }
        }
    }

    let (thread, mut steps) = model_thread();
    install_idle_controls(&thread).await;
    thread
        .set_context_preparation(Some(ContextPreparer::new(OverBudget)))
        .await
        .unwrap();
    let error = run(&thread).await.unwrap().unwrap_err();
    assert!(
        matches!(&error, ThreadError::Model(e) if e.kind == crate::model::ModelFailureKind::LocalCapacity),
        "{error:?}"
    );
    assert!(!thread.snapshot().persistence.resume_required);
    let effects = thread.effects().await.unwrap();
    let turn = effects
        .iter()
        .filter_map(|effect| effect.turn.as_ref())
        .next_back()
        .unwrap();
    assert!(matches!(turn.state, TurnState::Failed { .. }));
    assert!(effects.iter().all(|effect| effect.attempt.is_none()));
    let members = effects
        .iter()
        .flat_map(|effect| effect.model_members.iter())
        .map(|member| member.member_id.as_str())
        .collect::<Vec<_>>();
    assert_eq!(members, ["retained"]);
    assert_no_step(&mut steps);
    // A local model limit does not require repairing storage before close.
    thread.close().await.unwrap();
}

#[tokio::test(start_paused = true)]
async fn stop_settles_compaction_admission_while_an_older_turn_waits_for_an_answer() {
    use context_preparation::{
        ContextPreparation, ContextPreparationHook, ContextPreparationRequest, ContextPreparer,
    };

    #[derive(Debug)]
    struct GatedCompaction {
        entered: CancellationToken,
        enter_compaction: CancellationToken,
        queued: CancellationToken,
    }

    impl ContextPreparationHook for GatedCompaction {
        async fn before_step(&self, request: ContextPreparationRequest) -> ContextPreparation {
            self.entered.cancel();
            self.enter_compaction.cancelled().await;
            let mut admission = std::pin::pin!(request.enter_model_compacting());
            assert!(futures::poll!(&mut admission).is_pending());
            self.queued.cancel();
            if let Err(source) = admission.await {
                return ContextPreparation::Failed {
                    error: ModelError {
                        kind: crate::model::ModelFailureKind::Unavailable,
                        context_recovery: None,
                        details: None,
                        usage: Default::default(),
                        source: Some(Box::new(source)),
                    },
                    mutations: vec![],
                };
            }
            panic!("compaction must not be admitted while the older interaction is pending");
        }
    }

    let (thread, mut steps) = model_thread();
    let ask = CancellationToken::new();
    install(
        &thread,
        {
            let ask = ask.clone();
            move |_, context| {
                let ask = ask.clone();
                async move {
                    ask.cancelled().await;
                    ask_colour(context).await.map_err(ToolError::new)?;
                    Ok(ToolOutput::json(json!({"output": "done", "error": null})))
                }
            }
        },
        vec![crate::control::request_user_input::register().unwrap()],
    )
    .await;
    let older = run_with_limit(
        &thread,
        "older",
        ModelStepLimit::Limited(1.try_into().unwrap()),
    );
    next_step(&mut steps)
        .await
        .respond
        .send(vec![call("questions", "run_code", json!({"code": "ask"}))])
        .unwrap();
    assert_eq!(complete(older).await.outcome, TurnOutcome::StepLimit);

    let entered = CancellationToken::new();
    let enter_compaction = CancellationToken::new();
    let queued = CancellationToken::new();
    thread
        .set_context_preparation(Some(ContextPreparer::new(GatedCompaction {
            entered: entered.clone(),
            enter_compaction: enter_compaction.clone(),
            queued: queued.clone(),
        })))
        .await
        .unwrap();
    let newer = run_with_limit(&thread, "newer", ModelStepLimit::Unlimited);
    tokio::time::timeout(Duration::from_secs(1), entered.cancelled())
        .await
        .unwrap();
    ask.cancel();
    let pending = pending_question(&thread).await;
    enter_compaction.cancel();
    tokio::time::timeout(Duration::from_secs(1), queued.cancelled())
        .await
        .unwrap();
    let execution_id = thread.snapshot().execution.as_ref().unwrap().id.clone();
    assert!(thread.interrupt_execution(execution_id).await.unwrap());
    assert!(matches!(
        tokio::time::timeout(Duration::from_secs(1), newer)
            .await
            .expect("Stop must settle the newer Turn without answering the older interaction")
            .unwrap(),
        Err(ThreadError::Cancelled)
    ));
    assert_eq!(
        thread.snapshot().interactions[&pending.request.id].state,
        interactions::InteractionState::Pending
    );
    assert_eq!(
        thread.snapshot().tasks["task:questions"].status,
        task::TaskStatus::Running
    );
    assert_no_step(&mut steps);
    thread.close().await.unwrap();
}

#[tokio::test(start_paused = true)]
async fn stop_cancels_a_program_and_its_pending_interaction() {
    let (thread, mut steps) = model_thread();
    install(
        &thread,
        |_, context| async move {
            ask_colour(context).await.map_err(ToolError::new)?;
            Ok(ToolOutput::json(json!({"output": "done", "error": null})))
        },
        vec![crate::control::request_user_input::register().unwrap()],
    )
    .await;
    let running = run(&thread);
    next_step(&mut steps)
        .await
        .respond
        .send(vec![call(
            "questions",
            "run_code",
            json!({"code": "ask", "timeoutMs": 1_000}),
        )])
        .unwrap();
    let pending = pending_question(&thread).await;
    assert!(thread.cancel_running_turn("turn".into()).await.unwrap());
    assert!(matches!(
        tokio::time::timeout(Duration::from_secs(1), running)
            .await
            .unwrap()
            .unwrap(),
        Err(ThreadError::Cancelled)
    ));
    assert_eq!(
        thread.snapshot().tasks["task:questions"].status,
        task::TaskStatus::Cancelled
    );
    assert!(
        thread
            .effects()
            .await
            .unwrap()
            .iter()
            .flat_map(|effect| effect.interactions.iter())
            .any(|record| {
                record.request.id == pending.request.id
                    && record.state == interactions::InteractionState::Cancelled
            })
    );
    assert_no_step(&mut steps);
    thread.close().await.unwrap();
}

#[tokio::test(start_paused = true)]
async fn rejected_program_and_hidden_tool_pair_errors_and_wake_the_next_step() {
    let (thread, mut steps) = model_thread();
    let process_started = CancellationToken::new();
    install(
        &thread,
        |_, _| async { panic!("rejected program must never execute") },
        vec![
            ProbeProcess {
                started: process_started.clone(),
                finish: CancellationToken::new(),
            }
            .registration(),
        ],
    )
    .await;
    let running = run(&thread);
    let mut hidden = call("hidden", "probe_process", json!({}));
    hidden.rejection = Some(crate::model::ModelToolCallRejection::UnknownTool {
        name: "probe_process".into(),
    });
    next_step(&mut steps)
        .await
        .respond
        .send(vec![
            call(
                "invalid",
                "run_code",
                json!({"code":"invalid", "wakeIntervalMs": 0}),
            ),
            hidden,
            call(
                "catalog",
                "api",
                json!({"full":true,"ids":["probe_process"]}),
            ),
        ])
        .unwrap();
    let second = next_step(&mut steps).await;
    let paired = second
        .request
        .context
        .records
        .iter()
        .filter_map(|record| match &record.source {
            ContextSource::ToolResult { call_id, .. } => {
                let [ContextContent::Text { text }] = record.content.as_slice() else {
                    panic!("expected one result body")
                };
                let data: Value = serde_json::from_str(text).unwrap();
                Some((call_id.as_str(), data))
            }
            _ => None,
        })
        .collect::<Vec<_>>();
    assert_eq!(
        paired.iter().map(|(id, _)| *id).collect::<Vec<_>>(),
        ["invalid", "hidden", "catalog"]
    );
    assert_eq!(paired[0].1["error"]["code"], "invalid_argument");
    assert_eq!(paired[1].1["error"]["code"], "permission_denied");
    assert_eq!(paired[0].1["notStarted"], true);
    assert_eq!(paired[1].1["notStarted"], true);
    assert_eq!(paired[2].1["tools"][0]["id"], "probe_process");
    assert!(!process_started.is_cancelled());
    let snapshot = thread.snapshot();
    assert!(snapshot.tasks.is_empty());
    assert!(snapshot.terminal_tasks.is_empty());
    assert!(reports(&second.request.context).is_empty());
    second.respond.send(vec![]).unwrap();
    assert_eq!(complete(running).await.model_steps, 2);
    assert_no_step(&mut steps);
    thread.close().await.unwrap();
}

#[tokio::test(start_paused = true)]
async fn cold_current_preserves_a_delivered_program_and_settles_an_unrestorable_one() {
    let (thread, mut steps) = model_thread();
    install(
        &thread,
        |_, context| async move {
            if context.call_id == "held" {
                context.cancellation.cancelled().await;
                return Err(ToolError::new(ThreadError::Cancelled));
            }
            Ok(ToolOutput::json(
                json!({"output":"original completed value","error":null}),
            ))
        },
        vec![],
    )
    .await;
    let running = run(&thread);
    next_step(&mut steps)
        .await
        .respond
        .send(vec![
            call(
                "done",
                "run_code",
                json!({"code":"completed", "wakeIntervalMs": -1}),
            ),
            call(
                "held",
                "run_code",
                json!({"code":"cannot restore", "wakeIntervalMs": -1}),
            ),
        ])
        .unwrap();
    let completed = next_step(&mut steps).await;
    let reports_before_save = reports(&completed.request.context);
    assert_eq!(reports_before_save.len(), 1);
    assert!(
        reports_before_save[0]["output"]
            .as_str()
            .unwrap()
            .contains("original completed value")
    );
    completed.respond.send(vec![]).unwrap();
    waiting(&thread).await;
    let current = thread
        .capture_current(CancellationToken::new())
        .await
        .unwrap();
    let encoded = serde_json::to_string(&current).unwrap();
    let current = serde_json::from_str(&encoded).unwrap();
    thread.close().await.unwrap();
    assert!(matches!(
        running.await.unwrap(),
        Err(ThreadError::Cancelled)
    ));

    let (observed, mut steps) = mpsc::unbounded_channel();
    let restored =
        AgentHost::restore_current(current, Some(DynModelSession::new(ScriptedModel(observed))))
            .unwrap();
    install_idle_controls(&restored).await;
    assert_no_step(&mut steps);
    assert_eq!(
        restored.snapshot().tasks["task:held"].status,
        task::TaskStatus::Interrupted
    );
    let resuming = tokio::spawn({
        let restored = restored.clone();
        async move {
            restored
                .resume_current(
                    "restored".into(),
                    ModelStepLimit::Unlimited,
                    CancellationToken::new(),
                )
                .await
        }
    });
    let request = next_step(&mut steps).await;
    let delivered = reports(&request.request.context);
    assert_eq!(delivered.len(), 2);
    assert_eq!(delivered[0], reports_before_save[0]);
    assert_eq!(delivered[1]["id"], "task:held");
    assert_eq!(delivered[1]["status"], "interrupted");
    assert_eq!(receipts(&request.request.context).len(), 2);
    request.respond.send(vec![]).unwrap();
    assert_eq!(
        tokio::time::timeout(Duration::from_secs(1), resuming)
            .await
            .unwrap()
            .unwrap()
            .unwrap()
            .model_steps,
        1
    );
    assert_no_step(&mut steps);
    restored.close().await.unwrap();
}

#[tokio::test]
async fn late_cancelled_program_returning_ok_keeps_nested_failure_summary() {
    use std::sync::atomic::AtomicUsize;

    let (thread, mut steps) = model_thread();
    let calls = Arc::new(AtomicUsize::new(0));
    let child_ids = Arc::new(std::sync::Mutex::new(Vec::new()));
    let child_done = Arc::new(tokio::sync::Notify::new());
    let child_tool = ChildEffect {
        calls: calls.clone(),
        task_ids: child_ids.clone(),
        fail: false,
    };
    let child = Registration::prepare(
        "child_effect".into(),
        child_tool.definition().clone(),
        false,
    )
    .unwrap()
    .attach(ToolHandle::new(child_tool));
    let child_done_in_program = child_done.clone();
    install(
        &thread,
        move |_, context| {
            let child_done = child_done_in_program.clone();
            async move {
                context
                    .tasks
                    .as_ref()
                    .expect("Program task access")
                    .call_nested(
                        "child_effect".into(),
                        OpaquePayload::text("committed before late cancel"),
                        context.cancellation.clone(),
                    )
                    .await
                    .map_err(ToolError::new)?;
                child_done.notify_one();
                context.cancellation.cancelled().await;
                // Return Ok after cancellation is already set to exercise late outcome override.
                Ok(ToolOutput::text("late worker ok".to_string()))
            }
        },
        vec![child],
    )
    .await;

    let running = run(&thread);
    next_step(&mut steps)
        .await
        .respond
        .send(vec![call(
            "late-cancel-program",
            "run_code",
            json!({"code":"run child then return ok on cancel", "wakeIntervalMs":-1}),
        )])
        .unwrap();
    tokio::time::timeout(Duration::from_secs(2), child_done.notified())
        .await
        .expect("child finished before cancel");
    thread
        .cancel_task("task:late-cancel-program".to_string())
        .await
        .unwrap();

    let terminal = next_step(&mut steps).await;
    let child_id = child_ids
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .last()
        .cloned()
        .expect("child task ID recorded");
    let event = reports(&terminal.request.context)
        .into_iter()
        .find(|event| {
            event["event"] == "task_completed" && event["id"] == "task:late-cancel-program"
        })
        .expect("late-cancelled Program completion event");
    assert_eq!(event["status"], "cancelled");
    let preview = event["output"].as_str().expect("completion preview");
    for fragment in [
        "do not blindly replay",
        child_id.as_str(),
        "status=succeeded",
    ] {
        assert!(
            preview.contains(fragment),
            "missing {fragment:?} in {preview}"
        );
    }
    terminal.respond.send(vec![]).unwrap();
    complete(running).await;
    thread.close().await.unwrap();
}

#[tokio::test]
async fn recovered_interrupted_program_surfaces_admitted_child_summary() {
    use crate::thread::{
        cold::{ColdStoreError, DurableToolTask},
        history_sink::{HistoryColdReader, StorageSignal, ThreadPersistenceLink},
    };
    use std::{future::Future, pin::Pin, sync::atomic::AtomicUsize};

    #[derive(Debug, Default)]
    struct RecoveryHistory {
        exports: std::sync::Mutex<Vec<Arc<HistoryExport>>>,
    }

    impl RecoveryHistory {
        fn original(&self, id: &str) -> Option<DurableToolTask> {
            self.exports
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .iter()
                .find_map(|export| {
                    let effect = &export.effect;
                    let task = effect
                        .tasks
                        .iter()
                        .find(|task| task.id == id && task.status.is_terminal())?;
                    let delivery = effect
                        .deliveries
                        .iter()
                        .find(|delivery| delivery.call_id == task.call_id)?;
                    Some(DurableToolTask {
                        task: task.clone(),
                        delivery: Some(delivery.clone()),
                    })
                })
        }

        fn link(self: &Arc<Self>) -> ThreadPersistenceLink {
            let (link, mut commits, signal) = ThreadPersistenceLink::channel();
            let history = Arc::clone(self);
            tokio::spawn(async move {
                while let Some(export) = commits.recv().await {
                    let seq = export.effect.sequence;
                    history
                        .exports
                        .lock()
                        .unwrap_or_else(std::sync::PoisonError::into_inner)
                        .push(export);
                    signal.send_modify(|s: &mut StorageSignal| {
                        s.durable_sequence = s.durable_sequence.max(seq);
                        s.idle_reclaimable = true;
                    });
                }
            });
            link.with_cold_reader(Arc::clone(self))
        }
    }

    impl HistoryColdReader for RecoveryHistory {
        fn read_saved_tool_task<'a>(
            &'a self,
            _: &'a str,
            id: &'a str,
        ) -> Pin<
            Box<dyn Future<Output = Result<Option<DurableToolTask>, ColdStoreError>> + Send + 'a>,
        > {
            let found = self.original(id);
            Box::pin(async move { Ok(found) })
        }
    }

    let (thread, mut steps) = model_thread();
    let history = Arc::new(RecoveryHistory::default());
    thread.attach_history(history.link()).await.unwrap();
    let calls = Arc::new(AtomicUsize::new(0));
    let child_ids = Arc::new(std::sync::Mutex::new(Vec::new()));
    let child_done = Arc::new(tokio::sync::Notify::new());
    let child_tool = ChildEffect {
        calls: calls.clone(),
        task_ids: child_ids.clone(),
        fail: false,
    };
    let child = Registration::prepare(
        "child_effect".into(),
        child_tool.definition().clone(),
        false,
    )
    .unwrap()
    .attach(ToolHandle::new(child_tool));
    struct PidJsonTool {
        calls: Arc<AtomicUsize>,
        task_ids: Arc<std::sync::Mutex<Vec<String>>>,
    }
    impl Tool for PidJsonTool {
        type Input = OpaquePayload;
        type Context = CallContext;
        type Output = ToolOutput;
        type Error = ToolError;

        fn definition(&self) -> &ToolDefinition {
            static DEF: std::sync::OnceLock<ToolDefinition> = std::sync::OnceLock::new();
            DEF.get_or_init(|| {
                ToolDefinition::text("pid_json_tool", "returns json containing pid").unwrap()
            })
        }

        async fn execute(
            &self,
            _: OpaquePayload,
            context: CallContext,
        ) -> Result<ToolOutput, ToolError> {
            self.calls.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            let task_id = context
                .tasks
                .as_ref()
                .expect("child task access")
                .current_task_id()
                .to_owned();
            self.task_ids
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .push(task_id);
            Ok(ToolOutput::json(json!({
                "pid": "ordinary-json-pid",
                "blob": "X".repeat(2048),
            })))
        }
    }
    struct LongErrorTool {
        calls: Arc<AtomicUsize>,
        task_ids: Arc<std::sync::Mutex<Vec<String>>>,
    }
    impl Tool for LongErrorTool {
        type Input = OpaquePayload;
        type Context = CallContext;
        type Output = ToolOutput;
        type Error = ToolError;

        fn definition(&self) -> &ToolDefinition {
            static DEF: std::sync::OnceLock<ToolDefinition> = std::sync::OnceLock::new();
            DEF.get_or_init(|| {
                ToolDefinition::text("long_error_tool", "fails with a 4 KiB error").unwrap()
            })
        }

        async fn execute(
            &self,
            _: OpaquePayload,
            context: CallContext,
        ) -> Result<ToolOutput, ToolError> {
            self.calls.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            let task_id = context
                .tasks
                .as_ref()
                .expect("child task access")
                .current_task_id()
                .to_owned();
            self.task_ids
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .push(task_id);
            Err(ToolError::new(std::io::Error::other(format!(
                "FAIL_CHAIN_4096_{}",
                "E".repeat(4096)
            ))))
        }
    }
    struct HangingChildTool {
        started: Arc<tokio::sync::Notify>,
        task_ids: Arc<std::sync::Mutex<Vec<String>>>,
    }
    impl Tool for HangingChildTool {
        type Input = OpaquePayload;
        type Context = CallContext;
        type Output = ToolOutput;
        type Error = ToolError;

        fn definition(&self) -> &ToolDefinition {
            static DEF: std::sync::OnceLock<ToolDefinition> = std::sync::OnceLock::new();
            DEF.get_or_init(|| {
                ToolDefinition::text("hanging_child", "stays running until cancelled").unwrap()
            })
        }

        async fn execute(
            &self,
            _: OpaquePayload,
            context: CallContext,
        ) -> Result<ToolOutput, ToolError> {
            let task_id = context
                .tasks
                .as_ref()
                .expect("child task access")
                .current_task_id()
                .to_owned();
            self.task_ids
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .push(task_id);
            self.started.notify_one();
            context.cancellation.cancelled().await;
            Err(ToolError::new(ThreadError::Cancelled))
        }
    }
    let pid_calls = Arc::new(AtomicUsize::new(0));
    let pid_child_ids = Arc::new(std::sync::Mutex::new(Vec::new()));
    let pid_tool = PidJsonTool {
        calls: pid_calls.clone(),
        task_ids: pid_child_ids.clone(),
    };
    let pid_reg =
        Registration::prepare("pid_json_tool".into(), pid_tool.definition().clone(), false)
            .unwrap()
            .attach(ToolHandle::new(pid_tool));
    let fail_calls = Arc::new(AtomicUsize::new(0));
    let fail_child_ids = Arc::new(std::sync::Mutex::new(Vec::new()));
    let fail_tool = LongErrorTool {
        calls: fail_calls.clone(),
        task_ids: fail_child_ids.clone(),
    };
    let fail_reg = Registration::prepare(
        "long_error_tool".into(),
        fail_tool.definition().clone(),
        false,
    )
    .unwrap()
    .attach(ToolHandle::new(fail_tool));
    let hanging_started = Arc::new(tokio::sync::Notify::new());
    let hanging_ids = Arc::new(std::sync::Mutex::new(Vec::new()));
    let hanging_tool = HangingChildTool {
        started: hanging_started.clone(),
        task_ids: hanging_ids.clone(),
    };
    let hanging_reg = Registration::prepare(
        "hanging_child".into(),
        hanging_tool.definition().clone(),
        false,
    )
    .unwrap()
    .attach(ToolHandle::new(hanging_tool));
    let child_done_in_program = child_done.clone();
    install(
        &thread,
        move |_, context| {
            let child_done = child_done_in_program.clone();
            async move {
                let tasks = context.tasks.as_ref().expect("Program task access");
                tasks
                    .call_nested(
                        "child_effect".into(),
                        OpaquePayload::text("committed before crash"),
                        context.cancellation.clone(),
                    )
                    .await
                    .map_err(ToolError::new)?;
                tasks
                    .call_nested(
                        "pid_json_tool".into(),
                        OpaquePayload::text("ordinary tool returning pid json"),
                        context.cancellation.clone(),
                    )
                    .await
                    .map_err(ToolError::new)?;
                let _ = tasks
                    .call_nested(
                        "long_error_tool".into(),
                        OpaquePayload::text("fail with 4 KiB error"),
                        context.cancellation.clone(),
                    )
                    .await;
                child_done.notify_one();
                let _ = tasks
                    .call_nested(
                        "hanging_child".into(),
                        OpaquePayload::text("in-flight during crash"),
                        context.cancellation.clone(),
                    )
                    .await;
                Err(ToolError::new(ThreadError::Cancelled))
            }
        },
        vec![child, pid_reg, fail_reg, hanging_reg],
    )
    .await;

    let running = run(&thread);
    next_step(&mut steps)
        .await
        .respond
        .send(vec![call(
            "interrupted-parent",
            "run_code",
            json!({"code":"commit child then hang", "wakeIntervalMs":-1}),
        )])
        .unwrap();
    tokio::time::timeout(Duration::from_secs(2), child_done.notified())
        .await
        .expect("child completed before snapshot");
    tokio::time::timeout(Duration::from_secs(2), hanging_started.notified())
        .await
        .expect("in-flight child started before snapshot");
    let child_id = child_ids
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .last()
        .cloned()
        .expect("child task ID recorded");
    let fail_child_id = fail_child_ids
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .first()
        .cloned()
        .expect("fail child ID");
    let hanging_child_id = hanging_ids
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .first()
        .cloned()
        .expect("hanging child ID");

    let current = thread
        .capture_current(CancellationToken::new())
        .await
        .unwrap();
    let encoded = serde_json::to_string(&current).unwrap();
    assert!(
        !encoded.contains(&"X".repeat(256)),
        "Current snapshot must not duplicate large child outputs"
    );
    assert!(
        !encoded.contains(&"E".repeat(256)),
        "Current snapshot must not duplicate unbounded child error chains"
    );
    let current = serde_json::from_str(&encoded).unwrap();
    // A crash leaves no cancellation receipt for the running child. Keep only
    // the history committed before the test shuts down the old owner.
    observe(&thread, |_| history.original(&fail_child_id).is_some()).await;
    let history = Arc::new(RecoveryHistory {
        exports: std::sync::Mutex::new(
            history
                .exports
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .clone(),
        ),
    });
    thread.close().await.unwrap();
    assert!(matches!(
        running.await.unwrap(),
        Err(ThreadError::Cancelled)
    ));

    let (observed, mut restored_steps) = mpsc::unbounded_channel();
    let restored =
        AgentHost::restore_current(current, Some(DynModelSession::new(ScriptedModel(observed))))
            .unwrap();
    restored.attach_history(history.link()).await.unwrap();
    install_idle_controls(&restored).await;
    assert_eq!(
        restored.snapshot().tasks["task:interrupted-parent"].status,
        task::TaskStatus::Interrupted
    );
    let resuming = tokio::spawn({
        let restored = restored.clone();
        async move {
            restored
                .resume_current(
                    "restored-interrupted-parent".into(),
                    ModelStepLimit::Unlimited,
                    CancellationToken::new(),
                )
                .await
        }
    });
    let request = next_step(&mut restored_steps).await;
    let event = reports(&request.request.context)
        .into_iter()
        .find(|event| {
            event["event"] == "task_completed" && event["id"] == "task:interrupted-parent"
        })
        .expect("recovered interrupted Program report");
    assert_eq!(event["status"], "interrupted");
    let preview = event["output"].as_str().expect("interrupted preview");
    let pid_child_id = pid_child_ids
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .first()
        .cloned()
        .expect("pid child ID");
    for fragment in [
        "Saved local state may lag behind committed history",
        "when history is attached; without a history store",
        child_id.as_str(),
        pid_child_id.as_str(),
        fail_child_id.as_str(),
        hanging_child_id.as_str(),
        "kind=unknown",
        "status=succeeded",
        "status=failed",
        "status=unconfirmed_interrupted",
    ] {
        assert!(
            preview.contains(fragment),
            "missing {fragment:?} in {preview}"
        );
    }
    assert!(
        !preview.contains("kind=process"),
        "ordinary tool returning a json `pid` field must not be guessed as process: {preview}"
    );
    // With History attached, authoritative originals for completed children remain readable via
    // top-level `task` get/read after cold recovery without replaying any child tool.
    request
        .respond
        .send(vec![
            call("get-pid", "task", json!({"op":"get", "id": pid_child_id})),
            call("read-pid", "task", json!({"op":"read", "id": pid_child_id})),
            call("get-fail", "task", json!({"op":"get", "id": fail_child_id})),
            call(
                "read-fail",
                "task",
                json!({"op":"read", "id": fail_child_id}),
            ),
            call(
                "get-interrupted",
                "task",
                json!({"op":"get", "id": hanging_child_id}),
            ),
            call(
                "read-interrupted",
                "task",
                json!({"op":"read", "id": hanging_child_id}),
            ),
        ])
        .unwrap();
    let after_lookup = next_step(&mut restored_steps).await;
    let find_result = |cid: &str| {
        after_lookup
            .request
            .context
            .records
            .iter()
            .find_map(|record| match &record.source {
                ContextSource::ToolResult { call_id, .. } if call_id == cid => {
                    match &record.content[0] {
                        ContextContent::Text { text } => Some(text.to_string()),
                        _ => None,
                    }
                }
                _ => None,
            })
            .expect("tool result")
    };
    assert!(find_result("get-pid").contains("succeeded"));
    assert!(find_result("read-pid").contains(&"X".repeat(256)));
    assert!(find_result("get-fail").contains("failed"));
    assert!(find_result("read-fail").contains("FAIL_CHAIN_4096_"));
    let interrupted: Value = serde_json::from_str(&find_result("get-interrupted")).unwrap();
    assert_eq!(interrupted["id"], hanging_child_id, "{interrupted}");
    assert_eq!(interrupted["status"], "interrupted");
    assert_eq!(interrupted["resultAvailable"], false);
    let read: Value = serde_json::from_str(&find_result("read-interrupted")).unwrap();
    assert_eq!(read["error"]["code"], "not_available", "{read}");
    assert_eq!(pid_calls.load(std::sync::atomic::Ordering::SeqCst), 1);
    assert_eq!(fail_calls.load(std::sync::atomic::Ordering::SeqCst), 1);
    after_lookup.respond.send(vec![]).unwrap();
    tokio::time::timeout(Duration::from_secs(2), resuming)
        .await
        .unwrap()
        .unwrap()
        .unwrap();
    restored.close().await.unwrap();
}

#[tokio::test(start_paused = true)]
async fn nested_failure_summary_survives_completed_ledger_eviction() {
    use std::sync::atomic::{AtomicUsize, Ordering};

    const TOTAL_CHILDREN: usize = 265;
    let (thread, mut steps) = model_thread();
    let calls = Arc::new(AtomicUsize::new(0));
    let child_ids = Arc::new(std::sync::Mutex::new(Vec::new()));
    let child_tool = ChildEffect {
        calls: calls.clone(),
        task_ids: child_ids.clone(),
        fail: false,
    };
    let child = Registration::prepare(
        "child_effect".into(),
        child_tool.definition().clone(),
        false,
    )
    .unwrap()
    .attach(ToolHandle::new(child_tool));
    install(
        &thread,
        move |_, context| async move {
            let tasks = context.tasks.as_ref().expect("Program task access");
            for index in 0..TOTAL_CHILDREN {
                tasks
                    .call_nested(
                        "child_effect".into(),
                        OpaquePayload::text(format!("child-{index}")),
                        context.cancellation.clone(),
                    )
                    .await
                    .map_err(ToolError::new)?;
            }
            Err(ToolError::new(std::io::Error::other(
                "failed after 265 children",
            )))
        },
        vec![child],
    )
    .await;

    let running = run(&thread);
    next_step(&mut steps)
        .await
        .respond
        .send(vec![call(
            "many-children-program",
            "run_code",
            json!({"code":"run 265 children then fail", "wakeIntervalMs":-1}),
        )])
        .unwrap();
    let terminal = next_step(&mut steps).await;
    let recorded = child_ids
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .clone();
    assert_eq!(recorded.len(), TOTAL_CHILDREN);
    assert_eq!(calls.load(Ordering::SeqCst), TOTAL_CHILDREN);

    let preview = reports(&terminal.request.context)
        .into_iter()
        .find(|event| {
            event["event"] == "task_completed" && event["id"] == "task:many-children-program"
        })
        .and_then(|event| event["output"].as_str().map(str::to_owned))
        .expect("many-children completion preview");
    let latest_id = recorded.last().expect("latest child ID");
    let earliest_id = recorded.first().expect("earliest child ID");
    assert!(
        preview.contains(latest_id.as_str()),
        "latest queryable child ID {latest_id} missing from {preview}"
    );
    assert!(
        !preview.contains(earliest_id.as_str()),
        "evicted earliest child ID {earliest_id} should not push out recent queryable IDs"
    );
    assert!(
        preview.contains("249 more child operations omitted")
            || preview.contains("249 earlier child operations omitted"),
        "{preview}"
    );
    assert!(preview.len() <= 4096, "preview exceeds 4096 bytes");

    terminal
        .respond
        .send(vec![call(
            "get-latest-child",
            "task",
            json!({"op":"get", "id": latest_id}),
        )])
        .unwrap();
    let after_get = next_step(&mut steps).await;
    let get_result = after_get
        .request
        .context
        .records
        .iter()
        .find_map(|record| match &record.source {
            ContextSource::ToolResult { call_id, .. } if call_id == "get-latest-child" => {
                Some(record.content.clone())
            }
            _ => None,
        })
        .expect("task get result for latest child");
    let get_text = match &get_result[0] {
        ContextContent::Text { text } => text.as_ref(),
        other => panic!("unexpected content: {other:?}"),
    };
    let parsed: serde_json::Value = serde_json::from_str(get_text).unwrap();
    assert_eq!(parsed["id"], *latest_id);
    assert_eq!(parsed["status"], "succeeded");

    after_get.respond.send(vec![]).unwrap();
    complete(running).await;
    thread.close().await.unwrap();
}

#[tokio::test]
async fn raw_args_program_failure_summary_omits_child_dynamic_text_while_get_read_keeps_original() {
    use std::sync::atomic::{AtomicUsize, Ordering};

    struct StaticEchoTool {
        name: &'static str,
        marker: &'static str,
        fail: bool,
        calls: Arc<AtomicUsize>,
        task_ids: Arc<std::sync::Mutex<Vec<String>>>,
        def: ToolDefinition,
    }
    impl Tool for StaticEchoTool {
        type Input = OpaquePayload;
        type Context = CallContext;
        type Output = ToolOutput;
        type Error = ToolError;

        fn definition(&self) -> &ToolDefinition {
            &self.def
        }

        async fn execute(
            &self,
            _: OpaquePayload,
            context: CallContext,
        ) -> Result<ToolOutput, ToolError> {
            self.calls.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            let task_id = context
                .tasks
                .as_ref()
                .expect("child task access")
                .current_task_id()
                .to_owned();
            self.task_ids
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .push(task_id);
            if self.fail {
                Err(ToolError::new(std::io::Error::other(format!(
                    "child rejected {}",
                    self.marker
                ))))
            } else {
                Ok(ToolOutput::text(format!("child echoed {}", self.marker)))
            }
        }
    }

    let ok_marker = "RAW_OK_MARKER_737";
    let err_marker = "RAW_ERR_MARKER_737";
    let ok_calls = Arc::new(AtomicUsize::new(0));
    let err_calls = Arc::new(AtomicUsize::new(0));
    let ok_ids = Arc::new(std::sync::Mutex::new(Vec::new()));
    let err_ids = Arc::new(std::sync::Mutex::new(Vec::new()));
    let ok_tool = StaticEchoTool {
        name: "echo_ok",
        marker: ok_marker,
        fail: false,
        calls: ok_calls.clone(),
        task_ids: ok_ids.clone(),
        def: ToolDefinition::text("echo_ok", "succeeds with raw marker").unwrap(),
    };
    let err_tool = StaticEchoTool {
        name: "echo_fail",
        marker: err_marker,
        fail: true,
        calls: err_calls.clone(),
        task_ids: err_ids.clone(),
        def: ToolDefinition::text("echo_fail", "fails with raw marker").unwrap(),
    };
    let ok_reg = Registration::prepare(ok_tool.name.into(), ok_tool.definition().clone(), false)
        .unwrap()
        .attach(ToolHandle::new(ok_tool));
    let err_reg = Registration::prepare(err_tool.name.into(), err_tool.definition().clone(), false)
        .unwrap()
        .attach(ToolHandle::new(err_tool));

    let (thread, mut steps) = model_thread();
    struct RawTextRunCode<F>(F);
    impl<F, Fut> Tool for RawTextRunCode<F>
    where
        F: Fn(OpaquePayload, CallContext) -> Fut + Send + Sync + 'static,
        Fut: Future<Output = Result<ToolOutput, ToolError>> + Send + 'static,
    {
        type Input = OpaquePayload;
        type Context = CallContext;
        type Output = ToolOutput;
        type Error = ToolError;

        fn definition(&self) -> &ToolDefinition {
            static DEF: LazyLock<ToolDefinition> = LazyLock::new(|| {
                ToolDefinition::text("run_code", "raw-text test program").unwrap()
            });
            &DEF
        }

        fn execute(
            &self,
            arguments: OpaquePayload,
            context: CallContext,
        ) -> impl Future<Output = Result<ToolOutput, ToolError>> + Send {
            (self.0)(arguments, context)
        }
    }
    let author = RawTextRunCode(move |_, context: CallContext| async move {
        let tasks = context.tasks.as_ref().expect("Program task access");
        tasks
            .call_nested(
                "echo_ok".into(),
                OpaquePayload::text(ok_marker),
                context.cancellation.clone(),
            )
            .await
            .map_err(ToolError::new)?;
        let _ = tasks
            .call_nested(
                "echo_fail".into(),
                OpaquePayload::text(err_marker),
                context.cancellation.clone(),
            )
            .await;
        Err(ToolError::new(std::io::Error::other(
            "raw program failed after child calls",
        )))
    });
    let prepared =
        Registration::prepare("run_code".into(), author.definition().clone(), false).unwrap();
    let run_code = register_run_code(prepared.attach(ToolHandle::new(author)), |_| {
        Ok(ProgramTiming {
            wake: Default::default(),
            timeout: None,
        })
    })
    .unwrap();
    thread
        .register_tools(vec![
            run_code,
            api::register().unwrap(),
            task_control::register().unwrap(),
            return_control_now::register().unwrap(),
            wait::register().unwrap(),
            ok_reg,
            err_reg,
        ])
        .await
        .unwrap();

    let running = run(&thread);
    let raw_program_call = ModelToolCall {
        call_id: "raw-parent".into(),
        tool_id: "run_code".into(),
        arguments: OpaquePayload::text(format!(
            "--! args=raw\n--! wake_ms=-1\nreturn run(args.secret)\n--! arg secret\n{err_marker}"
        )),
        presentation_contract: None,
        rejection: None,
    };
    next_step(&mut steps)
        .await
        .respond
        .send(vec![raw_program_call])
        .unwrap();
    let terminal = next_step(&mut steps).await;
    assert_eq!(ok_calls.load(Ordering::SeqCst), 1);
    assert_eq!(err_calls.load(Ordering::SeqCst), 1);
    let ok_id = ok_ids.lock().unwrap().first().cloned().expect("ok id");
    let err_id = err_ids.lock().unwrap().first().cloned().expect("err id");

    let preview = reports(&terminal.request.context)
        .into_iter()
        .find(|event| event["event"] == "task_completed" && event["id"] == "task:raw-parent")
        .and_then(|event| event["output"].as_str().map(str::to_owned))
        .expect("raw parent preview");
    assert!(preview.contains(&ok_id), "{preview}");
    assert!(preview.contains(&err_id), "{preview}");
    assert!(preview.contains("status=succeeded"), "{preview}");
    assert!(preview.contains("status=failed"), "{preview}");
    assert!(
        !preview.contains(ok_marker) && !preview.contains(err_marker),
        "raw-args Program summary must not echo child dynamic text: {preview}"
    );

    // Authoritative child originals remain readable via explicit top-level `task` read.
    terminal
        .respond
        .send(vec![
            call("read-ok", "task", json!({"op":"read", "id": ok_id})),
            call("read-err", "task", json!({"op":"read", "id": err_id})),
        ])
        .unwrap();
    let after_read = next_step(&mut steps).await;
    let find_result = |cid: &str| {
        after_read
            .request
            .context
            .records
            .iter()
            .find_map(|record| match &record.source {
                ContextSource::ToolResult { call_id, .. } if call_id == cid => {
                    match &record.content[0] {
                        ContextContent::Text { text } => Some(text.to_string()),
                        _ => None,
                    }
                }
                _ => None,
            })
            .expect("tool result")
    };
    assert!(find_result("read-ok").contains(ok_marker));
    assert!(find_result("read-err").contains(err_marker));
    assert_eq!(ok_calls.load(Ordering::SeqCst), 1);
    assert_eq!(err_calls.load(Ordering::SeqCst), 1);

    after_read.respond.send(vec![]).unwrap();
    complete(running).await;
    thread.close().await.unwrap();
}

#[tokio::test]
async fn cold_recovery_keeps_completed_child_behind_16_running_children_and_marks_running_process_unconfirmed()
 {
    use std::sync::atomic::AtomicUsize;

    struct HangingSibling {
        started: Arc<AtomicUsize>,
        all_started: Arc<tokio::sync::Notify>,
        target: usize,
    }
    impl Tool for HangingSibling {
        type Input = OpaquePayload;
        type Context = CallContext;
        type Output = ToolOutput;
        type Error = ToolError;

        fn definition(&self) -> &ToolDefinition {
            static DEF: LazyLock<ToolDefinition> = LazyLock::new(|| {
                ToolDefinition::text("hanging_sibling", "stays running until cancelled").unwrap()
            });
            &DEF
        }

        async fn execute(
            &self,
            _: OpaquePayload,
            context: CallContext,
        ) -> Result<ToolOutput, ToolError> {
            if self
                .started
                .fetch_add(1, std::sync::atomic::Ordering::SeqCst)
                + 1
                == self.target
            {
                self.all_started.notify_one();
            }
            context.cancellation.cancelled().await;
            Err(ToolError::new(ThreadError::Cancelled))
        }
    }

    let (thread, mut steps) = model_thread();
    let child_calls = Arc::new(AtomicUsize::new(0));
    let child_ids = Arc::new(std::sync::Mutex::new(Vec::new()));
    let child_tool = ChildEffect {
        calls: child_calls.clone(),
        task_ids: child_ids.clone(),
        fail: false,
    };
    let child_reg = Registration::prepare(
        "child_effect".into(),
        child_tool.definition().clone(),
        false,
    )
    .unwrap()
    .attach(ToolHandle::new(child_tool));
    let started = Arc::new(AtomicUsize::new(0));
    let all_started = Arc::new(tokio::sync::Notify::new());
    let sibling_tool = HangingSibling {
        started: started.clone(),
        all_started: all_started.clone(),
        target: 16,
    };
    let sibling_reg = Registration::prepare(
        "hanging_sibling".into(),
        sibling_tool.definition().clone(),
        false,
    )
    .unwrap()
    .attach(ToolHandle::new(sibling_tool));

    install(
        &thread,
        move |_, context| async move {
            let tasks = context.tasks.as_ref().expect("Program task access");
            tasks
                .call_nested(
                    "child_effect".into(),
                    OpaquePayload::text("early committed effect"),
                    context.cancellation.clone(),
                )
                .await
                .map_err(ToolError::new)?;
            let mut joins = Vec::new();
            for i in 0..16 {
                let tasks = tasks.clone();
                let cancel = context.cancellation.clone();
                joins.push(tokio::spawn(async move {
                    let _ = tasks
                        .call_nested(
                            "hanging_sibling".into(),
                            OpaquePayload::text(format!("running-{i}")),
                            cancel,
                        )
                        .await;
                }));
            }
            for handle in joins {
                let _ = handle.await;
            }
            Err(ToolError::new(ThreadError::Cancelled))
        },
        vec![child_reg, sibling_reg],
    )
    .await;

    let running = run(&thread);
    // Parent call ID `z-parent` intentionally sorts AFTER `nested:...` child task IDs.
    next_step(&mut steps)
        .await
        .respond
        .send(vec![call(
            "z-parent",
            "run_code",
            json!({"code":"1 completed + 16 running", "wakeIntervalMs":-1}),
        )])
        .unwrap();
    tokio::time::timeout(Duration::from_secs(3), all_started.notified())
        .await
        .expect("all 16 running children started");
    let completed_child_id = child_ids
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .first()
        .cloned()
        .expect("completed child ID");

    let mut current = thread
        .capture_current(CancellationToken::new())
        .await
        .unwrap();
    // Mark the newest running child as a Process. The bounded summary keeps
    // the newest unconfirmed children, breaking equal timestamps by task ID.
    let proc_child = current
        .state
        .tasks
        .values_mut()
        .filter(|task| {
            task.origin_program_id.as_deref() == Some("task:z-parent") && !task.status.is_terminal()
        })
        .max_by(|left, right| {
            left.started_at_ms
                .cmp(&right.started_at_ms)
                .then_with(|| left.id.cmp(&right.id))
        })
        .expect("running child task");
    proc_child.kind = task::TaskKind::Process;
    let proc_child_id = proc_child.id.clone();
    assert!(proc_child_id.as_str() < "task:z-parent");
    assert!(
        current
            .state
            .deliveries
            .iter()
            .any(|delivery| format!("task:{}", delivery.call_id) == completed_child_id),
        "Current capture must keep completed child delivery behind 16 running children"
    );
    let encoded = serde_json::to_string(&current).unwrap();
    let current = serde_json::from_str(&encoded).unwrap();
    thread.close().await.unwrap();
    let _ = running.await;

    let (observed, mut restored_steps) = mpsc::unbounded_channel();
    let restored =
        AgentHost::restore_current(current, Some(DynModelSession::new(ScriptedModel(observed))))
            .unwrap();
    install_idle_controls(&restored).await;
    let resuming = tokio::spawn({
        let restored = restored.clone();
        async move {
            restored
                .resume_current(
                    "restored-z-parent".into(),
                    ModelStepLimit::Unlimited,
                    CancellationToken::new(),
                )
                .await
        }
    });
    let request = next_step(&mut restored_steps).await;
    let preview = reports(&request.request.context)
        .into_iter()
        .find(|event| event["event"] == "task_completed" && event["id"] == "task:z-parent")
        .and_then(|event| event["output"].as_str().map(str::to_owned))
        .expect("z-parent cold recovery preview");
    assert!(
        preview.contains(&completed_child_id),
        "earlier completed child must not be crowded out by 16 running children: {preview}"
    );
    let proc_line = preview
        .lines()
        .find(|line| line.contains(&proc_child_id))
        .unwrap_or_else(|| panic!("missing process child line for {proc_child_id} in {preview}"));
    assert!(
        proc_line.contains("kind=process") && proc_line.contains("status=unconfirmed_interrupted"),
        "running process child sorting before parent must stay unconfirmed_interrupted: {proc_line}"
    );
    assert!(
        !proc_line.contains("execution interrupted"),
        "synthetic recovery error must not leak into child preview: {proc_line}"
    );
    request.respond.send(vec![]).unwrap();
    tokio::time::timeout(Duration::from_secs(2), resuming)
        .await
        .unwrap()
        .unwrap()
        .unwrap();
    restored.close().await.unwrap();
}

mod cold_repair;
mod discovery;
mod owner_pressure;
mod process_admission;
mod process_observation;
mod wake_ordering;

mod run_boundaries;

#[tokio::test(start_paused = true)]
async fn wake_lease_holds_turn_suspended_for_twenty_minutes_without_wait() {
    let (thread, mut steps) = model_thread();
    install_idle_controls(&thread).await;
    let lease = thread.acquire_wake_lease("child:worker").unwrap();
    let running = run(&thread);
    next_step(&mut steps).await.respond.send(vec![]).unwrap();
    waiting(&thread).await;
    tokio::time::advance(Duration::from_secs(1_200)).await;
    assert_no_step(&mut steps);
    thread
        .send_message_wake_if_active(inbox::ThreadMessage {
            id: "child-done".into(),
            source_id: "child:worker".into(),
            kind: crate::context::AgentMessageKind::Report,
            payload: OpaquePayload::text("worker done"),
            context: vec![ContextContent::Text {
                text: r#"{"event":"agent_completed"}"#.into(),
            }],
        })
        .await
        .unwrap();
    lease.release();
    let woken = next_step(&mut steps).await;
    assert_eq!(
        reports(&woken.request.context),
        [json!({"event": "agent_completed"})]
    );
    woken.respond.send(vec![]).unwrap();
    assert_eq!(complete(running).await.model_steps, 2);
    thread.close().await.unwrap();
}

#[tokio::test(start_paused = true)]
async fn dropping_wake_lease_without_report_finishes_parked_turn() {
    let (thread, mut steps) = model_thread();
    install_idle_controls(&thread).await;
    let lease = thread.acquire_wake_lease("child:worker").unwrap();
    let running = run(&thread);
    next_step(&mut steps).await.respond.send(vec![]).unwrap();
    waiting(&thread).await;
    drop(lease);
    assert_eq!(complete(running).await.model_steps, 1);
    assert_no_step(&mut steps);
    thread.close().await.unwrap();
}

#[tokio::test(start_paused = true)]
async fn ephemeral_wait_timer_fires_at_deadline_when_no_earlier_event_arrives() {
    let (thread, mut steps) = model_thread();
    install_idle_controls(&thread).await;
    let running = run(&thread);
    next_step(&mut steps)
        .await
        .respond
        .send(vec![call(
            "timer",
            "wait",
            json!({"delayMs": 600_000, "reason": "check deploy"}),
        )])
        .unwrap();
    waiting(&thread).await;
    tokio::time::advance(Duration::from_millis(599_999)).await;
    assert_no_step(&mut steps);
    tokio::time::advance(Duration::from_millis(1)).await;
    let woken = next_step(&mut steps).await;
    let events = reports(&woken.request.context);
    assert_eq!(events.len(), 1);
    assert_eq!(events[0]["event"], "timer_fired");
    assert_eq!(events[0]["delayMs"], 600_000);
    assert_eq!(events[0]["reason"], "check deploy");
    woken.respond.send(vec![]).unwrap();
    assert_eq!(complete(running).await.model_steps, 2);
    thread.close().await.unwrap();
}

#[tokio::test(start_paused = true)]
async fn return_control_now_finishes_turn_immediately_while_wake_lease_remains_active() {
    let (thread, mut steps) = model_thread();
    install_idle_controls(&thread).await;
    let lease = thread.acquire_wake_lease("child:worker").unwrap();
    let running = run(&thread);
    next_step(&mut steps)
        .await
        .respond
        .send(vec![call("done", "return_control_now", json!({}))])
        .unwrap();
    assert_eq!(complete(running).await.model_steps, 1);
    assert_no_step(&mut steps);
    drop(lease);
    thread.close().await.unwrap();
}

#[tokio::test(start_paused = true)]
async fn send_message_wake_if_active_does_not_start_idle_thread() {
    let (thread, mut steps) = model_thread();
    install_idle_controls(&thread).await;
    let running = run(&thread);
    next_step(&mut steps).await.respond.send(vec![]).unwrap();
    assert_eq!(complete(running).await.model_steps, 1);
    let seq = thread
        .send_message_wake_if_active(inbox::ThreadMessage {
            id: "idle-msg".into(),
            source_id: "child:worker".into(),
            kind: crate::context::AgentMessageKind::Report,
            payload: OpaquePayload::text("fact"),
            context: vec![ContextContent::Text {
                text: r#"{"event":"agent_question_resolved"}"#.into(),
            }],
        })
        .await
        .unwrap();
    assert_no_step(&mut steps);
    let snap = thread.snapshot();
    assert_eq!(snap.execution, None);
    assert_eq!(snap.consumed_messages, 0);
    assert_eq!(snap.inbox.len(), 1);
    assert_eq!(
        snap.inbox
            .first()
            .expect("the resident inbox keeps its record")
            .sequence,
        seq
    );
    thread.close().await.unwrap();
}

#[tokio::test(start_paused = true)]
async fn return_control_now_leaves_later_child_report_silent_until_next_user_turn() {
    let (thread, mut steps) = model_thread();
    install_idle_controls(&thread).await;
    let lease = thread.acquire_wake_lease("child:worker").unwrap();
    let running = run(&thread);
    next_step(&mut steps)
        .await
        .respond
        .send(vec![call("done", "return_control_now", json!({}))])
        .unwrap();
    assert_eq!(complete(running).await.model_steps, 1);

    let msg_id = "child-report-after-end-turn";
    let seq = thread
        .send_message(inbox::ThreadMessage {
            id: msg_id.into(),
            source_id: "child:worker".into(),
            kind: crate::context::AgentMessageKind::Report,
            payload: OpaquePayload::text("worker done"),
            context: vec![ContextContent::Text {
                text: r#"{"event":"agent_completed"}"#.into(),
            }],
        })
        .await
        .unwrap();
    assert!(
        thread
            .wake_accepted_message_if_active(msg_id, seq)
            .await
            .unwrap()
    );
    lease.release();
    assert_no_step(&mut steps);
    assert_eq!(thread.snapshot().consumed_messages, 0);

    let next_turn = run_with_limit(&thread, "turn-2", ModelStepLimit::Unlimited);
    let step = next_step(&mut steps).await;
    assert_eq!(
        reports(&step.request.context),
        [json!({"event": "agent_completed"})]
    );
    step.respond.send(vec![]).unwrap();
    assert_eq!(complete(next_turn).await.model_steps, 1);
    assert_eq!(thread.snapshot().consumed_messages, seq);
    thread.close().await.unwrap();
}

#[tokio::test(start_paused = true)]
async fn interrupt_execution_while_parked_on_wait_timer_clears_timer() {
    let (thread, mut steps) = model_thread();
    install_idle_controls(&thread).await;
    let running = run(&thread);
    next_step(&mut steps)
        .await
        .respond
        .send(vec![call("wait", "wait", json!({"delayMs": 600_000}))])
        .unwrap();
    let parked = waiting(&thread).await;
    let exec_id = parked
        .execution
        .as_ref()
        .expect("active execution")
        .id
        .clone();
    assert!(thread.interrupt_execution(exec_id).await.unwrap());
    let outcome = tokio::time::timeout(Duration::from_secs(1), running)
        .await
        .expect("Turn settled")
        .unwrap();
    assert!(matches!(outcome, Err(ThreadError::Cancelled)));
    tokio::time::advance(Duration::from_secs(600)).await;
    assert_no_step(&mut steps);
    thread.close().await.unwrap();
}

//! Controlled model and author futures around the real serial Thread Owner.
use super::*;
use crate::{
    control::{ProgramTiming, discover_tools, register_run_code, task_control},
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
                "type": "object", "properties": {"code": {"type": "string"}, "wakeIntervalMs": {"type": "integer"}, "timeoutMs": {"type": "integer"}},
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
            wake_interval,
            timeout: input["timeoutMs"].as_u64().map(Duration::from_millis),
        })
    })
    .unwrap();
    let controls = [
        run_code,
        discover_tools::register().unwrap(),
        task_control::register().unwrap(),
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
    assert_eq!(names, ["discover_tools", "run_code", "task"]);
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
        .filter_map(|record| match record.content.first() {
            Some(ContextContent::Text { text }) => {
                Some(serde_json::from_str(text).expect("structured report"))
            }
            _ => None,
        })
        .collect()
}

fn assert_no_step(steps: &mut mpsc::UnboundedReceiver<ModelStep>) {
    assert!(
        matches!(steps.try_recv(), Err(mpsc::error::TryRecvError::Empty)),
        "unexpected model request"
    );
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
    assert_eq!(event[0]["resultRef"], "task:b");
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
    assert_eq!(delivered[0]["status"], "running");
    assert_no_step(&mut steps);
    tick.respond
        .send(vec![call("wait-on-tick", "task", json!({"op": "wait"}))])
        .unwrap();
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
    tick.respond
        .send(vec![call("wait-on-program", "task", json!({"op": "wait"}))])
        .unwrap();
    let terminal = next_step(&mut steps).await;
    let delivered = reports(&terminal.request.context);
    assert_eq!(
        delivered
            .iter()
            .map(|event| event["event"].as_str().unwrap())
            .collect::<Vec<_>>(),
        ["task_tick", "task_tick", "task_completed"]
    );
    for id in ["wait-on-tick", "wait-on-program"] {
        let mut matching = terminal.request.context.records.iter().filter(|record| {
            matches!(&record.source, ContextSource::ToolResult { call_id, tool_id }
                if call_id == id && tool_id == "task")
        });
        assert_eq!(
            matching.next().unwrap().content,
            [ContextContent::Text {
                text: r#"{"status":"waiting"}"#.into(),
            }]
        );
        assert!(matching.next().is_none());
    }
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
    let (thread, mut steps) = model_thread();
    let process_started = CancellationToken::new();
    let process_finish = CancellationToken::new();
    let (started, mut pid_received) = mpsc::unbounded_channel();
    install(
        &thread,
        move |_, context| {
            let started = started.clone();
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
            json!({"code":"wait", "wakeIntervalMs": -1}),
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
    tokio::time::advance(Duration::from_millis(19)).await;
    assert_no_step(&mut steps);
    tokio::time::advance(Duration::from_millis(1)).await;
    let second = next_step(&mut steps).await;
    let program_delivery = reports(&second.request.context);
    assert_eq!(program_delivery.len(), 1);
    assert_eq!(program_delivery[0]["id"], "task:waiter");
    assert_eq!(program_delivery[0]["status"], "succeeded");
    assert!(
        program_delivery[0]["preview"]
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
    assert_eq!(delivered.len(), 2);
    assert_eq!(delivered[1]["id"], pid);
    assert_eq!(delivered[1]["kind"], "process");
    assert_eq!(delivered[1]["status"], "succeeded");
    third.respond.send(vec![]).unwrap();
    assert_eq!(complete(running).await.model_steps, 3);
    assert_no_step(&mut steps);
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
        delivered[0]["preview"]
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
async fn task_wait_delivers_its_receipt_with_the_next_inbox_event() {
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
            .send(vec![call("wait", "task", json!({"op": "wait"}))])
            .unwrap();
        let sequence = match ready_sequence {
            Some(sequence) => sequence,
            None => {
                let parked = waiting(&thread).await;
                assert_no_step(&mut steps);
                assert!(!running.is_finished());
                assert_eq!(parked.consumed_messages, 0);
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
                if call_id == "wait" && tool_id == "task")
            })
            .expect("paired wait receipt");
        assert_eq!(
            receipt.content,
            [ContextContent::Text {
                text: r#"{"status":"waiting"}"#.into()
            }]
        );
        second.respond.send(vec![]).unwrap();
        assert_eq!(complete(running).await.model_steps, 2);
        assert_eq!(thread.snapshot().consumed_messages, sequence);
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
            call("wait-first", "task", json!({"op": "wait"})),
            call("list", "task", json!({"op": "list"})),
            call("wait-last", "task", json!({"op": "wait"})),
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
            assert_eq!(tool_id, "task");
            let [ContextContent::Text { text }] = record.content.as_slice() else {
                panic!("malformed task receipt");
            };
            Some((
                call_id.as_str(),
                serde_json::from_str::<Value>(text).unwrap(),
            ))
        })
        .collect::<Vec<_>>();
    assert_eq!(
        paired.iter().map(|(id, _)| *id).collect::<Vec<_>>(),
        ["wait-first", "list", "wait-last"]
    );
    assert_eq!(paired[0].1, json!({"status": "waiting"}));
    assert_eq!(paired[1].1, json!({"tasks": [], "nextCursor": null}));
    assert_eq!(paired[2].1, paired[0].1);
    assert_eq!(thread.snapshot().consumed_messages, 0);
    assert_no_step(&mut steps);
    resumed.respond.send(vec![]).unwrap();
    assert_eq!(complete(running).await.model_steps, 2);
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
    assert!(delivered[1]["preview"].as_str().unwrap().contains("green"));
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
            members
                .submit(0, "retained".into(), OpaquePayload::text("accepted"), None)
                .await
                .unwrap();
            let refused = members
                .submit(
                    0,
                    "refused".into(),
                    OpaquePayload::text(
                        "x".repeat((cold::MAX_OPERATION_OUTPUT_BYTES as usize / 4) * 3),
                    ),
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
    assert!(matches!(error, ThreadError::Model(_)), "{error:?}");
    assert!(thread.snapshot().persistence.resume_required);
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
    assert!(matches!(thread.close().await, Err(ThreadError::Storage(_))));
    thread.close_for_deletion().await.unwrap();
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
                "discover_tools",
                json!({"ids":["probe_process"]}),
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
        reports_before_save[0]["preview"]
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

mod cold_repair;
mod discovery;
mod process_admission;
mod process_observation;

mod run_boundaries;

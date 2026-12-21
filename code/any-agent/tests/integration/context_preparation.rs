use crate::support;
use crate::tool_support;

use any_agent::{
    context::{ContextContent, ContextSnapshot, ContextSource},
    model::DynModelSession,
    thread::{
        AgentHost, RuntimeFact,
        context_preparation::{
            ContextPreparation, ContextPreparationHook, ContextPreparationRequest, ContextPreparer,
        },
        input::InputPurpose,
    },
};
use std::sync::{
    Arc, Mutex,
    atomic::{AtomicUsize, Ordering},
};
use std::time::Instant;
use support::{ScriptedModel, text, turn};
use tokio_util::sync::CancellationToken;

/// Gates carry the frozen request and a one-shot release. Receiving a gate proves freeze happened;
/// an input receipt proves the owner accepted the insertion before that gate is released.
pub(super) type FrozenGate = (
    any_agent::context::ContextSnapshot,
    tokio::sync::oneshot::Sender<()>,
);

#[derive(Debug)]
struct InputBatchHook {
    gates: Option<tokio::sync::mpsc::UnboundedSender<FrozenGate>>,
}

impl ContextPreparationHook for InputBatchHook {
    async fn before_step(&self, request: ContextPreparationRequest) -> ContextPreparation {
        if let Some(gates) = &self.gates {
            let (release, wait) = tokio::sync::oneshot::channel();
            gates
                .send((request.model.context.clone(), release))
                .unwrap();
            wait.await.unwrap();
        }
        ContextPreparation::Unchanged
    }
}

struct InputBatchModel {
    gates: Option<tokio::sync::mpsc::UnboundedSender<FrozenGate>>,
    prepared: Arc<std::sync::atomic::AtomicUsize>,
    executes: tokio::sync::mpsc::UnboundedSender<FrozenGate>,
}

impl any_agent::model::ModelSession for InputBatchModel {
    async fn prepare(
        &mut self,
        request: any_agent::model::ModelRequest,
    ) -> Result<any_agent::model::PreparedModelCall, any_agent::model::ModelError> {
        self.prepared
            .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        if let Some(gates) = &self.gates {
            let (release, wait) = tokio::sync::oneshot::channel();
            gates.send((request.context.clone(), release)).unwrap();
            wait.await.unwrap();
        }
        let executes = self.executes.clone();
        Ok(any_agent::model::PreparedModelCall::new(async move {
            let (release, wait) = tokio::sync::oneshot::channel();
            executes.send((request.context.clone(), release)).unwrap();
            wait.await.unwrap();
            assert!(
                !request.cancellation.is_cancelled(),
                "a refreshed candidate must execute without a second insertion cancellation"
            );
            Ok(support::response(&request, Vec::new()))
        }))
    }

    async fn close(&mut self) -> Result<(), any_agent::model::ModelError> {
        Ok(())
    }
}

pub(super) fn batch_input(id: &str) -> any_agent::thread::input::ThreadInput {
    any_agent::thread::input::ThreadInput {
        id: id.into(),
        purpose: InputPurpose::Message,
        payload: any_agent::context::OpaquePayload::text(id),
        context: vec![text(id)],
    }
}

pub(super) async fn receive_frozen(
    receiver: &mut tokio::sync::mpsc::UnboundedReceiver<FrozenGate>,
) -> FrozenGate {
    tokio::time::timeout(std::time::Duration::from_secs(5), receiver.recv())
        .await
        .expect("the next frozen boundary must be reached")
        .expect("the candidate producer remains alive")
}

pub(super) async fn batch_idle(thread: &AgentHost) {
    let mut updates = thread.subscribe();
    tokio::time::timeout(std::time::Duration::from_secs(5), async {
        while let Some(snapshot) = updates.next().await {
            if snapshot.execution.is_none() && snapshot.inputs.is_empty() {
                return;
            }
        }
        panic!("owner closed before the input batch completed");
    })
    .await
    .unwrap();
}

pub(super) fn user_ids(context: &any_agent::context::ContextSnapshot) -> Vec<&str> {
    context
        .records
        .iter()
        .filter(|record| record.source == ContextSource::User)
        .map(|record| record.id.as_str())
        .collect()
}

pub(super) struct InputBatchFixture {
    pub(super) thread: AgentHost,
    pub(super) gates: tokio::sync::mpsc::UnboundedReceiver<FrozenGate>,
    pub(super) executes: tokio::sync::mpsc::UnboundedReceiver<FrozenGate>,
    pub(super) prepared: Arc<std::sync::atomic::AtomicUsize>,
}

impl InputBatchFixture {
    pub(super) async fn start(in_hook: bool) -> Self {
        let (gates, gate_rx) = tokio::sync::mpsc::unbounded_channel();
        let (executes, execute_rx) = tokio::sync::mpsc::unbounded_channel();
        let prepared = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let thread = support::start(
            format!("frozen-inputs-{in_hook}"),
            DynModelSession::new(InputBatchModel {
                gates: (!in_hook).then(|| gates.clone()),
                prepared: prepared.clone(),
                executes,
            }),
        )
        .await
        .unwrap();
        thread
            .set_context_preparation(Some(ContextPreparer::new(InputBatchHook {
                gates: in_hook.then_some(gates),
            })))
            .await
            .unwrap();
        thread
            .submit_input(
                batch_input("initial"),
                Some(any_agent::thread::input::InputDriverOptions {
                    max_model_steps: any_agent::thread::ModelStepLimit::Limited(
                        8.try_into().unwrap(),
                    ),
                }),
            )
            .await
            .unwrap();
        Self {
            thread,
            gates: gate_rx,
            executes: execute_rx,
            prepared,
        }
    }

    pub(super) async fn insert(&self, id: &str) {
        let receipt = self
            .thread
            .submit_input(batch_input(id), None)
            .await
            .unwrap();
        assert_eq!(receipt.state, any_agent::thread::input::InputState::Pending);
        assert!(
            self.thread
                .snapshot()
                .context
                .records
                .iter()
                .all(|record| record.id != format!("input:{id}"))
        );
    }
}

pub(super) async fn check_user_candidate_refresh(in_hook: bool) {
    let mut fixture = InputBatchFixture::start(in_hook).await;
    let (first, release) = receive_frozen(&mut fixture.gates).await;
    assert_eq!(user_ids(&first), ["input:initial"]);
    fixture.insert("second").await;
    assert!(
        fixture.executes.try_recv().is_err(),
        "old candidate must not execute"
    );
    release.send(()).unwrap();
    let (rebuilt, release) = receive_frozen(&mut fixture.gates).await;
    assert_eq!(user_ids(&rebuilt), ["input:initial", "input:second"]);
    assert!(
        fixture.executes.try_recv().is_err(),
        "refresh must precede execute"
    );
    release.send(()).unwrap();
    let (executed, release) = receive_frozen(&mut fixture.executes).await;
    assert_eq!(user_ids(&executed), ["input:initial", "input:second"]);
    assert!(fixture.gates.try_recv().is_err(), "at most one rebuild");
    release.send(()).unwrap();
    batch_idle(&fixture.thread).await;
    assert!(
        fixture.executes.try_recv().is_err(),
        "no residual empty step"
    );
    assert_eq!(
        fixture.prepared.load(std::sync::atomic::Ordering::SeqCst),
        if in_hook { 1 } else { 2 }
    );
    let effects = fixture.thread.effects().await.unwrap();
    assert_eq!(
        effects
            .iter()
            .filter_map(|effect| effect.attempt.as_ref())
            .filter(|attempt| matches!(attempt.outcome, any_agent::thread::AttemptOutcome::Running))
            .count(),
        1
    );
    fixture.thread.close().await.unwrap();
}

#[tokio::test(start_paused = true)]
async fn user_input_during_the_hook_rebuilds_before_any_candidate_executes() {
    check_user_candidate_refresh(true).await;
}

#[derive(Debug)]
struct CompactBatchOnce(std::sync::atomic::AtomicUsize);

impl ContextPreparationHook for CompactBatchOnce {
    async fn before_step(&self, request: ContextPreparationRequest) -> ContextPreparation {
        if self.0.fetch_add(1, std::sync::atomic::Ordering::SeqCst) != 0 {
            return ContextPreparation::Unchanged;
        }
        request.enter_compacting().await.unwrap();
        let mut records = request.committed_context.records.to_vec();
        records.push(any_agent::context::ContextRecord {
            id: "compact-once".into(),
            turn_id: None,
            source: ContextSource::Runtime {
                source_id: "summary".into(),
            },
            content: vec![text("committed summary")],
            tool_data: Default::default(),
            tool_calls: Vec::new(),
        });
        ContextPreparation::Prepared {
            excluded_tool_ids: Vec::new(),
            inputs: Default::default(),
            instruction_binding: None,
            rejected_mutations: Vec::new(),
            replacement: Some(any_agent::thread::ReplaceContext {
                expected_revision: request.committed_context.revision,
                reason: any_agent::thread::ContextReplacementReason::Compaction,
                records,
            }),
            facts: request.current_facts.to_vec(),
            mutations: Vec::new(),
        }
    }
}

#[tokio::test(start_paused = true)]
async fn input_after_committed_compaction_does_not_replay_the_compaction_candidate() {
    let (gates, mut gate_rx) = tokio::sync::mpsc::unbounded_channel();
    let (executes, mut execute_rx) = tokio::sync::mpsc::unbounded_channel();
    let prepared = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let thread = support::start(
        "compaction-no-refresh".into(),
        DynModelSession::new(InputBatchModel {
            gates: Some(gates),
            prepared: prepared.clone(),
            executes,
        }),
    )
    .await
    .unwrap();
    thread
        .set_context_preparation(Some(ContextPreparer::new(CompactBatchOnce(
            Default::default(),
        ))))
        .await
        .unwrap();
    thread
        .submit_input(
            batch_input("initial"),
            Some(any_agent::thread::input::InputDriverOptions {
                max_model_steps: any_agent::thread::ModelStepLimit::Limited(8.try_into().unwrap()),
            }),
        )
        .await
        .unwrap();
    let (first, release) = receive_frozen(&mut gate_rx).await;
    assert!(
        thread
            .snapshot()
            .context
            .records
            .iter()
            .any(|record| record.id == "compact-once")
    );
    assert_eq!(user_ids(&first), ["input:initial"]);
    thread
        .submit_input(batch_input("second"), None)
        .await
        .unwrap();
    release.send(()).unwrap();
    let (executed, release) = receive_frozen(&mut execute_rx).await;
    assert_eq!(user_ids(&executed), ["input:initial"]);
    assert!(
        gate_rx.try_recv().is_err(),
        "compaction is not a replayable input refresh"
    );
    release.send(()).unwrap();
    let (second, release) = receive_frozen(&mut gate_rx).await;
    assert_eq!(user_ids(&second), ["input:initial", "input:second"]);
    release.send(()).unwrap();
    let (second, release) = receive_frozen(&mut execute_rx).await;
    assert_eq!(
        second
            .records
            .iter()
            .filter(|record| record.id == "compact-once")
            .count(),
        1
    );
    release.send(()).unwrap();
    batch_idle(&thread).await;
    assert_eq!(prepared.load(std::sync::atomic::Ordering::SeqCst), 2);
    let effects = thread.effects().await.unwrap();
    assert_eq!(
        effects
            .iter()
            .flat_map(|effect| effect.context_compactions.iter())
            .filter(|event| matches!(
                event,
                any_agent::thread::ContextCompactionEvent::Started { .. }
            ))
            .count(),
        1
    );
    assert_eq!(
        effects
            .iter()
            .flat_map(|effect| effect.context_compactions.iter())
            .filter(|event| matches!(
                event,
                any_agent::thread::ContextCompactionEvent::Finished { .. }
            ))
            .count(),
        1
    );
    thread.close().await.unwrap();
}

#[tokio::test(start_paused = true)]
async fn runtime_switch_during_preparation_does_not_execute_the_retired_candidate() {
    struct Replacement(Arc<Mutex<Vec<any_agent::context::ContextSnapshot>>>);
    impl any_agent::model::Model for Replacement {
        async fn open_session(&self) -> Result<DynModelSession, any_agent::model::ModelError> {
            let (mut model, _) = ScriptedModel::new(&[]);
            model.requests = self.0.clone();
            Ok(DynModelSession::new(model))
        }
    }
    for in_hook in [true, false] {
        let mut fixture = InputBatchFixture::start(in_hook).await;
        let (_, release) = receive_frozen(&mut fixture.gates).await;
        let requests = Arc::new(Mutex::new(Vec::new()));
        let model = any_agent::thread::RuntimeModel::new(
            "replacement".into(),
            any_agent::model::ModelFactory::new(Replacement(requests.clone())),
            None,
        );
        let mut update = any_agent::thread::RuntimeBundle::model_only(
            &fixture.thread,
            &fixture.thread.snapshot(),
            model,
        );
        update.wait_for_model_before_input = true;
        let mut receipt = fixture.thread.apply_runtime_update(update).await.unwrap();
        receipt.prepared().await.unwrap();
        fixture.insert("second").await;
        release.send(()).unwrap();
        tokio::time::timeout(std::time::Duration::from_secs(5), receipt.installed())
            .await
            .unwrap()
            .unwrap();
        batch_idle(&fixture.thread).await;
        assert!(
            fixture.executes.try_recv().is_err(),
            "the retired candidate must never execute"
        );
        let snapshots = requests.lock().unwrap().clone();
        assert_eq!(snapshots.len(), 1);
        assert_eq!(user_ids(&snapshots[0]), ["input:initial", "input:second"]);
        assert_eq!(
            fixture
                .thread
                .snapshot()
                .runtime_bundle
                .model_identity
                .as_deref(),
            Some("replacement")
        );
        fixture.thread.close().await.unwrap();
    }
}

#[tokio::test(start_paused = true)]
async fn receipt_waits_for_its_exact_ticket_not_an_unrelated_same_label_lease() {
    use any_agent::{
        context::OpaquePayload,
        model::{ModelError, ModelRequest, ModelSession, PreparedModelCall},
        tool::{
            ToolOutput,
            opaque::{CallContext, ToolError},
        },
    };
    struct TicketProgram(any_agent::thread::WakeTicket);
    impl pl_agent_tool::Tool for TicketProgram {
        type Input = OpaquePayload;
        type Context = CallContext;
        type Output = ToolOutput;
        type Error = ToolError;
        fn definition(&self) -> &pl_agent_tool::ToolDefinition {
            crate::native_program::definition()
        }
        async fn execute(&self, _: OpaquePayload, _: CallContext) -> Result<ToolOutput, ToolError> {
            Ok(ToolOutput::json(serde_json::json!({"accepted": true}))
                .with_receipt_wake(Some(self.0.clone())))
        }
    }
    struct TicketModel {
        first: bool,
        inner: InputBatchModel,
    }
    impl ModelSession for TicketModel {
        async fn prepare(
            &mut self,
            request: ModelRequest,
        ) -> Result<PreparedModelCall, ModelError> {
            if !std::mem::take(&mut self.first) {
                return self.inner.prepare(request).await;
            }
            Ok(PreparedModelCall::new(async move {
                Ok(support::response(
                    &request,
                    vec![any_agent::model::ModelToolCall {
                        call_id: "ticket-submit".into(),
                        tool_id: "run_code".into(),
                        arguments: OpaquePayload::text("{}"),
                        presentation_contract: None,
                        rejection: None,
                    }],
                ))
            }))
        }
        async fn close(&mut self) -> Result<(), ModelError> {
            Ok(())
        }
    }
    let (gates, mut gate_rx) = tokio::sync::mpsc::unbounded_channel();
    let (executes, mut execute_rx) = tokio::sync::mpsc::unbounded_channel();
    let prepared = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let thread = support::start(
        "exact-ticket".into(),
        DynModelSession::new(TicketModel {
            first: true,
            inner: InputBatchModel {
                gates: Some(gates),
                prepared: prepared.clone(),
                executes,
            },
        }),
    )
    .await
    .unwrap();
    let exact = thread.acquire_wake_lease("same-label").unwrap();
    let unrelated = thread.acquire_wake_lease("same-label").unwrap();
    thread
        .register_tools(crate::native_program::controls(vec![
            crate::native_program::program(TicketProgram(exact.ticket())),
        ]))
        .await
        .unwrap();
    thread
        .submit_input(
            batch_input("initial"),
            Some(any_agent::thread::input::InputDriverOptions {
                max_model_steps: any_agent::thread::ModelStepLimit::Limited(8.try_into().unwrap()),
            }),
        )
        .await
        .unwrap();
    let mut updates = thread.subscribe();
    let receipt_sequence = tokio::time::timeout(std::time::Duration::from_secs(5), async {
        while let Some(snapshot) = updates.next().await {
            if snapshot.wake_messages_through > snapshot.consumed_messages
                && snapshot.execution.as_ref().is_some_and(|execution| {
                    execution.phase == any_agent::thread::ExecutionPhase::Waiting
                })
            {
                return snapshot.wake_messages_through;
            }
        }
        panic!("receipt must park on the exact ticket");
    })
    .await
    .unwrap();
    assert!(gate_rx.try_recv().is_err());
    unrelated.release();
    thread
        .capture_current(CancellationToken::new())
        .await
        .unwrap();
    assert!(
        gate_rx.try_recv().is_err(),
        "same label is not the same ticket"
    );
    tokio::time::advance(std::time::Duration::from_secs(600)).await;
    assert_eq!(prepared.load(std::sync::atomic::Ordering::SeqCst), 0);
    exact.release();
    let (context, release) = receive_frozen(&mut gate_rx).await;
    assert_eq!(
        context
            .records
            .iter()
            .filter(|record| record.id == format!("inbox:{receipt_sequence}"))
            .count(),
        1
    );
    release.send(()).unwrap();
    let (_, release) = receive_frozen(&mut execute_rx).await;
    assert_eq!(thread.snapshot().consumed_messages, receipt_sequence);
    release.send(()).unwrap();
    batch_idle(&thread).await;
    assert_eq!(prepared.load(std::sync::atomic::Ordering::SeqCst), 1);
    assert!(gate_rx.try_recv().is_err());
    thread.close().await.unwrap();
}

fn batch_report(id: &str) -> any_agent::thread::inbox::ThreadMessage {
    any_agent::thread::inbox::ThreadMessage {
        id: id.into(),
        source_id: "agent:child".into(),
        kind: any_agent::context::AgentMessageKind::Report,
        payload: any_agent::context::OpaquePayload::text(id),
        context: vec![text(id)],
    }
}

// Model the producer-owned terminal envelope, not the task reducer. The owner must treat the
// payload as opaque and derive wake eligibility and tick suppression from the public envelope.
fn batch_terminal(source: &str) -> any_agent::thread::inbox::ThreadMessage {
    any_agent::thread::inbox::ThreadMessage {
        id: format!("task-result:{source}"),
        source_id: source.into(),
        kind: any_agent::context::AgentMessageKind::Report,
        payload: any_agent::context::OpaquePayload::new(
            "pl.core.tool-result-reference",
            1,
            format!("result:{source}"),
        )
        .unwrap(),
        context: vec![text(source)],
    }
}

struct BackgroundBatchModel {
    first: bool,
    inner: InputBatchModel,
}

impl any_agent::model::ModelSession for BackgroundBatchModel {
    async fn prepare(
        &mut self,
        request: any_agent::model::ModelRequest,
    ) -> Result<any_agent::model::PreparedModelCall, any_agent::model::ModelError> {
        if !std::mem::take(&mut self.first) {
            return any_agent::model::ModelSession::prepare(&mut self.inner, request).await;
        }
        Ok(any_agent::model::PreparedModelCall::new(async move {
            Ok(support::response(
                &request,
                vec![any_agent::model::ModelToolCall {
                    call_id: "batch-bootstrap".into(),
                    tool_id: "run_code".into(),
                    arguments: any_agent::context::OpaquePayload::text("{}"),
                    presentation_contract: None,
                    rejection: None,
                }],
            ))
        }))
    }

    async fn close(&mut self) -> Result<(), any_agent::model::ModelError> {
        Ok(())
    }
}

struct BatchProcess {
    label: &'static str,
    started: CancellationToken,
    release: CancellationToken,
}

impl pl_agent_tool::Tool for BatchProcess {
    type Input = any_agent::context::OpaquePayload;
    type Context = any_agent::tool::opaque::CallContext;
    type Output = any_agent::tool::ToolOutput;
    type Error = any_agent::tool::opaque::ToolError;

    fn definition(&self) -> &pl_agent_tool::ToolDefinition {
        static DEFINITION: std::sync::LazyLock<pl_agent_tool::ToolDefinition> =
            std::sync::LazyLock::new(|| {
                pl_agent_tool::ToolDefinition::text(
                    "batch-process",
                    "Frozen-batch background fixture",
                )
                .unwrap()
            });
        &DEFINITION
    }

    async fn execute(
        &self,
        _: Self::Input,
        context: Self::Context,
    ) -> Result<Self::Output, Self::Error> {
        let access = context.tasks.as_ref().unwrap();
        let bootstrap = access
            .take_process_bootstrap()
            .expect("real Process admission");
        assert_eq!(
            bootstrap.into_reservation::<String>().unwrap(),
            access.current_task_id()
        );
        self.started.cancel();
        tokio::select! {
            () = self.release.cancelled() => Ok(any_agent::tool::ToolOutput::text(format!("{} finished", self.label))),
            () = context.cancellation.cancelled() => Err(any_agent::tool::opaque::ToolError::new(any_agent::thread::ThreadError::Cancelled)),
        }
    }
}

struct SpawnBatchProcesses {
    ready: Mutex<Option<tokio::sync::oneshot::Sender<[String; 2]>>>,
}

impl pl_agent_tool::Tool for SpawnBatchProcesses {
    type Input = any_agent::context::OpaquePayload;
    type Context = any_agent::tool::opaque::CallContext;
    type Output = any_agent::tool::ToolOutput;
    type Error = any_agent::tool::opaque::ToolError;

    fn definition(&self) -> &pl_agent_tool::ToolDefinition {
        crate::native_program::definition()
    }

    async fn execute(
        &self,
        _: Self::Input,
        context: Self::Context,
    ) -> Result<Self::Output, Self::Error> {
        let access = context.tasks.as_ref().unwrap();
        let a = access
            .spawn_nested(
                "background-a".into(),
                any_agent::context::OpaquePayload::text("a"),
            )
            .await
            .map_err(any_agent::tool::opaque::ToolError::new)?;
        let b = access
            .spawn_nested(
                "background-b".into(),
                any_agent::context::OpaquePayload::text("b"),
            )
            .await
            .map_err(any_agent::tool::opaque::ToolError::new)?;
        self.ready
            .lock()
            .unwrap()
            .take()
            .unwrap()
            .send([a.id, b.id])
            .unwrap();
        Ok(any_agent::tool::ToolOutput::text(
            "both processes admitted".into(),
        ))
    }
}

async fn background_batch_fixture(
    in_hook: bool,
) -> (InputBatchFixture, [CancellationToken; 2], [String; 2]) {
    use any_agent::tool::opaque::{ProcessAdmission, ProcessBootstrap, RuntimeTool};
    let (gates, gate_rx) = tokio::sync::mpsc::unbounded_channel();
    let (executes, execute_rx) = tokio::sync::mpsc::unbounded_channel();
    let prepared = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let thread = support::start(
        format!("background-batch-{in_hook}"),
        DynModelSession::new(BackgroundBatchModel {
            first: true,
            inner: InputBatchModel {
                gates: (!in_hook).then(|| gates.clone()),
                prepared: prepared.clone(),
                executes,
            },
        }),
    )
    .await
    .unwrap();
    let releases = [CancellationToken::new(), CancellationToken::new()];
    let started = [CancellationToken::new(), CancellationToken::new()];
    let (ready, processes) = tokio::sync::oneshot::channel();
    let mut registrations = Vec::new();
    for (index, label) in ["background-a", "background-b"].into_iter().enumerate() {
        registrations.push(
            tool_support::prepare_text(label, label)
                .unwrap()
                .attach(RuntimeTool::new(BatchProcess {
                    label,
                    started: started[index].clone(),
                    release: releases[index].clone(),
                }))
                .with_process_spawn(ProcessAdmission::new(
                    |_| Ok("workspace".into()),
                    |admission, domain| {
                        Ok(ProcessBootstrap::new(
                            domain.to_owned(),
                            admission.task_id.to_owned(),
                        ))
                    },
                )),
        );
    }
    registrations.push(crate::native_program::program(SpawnBatchProcesses {
        ready: Mutex::new(Some(ready)),
    }));
    thread
        .register_tools(crate::native_program::controls(registrations))
        .await
        .unwrap();
    thread
        .step(any_agent::thread::StepInput {
            turn_id: "bootstrap".into(),
            attempt_id: "bootstrap-attempt".into(),
            content: Vec::new(),
            cancellation: CancellationToken::new(),
        })
        .await
        .unwrap();
    let ids = tokio::time::timeout(std::time::Duration::from_secs(5), processes)
        .await
        .unwrap()
        .unwrap();
    for signal in &started {
        tokio::time::timeout(std::time::Duration::from_secs(5), signal.cancelled())
            .await
            .unwrap();
    }
    tokio::time::timeout(
        std::time::Duration::from_secs(5),
        thread.wait_task("task:batch-bootstrap", CancellationToken::new()),
    )
    .await
    .unwrap()
    .unwrap();
    thread
        .set_context_preparation(Some(ContextPreparer::new(InputBatchHook {
            gates: in_hook.then_some(gates),
        })))
        .await
        .unwrap();
    thread
        .submit_input(
            batch_input("initial"),
            Some(any_agent::thread::input::InputDriverOptions {
                max_model_steps: any_agent::thread::ModelStepLimit::Limited(8.try_into().unwrap()),
            }),
        )
        .await
        .unwrap();
    (
        InputBatchFixture {
            thread,
            gates: gate_rx,
            executes: execute_rx,
            prepared,
        },
        releases,
        ids,
    )
}

#[tokio::test(start_paused = true)]
async fn real_background_terminals_and_insertions_share_one_refreshed_request() {
    for in_hook in [true, false] {
        let (mut fixture, releases, task_ids) = background_batch_fixture(in_hook).await;
        let (first, release) = receive_frozen(&mut fixture.gates).await;
        assert_eq!(user_ids(&first), ["input:initial"]);
        let turn_id = first
            .records
            .iter()
            .find(|record| record.id == "input:initial")
            .unwrap()
            .turn_id
            .clone()
            .unwrap();
        let through = fixture.thread.snapshot().inbox_sequence;
        for (signal, id) in releases.iter().zip(&task_ids) {
            assert_eq!(
                fixture.thread.snapshot().tasks[id].status,
                any_agent::thread::task::TaskStatus::Running
            );
            signal.cancel();
            let result = tokio::time::timeout(
                std::time::Duration::from_secs(5),
                fixture.thread.wait_task(id, CancellationToken::new()),
            )
            .await
            .unwrap()
            .unwrap();
            assert!(matches!(
                result.outcome,
                any_agent::thread::ToolOutcome::Succeeded
            ));
        }
        let mut updates = fixture.thread.subscribe();
        tokio::time::timeout(std::time::Duration::from_secs(5), async {
            while let Some(snapshot) = updates.next().await {
                if task_ids.iter().all(|id| {
                    snapshot.inbox.iter().any(|record| {
                        record.is_task_completion() && &record.message.source_id == id
                    })
                }) {
                    return;
                }
            }
            panic!("both background terminals must reach the inbox");
        })
        .await
        .unwrap();
        for (id, label) in task_ids.iter().zip(["background-a", "background-b"]) {
            let snapshot = fixture.thread.snapshot();
            let terminal = snapshot
                .inbox
                .iter()
                .find(|record| record.is_task_completion() && &record.message.source_id == id)
                .expect("the owner committed the background terminal");
            assert!(terminal.sequence > through);
            assert!(
                serde_json::to_string(&terminal.message.context)
                    .unwrap()
                    .contains(&format!("{label} finished"))
            );
        }
        fixture
            .thread
            .send_message(batch_report("passive"))
            .await
            .unwrap();
        let wake_through = fixture
            .thread
            .send_message_wake_if_active(batch_report("waking"))
            .await
            .unwrap();
        fixture.insert("second").await;
        fixture.insert("third").await;
        let expected: Vec<_> = fixture
            .thread
            .snapshot()
            .inbox
            .iter()
            .filter(|record| record.sequence > through)
            .cloned()
            .collect();
        assert_eq!(expected.len(), 4);
        assert!(fixture.executes.try_recv().is_err());
        release.send(()).unwrap();
        let (rebuilt, release) = receive_frozen(&mut fixture.gates).await;
        assert_eq!(
            user_ids(&rebuilt),
            ["input:initial", "input:second", "input:third"]
        );
        assert!(
            fixture.executes.try_recv().is_err(),
            "the old candidate was not executed"
        );
        release.send(()).unwrap();
        let (executed, release) = receive_frozen(&mut fixture.executes).await;
        assert_eq!(
            user_ids(&executed),
            ["input:initial", "input:second", "input:third"]
        );
        let delivered: Vec<_> = executed
            .records
            .iter()
            .filter(|record| {
                expected
                    .iter()
                    .any(|accepted| record.id == format!("inbox:{}", accepted.sequence))
            })
            .collect();
        assert_eq!(delivered.len(), expected.len());
        for (actual, accepted) in delivered.iter().zip(&expected) {
            assert_eq!(actual.id, format!("inbox:{}", accepted.sequence));
            assert_eq!(
                actual.source,
                ContextSource::AgentMessage {
                    source_id: accepted.message.source_id.clone(),
                    purpose: accepted.message.kind,
                }
            );
            assert_eq!(actual.content, accepted.message.context);
        }
        assert_eq!(fixture.thread.snapshot().consumed_messages, wake_through);
        release.send(()).unwrap();
        batch_idle(&fixture.thread).await;
        assert!(
            fixture.gates.try_recv().is_err(),
            "no second refresh or residual empty step"
        );
        assert!(fixture.executes.try_recv().is_err());
        assert_eq!(
            fixture.prepared.load(std::sync::atomic::Ordering::SeqCst),
            if in_hook { 1 } else { 2 }
        );
        let effects = fixture.thread.effects().await.unwrap();
        assert_eq!(
            effects
                .iter()
                .filter_map(|effect| effect.attempt.as_ref())
                .filter(|attempt| attempt.turn_id == turn_id
                    && matches!(attempt.outcome, any_agent::thread::AttemptOutcome::Running))
                .count(),
            1
        );
        assert_eq!(
            effects
                .iter()
                .filter_map(|effect| effect.attempt.as_ref())
                .filter(|attempt| attempt.turn_id == turn_id
                    && !matches!(attempt.outcome, any_agent::thread::AttemptOutcome::Running))
                .count(),
            1
        );
        assert_eq!(
            effects
                .iter()
                .filter_map(|effect| effect.turn.as_ref())
                .filter(|turn| turn.turn_id == turn_id
                    && turn.state != any_agent::thread::TurnState::Running)
                .count(),
            1
        );
        fixture.thread.close().await.unwrap();
    }
}

#[tokio::test(start_paused = true)]
async fn mixed_eligible_sources_refresh_once_and_execute_one_complete_request() {
    for in_hook in [true, false] {
        let mut fixture = InputBatchFixture::start(in_hook).await;
        let (_, release) = receive_frozen(&mut fixture.gates).await;
        let mut expected = Vec::new();
        for source in ["task:a", "task:b"] {
            let sequence = fixture
                .thread
                .send_message_wake_if_active(batch_terminal(source))
                .await
                .unwrap();
            expected.push((sequence, source, source));
        }
        let sequence = fixture
            .thread
            .send_message(batch_report("passive"))
            .await
            .unwrap();
        expected.push((sequence, "agent:child", "passive"));
        let sequence = fixture
            .thread
            .send_message_wake_if_active(batch_report("waking"))
            .await
            .unwrap();
        expected.push((sequence, "agent:child", "waking"));
        fixture.insert("second").await;
        fixture.insert("third").await;
        assert!(fixture.executes.try_recv().is_err());
        release.send(()).unwrap();
        let (rebuilt, release) = receive_frozen(&mut fixture.gates).await;
        assert_eq!(
            user_ids(&rebuilt),
            ["input:initial", "input:second", "input:third"]
        );
        release.send(()).unwrap();
        let (executed, release) = receive_frozen(&mut fixture.executes).await;
        assert_eq!(
            user_ids(&executed),
            ["input:initial", "input:second", "input:third"]
        );
        let messages: Vec<_> = executed
            .records
            .iter()
            .filter(|record| matches!(record.source, ContextSource::AgentMessage { .. }))
            .collect();
        assert_eq!(messages.len(), expected.len());
        for (record, (sequence, source, body)) in messages.iter().zip(&expected) {
            assert_eq!(record.id, format!("inbox:{sequence}"));
            assert_eq!(
                record.source,
                ContextSource::AgentMessage {
                    source_id: (*source).into(),
                    purpose: any_agent::context::AgentMessageKind::Report,
                }
            );
            assert_eq!(record.content, [text(body)]);
        }
        assert_eq!(fixture.thread.snapshot().consumed_messages, sequence);
        release.send(()).unwrap();
        batch_idle(&fixture.thread).await;
        assert!(fixture.executes.try_recv().is_err());
        assert!(
            fixture.gates.try_recv().is_err(),
            "exactly one refresh, no empty tail"
        );
        assert_eq!(
            fixture.prepared.load(std::sync::atomic::Ordering::SeqCst),
            if in_hook { 1 } else { 2 }
        );
        fixture.thread.close().await.unwrap();
    }
}

#[tokio::test(start_paused = true)]
async fn a_task_terminal_alone_refreshes_and_suppresses_its_older_tick() {
    for (in_hook, include_tick) in [(true, false), (false, false), (true, true), (false, true)] {
        let mut fixture = InputBatchFixture::start(in_hook).await;
        let (_, release) = receive_frozen(&mut fixture.gates).await;
        let next = fixture.thread.snapshot().inbox_sequence + 1;
        let tick = if include_tick {
            Some(
                fixture
                    .thread
                    .send_message_wake_if_active(any_agent::thread::inbox::ThreadMessage {
                        id: format!("task-tick:{next}"),
                        source_id: "task:a".into(),
                        kind: any_agent::context::AgentMessageKind::Report,
                        payload: any_agent::context::OpaquePayload::new(
                            "pl.core.task-tick",
                            1,
                            "tick",
                        )
                        .unwrap(),
                        context: vec![text("obsolete tick")],
                    })
                    .await
                    .unwrap(),
            )
        } else {
            None
        };
        if let Some(tick) = tick {
            assert_eq!(tick, next);
        }
        let terminal = fixture
            .thread
            .send_message_wake_if_active(batch_terminal("task:a"))
            .await
            .unwrap();
        release.send(()).unwrap();
        let (rebuilt, release) = receive_frozen(&mut fixture.gates).await;
        if let Some(tick) = tick {
            assert!(
                !rebuilt
                    .records
                    .iter()
                    .any(|record| record.id == format!("inbox:{tick}"))
            );
        }
        assert_eq!(
            rebuilt
                .records
                .iter()
                .filter(|record| record.id == format!("inbox:{terminal}"))
                .count(),
            1
        );
        release.send(()).unwrap();
        let (_, release) = receive_frozen(&mut fixture.executes).await;
        assert_eq!(
            fixture.thread.snapshot().consumed_messages,
            terminal,
            "a suppressed tick is still inside the frozen consumption watermark"
        );
        release.send(()).unwrap();
        batch_idle(&fixture.thread).await;
        assert!(fixture.executes.try_recv().is_err());
        fixture.thread.close().await.unwrap();
    }
}

#[tokio::test(start_paused = true)]
async fn passive_report_alone_does_not_rebuild_a_frozen_candidate() {
    for in_hook in [true, false] {
        let mut fixture = InputBatchFixture::start(in_hook).await;
        let (_, release) = receive_frozen(&mut fixture.gates).await;
        let sequence = fixture
            .thread
            .send_message(batch_report("passive"))
            .await
            .unwrap();
        release.send(()).unwrap();
        let (executed, release) = receive_frozen(&mut fixture.executes).await;
        assert!(
            !executed
                .records
                .iter()
                .any(|record| record.id == format!("inbox:{sequence}"))
        );
        assert_eq!(fixture.thread.snapshot().consumed_messages, 0);
        assert!(fixture.gates.try_recv().is_err());
        release.send(()).unwrap();
        batch_idle(&fixture.thread).await;
        assert!(fixture.executes.try_recv().is_err());
        fixture.insert("next").await;
        let (_, release) = receive_frozen(&mut fixture.gates).await;
        release.send(()).unwrap();
        let (executed, release) = receive_frozen(&mut fixture.executes).await;
        assert_eq!(
            executed
                .records
                .iter()
                .filter(|record| record.id == format!("inbox:{sequence}"))
                .count(),
            1
        );
        release.send(()).unwrap();
        batch_idle(&fixture.thread).await;
        assert_eq!(fixture.thread.snapshot().consumed_messages, sequence);
        fixture.thread.close().await.unwrap();
    }
}

#[tokio::test(start_paused = true)]
async fn a_rebuilt_batch_is_immutable_and_commits_only_its_own_watermark() {
    for in_hook in [true, false] {
        let mut fixture = InputBatchFixture::start(in_hook).await;
        let (_, release) = receive_frozen(&mut fixture.gates).await;
        let passive = fixture
            .thread
            .send_message(batch_report("passive"))
            .await
            .unwrap();
        let waking = fixture
            .thread
            .send_message_wake_if_active(batch_report("waking"))
            .await
            .unwrap();
        fixture.insert("second").await;
        release.send(()).unwrap();
        let (rebuilt, release) = receive_frozen(&mut fixture.gates).await;
        assert_eq!(user_ids(&rebuilt), ["input:initial", "input:second"]);
        let messages: Vec<_> = rebuilt
            .records
            .iter()
            .filter(|record| matches!(record.source, ContextSource::AgentMessage { .. }))
            .collect();
        assert_eq!(
            messages
                .iter()
                .map(|record| record.id.clone())
                .collect::<Vec<_>>(),
            [format!("inbox:{passive}"), format!("inbox:{waking}")]
        );
        assert!(messages.iter().all(|record| record.source
            == ContextSource::AgentMessage {
                source_id: "agent:child".into(),
                purpose: any_agent::context::AgentMessageKind::Report,
            }));
        assert_eq!(messages[0].content, [text("passive")]);
        assert_eq!(messages[1].content, [text("waking")]);
        fixture.insert("third").await;
        let late = fixture
            .thread
            .send_message(batch_report("after-refreeze"))
            .await
            .unwrap();
        release.send(()).unwrap();
        let (executed, release) = receive_frozen(&mut fixture.executes).await;
        assert_eq!(user_ids(&executed), ["input:initial", "input:second"]);
        assert_eq!(fixture.thread.snapshot().consumed_messages, waking);
        assert!(
            fixture
                .thread
                .snapshot()
                .inputs
                .iter()
                .any(|record| record.input.id == "third"
                    && record.state == any_agent::thread::input::InputState::Pending)
        );
        assert!(
            fixture.gates.try_recv().is_err(),
            "a second refresh would starve execution"
        );
        release.send(()).unwrap();
        let (next, release) = receive_frozen(&mut fixture.gates).await;
        assert_eq!(
            user_ids(&next),
            ["input:initial", "input:second", "input:third"]
        );
        release.send(()).unwrap();
        let (next, release) = receive_frozen(&mut fixture.executes).await;
        for sequence in [passive, waking, late] {
            assert_eq!(
                next.records
                    .iter()
                    .filter(|record| record.id == format!("inbox:{sequence}"))
                    .count(),
                1
            );
        }
        assert_eq!(fixture.thread.snapshot().consumed_messages, late);
        release.send(()).unwrap();
        batch_idle(&fixture.thread).await;
        assert!(fixture.executes.try_recv().is_err(), "no empty tail step");
        fixture.thread.close().await.unwrap();
    }
}

#[derive(Debug)]
struct ObserveTurnInput(Arc<Mutex<Vec<Option<any_agent::thread::input::ThreadInput>>>>);

impl ContextPreparationHook for ObserveTurnInput {
    async fn before_step(&self, request: ContextPreparationRequest) -> ContextPreparation {
        self.0.lock().unwrap().push(request.turn_input);
        ContextPreparation::Unchanged
    }
}

#[tokio::test]
async fn preparation_exposes_only_the_pending_turn_initiator_not_later_tool_steps() {
    use any_agent::{
        context::OpaquePayload,
        thread::input::{InputDriverOptions, ThreadInput},
    };
    let (model, _) = ScriptedModel::new(&["record"]);
    let thread = crate::support::start("turn-input".into(), DynModelSession::new(model))
        .await
        .unwrap();
    let seen = Arc::new(Mutex::new(Vec::new()));
    let calls = Arc::new(Mutex::new(Vec::new()));
    thread
        .register_tools(crate::native_program::controls(vec![tool_support::tool(
            "record", &calls,
        )]))
        .await
        .unwrap();
    thread
        .set_context_preparation(Some(ContextPreparer::new(ObserveTurnInput(seen.clone()))))
        .await
        .unwrap();
    let mut expected = Vec::new();
    for id in ["first", "next"] {
        let input = ThreadInput {
            id: id.into(),
            purpose: InputPurpose::Message,
            payload: OpaquePayload::text(format!("opaque {id}")),
            context: vec![text(&format!("user input {id}"))],
        };
        expected.extend([Some(input.clone()), None]);
        let request = turn(id);
        let mut updates = thread.subscribe();
        thread
            .submit_input(
                input,
                Some(InputDriverOptions {
                    max_model_steps: request.max_model_steps,
                }),
            )
            .await
            .unwrap();
        tokio::time::timeout(std::time::Duration::from_secs(5), async {
            while let Some(snapshot) = updates.next().await {
                if snapshot.inputs.is_empty() && snapshot.execution.is_none() {
                    return;
                }
            }
        })
        .await
        .expect("immediate input completed");
    }
    // User-shaped context without admitted input is not a new host input identity.
    thread.run_turn(turn("direct-context")).await.unwrap();
    expected.extend([None, None]);
    assert_eq!(*seen.lock().unwrap(), expected);
    assert_eq!(calls.lock().unwrap().len(), 3);
    thread.close().await.unwrap();
}

struct CapacityModel {
    observed: Arc<Mutex<Vec<any_agent::context::ContextSnapshot>>>,
    dispatched: Arc<std::sync::atomic::AtomicUsize>,
    always_exceeds: bool,
    during_execution: bool,
    grants_recovery: bool,
    fail_after_local_recovery: bool,
}
impl any_agent::model::ModelSession for CapacityModel {
    async fn prepare(
        &mut self,
        request: any_agent::model::ModelRequest,
    ) -> Result<any_agent::model::PreparedModelCall, any_agent::model::ModelError> {
        self.observed.lock().unwrap().push(request.context.clone());
        let input_bytes = serde_json::to_vec(&request.context.records).unwrap().len();
        if let Some(grant) = request
            .stream
            .as_ref()
            .and_then(|members| members.context_recovery())
        {
            assert!(
                grant
                    .consume(&request.thread_id, &request.turn_id, input_bytes, 2)
                    .is_none()
            );
            let (_, retry, _) = grant
                .consume(&request.thread_id, &request.turn_id, input_bytes, 1)
                .unwrap();
            assert_eq!(retry, 1);
            assert!(
                grant
                    .consume(&request.thread_id, &request.turn_id, input_bytes, 1)
                    .is_none()
            );
        }
        let exceeds = self.always_exceeds
            || request
                .context
                .records
                .iter()
                .any(|record| record.id == "large-history");
        if exceeds && !self.during_execution {
            return Err(any_agent::model::ModelError {
                context_recovery: None,
                kind: any_agent::model::ModelFailureKind::ContextLimit,
                details: None,
                usage: Default::default(),
                source: None,
            });
        }
        let dispatched = self.dispatched.clone();
        let fail_after_local_recovery = self.fail_after_local_recovery;
        let grants_recovery = self.grants_recovery;
        Ok(any_agent::model::PreparedModelCall::new(async move {
            dispatched.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            if exceeds || fail_after_local_recovery {
                return Err(any_agent::model::ModelError {
                    context_recovery: grants_recovery.then(|| {
                        Box::new(any_agent::model::ModelContextRecovery::new(
                            request.thread_id.clone(),
                            request.turn_id.clone(),
                            request.attempt_id.clone(),
                            1,
                            input_bytes,
                            1,
                            None,
                        ))
                    }),
                    kind: any_agent::model::ModelFailureKind::ContextLimit,
                    details: None,
                    usage: Default::default(),
                    source: None,
                });
            }
            Ok(support::response(&request, vec![]))
        }))
    }
    async fn close(&mut self) -> Result<(), any_agent::model::ModelError> {
        Ok(())
    }
}
#[derive(Debug)]
struct CapacityRecovery(Arc<Mutex<Vec<bool>>>);
impl ContextPreparationHook for CapacityRecovery {
    async fn before_step(&self, request: ContextPreparationRequest) -> ContextPreparation {
        self.0.lock().unwrap().push(request.force_compaction);
        if !request.force_compaction {
            return ContextPreparation::Unchanged;
        }
        let mut records = vec![any_agent::context::ContextRecord {
            id: "reduced".into(),
            turn_id: None,
            source: ContextSource::Runtime {
                source_id: "summary".into(),
            },
            content: vec![text("completed history")],
            tool_data: Default::default(),
            tool_calls: vec![],
        }];
        records.extend(
            request
                .committed_context
                .records
                .iter()
                .filter(|record| record.source == ContextSource::User)
                .cloned(),
        );
        ContextPreparation::Prepared {
            excluded_tool_ids: Vec::new(),
            inputs: Default::default(),
            instruction_binding: None,
            rejected_mutations: vec![],
            replacement: Some(any_agent::thread::ReplaceContext {
                expected_revision: request.committed_context.revision,
                reason: any_agent::thread::ContextReplacementReason::Compaction,
                records,
            }),
            facts: request.current_facts.to_vec(),
            mutations: vec![],
        }
    }
}

#[tokio::test]
async fn context_overflow_recovers_once_and_consumes_input_once() {
    for (during_execution, always_exceeds, step_limit, grants_recovery) in [
        (false, false, 3, false),
        (false, true, 3, false),
        (true, false, 3, true),
        (true, true, 3, true),
        (true, false, 1, true),
        (true, false, 3, false),
    ] {
        let observed = Arc::new(Mutex::new(Vec::new()));
        let dispatched = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let preparations = Arc::new(Mutex::new(Vec::new()));
        let thread = crate::support::start(
            format!("capacity-{always_exceeds}"),
            DynModelSession::new(CapacityModel {
                observed: observed.clone(),
                dispatched: dispatched.clone(),
                always_exceeds,
                during_execution,
                grants_recovery,
                fail_after_local_recovery: false,
            }),
        )
        .await
        .unwrap();
        thread
            .replace_context(any_agent::thread::ReplaceContext {
                expected_revision: 0,
                reason: any_agent::thread::ContextReplacementReason::Rebuild,
                records: vec![any_agent::context::ContextRecord {
                    id: "large-history".into(),
                    turn_id: None,
                    source: ContextSource::Runtime {
                        source_id: "history".into(),
                    },
                    content: vec![text("oversized committed history")],
                    tool_data: Default::default(),
                    tool_calls: vec![],
                }],
            })
            .await
            .unwrap();
        thread
            .set_context_preparation(Some(ContextPreparer::new(CapacityRecovery(
                preparations.clone(),
            ))))
            .await
            .unwrap();
        let mut input = turn("single-input");
        input.max_model_steps =
            any_agent::thread::ModelStepLimit::Limited(step_limit.try_into().unwrap());
        let result = thread.run_turn(input).await;
        let cannot_recover = during_execution && (step_limit == 1 || !grants_recovery);
        assert_eq!(
            result.is_err(),
            always_exceeds || cannot_recover,
            "during_execution={during_execution}"
        );
        assert!(thread.snapshot().model_execution.is_none());
        assert_eq!(
            *preparations.lock().unwrap(),
            if cannot_recover {
                vec![false]
            } else if during_execution {
                vec![false, true, false]
            } else {
                vec![false, true]
            }
        );
        {
            let requests = observed.lock().unwrap();
            assert_eq!(requests.len(), if cannot_recover { 1 } else { 2 });
            for request in requests.iter() {
                assert_eq!(
                    request
                        .records
                        .iter()
                        .filter(|record| record.source == ContextSource::User)
                        .count(),
                    1
                );
            }
        }
        assert_eq!(
            dispatched.load(std::sync::atomic::Ordering::Relaxed),
            if cannot_recover {
                1
            } else if during_execution {
                2
            } else {
                usize::from(!always_exceeds)
            }
        );
        thread.close().await.unwrap();
    }
}

struct MeasuredThenFailed(usize);
impl any_agent::model::ModelSession for MeasuredThenFailed {
    async fn prepare(
        &mut self,
        request: any_agent::model::ModelRequest,
    ) -> Result<any_agent::model::PreparedModelCall, any_agent::model::ModelError> {
        self.0 += 1;
        let fail = self.0 > 1;
        Ok(any_agent::model::PreparedModelCall::new(async move {
            if fail {
                return Err(any_agent::model::ModelError {
                    context_recovery: None,
                    kind: any_agent::model::ModelFailureKind::Unavailable,
                    details: None,
                    usage: Default::default(),
                    source: None,
                });
            }
            let mut output = support::response(&request, vec![]);
            output.usage.input_tokens = Some(100);
            output.usage.output_tokens = Some(20);
            Ok(output)
        })
        .with_usage_binding(any_agent::model::ModelUsageBinding {
            route_identity: Some("measured-route".into()),
            model: "measured-model".into(),
            context_window: Some(1000),
            max_context_window: Some(1000),
            auto_compact_limit: Some(900),
        }))
    }
    async fn close(&mut self) -> Result<(), any_agent::model::ModelError> {
        Ok(())
    }
}

#[derive(Debug)]
struct ObserveUsage(
    Arc<Mutex<Vec<Option<any_agent::thread::context_preparation::PreviousContextUsage>>>>,
);

#[derive(Debug)]
struct ObserveFilteredUsage(Arc<Mutex<Vec<bool>>>);
impl ContextPreparationHook for ObserveFilteredUsage {
    async fn before_step(&self, request: ContextPreparationRequest) -> ContextPreparation {
        if let Some(previous) = &request.previous_usage {
            assert!(previous.matches_input(&request.model));
            let mut without_controls = request.model.clone();
            without_controls.tools = Default::default();
            assert!(!previous.matches_input(&without_controls));
            let mut altered = request.model.clone();
            let mut records = altered.context.records.to_vec();
            records[0].content = vec![text("changed prefix")];
            altered.context.records = records.into();
            assert!(!previous.matches_input(&altered));
            altered = request.model.clone();
            altered.tool_call_mode = any_agent::model::ToolCallMode::Sequential;
            assert!(!previous.matches_input(&altered));
        }
        self.0
            .lock()
            .unwrap()
            .push(request.previous_usage.is_some());
        ContextPreparation::Prepared {
            inputs: Default::default(),
            instruction_binding: None,
            rejected_mutations: vec![],
            replacement: None,
            facts: request.current_facts.to_vec(),
            mutations: vec![],
            excluded_tool_ids: vec!["workflow".into()],
        }
    }
}

#[tokio::test]
async fn filtered_tool_plan_keeps_the_previous_measurement_available_for_final_preview() {
    let thread = crate::support::start(
        "filtered-measurement".into(),
        DynModelSession::new(MeasuredThenFailed(0)),
    )
    .await
    .unwrap();
    thread
        .register_tools(crate::native_program::controls(vec![tool_support::tool(
            "workflow",
            &Arc::default(),
        )]))
        .await
        .unwrap();
    let seen = Arc::new(Mutex::new(Vec::new()));
    thread
        .set_context_preparation(Some(ContextPreparer::new(ObserveFilteredUsage(
            seen.clone(),
        ))))
        .await
        .unwrap();
    thread.run_turn(turn("first")).await.unwrap();
    assert!(thread.run_turn(turn("next")).await.is_err());
    assert_eq!(*seen.lock().unwrap(), [false, true]);
    thread.close().await.unwrap();
}
impl ContextPreparationHook for ObserveUsage {
    async fn before_step(&self, request: ContextPreparationRequest) -> ContextPreparation {
        self.0.lock().unwrap().push(request.previous_usage);
        ContextPreparation::Unchanged
    }
}

#[tokio::test]
async fn unmeasured_failure_preserves_bound_usage_across_checkpoint_and_next_turn() {
    let thread = crate::support::start(
        "measured".into(),
        DynModelSession::new(MeasuredThenFailed(0)),
    )
    .await
    .unwrap();
    thread.run_turn(turn("measured-input")).await.unwrap();
    assert!(thread.run_turn(turn("failed-input")).await.is_err());
    let saved = thread
        .capture_current(CancellationToken::new())
        .await
        .unwrap();
    let saved: any_agent::thread::current::ThreadCurrent =
        serde_json::from_str(&serde_json::to_string(&saved).unwrap()).unwrap();
    thread.close().await.unwrap();
    let (model, _) = ScriptedModel::new(&[]);
    let thread = crate::support::restore_current(saved, Some(DynModelSession::new(model)))
        .await
        .unwrap();
    let seen = Arc::new(Mutex::new(Vec::new()));
    thread
        .set_context_preparation(Some(ContextPreparer::new(ObserveUsage(seen.clone()))))
        .await
        .unwrap();
    thread
        .resume_current(
            "next-input".into(),
            any_agent::thread::ModelStepLimit::Limited(4.try_into().unwrap()),
            CancellationToken::new(),
        )
        .await
        .unwrap();
    {
        let observations = seen.lock().unwrap();
        let previous = observations[0]
            .as_ref()
            .expect("last measured prefix survives unmeasured failure");
        assert_eq!(previous.usage.input_tokens, Some(100));
        assert_eq!(previous.usage.output_tokens, Some(20));
        assert_eq!(previous.origin.input_record_count, 1);
        assert_eq!(
            previous.origin.binding.route_identity.as_deref(),
            Some("measured-route")
        );
    }
    thread.close().await.unwrap();
}

#[tokio::test]
async fn independent_sessions_keep_facts_inputs_extensions_and_checkpoints_private() {
    use any_agent::{context::OpaquePayload, thread::extensions::ExtensionMutation};
    let mut sessions = Vec::new();
    for marker in ["root-a", "root-b", "parent", "child-a", "child-b"] {
        let (model, requests) = ScriptedModel::new(&[]);
        let thread = crate::support::start(marker.into(), DynModelSession::new(model))
            .await
            .unwrap();
        thread
            .update_facts(vec![RuntimeFact {
                source_id: "workspace".into(),
                content: vec![text(marker)],
            }])
            .await
            .unwrap();
        thread
            .mutate_extensions(vec![ExtensionMutation::Put {
                id: "state".into(),
                expected_revision: None,
                payload: OpaquePayload::text(marker),
            }])
            .await
            .unwrap();
        let mut input = turn(marker);
        input.content = vec![text(marker)];
        thread.run_turn(input).await.unwrap();
        let saved = thread
            .capture_current(CancellationToken::new())
            .await
            .unwrap();
        thread.close().await.unwrap();
        let restored = crate::support::restore_current(
            saved,
            Some(DynModelSession::new(ScriptedModel::new(&[]).0)),
        )
        .await
        .unwrap();
        assert_eq!(
            restored.snapshot().extensions["state"].payload.content(),
            marker
        );
        let encoded = serde_json::to_string(&restored.snapshot().context).unwrap();
        for other in ["root-a", "root-b", "parent", "child-a", "child-b"] {
            assert_eq!(encoded.contains(other), other == marker);
        }
        assert!(
            serde_json::to_string(&requests.lock().unwrap()[0])
                .unwrap()
                .contains(marker)
        );
        sessions.push(restored);
    }
    for session in sessions {
        session.close().await.unwrap();
    }
}

#[tokio::test]
async fn changed_facts_append_without_mutating_observed_history_and_clear_explicitly() {
    let (model, observed) = ScriptedModel::new(&[]);
    let thread = crate::support::start("facts".into(), DynModelSession::new(model))
        .await
        .unwrap();
    let fact = |value: &str| RuntimeFact {
        source_id: "host.state".into(),
        content: vec![text(value)],
    };
    thread
        .update_facts(vec![fact("approved version one")])
        .await
        .unwrap();
    thread.run_turn(turn("first")).await.unwrap();
    let first = observed.lock().unwrap()[0].records[0].clone();
    thread
        .update_facts(vec![fact("executing version two")])
        .await
        .unwrap();
    let second = thread.snapshot().context;
    assert_eq!(
        second.records[0], first,
        "an already observed prefix must remain unchanged"
    );
    let before = second.clone();
    thread
        .update_facts(vec![fact("executing version two")])
        .await
        .unwrap();
    let unchanged = thread.snapshot().context;
    assert_eq!(unchanged.revision, before.revision);
    assert!(unchanged.records.ptr_eq(&before.records));
    thread.update_facts(vec![]).await.unwrap();
    let cleared = thread.snapshot().context;
    assert_eq!(cleared.records[0], first);
    assert!(
        matches!(&cleared.records.last().unwrap().content[0], ContextContent::Text { text } if text.contains("no longer current"))
    );
    thread.close().await.unwrap();
}

#[derive(Debug)]
struct ObservePreview(Arc<Mutex<Vec<any_agent::context::ContextSnapshot>>>);

#[derive(Debug)]
struct RestoreFactAuthority;
impl ContextPreparationHook for RestoreFactAuthority {
    async fn before_step(&self, _request: ContextPreparationRequest) -> ContextPreparation {
        ContextPreparation::Prepared {
            excluded_tool_ids: Vec::new(),
            inputs: Default::default(),
            instruction_binding: None,
            rejected_mutations: vec![],
            replacement: None,
            facts: vec![RuntimeFact {
                source_id: "approved-state".into(),
                content: vec![text("approved")],
            }],
            mutations: vec![],
        }
    }
}

#[tokio::test]
async fn preparation_restores_fact_authority_even_when_the_snapshot_already_exists() {
    let (model, _) = ScriptedModel::new(&[]);
    let thread =
        crate::support::start("restore-fact-authority".into(), DynModelSession::new(model))
            .await
            .unwrap();
    thread
        .replace_context(any_agent::thread::ReplaceContext {
            expected_revision: 0,
            reason: any_agent::thread::ContextReplacementReason::Rebuild,
            records: vec![any_agent::context::ContextRecord {
                id: "restored-state".into(),
                turn_id: None,
                source: ContextSource::RuntimeFact {
                    source_id: "approved-state".into(),
                },
                content: vec![text("approved")],
                tool_data: Default::default(),
                tool_calls: vec![],
            }],
        })
        .await
        .unwrap();
    thread
        .set_context_preparation(Some(ContextPreparer::new(RestoreFactAuthority)))
        .await
        .unwrap();
    thread.run_turn(turn("resume-approved-task")).await.unwrap();
    assert_eq!(thread.snapshot().runtime_facts.len(), 1);
    let state = thread.snapshot();
    thread
        .replace_context(any_agent::thread::ReplaceContext {
            expected_revision: state.context.revision,
            reason: any_agent::thread::ContextReplacementReason::Compaction,
            records: vec![],
        })
        .await
        .unwrap();
    assert_eq!(thread.snapshot().context.records.len(), 1);
    assert_eq!(
        thread.snapshot().context.records[0].content,
        vec![text("approved")]
    );
    thread.close().await.unwrap();
}

impl ContextPreparationHook for ObservePreview {
    async fn before_step(&self, request: ContextPreparationRequest) -> ContextPreparation {
        self.0.lock().unwrap().push(request.model.context);
        ContextPreparation::Unchanged
    }
}

#[tokio::test]
async fn preparation_capacity_preview_includes_the_unconsumed_user_input() {
    let (model, observed) = ScriptedModel::new(&[]);
    let thread = crate::support::start("preview".into(), DynModelSession::new(model))
        .await
        .unwrap();
    let previews = Arc::new(Mutex::new(Vec::new()));
    thread
        .set_context_preparation(Some(ContextPreparer::new(ObservePreview(previews.clone()))))
        .await
        .unwrap();
    thread.run_turn(turn("new-task")).await.unwrap();
    let preview = previews.lock().unwrap()[0].clone();
    assert!(
        preview
            .records
            .iter()
            .any(|r| r.source == ContextSource::User)
    );
    assert_eq!(
        preview,
        observed.lock().unwrap()[0],
        "the capacity preview must match the admitted request"
    );
    thread.close().await.unwrap();
}

#[derive(Debug)]
struct CancelCandidate;
impl ContextPreparationHook for CancelCandidate {
    async fn before_step(&self, request: ContextPreparationRequest) -> ContextPreparation {
        use any_agent::{context::OpaquePayload, thread::extensions::ExtensionMutation};
        let put = |id: &str| ExtensionMutation::Put {
            id: id.into(),
            expected_revision: None,
            payload: OpaquePayload::text(id),
        };
        request.model.cancellation.cancel();
        let mut cost = put("observed.cost");
        if let ExtensionMutation::Put {
            expected_revision, ..
        } = &mut cost
        {
            *expected_revision = Some(99);
        }
        ContextPreparation::Prepared {
            excluded_tool_ids: Vec::new(),
            inputs: Default::default(),
            instruction_binding: None,
            rejected_mutations: vec![cost],
            replacement: None,
            facts: vec![RuntimeFact {
                source_id: "state".into(),
                content: vec![text("wrong advance")],
            }],
            mutations: vec![put("success.receipt")],
        }
    }
}

#[tokio::test]
async fn cancelled_candidate_keeps_accounting_without_committing_state_or_success() {
    let (model, observed) = ScriptedModel::new(&[]);
    let thread = crate::support::start("cancel-candidate".into(), DynModelSession::new(model))
        .await
        .unwrap();
    thread
        .update_facts(vec![RuntimeFact {
            source_id: "state".into(),
            content: vec![text("approved")],
        }])
        .await
        .unwrap();
    let before = thread.snapshot().context;
    thread
        .set_context_preparation(Some(ContextPreparer::new(CancelCandidate)))
        .await
        .unwrap();
    assert!(thread.run_turn(turn("cancelled")).await.is_err());
    let snapshot = thread.snapshot();
    assert_eq!(snapshot.context, before);
    assert!(snapshot.extensions.contains_key("observed.cost"));
    assert!(!snapshot.extensions.contains_key("success.receipt"));
    assert!(observed.lock().unwrap().is_empty());
    thread.close().await.unwrap();
}

#[derive(Debug)]
struct ChangeReadInput {
    thread: AgentHost,
    by_format: bool,
}
impl ContextPreparationHook for ChangeReadInput {
    async fn before_step(&self, request: ContextPreparationRequest) -> ContextPreparation {
        use any_agent::{
            context::OpaquePayload,
            thread::extensions::{ExtensionInputs, ExtensionMutation},
        };
        let mut inputs = ExtensionInputs::default();
        if self.by_format {
            inputs.include_format(&request.extensions, "test.skill");
        } else {
            inputs.include_keys(&request.extensions, &["selected"]);
        }
        let value = request.extensions.get("selected");
        let current = value.is_some_and(|entry| entry.payload.content() == "current approved");
        if !current {
            self.thread
                .mutate_extensions(vec![ExtensionMutation::Put {
                    id: "selected".into(),
                    expected_revision: value.map(|entry| entry.revision),
                    payload: OpaquePayload::new("test.skill", 1, "current approved").unwrap(),
                }])
                .await
                .unwrap();
        }
        ContextPreparation::Prepared {
            excluded_tool_ids: Vec::new(),
            inputs,
            instruction_binding: None,
            rejected_mutations: vec![],
            replacement: None,
            facts: vec![RuntimeFact {
                source_id: "state".into(),
                content: vec![text(if current { "current approved" } else { "stale" })],
            }],
            mutations: Vec::new(),
        }
    }
}

#[tokio::test]
async fn a_conflict_refreezes_once_without_admitting_stale_state_or_duplicate_input() {
    use any_agent::{context::OpaquePayload, thread::extensions::ExtensionMutation};
    for (by_format, preexisting) in [(false, true), (false, false), (true, false)] {
        let (model, observed) = ScriptedModel::new(&[]);
        let thread = crate::support::start("conflict".into(), DynModelSession::new(model))
            .await
            .unwrap();
        if preexisting {
            thread
                .mutate_extensions(vec![ExtensionMutation::Put {
                    id: "selected".into(),
                    expected_revision: None,
                    payload: OpaquePayload::text("old"),
                }])
                .await
                .unwrap();
        }
        thread
            .set_context_preparation(Some(ContextPreparer::new(ChangeReadInput {
                thread: thread.clone(),
                by_format,
            })))
            .await
            .unwrap();
        thread.run_turn(turn("retry-preparation")).await.unwrap();
        thread.set_context_preparation(None).await.unwrap();
        {
            let requests = observed.lock().unwrap();
            assert_eq!(requests.len(), 1);
            assert_eq!(
                requests[0]
                    .records
                    .iter()
                    .filter(|record| record.source == ContextSource::User)
                    .count(),
                1
            );
            let encoded = serde_json::to_string(&requests[0]).unwrap();
            assert!(encoded.contains("current approved"));
            assert!(!encoded.contains("stale"));
        }
        thread.close().await.unwrap();
    }
}

#[derive(Debug)]
struct FrozenMailbox {
    first: std::sync::atomic::AtomicBool,
    started: Arc<tokio::sync::Notify>,
    release: Arc<tokio::sync::Notify>,
}
impl ContextPreparationHook for FrozenMailbox {
    async fn before_step(&self, _: ContextPreparationRequest) -> ContextPreparation {
        if self.first.swap(false, std::sync::atomic::Ordering::Relaxed) {
            self.started.notify_one();
            self.release.notified().await;
        }
        ContextPreparation::Unchanged
    }
}

#[tokio::test]
async fn messages_arriving_during_preparation_remain_for_the_next_request() {
    let (model, observed) = ScriptedModel::new(&[]);
    let thread = crate::support::start("watermark".into(), DynModelSession::new(model))
        .await
        .unwrap();
    let started = Arc::new(tokio::sync::Notify::new());
    let release = Arc::new(tokio::sync::Notify::new());
    thread
        .set_context_preparation(Some(ContextPreparer::new(FrozenMailbox {
            first: std::sync::atomic::AtomicBool::new(true),
            started: started.clone(),
            release: release.clone(),
        })))
        .await
        .unwrap();
    let running = thread.clone();
    let task = tokio::spawn(async move { running.run_turn(turn("first")).await });
    started.notified().await;
    let sequence = thread
        .send_message(any_agent::thread::inbox::ThreadMessage {
            kind: any_agent::context::AgentMessageKind::Report,
            id: "late-report".into(),
            source_id: "agent:child".into(),
            payload: any_agent::context::OpaquePayload::text("explicit report"),
            context: vec![text("LATE_CHILD_REPORT")],
        })
        .await
        .unwrap();
    release.notify_one();
    task.await.unwrap().unwrap();
    assert_eq!(thread.snapshot().consumed_messages, 0);
    assert!(
        !serde_json::to_string(&observed.lock().unwrap()[0])
            .unwrap()
            .contains("LATE_CHILD_REPORT")
    );
    thread.run_turn(turn("second")).await.unwrap();
    assert_eq!(thread.snapshot().consumed_messages, sequence);
    {
        let requests = observed.lock().unwrap();
        assert_eq!(
            serde_json::to_string(&requests[1])
                .unwrap()
                .matches("LATE_CHILD_REPORT")
                .count(),
            1
        );
    }
    thread.close().await.unwrap();
}

#[derive(Debug)]
struct HideTool;
impl ContextPreparationHook for HideTool {
    async fn before_step(&self, request: ContextPreparationRequest) -> ContextPreparation {
        ContextPreparation::Prepared {
            inputs: Default::default(),
            instruction_binding: None,
            rejected_mutations: vec![],
            replacement: None,
            facts: request.current_facts.to_vec(),
            mutations: vec![],
            excluded_tool_ids: vec!["hidden".into()],
        }
    }
}
struct VisibilityModel {
    seen: Arc<Mutex<Vec<any_agent::model::ModelRequest>>>,
    emit_hidden: bool,
}
impl any_agent::model::ModelSession for VisibilityModel {
    async fn prepare(
        &mut self,
        request: any_agent::model::ModelRequest,
    ) -> Result<any_agent::model::PreparedModelCall, any_agent::model::ModelError> {
        let first = {
            let mut seen = self.seen.lock().unwrap();
            seen.push(request.clone());
            seen.len() == 1
        };
        let calls = if first {
            vec![any_agent::model::ModelToolCall {
                presentation_contract: None,
                rejection: None,
                call_id: request.attempt_id.clone(),
                tool_id: if self.emit_hidden {
                    "hidden"
                } else {
                    "run_code"
                }
                .into(),
                arguments: any_agent::context::OpaquePayload::text("read frozen nested IDs"),
            }]
        } else {
            vec![]
        };
        Ok(any_agent::model::PreparedModelCall::new(async move {
            Ok(support::response(&request, calls))
        }))
    }
    async fn close(&mut self) -> Result<(), any_agent::model::ModelError> {
        Ok(())
    }
}

#[tokio::test]
async fn prepared_tool_visibility_controls_both_model_declarations_and_call_admission() {
    use any_agent::context::OpaquePayload;
    use any_agent::tool::{
        ToolOutput,
        opaque::{CallContext, ToolError, ToolExposure},
    };
    use pl_agent_tool::{Tool, ToolDefinition};

    struct VisibleTool;
    impl Tool for VisibleTool {
        type Input = OpaquePayload;
        type Context = CallContext;
        type Output = ToolOutput;
        type Error = ToolError;

        fn definition(&self) -> &ToolDefinition {
            crate::native_program::definition()
        }

        async fn execute(
            &self,
            _: OpaquePayload,
            context: CallContext,
        ) -> Result<ToolOutput, ToolError> {
            let ids = context
                .tasks
                .unwrap()
                .nested_tools()
                .into_iter()
                .map(|tool| tool.declaration.tool_id)
                .collect::<Vec<_>>();
            Ok(ToolOutput::json(serde_json::json!(ids)))
        }
    }

    for emit_hidden in [false, true] {
        let seen = Arc::new(Mutex::new(Vec::new()));
        let calls = Arc::new(Mutex::new(Vec::new()));
        let thread = crate::support::start(
            format!("visibility-{emit_hidden}"),
            DynModelSession::new(VisibilityModel {
                seen: seen.clone(),
                emit_hidden,
            }),
        )
        .await
        .unwrap();
        thread
            .register_tools(crate::native_program::controls(vec![
                tool_support::tool("hidden", &calls)
                    .with_exposure(ToolExposure::Program { parallel: true }),
                tool_support::tool("nested", &calls)
                    .with_exposure(ToolExposure::Program { parallel: false }),
                crate::native_program::program(VisibleTool),
            ]))
            .await
            .unwrap();
        thread
            .set_context_preparation(Some(ContextPreparer::new(HideTool)))
            .await
            .unwrap();
        let result = thread.run_turn(turn("restricted")).await;
        if !emit_hidden {
            result.unwrap();
            let effects = thread.effects().await.unwrap();
            let visibility = effects
                .iter()
                .flat_map(|effect| effect.deliveries.iter())
                .find(|delivery| delivery.tool_id == "run_code")
                .unwrap();
            assert_eq!(
                visibility.output.data(),
                Some(&serde_json::json!(["nested"]))
            );
        }
        {
            let seen = seen.lock().unwrap();
            assert!(
                !seen.is_empty(),
                "the provider must receive the restricted request"
            );
            for request in seen.iter() {
                let ids: Vec<_> = request
                    .tools
                    .iter()
                    .map(|tool| tool.tool_id.as_str())
                    .collect();
                assert_eq!(
                    ids,
                    ["api", "return_control_now", "run_code", "task", "wait"]
                );
            }
        }
        assert!(
            calls.lock().unwrap().is_empty(),
            "excluded tools must never execute"
        );
        thread.close().await.unwrap();
    }
}

#[derive(Debug)]
struct RecoveryAsRebuild(Arc<Mutex<Vec<bool>>>);
impl ContextPreparationHook for RecoveryAsRebuild {
    async fn before_step(&self, request: ContextPreparationRequest) -> ContextPreparation {
        let mut result = CapacityRecovery(self.0.clone()).before_step(request).await;
        if let ContextPreparation::Prepared {
            replacement: Some(replacement),
            ..
        } = &mut result
        {
            replacement.reason = any_agent::thread::ContextReplacementReason::Rebuild;
        }
        result
    }
}

#[tokio::test]
async fn local_and_service_overflow_share_one_recovery_and_rebuild_is_not_recovery() {
    for (rebuild, shorter) in [(false, true), (false, false), (true, true)] {
        let observed = Arc::new(Mutex::new(Vec::new()));
        let forced = Arc::new(Mutex::new(Vec::new()));
        let thread = crate::support::start(
            format!("mixed-overflow-{rebuild}"),
            DynModelSession::new(CapacityModel {
                observed: observed.clone(),
                dispatched: Default::default(),
                always_exceeds: false,
                during_execution: false,
                grants_recovery: true,
                fail_after_local_recovery: true,
            }),
        )
        .await
        .unwrap();
        thread
            .replace_context(any_agent::thread::ReplaceContext {
                expected_revision: 0,
                reason: any_agent::thread::ContextReplacementReason::Rebuild,
                records: vec![any_agent::context::ContextRecord {
                    id: "large-history".into(),
                    turn_id: None,
                    source: ContextSource::Runtime {
                        source_id: "history".into(),
                    },
                    content: vec![text(if shorter {
                        "oversized history that is substantially longer than the replacement summary"
                    } else {
                        "large"
                    })],
                    tool_data: Default::default(),
                    tool_calls: vec![],
                }],
            })
            .await
            .unwrap();
        let hook = if rebuild {
            ContextPreparer::new(RecoveryAsRebuild(forced.clone()))
        } else {
            ContextPreparer::new(CapacityRecovery(forced.clone()))
        };
        thread.set_context_preparation(Some(hook)).await.unwrap();
        let result = thread.run_turn(turn("mixed")).await;
        if !rebuild && shorter {
            assert!(
                matches!(result, Err(any_agent::thread::ThreadError::Model(ref error)) if error.kind == any_agent::model::ModelFailureKind::ContextLimit)
            );
        } else {
            assert!(
                matches!(result, Err(any_agent::thread::ThreadError::ModelRepair { primary, repair })
                if primary.kind == any_agent::model::ModelFailureKind::ContextLimit && matches!(&*repair, any_agent::thread::ThreadError::InvalidContext))
            );
        }
        assert_eq!(*forced.lock().unwrap(), [false, true]);
        assert_eq!(
            observed.lock().unwrap().len(),
            if !rebuild && shorter { 2 } else { 1 }
        );
        thread.close().await.unwrap();
    }
}

#[tokio::test]
async fn forced_compaction_failure_keeps_original_turn_failure_and_never_resends() {
    let dispatched = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let thread = capacity_recovery_thread(dispatched.clone()).await;
    thread
        .set_context_preparation(Some(ContextPreparer::new(FailForcedCompaction)))
        .await
        .unwrap();
    let error = thread.run_turn(turn("repair failure")).await.unwrap_err();
    let any_agent::thread::ThreadError::ModelRepair { primary, repair } = error else {
        panic!("expected paired model and repair failures, got {error}");
    };
    assert_eq!(
        primary.kind,
        any_agent::model::ModelFailureKind::ContextLimit
    );
    assert!(
        matches!(&*repair, any_agent::thread::ThreadError::Model(error) if error.kind == any_agent::model::ModelFailureKind::Unavailable)
    );
    assert!(repair.to_string().contains("controlled compaction failure"));
    assert_eq!(dispatched.load(std::sync::atomic::Ordering::Relaxed), 1);
    thread.close().await.unwrap();
}

#[derive(Debug)]
struct FailForcedCompaction;

impl ContextPreparationHook for FailForcedCompaction {
    async fn before_step(&self, request: ContextPreparationRequest) -> ContextPreparation {
        if !request.force_compaction {
            return ContextPreparation::Unchanged;
        }
        ContextPreparation::Failed {
            error: any_agent::model::ModelError {
                context_recovery: None,
                kind: any_agent::model::ModelFailureKind::Unavailable,
                details: None,
                usage: Default::default(),
                source: Some(Box::new(std::io::Error::other(
                    "controlled compaction failure",
                ))),
            },
            mutations: vec![],
        }
    }
}

#[derive(Debug)]
struct StillAboveAutomaticThreshold(Arc<Mutex<Vec<bool>>>);

impl ContextPreparationHook for StillAboveAutomaticThreshold {
    async fn before_step(&self, request: ContextPreparationRequest) -> ContextPreparation {
        if request.force_compaction {
            return CapacityRecovery(self.0.clone()).before_step(request).await;
        }
        let is_shorter_but_still_above_threshold = request
            .committed_context
            .records
            .iter()
            .any(|record| record.id == "reduced");
        if is_shorter_but_still_above_threshold && request.enter_compacting().await.is_ok() {
            self.0.lock().unwrap().push(false);
        }
        ContextPreparation::Unchanged
    }
}

#[tokio::test]
async fn post_recovery_preparation_cannot_readmit_compaction() {
    let dispatched = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let thread = capacity_recovery_thread(dispatched.clone()).await;
    let admitted = Arc::new(Mutex::new(Vec::new()));
    thread
        .set_context_preparation(Some(ContextPreparer::new(StillAboveAutomaticThreshold(
            admitted.clone(),
        ))))
        .await
        .unwrap();
    thread.run_turn(turn("one compaction")).await.unwrap();
    assert_eq!(*admitted.lock().unwrap(), [true]);
    assert_eq!(dispatched.load(std::sync::atomic::Ordering::Relaxed), 2);
    thread.close().await.unwrap();
}

async fn capacity_recovery_thread(dispatched: Arc<std::sync::atomic::AtomicUsize>) -> AgentHost {
    let thread = crate::support::start(
        "context-repair".into(),
        DynModelSession::new(CapacityModel {
            observed: Default::default(),
            dispatched,
            always_exceeds: false,
            during_execution: true,
            grants_recovery: true,
            fail_after_local_recovery: false,
        }),
    )
    .await
    .unwrap();
    thread
        .replace_context(any_agent::thread::ReplaceContext {
            expected_revision: 0,
            reason: any_agent::thread::ContextReplacementReason::Rebuild,
            records: vec![any_agent::context::ContextRecord {
                id: "large-history".into(),
                turn_id: None,
                source: ContextSource::Runtime {
                    source_id: "history".into(),
                },
                content: vec![text(&"large committed history ".repeat(30))],
                tool_data: Default::default(),
                tool_calls: vec![],
            }],
        })
        .await
        .unwrap();
    thread
}

#[derive(Debug)]
struct ConcurrentHistory {
    thread: AgentHost,
    rewrite: bool,
    attempts: Arc<Mutex<Vec<bool>>>,
}

impl ContextPreparationHook for ConcurrentHistory {
    async fn before_step(&self, request: ContextPreparationRequest) -> ContextPreparation {
        let result = CapacityRecovery(self.attempts.clone())
            .before_step(request.clone())
            .await;
        if self.rewrite {
            let mut records = request.committed_context.records.to_vec();
            // Same length and identities, different content.
            records[0].content = vec![text("corrected history")];
            self.thread
                .replace_context(any_agent::thread::ReplaceContext {
                    expected_revision: request.committed_context.revision,
                    reason: any_agent::thread::ContextReplacementReason::Rebuild,
                    records,
                })
                .await
                .unwrap();
        } else {
            for (id, content) in [("first", vec![text("added")]), ("old", vec![])] {
                self.thread
                    .patch_runtime_facts(vec![RuntimeFact {
                        source_id: id.into(),
                        content,
                    }])
                    .await
                    .unwrap();
            }
        }
        result
    }
}

#[tokio::test]
async fn compaction_keeps_concurrent_tail_and_clears_but_never_overwrites_rewritten_history() {
    for rewrite in [false, true] {
        let thread = capacity_recovery_thread(Default::default()).await;
        let before = thread
            .update_facts(vec![RuntimeFact {
                source_id: "old".into(),
                content: vec![text("obsolete")],
            }])
            .await
            .unwrap();
        let attempts = Arc::new(Mutex::new(Vec::new()));
        thread
            .set_context_preparation(Some(ContextPreparer::new(ConcurrentHistory {
                thread: thread.clone(),
                rewrite,
                attempts: attempts.clone(),
            })))
            .await
            .unwrap();
        let result = thread
            .compact_context(before.revision, Default::default())
            .await;
        let snapshot = thread.snapshot();
        thread.set_context_preparation(None).await.unwrap();
        thread.close().await.unwrap();
        assert_eq!(*attempts.lock().unwrap(), [true]);
        if rewrite {
            assert!(matches!(
                result,
                Err(any_agent::thread::ThreadError::ContextConflict { .. })
            ));
            assert_eq!(
                snapshot.context.records[0].content,
                [text("corrected history")]
            );
            assert_eq!(snapshot.context.records.len(), before.records.len());
        } else {
            let reduced = result.unwrap();
            assert_eq!(reduced, snapshot.context);
            assert_eq!(reduced.records.len(), 3);
            assert_eq!(reduced.records[0].id, "reduced");
            assert_eq!(reduced.records[1].content, [text("added")]);
            assert!(
                matches!(&reduced.records[2].source, ContextSource::RuntimeFact {source_id} if source_id == "old")
            );
            assert!(
                snapshot
                    .runtime_facts
                    .iter()
                    .any(|f| f.source_id == "old" && f.content.is_empty())
            );
        }
    }
}

#[tokio::test]
async fn manual_compaction_commits_without_new_input_or_model_turn_and_can_continue() {
    let (model, observed) = ScriptedModel::new(&[]);
    let thread = crate::support::start("manual-compaction".into(), DynModelSession::new(model))
        .await
        .unwrap();
    thread.run_turn(turn("original")).await.unwrap();
    let before = thread.snapshot();
    let forced = Arc::new(Mutex::new(Vec::new()));
    thread
        .set_context_preparation(Some(ContextPreparer::new(CapacityRecovery(forced.clone()))))
        .await
        .unwrap();
    let hold = thread.hold_turn_admission().await.unwrap();
    let reduced = tokio::time::timeout(
        std::time::Duration::from_secs(2),
        thread.compact_context(before.context.revision, Default::default()),
    )
    .await
    .expect("manual compaction must complete before the caller releases the hold")
    .unwrap();
    drop(hold);
    assert!(reduced.revision > before.context.revision);
    assert_eq!(*forced.lock().unwrap(), [true]);
    assert_eq!(
        observed.lock().unwrap().len(),
        1,
        "the main model must not run a hidden prompt"
    );
    assert_eq!(thread.snapshot().inputs.len(), before.inputs.len());
    assert_eq!(thread.snapshot().turns.len(), before.turns.len());
    assert!(matches!(
        thread
            .compact_context(before.context.revision, Default::default())
            .await,
        Err(any_agent::thread::ThreadError::ContextConflict { .. })
    ));
    let cancelled = tokio_util::sync::CancellationToken::new();
    cancelled.cancel();
    assert!(matches!(
        thread.compact_context(reduced.revision, cancelled).await,
        Err(any_agent::thread::ThreadError::Cancelled)
    ));
    assert_eq!(thread.snapshot().context.revision, reduced.revision);
    thread.run_turn(turn("continue")).await.unwrap();
    assert_eq!(observed.lock().unwrap().len(), 2);
    thread.close().await.unwrap();
}

#[derive(Debug)]
struct ParallelBilling {
    thread: AgentHost,
}

impl ContextPreparationHook for ParallelBilling {
    async fn before_step(&self, request: ContextPreparationRequest) -> ContextPreparation {
        use any_agent::{context::OpaquePayload, thread::extensions::ExtensionMutation};
        let id = "studio.auxiliary-billing.title";
        self.thread
            .mutate_extensions(vec![ExtensionMutation::Put {
                id: id.into(),
                expected_revision: request.extensions.get(id).map(|entry| entry.revision),
                payload: OpaquePayload::text("recorded"),
            }])
            .await
            .unwrap();
        ContextPreparation::Prepared {
            inputs: Default::default(),
            instruction_binding: None,
            rejected_mutations: vec![],
            replacement: None,
            facts: request.current_facts.to_vec(),
            mutations: vec![],
            excluded_tool_ids: vec![],
        }
    }
}

#[tokio::test]
async fn unrelated_billing_during_preparation_preserves_the_model_request() {
    let (model, observed) = ScriptedModel::new(&[]);
    let thread = crate::support::start("parallel-billing".into(), DynModelSession::new(model))
        .await
        .unwrap();
    thread
        .set_context_preparation(Some(ContextPreparer::new(ParallelBilling {
            thread: thread.clone(),
        })))
        .await
        .unwrap();
    let result = thread.run_turn(turn("prompt")).await;
    thread.set_context_preparation(None).await.unwrap();
    result.unwrap();
    let snapshot = thread.snapshot();
    assert_eq!(
        snapshot.extensions["studio.auxiliary-billing.title"].revision,
        1
    );
    let requests = observed.lock().unwrap().clone();
    assert_eq!(requests.len(), 1);
    assert_eq!(
        requests[0]
            .records
            .iter()
            .filter(|record| record.source == ContextSource::User)
            .count(),
        1
    );
    thread.close().await.unwrap();
}

// ---------------------------------------------------------------------------
// Ignored step batch report
//
// Real-clock measurements of the single Owner batch boundary: how often the frozen request has
// to be prepared again, how many requests really execute, how many attempts and logical Turns
// that costs, and how long the last identity of a batch waits before it enters a request. Run
// with `-- --ignored --nocapture --test-threads=1`.
// ---------------------------------------------------------------------------

const BATCH_WARMUP: usize = 10;
const BATCH_REPEATS: usize = 100;
const BATCH_BURST_SIZES: [usize; 5] = [1, 8, 50, 150, 512];
const BATCH_OVERLOAD_EVENTS: usize = 512;
const BATCH_PASSIVE_REPORTS: usize = 8;
const BATCH_PROGRESS_UPDATES: u64 = 10;
const BATCH_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(30);

type BatchGate = FrozenGate;

#[derive(Debug, Default)]
struct BatchMarks {
    /// When a target identity first entered a frozen request.
    target_entered: Option<Instant>,
}

#[derive(Debug)]
struct BatchProbe {
    targets: Mutex<Vec<String>>,
    marks: Mutex<BatchMarks>,
    prepares: AtomicUsize,
    executes: AtomicUsize,
    active: AtomicUsize,
    maximum: AtomicUsize,
    contexts: Mutex<Vec<Vec<String>>>,
}

impl BatchProbe {
    fn new() -> Arc<Self> {
        Arc::new(Self {
            targets: Mutex::new(Vec::new()),
            marks: Mutex::new(BatchMarks::default()),
            prepares: AtomicUsize::new(0),
            executes: AtomicUsize::new(0),
            active: AtomicUsize::new(0),
            maximum: AtomicUsize::new(0),
            contexts: Mutex::new(Vec::new()),
        })
    }

    fn set_targets(&self, targets: Vec<String>) {
        *self.targets.lock().unwrap() = targets;
    }

    /// Records one executed request and, once per iteration, the instant a target identity first
    /// entered a frozen request. Later requests reusing committed history never count again.
    fn record_execute(&self, context: &ContextSnapshot) {
        let ids: Vec<String> = context
            .records
            .iter()
            .map(|record| record.id.clone())
            .collect();
        let enters_target = {
            let targets = self.targets.lock().unwrap();
            !targets.is_empty() && ids.iter().any(|id| targets.contains(id))
        };
        if enters_target {
            let mut marks = self.marks.lock().unwrap();
            if marks.target_entered.is_none() {
                marks.target_entered = Some(Instant::now());
            }
        }
        self.contexts.lock().unwrap().push(ids);
    }

    fn target_entered(&self) -> Option<Instant> {
        self.marks.lock().unwrap().target_entered
    }

    fn executed_contexts(&self) -> Vec<Vec<String>> {
        self.contexts.lock().unwrap().clone()
    }
}

struct BatchActive(Arc<BatchProbe>);

impl Drop for BatchActive {
    fn drop(&mut self) {
        self.0.active.fetch_sub(1, Ordering::SeqCst);
    }
}

/// A provider that gates its first request and can publish progress updates while it runs.
struct StepBatchModel {
    probe: Arc<BatchProbe>,
    first_execute_gate: Option<tokio::sync::mpsc::UnboundedSender<BatchGate>>,
    progress_updates: u64,
}

impl any_agent::model::ModelSession for StepBatchModel {
    async fn prepare(
        &mut self,
        request: any_agent::model::ModelRequest,
    ) -> Result<any_agent::model::PreparedModelCall, any_agent::model::ModelError> {
        self.probe.prepares.fetch_add(1, Ordering::SeqCst);
        let probe = Arc::clone(&self.probe);
        let gate = self.first_execute_gate.clone();
        let progress = self.progress_updates;
        Ok(any_agent::model::PreparedModelCall::new(async move {
            let active = probe.active.fetch_add(1, Ordering::SeqCst) + 1;
            probe.maximum.fetch_max(active, Ordering::SeqCst);
            let _active = BatchActive(Arc::clone(&probe));
            let index = probe.executes.fetch_add(1, Ordering::SeqCst);
            probe.record_execute(&request.context);
            for version in 1..=progress {
                if let Some(stream) = &request.stream {
                    stream.publish(any_agent::model::ModelProgress::new(
                        version,
                        vec![crate::immediate_messaging::provider_output_text(
                            "step-batch-progress",
                            "progress",
                        )],
                    ));
                }
            }
            if index == 0
                && let Some(gates) = gate
            {
                let (release, wait) = tokio::sync::oneshot::channel();
                gates
                    .send((request.context.clone(), release))
                    .expect("the report observes the gated execute");
                wait.await.expect("the report releases the gated execute");
            }
            Ok(support::response(&request, Vec::new()))
        }))
    }

    async fn close(&mut self) -> Result<(), any_agent::model::ModelError> {
        Ok(())
    }
}

fn unlimited_batch_driver() -> any_agent::thread::input::InputDriverOptions {
    any_agent::thread::input::InputDriverOptions {
        max_model_steps: any_agent::thread::ModelStepLimit::Unlimited,
    }
}

async fn start_batch_report_thread(
    id: String,
    probe: Arc<BatchProbe>,
    first_execute_gate: Option<tokio::sync::mpsc::UnboundedSender<BatchGate>>,
    progress_updates: u64,
) -> AgentHost {
    support::start(
        id,
        DynModelSession::new(StepBatchModel {
            probe,
            first_execute_gate,
            progress_updates,
        }),
    )
    .await
    .expect("the report thread starts")
}

async fn wait_batch_executes(probe: &Arc<BatchProbe>, target: usize, what: &str) {
    let deadline = Instant::now() + BATCH_TIMEOUT;
    while probe.executes.load(Ordering::SeqCst) < target {
        assert!(Instant::now() < deadline, "timed out waiting for {what}");
        tokio::time::sleep(std::time::Duration::from_millis(1)).await;
    }
}

#[derive(Debug, Default)]
struct BatchOutcome {
    prepares: usize,
    executes: usize,
    attempts: usize,
    turns: usize,
    accept_to_enter: Option<std::time::Duration>,
    release_to_execute: Option<std::time::Duration>,
    lost: usize,
    duplicate: usize,
    rejected: usize,
}

/// Counts the admitted attempts and logical Turns the owner recorded for one iteration.
async fn batch_counts(host: &AgentHost, probe: &Arc<BatchProbe>) -> BatchOutcome {
    let effects = host.effects().await.expect("the effects are readable");
    let mut attempts = std::collections::BTreeSet::new();
    let mut turns = std::collections::BTreeSet::new();
    for effect in &effects {
        if let Some(attempt) = effect.attempt.as_ref() {
            attempts.insert(attempt.attempt_id.clone());
        }
        if let Some(turn) = effect.turn.as_ref() {
            turns.insert(turn.turn_id.clone());
        }
    }
    BatchOutcome {
        prepares: probe.prepares.load(Ordering::SeqCst),
        executes: probe.executes.load(Ordering::SeqCst),
        attempts: attempts.len(),
        turns: turns.len(),
        ..BatchOutcome::default()
    }
}

/// Every expected identity must be consumed by some executed request, and no single request may
/// carry it twice.
///
/// A rebuilt candidate legitimately repeats the inputs of the request it replaces, and a retry or
/// a new Turn rebuilds the context again, so an identity appearing in several executed requests is
/// the normal shape here; only a second copy inside one frozen request is a duplicate.
fn check_batch_consumption(
    probe: &Arc<BatchProbe>,
    expected: &[String],
    outcome: &mut BatchOutcome,
) {
    let contexts = probe.executed_contexts();
    for id in expected {
        let mut consumed = false;
        for context in &contexts {
            let count = context.iter().filter(|candidate| *candidate == id).count();
            if count > 0 {
                consumed = true;
            }
            if count > 1 {
                outcome.duplicate += 1;
            }
        }
        if !consumed {
            outcome.lost += 1;
        }
    }
}

#[derive(Debug, Default)]
struct ScenarioSamples {
    accept_to_enter: Vec<std::time::Duration>,
    release_to_execute: Vec<std::time::Duration>,
    prepares: usize,
    executes: usize,
    attempts: usize,
    turns: usize,
    repeats: usize,
    lost: usize,
    duplicate: usize,
    rejected: usize,
}

impl ScenarioSamples {
    fn record(&mut self, measured: bool, outcome: BatchOutcome) {
        if measured {
            if let Some(value) = outcome.accept_to_enter {
                self.accept_to_enter.push(value);
            }
            if let Some(value) = outcome.release_to_execute {
                self.release_to_execute.push(value);
            }
            self.prepares += outcome.prepares;
            self.executes += outcome.executes;
            self.attempts += outcome.attempts;
            self.turns += outcome.turns;
            self.repeats += 1;
            self.lost += outcome.lost;
            self.duplicate += outcome.duplicate;
            self.rejected += outcome.rejected;
        }
    }

    fn print(&mut self, label: &str) {
        crate::immediate_messaging::report_row(
            label,
            "accept_to_first_request",
            &mut self.accept_to_enter,
            "",
        );
        crate::immediate_messaging::report_row(
            label,
            "release_to_execute",
            &mut self.release_to_execute,
            "",
        );
        let repeats = self.repeats.max(1) as f64;
        let rounds = self.repeats;
        let prepares = self.prepares;
        let executes = self.executes;
        let attempts = self.attempts;
        let turns = self.turns;
        let prepares_per_repeat = prepares as f64 / repeats;
        let executes_per_repeat = executes as f64 / repeats;
        let attempts_per_repeat = attempts as f64 / repeats;
        let turns_per_repeat = turns as f64 / repeats;
        let lost = self.lost;
        let duplicate = self.duplicate;
        let rejected = self.rejected;
        println!(
            "group={label} summary repeats={rounds} prepares={prepares} executes={executes} attempts={attempts} turns={turns} prepares_per_repeat={prepares_per_repeat:.2} executes_per_repeat={executes_per_repeat:.2} attempts_per_repeat={attempts_per_repeat:.2} turns_per_repeat={turns_per_repeat:.2} lost={lost} duplicate={duplicate} rejected={rejected}"
        );
        assert_eq!(self.lost, 0, "{label} lost a target identity");
        assert_eq!(self.duplicate, 0, "{label} consumed a target twice");
    }
}

/// 空载对照：单条输入，模型立即成功，一次执行且零刷新。
async fn batch_idle_control(iteration: usize) -> BatchOutcome {
    let probe = BatchProbe::new();
    let host = start_batch_report_thread(
        format!("step-batch-idle-{iteration}"),
        Arc::clone(&probe),
        None,
        0,
    )
    .await;
    let id = format!("idle-{iteration}");
    probe.set_targets(vec![format!("input:{id}")]);
    host.submit_input(batch_input(&id), Some(unlimited_batch_driver()))
        .await
        .expect("the control input is accepted");
    let accepted = Instant::now();
    batch_idle(&host).await;
    let mut outcome = batch_counts(&host, &probe).await;
    outcome.accept_to_enter = probe
        .target_entered()
        .map(|at| at.saturating_duration_since(accepted));
    check_batch_consumption(&probe, &[format!("input:{id}")], &mut outcome);
    assert_eq!(outcome.prepares, 1, "the control request freezes once");
    assert_eq!(outcome.executes, 1, "the control request executes once");
    assert_eq!(outcome.attempts, 1, "the control Turn admits one attempt");
    assert_eq!(outcome.turns, 1, "the control input keeps one logical Turn");
    host.close().await.expect("the report thread closes");
    outcome
}

/// 冻结前突发：首次请求运行中接收 1/8/50/150/512 条小消息后释放首个请求；每组只增加一个执行
/// 请求并完整覆盖合格批次。
async fn batch_burst_before_freeze(size: usize, iteration: usize) -> BatchOutcome {
    let probe = BatchProbe::new();
    let (gates, mut executes) = tokio::sync::mpsc::unbounded_channel();
    let host = start_batch_report_thread(
        format!("step-batch-burst-{size}-{iteration}"),
        Arc::clone(&probe),
        Some(gates),
        0,
    )
    .await;
    host.submit_input(
        batch_input(&format!("burst-{size}-{iteration}-first")),
        Some(unlimited_batch_driver()),
    )
    .await
    .expect("the first input is accepted");
    let (_, release) = receive_frozen(&mut executes).await;
    let mut targets = Vec::with_capacity(size);
    let mut accepted = Instant::now();
    for index in 0..size {
        let sequence = host
            .send_message_wake_if_active(batch_report(&format!(
                "burst-{size}-{iteration}-wake-{index}"
            )))
            .await
            .expect("an eligible wake report is accepted");
        targets.push(format!("inbox:{sequence}"));
        accepted = Instant::now();
    }
    probe.set_targets(targets.clone());
    release
        .send(())
        .expect("the report releases the first request");
    batch_idle(&host).await;
    let mut outcome = batch_counts(&host, &probe).await;
    outcome.accept_to_enter = probe
        .target_entered()
        .map(|at| at.saturating_duration_since(accepted));
    check_batch_consumption(&probe, &targets, &mut outcome);
    assert_eq!(
        outcome.executes, 2,
        "the burst adds exactly one executed request"
    );
    assert_eq!(outcome.prepares, 2, "the burst adds exactly one prepare");
    assert_eq!(outcome.attempts, 2, "the burst adds exactly one attempt");
    assert_eq!(outcome.turns, 1, "the burst stays inside one logical Turn");
    host.close().await.expect("the report thread closes");
    outcome
}

/// 准备期突发：首次冻结后卡住 prepare，混合来源到达后再释放；以首次冻结为起点最多两次
/// prepare、一次 execute、一次 execute 携带全部目标。
async fn batch_burst_in_preparation(iteration: usize) -> BatchOutcome {
    let mut fixture = InputBatchFixture::start(true).await;
    let (_, release) = receive_frozen(&mut fixture.gates).await;
    let mut targets = vec!["input:initial".to_owned()];
    for source in ["task:a", "task:b"] {
        let sequence = fixture
            .thread
            .send_message_wake_if_active(batch_terminal(source))
            .await
            .expect("an eligible Task terminal is accepted");
        targets.push(format!("inbox:{sequence}"));
    }
    let sequence = fixture
        .thread
        .send_message(batch_report(&format!("passive-{iteration}")))
        .await
        .expect("a passive report is accepted");
    targets.push(format!("inbox:{sequence}"));
    let sequence = fixture
        .thread
        .send_message_wake_if_active(batch_report(&format!("waking-{iteration}")))
        .await
        .expect("an eligible wake report is accepted");
    targets.push(format!("inbox:{sequence}"));
    fixture.insert(&format!("second-{iteration}")).await;
    targets.push(format!("input:second-{iteration}"));
    let accepted = Instant::now();
    release
        .send(())
        .expect("the report releases the frozen prepare");
    let (rebuilt, release) = receive_frozen(&mut fixture.gates).await;
    assert!(
        user_ids(&rebuilt).contains(&format!("input:second-{iteration}").as_str()),
        "the rebuilt candidate carries the accepted input"
    );
    let entered = Instant::now();
    release
        .send(())
        .expect("the report releases the rebuilt prepare");
    let release_at = Instant::now();
    let (executed, release) = receive_frozen(&mut fixture.executes).await;
    let release_to_execute = release_at.elapsed();
    let executed_ids: Vec<String> = executed
        .records
        .iter()
        .map(|record| record.id.clone())
        .collect();
    release.send(()).expect("the report releases the execute");
    batch_idle(&fixture.thread).await;
    assert!(
        fixture.executes.try_recv().is_err(),
        "the burst executes exactly one request"
    );
    let prepares = fixture.prepared.load(std::sync::atomic::Ordering::SeqCst);
    assert!(prepares <= 2, "at most two prepares from the first freeze");
    let effects = fixture.thread.effects().await.unwrap();
    let attempts: std::collections::BTreeSet<_> = effects
        .iter()
        .filter_map(|effect| effect.attempt.as_ref())
        .map(|attempt| attempt.attempt_id.clone())
        .collect();
    let turns: std::collections::BTreeSet<_> = effects
        .iter()
        .filter_map(|effect| effect.turn.as_ref())
        .map(|turn| turn.turn_id.clone())
        .collect();
    for id in &targets {
        let count = executed_ids
            .iter()
            .filter(|candidate| *candidate == id)
            .count();
        assert_eq!(count, 1, "the single execute carries {id} exactly once");
    }
    let outcome = BatchOutcome {
        prepares,
        executes: 1,
        attempts: attempts.len(),
        turns: turns.len(),
        accept_to_enter: Some(entered.saturating_duration_since(accepted)),
        release_to_execute: Some(release_to_execute),
        lost: 0,
        duplicate: 0,
        rejected: 0,
    };
    fixture.thread.close().await.unwrap();
    outcome
}

/// 持续过载：并发 512 个小事件、后台进度与用户消息；重复带 stop 变体，允许跨批，有限输入
/// 全部确认或明确拒绝，无饥饿无重复消费。
async fn batch_sustained_overload(stop: bool, iteration: usize) -> BatchOutcome {
    let probe = BatchProbe::new();
    let host = start_batch_report_thread(
        format!("step-batch-overload-{stop}-{iteration}"),
        Arc::clone(&probe),
        None,
        BATCH_PROGRESS_UPDATES,
    )
    .await;
    let mut submitters = Vec::with_capacity(BATCH_OVERLOAD_EVENTS);
    for index in 0..BATCH_OVERLOAD_EVENTS {
        let host = host.clone();
        submitters.push(tokio::spawn(async move {
            let id = format!("overload-{iteration}-{index}");
            match index % 3 {
                0 => host
                    .send_message_wake_if_active(batch_report(&id))
                    .await
                    .ok()
                    .map(|sequence| format!("inbox:{sequence}")),
                1 => host
                    .send_message(batch_report(&id))
                    .await
                    .ok()
                    .map(|sequence| format!("inbox:{sequence}")),
                _ => host
                    .submit_input(batch_input(&id), Some(unlimited_batch_driver()))
                    .await
                    .ok()
                    .map(|_| format!("input:{id}")),
            }
        }));
    }
    if stop {
        let mut updates = host.subscribe();
        while host.snapshot().execution.is_none() {
            assert!(
                updates.next().await.is_some(),
                "the owner stays open during the overload"
            );
        }
        host.interrupt_turn(None)
            .await
            .expect("the explicit stop is accepted");
    }
    let mut confirmed = Vec::new();
    let mut rejected = 0;
    for submitter in submitters {
        match submitter.await.expect("the submitter finished") {
            Some(identity) => confirmed.push(identity),
            None => rejected += 1,
        }
    }
    probe.set_targets(confirmed.clone());
    host.drive_pending(unlimited_batch_driver())
        .await
        .expect("pending inputs are driven after the burst");
    batch_idle(&host).await;
    let mut outcome = batch_counts(&host, &probe).await;
    outcome.rejected = rejected;
    check_batch_consumption(&probe, &confirmed, &mut outcome);
    assert_eq!(
        probe.contexts.lock().unwrap().len(),
        outcome.executes,
        "every executed request is counted once"
    );
    host.close().await.expect("the report thread closes");
    outcome
}

/// 被动事件：只发进度和 StoreOnly，并保持独立 lease；随后一条合格用户输入。此前零新增执行，
/// 之后一次执行带齐全部被动报告。
async fn batch_passive_events(iteration: usize) -> BatchOutcome {
    let probe = BatchProbe::new();
    let (gates, mut executes) = tokio::sync::mpsc::unbounded_channel();
    let host = start_batch_report_thread(
        format!("step-batch-passive-{iteration}"),
        Arc::clone(&probe),
        Some(gates),
        BATCH_PROGRESS_UPDATES,
    )
    .await;
    let first = format!("passive-{iteration}-first");
    host.submit_input(batch_input(&first), Some(unlimited_batch_driver()))
        .await
        .expect("the first input is accepted");
    let (_, release) = receive_frozen(&mut executes).await;
    // 独立 lease：被动事件期间保持，释放前不产生任何新的执行。
    let lease = host
        .acquire_wake_lease("step-batch-report")
        .expect("the report holds an independent wake lease");
    let mut targets = vec![format!("input:{first}")];
    for index in 0..BATCH_PASSIVE_REPORTS {
        let sequence = host
            .send_message(batch_report(&format!("passive-{iteration}-report-{index}")))
            .await
            .expect("a passive report is accepted");
        targets.push(format!("inbox:{sequence}"));
    }
    tokio::task::yield_now().await;
    assert_eq!(
        probe.executes.load(Ordering::SeqCst),
        1,
        "passive events start no new execution"
    );
    assert_eq!(
        probe.prepares.load(Ordering::SeqCst),
        1,
        "passive events freeze no new request"
    );
    // An active lease keeps a Turn parked by design, so the report releases it before the
    // qualifying input; the passive reports stay in the Inbox.
    lease.release();
    let second = format!("passive-{iteration}-second");
    host.submit_input(batch_input(&second), Some(unlimited_batch_driver()))
        .await
        .expect("the qualifying input is accepted");
    targets.push(format!("input:{second}"));
    probe.set_targets(targets.clone());
    let release_at = Instant::now();
    release
        .send(())
        .expect("the report releases the first request");
    wait_batch_executes(&probe, 2, "the request carrying the passive reports").await;
    batch_idle(&host).await;
    let mut outcome = batch_counts(&host, &probe).await;
    outcome.release_to_execute = Some(release_at.elapsed());
    check_batch_consumption(&probe, &targets, &mut outcome);
    assert_eq!(
        outcome.executes, 2,
        "one qualifying input adds exactly one execution"
    );
    host.close().await.expect("the report thread closes");
    outcome
}

#[test]
#[ignore = "real-clock step batch report; run with -- --ignored --nocapture --test-threads=1"]
fn step_batch_report() {
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()
        .expect("a two worker runtime");
    runtime.block_on(async {
        println!(
            "report=step_batch workers=2 warmup={BATCH_WARMUP} repeats={BATCH_REPEATS} burst_sizes={BATCH_BURST_SIZES:?} overload_events={BATCH_OVERLOAD_EVENTS} passive_reports={BATCH_PASSIVE_REPORTS} progress_updates={BATCH_PROGRESS_UPDATES} real_clock=true"
        );
        let mut idle = ScenarioSamples::default();
        for iteration in 0..(BATCH_WARMUP + BATCH_REPEATS) {
            let outcome = batch_idle_control(iteration).await;
            idle.record(iteration >= BATCH_WARMUP, outcome);
        }
        idle.print("idle_control");
        assert_eq!(idle.prepares, idle.repeats, "an idle control refreshes never");
        assert_eq!(idle.executes, idle.repeats, "an idle control executes once");

        for size in BATCH_BURST_SIZES {
            let mut samples = ScenarioSamples::default();
            for iteration in 0..(BATCH_WARMUP + BATCH_REPEATS) {
                let outcome = batch_burst_before_freeze(size, iteration).await;
                samples.record(iteration >= BATCH_WARMUP, outcome);
            }
            samples.print(&format!("burst_before_freeze_{size}"));
            assert_eq!(
                samples.executes,
                samples.repeats * 2,
                "a {size} message burst adds one executed request"
            );
        }

        let mut preparation = ScenarioSamples::default();
        for iteration in 0..(BATCH_WARMUP + BATCH_REPEATS) {
            let outcome = batch_burst_in_preparation(iteration).await;
            preparation.record(iteration >= BATCH_WARMUP, outcome);
        }
        preparation.print("burst_during_preparation");
        assert!(
            preparation.prepares <= preparation.repeats * 2,
            "a preparation burst refreshes at most once"
        );
        assert_eq!(
            preparation.executes, preparation.repeats,
            "a preparation burst executes one request"
        );

        for stop in [false, true] {
            let mut samples = ScenarioSamples::default();
            for iteration in 0..(BATCH_WARMUP + BATCH_REPEATS) {
                let outcome = batch_sustained_overload(stop, iteration).await;
                samples.record(iteration >= BATCH_WARMUP, outcome);
            }
            samples.print(&format!("sustained_overload_stop_{stop}"));
        }

        let mut passive = ScenarioSamples::default();
        for iteration in 0..(BATCH_WARMUP + BATCH_REPEATS) {
            let outcome = batch_passive_events(iteration).await;
            passive.record(iteration >= BATCH_WARMUP, outcome);
        }
        passive.print("passive_events");
        assert_eq!(
            passive.executes,
            passive.repeats * 2,
            "passive events add one execution after the qualifying input"
        );
    });
}

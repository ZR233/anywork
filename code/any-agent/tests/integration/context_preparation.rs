use crate::support;
use crate::tool_support;

use any_agent::{
    context::{ContextContent, ContextSource},
    model::DynModelSession,
    thread::{
        AgentHost, RuntimeFact,
        context_preparation::{
            ContextPreparation, ContextPreparationHook, ContextPreparationRequest, ContextPreparer,
        },
        input::InputPurpose,
    },
};
use std::sync::{Arc, Mutex};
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
    assert!(
        first.records.contains_id("compact-once"),
        "the model must see the replacement, not its pre-compaction preview"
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
    assert!(
        preview.records.ptr_eq(&observed.lock().unwrap()[0].records),
        "an unchanged preview should be shared with the actual request"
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
// that costs, whether every accepted identity is really consumed exactly once, and how long the
// last identity of a batch waits before it enters a request. Run with
// `-- --ignored --nocapture --test-threads=1`.
//
// The same driver runs on the pre-PR baseline when `STEP_BATCH_BASELINE=1` is set: the baseline
// reports the counts and latencies instead of asserting the version-dependent expectations, while
// every data-correctness check (single consumption, no per-request duplicate, no silent loss and a
// complete candidate) stays equally strict in both modes.
// ---------------------------------------------------------------------------

mod step_batch_report {
    use crate::support;
    use any_agent::context::{ContextSnapshot, OpaquePayload};
    use any_agent::model::{
        DynModelSession, ModelError, ModelFailureKind, ModelProgress, ModelRequest, ModelSession,
        ModelTextChannel, ObservedItemKind, ObservedPart, ObservedPartIdentity, ObservedPartKind,
        PreparedModelCall, ProviderPartIdentity,
    };
    use any_agent::thread::context_preparation::{
        ContextPreparation, ContextPreparationHook, ContextPreparationRequest, ContextPreparer,
    };
    use any_agent::thread::inbox::ThreadMessage;
    use any_agent::thread::input::{
        InputChange, InputDriverOptions, InputPurpose, InputState, ThreadInput,
    };
    use any_agent::thread::{
        AgentHost, AttemptOutcome, ModelStepLimit, ThreadEffectBatch, ThreadSnapshot,
    };
    use std::collections::{BTreeMap, BTreeSet};
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::{Arc, Mutex};
    use std::time::{Duration, Instant};
    use tokio::sync::{Notify, mpsc, oneshot};

    const BATCH_WARMUP: usize = 10;
    const BATCH_REPEATS: usize = 100;
    const BATCH_BURST_SIZES: [usize; 5] = [1, 8, 50, 150, 512];
    const BATCH_OVERLOAD_EVENTS: usize = 512;
    const BATCH_PASSIVE_REPORTS: usize = 8;
    const BATCH_PROGRESS_UPDATES: u64 = 10;
    const BATCH_TIMEOUT: Duration = Duration::from_secs(30);
    const BATCH_IDLE_TIMEOUT: Duration = Duration::from_secs(5);

    /// Version-dependent acceptance thresholds (asserted in the new-version mode only).
    const BATCH_PREPARATION_RELEASE_P95_MS: f64 = 100.0;
    const BATCH_OVERLOAD_RECEIPT_P95_MS: f64 = 30.0;
    const BATCH_OVERLOAD_STOP_CONFIRM_P95_MS: f64 = 100.0;
    /// The idle control is compared manually with the baseline p95: baseline * 1.1 + 1 ms.
    const BATCH_IDLE_BASELINE_NOTE: &str = "threshold=baseline_p95*1.1+1ms";

    /// Every identity the report expects the owner to admit and account for.
    #[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
    enum BatchTarget {
        /// A user input identity; its context record is `input:<id>` and its effect transition
        /// carries the raw input id.
        Input(String),
        /// An accepted Inbox sequence; its context record is `inbox:<sequence>`.
        Inbox(u64),
    }

    impl BatchTarget {
        fn context_id(&self) -> String {
            match self {
                Self::Input(id) => format!("input:{id}"),
                Self::Inbox(sequence) => format!("inbox:{sequence}"),
            }
        }
    }

    type BatchGate = (ContextSnapshot, oneshot::Sender<()>);

    fn step_batch_baseline_mode() -> bool {
        matches!(
            std::env::var("STEP_BATCH_BASELINE").as_deref(),
            Ok("1") | Ok("true") | Ok("TRUE")
        )
    }

    fn step_batch_input(id: &str) -> ThreadInput {
        ThreadInput {
            id: id.into(),
            purpose: InputPurpose::Message,
            payload: OpaquePayload::text(id),
            context: vec![support::text(id)],
        }
    }

    fn step_batch_message(id: &str) -> ThreadMessage {
        ThreadMessage {
            id: id.into(),
            source_id: "agent:child".into(),
            kind: any_agent::context::AgentMessageKind::Report,
            payload: OpaquePayload::text(id),
            context: vec![support::text(id)],
        }
    }

    fn step_batch_terminal(source: &str) -> ThreadMessage {
        ThreadMessage {
            id: format!("task-result:{source}"),
            source_id: source.into(),
            kind: any_agent::context::AgentMessageKind::Report,
            payload: OpaquePayload::new(
                "pl.core.tool-result-reference",
                1,
                format!("result:{source}"),
            )
            .expect("the terminal reference envelope is valid"),
            context: vec![support::text(source)],
        }
    }

    fn step_batch_progress_part(item_id: &str, chunk: &str) -> ObservedPart {
        let identity = ObservedPartIdentity::Provider(ProviderPartIdentity {
            item_id: Arc::from(item_id),
            output_index: Some(0),
            item_kind: ObservedItemKind::Text(ModelTextChannel::Commentary),
            part: ObservedPartKind::OutputText,
            content_index: 0,
        });
        ObservedPart::new(identity).appended(chunk)
    }

    fn unlimited_batch_driver() -> InputDriverOptions {
        InputDriverOptions {
            max_model_steps: ModelStepLimit::Unlimited,
        }
    }

    fn limited_batch_driver() -> InputDriverOptions {
        InputDriverOptions {
            max_model_steps: ModelStepLimit::Limited(8.try_into().expect("a bounded step limit")),
        }
    }

    async fn step_batch_wait_gate(receiver: &mut mpsc::UnboundedReceiver<BatchGate>) -> BatchGate {
        tokio::time::timeout(BATCH_IDLE_TIMEOUT, receiver.recv())
            .await
            .expect("the next gated boundary must be reached")
            .expect("the candidate producer remains alive")
    }

    async fn step_batch_idle(thread: &AgentHost) {
        let mut updates = thread.subscribe();
        let settled = tokio::time::timeout(BATCH_IDLE_TIMEOUT, async {
            while let Some(snapshot) = updates.next().await {
                if snapshot.execution.is_none() && snapshot.inputs.is_empty() {
                    return;
                }
            }
            panic!("owner closed before the input batch completed");
        })
        .await;
        if settled.is_err() {
            let snapshot = thread.snapshot();
            let pending: Vec<String> = snapshot
                .inputs
                .iter()
                .take(8)
                .map(|record| format!("{:?}/{:?}", record.input.id, record.state))
                .collect();
            panic!(
                "the thread never went idle while the input batch was still pending: execution={:?} inputs={} pending={:?} inbox_sequence={} consumed_messages={}",
                snapshot.execution.as_ref().map(|execution| execution.phase),
                snapshot.inputs.len(),
                pending,
                snapshot.inbox_sequence,
                snapshot.consumed_messages,
            );
        }
    }

    /// Waits until no execution is active, without requiring the pending inputs to be empty.
    async fn step_batch_wait_execution_released(thread: &AgentHost) {
        let mut updates = thread.subscribe();
        if thread.snapshot().execution.is_none() {
            return;
        }
        tokio::time::timeout(BATCH_IDLE_TIMEOUT, async {
            while let Some(snapshot) = updates.next().await {
                if snapshot.execution.is_none() {
                    return;
                }
            }
            panic!("owner closed before the stopped Turn released its execution");
        })
        .await
        .expect("the stopped Turn releases its execution");
    }

    async fn step_batch_drain(thread: &AgentHost) -> ThreadSnapshot {
        step_batch_idle(thread).await;
        let snapshot = thread.snapshot();
        assert!(
            snapshot.execution.is_none(),
            "the owner settles with no active execution"
        );
        assert!(
            snapshot.inputs.is_empty(),
            "the owner settles with no pending input"
        );
        snapshot
    }

    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    enum BatchTransitionKind {
        Pending,
        Consumed,
        Discarded,
    }

    #[derive(Debug, Clone)]
    struct BatchInputTransition {
        kind: BatchTransitionKind,
        attempt_id: Option<String>,
    }

    #[derive(Debug, Clone)]
    struct BatchWatermarkStep {
        from: u64,
        to: u64,
        admitted_attempt: Option<String>,
    }

    /// Minimal effect evidence collected from the live commits of one scenario iteration. Only
    /// identities, states and admitted-attempt names are kept; message bodies never are.
    #[derive(Debug, Clone, Default)]
    struct BatchEffectLedger {
        transitions: BTreeMap<String, Vec<BatchInputTransition>>,
        watermarks: Vec<BatchWatermarkStep>,
        admitted_attempts: BTreeSet<String>,
        turns: BTreeSet<String>,
        consumed_messages: u64,
        last_sequence: u64,
        gaps: usize,
    }

    impl BatchEffectLedger {
        fn record(&mut self, effect: &ThreadEffectBatch) {
            if self.last_sequence != 0 && effect.sequence != self.last_sequence + 1 {
                self.gaps += 1;
            }
            self.last_sequence = effect.sequence;
            if let Some(attempt) = &effect.attempt {
                self.admitted_attempts.insert(attempt.attempt_id.clone());
            }
            if let Some(turn) = &effect.turn {
                self.turns.insert(turn.turn_id.clone());
            }
            for change in effect.inputs.iter() {
                let InputChange::Transition { id, state, .. } = change else {
                    continue;
                };
                let transition = match state {
                    InputState::Pending => BatchInputTransition {
                        kind: BatchTransitionKind::Pending,
                        attempt_id: None,
                    },
                    InputState::Consumed { attempt_id, .. } => BatchInputTransition {
                        kind: BatchTransitionKind::Consumed,
                        attempt_id: Some(attempt_id.clone()),
                    },
                    InputState::Discarded => BatchInputTransition {
                        kind: BatchTransitionKind::Discarded,
                        attempt_id: None,
                    },
                };
                self.transitions
                    .entry(id.clone())
                    .or_default()
                    .push(transition);
            }
            if let Some(consumed) = effect.consumed_messages {
                assert!(
                    consumed >= self.consumed_messages,
                    "the consumed_messages watermark never regresses"
                );
                if consumed > self.consumed_messages {
                    let admitted_attempt = effect
                        .attempt
                        .as_ref()
                        .filter(|attempt| matches!(attempt.outcome, AttemptOutcome::Running))
                        .map(|attempt| attempt.attempt_id.clone());
                    self.watermarks.push(BatchWatermarkStep {
                        from: self.consumed_messages,
                        to: consumed,
                        admitted_attempt,
                    });
                    self.consumed_messages = consumed;
                }
            }
        }

        fn consumed_inputs(&self, id: &str) -> Vec<&BatchInputTransition> {
            self.transitions
                .get(id)
                .map(|transitions| {
                    transitions
                        .iter()
                        .filter(|transition| transition.kind == BatchTransitionKind::Consumed)
                        .collect()
                })
                .unwrap_or_default()
        }

        fn watermark_crossings(&self, sequence: u64) -> Vec<&BatchWatermarkStep> {
            self.watermarks
                .iter()
                .filter(|step| step.from < sequence && sequence <= step.to)
                .collect()
        }
    }

    struct BatchEffectCollector {
        ledger: Arc<Mutex<BatchEffectLedger>>,
        task: tokio::task::JoinHandle<()>,
    }

    impl BatchEffectCollector {
        fn start(host: &AgentHost) -> Self {
            let ledger = Arc::new(Mutex::new(BatchEffectLedger::default()));
            let shared = Arc::clone(&ledger);
            let host = host.clone();
            let task = tokio::spawn(async move {
                let mut updates = host.subscribe();
                let mut merged = 0u64;
                loop {
                    merge_batch_effects(&host, &shared, &mut merged).await;
                    if updates.next().await.is_none() {
                        break;
                    }
                }
                merge_batch_effects(&host, &shared, &mut merged).await;
            });
            Self { ledger, task }
        }

        async fn finish(self) -> BatchEffectLedger {
            tokio::time::timeout(BATCH_TIMEOUT, self.task)
                .await
                .expect("the effect collector observes the closed owner")
                .expect("the effect collector does not panic");
            let ledger = self.ledger.lock().unwrap().clone();
            assert_eq!(
                ledger.gaps, 0,
                "the live effect window lost commits while the report collected them"
            );
            ledger
        }
    }

    async fn merge_batch_effects(
        host: &AgentHost,
        ledger: &Mutex<BatchEffectLedger>,
        merged: &mut u64,
    ) {
        if host.snapshot().commit_sequence <= *merged {
            return;
        }
        let effects = host
            .effects()
            .await
            .expect("the live effect window is readable");
        let mut ledger = ledger.lock().unwrap();
        for effect in effects {
            if effect.sequence <= *merged {
                continue;
            }
            ledger.record(&effect);
            *merged = effect.sequence;
        }
    }

    #[derive(Debug)]
    struct BatchProbe {
        prepares: AtomicUsize,
        executes: AtomicUsize,
        active: AtomicUsize,
        maximum: AtomicUsize,
        cancelled_requests: AtomicUsize,
        provider_stop: Mutex<Option<Instant>>,
        stop_notify: Notify,
        executed_contexts: Mutex<Vec<Vec<String>>>,
        execute_times: Mutex<Vec<Instant>>,
        first_enter: Mutex<BTreeMap<String, Instant>>,
    }

    impl BatchProbe {
        fn new() -> Arc<Self> {
            Arc::new(Self {
                prepares: AtomicUsize::new(0),
                executes: AtomicUsize::new(0),
                active: AtomicUsize::new(0),
                maximum: AtomicUsize::new(0),
                cancelled_requests: AtomicUsize::new(0),
                provider_stop: Mutex::new(None),
                stop_notify: Notify::new(),
                executed_contexts: Mutex::new(Vec::new()),
                execute_times: Mutex::new(Vec::new()),
                first_enter: Mutex::new(BTreeMap::new()),
            })
        }

        /// Records the start of one real execute, its complete record identities, and the first
        /// instant each identity entered any executed request.
        fn record_execute(&self, context: &ContextSnapshot) -> usize {
            let index = self.executes.fetch_add(1, Ordering::SeqCst);
            let ids: Vec<String> = context
                .records
                .iter()
                .map(|record| record.id.clone())
                .collect();
            let now = Instant::now();
            {
                let mut first = self.first_enter.lock().unwrap();
                for id in &ids {
                    first.entry(id.clone()).or_insert(now);
                }
            }
            self.executed_contexts.lock().unwrap().push(ids);
            self.execute_times.lock().unwrap().push(now);
            index
        }

        fn first_enter(&self, context_id: &str) -> Option<Instant> {
            self.first_enter.lock().unwrap().get(context_id).copied()
        }

        fn executed_contexts(&self) -> Vec<Vec<String>> {
            self.executed_contexts.lock().unwrap().clone()
        }

        fn execute_started_at(&self, index: usize) -> Option<Instant> {
            self.execute_times.lock().unwrap().get(index).copied()
        }

        fn record_provider_stop(&self, at: Instant) {
            self.cancelled_requests.fetch_add(1, Ordering::SeqCst);
            let mut slot = self.provider_stop.lock().unwrap();
            if slot.is_none() {
                *slot = Some(at);
            }
            drop(slot);
            self.stop_notify.notify_one();
        }
    }

    struct BatchActive(Arc<BatchProbe>);

    impl Drop for BatchActive {
        fn drop(&mut self) {
            self.0.active.fetch_sub(1, Ordering::SeqCst);
        }
    }

    /// The shared provider for idle, burst, passive and overload scenarios. It gates only the
    /// first execute when requested, and can hold that execute until a cooperative stop cancels it.
    struct StepBatchModel {
        probe: Arc<BatchProbe>,
        first_execute_gate: Option<mpsc::UnboundedSender<BatchGate>>,
        progress_updates: u64,
        hold_first_until_cancel: bool,
    }

    impl ModelSession for StepBatchModel {
        async fn prepare(
            &mut self,
            request: ModelRequest,
        ) -> Result<PreparedModelCall, ModelError> {
            self.probe.prepares.fetch_add(1, Ordering::SeqCst);
            let probe = Arc::clone(&self.probe);
            let gate = self.first_execute_gate.clone();
            let progress = self.progress_updates;
            let hold_first_until_cancel = self.hold_first_until_cancel;
            Ok(PreparedModelCall::new(async move {
                let active = probe.active.fetch_add(1, Ordering::SeqCst) + 1;
                probe.maximum.fetch_max(active, Ordering::SeqCst);
                let _active = BatchActive(Arc::clone(&probe));
                let index = probe.record_execute(&request.context);
                for version in 1..=progress {
                    if let Some(stream) = &request.stream {
                        stream.publish(ModelProgress::new(
                            version,
                            vec![step_batch_progress_part("step-batch-progress", "progress")],
                        ));
                    }
                }
                if index == 0 {
                    if let Some(gates) = gate {
                        let (release, wait) = oneshot::channel();
                        gates
                            .send((request.context.clone(), release))
                            .expect("the report observes the gated execute");
                        wait.await.expect("the report releases the gated execute");
                    }
                    if hold_first_until_cancel {
                        request.cancellation.cancelled().await;
                        probe.record_provider_stop(Instant::now());
                        return Err(ModelError {
                            context_recovery: None,
                            details: None,
                            kind: ModelFailureKind::Cancelled,
                            usage: Default::default(),
                            source: None,
                        });
                    }
                }
                Ok(support::response(&request, Vec::new()))
            }))
        }

        async fn close(&mut self) -> Result<(), ModelError> {
            Ok(())
        }
    }

    async fn start_batch_report_thread(
        id: String,
        probe: Arc<BatchProbe>,
        first_execute_gate: Option<mpsc::UnboundedSender<BatchGate>>,
        progress_updates: u64,
        hold_first_until_cancel: bool,
    ) -> AgentHost {
        support::start(
            id,
            DynModelSession::new(StepBatchModel {
                probe,
                first_execute_gate,
                progress_updates,
                hold_first_until_cancel,
            }),
        )
        .await
        .expect("the report thread starts")
    }

    async fn batch_wait_executes(probe: &Arc<BatchProbe>, target: usize, what: &str) {
        let deadline = Instant::now() + BATCH_TIMEOUT;
        while probe.executes.load(Ordering::SeqCst) < target {
            assert!(Instant::now() < deadline, "timed out waiting for {what}");
            tokio::time::sleep(Duration::from_millis(1)).await;
        }
    }

    #[derive(Debug)]
    struct StepBatchPreparationHook {
        gates: mpsc::UnboundedSender<BatchGate>,
    }

    impl ContextPreparationHook for StepBatchPreparationHook {
        async fn before_step(&self, request: ContextPreparationRequest) -> ContextPreparation {
            let (release, wait) = oneshot::channel();
            self.gates
                .send((request.model.context.clone(), release))
                .expect("the report observes every frozen prepare");
            let _ = wait.await;
            ContextPreparation::Unchanged
        }
    }

    struct StepBatchPreparationModel {
        probe: Arc<BatchProbe>,
        execute_gates: mpsc::UnboundedSender<BatchGate>,
    }

    impl ModelSession for StepBatchPreparationModel {
        async fn prepare(
            &mut self,
            request: ModelRequest,
        ) -> Result<PreparedModelCall, ModelError> {
            self.probe.prepares.fetch_add(1, Ordering::SeqCst);
            let probe = Arc::clone(&self.probe);
            let gates = self.execute_gates.clone();
            Ok(PreparedModelCall::new(async move {
                let active = probe.active.fetch_add(1, Ordering::SeqCst) + 1;
                probe.maximum.fetch_max(active, Ordering::SeqCst);
                let _active = BatchActive(Arc::clone(&probe));
                probe.record_execute(&request.context);
                let (release, wait) = oneshot::channel();
                gates
                    .send((request.context.clone(), release))
                    .expect("the report observes every execute");
                let _ = wait.await;
                Ok(support::response(&request, Vec::new()))
            }))
        }

        async fn close(&mut self) -> Result<(), ModelError> {
            Ok(())
        }
    }

    #[derive(Debug)]
    struct BatchGateEvent {
        at: Instant,
        ids: Vec<String>,
    }

    fn batch_context_ids(context: &ContextSnapshot) -> Vec<String> {
        context
            .records
            .iter()
            .map(|record| record.id.clone())
            .collect()
    }

    #[derive(Debug, Default)]
    struct BatchOutcome {
        prepares: usize,
        prepare_gates: usize,
        executes: usize,
        attempts: usize,
        turns: usize,
        maximum_concurrency: usize,
        consumed: usize,
        pending_inputs: usize,
        pending_messages: usize,
        discarded: usize,
        lost: usize,
        duplicate: usize,
        rejected: usize,
        old_candidate_executes: usize,
        appended_executes: usize,
        complete_candidates: usize,
        cancelled_requests: usize,
        last_target_enter: Option<Duration>,
        release_to_execute: Option<Duration>,
        last_prepare_to_execute: Option<Duration>,
        stop_confirm: Option<Duration>,
        stop_provider: Option<Duration>,
        receipt_latencies: Vec<Duration>,
        submit_to_execute: Vec<Duration>,
    }

    fn batch_outcome(probe: &Arc<BatchProbe>, ledger: &BatchEffectLedger) -> BatchOutcome {
        BatchOutcome {
            prepares: probe.prepares.load(Ordering::SeqCst),
            executes: probe.executes.load(Ordering::SeqCst),
            attempts: ledger.admitted_attempts.len(),
            turns: ledger.turns.len(),
            maximum_concurrency: probe.maximum.load(Ordering::SeqCst),
            cancelled_requests: probe.cancelled_requests.load(Ordering::SeqCst),
            ..BatchOutcome::default()
        }
    }

    fn snapshot_input_state(snapshot: &ThreadSnapshot, id: &str) -> Option<InputState> {
        if let Some(record) = snapshot.inputs.iter().find(|record| record.input.id == id) {
            return Some(record.state.clone());
        }
        snapshot
            .terminal_inputs
            .iter()
            .find(|identity| identity.id == id)
            .map(|identity| identity.state.clone())
    }

    /// Data-correctness check shared by both versions: no single executed request may carry a
    /// target identity twice, every accepted identity must really be consumed exactly once (from
    /// effect transitions for user inputs, and from the `consumed_messages` watermark crossing plus
    /// its admitted attempt for Inbox sequences), and identities that are still legitimately
    /// Pending or Discarded in the final snapshot are counted separately instead of as lost.
    fn check_batch_consumption(
        probe: &Arc<BatchProbe>,
        ledger: &BatchEffectLedger,
        snapshot: &ThreadSnapshot,
        targets: &[BatchTarget],
        outcome: &mut BatchOutcome,
    ) {
        let target_ids: BTreeSet<String> = targets.iter().map(BatchTarget::context_id).collect();
        let executed = probe.executed_contexts();
        for context in &executed {
            let mut counted: BTreeMap<&str, usize> = BTreeMap::new();
            for id in context {
                if target_ids.contains(id) {
                    *counted.entry(id.as_str()).or_default() += 1;
                }
            }
            for (id, count) in counted {
                if count > 1 {
                    outcome.duplicate += 1;
                    println!("step_batch_duplicate_request id={id} count={count}");
                }
            }
        }
        for target in targets {
            let context_id = target.context_id();
            let appeared = executed
                .iter()
                .any(|context| context.iter().any(|candidate| candidate == &context_id));
            match target {
                BatchTarget::Input(id) => {
                    let consumed = ledger.consumed_inputs(id);
                    if consumed.len() > 1 {
                        outcome.duplicate += 1;
                    } else if consumed.len() == 1 {
                        let attempt_admitted = consumed[0]
                            .attempt_id
                            .as_ref()
                            .is_some_and(|attempt| ledger.admitted_attempts.contains(attempt));
                        if attempt_admitted && appeared {
                            outcome.consumed += 1;
                        } else {
                            outcome.lost += 1;
                        }
                    } else {
                        match snapshot_input_state(snapshot, id) {
                            Some(InputState::Pending) => outcome.pending_inputs += 1,
                            Some(InputState::Discarded) => outcome.discarded += 1,
                            _ => outcome.lost += 1,
                        }
                    }
                }
                BatchTarget::Inbox(sequence) => {
                    let crossings = ledger.watermark_crossings(*sequence);
                    if crossings.len() > 1 {
                        outcome.duplicate += 1;
                    } else if crossings.len() == 1 {
                        let attempt_admitted = crossings[0]
                            .admitted_attempt
                            .as_ref()
                            .is_some_and(|attempt| ledger.admitted_attempts.contains(attempt));
                        if attempt_admitted && appeared {
                            outcome.consumed += 1;
                        } else {
                            outcome.lost += 1;
                        }
                    } else if snapshot
                        .inbox
                        .iter()
                        .any(|record| record.sequence == *sequence)
                    {
                        outcome.pending_messages += 1;
                    } else {
                        outcome.lost += 1;
                    }
                }
            }
        }
    }

    #[derive(Debug, Clone, Copy)]
    struct BatchLatency {
        count: usize,
        p50_ms: f64,
        p95_ms: f64,
        p99_ms: f64,
        max_ms: f64,
    }

    fn batch_latency(samples: &mut [Duration]) -> Option<BatchLatency> {
        if samples.is_empty() {
            return None;
        }
        samples.sort_unstable();
        let last = samples.len() - 1;
        let pick = |percent: f64| {
            let rank = (last as f64 * percent).round() as usize;
            samples[rank.min(last)].as_secs_f64() * 1000.0
        };
        Some(BatchLatency {
            count: samples.len(),
            p50_ms: pick(0.50),
            p95_ms: pick(0.95),
            p99_ms: pick(0.99),
            max_ms: samples[last].as_secs_f64() * 1000.0,
        })
    }

    fn batch_report_row(group: &str, metric: &str, samples: &mut [Duration], extra: &str) {
        let Some(summary) = batch_latency(samples) else {
            println!(
                "group={group} metric={metric} count=0 p50_ms=N/A p95_ms=N/A p99_ms=N/A max_ms=N/A{extra}"
            );
            return;
        };
        let count = summary.count;
        let p50 = summary.p50_ms;
        let p95 = summary.p95_ms;
        let p99 = summary.p99_ms;
        let max = summary.max_ms;
        println!(
            "group={group} metric={metric} count={count} p50_ms={p50:.3} p95_ms={p95:.3} p99_ms={p99:.3} max_ms={max:.3}{extra}"
        );
    }

    fn batch_p95_ms(samples: &mut [Duration]) -> Option<f64> {
        batch_latency(samples).map(|summary| summary.p95_ms)
    }

    #[derive(Debug, Default)]
    struct ScenarioSamples {
        last_target_enter: Vec<Duration>,
        release_to_execute: Vec<Duration>,
        last_prepare_to_execute: Vec<Duration>,
        receipt_latencies: Vec<Duration>,
        submit_to_execute: Vec<Duration>,
        stop_confirm: Vec<Duration>,
        stop_provider: Vec<Duration>,
        prepares: usize,
        prepare_gates: usize,
        executes: usize,
        attempts: usize,
        turns: usize,
        maximum_concurrency: usize,
        consumed: usize,
        pending_inputs: usize,
        pending_messages: usize,
        discarded: usize,
        lost: usize,
        duplicate: usize,
        rejected: usize,
        old_candidate_executes: usize,
        appended_executes: usize,
        complete_candidates: usize,
        cancelled_requests: usize,
        repeats: usize,
    }

    impl ScenarioSamples {
        fn record(&mut self, measured: bool, outcome: BatchOutcome) {
            if !measured {
                return;
            }
            if let Some(value) = outcome.last_target_enter {
                self.last_target_enter.push(value);
            }
            if let Some(value) = outcome.release_to_execute {
                self.release_to_execute.push(value);
            }
            if let Some(value) = outcome.last_prepare_to_execute {
                self.last_prepare_to_execute.push(value);
            }
            if let Some(value) = outcome.stop_confirm {
                self.stop_confirm.push(value);
            }
            if let Some(value) = outcome.stop_provider {
                self.stop_provider.push(value);
            }
            self.receipt_latencies.extend(outcome.receipt_latencies);
            self.submit_to_execute.extend(outcome.submit_to_execute);
            self.prepares += outcome.prepares;
            self.prepare_gates += outcome.prepare_gates;
            self.executes += outcome.executes;
            self.attempts += outcome.attempts;
            self.turns += outcome.turns;
            self.maximum_concurrency = self.maximum_concurrency.max(outcome.maximum_concurrency);
            self.consumed += outcome.consumed;
            self.pending_inputs += outcome.pending_inputs;
            self.pending_messages += outcome.pending_messages;
            self.discarded += outcome.discarded;
            self.lost += outcome.lost;
            self.duplicate += outcome.duplicate;
            self.rejected += outcome.rejected;
            self.old_candidate_executes += outcome.old_candidate_executes;
            self.appended_executes += outcome.appended_executes;
            self.complete_candidates += outcome.complete_candidates;
            self.cancelled_requests += outcome.cancelled_requests;
            self.repeats += 1;
        }

        fn print(&mut self, label: &str) {
            batch_report_row(label, "last_target_enter", &mut self.last_target_enter, "");
            if !self.release_to_execute.is_empty() {
                batch_report_row(
                    label,
                    "release_to_execute",
                    &mut self.release_to_execute,
                    "",
                );
            }
            if !self.last_prepare_to_execute.is_empty() {
                batch_report_row(
                    label,
                    "last_prepare_to_execute",
                    &mut self.last_prepare_to_execute,
                    "",
                );
            }
            if !self.receipt_latencies.is_empty() {
                batch_report_row(label, "receipt", &mut self.receipt_latencies, "");
            }
            if !self.submit_to_execute.is_empty() {
                batch_report_row(label, "submit_to_execute", &mut self.submit_to_execute, "");
            }
            if !self.stop_confirm.is_empty() {
                batch_report_row(label, "stop_confirm", &mut self.stop_confirm, "");
            }
            if !self.stop_provider.is_empty() {
                batch_report_row(label, "stop_provider", &mut self.stop_provider, "");
            }
            let repeats = self.repeats.max(1) as f64;
            let rounds = self.repeats;
            let prepares = self.prepares;
            let prepare_gates = self.prepare_gates;
            let executes = self.executes;
            let attempts = self.attempts;
            let turns = self.turns;
            let maximum = self.maximum_concurrency;
            let consumed = self.consumed;
            let pending_inputs = self.pending_inputs;
            let pending_messages = self.pending_messages;
            let discarded = self.discarded;
            let lost = self.lost;
            let duplicate = self.duplicate;
            let rejected = self.rejected;
            let old_candidate_executes = self.old_candidate_executes;
            let appended_executes = self.appended_executes;
            let complete_candidates = self.complete_candidates;
            let cancelled_requests = self.cancelled_requests;
            println!(
                "group={label} summary repeats={rounds} prepares={prepares} prepare_gates={prepare_gates} executes={executes} attempts={attempts} turns={turns} maximum_concurrency={maximum} prepares_per_repeat={:.2} prepare_gates_per_repeat={:.2} executes_per_repeat={:.2} attempts_per_repeat={:.2} turns_per_repeat={:.2} consumed={consumed} pending_inputs={pending_inputs} pending_messages={pending_messages} discarded={discarded} lost={lost} duplicate={duplicate} rejected={rejected} old_candidate_executes={old_candidate_executes} appended_executes={appended_executes} complete_candidates={complete_candidates} cancelled_requests={cancelled_requests}",
                prepares as f64 / repeats,
                prepare_gates as f64 / repeats,
                executes as f64 / repeats,
                attempts as f64 / repeats,
                turns as f64 / repeats,
            );
            assert_eq!(self.lost, 0, "{label} lost an accepted identity");
            assert_eq!(self.duplicate, 0, "{label} consumed an identity twice");
            assert_eq!(
                self.pending_inputs, 0,
                "{label} left a pending input that the scenario should have drained"
            );
        }
    }

    /// 空载对照：单条输入，模型立即成功，一次执行且零刷新；记录 T2-T0。
    async fn batch_idle_control(iteration: usize) -> BatchOutcome {
        let probe = BatchProbe::new();
        let host = start_batch_report_thread(
            format!("step-batch-idle-{iteration}"),
            Arc::clone(&probe),
            None,
            0,
            false,
        )
        .await;
        let collector = BatchEffectCollector::start(&host);
        let id = format!("idle-{iteration}");
        let target = BatchTarget::Input(id.clone());
        let submitted_at = Instant::now();
        let _accepted = host
            .submit_input(step_batch_input(&id), Some(unlimited_batch_driver()))
            .await
            .expect("the control input is accepted");
        let accepted_at = Instant::now();
        let snapshot = step_batch_drain(&host).await;
        host.close().await.expect("the report thread closes");
        let ledger = collector.finish().await;
        let targets = vec![target];
        let mut outcome = batch_outcome(&probe, &ledger);
        check_batch_consumption(&probe, &ledger, &snapshot, &targets, &mut outcome);
        let entered = probe
            .first_enter(&targets[0].context_id())
            .expect("the control input enters an executed request");
        let t2_t0 = entered.saturating_duration_since(submitted_at);
        outcome.last_target_enter = Some(t2_t0);
        outcome.submit_to_execute = vec![t2_t0];
        outcome.receipt_latencies = vec![accepted_at.saturating_duration_since(submitted_at)];
        assert_eq!(outcome.prepares, 1, "the control request freezes once");
        assert_eq!(outcome.executes, 1, "the control request executes once");
        assert_eq!(outcome.attempts, 1, "the control Turn admits one attempt");
        assert_eq!(outcome.turns, 1, "the control input keeps one logical Turn");
        assert_eq!(outcome.consumed, 1, "the control input is consumed once");
        assert_eq!(
            outcome.maximum_concurrency, 1,
            "the control keeps one foreground request"
        );
        outcome
    }

    /// 冻结前突发：首次请求运行中接收 1/8/50/150/512 条小消息后释放首个请求；新版每组只增加
    /// 一个执行请求并完整覆盖合格批次，未等待凑批。
    async fn batch_burst_before_freeze(
        size: usize,
        iteration: usize,
        strict: bool,
    ) -> BatchOutcome {
        let probe = BatchProbe::new();
        let (gate_tx, mut gate_rx) = mpsc::unbounded_channel();
        let host = start_batch_report_thread(
            format!("step-batch-burst-{size}-{iteration}"),
            Arc::clone(&probe),
            Some(gate_tx),
            0,
            false,
        )
        .await;
        let collector = BatchEffectCollector::start(&host);
        let first_id = format!("burst-{size}-{iteration}-first");
        let _accepted = host
            .submit_input(step_batch_input(&first_id), Some(unlimited_batch_driver()))
            .await
            .expect("the first input is accepted");
        let (_, release) = step_batch_wait_gate(&mut gate_rx).await;
        let mut targets = vec![BatchTarget::Input(first_id.clone())];
        let mut last_accepted_at = Instant::now();
        let mut last_target = BatchTarget::Input(first_id);
        for index in 0..size {
            let sequence = host
                .send_message_wake_if_active(step_batch_message(&format!(
                    "burst-{size}-{iteration}-wake-{index}"
                )))
                .await
                .expect("an eligible wake report is accepted");
            let target = BatchTarget::Inbox(sequence);
            targets.push(target.clone());
            last_accepted_at = Instant::now();
            last_target = target;
        }
        release
            .send(())
            .expect("the report releases the first request");
        let snapshot = step_batch_drain(&host).await;
        host.close().await.expect("the report thread closes");
        let ledger = collector.finish().await;
        let mut outcome = batch_outcome(&probe, &ledger);
        check_batch_consumption(&probe, &ledger, &snapshot, &targets, &mut outcome);
        outcome.last_target_enter = probe
            .first_enter(&last_target.context_id())
            .map(|at| at.saturating_duration_since(last_accepted_at));
        assert!(
            outcome.last_target_enter.is_some(),
            "a {size} message burst expects the last identity to enter a request"
        );
        assert_eq!(
            outcome.pending_messages, 0,
            "a {size} message burst drains its Inbox"
        );
        if strict {
            let contexts = probe.executed_contexts();
            assert_eq!(
                contexts.len(),
                2,
                "a {size} message burst adds exactly one executed request"
            );
            assert_eq!(outcome.prepares, 2, "the burst adds exactly one prepare");
            assert_eq!(outcome.executes, 2, "the burst adds exactly one execute");
            assert_eq!(outcome.attempts, 2, "the burst adds exactly one attempt");
            assert_eq!(outcome.turns, 1, "the burst stays inside one logical Turn");
            for target in &targets[1..] {
                let context_id = target.context_id();
                let count = contexts[1]
                    .iter()
                    .filter(|candidate| **candidate == context_id)
                    .count();
                assert_eq!(
                    count, 1,
                    "the added executed request carries {context_id} exactly once"
                );
            }
        }
        outcome
    }

    /// 准备期突发：用同一份驱动同时服务 prepare 与 execute 屏障，两版都可运行。首次释放屏障前
    /// 记录 release_at；报告旧候选执行次数、追加执行次数与新版实际次数。新版严格验证最多两次
    /// prepare 且只有一份携带全部输入的候选执行；基线模式只放宽计数/时序断言，数据正确性不变。
    async fn batch_burst_in_preparation(iteration: usize, strict: bool) -> BatchOutcome {
        let (prepare_tx, mut prepare_rx) = mpsc::unbounded_channel();
        let (execute_tx, mut execute_rx) = mpsc::unbounded_channel();
        let probe = BatchProbe::new();
        let thread = support::start(
            format!("step-batch-preparation-{iteration}"),
            DynModelSession::new(StepBatchPreparationModel {
                probe: Arc::clone(&probe),
                execute_gates: execute_tx,
            }),
        )
        .await
        .expect("the preparation report thread starts");
        let collector = BatchEffectCollector::start(&thread);
        thread
            .set_context_preparation(Some(ContextPreparer::new(StepBatchPreparationHook {
                gates: prepare_tx,
            })))
            .await
            .expect("the report installs its preparation hook");
        thread
            .submit_input(step_batch_input("initial"), Some(limited_batch_driver()))
            .await
            .expect("the preparation report input is accepted");
        let (initial_context, initial_release) = step_batch_wait_gate(&mut prepare_rx).await;
        let mut prepare_events = vec![BatchGateEvent {
            at: Instant::now(),
            ids: batch_context_ids(&initial_context),
        }];
        let mut targets = vec![BatchTarget::Input("initial".into())];
        for source in ["task:a", "task:b"] {
            let sequence = thread
                .send_message_wake_if_active(step_batch_terminal(source))
                .await
                .expect("an eligible Task terminal is accepted");
            targets.push(BatchTarget::Inbox(sequence));
        }
        let sequence = thread
            .send_message(step_batch_message(&format!("passive-{iteration}")))
            .await
            .expect("a passive report is accepted");
        targets.push(BatchTarget::Inbox(sequence));
        let sequence = thread
            .send_message_wake_if_active(step_batch_message(&format!("waking-{iteration}")))
            .await
            .expect("an eligible wake report is accepted");
        targets.push(BatchTarget::Inbox(sequence));
        let second_id = format!("second-{iteration}");
        let second_receipt = thread
            .submit_input(step_batch_input(&second_id), None)
            .await
            .expect("the second input is accepted during preparation");
        assert_eq!(second_receipt.state, InputState::Pending);
        targets.push(BatchTarget::Input(second_id.clone()));
        let last_accepted_at = Instant::now();
        let last_target = BatchTarget::Input(second_id);
        let release_at = Instant::now();
        initial_release
            .send(())
            .expect("the report releases the initial prepare");
        let mut execute_events: Vec<BatchGateEvent> = Vec::new();
        let mut updates = thread.subscribe();
        let driver = async {
            loop {
                let all_entered = targets
                    .iter()
                    .all(|target| probe.first_enter(&target.context_id()).is_some());
                let snapshot = thread.snapshot();
                if all_entered && snapshot.execution.is_none() && snapshot.inputs.is_empty() {
                    break;
                }
                tokio::select! {
                    Some((context, release)) = prepare_rx.recv() => {
                        prepare_events.push(BatchGateEvent {
                            at: Instant::now(),
                            ids: batch_context_ids(&context),
                        });
                        release.send(()).expect("the report releases a prepare gate");
                    }
                    Some((context, release)) = execute_rx.recv() => {
                        execute_events.push(BatchGateEvent {
                            at: Instant::now(),
                            ids: batch_context_ids(&context),
                        });
                        release.send(()).expect("the report releases an execute gate");
                    }
                    update = updates.next() => {
                        assert!(
                            update.is_some(),
                            "the owner closed before the preparation burst settled"
                        );
                    }
                }
            }
        };
        tokio::time::timeout(BATCH_TIMEOUT, driver)
            .await
            .expect("the preparation burst settles without another input");
        let snapshot = step_batch_drain(&thread).await;
        thread.close().await.expect("the report thread closes");
        let ledger = collector.finish().await;
        let mut outcome = batch_outcome(&probe, &ledger);
        assert_eq!(
            outcome.executes,
            execute_events.len(),
            "every execute is observed at its gate"
        );
        let all_target_ids: BTreeSet<String> =
            targets.iter().map(BatchTarget::context_id).collect();
        let mut old_candidate_executes = 0usize;
        let mut complete_executes = 0usize;
        let mut complete_event: Option<&BatchGateEvent> = None;
        for event in &execute_events {
            if all_target_ids.iter().all(|id| event.ids.contains(id)) {
                complete_executes += 1;
                if complete_event.is_none() {
                    complete_event = Some(event);
                }
            } else {
                old_candidate_executes += 1;
            }
        }
        let actual_executes = execute_events.len();
        outcome.prepare_gates = prepare_events.len();
        outcome.old_candidate_executes = old_candidate_executes;
        outcome.appended_executes = actual_executes.saturating_sub(1);
        outcome.complete_candidates = complete_executes;
        check_batch_consumption(&probe, &ledger, &snapshot, &targets, &mut outcome);
        assert_eq!(
            outcome.pending_messages, 0,
            "the preparation burst consumes its Inbox"
        );
        let complete_event =
            complete_event.expect("one executed candidate carries every accepted target");
        for target in &targets {
            let context_id = target.context_id();
            let count = complete_event
                .ids
                .iter()
                .filter(|id| **id == context_id)
                .count();
            assert_eq!(
                count, 1,
                "the complete candidate carries {context_id} exactly once"
            );
        }
        outcome.last_target_enter = probe
            .first_enter(&last_target.context_id())
            .map(|at| at.saturating_duration_since(last_accepted_at));
        outcome.release_to_execute = Some(complete_event.at.saturating_duration_since(release_at));
        if let Some(last_prepare) = prepare_events.last() {
            outcome.last_prepare_to_execute =
                Some(complete_event.at.saturating_duration_since(last_prepare.at));
        }
        assert!(
            outcome.last_target_enter.is_some(),
            "the last accepted preparation target enters the complete request"
        );
        assert!(
            prepare_events
                .iter()
                .any(|event| event.ids.iter().any(|id| id == "input:initial")),
            "the first frozen prepare carries the initial input"
        );
        if strict {
            assert!(
                prepare_events.len() <= 2,
                "at most two prepares from the first freeze"
            );
            assert!(
                outcome.prepares <= 2,
                "at most two model prepares from the first freeze"
            );
            assert_eq!(
                complete_executes, 1,
                "one executed candidate carries every accepted target"
            );
            assert_eq!(
                old_candidate_executes, 0,
                "no old candidate executes before the rebuilt candidate"
            );
            assert_eq!(
                actual_executes, 1,
                "the preparation burst executes exactly one request"
            );
            assert_eq!(
                outcome.appended_executes, 0,
                "no appended request executes after the complete candidate"
            );
        }
        outcome
    }

    /// One accepted overload event with the time it was accepted and, for user inputs, the T0/T1
    /// boundary used for the receipt latency.
    #[derive(Debug, Clone)]
    struct BatchSubmission {
        target: BatchTarget,
        accepted_at: Instant,
        submitted_at: Option<Instant>,
        receipt_latency: Option<Duration>,
    }

    /// 持续过载：并发提交 512 个小事件、后台进度与带唯一 ID 的用户输入；stop 变体等待在途请求，
    /// 记录定向 stop 的发起/确认/provider 实际停止三个时间并单独统计被取消的旧请求。
    async fn batch_sustained_overload(stop: bool, iteration: usize, strict: bool) -> BatchOutcome {
        let probe = BatchProbe::new();
        let host = start_batch_report_thread(
            format!("step-batch-overload-{stop}-{iteration}"),
            Arc::clone(&probe),
            None,
            BATCH_PROGRESS_UPDATES,
            stop,
        )
        .await;
        let collector = BatchEffectCollector::start(&host);
        let mut submitters = Vec::with_capacity(BATCH_OVERLOAD_EVENTS);
        for index in 0..BATCH_OVERLOAD_EVENTS {
            let host = host.clone();
            submitters.push(tokio::spawn(async move {
                let id = format!("overload-{iteration}-{index}");
                match index % 3 {
                    0 => {
                        let result = host
                            .send_message_wake_if_active(step_batch_message(&id))
                            .await;
                        let accepted_at = Instant::now();
                        result.ok().map(|sequence| BatchSubmission {
                            target: BatchTarget::Inbox(sequence),
                            accepted_at,
                            submitted_at: None,
                            receipt_latency: None,
                        })
                    }
                    1 => {
                        let result = host.send_message(step_batch_message(&id)).await;
                        let accepted_at = Instant::now();
                        result.ok().map(|sequence| BatchSubmission {
                            target: BatchTarget::Inbox(sequence),
                            accepted_at,
                            submitted_at: None,
                            receipt_latency: None,
                        })
                    }
                    _ => {
                        let submitted_at = Instant::now();
                        let result = host
                            .submit_input(step_batch_input(&id), Some(unlimited_batch_driver()))
                            .await;
                        let accepted_at = Instant::now();
                        result.ok().map(|_| BatchSubmission {
                            target: BatchTarget::Input(id),
                            accepted_at,
                            submitted_at: Some(submitted_at),
                            receipt_latency: Some(
                                accepted_at.saturating_duration_since(submitted_at),
                            ),
                        })
                    }
                }
            }));
        }
        let mut stop_confirm = None;
        let mut stop_provider = None;
        if stop {
            batch_wait_executes(&probe, 1, "the request in flight before the explicit stop").await;
            let initiate = Instant::now();
            host.interrupt_turn(None)
                .await
                .expect("the explicit stop is accepted");
            let confirm = Instant::now();
            stop_confirm = Some(confirm.saturating_duration_since(initiate));
            let provider_stopped = tokio::time::timeout(BATCH_TIMEOUT, async {
                loop {
                    let seen = *probe.provider_stop.lock().unwrap();
                    if let Some(at) = seen {
                        return at;
                    }
                    probe.stop_notify.notified().await;
                }
            })
            .await
            .expect("the provider observes the cooperative stop");
            stop_provider = Some(provider_stopped.saturating_duration_since(initiate));
        }
        let mut accepted = Vec::new();
        let mut rejected = 0usize;
        for submitter in submitters {
            match submitter.await.expect("the submitter finished") {
                Some(submission) => accepted.push(submission),
                None => rejected += 1,
            }
        }
        if stop {
            // The explicit stop settles asynchronously: driving the pending inputs before the
            // stopped Turn released its execution lets the settle reset the driver again, so the
            // accepted inputs would stay pending forever.
            step_batch_wait_execution_released(&host).await;
        }
        host.drive_pending(unlimited_batch_driver())
            .await
            .expect("pending inputs are driven after the burst");
        let snapshot = step_batch_drain(&host).await;
        host.close().await.expect("the report thread closes");
        let ledger = collector.finish().await;
        let targets: Vec<BatchTarget> = accepted
            .iter()
            .map(|submission| submission.target.clone())
            .collect();
        let mut outcome = batch_outcome(&probe, &ledger);
        outcome.rejected = rejected;
        outcome.stop_confirm = stop_confirm;
        outcome.stop_provider = stop_provider;
        check_batch_consumption(&probe, &ledger, &snapshot, &targets, &mut outcome);
        let mut last_entered: Option<(Instant, Instant)> = None;
        for submission in &accepted {
            let context_id = submission.target.context_id();
            let entered = probe.first_enter(&context_id);
            if let Some(latency) = submission.receipt_latency {
                outcome.receipt_latencies.push(latency);
            }
            let Some(entered) = entered else {
                continue;
            };
            if let Some(submitted_at) = submission.submitted_at {
                outcome
                    .submit_to_execute
                    .push(entered.saturating_duration_since(submitted_at));
            }
            let reference = submission.submitted_at.unwrap_or(submission.accepted_at);
            match last_entered {
                Some((previous, _)) if reference < previous => {}
                _ => last_entered = Some((reference, entered)),
            }
        }
        outcome.last_target_enter =
            last_entered.map(|(reference, entered)| entered.saturating_duration_since(reference));
        assert!(
            outcome.last_target_enter.is_some(),
            "the overload measures the last target entering an executed request"
        );
        if stop {
            assert!(
                outcome.cancelled_requests >= 1,
                "the cooperative stop cancels the in-flight request"
            );
            if strict {
                assert_eq!(
                    outcome.cancelled_requests, 1,
                    "the stop cancels exactly one old request"
                );
                assert!(
                    outcome.stop_confirm.is_some(),
                    "the stop confirmation is measured"
                );
                assert!(
                    outcome.stop_provider.is_some(),
                    "the provider actual stop is measured"
                );
            }
        } else {
            assert_eq!(
                outcome.cancelled_requests, 0,
                "a request without a stop is never cancelled"
            );
            assert!(
                !outcome.receipt_latencies.is_empty(),
                "the overload measures user input receipts"
            );
            assert!(
                !outcome.submit_to_execute.is_empty(),
                "the overload measures target entry into executed requests"
            );
            if strict {
                assert_eq!(
                    outcome.submit_to_execute.len(),
                    outcome.receipt_latencies.len(),
                    "every accepted user input enters an executed request"
                );
            }
        }
        outcome
    }

    /// 被动事件：只发进度和 StoreOnly，并保持独立 lease；随后一条合格用户输入。此前零新增执行，
    /// 之后一次执行带齐全部被动报告。
    async fn batch_passive_events(iteration: usize, strict: bool) -> BatchOutcome {
        let probe = BatchProbe::new();
        let (gate_tx, mut gate_rx) = mpsc::unbounded_channel();
        let host = start_batch_report_thread(
            format!("step-batch-passive-{iteration}"),
            Arc::clone(&probe),
            Some(gate_tx),
            BATCH_PROGRESS_UPDATES,
            false,
        )
        .await;
        let collector = BatchEffectCollector::start(&host);
        let first_id = format!("passive-{iteration}-first");
        host.submit_input(step_batch_input(&first_id), Some(unlimited_batch_driver()))
            .await
            .expect("the first input is accepted");
        let (_, release) = step_batch_wait_gate(&mut gate_rx).await;
        let lease = host
            .acquire_wake_lease("step-batch-report")
            .expect("the report holds an independent wake lease");
        let mut targets = vec![BatchTarget::Input(first_id)];
        for index in 0..BATCH_PASSIVE_REPORTS {
            let sequence = host
                .send_message(step_batch_message(&format!(
                    "passive-{iteration}-report-{index}"
                )))
                .await
                .expect("a passive report is accepted");
            targets.push(BatchTarget::Inbox(sequence));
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
        lease.release();
        let second_id = format!("passive-{iteration}-second");
        host.submit_input(step_batch_input(&second_id), Some(unlimited_batch_driver()))
            .await
            .expect("the qualifying input is accepted");
        let second_target = BatchTarget::Input(second_id);
        targets.push(second_target.clone());
        let last_accepted_at = Instant::now();
        let release_at = Instant::now();
        release
            .send(())
            .expect("the report releases the first request");
        let snapshot = step_batch_drain(&host).await;
        host.close().await.expect("the report thread closes");
        let ledger = collector.finish().await;
        let mut outcome = batch_outcome(&probe, &ledger);
        check_batch_consumption(&probe, &ledger, &snapshot, &targets, &mut outcome);
        let entered = probe
            .first_enter(&second_target.context_id())
            .expect("the qualifying input enters the second request");
        let second_execute_at = probe
            .execute_started_at(1)
            .expect("the request carrying the passive reports starts");
        outcome.last_target_enter = Some(entered.saturating_duration_since(last_accepted_at));
        outcome.release_to_execute = Some(second_execute_at.saturating_duration_since(release_at));
        assert_eq!(
            outcome.pending_messages, 0,
            "the qualifying input consumes the passive reports"
        );
        if strict {
            assert_eq!(
                outcome.executes, 2,
                "one qualifying input adds exactly one execution"
            );
            assert_eq!(
                outcome.prepares, 2,
                "the qualifying input freezes one more request"
            );
        }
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
            let baseline = step_batch_baseline_mode();
            let strict = !baseline;
            let mode = if baseline { "baseline" } else { "new" };
            println!(
                "report=step_batch workers=2 warmup={BATCH_WARMUP} repeats={BATCH_REPEATS} burst_sizes={BATCH_BURST_SIZES:?} overload_events={BATCH_OVERLOAD_EVENTS} passive_reports={BATCH_PASSIVE_REPORTS} progress_updates={BATCH_PROGRESS_UPDATES} real_clock=true mode={mode} strict_count_and_timing_assertions={strict} idle_threshold={BATCH_IDLE_BASELINE_NOTE} preparation_prepare_limit=2 preparation_release_to_execute_p95_ms={BATCH_PREPARATION_RELEASE_P95_MS} overload_receipt_p95_ms={BATCH_OVERLOAD_RECEIPT_P95_MS} overload_stop_confirm_p95_ms={BATCH_OVERLOAD_STOP_CONFIRM_P95_MS}"
            );

            let mut idle = ScenarioSamples::default();
            for iteration in 0..(BATCH_WARMUP + BATCH_REPEATS) {
                let outcome = batch_idle_control(iteration).await;
                idle.record(iteration >= BATCH_WARMUP, outcome);
            }
            idle.print("idle_control");
            assert_eq!(
                idle.last_target_enter.len(),
                idle.repeats,
                "idle control records T2-T0 every round"
            );
            let idle_p95 = batch_p95_ms(&mut idle.submit_to_execute)
                .expect("idle control measures T2-T0 every round");
            println!(
                "group=idle_control metric=submit_to_execute_p95 value_ms={idle_p95:.3} {BATCH_IDLE_BASELINE_NOTE}"
            );

            for size in BATCH_BURST_SIZES {
                let mut samples = ScenarioSamples::default();
                for iteration in 0..(BATCH_WARMUP + BATCH_REPEATS) {
                    let outcome = batch_burst_before_freeze(size, iteration, strict).await;
                    samples.record(iteration >= BATCH_WARMUP, outcome);
                }
                samples.print(&format!("burst_before_freeze_{size}"));
                assert_eq!(
                    samples.last_target_enter.len(),
                    samples.repeats,
                    "a {size} message burst measures the last target entry every round"
                );
                if strict {
                    assert_eq!(
                        samples.executes,
                        samples.repeats * 2,
                        "a {size} message burst adds one executed request"
                    );
                    assert_eq!(
                        samples.prepares,
                        samples.repeats * 2,
                        "a {size} message burst adds one prepare"
                    );
                    assert_eq!(
                        samples.attempts,
                        samples.repeats * 2,
                        "a {size} message burst adds one attempt"
                    );
                    assert_eq!(
                        samples.turns, samples.repeats,
                        "a {size} message burst stays inside one logical Turn"
                    );
                }
            }

            let mut preparation = ScenarioSamples::default();
            for iteration in 0..(BATCH_WARMUP + BATCH_REPEATS) {
                let outcome = batch_burst_in_preparation(iteration, strict).await;
                preparation.record(iteration >= BATCH_WARMUP, outcome);
            }
            preparation.print("burst_during_preparation");
            assert_eq!(
                preparation.last_target_enter.len(),
                preparation.repeats,
                "a preparation burst measures the last target entry every round"
            );
            assert_eq!(
                preparation.release_to_execute.len(),
                preparation.repeats,
                "a preparation burst measures release-to-execute every round"
            );
            if strict {
                assert!(
                    preparation.prepare_gates <= preparation.repeats * 2,
                    "a preparation burst prepares at most twice per round"
                );
                assert!(
                    preparation.prepares <= preparation.repeats * 2,
                    "a preparation burst prepares the model at most twice per round"
                );
                assert_eq!(
                    preparation.executes, preparation.repeats,
                    "a preparation burst executes exactly one request per round"
                );
                assert_eq!(
                    preparation.old_candidate_executes, 0,
                    "no old candidate executes before the rebuilt candidate"
                );
                assert_eq!(
                    preparation.appended_executes, 0,
                    "no appended request executes after the complete candidate"
                );
                let p95 = batch_p95_ms(&mut preparation.release_to_execute)
                    .expect("a preparation burst measures release-to-execute");
                assert!(
                    p95 <= BATCH_PREPARATION_RELEASE_P95_MS,
                    "release to complete execute p95 {p95:.3} ms exceeds {} ms",
                    BATCH_PREPARATION_RELEASE_P95_MS
                );
            }

            for stop in [false, true] {
                let mut samples = ScenarioSamples::default();
                for iteration in 0..(BATCH_WARMUP + BATCH_REPEATS) {
                    let outcome = batch_sustained_overload(stop, iteration, strict).await;
                    samples.record(iteration >= BATCH_WARMUP, outcome);
                }
                samples.print(&format!("sustained_overload_stop_{stop}"));
                assert!(
                    samples.receipt_latencies.len() >= samples.repeats,
                    "sustained_overload_stop_{stop} measures user input receipts every round"
                );
                if stop {
                    assert_eq!(
                        samples.stop_confirm.len(),
                        samples.repeats,
                        "every stop round records the confirm time"
                    );
                    assert_eq!(
                        samples.stop_provider.len(),
                        samples.repeats,
                        "every stop round records the provider actual stop time"
                    );
                    assert!(
                        samples.cancelled_requests >= samples.repeats,
                        "every stop round cancels the old request"
                    );
                    if strict {
                        assert_eq!(
                            samples.cancelled_requests, samples.repeats,
                            "every stop round cancels exactly one old request"
                        );
                        let p95 = batch_p95_ms(&mut samples.stop_confirm)
                            .expect("the cooperative stop confirm p95 is measured");
                        assert!(
                            p95 <= BATCH_OVERLOAD_STOP_CONFIRM_P95_MS,
                            "cooperative stop confirm p95 {p95:.3} ms exceeds {} ms",
                            BATCH_OVERLOAD_STOP_CONFIRM_P95_MS
                        );
                    }
                } else if strict {
                    let p95 = batch_p95_ms(&mut samples.receipt_latencies)
                        .expect("the non-stop overload receipt p95 is measured");
                    assert!(
                        p95 <= BATCH_OVERLOAD_RECEIPT_P95_MS,
                        "non-stop overload receipt p95 {p95:.3} ms exceeds {} ms",
                        BATCH_OVERLOAD_RECEIPT_P95_MS
                    );
                }
            }

            let mut passive = ScenarioSamples::default();
            for iteration in 0..(BATCH_WARMUP + BATCH_REPEATS) {
                let outcome = batch_passive_events(iteration, strict).await;
                passive.record(iteration >= BATCH_WARMUP, outcome);
            }
            passive.print("passive_events");
            assert_eq!(
                passive.last_target_enter.len(),
                passive.repeats,
                "passive events measure the last target entry every round"
            );
            assert_eq!(
                passive.release_to_execute.len(),
                passive.repeats,
                "passive events measure release-to-execute every round"
            );
            if strict {
                assert_eq!(
                    passive.executes,
                    passive.repeats * 2,
                    "passive events add one execution after the qualifying input"
                );
            }
        });
    }
}

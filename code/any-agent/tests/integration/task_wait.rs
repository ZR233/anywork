//! The Native Program owns observation, while the Thread owns the Process lifetime.
use crate::{native_program, support};
use any_agent::context::{ContextSource, OpaquePayload};
use any_agent::model::DynModelSession;
use any_agent::thread::task::{LifetimeOwner, TaskCancellationReceipt, TaskStatus};
use any_agent::thread::{ProcessWait, StepInput, TaskAccess, ThreadError, ToolOutcome};
use any_agent::tool::ToolOutput;
use any_agent::tool::opaque::{
    CallContext, ProcessAdmission, ProcessBootstrap, Registration, RuntimeTool, ToolError,
};
use any_agent::{AgentHost, Tool, ToolDefinition};
use std::sync::{
    Arc, LazyLock, Mutex,
    atomic::{AtomicUsize, Ordering},
};
use std::time::Duration;
use tokio::sync::oneshot;
use tokio_util::sync::CancellationToken;

#[derive(Debug)]
struct Process {
    release: CancellationToken,
    started: CancellationToken,
    launches: Arc<AtomicUsize>,
}

impl Tool for Process {
    type Input = OpaquePayload;
    type Context = CallContext;
    type Output = ToolOutput;
    type Error = ToolError;

    fn definition(&self) -> &ToolDefinition {
        static DEFINITION: LazyLock<ToolDefinition> = LazyLock::new(|| {
            ToolDefinition::text("fixture_process", "Gated process fixture").unwrap()
        });
        &DEFINITION
    }

    async fn execute(
        &self,
        _: OpaquePayload,
        context: CallContext,
    ) -> Result<ToolOutput, ToolError> {
        let access = context.tasks.as_ref().unwrap();
        let bootstrap = access.take_process_bootstrap().expect("admitted bootstrap");
        assert_eq!(bootstrap.domain(), "workspace");
        assert_eq!(
            bootstrap.into_reservation::<String>().unwrap(),
            access.current_task_id()
        );
        assert!(access.take_process_bootstrap().is_none());
        self.launches.fetch_add(1, Ordering::SeqCst);
        self.started.cancel();
        tokio::select! {
            () = self.release.cancelled() => Ok(ToolOutput::text("fixture terminal output".into())),
            () = context.cancellation.cancelled() => Err(ToolError::new(ThreadError::Cancelled)),
        }
    }
}

#[derive(Debug)]
struct SpawnProcess {
    ready: Mutex<Option<oneshot::Sender<(TaskAccess, String)>>>,
    finish: CancellationToken,
}

impl Tool for SpawnProcess {
    type Input = OpaquePayload;
    type Context = CallContext;
    type Output = ToolOutput;
    type Error = ToolError;

    fn definition(&self) -> &ToolDefinition {
        native_program::definition()
    }

    async fn execute(
        &self,
        _: OpaquePayload,
        context: CallContext,
    ) -> Result<ToolOutput, ToolError> {
        let access = context.tasks.unwrap();
        let receipt = access
            .spawn_nested("fixture_process".into(), OpaquePayload::text("fixture"))
            .await
            .map_err(ToolError::new)?;
        self.ready
            .lock()
            .unwrap()
            .take()
            .unwrap()
            .send((access, receipt.id))
            .unwrap();
        tokio::select! {
            () = self.finish.cancelled() => Ok(ToolOutput::text("program completed".into())),
            () = context.cancellation.cancelled() => Err(ToolError::new(ThreadError::Cancelled)),
        }
    }
}

struct Harness {
    host: AgentHost,
    access: TaskAccess,
    process_id: String,
    release_process: CancellationToken,
    finish_program: CancellationToken,
    launches: Arc<AtomicUsize>,
}

impl Harness {
    async fn start() -> Self {
        let (model, _) = support::ScriptedModel::new(&["fixture"]);
        let host = support::start_current("process-wait".into(), Some(DynModelSession::new(model)))
            .await
            .unwrap();
        let (ready, started) = oneshot::channel();
        let finish_program = CancellationToken::new();
        let release_process = CancellationToken::new();
        let launches = Arc::new(AtomicUsize::new(0));
        let process_started = CancellationToken::new();
        let process = Process {
            release: release_process.clone(),
            started: process_started.clone(),
            launches: launches.clone(),
        };
        let process = Registration::prepare(
            "fixture_process".into(),
            process.definition().clone(),
            false,
        )
        .unwrap()
        .attach(RuntimeTool::new(process))
        .with_process_spawn(ProcessAdmission::new(
            |_| Ok("workspace".into()),
            |admission, domain| {
                Ok(ProcessBootstrap::new(
                    domain.to_owned(),
                    admission.task_id.to_owned(),
                ))
            },
        ));
        host.register_tools(native_program::controls(vec![
            process,
            native_program::program(SpawnProcess {
                ready: Mutex::new(Some(ready)),
                finish: finish_program.clone(),
            }),
        ]))
        .await
        .unwrap();
        host.step(StepInput {
            turn_id: "turn".into(),
            attempt_id: "spawn".into(),
            content: vec![],
            cancellation: CancellationToken::new(),
        })
        .await
        .unwrap();
        let (access, process_id) = within(started).await.unwrap();
        within(process_started.cancelled()).await;
        Self {
            host,
            access,
            process_id,
            release_process,
            finish_program,
            launches,
        }
    }

    async fn finish_program(&self) {
        self.finish_program.cancel();
        within(
            self.host
                .wait_task("task:turn-fixture", CancellationToken::new()),
        )
        .await
        .unwrap();
    }
}

async fn within<F: std::future::Future>(future: F) -> F::Output {
    tokio::time::timeout(Duration::from_secs(10), future)
        .await
        .expect("fixture did not settle")
}

#[tokio::test]
async fn wait_deadline_and_domain_error_preserve_process_until_explicit_cancellation() {
    let fixture = Harness::start().await;
    let access = &fixture.access;
    let id = &fixture.process_id;
    let active = access.process(id, Some("workspace")).await.unwrap();
    assert_eq!(active.lifetime_owner, LifetimeOwner::Thread);
    assert_eq!(
        active.origin_program_id.as_deref(),
        Some("task:turn-fixture")
    );
    assert_eq!(
        access.list_processes(Some("workspace")).await.unwrap()[0].id,
        *id
    );
    assert!(matches!(
        access.wait_terminal(id, Some("other"), None).await,
        Err(ThreadError::ProcessDomainMismatch)
    ));
    let ProcessWait::TimedOut(record) =
        within(access.wait_terminal(id, None, Some(tokio::time::Instant::now())))
            .await
            .unwrap()
    else {
        panic!("a pending Process must report a wait timeout");
    };
    assert_eq!(record.status, TaskStatus::Running);
    assert_eq!(
        access.cancel_process(id, Some("workspace")).await.unwrap(),
        TaskCancellationReceipt::Requested
    );
    let ProcessWait::Terminal(observation) =
        within(access.wait_terminal(id, None, None)).await.unwrap()
    else {
        panic!("a cancelled Process must have a committed terminal delivery");
    };
    assert_eq!(observation.task().status, TaskStatus::Cancelled);
    assert!(matches!(
        observation.delivery().outcome,
        ToolOutcome::Cancelled
    ));
    observation.observed().await.unwrap();
    assert_eq!(
        access.cancel_process(id, None).await.unwrap(),
        TaskCancellationReceipt::AlreadyFinished
    );
    fixture.finish_program().await;
    let snapshot = fixture.host.snapshot();
    assert!(
        snapshot
            .inbox
            .iter()
            .all(|record| record.message.source_id != *id)
    );
    fixture.host.close().await.unwrap();
}

#[tokio::test]
async fn dropped_terminal_observation_is_delivered_once_when_creator_exits() {
    let fixture = Harness::start().await;
    let id = &fixture.process_id;
    fixture.release_process.cancel();
    let ProcessWait::Terminal(observation) = within(fixture.access.wait_terminal(id, None, None))
        .await
        .unwrap()
    else {
        panic!("expected the Process terminal result");
    };
    assert_eq!(
        observation.delivery().output.data(),
        Some(&serde_json::json!("fixture terminal output"))
    );
    drop(observation);
    assert!(
        fixture
            .host
            .snapshot()
            .inbox
            .iter()
            .all(|record| record.message.source_id != *id)
    );
    fixture.finish_program().await;
    assert_eq!(
        fixture
            .host
            .snapshot()
            .inbox
            .iter()
            .filter(|record| record.message.source_id == *id)
            .count(),
        1
    );
    fixture.host.close().await.unwrap();
}

#[tokio::test]
async fn cold_recovery_keeps_pending_process_notice_and_original_program_receipt() {
    let fixture = Harness::start().await;
    let id = &fixture.process_id;
    fixture.release_process.cancel();
    let delivery = within(fixture.host.wait_task(id, CancellationToken::new()))
        .await
        .unwrap();
    assert!(matches!(delivery.outcome, ToolOutcome::Succeeded));
    let current = fixture
        .host
        .capture_current(CancellationToken::new())
        .await
        .unwrap();
    let wire = serde_json::to_vec(&current).unwrap();
    assert_eq!(fixture.launches.load(Ordering::SeqCst), 1);
    fixture.host.close().await.unwrap();
    let (model, requests) = support::ScriptedModel::new(&[]);
    let restored = support::restore_current(
        serde_json::from_slice(&wire).unwrap(),
        Some(DynModelSession::new(model)),
    )
    .await
    .unwrap();
    assert!(requests.lock().unwrap().is_empty());
    restored
        .resume_current(
            "resume".into(),
            any_agent::ModelStepLimit::Unlimited,
            CancellationToken::new(),
        )
        .await
        .unwrap();
    {
        let requests = requests.lock().unwrap();
        let records = &requests.last().expect("resumed model request").records;
        assert_eq!(records.iter().filter(|record| matches!(&record.source, ContextSource::ToolResult { call_id, tool_id } if call_id == "turn-fixture" && tool_id == "run_code")).count(), 1);
        assert_eq!(records.iter().filter(|record| matches!(&record.source, ContextSource::AgentMessage { source_id, .. } if source_id == id)).count(), 1);
        assert_eq!(fixture.launches.load(Ordering::SeqCst), 1);
    }
    restored.close().await.unwrap();
}

#[tokio::test]
async fn cancelling_creator_program_leaves_accepted_process_alive() {
    let fixture = Harness::start().await;
    let program_id = "task:turn-fixture";
    assert_eq!(
        fixture.host.cancel_task(program_id.into()).await.unwrap(),
        TaskCancellationReceipt::Requested,
    );
    let program = within(fixture.host.wait_task(program_id, CancellationToken::new()))
        .await
        .unwrap();
    assert!(matches!(program.outcome, ToolOutcome::Cancelled));
    assert_eq!(
        fixture.host.snapshot().tasks[&fixture.process_id].status,
        TaskStatus::Running
    );
    fixture.release_process.cancel();
    let process = within(
        fixture
            .host
            .wait_task(&fixture.process_id, CancellationToken::new()),
    )
    .await
    .unwrap();
    assert!(matches!(process.outcome, ToolOutcome::Succeeded));
    assert_eq!(fixture.launches.load(Ordering::SeqCst), 1);
    fixture.host.close().await.unwrap();
}

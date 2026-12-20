//! Preparation settlement and session cancellation ordering.
use super::*;
use crate::session::{AgentInstance, NativeResources, NativeThreadRuntime, SessionPhase};
use any_agent::{
    context::ContextContent,
    model::{DynModelSession, ModelError, ModelRequest, ModelSession, PreparedModelCall},
    thread::{ModelStepLimit, ThreadLifecycle, TurnInput},
};
use std::sync::atomic::{AtomicBool, Ordering};
use tokio::sync::oneshot;
use tokio_util::sync::CancellationToken;

impl SessionRuntime {
    pub(crate) fn s2_has_failed_preparation(&self, id: &str) -> bool {
        self.0.state().session.activation.is_failed(id)
    }
}

/// Controls the actual observation-close obligation, not the settlement algorithm.
#[derive(Debug)]
struct CloseControl {
    id: String,
    barrier: tokio::sync::Mutex<Option<(oneshot::Sender<()>, oneshot::Receiver<()>)>>,
    fail: AtomicBool,
}
impl CloseControl {
    fn install(owner: &SessionRuntime, id: &str, fail: bool) -> Arc<Self> {
        let control = Arc::new(Self {
            id: id.into(),
            barrier: Default::default(),
            fail: AtomicBool::new(fail),
        });
        let close = control.clone();
        owner
            .observe_assembly(crate::session::observation::ObservationCallbacks {
                before_close: Arc::new(move |id, _, _| {
                    let close = close.clone();
                    Box::pin(async move {
                        if id != close.id {
                            return Ok(());
                        }
                        if let Some((entered, release)) = close.barrier.lock().await.take() {
                            let _ = entered.send(());
                            release.await.expect("test retains the observation release");
                        }
                        if close.fail.load(Ordering::SeqCst) {
                            return Err(ThreadAssemblyError::Resource {
                                operation: "close member observation",
                                source: Box::new(std::io::Error::other(
                                    "controlled observation close failure",
                                )),
                            });
                        }
                        Ok(())
                    })
                }),
                ..Default::default()
            })
            .unwrap();
        control
    }
    async fn pause(&self) -> (oneshot::Receiver<()>, oneshot::Sender<()>) {
        let (entered, paused) = oneshot::channel();
        let (release, resume) = oneshot::channel();
        *self.barrier.lock().await = Some((entered, resume));
        (paused, release)
    }
}

#[derive(Debug)]
struct RefusedFactory {
    owner: SessionRuntime,
    panic: bool,
}
impl StudioActivationFactory<crate::session::NativeResources> for RefusedFactory {
    async fn prepare_execution(
        &self,
        identity: &ThreadActivation,
    ) -> Result<(Option<crate::DelegationSettings>, Option<ThreadCurrent>), ThreadAssemblyError>
    {
        register_member(
            &self.owner,
            identity.id(),
            None,
            AgentHost::start_current(identity.id().into(), None).unwrap(),
        );
        {
            let mut state = self.owner.0.state();
            let entry = state.session.members.remove_entry(identity.id()).unwrap();
            let crate::session::AgentRuntime::Native(mut native) = entry.runtime else {
                unreachable!();
            };
            native.ready = false;
            state
                .session
                .members
                .insert_entry(AgentInstance::new(
                    identity.agent.clone(),
                    entry.binding,
                    crate::session::AgentRuntime::Native(native),
                ))
                .unwrap();
        }
        assert!(
            !self.panic,
            "factory unwind after taking ownership of an unpublished core"
        );
        Err(ThreadAssemblyError::Identity(
            "factory refused preparation".into(),
        ))
    }
    async fn prepare(&self, _: ThreadPreparation) -> Result<StudioThreadSpec, ThreadAssemblyError> {
        unreachable!("execution preflight refuses before physical tool preparation")
    }
}

async fn settlement_blocks_close(panic: bool) {
    let owner = SessionRuntime::default();
    let control = CloseControl::install(&owner, "settling-root", false);
    let (paused, release) = control.pause().await;
    let activation = {
        let owner = owner.clone();
        tokio::spawn(async move {
            owner
                .activate(
                    ThreadActivation::native_test("settling-root", None),
                    RefusedFactory {
                        owner: owner.clone(),
                        panic,
                    },
                )
                .await
        })
    };
    paused.await.unwrap();
    assert!(
        owner
            .0
            .state()
            .session
            .activation
            .preparation("settling-root")
            .unwrap()
            .settlement
            .is_some()
    );
    let (started, running) = oneshot::channel();
    let witness = AgentHost::start(
        "broadcast-witness".into(),
        DynModelSession::new(WaitingModel {
            started: Some(started),
        }),
    )
    .unwrap();
    register_member(&owner, "broadcast-witness", None, witness.clone());
    let witness_turn = start_turn(witness).await;
    let cancellation = running.await.unwrap();
    let close = owner.close_session();
    tokio::pin!(close);
    tokio::select! {
        result = &mut close => panic!("close escaped retained settlement: {result:?}"),
        () = cancellation.cancelled() => {},
    }
    assert_eq!(owner.phase(), SessionPhase::Closing);
    assert!(futures::poll!(&mut close).is_pending());
    release.send(()).unwrap();
    assert!(activation.await.unwrap().is_err());
    let report = close.await;
    assert!(report.is_empty(), "{report:?}");
    assert!(witness_turn.await.unwrap().is_err());
    assert_eq!(owner.phase(), SessionPhase::Closed);
    assert!(
        owner
            .0
            .state()
            .session
            .activation
            .preparations()
            .next()
            .is_none()
    );
    assert!(
        owner
            .0
            .state()
            .session
            .activation
            .failures()
            .next()
            .is_none()
    );
}

#[tokio::test]
async fn s2_close_waits_for_original_failed_activation_settlement() {
    tokio::time::timeout(
        std::time::Duration::from_secs(5),
        settlement_blocks_close(false),
    )
    .await
    .unwrap();
}
#[tokio::test]
async fn s2_close_waits_for_original_panicked_factory_settlement() {
    tokio::time::timeout(
        std::time::Duration::from_secs(5),
        settlement_blocks_close(true),
    )
    .await
    .unwrap();
}
#[tokio::test]
async fn s2_failed_settlement_survives_empty_native_resources_and_retries() {
    let owner = SessionRuntime::default();
    let id = "failed-settlement";
    let control = CloseControl::install(&owner, id, true);
    assert!(
        owner
            .activate(
                ThreadActivation::native_test(id, None),
                RefusedFactory {
                    owner: owner.clone(),
                    panic: false
                }
            )
            .await
            .is_err()
    );
    let core = owner
        .observed_thread(id)
        .expect("failed close retains the original core");
    {
        let state = owner.0.state();
        let failed = state.session.activation.failed(id).unwrap();
        assert!(failed.settlement.is_some());
        assert!(
            !failed.resources.has_obligations(),
            "settlement must not depend on Native resource occupancy"
        );
    }
    let failed = owner.close_session().await;
    assert!(!failed.is_empty());
    assert_eq!(owner.phase(), SessionPhase::Closing);
    assert!(owner.s2_has_failed_preparation(id));
    assert_ne!(core.snapshot().lifecycle, ThreadLifecycle::Closed);
    control.fail.store(false, Ordering::SeqCst);
    assert!(owner.close_session().await.is_empty());
    assert_eq!(core.snapshot().lifecycle, ThreadLifecycle::Closed);
    assert!(
        owner
            .0
            .state()
            .session
            .activation
            .failures()
            .next()
            .is_none()
    );
    assert_eq!(owner.phase(), SessionPhase::Closed);
}

struct WaitingModel {
    started: Option<oneshot::Sender<CancellationToken>>,
}

#[tokio::test]
async fn s2_stale_failed_retry_cannot_close_replacement_owner() {
    tokio::time::timeout(std::time::Duration::from_secs(5), async {
        let owner = SessionRuntime::default();
        let id = "retry-incarnation";
        let control = CloseControl::install(&owner, id, true);
        let mut activation = ThreadActivation::native_test(id, None);
        activation.agent.agent_id = crate::AgentId::new(format!("agent-{id}")).unwrap();
        assert!(
            owner
                .activate(
                    activation,
                    RefusedFactory {
                        owner: owner.clone(),
                        panic: false
                    }
                )
                .await
                .is_err()
        );
        let old = owner
            .0
            .state()
            .session
            .activation
            .failed(id)
            .unwrap()
            .clone();
        let old_core = owner.observed_thread(id).unwrap();
        control.fail.store(false, Ordering::SeqCst);
        let (paused, release) = control.pause().await;
        let first = {
            let owner = owner.clone();
            tokio::spawn(async move {
                owner
                    .close_failed_preparation(id, AcpCloseWait::Bounded)
                    .await
            })
        };
        paused.await.unwrap();
        assert!(
            owner.reserve(id, None).is_err(),
            "qualified cleanup must block reuse"
        );
        assert!(Arc::ptr_eq(
            &old,
            owner.0.state().session.activation.failed(id).unwrap()
        ));
        release.send(()).unwrap();
        first.await.unwrap().unwrap();
        assert!(!owner.s2_has_failed_preparation(id));
        assert_eq!(old_core.snapshot().lifecycle, ThreadLifecycle::Closed);
        let (started, running) = oneshot::channel();
        let thread = AgentHost::start(
            id.into(),
            DynModelSession::new(WaitingModel {
                started: Some(started),
            }),
        )
        .unwrap();
        register_member(&owner, id, None, thread.clone());
        let turn = start_turn(thread.clone()).await;
        let cancellation = running.await.unwrap();
        // The retained phase can resume after lookup even when a later cleanup has retired it.
        owner
            .settle_retained_failed_preparation(id, old, AcpCloseWait::Bounded)
            .await
            .unwrap();
        assert!(
            owner
                .0
                .state()
                .session
                .members
                .get(id)
                .expect("member")
                .native()
                .unwrap()
                .thread
                .same_instance(&thread)
        );
        assert_eq!(thread.snapshot().lifecycle, ThreadLifecycle::Open);
        assert!(!cancellation.is_cancelled());
        assert!(owner.close_session().await.is_empty());
        assert!(turn.await.unwrap().is_err());
    })
    .await
    .unwrap();
}

impl ModelSession for WaitingModel {
    async fn prepare(&mut self, request: ModelRequest) -> Result<PreparedModelCall, ModelError> {
        if let Some(started) = self.started.take() {
            let _ = started.send(request.cancellation.clone());
        }
        Ok(PreparedModelCall::new(async move {
            request.cancellation.cancelled().await;
            Err(ModelError {
                context_recovery: None,
                details: None,
                kind: any_agent::model::ModelFailureKind::Cancelled,
                usage: Default::default(),
                source: None,
            })
        }))
    }
    async fn close(&mut self) -> Result<(), ModelError> {
        Ok(())
    }
}

pub(crate) fn register_member(
    owner: &SessionRuntime,
    id: &str,
    parent: Option<&str>,
    thread: AgentHost,
) {
    owner
        .0
        .state()
        .session
        .members
        .insert_entry(AgentInstance::new(
            crate::AgentThreadIdentity {
                session_id: owner.id().clone(),
                agent_id: crate::AgentId::new(format!("agent-{id}")).unwrap(),
                parent_agent_id: parent
                    .map(|id| crate::AgentId::new(format!("agent-{id}")).unwrap()),
                thread_id: crate::ThreadId::new(id).unwrap(),
            },
            crate::AgentBinding::Native(crate::NativeAgentConfig {
                route: None,
                system_instructions: None,
            }),
            crate::session::AgentRuntime::Native(Box::new(NativeThreadRuntime {
                attachment: pl_studio_session::members::NativeMemberAttachment {
                    resources: Arc::new(NativeResources::default()),
                    workspace_usage: None,
                    close_storage: None,
                },
                purpose: EntryPurpose::Execution,
                published_resources_closed: false,
                workspace_disposition: None,
                cleanup: Default::default(),
                execution: any_agent::thread::input::InputDriverOptions {
                    max_model_steps: ModelStepLimit::Unlimited,
                },
                incarnation: Arc::new(()),
                parent_id: parent.map(str::to_owned),
                ready: true,
                thread,
            })),
        ))
        .unwrap();
}

async fn start_turn(
    thread: AgentHost,
) -> tokio::task::JoinHandle<Result<any_agent::thread::TurnCompletion, ThreadError>> {
    thread
        .register_tools(vec![
            pl_tool::lua::LuaTool::new().registration().unwrap(),
            crate::agent_host::tools::discovery().unwrap(),
            pl_tool::task_control::register().unwrap(),
            pl_tool::return_control_now::register().unwrap(),
            pl_tool::wait::register().unwrap(),
        ])
        .await
        .unwrap();
    tokio::spawn(async move {
        thread
            .run_turn(TurnInput {
                turn_id: "running-turn".into(),
                attempt_prefix: "waiting-model".into(),
                content: vec![ContextContent::Text {
                    text: "run until cancelled".into(),
                }],
                max_model_steps: ModelStepLimit::Unlimited,
                cancellation: CancellationToken::new(),
            })
            .await
    })
}

#[tokio::test]
async fn native_close_releases_operation_gate_and_joins_retained_producer() {
    tokio::time::timeout(std::time::Duration::from_secs(5), async {
        let owner = SessionRuntime::default();
        let id = "gate-repair";
        let thread = AgentHost::start_current(id.into(), None).unwrap();
        register_member(&owner, id, None, thread.clone());
        let operation = owner.agent_operation(id).await;
        let (entered, acquired) = oneshot::channel();
        let (release, resume) = oneshot::channel();
        let producer_owner = owner.clone();
        owner
            .review_dispatcher()
            .start(id.into(), "storage-repair".into(), || Ok(()), async move {
                // A retained terminal producer may need this exact gate for storage repair.
                let operation = producer_owner.agent_operation(id).await;
                drop(operation);
                entered.send(()).unwrap();
                resume.await.expect("test retains the producer release");
                Err(anyhow::anyhow!("controlled first-stage producer failure"))
            })
            .await
            .unwrap();
        let close = owner.close_thread_for_purpose(
            id,
            operation,
            ClosePurpose::Preserve,
            AcpCloseWait::Bounded,
        );
        tokio::pin!(close);
        tokio::select! {
            result = &mut close => panic!("close escaped retained producer: {result:?}"),
            () = async { acquired.await.unwrap() } => {},
        }
        assert_eq!(thread.snapshot().lifecycle, ThreadLifecycle::Open);
        assert!(owner.observed_thread(id).unwrap().same_instance(&thread));
        assert!(futures::poll!(&mut close).is_pending());
        release.send(()).unwrap();
        let error = close
            .await
            .expect_err("the original producer failure must block close");
        match error {
            ThreadAssemblyError::Resource { operation, source } => {
                assert_eq!(operation, "join review producers before core shutdown");
                assert!(
                    source
                        .to_string()
                        .contains("controlled first-stage producer failure"),
                    "{source}"
                );
            }
            other => panic!("unexpected close error: {other:?}"),
        }
        // A later Join can report the same failure, but it cannot undo core shutdown.
        // These post-error assertions therefore distinguish an omitted first-stage Join.
        assert_eq!(thread.snapshot().lifecycle, ThreadLifecycle::Open);
        assert!(owner.observed_thread(id).unwrap().same_instance(&thread));

        // Acknowledge the fixture's injected failure, then really join its retained task
        // before retrying the original owner's close and joining the session driver.
        let dispatcher = owner.review_dispatcher();
        dispatcher.resume_terminal(id, "storage-repair");
        dispatcher.join_root(id).await.unwrap();
        owner.close(id).await.unwrap();
        assert_eq!(thread.snapshot().lifecycle, ThreadLifecycle::Closed);
        assert!(owner.observed_thread(id).is_none());
        assert!(owner.close_session().await.is_empty());
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn s2_close_cancels_parent_before_child_shutdown_and_preserves_other_session() {
    tokio::time::timeout(std::time::Duration::from_secs(5), async {
        let owner = SessionRuntime::open(crate::SessionId::new("session-a").unwrap());
        let other = SessionRuntime::open(crate::SessionId::new("session-b").unwrap());
        let (started, model_started) = oneshot::channel();
        let parent = AgentHost::start(
            "parent-thread".into(),
            DynModelSession::new(WaitingModel {
                started: Some(started),
            }),
        )
        .unwrap();
        register_member(&owner, "parent-thread", None, parent.clone());
        let parent_run = start_turn(parent.clone()).await;
        let parent_cancel = model_started.await.unwrap();
        let (started, model_started) = oneshot::channel();
        let unrelated = AgentHost::start(
            "unrelated-thread".into(),
            DynModelSession::new(WaitingModel {
                started: Some(started),
            }),
        )
        .unwrap();
        register_member(&other, "unrelated-thread", None, unrelated.clone());
        let unrelated_run = start_turn(unrelated).await;
        let unrelated_cancel = model_started.await.unwrap();
        let child = AgentHost::start_current("child-thread".into(), None).unwrap();
        register_member(&owner, "child-thread", Some("parent-thread"), child);
        let report = owner.close_session().await;
        assert!(
            parent_cancel.is_cancelled(),
            "closing Session A must cancel its parent execution"
        );
        assert!(
            !unrelated_cancel.is_cancelled(),
            "Session A cannot cancel Session B"
        );
        assert!(report.is_empty(), "{report:?}");
        assert!(parent_run.await.unwrap().is_err());
        assert!(!unrelated_cancel.is_cancelled());
        assert!(other.close_session().await.is_empty());
        assert!(unrelated_run.await.unwrap().is_err());
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn admission_races_shutdown_without_reopening_an_old_generation() {
    use crate::session::SessionTable;
    use any_agent::thread::input::{InputPurpose, ThreadInput};
    use pl_studio_session::session_state::PreparedResources;
    use pl_tool::collaboration::control::AgentCallContext;
    use std::sync::Barrier;

    let table = SessionTable::new();
    table
        .push_assignment(SessionAssignment::child_factory(children::TestChildFactory))
        .unwrap();
    let session = crate::SessionId::new("shutdown-race").unwrap();
    let owner = table.materialize(&session).unwrap();
    let thread = AgentHost::start_current("resident".into(), None).unwrap();
    register_member(&owner, "resident", None, thread.clone());
    let caller = AgentCallContext {
        caller: crate::AgentId::new("agent-resident").unwrap(),
        call_id: "racing-spawn".into(),
        cancellation: CancellationToken::new(),
    };

    // A reservation established before the cut is still owned afterwards. A
    // concurrent reservation either reaches the same owned state or is rejected.
    let cancellation = CancellationToken::new();
    let reserve = |owner: &SessionRuntime, id: &str, cancellation: CancellationToken| {
        owner.0.reserve_member(id, None, |_| {
            (
                PreparedResources::Native(Arc::new(NativeResources::default())),
                cancellation,
            )
        })
    };
    let prior = reserve(&owner, "before", cancellation.clone()).unwrap();
    let barrier = Barrier::new(3);
    let ((raced, admitted), child) = std::thread::scope(|scope| {
        let prepare = scope.spawn(|| {
            barrier.wait();
            let attempt = reserve(&owner, "raced", CancellationToken::new());
            let registered = owner.0.state().session.activation.is_creating("raced");
            (attempt, registered)
        });
        let spawn = scope.spawn(|| {
            barrier.wait();
            owner.reserve_child(&caller)
        });
        barrier.wait();
        table.seal_admission();
        (prepare.join().unwrap(), spawn.join().unwrap())
    });
    assert_eq!(raced.is_ok(), admitted);
    if let Err(error) = &raced {
        assert!(matches!(error, ThreadAssemblyError::Closed), "{error:?}");
    }
    if let Ok((_, reservation)) = &child {
        let state = owner.0.state();
        assert!(state.session.activation.is_preparing_child(&reservation.id));
        assert!(state.session.is_unpublished_child(&reservation.id));
        assert!(
            state
                .session
                .require_workspace_binding(&reservation.id, &reservation.cancellation)
                .is_ok(),
            "already admitted preparation still owns its workspace handoff"
        );
    } else {
        assert!(matches!(child, Err(ThreadAssemblyError::Closed)));
        assert!(
            owner
                .0
                .state()
                .session
                .unpublished_children()
                .next()
                .is_none()
        );
    }
    assert!(matches!(
        owner.reserve_child(&caller),
        Err(ThreadAssemblyError::Closed)
    ));
    assert!(owner.0.state().session.activation.is_creating("before"));
    assert!(
        !cancellation.is_cancelled(),
        "seal does not cancel existing preparation"
    );
    assert!(matches!(
        table.materialize(&session),
        Err(ThreadAssemblyError::Closed)
    ));
    assert!(matches!(
        reserve(&owner, "after", CancellationToken::new()),
        Err(ThreadAssemblyError::Closed)
    ));
    let late = thread
        .submit_input(
            ThreadInput {
                purpose: InputPurpose::Message,
                id: "post-seal".into(),
                payload: any_agent::context::OpaquePayload::text("post-seal"),
                context: vec![ContextContent::Text {
                    text: "must not be accepted".into(),
                }],
            },
            None,
        )
        .await;
    assert!(matches!(late, Err(ThreadError::Closed)), "{late:?}");
    assert!(
        thread
            .snapshot()
            .inputs
            .iter()
            .all(|input| input.input.id != "post-seal")
    );
    drop((prior, raced, child));

    let report = owner.close_session().await;
    assert!(report.succeeded(), "{report:?}");
    assert!(
        report
            .members
            .iter()
            .any(|member| member.thread_id == "resident"
                && member.close.resource.epoch == Some(thread.runtime_epoch())
                && member.execution_stopped)
    );
    assert!(matches!(
        table.materialize(&session),
        Err(ThreadAssemblyError::Closed)
    ));
}

#[tokio::test]
async fn failed_member_blocks_its_parent_but_not_its_sibling() {
    use pl_studio_protocol::prelude::CloseStatus;

    let owner = SessionRuntime::default();
    let control = CloseControl::install(&owner, "failed-child", true);
    let root = AgentHost::start_current("root".into(), None).unwrap();
    let failed = AgentHost::start_current("failed-child".into(), None).unwrap();
    let healthy = AgentHost::start_current("healthy-child".into(), None).unwrap();
    register_member(&owner, "root", None, root.clone());
    register_member(&owner, "failed-child", Some("root"), failed.clone());
    register_member(&owner, "healthy-child", Some("root"), healthy.clone());

    let report = owner.close_session().await;
    let member = |id: &str| {
        report
            .members
            .iter()
            .find(|member| member.thread_id == id)
            .unwrap()
    };
    let blocked = member("root");
    let failure = member("failed-child");
    let closed = member("healthy-child");
    assert_eq!(blocked.close.status, CloseStatus::Blocked);
    assert_eq!(
        blocked.close.blocked_by.as_slice(),
        std::slice::from_ref(&failure.close.resource)
    );
    assert!(
        blocked.errors.is_empty(),
        "dependency blockage is not another cause"
    );
    assert_eq!(failure.close.status, CloseStatus::Failed);
    assert_eq!(failure.close.resource.epoch, Some(failed.runtime_epoch()));
    assert!(failure.errors.iter().any(|error| matches!(
        error,
        ThreadAssemblyError::Resource {
            operation: "close member observation",
            ..
        }
    )));
    assert!(closed.close.is_released());
    assert_eq!(healthy.snapshot().lifecycle, ThreadLifecycle::Closed);
    assert!(owner.observed_thread("healthy-child").is_none());
    assert!(
        owner
            .observed_thread("failed-child")
            .unwrap()
            .same_instance(&failed)
    );
    assert!(owner.observed_thread("root").unwrap().same_instance(&root));

    control.fail.store(false, Ordering::SeqCst);
    let retried = owner.close_session().await;
    assert!(retried.succeeded(), "{retried:?}");
    let still_closed = retried
        .members
        .iter()
        .find(|member| member.thread_id == "healthy-child")
        .unwrap();
    assert!(
        Arc::ptr_eq(still_closed, closed),
        "retry must reuse the original retired receipt"
    );
}

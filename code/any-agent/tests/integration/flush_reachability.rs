//! Fixed durability waits must not own the serial execution owner.
use std::sync::{
    Arc, Mutex,
    atomic::{AtomicBool, AtomicU64, Ordering},
};
use std::time::Duration;

use any_agent::{
    context::{ContextContent, OpaquePayload},
    model::{
        DynModelSession, ModelError, ModelMemberSender, ModelRequest, ModelSession,
        ModelStepOutput, PreparedModelCall,
    },
    thread::{
        AgentHost, AttemptOutcome, HistoryExport, ModelStepLimit, ThreadError, TurnInput,
        cold::{ColdStoreError, StorageFaultKind},
        history_sink::{StorageFaultReport, StorageSignal, ThreadPersistenceLink},
        inbox::ThreadMessage,
    },
};
use tokio::sync::{oneshot, watch};
use tokio_util::sync::CancellationToken;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum PressureHandoff {
    Durable,
    Fault,
}

const HANDOFF_FAULT_GENERATION: u64 = 73;

#[derive(Debug)]
struct Store {
    writes: Mutex<Vec<Arc<HistoryExport>>>,
    durable: AtomicU64,
    automatic: AtomicBool,
    unavailable: AtomicBool,
    recovered_generation: AtomicU64,
    signal: watch::Sender<StorageSignal>,
    handoff: Option<PressureHandoff>,
    handoff_delivered: CancellationToken,
}

impl Store {
    fn attach() -> (Arc<Self>, ThreadPersistenceLink) {
        Self::attach_with_handoff(None)
    }

    fn attach_with_handoff(handoff: Option<PressureHandoff>) -> (Arc<Self>, ThreadPersistenceLink) {
        let (link, mut commits, signal) = ThreadPersistenceLink::channel();
        let store = Arc::new(Self {
            writes: Mutex::new(Vec::new()),
            durable: AtomicU64::new(0),
            automatic: AtomicBool::new(false),
            unavailable: AtomicBool::new(false),
            recovered_generation: AtomicU64::new(0),
            signal,
            handoff,
            handoff_delivered: CancellationToken::new(),
        });
        let worker = Arc::clone(&store);
        tokio::spawn(async move {
            while let Some(write) = commits.recv().await {
                let sequence = write.effect.sequence;
                let running_handoff =
                    worker.handoff.is_some()
                        && write.effect.attempt.as_ref().is_some_and(|attempt| {
                            matches!(attempt.outcome, AttemptOutcome::Running)
                        });
                worker.writes.lock().unwrap().push(write);
                if running_handoff {
                    match worker.handoff {
                        Some(PressureHandoff::Durable) => worker.save(sequence),
                        Some(PressureHandoff::Fault) => {
                            worker.set_fault(true, HANDOFF_FAULT_GENERATION);
                        }
                        None => unreachable!(),
                    }
                    worker.handoff_delivered.cancel();
                }
                if worker.automatic.load(Ordering::SeqCst) {
                    worker.save(sequence);
                }
            }
        });
        (store, link)
    }

    fn publish_signal(&self) {
        let fault = self
            .unavailable
            .load(Ordering::SeqCst)
            .then(|| StorageFaultReport {
                kind: StorageFaultKind::WriteFailed,
                generation: if self.handoff == Some(PressureHandoff::Fault) {
                    HANDOFF_FAULT_GENERATION
                } else {
                    1
                },
                error: Arc::new(storage_error()),
            });
        let recovered = self.recovered_generation.load(Ordering::SeqCst);
        let durable = self.durable.load(Ordering::SeqCst);
        self.signal.send_modify(|s| {
            s.durable_sequence = durable;
            s.fault = fault;
            s.recovered_generation = (recovered > 0).then_some(recovered);
            s.idle_reclaimable = true;
        });
    }

    fn set_fault(&self, faulted: bool, generation: u64) {
        self.unavailable.store(faulted, Ordering::SeqCst);
        let fault = faulted.then(|| StorageFaultReport {
            kind: StorageFaultKind::WriteFailed,
            generation,
            error: Arc::new(storage_error()),
        });
        let recovered = self.recovered_generation.load(Ordering::SeqCst);
        let durable = self.durable.load(Ordering::SeqCst);
        self.signal.send_modify(|s| {
            s.durable_sequence = durable;
            s.fault = fault;
            s.recovered_generation = (recovered > 0).then_some(recovered);
        });
    }

    fn save(&self, through: u64) {
        self.durable.fetch_max(through, Ordering::SeqCst);
        self.publish_signal();
    }

    fn finish_saves(&self) {
        self.automatic.store(true, Ordering::SeqCst);
        if let Some(last) = self.writes.lock().unwrap().last() {
            self.save(last.effect.sequence);
        } else {
            self.publish_signal();
        }
    }
}

fn storage_error() -> ColdStoreError {
    ColdStoreError {
        source: Box::new(std::io::Error::other("controlled writer unavailable")),
    }
}

struct WaitingModel(Option<oneshot::Sender<ModelMemberSender>>);

impl ModelSession for WaitingModel {
    async fn prepare(&mut self, request: ModelRequest) -> Result<PreparedModelCall, ModelError> {
        let ready = self.0.take().unwrap();
        Ok(PreparedModelCall::new(async move {
            ready.send(request.members.clone().unwrap()).unwrap();
            request.cancellation.cancelled().await;
            Ok(ModelStepOutput {
                turn_action: Default::default(),
                attempt_id: request.attempt_id,
                base_context_revision: request.context.revision,
                content: Vec::new(),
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

fn turn() -> TurnInput {
    TurnInput {
        turn_id: "flush-turn".into(),
        attempt_prefix: "flush-attempt".into(),
        content: vec![ContextContent::Text {
            text: Arc::from("question"),
        }],
        max_model_steps: ModelStepLimit::Limited(1.try_into().unwrap()),
        cancellation: Default::default(),
    }
}

async fn within<T>(future: impl std::future::Future<Output = T>) -> T {
    tokio::time::timeout(Duration::from_secs(5), future)
        .await
        .expect("controlled stage must remain reachable")
}

fn message(id: &str) -> ThreadMessage {
    ThreadMessage {
        id: id.into(),
        source_id: "test".into(),
        kind: Default::default(),
        payload: OpaquePayload::text(id),
        context: Vec::new(),
    }
}

async fn idle_thread(link: ThreadPersistenceLink) -> AgentHost {
    let thread = crate::support::start_current("idle-flush".into(), None)
        .await
        .unwrap();
    thread.attach_history(link).await.unwrap();
    within(thread.send_message(message("first"))).await.unwrap();
    thread
}

async fn receipt_releases_window(while_running: bool) {
    let (store, link) = Store::attach();
    let (thread, runner) = if while_running {
        let (ready, receiver) = oneshot::channel();
        let thread = crate::support::start(
            "network-wait".into(),
            DynModelSession::new(WaitingModel(Some(ready))),
        )
        .await
        .unwrap();
        thread.attach_history(link).await.unwrap();
        let runner = {
            let thread = thread.clone();
            tokio::spawn(async move { thread.run_turn(turn()).await })
        };
        within(receiver).await.unwrap();
        (thread, Some(runner))
    } else {
        (idle_thread(link).await, None)
    };
    let target = thread.snapshot().persistence.admitted_sequence;
    assert!(target > 0);
    assert!(thread.effect_window_start().is_some());
    let mut snapshots = thread.subscribe();
    store.save(target);
    within(async {
        loop {
            let snapshot = snapshots.next().await.unwrap();
            if snapshot.persistence.durable_sequence >= target {
                break;
            }
        }
    })
    .await;
    assert_eq!(thread.effect_window_start(), Some(target + 1));
    assert!(
        within(thread.effect_page(target, 8.try_into().unwrap()))
            .await
            .unwrap()
            .is_empty()
    );
    if let Some(runner) = runner {
        within(thread.interrupt_turn(None)).await.unwrap();
        assert!(matches!(
            within(runner).await.unwrap(),
            Err(ThreadError::Cancelled)
        ));
    }
    store.finish_saves();
    within(thread.close()).await.unwrap();
}

#[tokio::test]
async fn pressure_receipt_advances_durability_during_network_wait() {
    receipt_releases_window(true).await;
}

#[tokio::test]
async fn pressure_receipt_advances_durability_while_idle() {
    receipt_releases_window(false).await;
}

async fn report_at_running_handoff(handoff: PressureHandoff) {
    let (store, link) = Store::attach_with_handoff(Some(handoff));
    let (ready, receiver) = oneshot::channel();
    let thread = crate::support::start(
        "pressure-handoff".into(),
        DynModelSession::new(WaitingModel(Some(ready))),
    )
    .await
    .unwrap();
    within(thread.attach_history(link)).await.unwrap();
    let input = turn();
    let cancellation = input.cancellation.clone();
    let runner = {
        let thread = thread.clone();
        tokio::spawn(async move { thread.run_turn(input).await })
    };
    within(receiver).await.unwrap();
    within(store.handoff_delivered.cancelled()).await;
    let mut snapshots = thread.subscribe();
    let target = store.writes.lock().unwrap().last().unwrap().effect.sequence;
    let snapshot = within(async {
        loop {
            let snapshot = thread.snapshot();
            let ready = match handoff {
                PressureHandoff::Durable => snapshot.persistence.durable_sequence >= target,
                PressureHandoff::Fault => snapshot.persistence.fault.is_some(),
            };
            if ready {
                break snapshot;
            }
            snapshots.next().await.unwrap();
        }
    })
    .await;
    let delivered = store.handoff_delivered.is_cancelled();
    let backend_durable = store.durable.load(Ordering::SeqCst);
    let window_start = thread.effect_window_start();
    println!(
        "handoff={handoff:?}; backend durable={backend_durable}; owner durable={}; fault={:?}; generation={}; resume_required={}",
        snapshot.persistence.durable_sequence,
        snapshot.persistence.fault,
        snapshot.persistence.fault_generation,
        snapshot.persistence.resume_required,
    );

    // A genuinely recovered report must not silently release an already observed fault generation.
    let recovery_still_requires_resume = if handoff == PressureHandoff::Fault {
        let mut snapshots = thread.subscribe();
        store.unavailable.store(false, Ordering::SeqCst);
        store.save(target);
        within(async {
            loop {
                let recovered = snapshots.next().await.unwrap();
                if recovered.persistence.durable_sequence >= target
                    && recovered.persistence.error.is_none()
                {
                    break recovered.persistence.resume_required
                        && recovered.persistence.fault_generation == HANDOFF_FAULT_GENERATION
                        && !recovered.persistence.resume_ready;
                }
            }
        })
        .await
    } else {
        true
    };
    // Always join original work before asserting the observation, including the red implementation.
    cancellation.cancel();
    let settled = within(runner).await.unwrap();
    store.finish_saves();
    within(thread.close()).await.unwrap();

    assert!(delivered, "the controlled writer handoff must be exercised");
    assert!(target > 0);
    assert!(matches!(settled, Err(ThreadError::Cancelled)));
    match handoff {
        PressureHandoff::Durable => {
            assert_eq!(backend_durable, target);
            assert_eq!(
                snapshot.persistence.durable_sequence, target,
                "a durable report at admission must fold without a redundant notification"
            );
            assert_eq!(window_start, Some(target + 1));
        }
        PressureHandoff::Fault => {
            assert_eq!(
                snapshot.persistence.fault,
                Some(StorageFaultKind::WriteFailed),
                "a fault report at admission must fold before entering the network wait"
            );
            assert!(snapshot.persistence.error.is_some());
            assert_eq!(
                snapshot.persistence.fault_generation,
                HANDOFF_FAULT_GENERATION
            );
            assert!(snapshot.persistence.resume_required);
            assert!(!snapshot.persistence.resume_ready);
            assert!(recovery_still_requires_resume);
        }
    }
}

#[tokio::test]
async fn durable_report_at_running_handoff_folds_before_network_wait() {
    report_at_running_handoff(PressureHandoff::Durable).await;
}

#[tokio::test]
async fn fault_report_at_running_handoff_latches_before_network_wait() {
    report_at_running_handoff(PressureHandoff::Fault).await;
}

#[tokio::test]
async fn close_joins_invocation_but_reports_unsaved_tail_and_can_retry_preservation() {
    let (store, link) = Store::attach();
    let (ready, receiver) = oneshot::channel();
    let thread = crate::support::start(
        "close-unsaved-tail".into(),
        DynModelSession::new(WaitingModel(Some(ready))),
    )
    .await
    .unwrap();
    thread.attach_history(link).await.unwrap();
    let runner = {
        let thread = thread.clone();
        tokio::spawn(async move { thread.run_turn(turn()).await })
    };
    let sender = within(receiver).await.unwrap();
    within(sender.submit(
        0,
        "finished".into(),
        OpaquePayload::text("saved later"),
        None,
    ))
    .await
    .unwrap();
    store.set_fault(true, 1);
    let closing = {
        let thread = thread.clone();
        tokio::spawn(async move { thread.close().await })
    };
    assert!(matches!(
        within(runner).await.unwrap(),
        Err(ThreadError::Cancelled)
    ));
    assert!(matches!(
        within(closing).await.unwrap(),
        Err(ThreadError::Storage(_))
    ));
    assert_ne!(
        thread.snapshot().lifecycle,
        any_agent::thread::ThreadLifecycle::Closed
    );
    within(async {
        while !store
            .writes
            .lock()
            .unwrap()
            .iter()
            .any(|write| !write.effect.model_members.is_empty())
        {
            tokio::task::yield_now().await;
        }
    })
    .await;
    store.set_fault(false, 1);
    store.finish_saves();
    within(thread.close()).await.unwrap();
}

#[tokio::test]
async fn slow_persistence_consumer_never_blocks_or_pauses_agent_loop() {
    let (store, link) = Store::attach();
    let (ready, receiver) = oneshot::channel();
    let thread = crate::support::start(
        "slow-consumer-unblocked".into(),
        DynModelSession::new(WaitingModel(Some(ready))),
    )
    .await
    .unwrap();
    within(thread.attach_history(link)).await.unwrap();
    // Persistence consumer never advances durable_sequence (simulating slow disk IO).
    // Agent loop must admit work immediately without pausing or waiting on persistence.
    let runner = {
        let thread = thread.clone();
        tokio::spawn(async move { thread.run_turn(turn()).await })
    };
    let _sender = within(receiver).await.unwrap();
    let snapshot = thread.snapshot();
    assert_eq!(
        snapshot.persistence.execution_phase,
        any_agent::thread::cold::StorageExecutionPhase::Running
    );
    assert!(!snapshot.persistence.resume_required);
    assert_eq!(snapshot.persistence.durable_sequence, 0);
    within(thread.interrupt_turn(None)).await.unwrap();
    assert!(matches!(
        within(runner).await.unwrap(),
        Err(ThreadError::Cancelled)
    ));
    store.finish_saves();
    within(thread.close()).await.unwrap();
}

#[tokio::test]
async fn hard_fault_signal_holds_model_admission_until_verified_recovery_and_resume() {
    let (store, link) = Store::attach();
    store.set_fault(true, 1);
    let (ready, mut receiver) = oneshot::channel();
    let thread = crate::support::start(
        "fault-signal-admission".into(),
        DynModelSession::new(WaitingModel(Some(ready))),
    )
    .await
    .unwrap();
    within(thread.attach_history(link)).await.unwrap();
    let mut snapshots = thread.subscribe();
    let runner = {
        let thread = thread.clone();
        tokio::spawn(async move { thread.run_turn(turn()).await })
    };
    let snapshot = within(async {
        loop {
            let snapshot = snapshots.next().await.unwrap();
            if snapshot.persistence.execution_phase
                == any_agent::thread::cold::StorageExecutionPhase::PausedForStorage
            {
                break snapshot;
            }
        }
    })
    .await;
    assert!(snapshot.persistence.error.is_some());
    assert!(snapshot.persistence.resume_required);
    assert!(matches!(
        receiver.try_recv(),
        Err(oneshot::error::TryRecvError::Empty)
    ));
    store.recovered_generation.store(1, Ordering::SeqCst);
    store.set_fault(false, 1);
    store.finish_saves();
    within(async {
        while !thread.snapshot().persistence.resume_ready {
            snapshots.next().await.unwrap();
        }
    })
    .await;
    within(thread.resume_storage(1)).await.unwrap();
    within(receiver).await.unwrap();
    assert!(!thread.snapshot().persistence.resume_required);
    within(thread.interrupt_turn(None)).await.unwrap();
    assert!(matches!(
        within(runner).await.unwrap(),
        Err(ThreadError::Cancelled)
    ));
    within(thread.close()).await.unwrap();
}

struct WaitThenReply(Arc<AtomicU64>);

impl ModelSession for WaitThenReply {
    async fn prepare(&mut self, request: ModelRequest) -> Result<PreparedModelCall, ModelError> {
        let requests = self.0.clone();
        Ok(PreparedModelCall::new(async move {
            let first = requests.fetch_add(1, Ordering::SeqCst) == 0;
            let calls = first.then(|| any_agent::model::ModelToolCall {
                call_id: "wait".into(),
                tool_id: "wait".into(),
                arguments: OpaquePayload::new("application/json", 1, r#"{"delayMs":60000}"#)
                    .unwrap(),
                presentation_contract: None,
                rejection: None,
            });
            Ok(crate::support::response(
                &request,
                calls.into_iter().collect(),
            ))
        }))
    }

    async fn close(&mut self) -> Result<(), ModelError> {
        Ok(())
    }
}

#[tokio::test]
async fn join_keeps_storage_wait_visible_until_recovery_or_stop() {
    use any_agent::thread::{CoreEvent, CoreLiveEvent, ExecutionPhase, input::InputDriverOptions};

    for stop in [false, true] {
        let (store, link) = Store::attach();
        store.automatic.store(true, Ordering::SeqCst);
        let requests = Arc::new(AtomicU64::new(0));
        let thread = crate::support::start(
            "join-storage-wait".into(),
            DynModelSession::new(WaitThenReply(requests.clone())),
        )
        .await
        .unwrap();
        within(thread.attach_history(link)).await.unwrap();
        thread
            .register_tools(crate::native_program::controls(Vec::new()))
            .await
            .unwrap();
        let mut events = thread.subscribe_events().receiver;
        let run = {
            let thread = thread.clone();
            tokio::spawn(async move {
                thread
                    .run_turn(TurnInput {
                        max_model_steps: ModelStepLimit::Unlimited,
                        ..turn()
                    })
                    .await
            })
        };
        let next_phase = |event: &CoreEvent| match event {
            CoreEvent::Live(CoreLiveEvent::RunActivity { execution }) => {
                execution.as_ref().map(|execution| execution.phase)
            }
            _ => None,
        };
        within(async {
            loop {
                let batch = events.recv().await.unwrap();
                if batch
                    .events
                    .iter()
                    .filter_map(&next_phase)
                    .any(|phase| phase == ExecutionPhase::Waiting)
                {
                    break;
                }
            }
        })
        .await;
        store.set_fault(true, 1);
        let sequence = within(thread.send_message_and_resume(
            message("pending-join-event"),
            InputDriverOptions {
                max_model_steps: ModelStepLimit::Unlimited,
            },
        ))
        .await
        .unwrap();
        within(async {
            while thread.snapshot().execution.as_ref().map(|e| e.phase)
                != Some(ExecutionPhase::AwaitingStorage)
            {
                let _ = thread.set_capacity(Default::default()).await;
                tokio::task::yield_now().await;
            }
        })
        .await;
        let snapshot = thread.snapshot();
        assert_eq!(
            snapshot.execution.as_ref().unwrap().phase,
            ExecutionPhase::AwaitingStorage
        );
        assert_eq!(requests.load(Ordering::SeqCst), 1);

        if stop {
            let execution = snapshot.execution.as_ref().unwrap();
            assert!(
                within(thread.interrupt_execution(execution.id.clone()))
                    .await
                    .unwrap()
            );
            assert!(matches!(
                within(run).await.unwrap(),
                Err(ThreadError::Cancelled)
            ));
            assert_eq!(requests.load(Ordering::SeqCst), 1);
            assert!(thread.snapshot().execution.is_none());
        } else {
            store.recovered_generation.store(1, Ordering::SeqCst);
            store.set_fault(false, 1);
            store.finish_saves();
            within(async {
                while !thread.snapshot().persistence.resume_ready {
                    tokio::task::yield_now().await;
                }
            })
            .await;
            within(thread.resume_storage(1)).await.unwrap();
            assert_eq!(within(run).await.unwrap().unwrap().model_steps, 2);
            assert_eq!(requests.load(Ordering::SeqCst), 2);
            assert_eq!(thread.snapshot().consumed_messages, sequence);
        }

        let mut seen = Vec::new();
        while let Ok(batch) = events.try_recv() {
            seen.extend(batch.events.iter().filter_map(&next_phase));
        }
        assert!(seen.contains(&ExecutionPhase::AwaitingStorage), "{seen:?}");
        if stop {
            assert_eq!(seen.last(), Some(&ExecutionPhase::Stopping), "{seen:?}");
            within(thread.pause_execution()).await.unwrap();
        }
        store.set_fault(false, 1);
        store.finish_saves();
        within(thread.close()).await.unwrap();
    }
}

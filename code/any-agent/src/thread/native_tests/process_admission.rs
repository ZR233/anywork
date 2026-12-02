use super::*;
use crate::tool::{
    execution_policy::{ExecutionGrant, ExecutionPolicy, ExecutionPolicyHandle},
    opaque::ProcessAdmissionError,
};
use std::sync::{
    Mutex,
    atomic::{AtomicBool, AtomicU64, Ordering},
};

struct AdmissionProbe {
    attempted: CancellationToken,
    retained: Option<mpsc::UnboundedSender<TaskAccess>>,
}

impl AdmissionProbe {
    fn register(self, admission: ProcessAdmission) -> Registration {
        Registration::prepare("admission_probe".into(), self.definition().clone(), false)
            .unwrap()
            .attach(ToolHandle::new(self))
            .with_process_spawn(admission)
    }
}

impl Tool for AdmissionProbe {
    type Input = OpaquePayload;
    type Context = CallContext;
    type Output = ToolOutput;
    type Error = ToolError;

    fn definition(&self) -> &ToolDefinition {
        static DEFINITION: LazyLock<ToolDefinition> = LazyLock::new(|| {
            ToolDefinition::text("admission_probe", "Record entry into a Process author").unwrap()
        });
        &DEFINITION
    }

    async fn execute(
        &self,
        _: OpaquePayload,
        context: CallContext,
    ) -> Result<ToolOutput, ToolError> {
        self.attempted.cancel();
        if let Some(retained) = &self.retained {
            retained
                .send(context.tasks.as_ref().unwrap().clone())
                .unwrap();
        }
        // Deliberately leave the reservation unclaimed, even if a clone of TaskAccess escaped.
        Err(ToolError::new(std::io::Error::other(
            "author failed before starting",
        )))
    }
}

fn requested_domain(input: &OpaquePayload) -> Result<String, ToolError> {
    Ok(input.content().to_owned())
}

async fn install_launcher(
    thread: &AgentHost,
    process: Registration,
) -> mpsc::UnboundedReceiver<Result<task::TaskReceipt, ThreadError>> {
    let (sent, received) = mpsc::unbounded_channel();
    install(
        thread,
        move |arguments, context| {
            let sent = sent.clone();
            async move {
                let input: Value = serde_json::from_str(arguments.content()).unwrap();
                let domain = input["code"].as_str().unwrap();
                let result = context
                    .tasks
                    .unwrap()
                    .spawn_nested("admission_probe".into(), OpaquePayload::text(domain))
                    .await;
                sent.send(result).unwrap();
                context.cancellation.cancelled().await;
                Err(ToolError::new(ThreadError::Cancelled))
            }
        },
        vec![process],
    )
    .await;
    received
}

async fn launch(
    thread: &AgentHost,
    steps: &mut mpsc::UnboundedReceiver<ModelStep>,
    domain: &str,
) -> tokio::task::JoinHandle<Result<TurnCompletion, ThreadError>> {
    let running = run(thread);
    next_step(steps)
        .await
        .respond
        .send(vec![call(
            "launch",
            "run_code",
            json!({"code":domain,"wakeIntervalMs":-1}),
        )])
        .unwrap();
    running
}

async fn discard_test_thread(
    thread: &AgentHost,
    running: tokio::task::JoinHandle<Result<TurnCompletion, ThreadError>>,
) {
    tokio::time::timeout(Duration::from_secs(1), thread.close_for_deletion())
        .await
        .unwrap()
        .unwrap();
    assert!(matches!(
        running.await.unwrap(),
        Err(ThreadError::Cancelled)
    ));
}

fn assert_no_process(thread: &AgentHost, id: &str) {
    let snapshot = thread.snapshot();
    assert!(!snapshot.tasks.contains_key(id));
    assert!(
        !snapshot
            .terminal_tasks
            .iter()
            .any(|task| task.kind == task::TaskKind::Process)
    );
    assert!(
        snapshot
            .inbox
            .iter()
            .all(|record| record.message.source_id != id)
    );
}

#[tokio::test(start_paused = true)]
async fn rejected_reservation_publishes_no_process_and_does_not_enter_the_author() {
    for (domain, expected_code) in [
        ("full", "capacity_unavailable"),
        ("unavailable", "domain_unavailable"),
    ] {
        let (thread, mut steps) = model_thread();
        let attempted = CancellationToken::new();
        let (offered, mut ids) = mpsc::unbounded_channel();
        let admission = ProcessAdmission::new(requested_domain, move |context, requested| {
            assert_eq!(context.thread_id, "native");
            offered.send(context.task_id.to_owned()).unwrap();
            let original =
                ToolError::new(std::io::Error::other("manager rejected the reservation"));
            Err(match requested {
                "full" => ProcessAdmissionError::CapacityUnavailable(original),
                "unavailable" => ProcessAdmissionError::DomainUnavailable(original),
                _ => panic!("unexpected validated domain {requested}"),
            })
        });
        let mut results = install_launcher(
            &thread,
            AdmissionProbe {
                attempted: attempted.clone(),
                retained: None,
            }
            .register(admission),
        )
        .await;
        let running = launch(&thread, &mut steps, domain).await;
        let error = tokio::time::timeout(Duration::from_secs(1), results.recv())
            .await
            .unwrap()
            .unwrap()
            .unwrap_err();
        assert_eq!(error.control_error_code(), expected_code);
        assert!(matches!(error, ThreadError::ProcessAdmission(_)));
        assert!(
            error
                .to_string()
                .contains("manager rejected the reservation")
        );
        assert_no_process(&thread, &ids.try_recv().unwrap());
        assert!(!attempted.is_cancelled());
        assert_no_step(&mut steps);
        discard_test_thread(&thread, running).await;
    }
}

#[tokio::test(start_paused = true)]
async fn cancellation_during_reservation_releases_it_before_any_pid_is_exposed() {
    let (thread, mut steps) = model_thread();
    let attempted = CancellationToken::new();
    let released = CancellationToken::new();
    let cancel_program = Arc::new(Mutex::new(None::<CancellationToken>));
    let (sent, mut decisions) = mpsc::unbounded_channel();
    let (offered, mut ids) = mpsc::unbounded_channel();
    let admission = ProcessAdmission::new(requested_domain, {
        let cancel_program = cancel_program.clone();
        let released = released.clone();
        move |context, domain| {
            offered.send(context.task_id.to_owned()).unwrap();
            let reservation = released.clone().drop_guard();
            cancel_program.lock().unwrap().as_ref().unwrap().cancel();
            Ok(ProcessBootstrap::new(domain.to_owned(), reservation))
        }
    });
    install(
        &thread,
        move |_, context| {
            let sent = sent.clone();
            *cancel_program.lock().unwrap() = Some(context.cancellation.clone());
            async move {
                let result = context
                    .tasks
                    .unwrap()
                    .spawn_nested("admission_probe".into(), OpaquePayload::text("workspace"))
                    .await;
                sent.send(result).unwrap();
                Err(ToolError::new(ThreadError::Cancelled))
            }
        },
        vec![
            AdmissionProbe {
                attempted: attempted.clone(),
                retained: None,
            }
            .register(admission),
        ],
    )
    .await;
    let running = launch(&thread, &mut steps, "workspace").await;
    let decision = tokio::time::timeout(Duration::from_secs(1), decisions.recv())
        .await
        .unwrap()
        .unwrap();
    assert!(matches!(decision, Err(ThreadError::Cancelled)));
    assert!(released.is_cancelled());
    assert_no_process(&thread, &ids.try_recv().unwrap());
    assert!(!attempted.is_cancelled());
    let second = next_step(&mut steps).await;
    let delivered = reports(&second.request.context);
    assert_eq!(delivered.len(), 1);
    assert_eq!(delivered[0]["id"], "task:launch");
    assert_eq!(delivered[0]["status"], "cancelled");
    second.respond.send(vec![]).unwrap();
    assert_eq!(complete(running).await.model_steps, 2);
    thread.close().await.unwrap();
}

#[derive(Debug)]
struct RetainingPolicy {
    retained: mpsc::UnboundedSender<TaskAccess>,
    deny: bool,
}

impl ExecutionPolicy for RetainingPolicy {
    async fn authorize(
        &self,
        _: &OpaquePayload,
        context: &CallContext,
    ) -> Result<ExecutionGrant, ToolError> {
        let access = context.tasks.as_ref().unwrap().clone();
        assert!(access.take_process_bootstrap().is_none());
        self.retained.send(access).unwrap();
        if self.deny {
            Err(ToolError::new(ThreadError::ToolPermissionRevoked))
        } else {
            Ok(ExecutionGrant::default())
        }
    }
}

#[derive(Debug, Clone, Copy)]
enum StartStorage {
    Reject,
    Delay,
}

#[derive(Debug)]
struct ProcessHistory {
    mode: StartStorage,
    admitted: AtomicU64,
    process_start: AtomicU64,
    released: AtomicBool,
    changes: watch::Sender<()>,
}

impl ProcessHistory {
    fn new(mode: StartStorage) -> Arc<Self> {
        Arc::new(Self {
            mode,
            admitted: AtomicU64::new(0),
            process_start: AtomicU64::new(0),
            released: AtomicBool::new(false),
            changes: watch::channel(()).0,
        })
    }
}

impl history_sink::HistorySink for Arc<ProcessHistory> {
    fn fold_usage(&self, _: &mut UsageSummary, _: &ThreadEffectBatch) {}
    fn reserve_observed_item(&self, _: &str, _: &str, _: &str) -> Result<(), cold::ColdStoreError> {
        Ok(())
    }
    fn reserve_operation_output(
        &self,
        _: &str,
        _: &str,
        max: u64,
    ) -> Result<u64, cold::ColdStoreError> {
        Ok(max)
    }
    fn charge_operation_output(
        &self,
        _: &str,
        _: &str,
        _: u64,
    ) -> Result<(), cold::ColdStoreError> {
        Ok(())
    }
    fn release_operation_output(&self, _: &str, _: &str) {}
    fn pressure(&self, _: &str) -> cold::StoragePressure {
        let admitted = self.admitted.load(Ordering::SeqCst);
        let start = self.process_start.load(Ordering::SeqCst);
        let durable_sequence = if start != 0 && !self.released.load(Ordering::SeqCst) {
            admitted.min(start - 1)
        } else {
            admitted
        };
        cold::StoragePressure {
            durable_sequence,
            ..Default::default()
        }
    }
    fn idle_status(&self, thread: &str) -> cold::StorageIdleStatus {
        cold::StorageIdleStatus {
            pressure: self.pressure(thread),
            reclaimable_thread_bytes: Some(0),
        }
    }
    fn subscribe_pressure(&self, _: &str) -> Option<watch::Receiver<()>> {
        Some(self.changes.subscribe())
    }
    fn admit(&self, _: &str, export: Arc<HistoryExport>) -> Result<(), cold::ColdStoreError> {
        if export
            .effect
            .tasks
            .iter()
            .any(|task| task.kind == task::TaskKind::Process && !task.status.is_terminal())
        {
            match self.mode {
                StartStorage::Reject => {
                    return Err(cold::ColdStoreError {
                        source: Box::new(std::io::Error::other("process start write failed")),
                    });
                }
                StartStorage::Delay => self
                    .process_start
                    .store(export.effect.sequence, Ordering::SeqCst),
            }
        }
        self.admitted
            .store(export.effect.sequence, Ordering::SeqCst);
        Ok(())
    }
}

#[tokio::test(start_paused = true)]
async fn failed_execution_cannot_keep_a_reservation_alive_in_a_cloned_access() {
    for (deny, fail_storage, expect_author) in [
        (true, false, false),
        (false, true, false),
        (false, false, true),
    ] {
        let (thread, mut steps) = model_thread();
        if fail_storage {
            thread
                .attach_history(history_sink::HistorySinkHandle::new(ProcessHistory::new(
                    StartStorage::Reject,
                )))
                .await
                .unwrap();
        }
        let attempted = CancellationToken::new();
        let released = CancellationToken::new();
        let (retained_author, mut author_context) = mpsc::unbounded_channel();
        let (retained_policy, mut policy_context) = mpsc::unbounded_channel();
        let admission = ProcessAdmission::new(requested_domain, {
            let released = released.clone();
            move |_, requested| {
                assert_eq!(requested, "host-alias");
                Ok(ProcessBootstrap::new(
                    "canonical-host".into(),
                    released.clone().drop_guard(),
                ))
            }
        });
        let registration = AdmissionProbe {
            attempted: attempted.clone(),
            retained: Some(retained_author),
        }
        .register(admission)
        .with_execution_policy(ExecutionPolicyHandle::new(RetainingPolicy {
            retained: retained_policy,
            deny,
        }));
        let mut results = install_launcher(&thread, registration).await;
        let running = launch(&thread, &mut steps, "host-alias").await;
        let receipt = tokio::time::timeout(Duration::from_secs(1), results.recv())
            .await
            .unwrap()
            .unwrap()
            .unwrap();
        let delivery = tokio::time::timeout(
            Duration::from_secs(1),
            thread.wait_task(&receipt.id, CancellationToken::new()),
        )
        .await
        .unwrap()
        .unwrap();
        let ToolOutcome::Failed(error) = delivery.outcome else {
            panic!("expected failed admitted process")
        };
        let expected = if deny {
            "permissions were revoked"
        } else if fail_storage {
            "process start write failed"
        } else {
            "author failed before starting"
        };
        assert!(error.to_string().contains(expected), "{error:?}");
        assert_eq!(attempted.is_cancelled(), expect_author);
        assert!(
            released.is_cancelled(),
            "cloned context retained the manager reservation"
        );
        assert!(
            policy_context
                .try_recv()
                .unwrap()
                .take_process_bootstrap()
                .is_none()
        );
        if expect_author {
            assert!(
                author_context
                    .try_recv()
                    .unwrap()
                    .take_process_bootstrap()
                    .is_none()
            );
        } else {
            assert!(author_context.try_recv().is_err());
        }
        let snapshot = thread.snapshot();
        let process = snapshot
            .terminal_tasks
            .iter()
            .find(|task| task.id == receipt.id)
            .unwrap();
        assert_eq!(process.process_domain.as_deref(), Some("canonical-host"));
        assert_eq!(process.status, task::TaskStatus::Failed);
        assert_no_step(&mut steps);
        discard_test_thread(&thread, running).await;
    }
}

#[tokio::test(start_paused = true)]
async fn author_waits_for_its_own_start_record_to_be_durable() {
    let (thread, mut steps) = model_thread();
    let store = ProcessHistory::new(StartStorage::Delay);
    thread
        .attach_history(history_sink::HistorySinkHandle::new(store.clone()))
        .await
        .unwrap();
    let attempted = CancellationToken::new();
    let released = CancellationToken::new();
    let registration = AdmissionProbe {
        attempted: attempted.clone(),
        retained: None,
    }
    .register(ProcessAdmission::new(requested_domain, {
        let released = released.clone();
        move |_, domain| {
            Ok(ProcessBootstrap::new(
                domain.to_owned(),
                released.clone().drop_guard(),
            ))
        }
    }));
    let mut results = install_launcher(&thread, registration).await;
    let running = launch(&thread, &mut steps, "workspace").await;
    let receipt = tokio::time::timeout(Duration::from_secs(1), results.recv())
        .await
        .unwrap()
        .unwrap()
        .unwrap();
    let fence = store.process_start.load(Ordering::SeqCst);
    assert!(fence > 0);
    let snapshot = thread.snapshot();
    assert_eq!(
        snapshot.tasks[&receipt.id].status,
        task::TaskStatus::Running
    );
    assert!(snapshot.persistence.admitted_sequence >= fence);
    assert_eq!(snapshot.persistence.durable_sequence, fence - 1);
    assert!(
        tokio::time::timeout(Duration::from_millis(20), attempted.cancelled())
            .await
            .is_err()
    );
    assert!(!released.is_cancelled());

    store.released.store(true, Ordering::SeqCst);
    store.changes.send_replace(());
    tokio::time::timeout(Duration::from_secs(1), attempted.cancelled())
        .await
        .unwrap();
    let settled = observe(&thread, |snapshot| {
        snapshot
            .terminal_tasks
            .iter()
            .any(|task| task.id == receipt.id && task.status == task::TaskStatus::Failed)
    })
    .await;
    assert!(settled.persistence.durable_sequence >= fence);
    assert!(released.is_cancelled());
    discard_test_thread(&thread, running).await;
}

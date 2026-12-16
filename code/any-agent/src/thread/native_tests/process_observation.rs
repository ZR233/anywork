use super::*;
use crate::thread::current::{ExecutionPersistence, ProcessObservationSave, ThreadCurrent};
use crate::tool::opaque::ToolAuthorization;

struct ObservationScenario {
    thread: AgentHost,
    steps: mpsc::UnboundedReceiver<ModelStep>,
    running: tokio::task::JoinHandle<Result<TurnCompletion, ThreadError>>,
    tasks: TaskAccess,
    pid: String,
    finish_program: CancellationToken,
    process_authorization: ToolAuthorization,
    writes: mpsc::UnboundedReceiver<ProcessObservationSave>,
}

impl ObservationScenario {
    async fn start() -> Self {
        let (thread, mut steps) = model_thread();
        let (requests, writes) = mpsc::unbounded_channel();
        thread
            .attach_execution_persistence(ExecutionPersistence::new(
                |_| async { Ok(()) },
                move |save| {
                    requests.send(save).unwrap();
                    std::future::pending()
                },
            ))
            .await
            .unwrap();

        let process_authorization = ToolAuthorization::unique();
        let finish_process = CancellationToken::new();
        let finish_program = CancellationToken::new();
        let (launched, mut process) = mpsc::unbounded_channel();
        install(
            &thread,
            {
                let finish_program = finish_program.clone();
                move |_, context| {
                    let launched = launched.clone();
                    let finish_program = finish_program.clone();
                    async move {
                        let tasks = context.tasks.unwrap();
                        let receipt = tasks
                            .spawn_nested("probe_process".into(), OpaquePayload::text("launch"))
                            .await
                            .map_err(ToolError::new)?;
                        launched.send((tasks, receipt.id)).unwrap();
                        tokio::select! {
                            () = finish_program.cancelled() => Ok(ToolOutput::json(json!({}))),
                            () = context.cancellation.cancelled() => {
                                Err(ToolError::new(ThreadError::Cancelled))
                            }
                        }
                    }
                }
            },
            vec![
                ProbeProcess {
                    started: CancellationToken::new(),
                    finish: finish_process.clone(),
                }
                .registration()
                .with_authorization(process_authorization.clone()),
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
                json!({"code": "observe", "wakeIntervalMs": -1}),
            )])
            .unwrap();
        let (tasks, pid) = within(process.recv()).await.unwrap();
        finish_process.cancel();
        let completed = within(thread.wait_task(&pid, CancellationToken::new()))
            .await
            .unwrap();
        assert!(matches!(completed.outcome, ToolOutcome::Succeeded));
        waiting(&thread).await;
        Self {
            thread,
            steps,
            running,
            tasks,
            pid,
            finish_program,
            process_authorization,
            writes,
        }
    }

    async fn observe(&self) -> ProcessObservation {
        let wait = within(self.tasks.wait_terminal(&self.pid, Some("workspace"), None))
            .await
            .unwrap();
        let ProcessWait::Terminal(observation) = wait else {
            panic!("the Process already completed");
        };
        *observation
    }

    async fn capture(&self) -> ThreadCurrent {
        self.thread
            .capture_current(CancellationToken::new())
            .await
            .unwrap()
    }

    async fn commit_installed_return(&mut self) {
        let save = within(self.writes.recv()).await.unwrap();
        let mut current = self.capture().await;
        assert!(recovered_notice(&current, &self.pid));
        current.apply_process_observation_save(&save).unwrap();
        assert!(!recovered_notice(&current, &self.pid));
        assert!(
            self.thread
                .admit_process_observation_save(save.clone())
                .await
                .unwrap()
        );
        self.thread
            .finish_process_observation_save(save, Ok(()))
            .await
            .unwrap();
    }

    async fn finish_program(mut self, expected_process_notices: usize) {
        self.finish_program.cancel();
        let second = next_step(&mut self.steps).await;
        let delivered = reports(&second.request.context);
        assert_eq!(
            delivered
                .iter()
                .filter(|report| report["id"] == self.pid)
                .count(),
            expected_process_notices
        );
        second.respond.send(vec![]).unwrap();
        assert_eq!(complete(self.running).await.model_steps, 2);
        assert_no_step(&mut self.steps);
        self.thread.close().await.unwrap();
    }
}

async fn within<F: Future>(future: F) -> F::Output {
    tokio::time::timeout(Duration::from_secs(1), future)
        .await
        .expect("test operation finished")
}

fn on_disk(current: &ThreadCurrent) -> ThreadCurrent {
    ThreadCurrent::from_json(&serde_json::to_vec(current).unwrap(), "native").unwrap()
}

fn recovered_notice(current: &ThreadCurrent, pid: &str) -> bool {
    let count = on_disk(current)
        .activate_paused("native")
        .unwrap()
        .state
        .inbox
        .iter()
        .filter(|record| record.message.source_id == pid)
        .count();
    assert!(count <= 1, "duplicate recovered notice for {pid}");
    count == 1
}

#[tokio::test(start_paused = true)]
async fn saved_verdict_only_consumes_the_notice_when_a_waiter_receives_it() {
    for remaining_waiter in [false, true] {
        let mut scenario = ObservationScenario::start().await;
        let mut first = Box::pin(scenario.observe().await.observed());
        assert!(futures::poll!(first.as_mut()).is_pending());
        let mut second = if remaining_waiter {
            let mut second = Box::pin(scenario.observe().await.observed());
            assert!(futures::poll!(second.as_mut()).is_pending());
            Some(second)
        } else {
            None
        };
        let save = within(scenario.writes.recv()).await.unwrap();
        assert!(
            scenario
                .thread
                .admit_process_observation_save(save.clone())
                .await
                .unwrap()
        );
        scenario
            .thread
            .finish_process_observation_save(save, Ok(()))
            .await
            .unwrap();
        // The reply was sent, but the future containing the Lua result never polled it.
        drop(first);
        if let Some(mut second) = second.take() {
            assert!(futures::poll!(second.as_mut()).is_pending());
            scenario.commit_installed_return().await;
            within(second).await.unwrap();
        }
        assert!(scenario.writes.try_recv().is_err());
        assert_eq!(
            recovered_notice(&scenario.capture().await, &scenario.pid),
            !remaining_waiter
        );
        scenario
            .finish_program(usize::from(!remaining_waiter))
            .await;
    }
}

#[tokio::test(start_paused = true)]
async fn concurrent_waiters_share_one_write_and_acknowledge_after_commit() {
    for revoke_second in [false, true] {
        concurrent_waiters(revoke_second).await;
    }
}

async fn concurrent_waiters(revoke_second: bool) {
    let mut scenario = ObservationScenario::start().await;
    let before = scenario.capture().await;
    let reliable_sequence = scenario.thread.snapshot().commit_sequence;
    let (first, mut second) = tokio::join!(scenario.observe(), scenario.observe());
    let second_grant = ToolAuthorization::unique();
    second.bind_domain_authorization(second_grant.clone());
    let mut first = Box::pin(first.observed());
    let mut second = Box::pin(second.observed());
    assert!(futures::poll!(first.as_mut()).is_pending());
    assert!(futures::poll!(second.as_mut()).is_pending());
    let save = within(scenario.writes.recv()).await.unwrap();
    let live = scenario.capture().await;
    assert_eq!(save.pid(), scenario.pid);
    assert_eq!(save.epoch(), scenario.thread.runtime_epoch());
    assert!(matches!(
        before.validate_process_observation_save(&save),
        Err(current::CurrentError::InvalidIdentity)
    ));
    assert!(matches!(
        on_disk(&live).validate_process_observation_save(&save),
        Err(current::CurrentError::InvalidIdentity)
    ));
    assert!(matches!(
        scenario
            .thread
            .finish_process_observation_save(save.clone(), Ok(()))
            .await,
        Err(ThreadError::InvalidIdentity)
    ));
    live.validate_process_observation_save(&save).unwrap();
    assert!(recovered_notice(&live, &scenario.pid));

    assert!(
        scenario
            .thread
            .admit_process_observation_save(save.clone())
            .await
            .unwrap()
    );
    assert!(
        !scenario
            .thread
            .admit_process_observation_save(save.clone())
            .await
            .unwrap()
    );
    assert!(futures::poll!(first.as_mut()).is_pending());
    assert!(futures::poll!(second.as_mut()).is_pending());
    assert!(recovered_notice(&scenario.capture().await, &scenario.pid));
    assert_no_step(&mut scenario.steps);

    scenario
        .thread
        .finish_process_observation_save(save.clone(), Ok(()))
        .await
        .unwrap();
    assert!(futures::poll!(first.as_mut()).is_pending());
    assert!(futures::poll!(second.as_mut()).is_pending());
    if revoke_second {
        second_grant.revoke();
    }
    scenario.commit_installed_return().await;
    let (first, second) = within(async { tokio::join!(first, second) }).await;
    first.unwrap();
    if revoke_second {
        assert!(matches!(second, Err(ThreadError::ToolPermissionRevoked)));
    } else {
        second.unwrap();
    }
    assert!(scenario.writes.try_recv().is_err());
    scenario
        .thread
        .finish_process_observation_save(save, Ok(()))
        .await
        .unwrap();
    let fresh = scenario.capture().await;
    assert!(fresh.snapshot_revision > live.snapshot_revision);
    assert_eq!(
        scenario.thread.snapshot().commit_sequence,
        reliable_sequence
    );
    assert!(!recovered_notice(&fresh, &scenario.pid));
    assert_no_step(&mut scenario.steps);
    scenario.finish_program(0).await;
}

#[tokio::test(start_paused = true)]
async fn failed_consumption_releases_the_installed_return_and_preserves_the_notice() {
    let mut scenario = ObservationScenario::start().await;
    let handoffs = Arc::new(tokio::sync::RwLock::new(()));
    let mut observed = Box::pin(
        scenario
            .observe()
            .await
            .observed_with_handoff(Some(&handoffs)),
    );
    assert!(futures::poll!(observed.as_mut()).is_pending());
    let prepare = within(scenario.writes.recv()).await.unwrap();
    assert!(
        scenario
            .thread
            .admit_process_observation_save(prepare.clone())
            .await
            .unwrap()
    );
    scenario
        .thread
        .finish_process_observation_save(prepare, Ok(()))
        .await
        .unwrap();
    assert!(futures::poll!(observed.as_mut()).is_pending());
    let commit = within(scenario.writes.recv()).await.unwrap();
    assert!(handoffs.try_write().is_err());
    assert!(
        scenario
            .thread
            .admit_process_observation_save(commit.clone())
            .await
            .unwrap()
    );
    let error = Arc::new(cold::ColdStoreError {
        source: Box::new(std::io::Error::other("consumption was not installed")),
    });
    scenario
        .thread
        .finish_process_observation_save(commit, Err(error.clone()))
        .await
        .unwrap();
    assert!(
        matches!(within(observed).await, Err(ThreadError::Storage(received)) if Arc::ptr_eq(&received, &error))
    );
    assert!(handoffs.try_write().is_ok());
    assert!(recovered_notice(&scenario.capture().await, &scenario.pid));
    scenario.finish_program(1).await;
}

#[tokio::test(start_paused = true)]
async fn failed_write_preserves_notice_and_stale_token_cannot_consume_a_retry() {
    let mut scenario = ObservationScenario::start().await;
    let mut first = Box::pin(scenario.observe().await.observed());
    assert!(futures::poll!(first.as_mut()).is_pending());
    let failed = within(scenario.writes.recv()).await.unwrap();
    assert!(
        scenario
            .thread
            .admit_process_observation_save(failed.clone())
            .await
            .unwrap()
    );
    let error = Arc::new(cold::ColdStoreError {
        source: Box::new(std::io::Error::other("controlled write failure")),
    });
    scenario
        .thread
        .finish_process_observation_save(failed.clone(), Err(error.clone()))
        .await
        .unwrap();
    assert!(
        matches!(within(first).await, Err(ThreadError::Storage(received)) if Arc::ptr_eq(&received, &error))
    );
    assert!(recovered_notice(&scenario.capture().await, &scenario.pid));

    let mut retry = Box::pin(scenario.observe().await.observed());
    assert!(futures::poll!(retry.as_mut()).is_pending());
    let next = within(scenario.writes.recv()).await.unwrap();
    assert_ne!(failed.nonce(), next.nonce());
    scenario
        .thread
        .finish_process_observation_save(failed, Ok(()))
        .await
        .unwrap();
    assert!(futures::poll!(retry.as_mut()).is_pending());
    drop(retry);
    assert!(
        !scenario
            .thread
            .admit_process_observation_save(next)
            .await
            .unwrap()
    );
    assert!(recovered_notice(&scenario.capture().await, &scenario.pid));
    assert_no_step(&mut scenario.steps);
    scenario.finish_program(1).await;
}

#[tokio::test(start_paused = true)]
async fn prewrite_seal_rechecks_the_process_binding() {
    let mut scenario = ObservationScenario::start().await;
    let mut observation = Box::pin(scenario.observe().await.observed());
    assert!(futures::poll!(observation.as_mut()).is_pending());
    let save = within(scenario.writes.recv()).await.unwrap();
    scenario.process_authorization.revoke();
    assert!(
        !scenario
            .thread
            .admit_process_observation_save(save)
            .await
            .unwrap()
    );
    assert!(matches!(
        within(observation).await,
        Err(ThreadError::ToolPermissionRevoked)
    ));
    assert!(recovered_notice(&scenario.capture().await, &scenario.pid));
    scenario.finish_program(1).await;
}

#[tokio::test(start_paused = true)]
async fn revoking_the_process_before_receiving_a_saved_verdict_keeps_the_notice() {
    let mut scenario = ObservationScenario::start().await;
    let mut observation = Box::pin(scenario.observe().await.observed());
    assert!(futures::poll!(observation.as_mut()).is_pending());
    let save = within(scenario.writes.recv()).await.unwrap();
    assert!(
        scenario
            .thread
            .admit_process_observation_save(save.clone())
            .await
            .unwrap()
    );
    scenario
        .thread
        .finish_process_observation_save(save, Ok(()))
        .await
        .unwrap();
    scenario.process_authorization.revoke();
    assert!(matches!(
        within(observation).await,
        Err(ThreadError::ToolPermissionRevoked)
    ));
    assert!(recovered_notice(&scenario.capture().await, &scenario.pid));
    scenario.finish_program(1).await;
}

#[tokio::test(start_paused = true)]
async fn receiving_a_prepared_result_rechecks_the_original_domain_grant() {
    for (revoke_during_save, revoke_after_verdict) in [(true, false), (false, true), (false, false)]
    {
        let mut scenario = ObservationScenario::start().await;
        let original = ToolAuthorization::new("workspace");
        let replacement = ToolAuthorization::new("workspace");
        let unrelated = ToolAuthorization::new("host");
        let mut observation = scenario.observe().await;
        observation.bind_domain_authorization(original.clone());
        observation.bind_domain_authorization(replacement.clone());
        let mut observed = Box::pin(observation.observed());
        assert!(futures::poll!(observed.as_mut()).is_pending());
        let save = within(scenario.writes.recv()).await.unwrap();
        assert!(
            scenario
                .thread
                .admit_process_observation_save(save.clone())
                .await
                .unwrap()
        );
        if revoke_during_save {
            original.revoke();
        } else {
            unrelated.revoke();
        }
        scenario
            .thread
            .finish_process_observation_save(save, Ok(()))
            .await
            .unwrap();
        if revoke_after_verdict {
            original.revoke();
        }
        assert!(scenario.process_authorization.is_active());
        assert!(replacement.is_active());
        let revoke_original = revoke_during_save || revoke_after_verdict;
        if !revoke_original {
            assert!(futures::poll!(observed.as_mut()).is_pending());
            scenario.commit_installed_return().await;
        }
        let verdict = within(observed).await;
        if revoke_original {
            assert!(
                matches!(verdict, Err(ThreadError::ToolPermissionRevoked)),
                "{verdict:?}"
            );
        } else {
            verdict.unwrap();
        }
        assert_eq!(
            recovered_notice(&scenario.capture().await, &scenario.pid),
            revoke_original
        );
        scenario.finish_program(usize::from(revoke_original)).await;
    }
}

#[tokio::test(start_paused = true)]
async fn sealed_save_keeps_exclusive_notice_delivery_after_the_last_waiter_leaves() {
    let mut scenario = ObservationScenario::start().await;
    let mut observation = Box::pin(scenario.observe().await.observed());
    assert!(futures::poll!(observation.as_mut()).is_pending());
    let save = within(scenario.writes.recv()).await.unwrap();
    assert!(
        scenario
            .thread
            .admit_process_observation_save(save.clone())
            .await
            .unwrap()
    );
    drop(observation);
    scenario.finish_program.cancel();

    let second = next_step(&mut scenario.steps).await;
    let delivered = reports(&second.request.context);
    assert_eq!(delivered.len(), 1);
    assert_eq!(delivered[0]["id"], "task:observer");

    scenario
        .thread
        .finish_process_observation_save(
            save,
            Err(Arc::new(cold::ColdStoreError {
                source: Box::new(std::io::Error::other("controlled write failure")),
            })),
        )
        .await
        .unwrap();
    second.respond.send(vec![]).unwrap();
    let third = next_step(&mut scenario.steps).await;
    assert_eq!(
        reports(&third.request.context)
            .iter()
            .filter(|report| report["id"] == scenario.pid)
            .count(),
        1
    );
    third.respond.send(vec![]).unwrap();
    assert_eq!(complete(scenario.running).await.model_steps, 3);
    assert_no_step(&mut scenario.steps);
    scenario.thread.close().await.unwrap();
}

#[tokio::test(start_paused = true)]
async fn close_with_a_pending_observation_joins_only_an_already_sealed_write() {
    for sealed in [false, true] {
        let mut scenario = ObservationScenario::start().await;
        let mut observation = Box::pin(scenario.observe().await.observed());
        assert!(futures::poll!(observation.as_mut()).is_pending());
        let save = within(scenario.writes.recv()).await.unwrap();
        if sealed {
            assert!(
                scenario
                    .thread
                    .admit_process_observation_save(save.clone())
                    .await
                    .unwrap()
            );
        }

        let mut close = Box::pin(scenario.thread.close());
        assert!(futures::poll!(close.as_mut()).is_pending());
        assert!(matches!(
            within(observation).await,
            Err(ThreadError::Cancelled)
        ));
        if sealed {
            assert!(
                tokio::time::timeout(Duration::from_millis(20), close.as_mut())
                    .await
                    .is_err()
            );
            assert_eq!(
                scenario.thread.snapshot().lifecycle,
                ThreadLifecycle::Closing
            );
            scenario
                .thread
                .finish_process_observation_save(save.clone(), Ok(()))
                .await
                .unwrap();
        }
        within(close).await.unwrap();
        assert_eq!(
            scenario.thread.snapshot().lifecycle,
            ThreadLifecycle::Closed
        );
        let final_current = scenario.capture().await;
        assert!(recovered_notice(&final_current, &scenario.pid));
        assert!(
            !scenario
                .thread
                .admit_process_observation_save(save.clone())
                .await
                .unwrap()
        );
        scenario
            .thread
            .finish_process_observation_save(save, Ok(()))
            .await
            .unwrap();
        assert!(matches!(
            within(scenario.running).await.unwrap(),
            Err(ThreadError::Cancelled)
        ));
    }
}

#[tokio::test(start_paused = true)]
async fn a_waiter_already_waiting_for_an_abandoned_receiver_can_take_its_place() {
    let mut scenario = ObservationScenario::start().await;
    let mut first = Box::pin(scenario.observe().await.observed());
    assert!(futures::poll!(first.as_mut()).is_pending());
    let prepare = within(scenario.writes.recv()).await.unwrap();
    assert!(
        scenario
            .thread
            .admit_process_observation_save(prepare.clone())
            .await
            .unwrap()
    );
    scenario
        .thread
        .finish_process_observation_save(prepare, Ok(()))
        .await
        .unwrap();
    assert!(futures::poll!(first.as_mut()).is_pending());
    let original = within(scenario.writes.recv()).await.unwrap();
    let second = scenario.observe().await;
    let mut second = Box::pin(second.observed());
    assert!(futures::poll!(second.as_mut()).is_pending());
    // Drain its receipt message, then poll the second waiter onto the first verdict.
    scenario.capture().await;
    assert!(futures::poll!(second.as_mut()).is_pending());
    drop(first);
    assert!(
        !scenario
            .thread
            .admit_process_observation_save(original)
            .await
            .unwrap()
    );
    let second = tokio::spawn(second);
    scenario.commit_installed_return().await;
    within(second).await.unwrap().unwrap();
    scenario.finish_program(0).await;
}

#[tokio::test]
async fn failed_batch_checkpoint_prevents_dispatch_and_leaves_no_replayable_call() {
    let (thread, mut steps) = model_thread();
    let (submitted, mut requests) = mpsc::unbounded_channel();
    thread
        .attach_execution_persistence(ExecutionPersistence::new(
            move |revision| {
                let (reply, wait) = oneshot::channel();
                submitted.send((revision, reply)).unwrap();
                async move { wait.await.unwrap() }
            },
            |_| async { panic!("no process should start") },
        ))
        .await
        .unwrap();
    let executed = CancellationToken::new();
    let signal = executed.clone();
    install(
        &thread,
        move |_, _| {
            signal.cancel();
            async { Ok(ToolOutput::json(json!({}))) }
        },
        vec![],
    )
    .await;
    let running = run(&thread);
    next_step(&mut steps)
        .await
        .respond
        .send(vec![call(
            "batch-tool",
            "run_code",
            json!({"code":"return 42"}),
        )])
        .unwrap();
    let (revision, reply) = within(requests.recv()).await.unwrap();
    let mut checkpoint = thread.execution_checkpoint(Default::default()).unwrap();
    assert!(checkpoint.snapshot_revision >= revision);
    assert_eq!(
        checkpoint.state.context.pending_calls().unwrap()[0].call_id,
        "batch-tool"
    );
    checkpoint
        .normalize_unpaired_old_calls_as_unknown()
        .unwrap();
    assert!(checkpoint.state.context.pending_calls().unwrap().is_empty());
    assert!(!executed.is_cancelled());
    reply
        .send(Err(Arc::new(cold::ColdStoreError {
            source: Box::new(std::io::Error::other("batch commit failed")),
        })))
        .unwrap();
    assert!(matches!(
        within(running).await.unwrap(),
        Err(ThreadError::Storage(_))
    ));
    assert!(!executed.is_cancelled());
    thread.close().await.unwrap();
}

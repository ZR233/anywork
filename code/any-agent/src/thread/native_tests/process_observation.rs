use super::*;
use crate::thread::current::ThreadCurrent;
use crate::tool::opaque::ToolAuthorization;

struct ObservationScenario {
    thread: AgentHost,
    steps: mpsc::UnboundedReceiver<ModelStep>,
    running: tokio::task::JoinHandle<Result<TurnCompletion, ThreadError>>,
    tasks: TaskAccess,
    pid: String,
    finish_program: CancellationToken,
    process_authorization: ToolAuthorization,
}

impl ObservationScenario {
    async fn start() -> Self {
        let (thread, mut steps) = model_thread();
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
async fn live_observation_consumes_once_without_a_writer() {
    let scenario = ObservationScenario::start().await;
    let a = scenario.observe().await;
    let b = scenario.observe().await;
    assert!(recovered_notice(&scenario.capture().await, &scenario.pid));
    let (first, second) = tokio::join!(a.observed(), b.observed());
    first.unwrap();
    second.unwrap();
    scenario.finish_program(0).await;
}

#[tokio::test(start_paused = true)]
async fn revoked_receiver_cannot_consume_the_pending_notice() {
    let scenario = ObservationScenario::start().await;
    let observation = scenario.observe().await;
    scenario.process_authorization.revoke();
    assert!(matches!(
        observation.observed().await,
        Err(ThreadError::ToolPermissionRevoked)
    ));
    assert!(recovered_notice(&scenario.capture().await, &scenario.pid));
    scenario.finish_program(1).await;
}

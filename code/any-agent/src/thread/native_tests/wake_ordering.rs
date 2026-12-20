//! Turn closure ordering against wake sources registered by already-dispatched work.
//!
//! A dispatched execution is pushed into the Owner's background set before its body runs, and only
//! that body can register the wake lease which keeps the Turn parked afterwards. These cases pin
//! both sides of that boundary: non-Process Turn work must hold the Turn open, while a detached
//! background Process must not.
use super::*;

struct DeferredLease {
    host: AgentHost,
    started: mpsc::UnboundedSender<()>,
    leases: mpsc::UnboundedSender<crate::thread::WakeLease>,
}

impl DeferredLease {
    fn registration(self) -> Registration {
        Registration::prepare("deferred_tool".into(), self.definition().clone(), false)
            .unwrap()
            .attach(ToolHandle::new(self))
    }
}

impl Tool for DeferredLease {
    type Input = OpaquePayload;
    type Context = CallContext;
    type Output = ToolOutput;
    type Error = ToolError;

    fn definition(&self) -> &ToolDefinition {
        static DEFINITION: LazyLock<ToolDefinition> = LazyLock::new(|| {
            ToolDefinition::text(
                "deferred_tool",
                "Registers its wake lease after its own dispatch boundary",
            )
            .unwrap()
        });
        &DEFINITION
    }

    async fn execute(&self, _: OpaquePayload, _: CallContext) -> Result<ToolOutput, ToolError> {
        self.started.send(()).unwrap();
        // The first poll of this dispatched execution ends here, so the lease below exists only
        // after the Turn boundary has already been evaluated at least once.
        tokio::task::yield_now().await;
        let lease = self
            .host
            .acquire_wake_lease("tool:deferred")
            .expect("the tool registers its lease while the Turn is open");
        self.leases.send(lease).unwrap();
        Ok(ToolOutput::json(json!({"output": "tool", "error": null})))
    }
}

struct HeldProcess {
    started: CancellationToken,
    finish: CancellationToken,
}

impl HeldProcess {
    fn registration(self) -> Registration {
        Registration::prepare("held_process".into(), self.definition().clone(), false)
            .unwrap()
            .attach(ToolHandle::new(self))
            .with_process_spawn(ProcessAdmission::new(
                |_| Ok("workspace".into()),
                |context, domain| {
                    Ok(ProcessBootstrap::new(
                        domain.to_owned(),
                        context.task_id.to_owned(),
                    ))
                },
            ))
    }
}

impl Tool for HeldProcess {
    type Input = OpaquePayload;
    type Context = CallContext;
    type Output = ToolOutput;
    type Error = ToolError;

    fn definition(&self) -> &ToolDefinition {
        static DEFINITION: LazyLock<ToolDefinition> = LazyLock::new(|| {
            ToolDefinition::text("held_process", "Detached background Process").unwrap()
        });
        &DEFINITION
    }

    async fn execute(
        &self,
        _: OpaquePayload,
        context: CallContext,
    ) -> Result<ToolOutput, ToolError> {
        let access = context.tasks.as_ref().expect("detached execution access");
        let reservation: String = access
            .take_process_bootstrap()
            .expect("reserved Process admission")
            .into_reservation()
            .unwrap();
        assert_eq!(reservation, access.current_task_id());
        self.started.cancel();
        // A detached Process outlives the Turn that started it.
        self.finish.cancelled().await;
        Ok(ToolOutput::json(json!({"exitCode": 0})))
    }
}

async fn step_request(steps: &mut mpsc::UnboundedReceiver<ModelStep>) -> ModelStep {
    tokio::time::timeout(Duration::from_secs(1), steps.recv())
        .await
        .expect("model request")
        .unwrap()
}

/// Answers every model request until the Turn reports passive suspension.
async fn answer_until_parked(
    thread: &AgentHost,
    steps: &mut mpsc::UnboundedReceiver<ModelStep>,
) -> ThreadSnapshot {
    let mut updates = thread.subscribe();
    tokio::time::timeout(Duration::from_secs(1), async {
        loop {
            tokio::select! {
                snapshot = updates.next() => {
                    let snapshot = snapshot.expect("live Thread");
                    if snapshot
                        .execution
                        .as_ref()
                        .is_some_and(|execution| execution.phase == ExecutionPhase::Waiting)
                    {
                        break snapshot;
                    }
                }
                step = steps.recv() => {
                    let step = step.expect("model session");
                    let _ = step.respond.send(vec![]);
                }
            }
        }
    })
    .await
    .expect("the Turn parked on the wake lease registered by its dispatched execution")
}

#[tokio::test(start_paused = true)]
async fn tool_execution_registers_its_wake_lease_before_the_turn_can_finish() {
    let (thread, mut steps) = model_thread();
    let (started, mut started_rx) = mpsc::unbounded_channel();
    let (leases, mut lease_rx) = mpsc::unbounded_channel();
    let probe = DeferredLease {
        host: thread.clone(),
        started,
        leases,
    };
    install(
        &thread,
        |_, context| async move {
            // A `TaskKind::Tool` execution, dispatched from inside the Program and awaited by it.
            let completion = context
                .tasks
                .expect("Program task access")
                .call_nested(
                    "deferred_tool".into(),
                    OpaquePayload::text("probe"),
                    CancellationToken::new(),
                )
                .await
                .map_err(ToolError::new)?;
            Ok(ToolOutput::json(
                json!({"output": format!("{:?}", completion.outcome()), "error": null}),
            ))
        },
        vec![probe.registration()],
    )
    .await;

    let running = run(&thread);
    step_request(&mut steps)
        .await
        .respond
        .send(vec![call(
            "program",
            "run_code",
            json!({"code": "call the deferred tool"}),
        )])
        .unwrap();
    tokio::time::timeout(Duration::from_secs(1), started_rx.recv())
        .await
        .expect("tool body started in time")
        .expect("tool body started");
    assert!(
        !running.is_finished(),
        "the Turn closed while its dispatched execution had not registered a wake lease yet"
    );
    let lease = tokio::time::timeout(Duration::from_secs(1), lease_rx.recv())
        .await
        .expect("the tool registered its wake lease in time")
        .expect("tool lease");

    // The Program and its Tool already settled, so the only remaining wake source is the lease the
    // dispatched execution registered for itself.
    let parked = answer_until_parked(&thread, &mut steps).await;
    assert_eq!(
        parked.execution.map(|execution| execution.phase),
        Some(ExecutionPhase::Waiting)
    );

    drop(lease);
    assert_eq!(complete(running).await.model_steps, 2);
    thread.close().await.unwrap();
}

#[tokio::test(start_paused = true)]
async fn detached_process_does_not_hold_the_turn_open() {
    let (thread, mut steps) = model_thread();
    let started = CancellationToken::new();
    let finish = CancellationToken::new();
    let process = HeldProcess {
        started: started.clone(),
        finish: finish.clone(),
    };
    install(
        &thread,
        |_, context| async move {
            // The Program dispatches a detached background Process and returns without waiting.
            context
                .tasks
                .expect("Program task access")
                .spawn_nested("held_process".into(), OpaquePayload::text("hold"))
                .await
                .map_err(ToolError::new)?;
            Ok(ToolOutput::json(
                json!({"output": "spawned", "error": null}),
            ))
        },
        vec![process.registration()],
    )
    .await;

    let running = run(&thread);
    step_request(&mut steps)
        .await
        .respond
        .send(vec![call(
            "program",
            "run_code",
            json!({"code": "start a detached process"}),
        )])
        .unwrap();
    tokio::time::timeout(Duration::from_secs(1), started.cancelled())
        .await
        .expect("the detached Process started");

    // The Process keeps running, but it is not Turn work: the Turn must still close.
    step_request(&mut steps).await.respond.send(vec![]).unwrap();
    complete(running).await;
    assert_no_step(&mut steps);
    finish.cancel();
    thread.close().await.unwrap();
}

async fn submit_receipt(
    thread: &AgentHost,
    steps: &mut mpsc::UnboundedReceiver<ModelStep>,
    ticket: WakeTicket,
) -> tokio::task::JoinHandle<Result<TurnCompletion, ThreadError>> {
    install(
        thread,
        move |_, _| {
            let ticket = ticket.clone();
            async move {
                Ok(ToolOutput::json(json!({"output":"accepted","error":null}))
                    .with_receipt_wake(Some(ticket)))
            }
        },
        vec![],
    )
    .await;
    let running = run(thread);
    next_step(steps)
        .await
        .respond
        .send(vec![call(
            "submit",
            "run_code",
            json!({"code":"submit", "wakeIntervalMs":-1}),
        )])
        .unwrap();
    observe(thread, |s| s.wake_messages_through > 0).await;
    running
}

#[tokio::test(start_paused = true)]
async fn forwarded_receipt_and_follow_up_share_one_step_without_losing_the_wake() {
    let (thread, mut steps) = model_thread();
    let lease = thread.acquire_wake_lease("worker").unwrap();
    let running = submit_receipt(&thread, &mut steps, lease.ticket()).await;
    tokio::time::advance(Duration::from_secs(1200)).await;
    assert_no_step(&mut steps);
    thread
        .send_message_wake_if_active(inbox::ThreadMessage {
            id: "follow-up".into(),
            source_id: "worker".into(),
            kind: crate::context::AgentMessageKind::Report,
            payload: OpaquePayload::text("done"),
            context: vec![ContextContent::Text {
                text: r#"{"event":"done"}"#.into(),
            }],
        })
        .await
        .unwrap();
    // Delivery does not depend on when the producer gets around to releasing its lease.
    let next = next_step(&mut steps).await;
    let events = reports(&next.request.context);
    assert_eq!(events.len(), 2);
    assert_eq!(events[0]["id"], "task:submit");
    assert_eq!(events[1]["event"], "done");
    drop(lease);
    next.respond.send(vec![]).unwrap();
    assert_eq!(complete(running).await.model_steps, 2);
    thread.close().await.unwrap();
}

#[tokio::test(start_paused = true)]
async fn releasing_exact_receipt_lease_alone_wakes_even_with_another_lease() {
    let (thread, mut steps) = model_thread();
    let unrelated = thread.acquire_wake_lease("same-label").unwrap();
    let lease = thread.acquire_wake_lease("same-label").unwrap();
    let running = submit_receipt(&thread, &mut steps, lease.ticket()).await;
    assert_no_step(&mut steps);
    lease.release();
    let next = next_step(&mut steps).await;
    assert_eq!(reports(&next.request.context)[0]["id"], "task:submit");
    drop(unrelated);
    next.respond.send(vec![]).unwrap();
    assert_eq!(complete(running).await.model_steps, 2);
    thread.close().await.unwrap();
}

#[tokio::test(start_paused = true)]
async fn a_foreign_ticket_cannot_hide_a_receipt() {
    let (thread, mut steps) = model_thread();
    let (other, _) = model_thread();
    let own = thread.acquire_wake_lease("worker").unwrap();
    let foreign = other.acquire_wake_lease("worker").unwrap();
    let running = submit_receipt(&thread, &mut steps, foreign.ticket()).await;
    let next = next_step(&mut steps).await;
    assert_eq!(reports(&next.request.context)[0]["id"], "task:submit");
    drop((own, foreign));
    next.respond.send(vec![]).unwrap();
    assert_eq!(complete(running).await.model_steps, 2);
    thread.close().await.unwrap();
    other.close().await.unwrap();
}

#[tokio::test]
async fn wake_lease_transition_while_owner_parked_notifies_delivery_subscription() {
    let (thread, _steps) = model_thread();
    // Let Owner park inside `pump_one` before acquiring/releasing the wake lease.
    tokio::time::sleep(Duration::from_millis(20)).await;
    let mut delivery = thread.subscribe_delivery();
    let lease = thread.acquire_wake_lease("parked-observer").unwrap();
    tokio::time::timeout(Duration::from_secs(1), delivery.changed())
        .await
        .expect("acquiring a wake lease while owner is parked must advance delivery frontier")
        .unwrap();
    drop(lease);
    tokio::time::timeout(Duration::from_secs(1), delivery.changed())
        .await
        .expect("dropping a wake lease while owner is parked must advance delivery frontier")
        .unwrap();
    thread.close().await.unwrap();
}

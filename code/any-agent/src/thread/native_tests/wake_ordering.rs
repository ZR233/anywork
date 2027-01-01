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

fn steer_input(id: &str) -> input::ThreadInput {
    input::ThreadInput {
        id: id.into(),
        purpose: input::InputPurpose::Message,
        payload: OpaquePayload::text(id),
        context: vec![ContextContent::Text { text: id.into() }],
    }
}

fn report_message(id: &str) -> inbox::ThreadMessage {
    inbox::ThreadMessage {
        id: id.into(),
        source_id: "worker".into(),
        kind: crate::context::AgentMessageKind::Report,
        payload: OpaquePayload::text(id),
        context: vec![ContextContent::Text {
            text: json!({"event": id}).to_string().into(),
        }],
    }
}

fn user_occurrences(context: &ContextSnapshot, id: &str) -> usize {
    context
        .records
        .iter()
        .filter(|record| {
            record.source == ContextSource::User
                && record.id == input::immediate_context_record_id(id)
        })
        .count()
}

#[tokio::test(start_paused = true)]
async fn user_input_bypasses_long_wait_lease_and_program_without_replaying_old_wakes() {
    let (thread, mut steps) = model_thread();
    let started = CancellationToken::new();
    let finish = CancellationToken::new();
    install(
        &thread,
        {
            let started = started.clone();
            let finish = finish.clone();
            move |_, _| {
                let started = started.clone();
                let finish = finish.clone();
                async move {
                    started.cancel();
                    finish.cancelled().await;
                    Ok(ToolOutput::json(
                        json!({"output":"late-result","error":null}),
                    ))
                }
            }
        },
        vec![],
    )
    .await;
    let lease = thread.acquire_wake_lease("independent").unwrap();
    let running = run(&thread);
    // One response both accepts the Program and registers the long wait timer. Each call answers
    // only itself with a passive receipt and the Program stays an active wake source, so the Turn
    // parks instead of opening another Step.
    next_step(&mut steps)
        .await
        .respond
        .send(vec![
            call(
                "held",
                "run_code",
                json!({"code":"hold", "wakeIntervalMs":-1}),
            ),
            call("long-wait", "wait", json!({"delayMs":600_000})),
        ])
        .unwrap();
    started.cancelled().await;
    waiting(&thread).await;
    assert_no_step(&mut steps);

    let before = tokio::time::Instant::now();
    thread
        .submit_input(steer_input("wake-now"), None)
        .await
        .unwrap();
    let next = next_step(&mut steps).await;
    assert_eq!(
        tokio::time::Instant::now(),
        before,
        "user input must not wait for the 600-second timer"
    );
    assert_eq!(user_occurrences(&next.request.context, "wake-now"), 1);
    assert!(!finish.is_cancelled());
    assert!(
        reports(&next.request.context)
            .iter()
            .all(|r| r["event"] != "timer_fired")
    );

    finish.cancel();
    observe(&thread, |s| task_is_terminal(s, "task:held")).await;
    next.respond.send(vec![]).unwrap();
    let late = next_step(&mut steps).await;
    assert_eq!(
        reports(&late.request.context)
            .iter()
            .filter(|r| { r["event"] == "task_completed" && r["id"] == "task:held" })
            .count(),
        1
    );
    assert_eq!(user_occurrences(&late.request.context, "wake-now"), 1);
    drop(lease);
    late.respond.send(vec![]).unwrap();
    assert_eq!(complete(running).await.model_steps, 3);
    let snapshot = thread.snapshot();
    let completed_sequence = snapshot.consumed_messages;
    tokio::time::advance(Duration::from_secs(600)).await;
    // A reliable round trip observes the owner after the obsolete deadline, not just the channel.
    thread
        .send_message(report_message("after-old-deadline"))
        .await
        .unwrap();
    assert_eq!(thread.snapshot().consumed_messages, completed_sequence);
    assert_no_step(&mut steps);
    thread.close().await.unwrap();
}

#[tokio::test(start_paused = true)]
async fn progress_ticks_and_agent_reports_do_not_cancel_sampling_but_user_input_does() {
    let (thread, mut steps) = model_thread();
    let started = CancellationToken::new();
    let finish = CancellationToken::new();
    install(
        &thread,
        {
            let started = started.clone();
            let finish = finish.clone();
            move |_, _| {
                let started = started.clone();
                let finish = finish.clone();
                async move {
                    started.cancel();
                    finish.cancelled().await;
                    Ok(ToolOutput::json(json!({"output":"done","error":null})))
                }
            }
        },
        vec![],
    )
    .await;
    let lease = thread.acquire_wake_lease("keep-open").unwrap();
    let running = run(&thread);
    next_step(&mut steps)
        .await
        .respond
        .send(vec![call(
            "ticker",
            "run_code",
            json!({"code":"hold", "wakeIntervalMs":1000}),
        )])
        .unwrap();
    started.cancelled().await;
    // An accepted Program answers only its own call passively: no Step until a real wake.
    assert_no_step(&mut steps);
    // The registered periodic wake delivers its task_tick through the Inbox and opens the Step.
    tokio::time::advance(Duration::from_secs(1)).await;
    let sampling = next_step(&mut steps).await;
    let tick = reports(&sampling.request.context)
        .into_iter()
        .find(|r| r["event"] == "task_tick" && r["id"] == "task:ticker")
        .expect("the registered periodic tick reaches the next Step through the Inbox");
    assert_eq!(tick["reason"], "periodic");
    let stream = sampling.request.stream.as_ref().unwrap();
    // Publish all replacements without an await, so this current-thread owner sees the latest cut.
    for version in 1..=1000 {
        stream.publish(crate::model::ModelProgress::new(version, vec![]));
    }
    observe(&thread, |s| {
        s.model_progress
            .as_ref()
            .is_some_and(|p| p.progress.version() == 1000)
    })
    .await;
    for _ in 0..64 {
        stream.publish(crate::model::ModelProgress::new(1000, vec![]));
    }
    thread
        .send_message_wake_if_active(report_message("passive-agent-report"))
        .await
        .unwrap();
    // Progress and a passive report only update observation facts: the next tick is recorded in
    // the Inbox, while the sampling stays neither cancelled nor joined by another Step.
    tokio::time::advance(Duration::from_secs(1)).await;
    observe(&thread, |s| s.inbox.iter().any(|r| r.is_program_tick())).await;
    assert!(!sampling.request.cancellation.is_cancelled());
    assert_no_step(&mut steps);

    thread
        .submit_input(steer_input("actual-steer"), None)
        .await
        .unwrap();
    let replacement = next_step(&mut steps).await;
    assert!(sampling.request.cancellation.is_cancelled());
    assert_eq!(replacement.request.turn_id, sampling.request.turn_id);
    assert_eq!(
        user_occurrences(&replacement.request.context, "actual-steer"),
        1
    );
    assert_eq!(
        reports(&replacement.request.context)
            .iter()
            .filter(|r| r["event"] == "passive-agent-report")
            .count(),
        1
    );
    finish.cancel();
    observe(&thread, |s| task_is_terminal(s, "task:ticker")).await;
    assert!(
        !replacement.request.cancellation.is_cancelled(),
        "a background result must not interrupt the replacement"
    );
    replacement.respond.send(vec![]).unwrap();
    let terminal = next_step(&mut steps).await;
    drop(lease);
    terminal.respond.send(vec![]).unwrap();
    assert_eq!(complete(running).await.model_steps, 4);
    assert_no_step(&mut steps);
    thread.close().await.unwrap();
}

#[tokio::test(start_paused = true)]
async fn connection_events_and_content_do_not_block_request_interruption() {
    use crate::model::{ModelConnectionEventKind, ModelConnectionFact};
    for content_kind in ["none", "completed", "started", "parts"] {
        let (thread, mut steps) = model_thread();
        install_idle_controls(&thread).await;
        let running = run(&thread);
        let sampling = next_step(&mut steps).await;
        let stream = sampling.request.stream.as_ref().unwrap();
        for kind in [
            ModelConnectionEventKind::Disconnected,
            ModelConnectionEventKind::Reconnected,
        ] {
            stream
                .connection(
                    ModelConnectionFact {
                        generation: 0,
                        incident_id: 1,
                        kind,
                        transport: "websocket".into(),
                        fallback_transport: None,
                        retry: 1,
                        max_retries: 2,
                        recoverable: true,
                        reason_kind: None,
                        reason: None,
                        duration_ms: None,
                    },
                    None,
                )
                .await
                .unwrap();
        }
        match content_kind {
            "completed" => stream
                .submit(
                    0,
                    "visible-member".into(),
                    OpaquePayload::text("content"),
                    None,
                )
                .await
                .unwrap(),
            "started" => stream
                .start(
                    0,
                    crate::model::ObservedPartIdentity::Aggregate {
                        channel: crate::model::AggregateChannel::Text,
                    },
                    None,
                )
                .await
                .unwrap(),
            "parts" => {
                let part = crate::model::ObservedPart::new(
                    crate::model::ObservedPartIdentity::Aggregate {
                        channel: crate::model::AggregateChannel::Reasoning,
                    },
                )
                .appended("reasoning");
                stream.publish(crate::model::ModelProgress::new(1, vec![part]));
                observe(&thread, |s| {
                    s.model_progress
                        .as_ref()
                        .is_some_and(|p| !p.progress.parts().is_empty())
                })
                .await;
            }
            "none" => (),
            _ => unreachable!(),
        }
        thread
            .submit_input(steer_input("after-connection"), None)
            .await
            .unwrap();
        let next = next_step(&mut steps).await;
        assert!(sampling.request.cancellation.is_cancelled());
        assert_eq!(next.request.turn_id, sampling.request.turn_id);
        assert_eq!(
            user_occurrences(&next.request.context, "after-connection"),
            1
        );
        next.respond.send(vec![]).unwrap();
        assert_eq!(complete(running).await.model_steps, 2);
        let effects = thread.effects().await.unwrap();
        assert_eq!(
            effects
                .iter()
                .flat_map(|e| e.model_connection_events.iter())
                .count(),
            2
        );
        assert_eq!(
            effects.iter().flat_map(|e| e.model_members.iter()).count(),
            usize::from(content_kind == "completed")
        );
        assert_eq!(
            effects
                .iter()
                .flat_map(|e| e.model_member_starts.iter())
                .count(),
            usize::from(content_kind == "started")
        );
        thread.close().await.unwrap();
    }
}

#[tokio::test(start_paused = true)]
async fn already_ready_primary_is_settled_before_a_simultaneously_queued_user_command() {
    let (thread, mut steps) = model_thread();
    install_idle_controls(&thread).await;
    let running = run(&thread);
    let primary = next_step(&mut steps).await;
    let cancellation = primary.request.cancellation.clone();
    // No await between these two operations: both are ready when Owner next runs.
    primary.respond.send(vec![]).unwrap();
    let (reply, receipt) = oneshot::channel();
    thread
        .commands
        .send(
            UserCommand::SubmitInput(steer_input("after-ready-primary"), None, Vec::new(), reply)
                .into(),
        )
        .unwrap();
    receipt.await.unwrap().unwrap();
    let next = next_step(&mut steps).await;
    assert!(!cancellation.is_cancelled());
    assert_eq!(
        user_occurrences(&next.request.context, "after-ready-primary"),
        1
    );
    let snapshot = thread.snapshot();
    assert_eq!(snapshot.attempts[0].status, AttemptStatus::Committed);
    assert_eq!(snapshot.turns.len(), 1);
    next.respond.send(vec![]).unwrap();
    assert_eq!(complete(running).await.model_steps, 2);
    assert_no_step(&mut steps);
    thread.close().await.unwrap();
}

#[tokio::test(start_paused = true)]
async fn primary_terminal_drains_member_enqueued_before_its_completion_exactly_once() {
    use futures::FutureExt;
    let (thread, mut steps) = model_thread();
    install_idle_controls(&thread).await;
    let running = run(&thread);
    let primary = next_step(&mut steps).await;
    let stream = primary.request.stream.as_ref().unwrap().clone();
    // Poll until the reliable member is in its capacity-one mailbox, without waiting for its ACK.
    assert!(
        stream
            .submit(
                0,
                "terminal-member".into(),
                OpaquePayload::text("kept"),
                None
            )
            .now_or_never()
            .is_none()
    );
    primary.respond.send(vec![]).unwrap();
    assert_eq!(complete(running).await.model_steps, 1);
    let effects = thread.effects().await.unwrap();
    let members = effects
        .iter()
        .flat_map(|effect| effect.model_members.iter())
        .collect::<Vec<_>>();
    assert_eq!(members.len(), 1);
    assert_eq!(members[0].member_id, "terminal-member");
    assert_eq!(members[0].payload.content(), "kept");
    assert_no_step(&mut steps);
    thread.close().await.unwrap();
}

#[tokio::test(start_paused = true)]
async fn stop_and_close_race_does_not_convert_real_cancellation_into_steer() {
    let (thread, mut steps) = model_thread();
    install_idle_controls(&thread).await;
    let running = run(&thread);
    let sampling = next_step(&mut steps).await;
    assert!(thread.interrupt());
    thread.close().await.unwrap();
    assert!(sampling.request.cancellation.is_cancelled());
    let result = running.await.unwrap();
    assert!(matches!(result, Err(ThreadError::Cancelled)));
    assert_eq!(thread.snapshot().lifecycle, ThreadLifecycle::Closed);
    assert_no_step(&mut steps);
}

#[tokio::test(start_paused = true)]
async fn continuous_refill_does_not_starve_advance_or_ready_background_work() {
    let (thread, mut steps) = model_thread();
    let started = CancellationToken::new();
    let release = CancellationToken::new();
    let (nested_started, mut nested_started_rx) = mpsc::unbounded_channel();
    let (nested_leases, mut nested_lease_rx) = mpsc::unbounded_channel();
    let nested = DeferredLease {
        host: thread.clone(),
        started: nested_started,
        leases: nested_leases,
    };
    install(
        &thread,
        {
            let started = started.clone();
            let release = release.clone();
            move |input, context| {
                let started = started.clone();
                let release = release.clone();
                async move {
                    let input: Value = serde_json::from_str(input.content()).unwrap();
                    if input["code"] == "slow" {
                        started.cancel();
                        release.cancelled().await;
                    }
                    if input["code"] == "fast-a" {
                        context
                            .tasks
                            .expect("Program task access")
                            .call_nested(
                                "deferred_tool".into(),
                                OpaquePayload::text("mid-batch registration"),
                                CancellationToken::new(),
                            )
                            .await
                            .map_err(ToolError::new)?;
                    }
                    Ok(ToolOutput::json(
                        json!({"output":input["code"],"error":null}),
                    ))
                }
            }
        },
        vec![nested.registration()],
    )
    .await;
    let lease = thread.acquire_wake_lease("refill").unwrap();
    let running = run(&thread);
    let first = step_request(&mut steps).await;
    let stream = first.request.stream.as_ref().unwrap().clone();
    let stop = CancellationToken::new();
    let (filled, full) = oneshot::channel();
    // This producer remains alive until an actual next execute proves advance has run.
    let producer = tokio::spawn({
        let events = thread.commands.clone();
        let stop = stop.clone();
        async move {
            let mut count = 0_usize;
            for _ in 0..128 {
                events
                    .send(LoopEvent::RuntimeAuthorizationChanged.into())
                    .unwrap();
                count += 1;
            }
            filled.send(()).unwrap();
            loop {
                tokio::select! {
                    biased;
                    () = stop.cancelled() => break,
                    result = async {
                        events.send(LoopEvent::RuntimeAuthorizationChanged.into()).unwrap();
                        tokio::task::yield_now().await;
                    } => result,
                }
                count += 1;
                stream.publish(crate::model::ModelProgress::new(count as u64, vec![]));
            }
            count
        }
    });
    full.await.unwrap();
    first
        .respond
        .send(vec![
            call(
                "fast-a",
                "run_code",
                json!({"code":"fast-a", "wakeIntervalMs":-1}),
            ),
            call(
                "slow",
                "run_code",
                json!({"code":"slow", "wakeIntervalMs":1000}),
            ),
            call(
                "fast-b",
                "run_code",
                json!({"code":"fast-b", "wakeIntervalMs":-1}),
            ),
        ])
        .unwrap();
    started.cancelled().await;
    let advanced = step_request(&mut steps).await;
    assert!(
        !stop.is_cancelled(),
        "advance must precede producer shutdown"
    );
    assert!(!producer.is_finished());
    assert!(
        !release.is_cancelled(),
        "pending background work cannot block advance"
    );
    observe(&thread, |s| {
        ["task:fast-a", "task:fast-b"]
            .iter()
            .all(|id| task_is_terminal(s, id))
    })
    .await;
    nested_started_rx.recv().await.unwrap();
    let nested_lease = nested_lease_rx.recv().await.unwrap();
    assert!(
        !producer.is_finished(),
        "a task registered during dispatch must run before the refill stops"
    );
    tokio::time::advance(Duration::from_secs(1)).await;
    observe(&thread, |s| {
        s.inbox.iter().any(|record| record.is_program_tick())
    })
    .await;
    assert!(
        !producer.is_finished(),
        "background and timer progress must also precede producer shutdown"
    );
    assert!(!advanced.request.cancellation.is_cancelled());
    stop.cancel();
    assert!(
        producer.await.unwrap() > 128,
        "producer must have continued after the initial backlog"
    );
    release.cancel();
    observe(&thread, |s| {
        ["task:fast-a", "task:fast-b", "task:slow"]
            .iter()
            .all(|id| task_is_terminal(s, id))
    })
    .await;
    advanced.respond.send(vec![]).unwrap();
    // Immediate completions may land in different bounded batches; keep servicing until parked.
    answer_until_parked(&thread, &mut steps).await;
    let effects = thread.effects().await.unwrap();
    for id in ["task:fast-a", "task:fast-b", "task:slow"] {
        assert_eq!(
            effects
                .iter()
                .flat_map(|effect| effect.tasks.iter())
                .filter(|task| task.id == id && task.status.is_terminal())
                .count(),
            1
        );
    }
    drop((lease, nested_lease));
    complete(running).await;
    thread.close().await.unwrap();
}

fn task_is_terminal(snapshot: &ThreadSnapshot, id: &str) -> bool {
    snapshot
        .tasks
        .get(id)
        .is_some_and(|task| task.status.is_terminal())
        || snapshot
            .terminal_tasks
            .iter()
            .any(|task| task.id == id && task.status.is_terminal())
}

#[tokio::test(start_paused = true)]
async fn bounded_business_commands_do_not_starve_native_progress() {
    let (thread, mut steps) = model_thread();
    let started = CancellationToken::new();
    let release = CancellationToken::new();
    install(
        &thread,
        {
            let started = started.clone();
            let release = release.clone();
            move |input, _| {
                let started = started.clone();
                let release = release.clone();
                async move {
                    let input: Value = serde_json::from_str(input.content()).unwrap();
                    if input["code"] == "slow" {
                        started.cancel();
                        release.cancelled().await;
                    }
                    Ok(ToolOutput::json(
                        json!({"output": input["code"], "error": null}),
                    ))
                }
            }
        },
        vec![],
    )
    .await;
    let lease = thread.acquire_wake_lease("bounded").unwrap();
    let running = run(&thread);
    let first = step_request(&mut steps).await;
    let stream = first.request.stream.as_ref().unwrap().clone();
    let stop = CancellationToken::new();
    let (filled, full) = oneshot::channel();

    // A bounded-rate producer: one business command in flight at a time, plus a high-frequency
    // progress watch that never enters the business queue.
    let producer = tokio::spawn({
        let commands = thread.commands.clone();
        let stop = stop.clone();
        let stream = stream.clone();
        async move {
            let mut count = 0_u64;
            for _ in 0..8 {
                let (reply, receipt) = oneshot::channel();
                commands
                    .send(LoopEvent::RetryToolCleanup(reply).into())
                    .unwrap();
                receipt.await.unwrap().unwrap();
                count += 1;
                stream.publish(crate::model::ModelProgress::new(count, vec![]));
            }
            filled.send(()).unwrap();
            loop {
                tokio::select! {
                    biased;
                    () = stop.cancelled() => break,
                    () = async {
                        let (reply, receipt) = oneshot::channel();
                        commands
                            .send(LoopEvent::RetryToolCleanup(reply).into())
                            .unwrap();
                        receipt.await.unwrap().unwrap();
                        tokio::task::yield_now().await;
                    } => {}
                }
                count += 1;
                stream.publish(crate::model::ModelProgress::new(count, vec![]));
            }
            count
        }
    });
    full.await.unwrap();
    first
        .respond
        .send(vec![
            call(
                "fast",
                "run_code",
                json!({"code":"fast", "wakeIntervalMs":-1}),
            ),
            call(
                "slow",
                "run_code",
                json!({"code":"slow", "wakeIntervalMs":1000}),
            ),
        ])
        .unwrap();
    started.cancelled().await;
    let advanced = step_request(&mut steps).await;
    assert!(
        !stop.is_cancelled(),
        "advance must precede producer shutdown"
    );
    assert!(!producer.is_finished());
    assert!(
        !release.is_cancelled(),
        "pending background work cannot block advance"
    );
    observe(&thread, |s| task_is_terminal(s, "task:fast")).await;
    tokio::time::advance(Duration::from_secs(1)).await;
    observe(&thread, |s| {
        s.inbox.iter().any(|record| record.is_program_tick())
    })
    .await;
    assert!(
        !producer.is_finished(),
        "background and timer progress must also precede producer shutdown"
    );
    assert!(!advanced.request.cancellation.is_cancelled());
    stop.cancel();
    assert!(
        producer.await.unwrap() > 8,
        "the producer must have continued after the initial backlog"
    );
    release.cancel();
    observe(&thread, |s| task_is_terminal(s, "task:slow")).await;
    advanced.respond.send(vec![]).unwrap();
    answer_until_parked(&thread, &mut steps).await;
    let effects = thread.effects().await.unwrap();
    for id in ["task:fast", "task:slow"] {
        assert_eq!(
            effects
                .iter()
                .flat_map(|effect| effect.tasks.iter())
                .filter(|task| task.id == id && task.status.is_terminal())
                .count(),
            1
        );
    }
    drop(lease);
    complete(running).await;
    thread.close().await.unwrap();
}

#[tokio::test(start_paused = true)]
async fn native_events_alone_wake_a_parked_owner_when_the_business_queue_is_empty() {
    let (thread, mut steps) = model_thread();
    install_idle_controls(&thread).await;
    let lease = thread.acquire_wake_lease("native-only").unwrap();
    let running = run(&thread);
    let sampling = next_step(&mut steps).await;
    let stream = sampling.request.stream.as_ref().unwrap().clone();
    assert_no_step(&mut steps);

    // No command is ever enqueued: a pure progress watch must still reach the parked Owner.
    stream.publish(crate::model::ModelProgress::new(7, vec![]));
    observe(&thread, |s| {
        s.model_progress
            .as_ref()
            .is_some_and(|progress| progress.progress.version() == 7)
    })
    .await;
    assert!(!sampling.request.cancellation.is_cancelled());
    assert_no_step(&mut steps);

    // A completed primary is a native event as well and settles without any queued command.
    drop(lease);
    sampling.respond.send(vec![]).unwrap();
    assert_eq!(complete(running).await.model_steps, 1);
    assert_no_step(&mut steps);
    thread.close().await.unwrap();
}

#[tokio::test(start_paused = true)]
async fn a_direct_stop_settles_the_turn_without_any_queued_command() {
    let (thread, mut steps) = model_thread();
    install_idle_controls(&thread).await;
    let running = run(&thread);
    let sampling = next_step(&mut steps).await;
    assert_no_step(&mut steps);

    // The cancellation token is a native wake source: nothing is enqueued for it.
    assert!(thread.interrupt());
    let result = tokio::time::timeout(Duration::from_secs(1), running)
        .await
        .expect("a direct stop must settle the Turn")
        .unwrap();
    assert!(matches!(result, Err(ThreadError::Cancelled)));
    assert!(sampling.request.cancellation.is_cancelled());
    assert_no_step(&mut steps);
    thread.close().await.unwrap();
}

#[tokio::test(start_paused = true)]
async fn a_stale_targeted_stop_does_not_touch_a_newer_turn() {
    let (thread, mut steps) = model_thread();
    install_idle_controls(&thread).await;

    let first = run_with_limit(&thread, "old-turn", ModelStepLimit::Unlimited);
    next_step(&mut steps).await.respond.send(vec![]).unwrap();
    assert_eq!(complete(first).await.model_steps, 1);

    let second = run_with_limit(&thread, "new-turn", ModelStepLimit::Unlimited);
    let fresh = next_step(&mut steps).await;

    // The stop still names the already settled Turn, so it must not reach the newer one.
    assert!(matches!(
        thread.interrupt_turn(Some("old-turn".into())).await,
        Err(ThreadError::InvalidIdentity)
    ));
    assert!(!fresh.request.cancellation.is_cancelled());
    fresh.respond.send(vec![]).unwrap();
    assert_eq!(complete(second).await.model_steps, 1);
    assert_no_step(&mut steps);
    thread.close().await.unwrap();
}

#[tokio::test(start_paused = true)]
async fn background_program_keeps_the_same_turn_waiting_twenty_minutes_without_new_requests() {
    let (thread, mut steps) = model_thread();
    let started = CancellationToken::new();
    let finish = CancellationToken::new();
    install(
        &thread,
        {
            let started = started.clone();
            let finish = finish.clone();
            move |_, _| {
                let started = started.clone();
                let finish = finish.clone();
                async move {
                    started.cancel();
                    finish.cancelled().await;
                    Ok(ToolOutput::json(json!({"output": "held", "error": null})))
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
        .send(vec![call(
            "hold",
            "run_code",
            json!({"code": "hold", "wakeIntervalMs": -1}),
        )])
        .unwrap();
    started.cancelled().await;
    // No `wait` call, no `task` poll and no Program wake interval: only the running Program itself,
    // whose body can still acquire a wake lease, holds this Turn open.
    let parked = answer_until_parked(&thread, &mut steps).await;
    let execution = parked.execution.clone().expect("the parked execution");
    assert_eq!(execution.phase, ExecutionPhase::Waiting);
    assert_eq!(
        execution.turn_id.as_deref(),
        Some("turn"),
        "automatic waiting stays inside the same Turn"
    );
    let requests = parked.attempts.len();
    assert_eq!(parked.wake_messages_through, parked.consumed_messages);
    assert!(!parked.inbox.iter().any(|record| record.is_program_tick()));

    tokio::time::advance(Duration::from_secs(1_200)).await;

    assert_no_step(&mut steps);
    let after = thread.snapshot();
    let execution = after.execution.clone().expect("the parked execution");
    assert_eq!(execution.phase, ExecutionPhase::Waiting);
    assert_eq!(execution.turn_id.as_deref(), Some("turn"));
    assert_eq!(
        after.attempts.len(),
        requests,
        "twenty minutes of virtual time must add no model request"
    );
    assert_eq!(after.consumed_messages, parked.consumed_messages);
    assert_eq!(after.inbox.len(), parked.inbox.len());
    assert!(
        !finish.is_cancelled(),
        "the background Program is still running after twenty minutes"
    );

    finish.cancel();
    observe(&thread, |snapshot| task_is_terminal(snapshot, "task:hold")).await;
    let terminal = next_step(&mut steps).await;
    let events = reports(&terminal.request.context);
    assert_eq!(events.len(), 1);
    assert_eq!(events[0]["id"], "task:hold");
    terminal.respond.send(vec![]).unwrap();
    let completion = complete(running).await;
    assert_eq!(completion.model_steps as usize, requests + 1);
    assert_no_step(&mut steps);
    thread.close().await.unwrap();
}

#[tokio::test(start_paused = true)]
async fn a_pre_take_barrier_lets_two_user_inputs_share_one_step_of_the_parked_turn() {
    let (thread, mut steps) = model_thread();
    let started = CancellationToken::new();
    let finish = CancellationToken::new();
    install(
        &thread,
        {
            let started = started.clone();
            let finish = finish.clone();
            move |_, _| {
                let started = started.clone();
                let finish = finish.clone();
                async move {
                    started.cancel();
                    finish.cancelled().await;
                    Ok(ToolOutput::json(json!({"output": "held", "error": null})))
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
        .send(vec![call(
            "hold",
            "run_code",
            json!({"code": "hold", "wakeIntervalMs": -1}),
        )])
        .unwrap();
    started.cancelled().await;
    let parked = answer_until_parked(&thread, &mut steps).await;
    let requests = parked.attempts.len();
    assert_eq!(
        parked.execution.clone().expect("parked").turn_id.as_deref(),
        Some("turn")
    );

    // Both inputs are queued while the Owner is parked before its batch swap, so one batch takes
    // them together and one snapshot holds both of them before any step consumes either.
    thread.commands.control().park_before_take();
    thread.commands.control().park_after_apply(2);
    let (first_reply, first_receipt) = oneshot::channel();
    thread
        .commands
        .send(
            UserCommand::SubmitInput(steer_input("queued-a"), None, Vec::new(), first_reply).into(),
        )
        .unwrap();
    let (second_reply, second_receipt) = oneshot::channel();
    thread
        .commands
        .send(
            UserCommand::SubmitInput(steer_input("queued-b"), None, Vec::new(), second_reply)
                .into(),
        )
        .unwrap();
    thread.commands.control().release_before_take();
    thread.commands.control().wait_after_apply_parked().await;
    let pending = thread.snapshot();
    assert_eq!(
        pending
            .inputs
            .iter()
            .map(|record| record.input.id.as_str())
            .collect::<Vec<_>>(),
        ["queued-a", "queued-b"],
        "the pre-take barrier holds both inputs in one snapshot"
    );
    assert!(
        pending
            .inputs
            .iter()
            .all(|record| record.state == input::InputState::Pending)
    );
    let released = tokio::time::Instant::now();
    thread.commands.control().release_after_apply();
    let shared = next_step(&mut steps).await;
    assert_eq!(
        tokio::time::Instant::now(),
        released,
        "the queued inputs need neither a timer nor a poll"
    );
    assert_eq!(shared.request.turn_id, "turn");
    assert_eq!(user_occurrences(&shared.request.context, "queued-a"), 1);
    assert_eq!(user_occurrences(&shared.request.context, "queued-b"), 1);
    assert!(reports(&shared.request.context).is_empty());
    assert!(
        !finish.is_cancelled(),
        "a user insert never cancels the background Program"
    );
    assert_no_step(&mut steps);
    let _ = first_receipt.await.unwrap().unwrap();
    let _ = second_receipt.await.unwrap().unwrap();

    shared.respond.send(vec![]).unwrap();
    let parked_again = waiting(&thread).await;
    let execution = parked_again.execution.clone().expect("parked");
    assert_eq!(execution.phase, ExecutionPhase::Waiting);
    assert_eq!(execution.turn_id.as_deref(), Some("turn"));
    assert_eq!(
        parked_again.attempts.len(),
        requests + 1,
        "one request delivered both inputs instead of one request each"
    );

    finish.cancel();
    observe(&thread, |snapshot| task_is_terminal(snapshot, "task:hold")).await;
    let terminal = next_step(&mut steps).await;
    assert_eq!(
        reports(&terminal.request.context)
            .iter()
            .map(|event| event["id"].as_str().unwrap())
            .collect::<Vec<_>>(),
        ["task:hold"]
    );
    terminal.respond.send(vec![]).unwrap();
    let completion = complete(running).await;
    assert_eq!(completion.model_steps as usize, requests + 2);
    assert_no_step(&mut steps);
    thread.close().await.unwrap();
}

#[tokio::test(start_paused = true)]
async fn a_deferred_receipt_report_waits_for_its_exact_lease_and_ends_without_a_spurious_request() {
    let (thread, mut steps) = model_thread();
    let unrelated = thread.acquire_wake_lease("other-work").unwrap();
    let lease = thread.acquire_wake_lease("worker").unwrap();
    let running = submit_receipt(&thread, &mut steps, lease.ticket()).await;
    // The real report is already accepted and its wake receipt is complete, yet no request starts
    // before the exact lease that owns the follow-up is released.
    assert_eq!(thread.snapshot().wake_messages_through, 1);
    assert_no_step(&mut steps);
    tokio::time::advance(Duration::from_secs(1_200)).await;
    assert_no_step(&mut steps);

    lease.release();
    let woken = next_step(&mut steps).await;
    let events = reports(&woken.request.context);
    assert_eq!(events.len(), 1);
    assert_eq!(events[0]["id"], "task:submit");
    woken.respond.send(vec![]).unwrap();
    // The unrelated lease still keeps the Turn parked after that report was delivered.
    let parked = waiting(&thread).await;
    assert_eq!(
        parked.execution.clone().expect("parked").phase,
        ExecutionPhase::Waiting
    );
    assert_no_step(&mut steps);

    unrelated.release();
    // Nothing else is pending, so the Turn ends naturally instead of asking again.
    assert_eq!(complete(running).await.model_steps, 2);
    assert_no_step(&mut steps);
    thread.close().await.unwrap();
}

#[tokio::test(start_paused = true)]
async fn a_report_before_the_swap_and_an_insert_after_it_share_one_live_step() {
    let (thread, mut steps) = model_thread();
    install_idle_controls(&thread).await;
    let lease = thread.acquire_wake_lease("worker").unwrap();
    let running = run(&thread);
    next_step(&mut steps).await.respond.send(vec![]).unwrap();
    waiting(&thread).await;

    // The Owner parks right after its batch swap: the report below belongs to the swapped batch,
    // while the user insert arrives after that swap and can only enter the next one.
    thread.commands.control().park_after_swap();
    let (report_reply, report_sequence) = oneshot::channel();
    thread
        .commands
        .send(
            LoopEvent::Message(
                report_message("before-swap"),
                inbox::MessageWake::ActiveTurnOnly,
                report_reply,
            )
            .into(),
        )
        .unwrap();
    thread.commands.control().wait_after_swap_parked().await;
    let (insert_reply, insert_receipt) = oneshot::channel();
    thread
        .commands
        .send(
            UserCommand::SubmitInput(steer_input("after-swap"), None, Vec::new(), insert_reply)
                .into(),
        )
        .unwrap();
    assert_eq!(
        thread.commands.pending_len(),
        1,
        "the later insert still waits in the shared buffer while the swapped batch is parked"
    );
    thread.commands.control().release_after_swap();

    let report_sequence = report_sequence.await.unwrap().unwrap();
    let _ = insert_receipt.await.unwrap().unwrap();
    // A request frozen before the insert arrived is replaced by the request that carries it.
    let mut replaced = 0_usize;
    let merged = loop {
        let step = next_step(&mut steps).await;
        assert_eq!(
            reports(&step.request.context),
            [json!({"event": "before-swap"})],
            "the accepted report reaches every request exactly once"
        );
        match user_occurrences(&step.request.context, "after-swap") {
            1 => break step,
            0 => {
                replaced += 1;
                assert!(
                    replaced <= 1,
                    "at most one frozen request predates the insert"
                );
            }
            other => panic!("the insert reached the model {other} times in one request"),
        }
    };
    assert_eq!(merged.request.turn_id, "turn");
    merged.respond.send(vec![]).unwrap();
    let parked = waiting(&thread).await;
    assert!(
        parked.inbox.iter().all(|r| r.message.id != "before-swap"),
        "the merged batch is consumed, so its report waits in no resident queue"
    );

    // A later batch carries only its own news: nothing is replayed and nothing is dropped.
    let later_sequence = thread
        .send_message_wake_if_active(report_message("after-step"))
        .await
        .unwrap();
    assert!(
        later_sequence > report_sequence,
        "acceptance keeps the durable order of the two batches"
    );
    let later = next_step(&mut steps).await;
    // The model context is cumulative: the merged batch stays in it, and the later batch adds its
    // own news exactly once without replaying or dropping anything.
    let events = reports(&later.request.context);
    assert_eq!(
        events.iter().filter(|r| r["event"] == "after-step").count(),
        1,
        "the later batch carries its own report exactly once"
    );
    assert_eq!(
        events
            .iter()
            .filter(|r| r["event"] == "before-swap")
            .count(),
        1,
        "the merged batch stays in the cumulative context once, never replayed"
    );
    assert_eq!(
        user_occurrences(&later.request.context, "after-swap"),
        1,
        "the accepted insert stays in the cumulative context once, never replayed"
    );
    later.respond.send(vec![]).unwrap();
    waiting(&thread).await;

    lease.release();
    let completion = complete(running).await;
    assert_eq!(completion.model_steps as usize, 3 + replaced);
    assert_no_step(&mut steps);
    thread.close().await.unwrap();
}

#[tokio::test(start_paused = true)]
async fn a_passive_report_and_preview_neither_wake_the_parked_turn_nor_preempt_sampling() {
    let (thread, mut steps) = model_thread();
    install_idle_controls(&thread).await;
    let lease = thread.acquire_wake_lease("worker").unwrap();
    let running = run(&thread);
    next_step(&mut steps).await.respond.send(vec![]).unwrap();
    waiting(&thread).await;

    let passive = thread
        .send_message(report_message("passive-report"))
        .await
        .unwrap();
    assert_eq!(passive, 1);
    assert_eq!(
        thread.snapshot().wake_messages_through,
        0,
        "a passive message requests no wake at all"
    );
    assert_eq!(thread.snapshot().inbox.len(), 1);
    assert_no_step(&mut steps);

    // The next real input carries the pending passive report exactly once.
    thread
        .submit_input(steer_input("sampling"), None)
        .await
        .unwrap();
    let sampling = next_step(&mut steps).await;
    assert_eq!(user_occurrences(&sampling.request.context, "sampling"), 1);
    assert_eq!(
        reports(&sampling.request.context),
        [json!({"event": "passive-report"})]
    );
    let stream = sampling.request.stream.as_ref().unwrap().clone();
    stream.publish(crate::model::ModelProgress::new(1, vec![]));
    observe(&thread, |snapshot| {
        snapshot
            .model_progress
            .as_ref()
            .is_some_and(|progress| progress.progress.version() == 1)
    })
    .await;
    thread
        .send_message(report_message("passive-while-sampling"))
        .await
        .unwrap();
    assert!(
        !sampling.request.cancellation.is_cancelled(),
        "a passive preview or report must not preempt sampling"
    );
    assert_no_step(&mut steps);

    sampling.respond.send(vec![]).unwrap();
    let parked = waiting(&thread).await;
    assert_eq!(parked.inbox.len(), 1, "the passive report stays pending");
    let consumed = parked.consumed_messages;
    lease.release();
    let completion = complete(running).await;
    assert_eq!(completion.model_steps, 2);
    let settled = thread.snapshot();
    assert_eq!(
        settled.consumed_messages, consumed,
        "a passive report never becomes a model request of its own"
    );
    assert_eq!(settled.inbox.len(), 1);
    assert_no_step(&mut steps);
    thread.close().await.unwrap();
}

#[tokio::test(start_paused = true)]
async fn stopping_a_turn_parked_on_a_lease_settles_without_a_queued_command() {
    let (thread, mut steps) = model_thread();
    install_idle_controls(&thread).await;
    let lease = thread.acquire_wake_lease("worker").unwrap();
    let running = run(&thread);
    next_step(&mut steps).await.respond.send(vec![]).unwrap();
    let parked = waiting(&thread).await;
    let execution = parked.execution.clone().expect("the parked execution");
    assert_eq!(execution.phase, ExecutionPhase::Waiting);
    assert!(thread.interrupt_execution(execution.id).await.unwrap());
    let outcome = tokio::time::timeout(Duration::from_secs(1), running)
        .await
        .expect("a stop settles a Turn that only waits on a lease")
        .unwrap();
    assert!(matches!(outcome, Err(ThreadError::Cancelled)));
    assert_no_step(&mut steps);
    // Releasing the lease afterwards neither revives the Turn nor asks again.
    lease.release();
    assert_no_step(&mut steps);
    assert_eq!(thread.snapshot().consumed_messages, 0);
    thread.close().await.unwrap();
    assert_eq!(thread.snapshot().lifecycle, ThreadLifecycle::Closed);
}

#[tokio::test(start_paused = true)]
async fn the_last_budgeted_step_leaves_a_pending_report_for_the_next_turn() {
    let (thread, mut steps) = model_thread();
    install_idle_controls(&thread).await;
    let lease = thread.acquire_wake_lease("worker").unwrap();
    let running = run_with_limit(
        &thread,
        "turn",
        ModelStepLimit::Limited(1.try_into().unwrap()),
    );
    let first = next_step(&mut steps).await;
    let sequence = thread
        .send_message_wake_if_active(report_message("after-budget"))
        .await
        .unwrap();
    observe(&thread, |snapshot| {
        snapshot.wake_messages_through >= sequence
    })
    .await;
    assert!(
        !first.request.cancellation.is_cancelled(),
        "a report never preempts the running request"
    );
    first.respond.send(vec![]).unwrap();
    let completion = complete(running).await;
    assert_eq!(completion.model_steps, 1);
    assert_eq!(completion.outcome, TurnOutcome::StepLimit);
    assert_no_step(&mut steps);
    let snapshot = thread.snapshot();
    assert_eq!(snapshot.consumed_messages, 0, "the report stays unread");
    assert_eq!(snapshot.inbox.len(), 1);
    lease.release();
    assert_no_step(&mut steps);
    thread.close().await.unwrap();
}

#[tokio::test(start_paused = true)]
async fn a_released_subtask_lease_ticket_is_not_satisfied_by_a_newer_lease() {
    let (thread, mut steps) = model_thread();
    let stale = thread.acquire_wake_lease("child:worker").unwrap();
    let stale_ticket = stale.ticket();
    stale.release();
    let successor = thread.acquire_wake_lease("child:worker").unwrap();
    assert_ne!(
        successor.ticket(),
        stale_ticket,
        "a successor lease is a different wake source even under the same label"
    );
    let running = submit_receipt(&thread, &mut steps, stale_ticket).await;
    // The stale identity is no longer a live wake source, so its receipt cannot wait on the
    // successor lease.
    let woken = next_step(&mut steps).await;
    let events = reports(&woken.request.context);
    assert_eq!(events.len(), 1);
    assert_eq!(events[0]["id"], "task:submit");
    woken.respond.send(vec![]).unwrap();
    let parked = waiting(&thread).await;
    assert_eq!(
        parked.execution.clone().expect("parked").phase,
        ExecutionPhase::Waiting
    );
    assert_no_step(&mut steps);
    successor.release();
    assert_eq!(complete(running).await.model_steps, 2);
    assert_no_step(&mut steps);
    thread.close().await.unwrap();
}

#[tokio::test(start_paused = true)]
async fn return_control_now_ends_the_turn_while_a_real_program_report_arrives_late() {
    let (thread, mut steps) = model_thread();
    let started = CancellationToken::new();
    let finish = CancellationToken::new();
    install(
        &thread,
        {
            let started = started.clone();
            let finish = finish.clone();
            move |_, _| {
                let started = started.clone();
                let finish = finish.clone();
                async move {
                    started.cancel();
                    finish.cancelled().await;
                    Ok(ToolOutput::json(json!({"output": "late", "error": null})))
                }
            }
        },
        vec![],
    )
    .await;
    let lease = thread.acquire_wake_lease("worker").unwrap();
    let running = run(&thread);
    next_step(&mut steps)
        .await
        .respond
        .send(vec![
            call(
                "hold",
                "run_code",
                json!({"code": "hold", "wakeIntervalMs": -1}),
            ),
            call("done", "return_control_now", json!({})),
        ])
        .unwrap();
    let completion = complete(running).await;
    assert_eq!(completion.model_steps, 1);
    assert!(
        !finish.is_cancelled(),
        "return_control_now ends the Turn without cancelling its background Program"
    );
    assert_no_step(&mut steps);

    // The Program's real terminal report is accepted but stays silent with no active Turn.
    started.cancelled().await;
    finish.cancel();
    observe(&thread, |snapshot| task_is_terminal(snapshot, "task:hold")).await;
    let silent = thread.snapshot();
    assert_eq!(silent.execution, None);
    assert_eq!(silent.consumed_messages, 0);
    assert_eq!(silent.inbox.len(), 1);
    assert_no_step(&mut steps);

    // The next explicit Turn delivers it exactly once.
    let next_turn = run_with_limit(&thread, "turn-2", ModelStepLimit::Unlimited);
    let step = next_step(&mut steps).await;
    let events = reports(&step.request.context);
    assert_eq!(events.len(), 1);
    assert_eq!(events[0]["id"], "task:hold");
    step.respond.send(vec![]).unwrap();
    // The lease kept the first Turn alive across return_control_now; it still parks any Turn that
    // ends its response without tool calls, so the explicit next Turn settles after its release.
    lease.release();
    assert_eq!(complete(next_turn).await.model_steps, 1);
    assert_no_step(&mut steps);
    thread.close().await.unwrap();
}

#[tokio::test(start_paused = true)]
async fn passive_wait_yields_until_its_existing_program_reports() {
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
                    Ok(ToolOutput::json(json!({"output": "finished"})))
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
                "held",
                "run_code",
                json!({"code":"hold","wakeIntervalMs":-1}),
            ),
            call("wait", "wait", json!({})),
        ])
        .unwrap();
    let parked = waiting(&thread).await;
    tokio::time::advance(Duration::from_secs(86_400)).await;
    assert_no_step(&mut steps);
    assert!(!running.is_finished());
    assert_eq!(thread.snapshot().inbox.len(), parked.inbox.len());

    finish.cancel();
    let woken = next_step(&mut steps).await;
    assert_eq!(
        wait_receipt(&woken.request.context, "wait"),
        json!({"status":"waiting"})
    );
    let events = reports(&woken.request.context);
    assert_eq!(events.len(), 1);
    assert_eq!(events[0]["id"], "task:held");
    woken.respond.send(vec![]).unwrap();
    assert_eq!(complete(running).await.model_steps, 2);
    assert_no_step(&mut steps);
    thread.close().await.unwrap();
}

#[tokio::test(start_paused = true)]
async fn passive_wait_pairs_its_receipt_with_a_ready_or_later_child_report() {
    for report_already_ready in [true, false] {
        let (thread, mut steps) = model_thread();
        install_idle_controls(&thread).await;
        let lease = thread.acquire_wake_lease("worker").unwrap();
        let running = run(&thread);
        let first = next_step(&mut steps).await;
        if report_already_ready {
            send_wait_child_report(&thread).await;
        }
        first
            .respond
            .send(vec![call("wait", "wait", json!({}))])
            .unwrap();
        if !report_already_ready {
            waiting(&thread).await;
            assert_no_step(&mut steps);
            send_wait_child_report(&thread).await;
        }
        let woken = next_step(&mut steps).await;
        assert_eq!(
            wait_receipt(&woken.request.context, "wait"),
            json!({"status":"waiting"})
        );
        assert_eq!(
            reports(&woken.request.context),
            [json!({"event":"child-ready"})]
        );
        lease.release();
        woken.respond.send(vec![]).unwrap();
        assert_eq!(complete(running).await.model_steps, 2);
        assert_no_step(&mut steps);
        thread.close().await.unwrap();
    }
}

#[tokio::test(start_paused = true)]
async fn passive_wait_without_a_wake_source_finishes_without_sampling_again() {
    let (thread, mut steps) = model_thread();
    install_idle_controls(&thread).await;
    let running = run(&thread);
    next_step(&mut steps)
        .await
        .respond
        .send(vec![call("wait", "wait", json!({}))])
        .unwrap();
    assert_eq!(complete(running).await.model_steps, 1);
    assert_no_step(&mut steps);
    assert!(thread.snapshot().inbox.is_empty());
    thread.close().await.unwrap();
}

#[tokio::test(start_paused = true)]
async fn passive_wait_on_a_child_can_be_stopped_without_a_later_wake() {
    let (thread, mut steps) = model_thread();
    install_idle_controls(&thread).await;
    let lease = thread.acquire_wake_lease("worker").unwrap();
    let running = run(&thread);
    next_step(&mut steps)
        .await
        .respond
        .send(vec![call("wait", "wait", json!({}))])
        .unwrap();
    let parked = waiting(&thread).await;
    let execution = parked.execution.as_ref().unwrap();
    assert!(
        thread
            .interrupt_execution(execution.id.clone())
            .await
            .unwrap()
    );
    let result = tokio::time::timeout(Duration::from_secs(1), running)
        .await
        .expect("interrupted Turn settles")
        .unwrap();
    assert!(matches!(result, Err(ThreadError::Cancelled)));
    lease.release();
    tokio::time::advance(Duration::from_secs(86_400)).await;
    assert_no_step(&mut steps);
    assert!(thread.snapshot().inbox.is_empty());
    thread.close().await.unwrap();
}

#[tokio::test(start_paused = true)]
async fn wait_rejects_inputs_other_than_the_empty_object_or_a_valid_timer() {
    let (thread, mut steps) = model_thread();
    install_idle_controls(&thread).await;
    let running = run(&thread);
    let rejected = [
        ("reason-only", json!({"reason":"later"})),
        ("null-reason-only", json!({"reason":null})),
        ("null-delay", json!({"delayMs":null})),
        ("unknown", json!({"what":true})),
        ("timer-unknown", json!({"delayMs":1,"what":true})),
        ("array", json!([])),
        ("timer-array", json!([1])),
        ("zero", json!({"delayMs":0})),
        ("above-limit", json!({"delayMs":86_400_001})),
        ("blank-reason", json!({"delayMs":1,"reason":" "})),
    ];
    next_step(&mut steps)
        .await
        .respond
        .send(
            rejected
                .iter()
                .map(|(id, args)| call(id, "wait", args.clone()))
                .collect(),
        )
        .unwrap();
    let correction = next_step(&mut steps).await;
    for (id, _) in rejected {
        let receipt = wait_receipt(&correction.request.context, id);
        assert!(receipt["error"]["code"].is_string(), "{id}: {receipt}");
    }
    assert!(reports(&correction.request.context).is_empty());
    correction.respond.send(vec![]).unwrap();
    assert_eq!(complete(running).await.model_steps, 2);
    assert_no_step(&mut steps);
    thread.close().await.unwrap();
}

fn wait_receipt(context: &ContextSnapshot, id: &str) -> Value {
    let mut paired = context.records.iter().filter(|record| {
        matches!(&record.source, ContextSource::ToolResult { call_id, tool_id }
            if call_id == id && tool_id == "wait")
    });
    let [ContextContent::Text { text }] = paired
        .next()
        .expect("paired wait result")
        .content
        .as_slice()
    else {
        panic!("expected one text result for {id}");
    };
    assert!(paired.next().is_none(), "duplicate wait result for {id}");
    serde_json::from_str(text).unwrap()
}

async fn send_wait_child_report(thread: &AgentHost) {
    thread
        .send_message_and_resume(
            report_message("child-ready"),
            input::InputDriverOptions {
                max_model_steps: ModelStepLimit::Unlimited,
            },
        )
        .await
        .unwrap();
}

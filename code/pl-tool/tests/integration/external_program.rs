use any_agent::{
    context::OpaquePayload,
    control::{discover_tools, task_control},
    thread::{
        AgentHost, JoinCondition, ObservationReason, ObserveRequest, ObserveTarget, SettledTarget,
        ThreadError, external::ExternalProgram, task::TaskStatus,
    },
    tool::{
        ToolOutput,
        opaque::{CallContext, Registration, ToolError, ToolExposure},
    },
};
use pl_agent_tool::{Tool, ToolDefinition, ToolHandle};
use serde_json::json;
use std::{sync::Arc, time::Duration};
use tokio::{sync::Notify, time::Instant};
use tokio_util::sync::CancellationToken;

struct Gate {
    definition: ToolDefinition,
    entered: Arc<Notify>,
    release: Arc<Notify>,
}

impl Tool for Gate {
    type Input = OpaquePayload;
    type Context = CallContext;
    type Output = ToolOutput;
    type Error = ToolError;

    fn definition(&self) -> &ToolDefinition {
        &self.definition
    }

    async fn execute(
        &self,
        _: OpaquePayload,
        context: CallContext,
    ) -> Result<ToolOutput, ToolError> {
        self.entered.notify_one();
        tokio::select! {
            _ = context.cancellation.cancelled() => Err(ToolError::new(ThreadError::Cancelled)),
            _ = self.release.notified() => Ok(ToolOutput::json(json!({"value":"原始结果"}))),
        }
    }
}

fn request(source: &str, key: &str) -> ExternalProgram {
    ExternalProgram {
        input: OpaquePayload::new("text/plain", 1, source).unwrap(),
        client_request_id: Some(key.to_owned()),
        prompt_id: Some("fixture-prompt".into()),
    }
}

fn deadline(ms: u64) -> Instant {
    Instant::now() + Duration::from_millis(ms)
}

fn report(id: &str) -> any_agent::thread::inbox::ThreadMessage {
    any_agent::thread::inbox::ThreadMessage {
        id: id.to_owned(),
        source_id: "sub-agent".into(),
        kind: any_agent::context::AgentMessageKind::Report,
        payload: OpaquePayload::text("report body"),
        context: Vec::new(),
    }
}

fn gate_tool(
    entered: Arc<Notify>,
    release: Arc<Notify>,
) -> anyhow::Result<any_agent::tool::opaque::Registration> {
    let definition = ToolDefinition::json(
        "gate",
        "Wait for the fixture to release this tool call",
        json!({"type":"object","properties":{},"additionalProperties":false}),
    )?;
    Ok(
        Registration::prepare("gate".into(), definition.clone(), false)?
            .attach(ToolHandle::new(Gate {
                definition,
                entered,
                release,
            }))
            .with_exposure(ToolExposure::Program { parallel: false }),
    )
}

async fn register_gate(
    owner: &AgentHost,
    entered: Arc<Notify>,
    release: Arc<Notify>,
) -> anyhow::Result<()> {
    owner
        .register_tools(vec![
            gate_tool(entered, release)?,
            pl_tool::lua::LuaTool::new().registration()?,
            discover_tools::register()?,
        ])
        .await?;
    Ok(())
}

#[tokio::test]
async fn external_program_tick_is_replayed_until_ack_even_after_completion() -> anyhow::Result<()> {
    let owner = AgentHost::start_external("external-test".to_owned())?;
    let entered = Arc::new(Notify::new());
    let release = Arc::new(Notify::new());
    let definition = ToolDefinition::json(
        "gate",
        "Wait for the fixture to release this tool call",
        json!({"type":"object","properties":{},"additionalProperties":false}),
    )?;
    let gate = Registration::prepare("gate".into(), definition.clone(), false)?
        .attach(ToolHandle::new(Gate {
            definition,
            entered: entered.clone(),
            release: release.clone(),
        }))
        .with_exposure(ToolExposure::Program { parallel: false });
    owner
        .register_tools(vec![
            gate,
            pl_tool::lua::LuaTool::new().registration()?,
            discover_tools::register()?,
        ])
        .await?;
    let source = "--! wake_ms=25\nreturn tools.gate({})";
    let observer = CancellationToken::new();
    let (one, repeat) = tokio::join!(
        owner.submit_external(request(source, "same"), observer.clone()),
        owner.submit_external(request(source, "same"), CancellationToken::new()),
    );
    let one = one?;
    assert_eq!(one, repeat?);
    assert_eq!(one.status, TaskStatus::Running);
    assert!(matches!(
        owner
            .submit_external(request("return 1", "same"), CancellationToken::new())
            .await,
        Err(ThreadError::InvalidExternalRequestId)
    ));
    tokio::time::timeout(Duration::from_secs(5), entered.notified()).await?;
    observer.cancel();

    // A tick offered before the nested tool starts is a valid immutable event.
    // Confirm those earlier ticks and keep the first gate tick unacknowledged.
    let mut confirmed = None;
    let tick_deadline = deadline(5000);
    let tick = loop {
        let tick = owner
            .observe_next_event(confirmed.clone(), tick_deadline, CancellationToken::new())
            .await?;
        let event = tick
            .events
            .first()
            .expect("running gate should produce a tick");
        assert_eq!(event["type"], "task_tick");
        assert_eq!(event["id"], one.id);
        if event["activeTools"]
            .as_array()
            .expect("tick has an active tools array")
            .iter()
            .any(|tool| tool["name"] == "gate")
        {
            break tick;
        }
        confirmed = Some(tick.cursor);
    };

    let stopped = CancellationToken::new();
    stopped.cancel();
    assert!(matches!(
        owner
            .observe_next_event(Some(tick.cursor.clone()), deadline(2000), stopped)
            .await,
        Err(ThreadError::Cancelled)
    ));

    release.notify_one();
    owner.wait_task(&one.id, CancellationToken::new()).await?;
    let replay = owner
        .observe_next_event(confirmed, deadline(5000), CancellationToken::new())
        .await?;
    assert_eq!(tick.cursor, replay.cursor);
    assert_eq!(tick.events, replay.events);
    let completion = owner
        .observe_next_event(
            Some(tick.cursor.clone()),
            deadline(5000),
            CancellationToken::new(),
        )
        .await?;
    assert_eq!(completion.events[0]["type"], "task_completed");
    assert_eq!(completion.events[0]["status"], "succeeded");
    assert_eq!(completion.events[0]["id"], one.id);

    let second = AgentHost::start_external("external-second".into())?;
    assert!(matches!(
        second
            .observe_next_event(
                Some(completion.cursor.clone()),
                deadline(50),
                CancellationToken::new()
            )
            .await,
        Err(ThreadError::InvalidEventCursor)
    ));
    second.close().await?;

    let empty = owner
        .observe_next_event(
            Some(completion.cursor.clone()),
            deadline(5),
            CancellationToken::new(),
        )
        .await?;
    assert!(empty.timed_out && empty.events.is_empty());
    assert_eq!(empty.cursor, completion.cursor);
    assert!(matches!(
        owner
            .observe_next_event(Some(tick.cursor), deadline(50), CancellationToken::new())
            .await,
        Err(ThreadError::StaleEventCursor { .. })
    ));
    let page = task_control::execute_external(
        &owner,
        task_control::TaskInput::Read {
            id: one.id,
            cursor: None,
            limit: None,
        },
        None,
        CancellationToken::new(),
    )
    .await?;
    assert!(
        page.data().unwrap()["content"]
            .as_str()
            .unwrap()
            .contains("原始结果")
    );
    let state = owner.snapshot();
    assert!(state.turns.is_empty());
    assert!(state.attempts.is_empty());
    assert!(state.context.records.is_empty());
    owner.close().await?;
    Ok(())
}

#[tokio::test]
async fn a_repeated_request_key_admits_once_and_piggybacks_the_acknowledgement()
-> anyhow::Result<()> {
    let owner = AgentHost::start_external("external-repeat".to_owned())?;
    register_gate(&owner, Arc::new(Notify::new()), Arc::new(Notify::new())).await?;

    // The same key with the same input returns the original task instead of running it twice.
    let first = owner
        .submit_external(request("return 1", "same"), CancellationToken::new())
        .await?;
    let repeat = owner
        .submit_external(request("return 1", "same"), CancellationToken::new())
        .await?;
    assert_eq!(first, repeat);
    // The same key with a different input is refused instead of running a second Program.
    assert!(matches!(
        owner
            .submit_external(request("return 2", "same"), CancellationToken::new())
            .await,
        Err(ThreadError::InvalidExternalRequestId)
    ));
    owner.wait_task(&first.id, CancellationToken::new()).await?;

    // The terminal batch is offered once and replayed unchanged until it is acknowledged.
    let window = deadline(5000);
    let batch = owner
        .observe_next_event(None, window, CancellationToken::new())
        .await?;
    assert_eq!(batch.events.len(), 1);
    assert_eq!(batch.events[0]["type"], "task_completed");
    assert_eq!(batch.events[0]["id"], first.id);
    let replay = owner
        .observe_next_event(None, window, CancellationToken::new())
        .await?;
    assert_eq!(replay.cursor, batch.cursor);
    assert_eq!(replay.events, batch.events);

    // The next submission acknowledges that batch in the same cut, so the confirmed batch is
    // never generated again and the new terminal event is the one that is delivered.
    let second = owner
        .submit_external_with_ack(
            request("return 3", "next"),
            Some(batch.cursor.clone()),
            CancellationToken::new(),
        )
        .await?;
    assert_ne!(second.id, first.id);
    owner
        .wait_task(&second.id, CancellationToken::new())
        .await?;
    let after = owner
        .observe_next_event(None, window, CancellationToken::new())
        .await?;
    assert_ne!(after.cursor, batch.cursor);
    assert_eq!(after.events.len(), 1);
    assert_eq!(after.events[0]["id"], second.id);
    owner.close().await?;
    Ok(())
}

#[tokio::test]
async fn an_observation_deadline_and_a_cancellation_leave_the_program_running() -> anyhow::Result<()>
{
    let owner = AgentHost::start_external("external-deadline".to_owned())?;
    let entered = Arc::new(Notify::new());
    let release = Arc::new(Notify::new());
    register_gate(&owner, entered.clone(), release.clone()).await?;
    let receipt = owner
        .submit_external(
            request("--! wake_ms=-1\nreturn tools.gate({})", "gate"),
            CancellationToken::new(),
        )
        .await?;
    tokio::time::timeout(Duration::from_secs(5), entered.notified()).await?;

    // The nested tool task belongs to the Program, so the host may not observe it on its own.
    let nested = owner
        .snapshot()
        .tasks
        .keys()
        .find(|id| **id != receipt.id)
        .cloned()
        .expect("the running Program owns a nested tool task");
    let nested_request =
        ObserveRequest::new(JoinCondition::Any).with_targets(vec![ObserveTarget::Task(nested)]);
    assert!(matches!(
        owner.check_condition(&nested_request).await,
        Err(ThreadError::UnknownObservationTarget { .. })
    ));

    // The observation deadline ends the observation, not the accepted Program.
    let expired = owner
        .observe_join(
            ObserveRequest::new(JoinCondition::Any)
                .with_targets(vec![ObserveTarget::Task(receipt.id.clone())])
                .with_deadline(Some(deadline(50))),
            CancellationToken::new(),
        )
        .await?;
    assert_eq!(expired.reason, ObservationReason::Deadline);
    assert!(expired.batch.timed_out && expired.batch.events.is_empty());
    assert_eq!(expired.targets.len(), 1);
    assert_eq!(
        expired.targets[0].target,
        ObserveTarget::Task(receipt.id.clone())
    );
    assert_eq!(expired.targets[0].status, Some(TaskStatus::Running));
    // A cancelled observation leaves the accepted Program running too.
    let stopped = CancellationToken::new();
    stopped.cancel();
    assert!(matches!(
        owner
            .observe_next_event(None, deadline(2000), stopped)
            .await,
        Err(ThreadError::Cancelled)
    ));

    release.notify_one();
    owner
        .wait_task(&receipt.id, CancellationToken::new())
        .await?;
    let batch = owner
        .observe_next_event(None, deadline(5000), CancellationToken::new())
        .await?;
    assert_eq!(batch.events.len(), 1);
    assert_eq!(batch.events[0]["type"], "task_completed");
    owner.close().await?;
    Ok(())
}

#[tokio::test]
async fn a_program_that_finished_before_the_check_satisfies_the_join() -> anyhow::Result<()> {
    let owner = AgentHost::start_external("external-join".to_owned())?;
    register_gate(&owner, Arc::new(Notify::new()), Arc::new(Notify::new())).await?;
    let receipt = owner
        .submit_external(request("return 1", "done"), CancellationToken::new())
        .await?;
    owner
        .wait_task(&receipt.id, CancellationToken::new())
        .await?;

    // The target settled before the observation started, so the join holds right away instead of
    // waiting for the next edge.
    let request = ObserveRequest::new(JoinCondition::Any)
        .with_targets(vec![ObserveTarget::Task(receipt.id.clone())]);
    let observation = owner
        .observe_join(request, CancellationToken::new())
        .await?;
    assert!(observation.satisfied);
    assert_eq!(observation.settled.len(), 1);
    assert_eq!(
        observation.settled[0].target,
        ObserveTarget::Task(receipt.id.clone())
    );
    assert_eq!(observation.settled[0].status, TaskStatus::Succeeded);
    owner.close().await?;
    Ok(())
}

#[tokio::test(flavor = "current_thread")]
async fn a_program_without_an_explicit_wake_never_wakes_at_a_period_boundary() -> anyhow::Result<()>
{
    let owner = AgentHost::start_external("external-period".to_owned())?;
    let entered = Arc::new(Notify::new());
    let release = Arc::new(Notify::new());
    register_gate(&owner, entered.clone(), release.clone()).await?;
    let receipt = owner
        .submit_external(
            request("--! wake_ms=-1\nreturn tools.gate({})", "quiet"),
            CancellationToken::new(),
        )
        .await?;
    tokio::time::timeout(Duration::from_secs(5), entered.notified()).await?;

    // Freeze the clock so the former period boundaries pass without waiting for them.
    tokio::time::pause();
    let request = ObserveRequest::new(JoinCondition::Any)
        .with_targets(vec![ObserveTarget::Task(receipt.id.clone())]);
    let waiting = {
        let owner = owner.clone();
        tokio::spawn(async move { owner.observe_join(request, CancellationToken::new()).await })
    };
    tokio::time::advance(Duration::from_secs(900)).await;
    tokio::task::yield_now().await;
    assert!(
        !waiting.is_finished(),
        "no period boundary returns the observation"
    );
    tokio::time::resume();

    release.notify_one();
    let observation = waiting.await??;
    assert!(observation.satisfied);
    let ticks = observation
        .batch
        .events
        .iter()
        .filter(|event| event["type"] == "task_tick")
        .count();
    assert_eq!(
        ticks, 0,
        "a program without an explicit wake produces no tick"
    );
    owner.close().await?;
    Ok(())
}

#[tokio::test]
async fn five_reports_accumulate_until_the_last_target_settles() -> anyhow::Result<()> {
    let owner = AgentHost::start_external("external-all".to_owned())?;
    register_gate(&owner, Arc::new(Notify::new()), Arc::new(Notify::new())).await?;
    let mut targets = Vec::new();
    for index in 0..5 {
        let key = format!("run-{index}");
        owner.bind_wake_key(key.clone()).await?;
        targets.push(ObserveTarget::WakeKey(key));
    }
    let request = ObserveRequest::new(JoinCondition::All).with_targets(targets);

    // The first four reports arrive with their precise settlement. They only accumulate: a
    // successful report never breaks an all join.
    for index in 0..4 {
        owner
            .publish_external_report(
                report(&format!("report-{index}")),
                vec![SettledTarget {
                    target: ObserveTarget::WakeKey(format!("run-{index}")),
                    status: TaskStatus::Succeeded,
                    reference: Some(format!("ref-{index}")),
                }],
                false,
            )
            .await?;
    }
    let observation = owner.initial_observation(&request).await?;
    assert_eq!(
        observation.reason,
        ObservationReason::Pending,
        "a successful report does not break an all join"
    );
    assert!(observation.batch.events.is_empty());
    assert_eq!(observation.settled.len(), 4);

    // The last target settles, so the join opens once with all five settlements.
    owner
        .publish_external_report(
            report("report-4"),
            vec![SettledTarget {
                target: ObserveTarget::WakeKey("run-4".into()),
                status: TaskStatus::Succeeded,
                reference: Some("ref-4".into()),
            }],
            false,
        )
        .await?;
    let observation = owner.initial_observation(&request).await?;
    assert_eq!(observation.reason, ObservationReason::Condition);
    assert!(observation.satisfied);
    assert_eq!(observation.settled.len(), 5);
    assert_eq!(observation.targets.len(), 5);
    assert!(
        observation
            .targets
            .iter()
            .all(|target| target.settled && target.status == Some(TaskStatus::Succeeded))
    );
    // The accumulated reports are delivered with the settled join, unchanged and in order.
    assert_eq!(observation.batch.events.len(), 5);
    owner.close().await?;
    Ok(())
}

#[tokio::test]
async fn an_unprovable_target_is_refused_and_an_expired_observation_names_the_deadline()
-> anyhow::Result<()> {
    let owner = AgentHost::start_external("external-refuse".to_owned())?;
    register_gate(&owner, Arc::new(Notify::new()), Arc::new(Notify::new())).await?;
    // A target this owner cannot prove is refused instead of being waited for.
    let unknown = ObserveRequest::new(JoinCondition::Any)
        .with_targets(vec![ObserveTarget::Task("task:never-admitted".into())]);
    assert!(matches!(
        owner.check_condition(&unknown).await,
        Err(ThreadError::UnknownObservationTarget { .. })
    ));

    // An observation whose deadline already passed holds no confirmed watermark of its own, so
    // it must report the timeout instead of inventing one.
    owner.bind_wake_key("pending".into()).await?;
    let expired = ObserveRequest::new(JoinCondition::Any)
        .with_targets(vec![ObserveTarget::WakeKey("pending".into())])
        .with_deadline(Some(Instant::now() - Duration::from_millis(1)));
    assert!(matches!(
        owner.observe_join(expired, CancellationToken::new()).await,
        Err(ThreadError::EventObservationTimeout)
    ));

    // An observation that already confirmed a watermark names the deadline with it.
    let waiting = ObserveRequest::new(JoinCondition::Any)
        .with_targets(vec![ObserveTarget::WakeKey("pending".into())])
        .with_deadline(Some(Instant::now() + Duration::from_millis(50)));
    let observation = owner
        .observe_join(waiting, CancellationToken::new())
        .await?;
    assert_eq!(observation.reason, ObservationReason::Deadline);
    assert!(!observation.batch.cursor.is_empty());
    owner.close().await?;
    Ok(())
}

#[tokio::test]
async fn an_observation_without_a_source_reports_idle() -> anyhow::Result<()> {
    let owner = AgentHost::start_external("external-idle".to_owned())?;
    register_gate(&owner, Arc::new(Notify::new()), Arc::new(Notify::new())).await?;
    let observation = owner
        .observe_join(
            ObserveRequest::new(JoinCondition::Any),
            CancellationToken::new(),
        )
        .await?;
    assert_eq!(observation.reason, ObservationReason::Idle);
    owner.close().await?;
    Ok(())
}

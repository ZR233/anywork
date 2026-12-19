use super::*;
use crate::session::test_support::Fixture;
use any_agent::{
    context::{AgentMessageKind, ContextContent, OpaquePayload},
    model::{
        DynModelSession, Model, ModelError, ModelFactory, ModelFailureKind, ModelRequest,
        ModelSession, ModelStepOutput, PreparedModelCall,
    },
    thread::{
        AgentHost, ExecutionPhase, ModelStepLimit, ThreadSnapshot, TurnInput, TurnRecord,
        TurnState, inbox::ThreadMessage, input::InputDriverOptions,
    },
};
use std::{num::NonZeroUsize, sync::Arc, time::Duration};
use tokio::sync::mpsc;
use tokio_util::sync::CancellationToken;

struct ParentModel(mpsc::UnboundedSender<serde_json::Value>);

struct ParentSession(mpsc::UnboundedSender<serde_json::Value>);

impl Model for ParentModel {
    async fn open_session(&self) -> std::result::Result<DynModelSession, ModelError> {
        Ok(DynModelSession::new(ParentSession(self.0.clone())))
    }
}

impl ModelSession for ParentSession {
    async fn prepare(
        &mut self,
        request: ModelRequest,
    ) -> std::result::Result<PreparedModelCall, ModelError> {
        self.0
            .send(serde_json::to_value(&request.context).expect("model context is serializable"))
            .expect("test retains the parent model observation");
        let attempt_id = request.attempt_id;
        let base_context_revision = request.context.revision;
        Ok(PreparedModelCall::new(async move {
            Ok(ModelStepOutput {
                turn_action: Default::default(),
                attempt_id,
                base_context_revision,
                content: Vec::new(),
                tool_calls: Vec::new(),
                private_context: None,
                usage: Default::default(),
            })
        }))
    }

    async fn close(&mut self) -> std::result::Result<(), ModelError> {
        Ok(())
    }
}

struct GatedFailureSession {
    started: mpsc::UnboundedSender<()>,
    release: CancellationToken,
}

impl ModelSession for GatedFailureSession {
    async fn prepare(
        &mut self,
        request: ModelRequest,
    ) -> std::result::Result<PreparedModelCall, ModelError> {
        let started = self.started.clone();
        let release = self.release.clone();
        let cancelled = request.cancellation.clone();
        Ok(PreparedModelCall::new(async move {
            let _ = started.send(());
            tokio::select! {
                () = release.cancelled() => {},
                () = cancelled.cancelled() => {},
            }
            Err(ModelError {
                context_recovery: None,
                details: None,
                kind: ModelFailureKind::Unavailable,
                usage: Default::default(),
                source: None,
            })
        }))
    }

    async fn close(&mut self) -> std::result::Result<(), ModelError> {
        Ok(())
    }
}

async fn wait_for_parent_parked(
    parent: &AgentHost,
    parent_run: &mut tokio::task::JoinHandle<
        std::result::Result<any_agent::thread::TurnCompletion, any_agent::thread::ThreadError>,
    >,
) -> anyhow::Result<()> {
    let mut updates = parent.subscribe();
    tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            tokio::select! {
                snapshot = updates.next_shared() => {
                    let snapshot = snapshot.context("parent Thread updates closed before parking")?;
                    if snapshot
                        .execution
                        .as_ref()
                        .is_some_and(|execution| execution.phase == ExecutionPhase::Waiting)
                    {
                        return Ok(());
                    }
                }
                result = &mut *parent_run => {
                    let completion = result
                        .context("parent Turn task panicked before parking")?
                        .map_err(anyhow::Error::new)
                        .context("parent Turn failed before parking for the child")?;
                    anyhow::bail!(
                        "parent Turn completed before parking for the child (model_steps={})",
                        completion.model_steps
                    );
                }
            }
        }
    })
    .await
    .context("parent Turn did not park while its child wake lease was active")?
}

fn latest_terminal_export(
    thread: &AgentHost,
) -> anyhow::Result<Option<Arc<any_agent::thread::HistoryExport>>> {
    let exports = thread.history_export_page(0, NonZeroUsize::new(128).unwrap())?;
    Ok(exports.into_iter().rev().find(|export| {
        export
            .effect
            .turn
            .as_ref()
            .is_some_and(|turn| !matches!(&turn.state, TurnState::Running))
    }))
}

async fn wait_for_terminal_export(
    thread: &AgentHost,
) -> anyhow::Result<Arc<any_agent::thread::HistoryExport>> {
    let mut updates = thread.subscribe();
    tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            if let Some(export) = latest_terminal_export(thread)? {
                return Ok(export);
            }
            updates
                .next_shared()
                .await
                .context("child Thread updates closed before terminal effect")?;
        }
    })
    .await
    .context("child terminal commit effect was not published within five seconds")?
}

async fn wait_for_model_start(
    thread: &AgentHost,
    started: &mut mpsc::UnboundedReceiver<()>,
) -> anyhow::Result<()> {
    let mut updates = thread.subscribe();
    tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            if let Some(export) = latest_terminal_export(thread)? {
                let turn = export
                    .effect
                    .turn
                    .as_ref()
                    .context("terminal child effect omitted its Turn")?;
                anyhow::bail!(
                    "child Turn {} terminated before fake model start: {:?}",
                    turn.turn_id,
                    turn.state
                );
            }
            tokio::select! {
                started = started.recv() => {
                    started.context("child fake model start channel closed")?;
                    return Ok(());
                }
                snapshot = updates.next_shared() => {
                    snapshot.context("child Thread closed before model start")?;
                }
            }
        }
    })
    .await
    .context("child fake model did not start within five seconds")?
}

async fn register_native_turn_tools(thread: &AgentHost) -> anyhow::Result<()> {
    thread
        .register_tools(vec![
            pl_tool::lua::LuaTool::new().registration()?,
            crate::agent_host::tools::discovery()?,
            pl_tool::task_control::register()?,
            pl_tool::return_control_now::register()?,
            pl_tool::wait::register()?,
        ])
        .await?;
    Ok(())
}

fn contains_string(value: &serde_json::Value, needle: &str) -> bool {
    match value {
        serde_json::Value::String(text) => text.contains(needle),
        serde_json::Value::Array(values) => {
            values.iter().any(|value| contains_string(value, needle))
        }
        serde_json::Value::Object(fields) => {
            fields.values().any(|value| contains_string(value, needle))
        }
        _ => false,
    }
}

fn task_message(id: &str) -> ThreadMessage {
    ThreadMessage {
        kind: AgentMessageKind::Task,
        id: id.into(),
        source_id: "agent:parent".into(),
        payload: OpaquePayload::text("perform the requested work"),
        context: vec![ContextContent::Text {
            text: Arc::from("perform the requested work"),
        }],
    }
}

fn frozen_failure_report(
    child_id: &str,
    parent_id: &str,
    sequence: u64,
    run_id: any_agent::thread::current::RuntimeEpoch,
) -> anyhow::Result<ThreadMessage> {
    let snapshot = ThreadSnapshot::default();
    let turn = TurnRecord {
        elapsed_ms: None,
        input_id: None,
        turn_id: format!("message:{sequence}:replay"),
        state: TurnState::Failed {
            description: "controlled model failure".into(),
            model_failure: None,
        },
        model_steps: 0,
    };
    Ok(pl_studio_session::native_report::freeze_terminal(
        pl_studio_session::native_report::NativeTurnReport {
            child_id,
            parent_id: Some(parent_id),
            snapshot: &snapshot,
            turn: &turn,
            run_id,
            sequence,
            final_text: None,
            last_tool: None,
            finish: None,
            review: pl_studio_session::native_report::FrozenReviewBinding {
                assignment_is_review: false,
                profile_is_review: false,
                target: None,
            },
        },
        |_| false,
        String::new,
    )?)
}

#[tokio::test]
async fn failed_native_child_wakes_a_parked_parent_with_its_bodyless_report() -> anyhow::Result<()>
{
    let temp = tempfile::tempdir()?;
    let store = crate::studio::StudioStore::open(temp.path().join("data/studio.sqlite")).await?;
    let resources = crate::test_support::storage::close_factory(&store)?;
    let fixture = Fixture::new(store.clone())?;
    resources.install(&fixture.owner).await?;
    let parent = fixture.add("parent", None).await?;
    let child_record = Fixture::protocol("child", Some("parent"));
    crate::test_support::storage::register_test_thread(&store, &child_record).await?;

    let (parent_sender, mut parent_requests) = mpsc::unbounded_channel();
    parent
        .replace_model(ModelFactory::new(ParentModel(parent_sender)))
        .await?;
    let (child_started, mut child_started_rx) = mpsc::unbounded_channel();
    let release_failure = CancellationToken::new();
    let child = AgentHost::start(
        "child".into(),
        DynModelSession::new(GatedFailureSession {
            started: child_started,
            release: release_failure.clone(),
        }),
    )?;
    // Use the same Native control set as the run_turn fixtures; no setup failure is hidden by
    // waiting on the fake model's start channel.
    register_native_turn_tools(&parent).await?;
    register_native_turn_tools(&child).await?;

    // Keep the exact Native task acquisition alive while the parent response parks.
    let child_wake = fixture.owner.acquire_child_wake_lease("parent", "child");
    let mut parent_run = {
        let parent = parent.clone();
        tokio::spawn(async move {
            parent
                .run_turn(TurnInput {
                    turn_id: "parent-waiting-turn".into(),
                    attempt_prefix: "parent-waiting-attempt".into(),
                    content: vec![ContextContent::Text {
                        text: Arc::from("coordinate the child"),
                    }],
                    max_model_steps: ModelStepLimit::Unlimited,
                    cancellation: CancellationToken::new(),
                })
                .await
        })
    };
    let _first_parent_context = tokio::time::timeout(Duration::from_secs(5), async {
        tokio::select! {
            context = parent_requests.recv() => {
                context.context("parent model observation channel closed")
            }
            result = &mut parent_run => {
                let completion = result
                    .context("parent Turn task panicked")?
                    .map_err(anyhow::Error::new)
                    .context("parent Turn failed before its first model request")?;
                anyhow::bail!(
                    "parent Turn completed before its first model request (model_steps={})",
                    completion.model_steps
                );
            }
        }
    })
    .await
    .context("parent model request did not start within five seconds")??;
    wait_for_parent_parked(&parent, &mut parent_run).await?;

    let message_sequence = child
        .send_message_and_continue(
            task_message("parent-task-1"),
            InputDriverOptions {
                max_model_steps: ModelStepLimit::Unlimited,
            },
        )
        .await?;
    child_wake.bind_native_message(message_sequence);
    wait_for_model_start(&child, &mut child_started_rx).await?;
    release_failure.cancel();

    let terminal_export = wait_for_terminal_export(&child).await?;
    let turn = terminal_export
        .effect
        .turn
        .as_ref()
        .context("terminal production commit omitted its Turn")?;
    if !matches!(&turn.state, TurnState::Failed { .. }) {
        anyhow::bail!(
            "child production commit has an unexpected terminal Turn state: {:?}",
            turn.state
        );
    }
    assert_eq!(
        pl_studio_session::native_report::trigger_message_sequence(turn),
        Some(message_sequence),
        "the failure report must retain the exact child task trigger"
    );
    let child_snapshot = terminal_export.state.clone();
    let terminal_sequence = terminal_export.effect.sequence;

    let report = pl_studio_session::native_report::freeze_terminal(
        pl_studio_session::native_report::NativeTurnReport {
            child_id: "child",
            parent_id: Some("parent"),
            snapshot: &child_snapshot,
            turn,
            run_id: child.runtime_epoch(),
            sequence: terminal_sequence,
            final_text: None,
            last_tool: None,
            finish: None,
            review: pl_studio_session::native_report::FrozenReviewBinding {
                assignment_is_review: false,
                profile_is_review: false,
                target: None,
            },
        },
        |id| {
            child_snapshot.inbox.iter().any(|record| {
                record.message.id == id && record.sequence <= child_snapshot.consumed_messages
            })
        },
        String::new,
    )?;
    let ContextContent::Text {
        text: report_context,
    } = &report.context[0]
    else {
        anyhow::bail!("Native terminal report has its canonical text context");
    };
    assert!(report_context.contains("status=failed"));
    assert!(report_context.contains("本轮未提交最终报告。"));
    let payload: serde_json::Value = serde_json::from_str(report.payload.content())?;
    assert!(
        payload["message"]
            .as_str()
            .is_some_and(|message| message.contains("本轮已停止"))
    );

    // If the failure were misclassified as success, this All gate would keep the parent
    // asleep despite the durable Inbox report. Abnormal terminal kinds break it immediately.
    fixture.owner.arm_parent_wake_gate_all(
        "parent",
        ["child".to_owned(), "pending-sibling".to_owned()]
            .into_iter()
            .collect(),
    );
    let terminal = TerminalDelivery {
        thread: child_record.clone(),
        sequence: terminal_sequence,
        authority: Arc::new(TerminalAuthority::capture(&child_snapshot)?),
        original: Arc::new(report.clone()),
        finish: None,
        source: ReviewDeliverySource::LiveTerminal,
        revocation: Arc::new(AtomicU64::new(0)),
        channel: None,
        wake: true,
        settlement: pl_studio_session::native_report::native_terminal_settlement(
            &child_snapshot,
            turn,
        ),
        _material: None,
    };
    fixture
        .owner
        .start_terminal_delivery(Arc::new(terminal))
        .await?;
    fixture.owner.join_review_delivery("child").await?;

    let resumed_context = tokio::time::timeout(Duration::from_secs(5), parent_requests.recv())
        .await
        .context("the failed child report did not wake the active parent Turn")?
        .context("parent model observation closed")?;
    assert!(contains_string(&resumed_context, report_context.as_ref()));
    assert!(contains_string(&resumed_context, &report.id));
    let completion = tokio::time::timeout(Duration::from_secs(5), parent_run)
        .await
        .context("parent Turn stayed parked after the child terminal report")?
        .context("parent Turn task panicked")??;
    assert_eq!(completion.model_steps, 2);
    assert!(
        fixture.owner.child_wake_bindings("child").is_empty(),
        "the failed child's exact delivery lease is settled"
    );
    let parent_snapshot = parent.snapshot();
    assert_eq!(
        parent_snapshot
            .consumed_message_identities
            .iter()
            .filter(|identity| identity.id == report.id)
            .count(),
        1,
        "the parent consumed one copy of the original frozen report"
    );

    child.close().await?;
    assert!(fixture.owner.close_session().await.is_empty());
    fixture.stop_writers().await?;
    resources.shutdown().await?;
    Ok(())
}

#[tokio::test]
async fn settled_terminal_replay_preserves_a_new_child_lease_while_parent_waits()
-> anyhow::Result<()> {
    let temp = tempfile::tempdir()?;
    let store = crate::studio::StudioStore::open(temp.path().join("data/studio.sqlite")).await?;
    let resources = crate::test_support::storage::close_factory(&store)?;
    let fixture = Fixture::new(store.clone())?;
    resources.install(&fixture.owner).await?;
    let parent = fixture.add("parent", None).await?;
    register_native_turn_tools(&parent).await?;
    let child_record = Fixture::protocol("child", Some("parent"));
    crate::test_support::storage::register_test_thread(&store, &child_record).await?;
    let run_id = any_agent::thread::current::RuntimeEpoch::new();
    let report = frozen_failure_report("child", "parent", 1, run_id.clone())?;
    crate::test_support::storage::save_terminal_report_with_run_id(
        &store,
        &child_record,
        report.clone(),
        run_id,
    )
    .await?;
    let services = fixture
        .owner
        .0
        .state()
        .host
        .agent_services
        .clone()
        .context("Native report delivery services")?;

    // Model a durable receiver ACK and source settlement from the previous execution owner,
    // while this generation still has an acquisition whose inbox receipt is arriving late.
    services
        .deliver_parent_report(&fixture.owner, "parent", report.clone(), false)
        .await?;
    fixture
        .owner
        .settle_native_terminal("child", &report)
        .await?;
    let receipt_before =
        crate::session::test_support::current_message_identity(&store, "parent", &report.id)
            .await?
            .context("the original parent Inbox receipt")?;

    // A new Native child incarnation reuses the message sequence space. Retain a late bind for
    // the original sequence and a newer task bind to verify exact terminal watermarks.
    let current_child = AgentHost::start_current("child".into(), None)?;
    let prior_sequence = current_child
        .send_message(task_message("new-incarnation-prior"))
        .await?;
    let old_late_lease = fixture.owner.acquire_child_wake_lease("parent", "child");
    old_late_lease.bind_native_message(prior_sequence);
    let new_lease = fixture.owner.acquire_child_wake_lease("parent", "child");
    let new_sequence = current_child
        .send_message(task_message("new-incarnation-task"))
        .await?;
    new_lease.bind_native_message(new_sequence);
    assert_eq!(
        fixture.owner.child_wake_bindings("child"),
        [
            crate::session::wake_leases::ChildWakeBinding::NativeMessage {
                message_sequence: prior_sequence
            },
            crate::session::wake_leases::ChildWakeBinding::NativeMessage {
                message_sequence: new_sequence
            }
        ]
    );
    assert!(new_sequence > prior_sequence);

    let (parent_sender, mut parent_requests) = mpsc::unbounded_channel();
    parent
        .replace_model(ModelFactory::new(ParentModel(parent_sender)))
        .await?;
    let mut parent_run = {
        let parent = parent.clone();
        tokio::spawn(async move {
            parent
                .run_turn(TurnInput {
                    turn_id: "parent-old-report-wait".into(),
                    attempt_prefix: "parent-old-report-attempt".into(),
                    content: vec![ContextContent::Text {
                        text: Arc::from("inspect the child result"),
                    }],
                    max_model_steps: ModelStepLimit::Unlimited,
                    cancellation: CancellationToken::new(),
                })
                .await
        })
    };
    tokio::time::timeout(Duration::from_secs(5), parent_requests.recv())
        .await
        .context("parent model did not start while holding the new child lease")?
        .context("parent model observation closed")?;
    wait_for_parent_parked(&parent, &mut parent_run).await?;
    let consumed_before = parent
        .snapshot()
        .consumed_message_identities
        .iter()
        .filter(|identity| identity.id == report.id)
        .count();
    fixture.owner.arm_parent_wake_gate_all(
        "parent",
        ["child".to_owned(), "pending-sibling".to_owned()]
            .into_iter()
            .collect(),
    );

    let source_snapshot = ThreadSnapshot::default();
    let authority = Arc::new(TerminalAuthority::capture(&source_snapshot)?);
    let replay = |settlement| TerminalDelivery {
        thread: child_record.clone(),
        sequence: 1,
        authority: authority.clone(),
        original: Arc::new(report.clone()),
        finish: None,
        source: ReviewDeliverySource::Reconciliation,
        revocation: Arc::new(AtomicU64::new(u64::MAX)),
        channel: None,
        wake: true,
        settlement,
        _material: None,
    };
    fixture
        .owner
        .deliver_terminal_once(
            &services,
            &replay(NativeTerminalSettlement::DrainExisting),
            None,
        )
        .await?;

    assert_eq!(
        fixture.owner.child_wake_bindings("child"),
        [
            crate::session::wake_leases::ChildWakeBinding::NativeMessage {
                message_sequence: prior_sequence
            },
            crate::session::wake_leases::ChildWakeBinding::NativeMessage {
                message_sequence: new_sequence
            }
        ],
        "a settled replay without a live Turn cut cannot drain this generation's leases"
    );
    assert!(
        fixture
            .owner
            .0
            .state()
            .session
            .parent_wake_gates
            .get("parent")
            .is_some_and(|gate| !gate.is_any()),
        "a settled replay must not break the current All gate"
    );

    // A same-generation terminal retry carries its original exact cut. It may release sequence
    // 1, but cannot release or advance past the newer sequence 2 task.
    fixture
        .owner
        .deliver_terminal_once(
            &services,
            &replay(NativeTerminalSettlement::new(prior_sequence)),
            None,
        )
        .await?;
    assert_eq!(
        fixture.owner.child_wake_bindings("child"),
        [
            crate::session::wake_leases::ChildWakeBinding::NativeMessage {
                message_sequence: new_sequence
            }
        ]
    );
    assert!(
        fixture
            .owner
            .0
            .state()
            .session
            .parent_wake_gates
            .get("parent")
            .is_some_and(|gate| !gate.is_any()),
        "settling the old sequence must not bypass the current All gate"
    );
    let receipt_after =
        crate::session::test_support::current_message_identity(&store, "parent", &report.id)
            .await?
            .context("the original parent Inbox receipt after replay")?;
    assert_eq!(receipt_after.sequence, receipt_before.sequence);
    assert_eq!(receipt_after.digest, receipt_before.digest);
    assert!(
        parent
            .snapshot()
            .execution
            .as_ref()
            .is_some_and(|execution| execution.phase == ExecutionPhase::Waiting),
        "the parent remains parked on the new task lease"
    );
    assert_eq!(
        parent
            .snapshot()
            .consumed_message_identities
            .iter()
            .filter(|identity| identity.id == report.id)
            .count(),
        consumed_before,
        "the settled replay neither repeats nor advances consumption of the old report"
    );
    fixture
        .owner
        .settle_native_child_wake_leases("child", NativeTerminalSettlement::new(new_sequence));
    let completion = tokio::time::timeout(Duration::from_secs(5), parent_run)
        .await
        .context("parent did not finish after the newer lease was settled")?
        .context("parent Turn task panicked")??;
    assert_eq!(completion.model_steps, 1);
    assert!(
        matches!(
            parent_requests.try_recv(),
            Err(mpsc::error::TryRecvError::Empty)
        ),
        "settled replay must not queue another parent model request"
    );
    assert!(fixture.owner.child_wake_bindings("child").is_empty());
    current_child.close().await?;

    assert!(fixture.owner.close_session().await.is_empty());
    fixture.stop_writers().await?;
    resources.shutdown().await?;
    Ok(())
}

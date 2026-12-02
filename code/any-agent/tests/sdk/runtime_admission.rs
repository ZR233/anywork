use std::sync::Arc;

use any_agent::{
    AgentHost, CommittedEvents, ModelStepLimit, ThreadError, TurnOutcome, TurnState,
    TurnStreamError, TurnStreamItem, WakePolicy,
    context::{ContextContent, OpaquePayload},
    model::{
        CancellationToken, DynModelSession, Model, ModelError, ModelFactory, ModelFailureKind,
    },
    thread::{
        ExecutionPhase, RuntimeBinding, RuntimeBundle, RuntimeModel, RuntimeTools, ThreadSnapshot,
        TurnInput, TurnRecord,
        inbox::ThreadMessage,
        input::{InputDriverOptions, InputExecution, InputPurpose, InputState, ThreadInput},
    },
};
use pl_provider_fixture::{FixtureServer, Protocol, Reply, ReplyStage, Step, responses_text};

use super::{DEADLINE, MODEL, native_program, target};

async fn snapshot_when(
    host: &AgentHost,
    condition: impl Fn(&ThreadSnapshot) -> bool,
) -> ThreadSnapshot {
    let mut snapshots = host.subscribe();
    tokio::time::timeout(DEADLINE, async {
        while let Some(snapshot) = snapshots.next().await {
            if condition(&snapshot) {
                return snapshot;
            }
        }
        panic!("the owner closed before the expected snapshot");
    })
    .await
    .expect("timed out waiting for the expected snapshot")
}

async fn next_finished_turn(commits: &mut CommittedEvents) -> TurnRecord {
    tokio::time::timeout(DEADLINE, async {
        while let Some(event) = commits.next().await.unwrap() {
            if let Some(turn) = &event.effect.turn
                && turn.state != TurnState::Running
            {
                return turn.clone();
            }
        }
        panic!("the owner closed before the Turn settled");
    })
    .await
    .expect("timed out waiting for a terminal Turn")
}

#[tokio::test]
async fn admission_holds_keep_messages_out_of_the_old_turn_and_compose() {
    const ACTIVE: &str = "old execution across two steps";
    const WITHOUT_DRIVER: &str = "held message without driver";
    const WITH_DRIVER: &str = "held message with driver";
    const INBOX: &str = "held inbox delivery";
    let first = ReplyStage::new();
    let mut commentary = responses_text("still working", "old-partial", MODEL);
    commentary[1]["item"]["phase"] = "commentary".into();
    commentary[3]["item"]["phase"] = "commentary".into();
    commentary[4]["response"]["output"][0]["phase"] = "commentary".into();
    let finish_commentary = commentary.split_off(3);
    let fixture = FixtureServer::start(vec![
        Step::prompt(
            Protocol::ResponsesHttp,
            ACTIVE,
            0,
            first.gated(commentary, finish_commentary),
        ),
        Step::prompt(
            Protocol::ResponsesHttp,
            WITH_DRIVER,
            1,
            Reply::Sse(responses_text("new finished", "new-final", MODEL)),
        ),
    ])
    .await
    .unwrap();
    let agent = native_program::builder(target(&fixture))
        .build()
        .await
        .unwrap();
    let host = agent.host();
    let (_, mut commits) = host.observe();
    let _active = agent.prompt(ACTIVE).stream().await.unwrap();
    tokio::time::timeout(DEADLINE, first.wait_reached())
        .await
        .unwrap();
    let first_hold = host.hold_turn_admission().await.unwrap();
    let second_hold = host.hold_turn_admission().await.unwrap();
    let without_driver = host
        .submit_input(
            ThreadInput {
                id: "without-driver".into(),
                purpose: InputPurpose::Message,
                payload: OpaquePayload::text(WITHOUT_DRIVER),
                context: vec![ContextContent::Text {
                    text: WITHOUT_DRIVER.into(),
                }],
            },
            None,
        )
        .await
        .unwrap();
    let with_driver = agent.submit(WITH_DRIVER).await.unwrap();
    assert_eq!(without_driver.state, InputState::Pending);
    assert_eq!(with_driver.state, InputState::Pending);
    let inbox = agent
        .deliver_message(
            ThreadMessage {
                id: "inbox".into(),
                source_id: "another agent".into(),
                kind: Default::default(),
                payload: OpaquePayload::text(INBOX),
                context: vec![ContextContent::Text { text: INBOX.into() }],
            },
            WakePolicy::WakeIfIdle,
        )
        .await
        .unwrap();

    drop(first_hold);
    first.release();
    let old_turn = next_finished_turn(&mut commits).await;
    assert_eq!(old_turn.state, TurnState::Finished(TurnOutcome::Completed));
    assert_eq!(old_turn.model_steps, 1);
    let settled = snapshot_when(host, |snapshot| snapshot.execution.is_none()).await;
    assert_eq!(
        settled.inputs.as_ref(),
        [without_driver.clone(), with_driver.clone()]
    );
    assert!(settled.consumed_messages < inbox.accepted_sequence);

    drop(second_hold);
    let next_turn = next_finished_turn(&mut commits).await;
    assert_ne!(next_turn.turn_id, old_turn.turn_id);
    assert_eq!(
        next_turn.input_id.as_deref(),
        Some(without_driver.input.id.as_str())
    );
    assert_eq!(
        next_turn.state,
        TurnState::Finished(TurnOutcome::Completed),
        "{:?}",
        fixture.recorded()
    );
    agent.close().await.unwrap();
    let requests = fixture.finish().await.unwrap();
    assert_eq!(requests.len(), 2);
    let request = requests[1].body.to_string();
    assert!(
        request.contains(WITHOUT_DRIVER)
            && request.contains(WITH_DRIVER)
            && request.contains(INBOX)
    );
}

#[tokio::test]
async fn cancel_execution_stops_only_the_named_running_execution() {
    let stage = ReplyStage::new();
    let mut events = responses_text("model reply", "running", MODEL);
    let finish = events.split_off(3);
    let fixture = FixtureServer::start(vec![
        Step::prompt(
            Protocol::ResponsesHttp,
            "running",
            0,
            stage.gated(events, finish),
        ),
        Step::prompt(
            Protocol::ResponsesHttp,
            "queued",
            1,
            Reply::Sse(responses_text("queue ran", "queued", MODEL)),
        ),
    ])
    .await
    .unwrap();
    let agent = native_program::builder(target(&fixture))
        .build()
        .await
        .unwrap();
    let host = agent.host();
    let (_, mut commits) = host.observe();
    let _running = agent.prompt("running").stream().await.unwrap();
    tokio::time::timeout(DEADLINE, stage.wait_reached())
        .await
        .unwrap();
    let execution = host.snapshot().execution.unwrap();
    assert_eq!(execution.phase, ExecutionPhase::Running);
    let queued = agent.queue("queued").await.unwrap();

    assert!(matches!(
        host.cancel_execution("another execution".into()).await,
        Err(ThreadError::InvalidIdentity)
    ));
    assert_eq!(host.snapshot().execution.as_ref(), Some(&execution));
    assert!(host.cancel_execution(execution.id.clone()).await.unwrap());
    stage.release();
    let cancelled = next_finished_turn(&mut commits).await;
    assert_eq!(cancelled.state, TurnState::Interrupted);
    assert_eq!(Some(cancelled.turn_id), execution.turn_id);
    let next_turn = next_finished_turn(&mut commits).await;
    assert_eq!(
        next_turn.input_id.as_deref(),
        Some(queued.input.id.as_str())
    );
    assert_eq!(next_turn.state, TurnState::Finished(TurnOutcome::Completed));
    assert!(host.snapshot().continuation.is_none());
    agent.close().await.unwrap();
    assert_eq!(fixture.finish().await.unwrap().len(), 2);
}

#[tokio::test]
async fn releasing_admission_keeps_a_user_pause() {
    let fixture = FixtureServer::start(Vec::new()).await.unwrap();
    let agent = native_program::builder(target(&fixture))
        .build()
        .await
        .unwrap();
    let host = agent.host();
    let hold = host.hold_turn_admission().await.unwrap();
    let result = host
        .run_turn(TurnInput {
            turn_id: "held turn".into(),
            attempt_prefix: "held turn".into(),
            content: Vec::new(),
            max_model_steps: ModelStepLimit::Limited(1.try_into().unwrap()),
            cancellation: CancellationToken::new(),
        })
        .await;
    assert!(matches!(result, Err(ThreadError::TurnAdmissionHeld)));
    let queued = agent
        .queue("remains queued after user pause")
        .await
        .unwrap();
    host.pause_execution().await.unwrap();
    drop(hold);

    let snapshot = host.snapshot();
    assert!(matches!(snapshot.input_execution, InputExecution::Paused));
    assert!(snapshot.execution.is_none());
    assert_eq!(snapshot.inputs.as_ref(), std::slice::from_ref(&queued));
    assert_eq!(
        host.discard_input(queued.input.id).await.unwrap().state,
        InputState::Discarded
    );
    agent.close().await.unwrap();
    assert!(fixture.finish().await.unwrap().is_empty());
}

#[derive(Default)]
struct FailingCandidate {
    entered: CancellationToken,
    finish: CancellationToken,
}

impl Model for FailingCandidate {
    async fn open_session(&self) -> Result<DynModelSession, ModelError> {
        self.entered.cancel();
        self.finish.cancelled().await;
        Err(ModelError {
            context_recovery: None,
            details: None,
            kind: ModelFailureKind::Unavailable,
            usage: Box::default(),
            source: None,
        })
    }
}

#[tokio::test]
async fn reused_model_candidate_keeps_immediate_input_in_the_running_turn() {
    const FIRST: &str = "hold the first request";
    const SECOND: &str = "consume this input in the same Turn";
    let stage = ReplyStage::new();
    let mut events = responses_text("first response", "reuse-model-first", MODEL);
    let suffix = events.split_off(1);
    let fixture = FixtureServer::start(vec![
        Step::prompt(
            Protocol::ResponsesHttp,
            FIRST,
            0,
            stage.gated(events, suffix),
        ),
        Step::prompt(
            Protocol::ResponsesHttp,
            SECOND,
            1,
            Reply::Sse(responses_text(
                "second response",
                "reuse-model-second",
                MODEL,
            )),
        ),
    ])
    .await
    .unwrap();
    let agent = native_program::builder(target(&fixture))
        .build()
        .await
        .unwrap();
    let host = agent.host();
    let (_, mut commits) = host.observe();
    let first = agent.submit(FIRST).await.unwrap();
    tokio::time::timeout(DEADLINE, stage.wait_reached())
        .await
        .unwrap();

    let live = host.snapshot();
    let identity = live.runtime_bundle.model_identity.as_deref().unwrap();
    let unused_factory = FailingCandidate::default();
    let opened = unused_factory.entered.clone();
    unused_factory.finish.cancel();
    let mut candidate = RuntimeBundle::model_only(
        host,
        &live,
        RuntimeModel::new(identity.to_owned(), ModelFactory::new(unused_factory), None),
    );
    // A host can have prepared the candidate from an earlier availability observation.
    candidate.wait_for_model_before_input = true;
    let installation = host.apply_runtime_update(candidate).await.unwrap();
    let second = agent.submit(SECOND).await.unwrap();
    assert_eq!(second.state, InputState::Pending);
    stage.release();

    let turn = next_finished_turn(&mut commits).await;
    assert_eq!(turn.input_id.as_deref(), Some(first.input.id.as_str()));
    assert_eq!(turn.state, TurnState::Finished(TurnOutcome::Completed));
    assert_eq!(
        turn.model_steps, 2,
        "the running Turn must take both inputs"
    );
    assert!(host.snapshot().terminal_inputs.iter().any(|record| {
        record.id == second.input.id
            && matches!(&record.state, InputState::Consumed { turn_id, .. } if turn_id == &turn.turn_id)
    }));
    tokio::time::timeout(DEADLINE, installation.installed())
        .await
        .unwrap()
        .unwrap();
    assert!(!opened.is_cancelled());
    agent.close().await.unwrap();
    assert_eq!(fixture.finish().await.unwrap().len(), 2);
}

#[derive(Clone, Copy)]
enum CandidateLoss {
    OpenFailed,
    Superseded,
}

#[tokio::test]
async fn queued_before_start_retains_model_open_failure() {
    check_queued_candidate_loss(CandidateLoss::OpenFailed).await;
}

#[tokio::test]
async fn queued_before_start_retains_candidate_supersession() {
    check_queued_candidate_loss(CandidateLoss::Superseded).await;
}

#[tokio::test]
async fn two_waiting_inputs_keep_their_own_candidate_failures() {
    let stage = ReplyStage::new();
    let active = "still running on the installed route";
    let mut events = responses_text("active finished", "installed-route", MODEL);
    let finish_active = events.split_off(3);
    let fixture = FixtureServer::start(vec![Step::prompt(
        Protocol::ResponsesHttp,
        active,
        0,
        stage.gated(events, finish_active),
    )])
    .await
    .unwrap();
    let agent = native_program::builder(target(&fixture))
        .build()
        .await
        .unwrap();
    let host = agent.host();
    let mut active = agent.prompt(active).stream().await.unwrap();
    tokio::time::timeout(DEADLINE, stage.wait_reached())
        .await
        .unwrap();

    let mut waiting = Vec::new();
    for name in ["first candidate", "second candidate"] {
        let model = FailingCandidate::default();
        let entered = model.entered.clone();
        let finish = model.finish.clone();
        let mut candidate = RuntimeBundle::model_only(
            host,
            &host.snapshot(),
            RuntimeModel::new(name.into(), ModelFactory::new(model), None),
        );
        candidate.wait_for_model_before_input = true;
        let receipt = host.apply_runtime_update(candidate).await.unwrap();
        tokio::time::timeout(DEADLINE, entered.cancelled())
            .await
            .unwrap();
        let mut stream = agent.prompt(name).stream().await.unwrap();
        let Some(Ok(TurnStreamItem::InputAccepted(accepted))) = stream.next().await else {
            panic!("missing queued input receipt");
        };
        finish.cancel();
        let rejection = tokio::time::timeout(DEADLINE, receipt.installed())
            .await
            .unwrap()
            .unwrap_err();
        waiting.push((stream, accepted.input.id, rejection));
    }

    for (mut stream, id, rejection) in waiting {
        let outcome = tokio::time::timeout(DEADLINE, stream.next()).await.unwrap();
        let Some(Err(TurnStreamError::InputBlocked { input_id, source })) = outcome else {
            panic!("candidate failure did not block its own input: {outcome:?}");
        };
        assert_eq!(input_id, id);
        assert!(Arc::ptr_eq(&source, &rejection));
    }

    stage.release();
    tokio::time::timeout(DEADLINE, async {
        while let Some(item) = active.next().await {
            if let TurnStreamItem::Completed(turn) = item.unwrap() {
                assert_eq!(turn.state, TurnState::Finished(TurnOutcome::Completed));
                return;
            }
        }
        panic!("the active Turn did not finish");
    })
    .await
    .unwrap();
    agent.close().await.unwrap();
    assert_eq!(fixture.finish().await.unwrap().len(), 1);
}

async fn check_queued_candidate_loss(loss: CandidateLoss) {
    const ACTIVE: &str = "already executing on the old route";
    const QUEUED: &str = "waiting for the selected model";
    let stage = ReplyStage::new();
    let mut active_events = responses_text("active finished", "previous-model-first", MODEL);
    let finish_active = active_events.split_off(3);
    let fixture = FixtureServer::start(vec![
        Step::prompt(
            Protocol::ResponsesHttp,
            ACTIVE,
            0,
            stage.gated(active_events, finish_active),
        ),
        Step::prompt(
            Protocol::ResponsesHttp,
            QUEUED,
            1,
            Reply::Sse(responses_text(
                "explicitly reauthorized",
                "previous-model-resumed",
                MODEL,
            )),
        ),
    ])
    .await
    .unwrap();
    let agent = native_program::builder(target(&fixture))
        .build()
        .await
        .unwrap();
    let host = agent.host();
    let mut active = agent.prompt(ACTIVE).stream().await.unwrap();
    tokio::time::timeout(DEADLINE, stage.wait_reached())
        .await
        .unwrap();

    let model = FailingCandidate::default();
    let entered = model.entered.clone();
    let finish = model.finish.clone();
    let mut candidate = RuntimeBundle::model_only(
        host,
        &host.snapshot(),
        RuntimeModel::new("failing-candidate".into(), ModelFactory::new(model), None),
    );
    candidate.wait_for_model_before_input = true;
    let receipt = host.apply_runtime_update(candidate).await.unwrap();
    tokio::time::timeout(DEADLINE, entered.cancelled())
        .await
        .unwrap();

    let mut queued = agent.prompt(QUEUED).stream().await.unwrap();
    let Some(Ok(TurnStreamItem::InputAccepted(accepted))) = queued.next().await else {
        panic!("missing queued input receipt");
    };
    assert!(
        host.snapshot()
            .turns
            .iter()
            .all(|turn| { turn.input_id.as_deref() != Some(accepted.input.id.as_str()) })
    );

    let superseder = match loss {
        CandidateLoss::OpenFailed => None,
        CandidateLoss::Superseded => Some(
            host.apply_runtime_update(RuntimeBundle {
                base: host.runtime_bundle_base(&host.snapshot()),
                desired: "tool-only update".into(),
                model: None,
                require_idle: false,
                wait_for_model_before_input: false,
                model_context_revision: None,
                tools: Some(RuntimeTools {
                    registrations: native_program::controls(Vec::new()),
                    binding: RuntimeBinding::new(()),
                    facts: Vec::new(),
                }),
                application: None,
                is_current: Arc::new(|| true),
            })
            .await
            .unwrap(),
        ),
    };
    finish.cancel();
    let rejection = tokio::time::timeout(DEADLINE, receipt.installed())
        .await
        .unwrap()
        .unwrap_err();
    match loss {
        CandidateLoss::OpenFailed => assert!(matches!(rejection.as_ref(), ThreadError::Model(_))),
        CandidateLoss::Superseded => {
            assert!(matches!(
                rejection.as_ref(),
                ThreadError::StaleRuntimeBundle
            ));
        }
    }

    stage.release();
    let active_turn = tokio::time::timeout(DEADLINE, async {
        while let Some(item) = active.next().await {
            if let TurnStreamItem::Completed(turn) = item.unwrap() {
                return turn;
            }
        }
        panic!("the in-flight turn must settle independently of the candidate");
    })
    .await
    .unwrap();
    assert_eq!(
        active_turn.state,
        TurnState::Finished(TurnOutcome::Completed)
    );
    if let Some(superseder) = superseder {
        tokio::time::timeout(DEADLINE, superseder.installed())
            .await
            .unwrap()
            .unwrap();
    }

    let observed = tokio::time::timeout(DEADLINE, queued.next()).await.unwrap();
    let Some(Err(TurnStreamError::InputBlocked { input_id, source })) = observed else {
        panic!("queued input must remain blocked by the candidate failure: {observed:?}");
    };
    assert_eq!(input_id, accepted.input.id);
    assert!(
        Arc::ptr_eq(&source, &rejection),
        "the SDK must expose the original install failure"
    );
    assert!(
        host.snapshot()
            .inputs
            .iter()
            .any(|input| { input.input.id == input_id && input.state == InputState::Pending })
    );
    assert!(queued.next().await.is_none());

    let (_, mut commits) = host.observe();
    host.drive_pending(InputDriverOptions {
        max_model_steps: ModelStepLimit::Unlimited,
    })
    .await
    .unwrap();
    tokio::time::timeout(DEADLINE, async {
        loop {
            let commit = commits.next().await.unwrap().expect("owner still open");
            if let Some(turn) = &commit.effect.turn
                && turn.input_id.as_deref() == Some(input_id.as_str())
                && turn.state != TurnState::Running
            {
                assert_eq!(turn.state, TurnState::Finished(TurnOutcome::Completed));
                assert_eq!(turn.model_steps, 1);
                break;
            }
        }
    })
    .await
    .unwrap();
    agent.close().await.unwrap();
    let requests = fixture.finish().await.unwrap();
    assert_eq!(requests.len(), 2);
    assert!(requests.iter().all(|request| request.accepted));
}

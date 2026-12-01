use std::sync::Arc;

use any_agent::{
    Agent, ModelStepLimit, ThreadError, TurnOutcome, TurnState, TurnStreamError, TurnStreamItem,
    model::{
        CancellationToken, DynModelSession, Model, ModelError, ModelFactory, ModelFailureKind,
    },
    thread::{
        RuntimeBinding, RuntimeBundle, RuntimeModel, RuntimeTools,
        input::{InputDriverOptions, InputState},
    },
};
use pl_provider_fixture::{FixtureServer, Protocol, Reply, ReplyStage, Step, responses_text};

use super::{DEADLINE, MODEL, target};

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
    let agent = Agent::builder(target(&fixture)).build().await.unwrap();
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
    let agent = Agent::builder(target(&fixture)).build().await.unwrap();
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
                    registrations: Vec::new(),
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

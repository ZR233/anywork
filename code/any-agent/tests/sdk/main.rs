use std::{
    num::NonZeroU64,
    sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    },
    time::Duration,
};

use any_agent::{
    Agent, AgentBuildError, AgentState, CompactionOptions, ModelTarget, TurnOutcome, TurnState,
    TurnStreamItem, TypedTool,
    thread::{ContextCompactionEvent, ContextCompactionOutcome},
};
use pl_provider_fixture::{FixtureServer, Protocol, Reply, ReplyStage, Step, responses_text};

const MODEL: &str = "fixture-model";
const DEADLINE: Duration = Duration::from_secs(10);

fn target(fixture: &FixtureServer) -> ModelTarget {
    ModelTarget::openai_with_base_url("fixture-token", MODEL, Some(fixture.base_url()))
}

#[tokio::test]
async fn blank_request_continues_after_commentary_and_finishes_on_final_text() {
    let prompt = "one blank agent prompt";
    let mut commentary = responses_text("still working", "commentary-response", MODEL);
    commentary[1]["item"]["phase"] = "commentary".into();
    commentary[3]["item"]["phase"] = "commentary".into();
    commentary[4]["response"]["output"][0]["phase"] = "commentary".into();
    let fixture = FixtureServer::start(vec![
        Step::prompt(Protocol::ResponsesHttp, prompt, 0, Reply::Sse(commentary)),
        Step::prompt(
            Protocol::ResponsesHttp,
            prompt,
            1,
            Reply::Sse(responses_text("the final answer", "final-response", MODEL)),
        ),
    ])
    .await
    .unwrap();
    let agent = Agent::builder(target(&fixture)).build().await.unwrap();
    let turn = tokio::time::timeout(DEADLINE, async { agent.prompt(prompt).await })
        .await
        .unwrap()
        .unwrap();
    agent.close().await.unwrap();
    let requests = fixture.finish().await.unwrap();
    assert_eq!(turn.state, TurnState::Finished(TurnOutcome::Completed));
    assert_eq!(turn.model_steps, 2);
    assert_eq!(turn.text, "the final answer");
    assert_eq!(turn.billing.len(), 2);
    assert_ne!(turn.billing[0].inference_id, turn.billing[1].inference_id);
    assert_eq!(requests.len(), 2);
    for request in requests {
        let body = request.body;
        assert!(body.get("instructions").is_none());
        assert!(
            body.get("tools")
                .is_none_or(|tools| tools.as_array().is_some_and(Vec::is_empty))
        );
        assert!(
            body["input"]
                .as_array()
                .unwrap()
                .iter()
                .all(|item| { !matches!(item["role"].as_str(), Some("developer" | "system")) })
        );
    }
}

#[tokio::test]
async fn dropping_the_stream_does_not_cancel_its_turn() {
    let prompt = "finish after observation ends";
    let stage = ReplyStage::new();
    let mut events = responses_text("observed independently", "gated-response", MODEL);
    let suffix = events.split_off(3);
    let fixture = FixtureServer::start(vec![Step::prompt(
        Protocol::ResponsesHttp,
        prompt,
        0,
        stage.gated(events, suffix),
    )])
    .await
    .unwrap();
    let agent = Agent::builder(target(&fixture)).build().await.unwrap();
    let (_, mut commits) = agent.host().observe();
    let mut stream = agent.prompt(prompt).stream().await.unwrap();
    let Some(Ok(TurnStreamItem::InputAccepted(accepted))) = stream.next().await else {
        panic!("expected the input receipt before any Turn events");
    };
    tokio::time::timeout(DEADLINE, stage.wait_reached())
        .await
        .unwrap();
    let text = tokio::time::timeout(DEADLINE, async {
        while let Some(item) = stream.next().await {
            if let TurnStreamItem::TextDelta(text) = item.unwrap() {
                return text;
            }
        }
        panic!("missing live text delta while the model response is gated");
    })
    .await
    .unwrap();
    assert_eq!(text, "observed independently");
    drop(stream);
    stage.release();
    let terminal = tokio::time::timeout(DEADLINE, async {
        loop {
            let event = commits.next().await.unwrap().expect("owner still open");
            if let Some(turn) = &event.effect.turn
                && turn.input_id.as_deref() == Some(accepted.input.id.as_str())
                && turn.state != TurnState::Running
            {
                break turn.clone();
            }
        }
    })
    .await
    .unwrap();
    assert_eq!(terminal.state, TurnState::Finished(TurnOutcome::Completed));
    agent.close().await.unwrap();
    assert_eq!(fixture.finish().await.unwrap().len(), 1);
}

#[tokio::test]
async fn restoring_state_keeps_the_saved_instructions_and_creates_a_new_owner() {
    let fixture = FixtureServer::start(Vec::new()).await.unwrap();
    let agent = Agent::builder(target(&fixture))
        .id("saved-agent")
        .system_prompt("saved instructions")
        .build()
        .await
        .unwrap();
    assert!(agent.host().same_instance(agent.clone().host()));
    let saved = agent.export_state().await.unwrap();
    let json = serde_json::to_vec(&saved).unwrap();
    agent.close().await.unwrap();

    let restored = Agent::builder(target(&fixture))
        .system_prompt("replacement instructions")
        .restore(AgentState::from_json(&json, "saved-agent").unwrap())
        .await
        .unwrap();
    assert!(!restored.host().same_instance(agent.host()));
    let saved = restored.host().export_state().await.unwrap().into_current();
    let records = &saved.state.context.records;
    assert_eq!(records.len(), 1);
    assert_eq!(
        records[0].source,
        any_agent::context::ContextSource::Instruction
    );
    assert!(
        matches!(records[0].content.as_slice(), [any_agent::context::ContextContent::Text { text }] if text.as_ref() == "saved instructions")
    );
    restored.close().await.unwrap();
    assert!(fixture.finish().await.unwrap().is_empty());
}

#[tokio::test]
async fn configured_compaction_reduces_committed_history_before_the_next_prompt() {
    let first = "first prompt before compaction";
    let second = "second prompt after compaction";
    let instructions = "Keep the decision about beta.";
    let mut options = CompactionOptions::new(NonZeroU64::MIN, instructions);
    options.requirement = "Summarize the committed conversation.".into();
    let summary_prompt = format!("{instructions}\n\n{}", options.requirement);
    let fixture = FixtureServer::start(vec![
        Step::prompt(
            Protocol::ResponsesHttp,
            first,
            0,
            Reply::Sse(responses_text("We chose beta.", "first-response", MODEL)),
        ),
        Step::prompt(
            Protocol::ResponsesHttp,
            summary_prompt,
            1,
            Reply::Sse(responses_text("Decision: beta.", "summary-response", MODEL)),
        ),
        Step::prompt(
            Protocol::ResponsesHttp,
            second,
            2,
            Reply::Sse(responses_text(
                "Beta remains selected.",
                "second-response",
                MODEL,
            )),
        ),
    ])
    .await
    .unwrap();
    let agent = Agent::builder(target(&fixture))
        .system_prompt("Preserve this instruction.")
        .compaction(options)
        .build()
        .await
        .unwrap();
    tokio::time::timeout(DEADLINE, async { agent.prompt(first).await })
        .await
        .unwrap()
        .unwrap();
    let mut stream = agent.prompt(second).stream().await.unwrap();
    let (compaction, turn) = tokio::time::timeout(DEADLINE, async {
        let mut compaction = None;
        while let Some(item) = stream.next().await {
            match item.unwrap() {
                TurnStreamItem::ContextCompaction(ContextCompactionEvent::Finished {
                    outcome,
                    ..
                }) => {
                    compaction = Some(outcome);
                }
                TurnStreamItem::Completed(turn) => return (compaction, turn),
                _ => {}
            }
        }
        panic!("missing completed Turn");
    })
    .await
    .unwrap();
    agent.close().await.unwrap();
    let requests = fixture.finish().await.unwrap();
    assert!(matches!(
        compaction,
        Some(ContextCompactionOutcome::Changed { .. })
    ));
    assert_eq!(turn.text, "Beta remains selected.");
    assert_eq!(turn.billing.len(), 1);
    assert_eq!(requests.len(), 3);
    assert!(!requests[1].body.to_string().contains(second));
    assert!(requests[2].body.to_string().contains("Decision: beta."));
    assert!(
        requests[2]
            .body
            .to_string()
            .contains("Preserve this instruction.")
    );
}

#[tokio::test]
async fn failed_tool_preparation_retains_its_instance_if_close_fails() {
    struct InvalidAuthor(Arc<AtomicUsize>);

    impl TypedTool for InvalidAuthor {
        const NAME: &'static str = "";
        const DESCRIPTION: &'static str = "Tool with an invalid declaration";
        type Args = serde_json::Value;
        type Context = ();
        type Output = ();
        type Error = std::io::Error;

        async fn execute(&self, _: Self::Args, _: ()) -> Result<(), Self::Error> {
            panic!("an invalid declaration cannot execute");
        }

        async fn close(&self) -> Result<(), Self::Error> {
            match self.0.fetch_add(1, Ordering::Relaxed) {
                0 => Err(std::io::Error::other("first close failed")),
                _ => Ok(()),
            }
        }
    }

    let closes = Arc::new(AtomicUsize::new(0));
    let error = Agent::builder(ModelTarget::openai("fixture-token", MODEL))
        .tool(InvalidAuthor(closes.clone()))
        .build()
        .await
        .unwrap_err();
    let AgentBuildError::UnregisteredToolCleanup {
        initialization,
        mut failures,
    } = error
    else {
        panic!("expected to retain the author after the attempted close");
    };
    assert!(matches!(*initialization, AgentBuildError::Tool(_)));
    assert_eq!(failures.len(), 1);
    assert_eq!(closes.load(Ordering::Relaxed), 1);
    failures[0].retry_close().await.unwrap();
    failures[0].retry_close().await.unwrap();
    assert_eq!(closes.load(Ordering::Relaxed), 2);
}

//! Public-API coverage of the live observation produced while a provider stream is still open.
//!
//! The cases drive real fixture SSE through the Thread so they exercise the decoder, the observation
//! producer and the typed port together, and they read the failure receipt through its public reader.

use std::sync::Arc;
use std::time::Duration;

use any_agent::context::{ContextContent, ContextSource};
use any_agent::model::presentation::PresentationPart;
use any_agent::model::{AggregateChannel, ModelFactory, ModelProgress, ObservedPartIdentity};
use any_agent::thread::{ModelStepLimit, TurnInput};
use pl_model::completion::ModelTextChannel;
use pl_model::completion::{
    CompletionPresentationItem, CompletionPresentationItemKind, CompletionPresentationPart,
    CompletionPresentationPartKind, CompletionRequest, Message, MessageContent, MessageRole,
};
use pl_model::model::{ModelDefinition, ModelTransportProfile};
use pl_model::runtime::{ModelInvocationContext, ModelSession, model_failure_receipt};
use pl_provider_fixture::{FixtureServer, Protocol, Reply, ReplyStage, Step};
use serde_json::{Value, json};

fn model(model_id: &str, profile: ModelTransportProfile) -> ModelDefinition {
    let mut model = ModelDefinition::compatible(model_id);
    model.extra.binding.set_transport(profile);
    model
}

fn user_turn(prompt: &str) -> TurnInput {
    TurnInput {
        turn_id: "live-turn".into(),
        attempt_prefix: "live-attempt".into(),
        content: vec![ContextContent::Text {
            text: Arc::from(prompt),
        }],
        max_model_steps: ModelStepLimit::Limited(1.try_into().expect("one step is a valid limit")),
        cancellation: Default::default(),
    }
}

fn user_message(text: &str) -> Message {
    Message {
        presentation: Default::default(),
        role: MessageRole::User,
        content: MessageContent::text(text),
        reasoning_content: None,
        tool_calls: None,
        tool_result: None,
        metadata: Default::default(),
    }
}

#[tokio::test]
async fn normalized_part_starts_precede_completion_without_ending_prior_reasoning() {
    use any_agent::model::{ObservedItemKind, ObservedPartKind};
    use tokio_util::sync::CancellationToken;
    let reached = CancellationToken::new();
    let release = CancellationToken::new();
    let reasoning = json!({"id":"reasoning","type":"reasoning","status":"completed",
        "content":[{"type":"reasoning_text","text":"thinking"}],"summary":[]});
    let text = json!({"id":"answer","type":"message","role":"assistant","status":"completed",
        "content":[{"type":"output_text","text":"answer"}]});
    let fixture = FixtureServer::start(vec![Step::prompt(
        Protocol::ResponsesHttp, "part beginnings", 0, Reply::GatedSse {
            before: vec![
                json!({"type":"response.created","response":{"id":"beginnings","model":"live-fixture"}}),
                json!({"type":"response.output_item.added","output_index":0,
                    "item":{"id":"reasoning","type":"reasoning","summary":[]}}),
                json!({"type":"response.reasoning_text.delta","item_id":"reasoning","content_index":0,"delta":"think"}),
                json!({"type":"response.reasoning_text.delta","item_id":"reasoning","content_index":0,"delta":"ing"}),
                json!({"type":"response.output_text.delta","item_id":"answer","content_index":0,"delta":"an"}),
                json!({"type":"response.output_text.delta","item_id":"answer","content_index":0,"delta":"swer"}),
            ],
            reached: reached.clone(), release: release.clone(),
            after: vec![
                json!({"type":"response.output_item.done","output_index":0,"item":reasoning}),
                json!({"type":"response.output_item.done","output_index":1,"item":text}),
                json!({"type":"response.completed","response":{"id":"beginnings","model":"live-fixture","output":[reasoning,text]}}),
            ],
        },
    )]).await.unwrap();
    let runtime = pl_model::runtime::new_with_account_id(
        "fixture",
        pl_model::protocol::providers::openai::compatible_endpoint("fixture", fixture.base_url()),
        model("live-fixture", ModelTransportProfile::responses_http()),
    )
    .unwrap();
    let session = ModelFactory::new(pl_model::runtime::ThreadModel::new(runtime, None))
        .open_session()
        .await
        .unwrap();
    let thread = crate::support::start("part-beginnings".into(), session)
        .await
        .unwrap();
    let task = {
        let thread = thread.clone();
        tokio::spawn(async move { thread.run_turn(user_turn("part beginnings")).await })
    };
    let mut subscription = thread.subscribe();
    tokio::time::timeout(Duration::from_secs(10), reached.cancelled())
        .await
        .unwrap();
    let before = tokio::time::timeout(Duration::from_secs(10), async {
        loop {
            let effects = thread.effects().await.unwrap();
            if effects
                .iter()
                .map(|e| e.model_member_starts.len())
                .sum::<usize>()
                == 2
            {
                break effects;
            }
            subscription.next().await.unwrap();
        }
    })
    .await
    .unwrap();
    assert!(
        before.iter().all(|e| e.model_members.is_empty()),
        "text beginning must not fabricate reasoning completion"
    );
    assert!(
        !thread
            .snapshot()
            .context
            .records
            .iter()
            .any(|r| r.source == ContextSource::Assistant)
    );
    let starts: Vec<_> = before
        .iter()
        .flat_map(|e| e.model_member_starts.iter())
        .collect();
    for (start, id, kind) in [
        (starts[0], "reasoning", ObservedPartKind::ReasoningText),
        (starts[1], "answer", ObservedPartKind::OutputText),
    ] {
        let ObservedPartIdentity::Provider(identity) = &start.identity else {
            panic!("real provider part");
        };
        assert_eq!(identity.item_id.as_ref(), id);
        assert_eq!(identity.part, kind);
        assert_eq!(identity.content_index, 0);
        assert_eq!(
            identity.output_index, None,
            "late metadata does not fabricate an earlier index"
        );
    }
    let ObservedPartIdentity::Provider(reasoning_start) = &starts[0].identity else {
        unreachable!()
    };
    assert_eq!(reasoning_start.item_kind, ObservedItemKind::Reasoning);
    release.cancel();
    tokio::time::timeout(Duration::from_secs(10), task)
        .await
        .unwrap()
        .unwrap()
        .unwrap();
    let after = thread.effects().await.unwrap();
    assert_eq!(
        after
            .iter()
            .map(|e| e.model_member_starts.len())
            .sum::<usize>(),
        2,
        "multiple deltas and late final output indices do not repeat starts"
    );
    assert_eq!(
        after.iter().map(|e| e.model_members.len()).sum::<usize>(),
        2
    );
    let last_start = after
        .iter()
        .filter(|e| !e.model_member_starts.is_empty())
        .map(|e| e.sequence)
        .max()
        .unwrap();
    let first_complete = after
        .iter()
        .find(|e| !e.model_members.is_empty())
        .unwrap()
        .sequence;
    assert!(last_start < first_complete);
    thread.close().await.unwrap();
    assert_eq!(fixture.finish().await.unwrap().len(), 1);
}

#[tokio::test]
async fn summary_delta_parts_start_once_before_item_done() {
    exercise_summary_starts(true).await;
}

#[tokio::test]
async fn summary_placeholder_does_not_start_a_part_when_text_begins() {
    exercise_summary_starts(false).await;
}

async fn exercise_summary_starts(with_summary: bool) {
    use any_agent::model::ObservedPartKind;
    use tokio_util::sync::CancellationToken;
    let reached = CancellationToken::new();
    let release = CancellationToken::new();
    let mut before = vec![
        json!({"type":"response.created","response":{"id":"summary-starts","model":"live-fixture"}}),
        json!({"type":"response.output_item.added","output_index":0,
            "item":{"id":"reasoning","type":"reasoning","summary":[]}}),
        json!({"type":"response.reasoning_text.delta","item_id":"reasoning","content_index":0,"delta":"thinking"}),
    ];
    if with_summary {
        // Start index one first: the item-added placeholder must not preempt it with a fake zero.
        for (index, delta) in [(1, "sec"), (1, "ond"), (0, "fir"), (0, "st")] {
            before.push(json!({"type":"response.reasoning_summary_text.delta",
                "item_id":"reasoning","summary_index":index,"delta":delta}));
        }
    }
    before.extend([
        json!({"type":"response.output_text.delta","item_id":"answer","content_index":0,"delta":"an"}),
        json!({"type":"response.output_text.delta","item_id":"answer","content_index":0,"delta":"swer"}),
    ]);
    let summary = if with_summary {
        vec![
            json!({"type":"summary_text","text":"first"}),
            json!({"type":"summary_text","text":"second"}),
        ]
    } else {
        vec![]
    };
    let reasoning = json!({"id":"reasoning","type":"reasoning","status":"completed",
        "content":[{"type":"reasoning_text","text":"thinking"}],"summary":summary});
    let answer = json!({"id":"answer","type":"message","role":"assistant","status":"completed",
        "content":[{"type":"output_text","text":"answer"}]});
    let fixture = FixtureServer::start(vec![Step::prompt(
        Protocol::ResponsesHttp, "summary beginnings", 0, Reply::GatedSse {
            before, reached: reached.clone(), release: release.clone(),
            after: vec![
                json!({"type":"response.output_item.done","output_index":0,"item":reasoning}),
                json!({"type":"response.output_item.done","output_index":1,"item":answer}),
                json!({"type":"response.completed","response":{"id":"summary-starts","model":"live-fixture","output":[reasoning,answer]}}),
            ],
        },
    )]).await.unwrap();
    let runtime = pl_model::runtime::new_with_account_id(
        "fixture",
        pl_model::protocol::providers::openai::compatible_endpoint("fixture", fixture.base_url()),
        model("live-fixture", ModelTransportProfile::responses_http()),
    )
    .unwrap();
    let session = ModelFactory::new(pl_model::runtime::ThreadModel::new(runtime, None))
        .open_session()
        .await
        .unwrap();
    let thread = crate::support::start("summary-beginnings".into(), session)
        .await
        .unwrap();
    let task = {
        let thread = thread.clone();
        tokio::spawn(async move { thread.run_turn(user_turn("summary beginnings")).await })
    };
    tokio::time::timeout(Duration::from_secs(10), reached.cancelled())
        .await
        .unwrap();
    let mut subscription = thread.subscribe();
    let prefix = tokio::time::timeout(Duration::from_secs(10), async {
        loop {
            let effects = thread.effects().await.unwrap();
            if effects
                .iter()
                .flat_map(|e| e.model_member_starts.iter())
                .any(|start| {
                    matches!(&start.identity, ObservedPartIdentity::Provider(p)
                    if p.item_id.as_ref() == "answer")
                })
            {
                break effects;
            }
            subscription.next().await.unwrap();
        }
    })
    .await
    .unwrap();
    let starts: Vec<_> = prefix
        .iter()
        .flat_map(|e| e.model_member_starts.iter())
        .map(|start| {
            let ObservedPartIdentity::Provider(part) = &start.identity else {
                panic!("provider part");
            };
            (part.item_id.as_ref(), part.part, part.content_index)
        })
        .collect();
    let mut expected = vec![("reasoning", ObservedPartKind::ReasoningText, 0)];
    if with_summary {
        expected.extend([
            ("reasoning", ObservedPartKind::SummaryText, 1),
            ("reasoning", ObservedPartKind::SummaryText, 0),
        ]);
    }
    expected.push(("answer", ObservedPartKind::OutputText, 0));
    assert_eq!(
        starts, expected,
        "only actual part deltas may supply summary beginnings"
    );
    assert!(
        prefix.iter().all(|e| e.model_members.is_empty()),
        "text beginning must not fabricate prior reasoning completion"
    );
    let snapshot = thread.snapshot();
    assert_eq!(
        snapshot.attempts.last().unwrap().status,
        any_agent::thread::AttemptStatus::Running
    );
    assert!(snapshot.attempts.last().unwrap().usage.is_none());
    assert!(
        !snapshot
            .context
            .records
            .iter()
            .any(|r| r.source == ContextSource::Assistant)
    );
    release.cancel();
    tokio::time::timeout(Duration::from_secs(10), task)
        .await
        .unwrap()
        .unwrap()
        .unwrap();
    let effects = thread.effects().await.unwrap();
    assert_eq!(
        effects
            .iter()
            .map(|e| e.model_member_starts.len())
            .sum::<usize>(),
        expected.len(),
        "later deltas and final items must not duplicate starts"
    );
    assert_eq!(
        effects.iter().map(|e| e.model_members.len()).sum::<usize>(),
        2
    );
    assert!(
        prefix
            .iter()
            .filter(|e| !e.model_member_starts.is_empty())
            .all(|e| e.sequence
                < effects
                    .iter()
                    .find(|e| !e.model_members.is_empty())
                    .unwrap()
                    .sequence)
    );
    thread.close().await.unwrap();
    assert_eq!(fixture.finish().await.unwrap().len(), 1);
}

#[tokio::test]
async fn late_commentary_phase_corrects_text_metadata_without_final_authorization() {
    use any_agent::thread::{AttemptOutcome, TurnOutcome};
    for initial_phase in [None, Some("commentary"), Some("final_answer")] {
        for with_members in [false, true] {
            let mut added =
                json!({"id":"phase-item","type":"message","role":"assistant","content":[]});
            if let Some(phase) = initial_phase {
                added["phase"] = json!(phase);
            }
            let done = json!({"id":"phase-item","type":"message","role":"assistant",
                "phase":"commentary","status":"completed",
                "content":[{"type":"output_text","text":"working"}]});
            let fixture = FixtureServer::start(vec![Step::prompt(
                Protocol::ResponsesHttp, "late phase", 0, Reply::Sse(vec![
                    json!({"type":"response.created","response":{"id":"phase-response","model":"live-fixture"}}),
                    json!({"type":"response.output_item.added","output_index":0,"item":added}),
                    json!({"type":"response.output_text.delta","item_id":"phase-item","content_index":0,"delta":"work"}),
                    json!({"type":"response.output_text.delta","item_id":"phase-item","content_index":0,"delta":"ing"}),
                    json!({"type":"response.output_item.done","output_index":0,"item":done}),
                    json!({"type":"response.completed","response":{"id":"phase-response","model":"live-fixture","output":[done]}}),
                ]),
            )]).await.unwrap();
            let runtime = pl_model::runtime::new_with_account_id(
                "fixture",
                pl_model::protocol::providers::openai::compatible_endpoint(
                    "fixture",
                    fixture.base_url(),
                ),
                model("live-fixture", ModelTransportProfile::responses_http()),
            )
            .unwrap();
            if with_members {
                let session = ModelFactory::new(pl_model::runtime::ThreadModel::new(runtime, None))
                    .open_session()
                    .await
                    .unwrap();
                let thread = crate::support::start("late-phase".into(), session)
                    .await
                    .unwrap();
                let result = thread.run_turn(user_turn("late phase")).await.unwrap();
                assert_eq!(
                    result.outcome,
                    TurnOutcome::Completed,
                    "the Native turn settles when there are no active Programs"
                );
                let effects = thread.effects().await.unwrap();
                assert_eq!(
                    effects
                        .iter()
                        .map(|e| e.model_member_starts.len())
                        .sum::<usize>(),
                    1
                );
                let members: Vec<_> = effects
                    .iter()
                    .flat_map(|e| e.model_members.iter())
                    .collect();
                assert_eq!(members.len(), 1);
                let receipt = pl_model::runtime::model_member_receipt(members[0]).unwrap();
                assert_eq!(
                    receipt.item.kind,
                    CompletionPresentationItemKind::Text(ModelTextChannel::Commentary)
                );
                assert!(effects.iter().any(|e| matches!(
                    e.attempt.as_ref().map(|a| &a.outcome),
                    Some(AttemptOutcome::Committed(output))
                        if output.turn_action == any_agent::model::ModelTurnAction::Continue
                )));
                thread.close().await.unwrap();
            } else {
                let response = runtime
                    .complete(
                        CompletionRequest::builder()
                            .messages(vec![user_message("late phase")])
                            .build(),
                        ModelInvocationContext::new(ModelSession::default()),
                    )
                    .await
                    .unwrap();
                assert_eq!(response.presentation_items.len(), 1);
                assert_eq!(
                    response.presentation_items[0].kind,
                    CompletionPresentationItemKind::Text(ModelTextChannel::Commentary)
                );
                assert_eq!(response.presentation_items[0].parts[0].text, "working");
            }
            assert_eq!(fixture.finish().await.unwrap().len(), 1);
        }
    }
}

#[tokio::test]
async fn authoritative_member_is_reliable_while_provider_stream_is_still_open() {
    use any_agent::thread::{AttemptOutcome, AttemptStatus};
    use pl_model::runtime::{ModelMemberState, model_member_receipt};

    for (status, expected) in [
        (None, ModelMemberState::Completed),
        (Some("completed"), ModelMemberState::Completed),
        (Some("incomplete"), ModelMemberState::Interrupted),
    ] {
        let mut item = json!({"id":"real-member","type":"message","role":"assistant",
            "content":[{"type":"output_text","text":"authoritative body"}]});
        if let Some(status) = status {
            item["status"] = json!(status);
        }
        let done = json!({"type":"response.output_item.done","output_index":4,"item":item});
        let fixture = FixtureServer::start(vec![Step::prompt(
            Protocol::ResponsesHttp, "reliable member", 0,
            Reply::HangingSse(vec![
                json!({"type":"response.created","response":{"id":"response","model":"live-fixture"}}),
                json!({"type":"response.output_text.delta","item_id":"real-member","output_index":4,
                    "content_index":0,"delta":"untrusted delta"}),
                done.clone(), done,
            ]),
        )]).await.unwrap();
        let runtime = pl_model::runtime::new_with_account_id(
            "fixture",
            pl_model::protocol::providers::openai::compatible_endpoint(
                "fixture",
                fixture.base_url(),
            ),
            model("live-fixture", ModelTransportProfile::responses_http()),
        )
        .unwrap();
        let session = ModelFactory::new(pl_model::runtime::ThreadModel::new(runtime, None))
            .open_session()
            .await
            .unwrap();
        let thread = crate::support::start("reliable-thread".into(), session)
            .await
            .unwrap();
        let input = user_turn("reliable member");
        let cancellation = input.cancellation.clone();
        let task = {
            let thread = thread.clone();
            tokio::spawn(async move { thread.run_turn(input).await })
        };
        let mut snapshots = thread.subscribe();
        let member = tokio::time::timeout(Duration::from_secs(10), async {
            loop {
                if let Some(member) = thread
                    .effects()
                    .await
                    .unwrap()
                    .iter()
                    .flat_map(|effect| effect.model_members.iter())
                    .next()
                    .cloned()
                {
                    break member;
                }
                snapshots.next().await.unwrap();
            }
        })
        .await
        .expect("member is admitted before attempt completion");
        let receipt = model_member_receipt(&member).unwrap();
        assert_eq!(member.generation, 0);
        assert_eq!(
            member.attempt_id,
            thread.snapshot().attempts.last().unwrap().attempt_id
        );
        assert_eq!(receipt.state, expected);
        assert_eq!(receipt.item.provider_item_id, "real-member");
        assert_eq!(receipt.item.output_index, Some(4));
        assert_eq!(receipt.item.parts[0].content_index, 0);
        assert_eq!(receipt.item.parts[0].text, "authoritative body");
        let snapshot = thread.snapshot();
        assert_eq!(
            snapshot.attempts.last().unwrap().status,
            AttemptStatus::Running
        );
        assert!(snapshot.attempts.last().unwrap().usage.is_none());
        assert!(
            !snapshot
                .context
                .records
                .iter()
                .any(|r| r.source == ContextSource::Assistant)
        );
        cancellation.cancel();
        assert!(matches!(
            tokio::time::timeout(Duration::from_secs(10), task)
                .await
                .unwrap()
                .unwrap(),
            Err(any_agent::thread::ThreadError::Cancelled)
        ));
        let effects = thread.effects().await.unwrap();
        let beginnings: Vec<_> = effects
            .iter()
            .filter(|e| !e.model_member_starts.is_empty())
            .collect();
        assert_eq!(beginnings.len(), 1);
        assert!(
            beginnings[0].sequence
                < effects
                    .iter()
                    .find(|e| !e.model_members.is_empty())
                    .unwrap()
                    .sequence
        );
        assert_eq!(
            effects.iter().map(|e| e.model_members.len()).sum::<usize>(),
            1
        );
        let terminal = effects
            .iter()
            .filter_map(|e| e.attempt.as_ref())
            .next_back()
            .unwrap();
        let AttemptOutcome::Cancelled { result: Err(error) } = &terminal.outcome else {
            panic!("cancelled attempt keeps its producer failure");
        };
        assert_eq!(
            model_failure_receipt(error)
                .unwrap()
                .unwrap()
                .presentation_items,
            vec![receipt.item]
        );
        thread.close().await.unwrap();
        fixture.shutdown().await.unwrap();
    }
}

#[tokio::test]
async fn admitted_member_survives_safe_recovery_after_clean_eof() {
    use any_agent::model::{ModelRecoveryPhase, ObservedPartKind};
    use any_agent::thread::{AttemptOutcome, TurnOutcome};
    use pl_model::runtime::{ModelMemberState, model_member_receipt, model_response_receipt};
    let recovered_item = json!({
        "id":"recovered-answer","type":"message","role":"assistant",
        "content":[{"type":"output_text","text":"successful answer"}]
    });
    let fixture = FixtureServer::start(vec![
        Step::prompt(
            Protocol::ResponsesHttp,
            "recover after EOF",
            0,
            // A clean transport EOF, not a provider error event or a gated stream.
            Reply::Sse(vec![
                json!({"type":"response.created","response":{"id":"response","model":"live-fixture"}}),
                json!({"type":"response.output_item.done","output_index":0,"item":{
                    "id":"irrevocable","type":"reasoning",
                    "summary":[{"type":"summary_text","text":"frozen before EOF"}]}}),
            ]),
        ),
        Step::prompt(
            Protocol::ResponsesHttp,
            "recover after EOF",
            1,
            Reply::Sse(vec![
                json!({"type":"response.created","response":{"id":"recovered","model":"live-fixture"}}),
                json!({"type":"response.output_item.done","output_index":0,"item":recovered_item}),
                json!({"type":"response.completed","response":{
                    "id":"recovered","model":"live-fixture","output":[recovered_item]}}),
            ]),
        ),
    ])
    .await
    .unwrap();
    let runtime = pl_model::runtime::new_with_account_id(
        "fixture",
        pl_model::protocol::providers::openai::compatible_endpoint("fixture", fixture.base_url()),
        model("live-fixture", ModelTransportProfile::responses_http()),
    )
    .unwrap();
    let session = ModelFactory::new(pl_model::runtime::ThreadModel::new(runtime, None))
        .open_session()
        .await
        .unwrap();
    let thread = crate::support::start("clean-eof-recovery".into(), session)
        .await
        .unwrap();
    let result = tokio::time::timeout(
        Duration::from_secs(10),
        thread.run_turn(user_turn("recover after EOF")),
    )
    .await
    .unwrap();
    let effects = thread.effects().await.unwrap();
    let members = effects
        .iter()
        .flat_map(|effect| effect.model_members.iter())
        .collect::<Vec<_>>();
    let beginnings: Vec<_> = effects
        .iter()
        .flat_map(|e| e.model_member_starts.iter())
        .collect();
    // Capture the ungated call before any assertion can hide recovery evidence. Only the local
    // fixture's request metadata is included, never request bodies or account configuration.
    let requests_before_assertions = fixture.recorded();
    let request_metadata: Vec<_> = requests_before_assertions
        .iter()
        .map(|request| {
            (
                &request.method,
                &request.path,
                request.accepted,
                &request.diagnostic,
            )
        })
        .collect();
    let member_effects: Vec<_> = effects
        .iter()
        .filter(|effect| {
            !effect.model_members.is_empty()
                || !effect.model_member_starts.is_empty()
                || effect.attempt.is_some()
        })
        .map(|effect| {
            (
                effect.sequence,
                &effect.model_members,
                &effect.model_member_starts,
                &effect.attempt,
            )
        })
        .collect();
    let failure_receipts: Vec<_> = effects
        .iter()
        .filter_map(|effect| {
            let attempt = effect.attempt.as_ref()?;
            let AttemptOutcome::Failed(error) = &attempt.outcome else {
                return None;
            };
            // Serialize the public reader's complete result, including message, providerFailure
            // and partialProgress.observation (generation/recovery), rather than just the preview.
            Some((
                effect.sequence,
                &attempt.attempt_id,
                model_failure_receipt(error).map(|receipt| serde_json::to_string_pretty(&receipt)),
            ))
        })
        .collect();
    let diagnostic = format!(
        "ungated early EOF: turn_result={result:?}\n\
         fixture_request_count={}; request_metadata={request_metadata:#?}\n\
         effects=(sequence, members, starts, attempt): {member_effects:#?}\n\
         decoded_failure_receipts={failure_receipts:#?}",
        requests_before_assertions.len(),
    );
    let completed = result.unwrap_or_else(|error| panic!("{error:?}\n{diagnostic}"));
    assert_eq!(completed.outcome, TurnOutcome::Completed, "{diagnostic}");
    assert_eq!(completed.model_steps, 1, "{diagnostic}");
    assert!(completed.last_output.tool_calls.is_empty(), "{diagnostic}");
    let snapshot = thread.snapshot();
    // Completed attempts are exported to effects, not retained in the live snapshot.
    let attempt_id = &completed.last_output.attempt_id;
    assert!(
        effects
            .iter()
            .filter_map(|effect| effect.attempt.as_ref())
            .all(|attempt| &attempt.attempt_id == attempt_id && attempt.retry_of.is_none()),
        "{diagnostic}"
    );
    assert_eq!(
        effects
            .iter()
            .filter(|effect| matches!(
                effect.attempt.as_ref().map(|attempt| &attempt.outcome),
                Some(AttemptOutcome::Running)
            ))
            .count(),
        1,
        "{diagnostic}"
    );
    assert_eq!(members.len(), 2, "{diagnostic}");
    assert_eq!(beginnings.len(), 2, "{diagnostic}");
    let mut receipts = Vec::new();
    for (index, generation, id, kind, text, part_kind) in [
        (
            0,
            0,
            "irrevocable",
            CompletionPresentationItemKind::Reasoning,
            "frozen before EOF",
            ObservedPartKind::SummaryText,
        ),
        (
            1,
            1,
            "recovered-answer",
            CompletionPresentationItemKind::Text(ModelTextChannel::Final),
            "successful answer",
            ObservedPartKind::OutputText,
        ),
    ] {
        let member = members[index];
        assert_eq!(member.generation, generation, "{diagnostic}");
        assert_eq!(&member.attempt_id, attempt_id, "{diagnostic}");
        assert_eq!(member.turn_id, "live-turn", "{diagnostic}");
        assert_eq!(member.member_id, id, "{diagnostic}");
        let receipt =
            model_member_receipt(member).unwrap_or_else(|error| panic!("{error:?}\n{diagnostic}"));
        assert_eq!(receipt.state, ModelMemberState::Completed, "{diagnostic}");
        assert_eq!(
            receipt.item,
            CompletionPresentationItem {
                provider_item_id: id.into(),
                output_index: Some(0),
                kind,
                parts: vec![CompletionPresentationPart {
                    content_index: 0,
                    provider_part_id: None,
                    kind: if generation == 0 {
                        CompletionPresentationPartKind::SummaryText
                    } else {
                        CompletionPresentationPartKind::OutputText
                    },
                    text: text.into(),
                }],
            },
            "{diagnostic}"
        );
        let start = beginnings[index];
        assert_eq!(start.generation, generation, "{diagnostic}");
        assert_eq!(start.attempt_id, member.attempt_id, "{diagnostic}");
        assert_eq!(start.turn_id, member.turn_id, "{diagnostic}");
        let ObservedPartIdentity::Provider(identity) = &start.identity else {
            panic!("expected provider start identity\n{diagnostic}");
        };
        assert_eq!(identity.item_id.as_ref(), id, "{diagnostic}");
        assert_eq!(identity.part, part_kind, "{diagnostic}");
        assert_eq!(identity.content_index, 0, "{diagnostic}");
        receipts.push(receipt);
    }
    let terminal = effects
        .iter()
        .filter_map(|effect| effect.attempt.as_ref())
        .next_back()
        .unwrap_or_else(|| panic!("missing terminal attempt\n{diagnostic}"));
    assert_eq!(&terminal.attempt_id, attempt_id, "{diagnostic}");
    let AttemptOutcome::Committed(output) = &terminal.outcome else {
        panic!("safe recovery must commit only the successful generation\n{diagnostic}");
    };
    let response = model_response_receipt(output)
        .unwrap_or_else(|error| panic!("{error:?}\n{diagnostic}"))
        .unwrap_or_else(|| panic!("missing success receipt\n{diagnostic}"))
        .response;
    assert_eq!(
        response.presentation_items,
        vec![receipts[1].item.clone()],
        "{diagnostic}"
    );
    assert_eq!(
        response.content.as_deref(),
        Some("successful answer"),
        "{diagnostic}"
    );
    assert!(response.reasoning_content.is_none(), "{diagnostic}");
    assert_eq!(response.orchestration.transport_attempts, 2, "{diagnostic}");
    assert_eq!(response.observation.generation, 1, "{diagnostic}");
    assert_eq!(response.observation.failed.len(), 1, "{diagnostic}");
    let failed = &response.observation.failed[0];
    assert_eq!(failed.generation, 0, "{diagnostic}");
    assert!(
        failed
            .message
            .contains("provider stream ended before completion"),
        "clean EOF must remain distinguishable from a provider error\n{diagnostic}"
    );
    assert_eq!(
        failed
            .parts
            .iter()
            .map(|part| part.text())
            .collect::<String>(),
        "frozen before EOF",
        "{diagnostic}"
    );
    assert_eq!(
        response.observation.recovery.as_ref().unwrap().phase,
        ModelRecoveryPhase::Recovered,
        "{diagnostic}"
    );
    let assistant_records: Vec<_> = snapshot
        .context
        .records
        .iter()
        .filter(|record| record.source == ContextSource::Assistant)
        .collect();
    assert_eq!(assistant_records.len(), 1, "{diagnostic}");
    assert_eq!(
        assistant_records[0]
            .content
            .iter()
            .filter_map(|content| match content {
                ContextContent::Text { text } => Some(text.as_ref()),
                _ => None,
            })
            .collect::<Vec<_>>(),
        vec!["successful answer"],
        "{diagnostic}"
    );
    assert_eq!(assistant_records[0].content, output.content, "{diagnostic}");
    // The opaque assistant receipt intentionally retains failed display observations. Only its
    // successful replay becomes model input; do not confuse the receipt's diagnostics with input.
    let replay = serde_json::to_string(response.replay.as_ref().unwrap()).unwrap();
    assert!(replay.contains("successful answer"), "{diagnostic}");
    assert!(!replay.contains("frozen before EOF"), "{diagnostic}");
    thread.close().await.unwrap();
    let requests = fixture.finish().await.unwrap_or_else(|error| {
        panic!("only the safe recovery request is expected: {error:?}\n{diagnostic}")
    });
    assert_eq!(requests.len(), 2, "{diagnostic}");
    assert!(
        requests.iter().all(|request| request.accepted),
        "{diagnostic}"
    );
    assert!(requests[0].body["input"].is_array(), "{diagnostic}");
    assert_eq!(
        requests[0].body["input"], requests[1].body["input"],
        "{diagnostic}"
    );
    assert!(
        requests[1].body.get("previous_response_id").is_none(),
        "{diagnostic}"
    );
}

#[tokio::test]
async fn admitted_member_survives_early_eof_and_retry_failure() {
    use any_agent::model::ObservedPartIdentity;
    use any_agent::thread::AttemptOutcome;
    use pl_model::runtime::model_member_receipt;
    let fixture = FixtureServer::start(vec![
        Step::prompt(
            Protocol::ResponsesHttp,
            "retry with retained member",
            0,
            Reply::Sse(vec![
                json!({"type":"response.created","response":{"id":"response","model":"live-fixture"}}),
                json!({"type":"response.output_item.done","output_index":0,"item":{
                    "id":"irrevocable","type":"reasoning",
                    "summary":[{"type":"summary_text","text":"frozen before EOF"}]}}),
            ]),
        ),
        Step::prompt(
            Protocol::ResponsesHttp,
            "retry with retained member",
            1,
            Reply::HttpError {
                status: 400,
                code: "invalid_request_error".into(),
                message: "permanent retry failure".into(),
            },
        ),
    ])
    .await
    .unwrap();
    let runtime = pl_model::runtime::new_with_account_id(
        "fixture",
        pl_model::protocol::providers::openai::compatible_endpoint("fixture", fixture.base_url()),
        model("live-fixture", ModelTransportProfile::responses_http()),
    )
    .unwrap();
    let session = ModelFactory::new(pl_model::runtime::ThreadModel::new(runtime, None))
        .open_session()
        .await
        .unwrap();
    let thread = crate::support::start("retained-member".into(), session)
        .await
        .unwrap();
    let result = tokio::time::timeout(
        Duration::from_secs(10),
        thread.run_turn(user_turn("retry with retained member")),
    )
    .await
    .unwrap();
    assert!(result.is_err());
    let effects = thread.effects().await.unwrap();
    let members = effects
        .iter()
        .flat_map(|effect| effect.model_members.iter())
        .collect::<Vec<_>>();
    assert_eq!(members.len(), 1);
    assert_eq!(members[0].generation, 0);
    let beginnings: Vec<_> = effects
        .iter()
        .flat_map(|e| e.model_member_starts.iter())
        .collect();
    assert_eq!(beginnings.len(), 1);
    let receipt = model_member_receipt(members[0]).unwrap();
    assert_eq!(receipt.item.provider_item_id, "irrevocable");
    assert_eq!(receipt.item.parts[0].text, "frozen before EOF");
    let failed = effects
        .iter()
        .filter_map(|effect| effect.attempt.as_ref())
        .next_back()
        .unwrap();
    let AttemptOutcome::Failed(error) = &failed.outcome else {
        panic!("a permanent retry failure must not commit the earlier member to context");
    };
    let failure = model_failure_receipt(error).unwrap().unwrap();
    assert_eq!(
        failure.provider_failure.unwrap().code.as_deref(),
        Some("invalid_request_error")
    );
    assert!(failure.presentation_items.is_empty());
    let progress = failure.partial_progress.unwrap();
    assert!(progress.parts().is_empty());
    let observation = progress.observation();
    assert_eq!(observation.generation, 1);
    assert_eq!(observation.failed.len(), 1);
    assert_eq!(observation.failed[0].generation, members[0].generation);
    assert_eq!(observation.failed[0].parts.len(), 1);
    let ObservedPartIdentity::Provider(identity) = observation.failed[0].parts[0].identity() else {
        panic!("the retained part must keep its provider identity");
    };
    assert_eq!(identity.item_id.as_ref(), receipt.item.provider_item_id);
    assert_eq!(identity.output_index, receipt.item.output_index);
    assert_eq!(
        observation.failed[0].parts[0].text(),
        receipt.item.parts[0].text
    );
    assert!(
        !thread
            .snapshot()
            .context
            .records
            .iter()
            .any(|record| record.source == ContextSource::Assistant)
    );
    thread.close().await.unwrap();
    let requests = fixture
        .finish()
        .await
        .expect("one retry with the same prepared input");
    assert_eq!(requests.len(), 2);
    assert_eq!(requests[0].body["input"], requests[1].body["input"]);
}

#[tokio::test]
async fn reasoning_raw_and_summary_zero_indices_match_reliable_member_and_final_receipt() {
    use any_agent::thread::AttemptOutcome;
    use pl_model::runtime::{ModelMemberState, model_member_receipt, model_response_receipt};
    let item = json!({
        "id":"reasoning-both", "type":"reasoning", "status":"completed",
        "content":[{"id":"raw-part","type":"reasoning_text","text":"authoritative raw"}],
        "summary":[{"id":"summary-part","type":"summary_text","text":"authoritative summary"}]
    });
    let fixture = FixtureServer::start(vec![Step::prompt(
        Protocol::ResponsesHttp, "reasoning namespaces", 0,
        Reply::Sse(vec![
            json!({"type":"response.created","response":{"id":"both-response","model":"live-fixture"}}),
            json!({"type":"response.output_item.done","output_index":3,"item":item}),
            json!({"type":"response.completed","response":{
                "id":"both-response","model":"live-fixture","output":[item]}}),
        ]),
    )]).await.unwrap();
    let runtime = pl_model::runtime::new_with_account_id(
        "fixture",
        pl_model::protocol::providers::openai::compatible_endpoint("fixture", fixture.base_url()),
        model("live-fixture", ModelTransportProfile::responses_http()),
    )
    .unwrap();
    let session = ModelFactory::new(pl_model::runtime::ThreadModel::new(runtime, None))
        .open_session()
        .await
        .unwrap();
    let thread = crate::support::start("reasoning-namespaces".into(), session)
        .await
        .unwrap();
    let result = thread.run_turn(user_turn("reasoning namespaces")).await;
    assert!(
        result.is_ok(),
        "both provider arrays have their own valid index zero: {result:?}"
    );
    let effects = thread.effects().await.unwrap();
    let members = effects
        .iter()
        .flat_map(|e| e.model_members.iter())
        .collect::<Vec<_>>();
    assert_eq!(members.len(), 1);
    let receipt = model_member_receipt(members[0]).unwrap();
    assert_eq!(receipt.state, ModelMemberState::Completed);
    assert_eq!(receipt.item.provider_item_id, "reasoning-both");
    assert_eq!(receipt.item.output_index, Some(3));
    let starts: Vec<_> = effects
        .iter()
        .filter(|e| !e.model_member_starts.is_empty())
        .collect();
    assert_eq!(
        starts
            .iter()
            .map(|e| e.model_member_starts.len())
            .sum::<usize>(),
        2
    );
    assert!(starts.iter().all(|e| {
        e.sequence
            < effects
                .iter()
                .find(|e| !e.model_members.is_empty())
                .unwrap()
                .sequence
    }));
    assert_eq!(
        receipt.item.parts,
        vec![
            CompletionPresentationPart {
                content_index: 0,
                provider_part_id: Some("raw-part".into()),
                kind: CompletionPresentationPartKind::ReasoningText,
                text: "authoritative raw".into(),
            },
            CompletionPresentationPart {
                content_index: 0,
                provider_part_id: Some("summary-part".into()),
                kind: CompletionPresentationPartKind::SummaryText,
                text: "authoritative summary".into(),
            },
        ]
    );
    let terminal = effects
        .iter()
        .filter_map(|e| e.attempt.as_ref())
        .next_back()
        .unwrap();
    let AttemptOutcome::Committed(output) = &terminal.outcome else {
        panic!("valid raw and summary parts must commit the final canonical response");
    };
    assert_eq!(
        model_response_receipt(output)
            .unwrap()
            .unwrap()
            .response
            .presentation_items,
        vec![receipt.item]
    );
    thread.close().await.unwrap();
    assert_eq!(fixture.finish().await.unwrap().len(), 1);
}

/// Runs one hanging fixture stream through a Thread and returns the first live snapshot the predicate
/// accepts, so the observation is read while the provider stream is still open.
async fn observed_progress(
    prompt: &str,
    protocol: Protocol,
    profile: ModelTransportProfile,
    events: Vec<Value>,
    accept: impl Fn(&ModelProgress) -> bool,
) -> ModelProgress {
    let fixture = FixtureServer::start(vec![Step::prompt(
        protocol,
        prompt,
        0,
        Reply::HangingSse(events),
    )])
    .await
    .expect("fixture starts");
    let runtime = pl_model::runtime::new_with_account_id(
        "fixture",
        pl_model::protocol::providers::openai::compatible_endpoint("fixture", fixture.base_url()),
        model("live-fixture", profile),
    )
    .expect("fixture endpoint is valid");
    let session = ModelFactory::new(pl_model::runtime::ThreadModel::new(runtime, None))
        .open_session()
        .await
        .expect("model session opens");
    let thread = crate::support::start("live-thread".into(), session)
        .await
        .expect("thread starts");
    let progress = {
        let mut subscription = thread.subscribe();
        let input = user_turn(prompt);
        let cancellation = input.cancellation.clone();
        let turn = thread.run_turn(input);
        tokio::pin!(turn);
        let observed = tokio::time::timeout(Duration::from_secs(10), async {
            loop {
                let snapshot = tokio::select! {
                    _ = &mut turn => panic!("the turn ended before the live observation arrived"),
                    snapshot = subscription.next() => snapshot.expect("thread stays open"),
                };
                if let Some(active) = snapshot.model_progress.as_ref()
                    && accept(&active.progress)
                {
                    break active.progress.clone();
                }
            }
        })
        .await
        .expect("live observation arrives before the stream ends");
        // Cancel the in-flight turn before closing the fixture so the transport does not spend
        // seconds running retry backoff against a torn-down server.
        cancellation.cancel();
        let _ = tokio::time::timeout(Duration::from_secs(10), turn).await;
        let _ = fixture.shutdown().await;
        observed
    };
    // The pinned turn future was dropped with its scope, so its borrow of the Thread is gone and the
    // handle can be released here.
    drop(thread);
    progress
}

/// One reasoning item that closes, then two text blocks in the same channel that keep streaming.
fn reasoning_then_same_channel_text_blocks() -> Vec<Value> {
    vec![
        json!({"type":"response.created","response":{"id":"live-stream","model":"live-fixture"}}),
        json!({"type":"response.output_item.added","output_index":0,
            "item":{"id":"reasoning-1","type":"reasoning","summary":[]}}),
        json!({"type":"response.reasoning_summary_text.delta","item_id":"reasoning-1",
            "output_index":0,"summary_index":0,"delta":"ponder"}),
        json!({"type":"response.output_item.done","output_index":0,
            "item":{"id":"reasoning-1","type":"reasoning",
                "summary":[{"type":"summary_text","text":"ponder"}]}}),
        json!({"type":"response.output_item.added","output_index":1,
            "item":{"id":"message-1","type":"message","role":"assistant","phase":"final_answer","content":[]}}),
        json!({"type":"response.output_text.delta","item_id":"message-1",
            "output_index":1,"content_index":0,"delta":"answer"}),
        json!({"type":"response.output_item.added","output_index":2,
            "item":{"id":"message-2","type":"message","role":"assistant","phase":"final_answer","content":[]}}),
        json!({"type":"response.output_text.delta","item_id":"message-2",
            "output_index":2,"content_index":0,"delta":"again"}),
    ]
}

#[tokio::test]
async fn a_closed_item_does_not_freeze_later_blocks_of_the_same_channel() {
    let progress = observed_progress(
        "live prompt",
        Protocol::ResponsesHttp,
        ModelTransportProfile::responses_http(),
        reasoning_then_same_channel_text_blocks(),
        |progress| progress.parts().iter().any(|part| part.text() == "again"),
    )
    .await;

    assert_eq!(
        progress
            .observed_part("reasoning-1", PresentationPart::SummaryText(0))
            .expect("the reasoning item is observed")
            .text(),
        "ponder"
    );
    assert_eq!(
        progress
            .observed_part("message-1", PresentationPart::OutputText(0))
            .expect("the text block that opened after the reasoning item closed")
            .text(),
        "answer"
    );
    assert_eq!(
        progress
            .observed_part("message-2", PresentationPart::OutputText(0))
            .expect("a second block of the same channel stays its own identity")
            .text(),
        "again"
    );
    // Real provider item boundaries replaced the aggregate, so no channel body is kept alongside it.
    assert!(progress.channel(AggregateChannel::Text).is_none());
    assert!(progress.channel(AggregateChannel::Reasoning).is_none());
}

/// One stable text part that grows, plus a later part of its own identity.
fn text_growth_then_a_new_part() -> Vec<Value> {
    vec![
        json!({"type":"response.created","response":{"id":"live-stream","model":"live-fixture"}}),
        json!({"type":"response.output_item.added","output_index":0,
            "item":{"id":"message-1","type":"message","role":"assistant","phase":"final_answer","content":[]}}),
        json!({"type":"response.output_text.delta","item_id":"message-1",
            "output_index":0,"content_index":0,"delta":"a"}),
        json!({"type":"response.output_text.delta","item_id":"message-1",
            "output_index":0,"content_index":0,"delta":"b"}),
        json!({"type":"response.output_item.added","output_index":1,
            "item":{"id":"message-2","type":"message","role":"assistant","phase":"final_answer","content":[]}}),
        json!({"type":"response.output_text.delta","item_id":"message-2",
            "output_index":1,"content_index":0,"delta":"c"}),
    ]
}

/// One part that grows, then enough further parts that the first part stops being the growing tail
/// before it grows again.
fn text_growth_across_a_chunk_boundary() -> Vec<Value> {
    let mut events = vec![
        json!({"type":"response.created","response":{"id":"live-stream","model":"live-fixture"}}),
        json!({"type":"response.output_item.added","output_index":0,
            "item":{"id":"message-1","type":"message","role":"assistant","phase":"final_answer","content":[]}}),
        json!({"type":"response.output_text.delta","item_id":"message-1",
            "output_index":0,"content_index":0,"delta":"a"}),
    ];
    // More parts than one shared chunk, so `message-1` leaves the growing tail.
    for index in 0..66_u32 {
        let item = format!("filler-{index}");
        events.push(json!({"type":"response.output_item.added","output_index": index + 1,
            "item":{"id":item.clone(),"type":"message","role":"assistant","phase":"final_answer","content":[]}}));
        events.push(json!({"type":"response.output_text.delta","item_id":item,
            "output_index": index + 1,"content_index":0,"delta":"x"}));
    }
    events.push(
        json!({"type":"response.output_text.delta","item_id":"message-1",
        "output_index":0,"content_index":0,"delta":"b"}),
    );
    events.push(json!({"type":"response.output_item.added","output_index":67,
        "item":{"id":"message-2","type":"message","role":"assistant","phase":"final_answer","content":[]}}));
    events.push(
        json!({"type":"response.output_text.delta","item_id":"message-2",
        "output_index":67,"content_index":0,"delta":"c"}),
    );
    events
}

#[tokio::test]
async fn a_held_snapshot_stays_immutable_while_the_same_part_keeps_growing() {
    // A consumer that cloned one frame must keep exactly that frame even though the producer keeps
    // appending to the same identity and then opens a new one. The producer edits the shared part
    // list in place only while the watch owns its only reference; holding this clone is what forces
    // the copy-on-write that keeps the delivered frame intact.
    let held_stage = ReplyStage::new();
    let grown_stage = ReplyStage::new();
    let mut prefix = text_growth_then_a_new_part();
    let growth = prefix.split_off(3);
    let fixture = FixtureServer::start(vec![Step::prompt(
        Protocol::ResponsesHttp,
        "live prompt",
        0,
        ReplyStage::staged(vec![prefix, growth, vec![]], &[&held_stage, &grown_stage]),
    )])
    .await
    .expect("fixture starts");
    let runtime = pl_model::runtime::new_with_account_id(
        "fixture",
        pl_model::protocol::providers::openai::compatible_endpoint("fixture", fixture.base_url()),
        model("live-fixture", ModelTransportProfile::responses_http()),
    )
    .expect("fixture endpoint is valid");
    let session = ModelFactory::new(pl_model::runtime::ThreadModel::new(runtime, None))
        .open_session()
        .await
        .expect("model session opens");
    let thread = crate::support::start("live-thread".into(), session)
        .await
        .expect("thread starts");
    let mut subscription = thread.subscribe();
    let turn = thread.run_turn(user_turn("live prompt"));
    tokio::pin!(turn);
    let (held, grown) = tokio::time::timeout(Duration::from_secs(10), async {
        let mut held: Option<ModelProgress> = None;
        loop {
            let snapshot = tokio::select! {
                _ = &mut turn => panic!("the turn ended before both observations arrived"),
                snapshot = subscription.next() => snapshot.expect("thread stays open"),
            };
            let Some(active) = snapshot.model_progress.as_ref() else {
                continue;
            };
            let progress = &active.progress;
            let part = |item: &str| {
                progress
                    .observed_part(item, PresentationPart::OutputText(0))
                    .map(|part| part.text())
            };
            if held.is_none() && part("message-1").as_deref() == Some("a") {
                // The coalescing watch must deliver this frame before growth is released.
                held = Some(progress.clone());
                held_stage.release();
            }
            if let Some(frame) = held.as_ref()
                && part("message-1").as_deref() == Some("ab")
                && part("message-2").as_deref() == Some("c")
            {
                let frames = (frame.clone(), progress.clone());
                grown_stage.release();
                break frames;
            }
        }
    })
    .await
    .expect("both observations arrive before the stream ends");
    // This deliberately live reply has no terminal response: close its owner instead of relying
    // on provider shutdown to settle the turn. Both joins share the original cleanup deadline.
    tokio::time::timeout(Duration::from_secs(10), async {
        thread.close().await.expect("the observation owner closes");
        let _ = turn.await;
    })
    .await
    .expect("the observed thread and turn close");
    fixture.shutdown().await.expect("fixture shuts down");

    // The frame the consumer kept is byte-for-byte the one it saw: the same identity kept streaming
    // after it, but appending to a shared list never mutates a snapshot a consumer already holds.
    assert_eq!(
        held.observed_part("message-1", PresentationPart::OutputText(0))
            .expect("the held frame kept the part it delivered")
            .text(),
        "a"
    );
    assert!(
        held.observed_part("message-2", PresentationPart::OutputText(0))
            .is_none(),
        "a part opened after the held frame is not grafted onto it"
    );
    // The newest frame carries the appended bytes and the new part under their stable identities.
    assert_eq!(
        grown
            .observed_part("message-1", PresentationPart::OutputText(0))
            .expect("the same identity keeps growing")
            .text(),
        "ab"
    );
    assert_eq!(
        grown
            .observed_part("message-2", PresentationPart::OutputText(0))
            .expect("the part opened later has its own identity")
            .text(),
        "c"
    );
}

#[tokio::test]
async fn a_held_snapshot_survives_the_growth_of_a_chunk_it_shared() {
    // The part list is shared in chunks, so the frame a consumer holds keeps exactly what it saw
    // even after the chunk it shared has filled, become an immutable chunk, and been edited again by
    // a later delta on the same identity. The producer only ever reproduces the chunk it edits.
    let held_stage = ReplyStage::new();
    let grown_stage = ReplyStage::new();
    let mut prefix = text_growth_across_a_chunk_boundary();
    let growth = prefix.split_off(3);
    let fixture = FixtureServer::start(vec![Step::prompt(
        Protocol::ResponsesHttp,
        "live prompt",
        0,
        ReplyStage::staged(vec![prefix, growth, vec![]], &[&held_stage, &grown_stage]),
    )])
    .await
    .expect("fixture starts");
    let runtime = pl_model::runtime::new_with_account_id(
        "fixture",
        pl_model::protocol::providers::openai::compatible_endpoint("fixture", fixture.base_url()),
        model("live-fixture", ModelTransportProfile::responses_http()),
    )
    .expect("fixture endpoint is valid");
    let session = ModelFactory::new(pl_model::runtime::ThreadModel::new(runtime, None))
        .open_session()
        .await
        .expect("model session opens");
    let thread = crate::support::start("live-thread".into(), session)
        .await
        .expect("thread starts");
    let mut subscription = thread.subscribe();
    let turn = thread.run_turn(user_turn("live prompt"));
    tokio::pin!(turn);
    let (held, grown) = tokio::time::timeout(Duration::from_secs(10), async {
        let mut held: Option<ModelProgress> = None;
        loop {
            let snapshot = tokio::select! {
                _ = &mut turn => panic!("the turn ended before both observations arrived"),
                snapshot = subscription.next() => snapshot.expect("thread stays open"),
            };
            let Some(active) = snapshot.model_progress.as_ref() else {
                continue;
            };
            let progress = &active.progress;
            let part = |item: &str| {
                progress
                    .observed_part(item, PresentationPart::OutputText(0))
                    .map(|part| part.text())
            };
            if held.is_none() && part("message-1").as_deref() == Some("a") {
                // Hold this frame while it still shares the chunk the producer keeps editing.
                held = Some(progress.clone());
                held_stage.release();
            }
            if let Some(frame) = held.as_ref()
                && part("message-1").as_deref() == Some("ab")
                && part("message-2").as_deref() == Some("c")
            {
                let frames = (frame.clone(), progress.clone());
                grown_stage.release();
                break frames;
            }
        }
    })
    .await
    .expect("both observations arrive before the stream ends");
    // This deliberately live reply has no terminal response: close its owner instead of relying
    // on provider shutdown to settle the turn. Both joins share the original cleanup deadline.
    tokio::time::timeout(Duration::from_secs(10), async {
        thread.close().await.expect("the observation owner closes");
        let _ = turn.await;
    })
    .await
    .expect("the observed thread and turn close");
    fixture.shutdown().await.expect("fixture shuts down");

    // The frame the consumer kept is exactly the one it saw, even though a later delta edited the
    // chunk it shared with the newest snapshot.
    assert_eq!(
        held.observed_part("message-1", PresentationPart::OutputText(0))
            .expect("the held frame kept the part it delivered")
            .text(),
        "a"
    );
    assert!(
        held.observed_part("message-2", PresentationPart::OutputText(0))
            .is_none(),
        "a part opened after the held frame is not grafted onto it"
    );
    assert!(
        held.len() < grown.len(),
        "the frame was held before the list finished growing ({} vs {})",
        held.len(),
        grown.len()
    );
    // The newest frame carries the appended bytes, every part in between, and the new part.
    assert!(
        grown.len() >= 68,
        "one observation per provider item is still observed ({})",
        grown.len()
    );
    assert_eq!(
        grown
            .observed_part("filler-65", PresentationPart::OutputText(0))
            .expect("the part opened after the held frame is still observed")
            .text(),
        "x"
    );
    assert_eq!(
        grown
            .observed_part("message-1", PresentationPart::OutputText(0))
            .expect("the same identity keeps growing")
            .text(),
        "ab"
    );
    assert_eq!(
        grown
            .observed_part("message-2", PresentationPart::OutputText(0))
            .expect("the part opened later has its own identity")
            .text(),
        "c"
    );
}

#[tokio::test]
async fn multiple_summary_indices_of_one_item_stay_distinct_parts() {
    // Two summaries of one reasoning item arrive before it closes, so the `summary_index` the
    // provider reported must already be the part identity: a regression that folds every summary
    // into `SummaryText(0)` would hide the second part until the terminal item rewrote it.
    let events = vec![
        json!({"type":"response.created","response":{"id":"live-stream","model":"live-fixture"}}),
        json!({"type":"response.output_item.added","output_index":0,
            "item":{"id":"reasoning-1","type":"reasoning","summary":[]}}),
        json!({"type":"response.reasoning_summary_text.delta","item_id":"reasoning-1",
            "output_index":0,"summary_index":0,"delta":"first"}),
        json!({"type":"response.reasoning_summary_text.delta","item_id":"reasoning-1",
            "output_index":0,"summary_index":1,"delta":"second"}),
        json!({"type":"response.output_item.added","output_index":1,
            "item":{"id":"message-1","type":"message","role":"assistant","phase":"final_answer","content":[]}}),
        json!({"type":"response.output_text.delta","item_id":"message-1",
            "output_index":1,"content_index":0,"delta":"answer"}),
    ];
    let progress = observed_progress(
        "multi summary",
        Protocol::ResponsesHttp,
        ModelTransportProfile::responses_http(),
        events,
        |progress| {
            progress
                .observed_part("reasoning-1", PresentationPart::SummaryText(1))
                .is_some()
        },
    )
    .await;

    assert_eq!(
        progress
            .observed_part("reasoning-1", PresentationPart::SummaryText(0))
            .expect("the first summary keeps its own index")
            .text(),
        "first"
    );
    assert_eq!(
        progress
            .observed_part("reasoning-1", PresentationPart::SummaryText(1))
            .expect("the second summary is its own part, not folded into index zero")
            .text(),
        "second"
    );
}

#[tokio::test]
async fn reasoning_delta_without_item_id_resolves_the_announced_output_index() {
    let events = vec![
        json!({"type":"response.created","response":{"id":"live-stream","model":"live-fixture"}}),
        json!({"type":"response.output_item.added","output_index":1,
            "item":{"id":"reasoning-1","type":"reasoning","summary":[]}}),
        // No `item_id`: the identity is the item the `output_index` was announced for.
        json!({"type":"response.reasoning_text.delta","output_index":1,
            "content_index":0,"delta":"ponder"}),
        json!({"type":"response.output_item.added","output_index":2,
            "item":{"id":"message-2","type":"message","role":"assistant","phase":"final_answer","content":[]}}),
        json!({"type":"response.output_text.delta","item_id":"message-2",
            "output_index":2,"content_index":0,"delta":"answer"}),
    ];
    let progress = observed_progress(
        "raw reasoning",
        Protocol::ResponsesHttp,
        ModelTransportProfile::responses_http(),
        events,
        |progress| {
            progress
                .observed_part("message-2", PresentationPart::OutputText(0))
                .is_some()
        },
    )
    .await;

    assert_eq!(
        progress
            .observed_part("reasoning-1", PresentationPart::ReasoningText(0))
            .expect("the announced item owns the reasoning delta that omitted its id")
            .text(),
        "ponder"
    );
    assert_eq!(
        progress
            .observed_part("message-2", PresentationPart::OutputText(0))
            .expect("the answer keeps its own identity")
            .text(),
        "answer"
    );
    // Raw reasoning is a provider part of its own; it is neither a summary nor an aggregate.
    assert!(
        progress
            .observed_part("reasoning-1", PresentationPart::SummaryText(0))
            .is_none()
    );
    assert!(progress.channel(AggregateChannel::Reasoning).is_none());
}

#[tokio::test]
async fn chat_reasoning_content_streams_before_the_answer_as_its_own_channel() {
    let events = vec![
        json!({"choices":[{"delta":{"reasoning_content":"ponder"}}]}),
        json!({"choices":[{"delta":{"content":"answer"}}]}),
    ];
    let progress = observed_progress(
        "chat thinking",
        Protocol::Chat,
        ModelTransportProfile::chat_completions_http(),
        events,
        |progress| progress.channel(AggregateChannel::Text).is_some(),
    )
    .await;

    assert_eq!(
        progress
            .channel(AggregateChannel::Reasoning)
            .expect("chat reasoning content is observed as the raw reasoning channel")
            .text(),
        "ponder"
    );
    assert_eq!(
        progress
            .channel(AggregateChannel::Text)
            .expect("the answer is observed on its own channel")
            .text(),
        "answer"
    );
    // Chat reports no provider item identity, so no fabricated provider item stands in for it.
    assert!(
        progress
            .parts()
            .iter()
            .all(|part| matches!(part.identity(), ObservedPartIdentity::Aggregate { .. }))
    );
}

#[tokio::test]
async fn opaque_reasoning_does_not_crowd_out_the_answer() {
    let mut output: Vec<_> = (0..64)
        .map(|index| {
            json!({"id":format!("r-{index}"),"type":"reasoning","summary":[],
            "encrypted_content":format!("opaque-{index}")})
        })
        .collect();
    output.push(json!({"id":"answer","type":"message","role":"assistant",
        "content":[{"type":"output_text","text":"done"}]}));
    let mut events = vec![json!({"type":"response.created",
        "response":{"id":"response","model":"live-fixture"}})];
    events.extend(output.iter().enumerate().map(|(index, item)| {
        json!({"type":"response.output_item.done","output_index":index,"item":item})
    }));
    events.push(json!({"type":"response.completed",
        "response":{"id":"response","model":"live-fixture","output":output}}));
    let fixture = FixtureServer::start(vec![Step::prompt(
        Protocol::ResponsesHttp,
        "budget prompt",
        0,
        Reply::Sse(events),
    )])
    .await
    .unwrap();
    let runtime = pl_model::runtime::new_with_account_id(
        "fixture",
        pl_model::protocol::providers::openai::compatible_endpoint("fixture", fixture.base_url()),
        model("live-fixture", ModelTransportProfile::responses_http()),
    )
    .unwrap();
    let session = ModelFactory::new(pl_model::runtime::ThreadModel::new(runtime, None))
        .open_session()
        .await
        .unwrap();
    let thread = crate::support::start("opaque-reasoning-thread".into(), session)
        .await
        .unwrap();
    let result = thread.run_turn(user_turn("budget prompt")).await;
    let effects = thread.effects().await.unwrap();
    thread.close().await.unwrap();
    assert_eq!(fixture.finish().await.unwrap().len(), 1);
    result.unwrap();
    assert_eq!(
        effects
            .iter()
            .flat_map(|effect| effect.model_members.iter())
            .map(|member| member.member_id.as_str())
            .collect::<Vec<_>>(),
        ["answer"]
    );
}

#[tokio::test]
async fn steer_during_responses_stream_preserves_only_public_text_without_waiting_for_eof() {
    check_stream_followup(StreamFollowup::Steer).await;
}

#[tokio::test]
async fn stop_and_continue_sends_explicit_intent_after_the_interrupted_reply() {
    check_stream_followup(StreamFollowup::Resume).await;
}

#[tokio::test]
async fn new_message_after_stop_has_no_implicit_continue() {
    check_stream_followup(StreamFollowup::NewMessage).await;
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum StreamFollowup {
    Steer,
    Resume,
    NewMessage,
}

async fn check_stream_followup(action: StreamFollowup) {
    use any_agent::thread::{
        ResumeRequest,
        input::{InputDriverOptions, InputPurpose, ThreadInput},
    };
    const RESUME: &str =
        "The user has chosen to continue. Please resume the previous task from where it left off.";
    let prompt = if action == StreamFollowup::Resume {
        RESUME
    } else {
        "expand it"
    };
    let held = ReplyStage::new();
    let next = ReplyStage::new();
    let fixture = FixtureServer::start(vec![
        Step::prompt(Protocol::ResponsesHttp, "initial question", 0, held.gated(vec![
            json!({"type":"response.created","response":{"id":"old","model":"live-fixture"}}),
            json!({"type":"response.output_item.added","output_index":0,
                "item":{"id":"reasoning","type":"reasoning","summary":[]}}),
            json!({"type":"response.reasoning_text.delta","item_id":"reasoning","content_index":0,"delta":"private-thought"}),
            json!({"type":"response.output_item.added","output_index":1,
                "item":{"id":"tool-item","call_id":"call_0","type":"function_call","name":"read_file","arguments":""}}),
            json!({"type":"response.function_call_arguments.delta","item_id":"tool-item","call_id":"call_0","delta":"{\"path\":\"private-arg"}),
            json!({"type":"response.output_text.delta","item_id":"answer","content_index":0,"delta":"visible-prefix"}),
        ], vec![])),
        Step::prompt(Protocol::ResponsesHttp, prompt, 1, next.gated(vec![],
            pl_provider_fixture::responses_text("expanded", "replacement", "live-fixture"))),
    ]).await.unwrap();
    let runtime = pl_model::runtime::new_with_account_id(
        "fixture",
        pl_model::protocol::providers::openai::compatible_endpoint("fixture", fixture.base_url()),
        model("live-fixture", ModelTransportProfile::responses_http()),
    )
    .unwrap();
    let session = ModelFactory::new(pl_model::runtime::ThreadModel::new(runtime, None))
        .open_session()
        .await
        .unwrap();
    let thread = crate::support::start("insert-in-stream".into(), session)
        .await
        .unwrap();
    let run = {
        let thread = thread.clone();
        let mut turn = user_turn("initial question");
        turn.max_model_steps = ModelStepLimit::Limited(3.try_into().unwrap());
        tokio::spawn(async move { thread.run_turn(turn).await })
    };
    let mut updates = thread.subscribe();
    tokio::time::timeout(Duration::from_secs(5), async {
        while !thread.snapshot().model_progress.as_ref().is_some_and(|p| {
            p.progress
                .parts()
                .iter()
                .any(|part| part.text() == "visible-prefix")
        }) {
            updates.next().await.expect("running response");
        }
    })
    .await
    .expect("the owner must already have observed the body");
    let driver = InputDriverOptions {
        max_model_steps: ModelStepLimit::Unlimited,
    };
    if action != StreamFollowup::Steer {
        let execution = thread.snapshot().execution.unwrap().id;
        assert!(thread.interrupt_execution(execution).await.unwrap());
        tokio::time::timeout(Duration::from_secs(3), async {
            while thread.snapshot().execution.is_some() {
                updates.next().await.expect("settling stop");
            }
        })
        .await
        .expect("stop must settle without EOF");
    }
    if action == StreamFollowup::Resume {
        thread
            .resume_execution(
                ResumeRequest {
                    operation_id: "resume".into(),
                    expected_continuation_token: thread.snapshot().continuation.unwrap().id,
                    request_digest: None,
                },
                driver,
            )
            .await
            .unwrap();
    } else {
        thread
            .submit_input(
                ThreadInput {
                    id: "second".into(),
                    purpose: InputPurpose::Message,
                    payload: any_agent::context::OpaquePayload::text("expand it"),
                    context: vec![crate::support::text("expand it")],
                },
                (action == StreamFollowup::NewMessage).then_some(driver),
            )
            .await
            .unwrap();
    }
    let replacement = tokio::time::timeout(Duration::from_secs(3), next.wait_reached()).await;
    assert!(!held.is_released());
    held.release();
    next.release();
    replacement.expect("replacement must reach HTTP before the original stream is released");
    let done = tokio::time::timeout(Duration::from_secs(5), run)
        .await
        .unwrap()
        .unwrap();
    if action == StreamFollowup::Steer {
        assert_eq!(done.unwrap().model_steps, 2);
    } else {
        assert!(matches!(done, Err(any_agent::ThreadError::Cancelled)));
        tokio::time::timeout(Duration::from_secs(5), async {
            while thread.snapshot().execution.is_some() {
                updates.next().await.expect("resumed response");
            }
        })
        .await
        .expect("second turn settled");
    }
    thread.close().await.unwrap();
    let requests = fixture.finish().await.unwrap();
    assert_eq!(requests.len(), 2);
    let input = requests[1].body["input"].to_string();
    assert_eq!(input.matches("visible-prefix").count(), 1, "{input}");
    assert!(
        requests[1].body["input"]
            .as_array()
            .unwrap()
            .iter()
            .any(|item| item["role"] == "assistant" && item.to_string().contains("visible-prefix")),
        "{input}"
    );
    assert!(
        input.contains("未完成回复")
            && !input.contains("private-thought")
            && !input.contains("private-arg")
            && !input.contains("call_0"),
        "{input}"
    );
    assert!(input.find("visible-prefix").unwrap() < input.find(prompt).unwrap());
    assert_eq!(
        input.matches(RESUME).count(),
        usize::from(action == StreamFollowup::Resume)
    );
    if action != StreamFollowup::Steer {
        assert!(
            input
                .find("The user stopped the previous execution.")
                .unwrap()
                < input.find(prompt).unwrap()
        );
    }
}

#[expect(
    dead_code,
    reason = "shared isolated fixtures also serve other integration test binaries"
)]
mod support;

use anyhow::{Context, Result, ensure};
use base64::{Engine as _, engine::general_purpose::STANDARD};

use pl_studio_runtime::history::*;
use pl_studio_runtime::timeline::{
    ConversationEvent, ConversationFeed, LiveStatusPhase, TimelineItem, TimelinePatch,
};
use pl_studio_runtime::{StudioProductFrame, StudioProductTopic, ThreadWorkspaceMode, TurnState};
use std::path::Path;
use support::{Environment, pending_interaction, prompt_step, reached};

fn demand() -> HistoryDemand {
    HistoryDemand::default()
}

#[tokio::test]
async fn cold_recovery_interrupts_a_suspended_plan_without_replaying_its_program() -> Result<()> {
    use any_agent::thread::{
        interactions::InteractionState,
        task::{TaskKind, TaskStatus},
    };
    use pl_studio_runtime::{
        InteractionPurpose, InteractionResolution, InteractionStatus, StudioError, StudioErrorCode,
        UserInputAnswer, UserInputResolution,
    };

    const PROMPT: &str = "reopened-plan";
    const INPUT: &str = "input-reopened-plan";
    let plan = "# Restart plan\n\nImplement the approved isolated task and report its result.";
    let mut env = Environment::new(
        vec![prompt_step(
            PROMPT,
            0,
            support::program_reply(
                "plan_transition",
                "saved-plan",
                serde_json::json!({"targetState":"awaitingConfirmation","expectedRevision":0,"content":plan}),
            ),
        )],
        vec![],
    ).await?;
    let result = tokio::time::timeout(support::integration_test_deadline()?, async {
        let id = env
            .start(ThreadWorkspaceMode::Local, PROMPT)
            .await?
            .thread
            .id;
        let feed = env.runtime.open_conversation_feed(&id, 64).await?;
        let (original, pending) = pending_interaction(&feed, INPUT).await?;
        ensure!(matches!(
            pending.scope.purpose,
            InteractionPurpose::AgentSessionPlanConfirmation(_)
        ));
        feed.close().await;

        let mut persistence = env
            .runtime
            .subscribe_product_topic(StudioProductTopic::PersistenceQueue)
            .await?;
        let suspended = loop {
            if let Some(saved) = support::find_saved(&env.home, &id)?
                && saved.current.state.interactions.values().any(|record| {
                    record.request.turn_id == original.id
                        && record.state == InteractionState::Pending
                })
                && saved.current.state.tasks.values().any(|task| {
                    task.turn_id == original.id
                        && task.kind == TaskKind::Program
                        && !task.status.is_terminal()
                })
            {
                break saved;
            }
            ensure!(
                persistence.recv().await?.is_some(),
                "persistence queue ended before saving the suspended Plan"
            );
        };
        drop(persistence);
        // Reopen the last live checkpoint after resources have been released, as if the
        // process had stopped before the normal shutdown checkpoint could replace it.
        env.restart_after_shutdown(|| {
            std::fs::write(suspended.root.join("current.json"), suspended.current_bytes)?;
            Ok(())
        })
        .await?;
        let rejection = env
            .runtime
            .resolve_interaction(
                "approve-interrupted-plan".into(),
                id.clone(),
                pending.revision,
                pending.interaction_id.clone(),
                InteractionResolution::UserInput(UserInputResolution {
                    answers: std::collections::HashMap::from([(
                        pl_studio_runtime::AGENT_SESSION_PLAN_CONFIRMATION_QUESTION_ID.into(),
                        UserInputAnswer {
                            answers: vec!["Approve".into()],
                        },
                    )]),
                }),
            )
            .await
            .expect_err("approval must not resume an interrupted program");
        ensure!(
            rejection
                .downcast_ref::<StudioError>()
                .is_some_and(|error| matches!(
                    error.code,
                    StudioErrorCode::NotFound | StudioErrorCode::StaleRevision
                )),
            "unexpected rejection: {rejection:#}"
        );
        env.runtime.synchronize_thread_observation(&id).await?;
        let meta = env.runtime.thread_session_meta(&id).await?;
        ensure!(
            meta.active_turn.is_none()
                && meta.interactions.iter().any(|interaction| {
                    interaction.interaction_id == pending.interaction_id
                        && interaction.status() == InteractionStatus::Cancelled
                }),
            "cold recovery left the old Plan actionable: {meta:?}"
        );
        env.runtime.shutdown_runtime().await?;
        let restored = support::saved(&env.home, &id).await?;
        for task in suspended.current.state.tasks.values().filter(|task| {
            task.turn_id == original.id
                && task.kind == TaskKind::Program
                && !task.status.is_terminal()
        }) {
            ensure!(
                restored
                    .current
                    .state
                    .tasks
                    .get(&task.id)
                    .is_some_and(|task| task.status == TaskStatus::Interrupted),
                "suspended Program {} did not restore as interrupted",
                task.id
            );
        }
        ensure!(
            env.root_provider.recorded().len() == 1,
            "cold recovery or rejected approval invoked a model"
        );
        Ok(())
    })
    .await
    .context("cold Plan recovery did not settle")
    .and_then(std::convert::identity);
    env.finish(result).await
}

#[tokio::test]
async fn ordinary_question_answer_resumes_the_original_program_and_turn() -> Result<()> {
    use pl_provider_fixture::{
        GUI_QUESTION_HISTORY_LABEL_ANSWER, GUI_QUESTION_HISTORY_NOTES_ANSWER,
        GUI_QUESTION_HISTORY_PROMPT, GUI_QUESTION_HISTORY_STYLE_ANSWER, RequestMatch,
    };
    use pl_studio_runtime::{InteractionResolution, UserInputResolution};
    let continuation = pl_provider_fixture::ReplyStage::new();
    let mut steps = pl_provider_fixture::gui_question_history_script();
    steps
        .iter_mut()
        .find(|step| matches!(step.request, RequestMatch::InteractionAnswers { .. }))
        .context("question answer fixture step")?
        .reply = support::held_reply(&continuation, "question-continued");
    let env = Environment::new(steps, vec![]).await?;
    let result = tokio::time::timeout(support::integration_test_deadline()?, async {
        let id = env
            .start(ThreadWorkspaceMode::Local, GUI_QUESTION_HISTORY_PROMPT)
            .await?
            .thread
            .id;
        let input = format!("input-{GUI_QUESTION_HISTORY_PROMPT}");
        let feed = env.runtime.open_conversation_feed(&id, 64).await?;
        let (original, pending) = pending_interaction(&feed, &input).await?;
        let answers: UserInputResolution =
            serde_json::from_str(&pl_provider_fixture::gui_question_history_answers_json())?;
        env.runtime
            .resolve_interaction(
                "answer-current-question".into(),
                id.clone(),
                pending.revision,
                pending.interaction_id,
                InteractionResolution::UserInput(answers),
            )
            .await?;
        // The fixture reaches this gate only after the original Program returns the exact answers.
        reached(&continuation).await?;
        env.runtime.synchronize_thread_observation(&id).await?;
        let resumed = feed
            .session_meta_snapshot()
            .active_turn
            .context("resumed original Turn")?;
        ensure!(
            resumed.id == original.id
                && resumed.input_id == original.input_id
                && matches!(resumed.state, TurnState::Running(_)),
            "answer replaced the original Turn: {resumed:?}"
        );
        continuation.release();
        let terminal = support::terminal(&env.runtime, &id, Some(&input)).await?;
        ensure!(
            terminal.id == original.id && matches!(terminal.state, TurnState::Completed(_)),
            "original Turn did not complete: {terminal:?}"
        );
        let mut saw_question = false;
        let mut saw_program = false;
        while !saw_question || !saw_program {
            let event = feed.next_event().await.context("feed ended before tool history")?;
            if let ConversationEvent::Timeline(TimelinePatch::Append { items }) = event {
                for item in items {
                    match item {
                        TimelineItem::StandaloneTool { tool_name, deferred, .. }
                            if tool_name == "request_user_input" =>
                        {
                            let event = deferred.context("deferred question contents")?;
                            let item = feed.read_boundary_detail(event.event_id).await?;
                            let TimelineItem::StandaloneTool { deferred: Some(detail), .. } = item
                            else {
                                anyhow::bail!("question detail lost its logical directory");
                            };
                            let catalog = detail.catalog.context("question directory reference")?;
                            let answers = [
                                GUI_QUESTION_HISTORY_STYLE_ANSWER,
                                GUI_QUESTION_HISTORY_NOTES_ANSWER,
                                GUI_QUESTION_HISTORY_LABEL_ANSWER,
                            ];
                            let keys = (0..answers.len())
                                .map(|position| format!("tool.user-input.answer.{position}.0"))
                                .collect();
                            let page = feed.read_event_contents(catalog, None, keys).await?;
                            ensure!(page.contents.len() == answers.len() && page.next.is_none());
                            for (body, expected) in page.contents.iter().zip(answers) {
                                let window = feed.read_body_window(body, 0, 4096).await?;
                                ensure!(
                                    window.eof && window.text.as_deref() == Some(expected),
                                    "the public question receipt lost an original answer"
                                );
                            }
                            saw_question = true;
                        }
                        TimelineItem::WorkGroup { after_boundary_seq, before_boundary_seq, .. } => {
                            let members = feed
                                .load_work_group_members(after_boundary_seq, before_boundary_seq, None, 32)
                                .await?.members;
                            saw_program |= members.iter().any(|member| {
                                matches!(&member.kind, pl_studio_runtime::timeline::MemberHeadKind::ToolCall {
                                    tool_name, status, ..
                                } if tool_name == "run_code" && status == "succeeded")
                            });
                        }
                        _ => {}
                    }
                }
            }
        }
        let reader = env.runtime.open_history_reader(&id, HISTORY_PROTOCOL_VERSION).await?;
        let page = reader
            .events_page(HistoryEventsQuery::AllEvents, None, None, demand())
            .await?;
        for tool in ["request_user_input", "run_code"] {
            let original = page.entries.iter().find(|event| {
                event.kind == HistoryEventKind::ToolCompleted
                    && event.tool_name.as_deref() == Some(tool)
            }).with_context(|| format!("missing saved {tool} completion"))?;
            let detail = reader.read_event(original.event_id.clone(), demand()).await?;
            let envelope = decode_event_envelope(&detail)?;
            ensure!(
                envelope.bodies.iter().all(|body|
                    body.key != "native.tool-task.v2"
                ),
                "the public {tool} event advertised a private body"
            );
            let listed = reader.list_bodies(original.event_id.clone(), None, demand()).await?;
            ensure!(
                listed.entries.iter().all(|entry| entry.reference.body_key != "native.tool-task.v2"),
                "the public {tool} body list advertised an internal receipt"
            );
        }
        reader.close().await;
        feed.close().await;
        Ok(())
    })
    .await
    .context("ordinary question continuation did not settle")
    .and_then(std::convert::identity);
    continuation.release();
    env.finish(result).await
}

#[tokio::test]
async fn transparent_program_forwarding_preserves_each_questions_public_result() -> Result<()> {
    use pl_provider_fixture::{Protocol, RealtimeToolCall, Reply, ReplyStage, RequestMatch, Step};
    use pl_studio_runtime::timeline::WorkGroupMember;
    use pl_studio_runtime::{InteractionResolution, UserInputResolution};
    use serde_json::{Value, json};

    const PROMPT: &str = "Resolve two question fixtures";
    const CALL: &str = "forward-two-questions";
    const FIRST: &str = "synthetic-first-question-answer";
    const SECOND: &str = "synthetic-second-question-answer";
    let pause = ReplyStage::new();
    let arguments = json!({"input": r#"--! wake_ms=-1
local args = {questions={{id="answer", header="Fixture", question="Value?"}}}
local first = tools.request_user_input(args)
local second = tools.request_user_input(args)
return {first, second}"#});
    let env = Environment::new(
        vec![
            prompt_step(
                PROMPT,
                0,
                Reply::Sse(pl_provider_fixture::responses_tool_calls(
                    CALL,
                    support::MODEL,
                    &[RealtimeToolCall {
                        item_id: CALL,
                        call_id: CALL,
                        name: "run_code",
                        arguments: arguments.to_string(),
                    }],
                )),
            ),
            Step {
                protocol: Protocol::ResponsesHttp,
                request: RequestMatch::ToolOutput {
                    call_id: CALL.into(),
                    marker: FIRST.into(),
                    step: 1,
                },
                reply: support::held_reply(&pause, "forwarded-questions-accepted"),
                optional: false,
            },
        ],
        vec![],
    )
    .await?;
    let result = tokio::time::timeout(support::integration_test_deadline()?, async {
        let id = env
            .start(ThreadWorkspaceMode::Local, PROMPT)
            .await?
            .thread
            .id;
        let input = format!("input-{PROMPT}");
        let feed = env.runtime.open_conversation_feed(&id, 64).await?;
        let (original, first) = pending_interaction(&feed, &input).await?;
        let first_id = first.interaction_id.clone();
        for (index, answer) in [FIRST, SECOND].into_iter().enumerate() {
            let pending = loop {
                let (turn, pending) = pending_interaction(&feed, &input).await?;
                ensure!(turn.id == original.id, "question moved to another Turn");
                if index == 0 || pending.interaction_id != first_id {
                    break pending;
                }
                feed.next_event()
                    .await
                    .context("second question never became pending")?;
            };
            let resolution: UserInputResolution =
                serde_json::from_value(json!({"answers": {"answer": {"answers": [answer]}}}))?;
            env.runtime
                .resolve_interaction(
                    format!("answer-question-{index}"),
                    id.clone(),
                    pending.revision,
                    pending.interaction_id,
                    InteractionResolution::UserInput(resolution),
                )
                .await?;
        }
        reached(&pause).await?;
        let private: Vec<Value> = support::receipt(&env.root_provider, CALL)?
            .as_array()
            .cloned()
            .context("private Program did not return both results")?;
        ensure!(private.len() == 2, "private Program lost a child result");
        for (result, value) in private.iter().zip([FIRST, SECOND]) {
            ensure!(
                result["answers"] == json!({"answer": {"answers": [value]}}),
                "private provider result differed from the submitted answer"
            );
        }

        loop {
            let event = feed
                .next_event()
                .await
                .context("feed ended before the Program result")?;
            if let ConversationEvent::LiveStatus(snapshot) = event
                && let LiveStatusPhase::Working { items, .. } = snapshot.phase
                && items.iter().any(|item| {
                    matches!(item,
                    WorkGroupMember::ToolCall { tool_name, status, .. }
                    if tool_name == "run_code" && status == "succeeded")
                })
            {
                ensure!(
                    !serde_json::to_string(&items)?.contains("native.tool-task.v2"),
                    "live work advertised an internal receipt"
                );
                break;
            }
        }

        pause.release();
        let terminal = support::terminal(&env.runtime, &id, Some(&input)).await?;
        ensure!(terminal.id == original.id && matches!(terminal.state, TurnState::Completed(_)));
        let members = feed
            .load_work_group_members(None, None, None, 32)
            .await?
            .members;
        ensure!(
            members.iter().any(|member| matches!(&member.kind,
                pl_studio_runtime::timeline::MemberHeadKind::ToolCall { tool_name, status, .. }
                if tool_name == "run_code" && status == "succeeded")),
            "work group lost the parent completion"
        );
        ensure!(
            !serde_json::to_string(&members)?.contains("native.tool-task.v2"),
            "work group advertised an internal receipt"
        );
        feed.close().await;
        env.runtime.shutdown_runtime().await?;

        let saved = support::saved(&env.home, &id).await?;
        let reader = HistoryStore::open_reader(
            &saved.root.join("history.sqlite"),
            &id,
            HistoryLimits::default(),
        )
        .await?;
        let page = reader
            .events_page(HistoryEventsQuery::AllEvents, None, None, demand())
            .await?;
        let mut questions = 0;
        let mut visible_answers = std::collections::BTreeSet::new();
        let mut parent_seen = false;
        for event in page
            .entries
            .iter()
            .filter(|event| event.kind == HistoryEventKind::ToolCompleted)
        {
            let detail = reader.read_event(event.event_id.clone(), demand()).await?;
            let payload = decode_event_envelope(&detail)?;
            ensure!(
                payload
                    .bodies
                    .iter()
                    .all(|entry| entry.key != "native.tool-task.v2"),
                "cold history advertised an internal execution receipt"
            );
            match event.tool_name.as_deref() {
                Some("run_code") => {
                    ensure!(
                        payload.data["state"]["output"]["forwardedCallIds"]
                            .as_array()
                            .is_some_and(|calls| calls.len() == 2),
                        "the real Program did not produce both forwarding identities"
                    );
                    ensure!(
                        payload
                            .bodies
                            .iter()
                            .any(|entry| entry.key == "tool.output-artifacts"),
                        "the cold parent lost its ordinary forwarded artifacts"
                    );
                    parent_seen = true;
                }
                Some("request_user_input") => {
                    questions += 1;
                    for answer in [FIRST, SECOND] {
                        if payload
                            .bodies
                            .iter()
                            .any(|entry| entry.inline_text.as_deref() == Some(answer))
                        {
                            let artifacts = payload
                                .bodies
                                .iter()
                                .find(|entry| entry.key == "tool.output-artifacts")
                                .and_then(|entry| entry.reference.clone())
                                .context("the ordinary sibling lost its public artifact")?;
                            let body = reader.read_body(artifacts.clone(), 0, 1024).await?;
                            reader.verify_body(artifacts).await?;
                            ensure!(
                                std::str::from_utf8(&body.bytes)?.contains(answer),
                                "ordinary artifact lost its answer"
                            );
                            visible_answers.insert(answer);
                        }
                    }
                }
                _ => {}
            }
        }
        ensure!(
            questions == 2 && visible_answers.len() == 2 && parent_seen,
            "cold history lost a tool result"
        );
        reader.close().await;
        Ok(())
    })
    .await
    .context("two-question Program did not settle")
    .and_then(std::convert::identity);
    pause.release();
    env.finish(result).await
}

fn saved_streaming_prefix(home: &Path, id: &str, head: &str) -> Result<Option<support::Saved>> {
    let Some(saved) = support::find_saved(home, id)? else {
        return Ok(None);
    };
    let Some(call) = saved.current.model_call.as_ref() else {
        return Ok(None);
    };
    let any_agent::thread::current::SavedModelPhase::Streaming { stream } = &call.phase else {
        return Ok(None);
    };
    let stream = pl_model::completion::ModelStreamCurrent::decode(stream)?;
    Ok(stream
        .content_parts
        .iter()
        .any(|part| part.text == head)
        .then_some(saved))
}

async fn wait_for_streaming_text(feed: &ConversationFeed, expected: &str) -> Result<()> {
    loop {
        match feed.next_event().await {
            Some(ConversationEvent::LiveStatus(status)) if matches!(status.phase, LiveStatusPhase::StreamingText { ref text, .. } if text == expected) =>
            {
                return Ok(());
            }
            Some(_) => {}
            None => anyhow::bail!("ConversationFeed ended before the expected streaming text"),
        }
    }
}

#[tokio::test(flavor = "current_thread")]
async fn real_prompt_and_saved_stream_are_independent_from_the_later_immutable_history()
-> Result<()> {
    use pl_provider_fixture::ReplyStage;

    let _tracing = tracing::subscriber::set_default(
        tracing_subscriber::fmt()
            .with_env_filter(tracing_subscriber::EnvFilter::from_default_env())
            .with_test_writer()
            .with_ansi(false)
            .without_time()
            .finish(),
    );
    let stage = ReplyStage::new();
    let terminal_stage = ReplyStage::new();
    let head = "流".repeat(33_000);
    let delta = "中🙂";
    let streamed_prefix = format!("{head}{delta}");
    let tail = "🎉完整终稿";
    let expected = format!("{streamed_prefix}{tail}").into_bytes();
    let mut frames = pl_provider_fixture::responses_text_chunks(
        &[&head, delta, tail],
        "current-history",
        support::MODEL,
    );
    let first_delta = frames
        .iter()
        .position(|frame| frame["type"] == "response.output_text.delta")
        .context("fixture output delta")?;
    let terminal = frames.split_off(first_delta + 2);
    let middle = frames.split_off(first_delta + 1);
    let reply = ReplyStage::staged(vec![frames, middle, terminal], &[&stage, &terminal_stage]);
    let mut env = Environment::new(vec![prompt_step("current-history", 0, reply)], vec![]).await?;
    let watchdog = support::integration_test_deadline()?;
    let checkpoint = std::cell::Cell::new("start the real worker");
    let result = tokio::time::timeout(watchdog, async {
        let thread = env
            .start(ThreadWorkspaceMode::Local, "current-history")
            .await?;
        let id = thread.thread.id;
        let history_demand = HistoryDemand::default();
        checkpoint.set("open the live feed");
        let feed = env.runtime.open_conversation_feed(&id, 64).await?;
        checkpoint.set("wait for the provider to send the first prefix");
        reached(&stage).await?;
        checkpoint.set("read the first streaming prefix from the feed");
        wait_for_streaming_text(&feed, &head).await?;
        // Live text and SessionMeta arrive separately while the provider is held.
        checkpoint.set("read the active Turn in SessionMeta");
        let owner_epoch = loop {
            let live_meta = feed.session_meta_snapshot();
            if live_meta.active_turn.is_some_and(|turn| {
                turn.input_id.as_deref() == Some("input-current-history")
                    && matches!(turn.state, TurnState::Running(_))
            }) {
                break live_meta.owner_epoch;
            }
            ensure!(
                feed.next_event().await.is_some(),
                "feed ended before the active Turn"
            );
        };

        // Subscribe before checking disk so a save between the read and recv is visible.
        checkpoint.set("read the independently saved Current prefix");
        let mut persistence = env
            .runtime
            .subscribe_product_topic(StudioProductTopic::PersistenceQueue)
            .await?;
        let saved_stream = loop {
            if let Some(saved) = saved_streaming_prefix(&env.home, &id, &head)? {
                break saved;
            }
            let frame = persistence
                .recv()
                .await?
                .context("persistence queue ended before current.json saved the prefix")?;
            if let StudioProductFrame::Lagged { dropped, .. } = frame {
                anyhow::bail!("lost {dropped} persistence events while waiting for current.json");
            }
        };
        drop(persistence);
        ensure!(saved_stream.current.saved_runtime_epoch.to_string() == owner_epoch);
        let current_path = saved_stream.root.join("current.json");

        checkpoint.set("establish the initial durable History cut");
        env.runtime.synchronize_thread_observation(&id).await?;
        let archive = env
            .runtime
            .open_history_reader(&id, HISTORY_PROTOCOL_VERSION)
            .await?;
        let before_deltas = archive.head().await?;
        tracing::debug!(target: "conversation_work", probe = "pure_deltas_begin");
        let released = std::time::Instant::now();
        stage.release();
        checkpoint.set("wait for the provider to send the second delta");
        reached(&terminal_stage).await?;
        checkpoint.set("read the second delta from the feed");
        wait_for_streaming_text(&feed, &streamed_prefix).await?;
        tracing::debug!(target: "conversation_work",
            stream_to_live_us = released.elapsed().as_micros() as u64);
        env.runtime.synchronize_thread_observation(&id).await?;
        tracing::debug!(target: "conversation_work", probe = "pure_deltas_end");
        ensure!(
            archive.head().await? == before_deltas,
            "pure stream deltas entered immutable History"
        );
        archive.close().await;
        let released = std::time::Instant::now();
        terminal_stage.release();
        checkpoint.set("read the committed final assistant body");
        let terminal_item = loop {
            match feed.next_event().await {
                Some(ConversationEvent::Timeline(TimelinePatch::Append { items })) => {
                    if let Some(found) = items
                        .into_iter()
                        .find(|item| matches!(item, TimelineItem::AssistantText { .. }))
                    {
                        break found;
                    }
                }
                Some(_) => {}
                None => anyhow::bail!("ConversationFeed ended before assistant item committed"),
            }
        };
        tracing::debug!(target: "conversation_work",
            terminal_to_timeline_us = released.elapsed().as_micros() as u64);
        let TimelineItem::AssistantText {
            body_ref,
            text: inline_or_head,
            ..
        } = terminal_item
        else {
            unreachable!();
        };
        let full_text = if let Some(reference) = body_ref {
            let mut offset = 0u64;
            let mut collected = Vec::new();
            loop {
                let win = feed.read_body_window(&reference, offset, 64 * 1024).await?;
                ensure!(
                    win.offset == offset,
                    "body window skipped the requested offset"
                );
                let bytes = match win.text {
                    Some(text) => text.into_bytes(),
                    None => {
                        STANDARD.decode(win.bytes_base64.context("missing body window bytes")?)?
                    }
                };
                ensure!(win.eof || !bytes.is_empty(), "body window made no progress");
                offset += bytes.len() as u64;
                collected.extend(bytes);
                if win.eof {
                    break;
                }
            }
            collected
        } else {
            inline_or_head.into_bytes()
        };
        ensure!(
            full_text == expected,
            "committed assistant body differs from provider output"
        );
        let turn = support::completed_prompt(&env.runtime, &id, "current-history").await?;
        ensure!(matches!(turn.state, TurnState::Completed(_)));
        feed.close().await;

        // Inject only while closed. The independent History API must work without Current.
        checkpoint.set("read cold History with a broken Current file");
        env.restart_after_shutdown(|| {
            std::fs::write(&current_path, b"broken current JSON")?;
            Ok(())
        })
        .await?;
        let history = env
            .runtime
            .open_history_reader(&id, HISTORY_PROTOCOL_VERSION)
            .await?;
        let originals = history
            .events_page(
                HistoryEventsQuery::TextOriginals,
                None,
                None,
                history_demand,
            )
            .await?;
        ensure!(
            originals.next.is_none(),
            "fixture text originals exceed one page"
        );
        let mut assistant_text = originals.entries.iter().filter(|event| {
            event
                .original
                .as_ref()
                .is_some_and(|original| original.original_kind == HistoryEntityKind::Text)
        });
        let final_text = assistant_text
            .next()
            .context("final text original not found in History")?;
        ensure!(
            assistant_text.next().is_none(),
            "stream persisted extra text originals"
        );
        ensure!(final_text.turn_id.as_deref() == Some(turn.id.as_str()));
        let envelope = decode_event_envelope(final_text)?;
        ensure!(
            envelope
                .bodies
                .iter()
                .any(|entry| entry.key == "body" && entry.reference.is_some()),
            "long final text lost its durable body reference"
        );
        ensure!(
            read_event_body_bytes(&history, final_text, "body", None)
                .await?
                .as_deref()
                == Some(expected.as_slice()),
            "durable History body differs from the final text original"
        );
        history.close().await;

        checkpoint.set("reopen the saved prefix without activating execution");
        env.restart_after_shutdown(|| {
            std::fs::write(&current_path, &saved_stream.current_bytes)?;
            Ok(())
        })
        .await?;
        let opening = std::time::Instant::now();
        let cold = env.runtime.open_conversation_feed(&id, 64).await?;
        tracing::debug!(target: "conversation_work",
            cold_feed_open_us = opening.elapsed().as_micros() as u64);
        let cold_meta = cold.session_meta_snapshot();
        ensure!(
            cold_meta.owner_epoch == owner_epoch
                && !cold_meta.execution_present
                && cold_meta.active_turn.is_none(),
            "passive cold reading must retain saved provenance without activating a new Core owner"
        );
        cold.close().await;
        ensure!(
            cold_meta.last_turn.is_some_and(|turn| {
                turn.input_id.as_deref() == Some("input-current-history")
                    && matches!(turn.state, TurnState::Completed(_))
            }),
            "cold feed lost the committed Turn while projecting the earlier Current"
        );
        ensure!(
            env.root_provider.recorded().len() == 1,
            "unexpected provider requests"
        );
        Ok(())
    })
    .await
    .with_context(|| {
        format!(
            "stream persistence and History watchdog at: {}",
            checkpoint.get()
        )
    })
    .and_then(std::convert::identity);
    stage.release();
    terminal_stage.release();
    env.finish(result).await
}

#[tokio::test]
async fn restarted_current_keeps_owner_work_and_live_admission_independent_of_saved_json()
-> Result<()> {
    use pl_provider_fixture::{Reply, ReplyStage};
    use pl_studio_runtime::{StudioPromptInput, SubmitPromptRequest, ThreadWorkspaceMode};
    let first_stage = ReplyStage::new();
    let second_stage = ReplyStage::new();
    let staged = |name: &str, stage: &ReplyStage| -> Result<Reply> {
        let mut frames = pl_provider_fixture::responses_reasoning_text(
            &["original reasoning"],
            &["original output"],
            name,
            support::MODEL,
        );
        let delta = frames
            .iter()
            .position(|frame| frame["type"] == "response.output_text.delta")
            .context("fixture output delta")?;
        let after = frames.split_off(delta + 1);
        Ok(stage.gated(frames, after))
    };
    let mut env = Environment::new(
        vec![
            prompt_step("restart-r1", 0, staged("r1", &first_stage)?),
            prompt_step("restart-r2", 1, staged("r2", &second_stage)?),
            prompt_step("restart-r3", 2, support::text_reply("third output", "r3")),
        ],
        vec![],
    )
    .await?;
    let result = tokio::time::timeout(support::integration_test_deadline()?, async {
        let started = env.start(ThreadWorkspaceMode::Local, "restart-r1").await?;
        let id = &started.thread.id;
        let old = env.runtime.open_conversation_feed(id, 64).await?;
        reached(&first_stage).await?;
        loop {
            match old.next_event().await {
                Some(ConversationEvent::LiveStatus(ls))
                    if matches!(ls.phase, LiveStatusPhase::StreamingText { ref text, .. } if !text.is_empty()) =>
                {
                    break;
                }
                Some(_) => {}
                None => anyhow::bail!("original ConversationFeed ended early"),
            }
        }
        let r1 = old.session_meta_snapshot().owner_epoch;
        first_stage.release();
        support::completed_prompt(&env.runtime, id, "restart-r1").await?;
        env.restart().await?;
        let saved = support::saved(&env.home, id).await?;
        ensure!(
            old.next_event().await.is_none(),
            "retired owner still delivered metadata"
        );
        old.close().await;
        let current = env.runtime.open_conversation_feed(id, 64).await?;
        let paused = current.session_meta_snapshot();
        ensure!(
            paused.owner_epoch == r1 && !paused.execution_present && paused.active_turn.is_none(),
            "cold ConversationFeed replayed execution"
        );
        ensure!(env.root_provider.recorded().len() == 1);
        let history = env
            .runtime
            .open_history_reader(id, HISTORY_PROTOCOL_VERSION)
            .await?;
        let old_cut = history.capture().await?;
        let old_page = history
            .timeline_page(Some(old_cut.clone()), None, demand())
            .await?;
        let (old_after_seq, old_before_seq, old_anchor_seq) = if let Some(idx) = old_page
            .entries
            .iter()
            .position(|entry| entry.has_folded_after)
        {
            let anchor_seq = old_page.entries[idx].event.seq;
            (
                Some(anchor_seq),
                idx.checked_sub(1).map(|j| old_page.entries[j].event.seq),
                anchor_seq,
            )
        } else {
            ensure!(
                old_page.has_folded_before_oldest,
                "original R1 folded work range missing"
            );
            (None, old_page.entries.last().map(|e| e.event.seq), 0)
        };
        let old_members = history
            .work_range_page(
                old_after_seq,
                old_before_seq,
                Some(old_cut.clone()),
                None,
                demand(),
            )
            .await?;
        let route = paused.model_route.context("saved route")?.revision;
        env.runtime
            .submit_prompt_command(
                id.clone(),
                SubmitPromptRequest {
                    input: StudioPromptInput {
                        input_id: "input-restart-r2".into(),
                        text: "restart-r2".into(),
                        attachments: Vec::new(),
                    },
                    expected_model_route_revision: route,
                },
            )
            .await?;
        reached(&second_stage).await?;
        // Prove the cold-opened ConversationFeed transitions seamlessly to the live epoch R2.
        let running = loop {
            let meta = current.session_meta_snapshot();
            if meta.execution_present && meta.owner_epoch != r1 {
                break meta;
            }
            ensure!(
                current.next_event().await.is_some(),
                "cold ConversationFeed closed instead of transitioning to live R2"
            );
        };
        let r2 = running.owner_epoch;
        let stale = old.load_older("0".into(), 8).await;
        ensure!(stale.is_err(), "closed R1 feed remained readable during R2");
        let mut cut = history.capture().await?;
        loop {
            let page = history
                .timeline_page(Some(cut.clone()), None, demand())
                .await?;
            if page.entries.iter().any(|entry| {
                entry.has_folded_after
                    && entry.event.seq > old_anchor_seq
                    && entry.event.run_id.as_deref() == Some(r2.as_str())
            }) {
                break;
            }
            cut = history.wait_changed(cut).await?;
        }
        ensure!(
            history
                .timeline_page(Some(old_cut.clone()), None, demand())
                .await?
                == old_page
        );
        ensure!(
            history
                .work_range_page(old_after_seq, old_before_seq, Some(old_cut), None, demand(),)
                .await?
                == old_members
        );
        ensure!(
            history
                .work_range_page(old_after_seq, old_before_seq, None, None, demand(),)
                .await?
                .events
                == old_members.events,
            "R2 changed the original R1 members"
        );
        second_stage.release();
        support::completed_prompt(&env.runtime, id, "restart-r2").await?;
        // Direct overwrite can make the saved JSON unreadable. A directory holds that
        // condition deterministically even if the periodic writer runs during admission.
        let path = saved.root.join("current.json");
        let bytes = std::fs::read(&path)?;
        std::fs::remove_file(&path)?;
        std::fs::create_dir(&path)?;
        let submitted = env
            .runtime
            .submit_prompt_command(
                id.clone(),
                SubmitPromptRequest {
                    input: StudioPromptInput {
                        input_id: "input-restart-r3".into(),
                        text: "restart-r3".into(),
                        attachments: Vec::new(),
                    },
                    expected_model_route_revision: route,
                },
            )
            .await;
        std::fs::remove_dir(&path)?;
        std::fs::write(&path, bytes)?;
        history.close().await;
        current.close().await;
        submitted.context("live admission read the saved Current")?;
        support::completed_prompt(&env.runtime, id, "restart-r3").await?;
        ensure!(env.root_provider.recorded().len() == 3);
        Ok(())
    })
    .await
    .context("restart owner integration watchdog")
    .and_then(std::convert::identity);
    first_stage.release();
    second_stage.release();
    env.finish(result).await
}

#[tokio::test]
async fn history_fault_fixture_records_the_process_and_program_on_the_original_turn() -> Result<()>
{
    use pl_provider_fixture::{
        GUI_HISTORY_FAULT_ANSWER, GUI_HISTORY_FAULT_EXECUTIONS_FILE,
        GUI_HISTORY_FAULT_PRIME_PROMPT, GUI_HISTORY_FAULT_PROMPT, GUI_HISTORY_FAULT_TOOL_CALL_ID,
        GUI_HISTORY_FAULT_TOOL_MARKER, Reply,
    };
    // Exercise the actual tool, result delivery and canonical history with no SQLite fault.
    // The desktop preset owns the real paced stream and lock/retry/resume window.
    let mut script = pl_provider_fixture::gui_history_fault_script();
    for step in &mut script {
        if let Reply::PacedEvents { events, .. } = &mut step.reply {
            step.reply = Reply::Sse(std::mem::take(events));
        }
    }
    let env = Environment::new(script, vec![]).await?;
    let checked = async {
        let id = env
            .start(ThreadWorkspaceMode::Local, GUI_HISTORY_FAULT_PRIME_PROMPT)
            .await?
            .thread
            .id;
        support::completed(&env, &id, GUI_HISTORY_FAULT_PRIME_PROMPT).await?;
        let turn = support::submit_turn(&env, &id, GUI_HISTORY_FAULT_PROMPT).await?;
        ensure!(
            matches!(turn.state, TurnState::Completed(_)),
            "fault fixture failed: {turn:?}"
        );
        let call = GUI_HISTORY_FAULT_TOOL_CALL_ID;
        let requests = env.root_provider.recorded();
        let (body, output) = requests
            .iter()
            .filter(|request| request.accepted)
            .find_map(|request| {
                pl_provider_fixture::observed_tool_output(&request.body, call)
                    .map(|output| (&request.body, output))
            })
            .context("result delivery request")?;
        // The wire projection appends resource descriptors after the compact Lua return value.
        let result_text = output
            .split_once("\nResource reference: ")
            .map_or(output.as_str(), |(result, _)| result);
        let result: pl_tool::command::ProcessResult =
            serde_json::from_str(result_text).context("fault Program ProcessResult")?;
        ensure!(
            result.info.status == pl_tool::command::ProcessStatus::Exited
                && result.info.code == Some(0)
                && result.info.domain == "workspace"
                && result.info.signal.is_none()
                && !result.stdout_truncated
                && result.stdout.lines().eq([GUI_HISTORY_FAULT_TOOL_MARKER]),
            "unexpected fault Process result: {result:?}"
        );
        let pid = result.info.pid.as_str();
        let input = body["input"].as_array().context("Responses input")?;
        let receipt = input
            .iter()
            .find(|item| item["type"] == "function_call_output" && item["call_id"] == call)
            .context("original Program receipt")?;
        let receipt: serde_json::Value = serde_json::from_str(
            &pl_provider_fixture::responses_output_text(&receipt["output"])
                .context("Program receipt text")?,
        )?;
        let program_id = receipt["id"].as_str().context("Program task ID")?;
        ensure!(receipt["status"] == "running" && program_id != pid);
        let reader = env
            .runtime
            .open_history_reader(&id, HISTORY_PROTOCOL_VERSION)
            .await?;
        let check_originals = async {
            let page = reader
                .events_page(
                    HistoryEventsQuery::Originals {
                        scope: pl_studio_runtime::ChatScope::conversation(None),
                    },
                    None,
                    None,
                    demand(),
                )
                .await?;
            let mut seen = std::collections::BTreeSet::new();
            for event in &page.entries {
                if event.turn_id.as_deref() != Some(turn.id.as_str())
                    || event.payload_schema != pl_studio_runtime::history::EVENT_SCHEMA
                {
                    continue;
                }
                let envelope = decode_event_envelope(event)?;
                if !matches!(
                    envelope.meta.state,
                    HistoryEntityState::KnownTerminal {
                        outcome: pl_studio_runtime::ChatTerminalOutcome::Completed
                    }
                ) {
                    continue;
                }
                let (key, expected) = if envelope.meta.text_channel
                    == Some(pl_studio_runtime::ThreadTextChannel::Final)
                {
                    ("body", GUI_HISTORY_FAULT_ANSWER)
                } else {
                    let task = &envelope.data["invocation"]["taskId"];
                    match envelope.meta.tool.as_ref().map(|tool| tool.name.as_str()) {
                        Some("run_code") if task == program_id => {
                            ("tool.result", GUI_HISTORY_FAULT_TOOL_MARKER)
                        }
                        Some("exec") if task == pid => {
                            ensure!(
                                envelope.data.pointer("/state/output/exitCode")
                                    == Some(&serde_json::json!(0)),
                                "Process History did not retain exit code zero"
                            );
                            ("tool.result", GUI_HISTORY_FAULT_TOOL_MARKER)
                        }
                        _ => continue,
                    }
                };
                let bytes = read_event_body_bytes(&reader, event, key, None)
                    .await?
                    .with_context(|| {
                        format!("missing result for {}: {envelope:?}", event.event_id)
                    })?;
                let kind = envelope
                    .meta
                    .tool
                    .as_ref()
                    .map_or("final", |tool| tool.name.as_str());
                ensure!(
                    std::str::from_utf8(&bytes)?.contains(expected),
                    "{kind} original {} lacks the expected marker in {key} ({} bytes)",
                    event.event_id,
                    bytes.len()
                );
                ensure!(seen.insert(kind.to_owned()), "duplicated {kind} original");
            }
            ensure!(
                seen == ["exec".to_owned(), "final".to_owned(), "run_code".to_owned()]
                    .into_iter()
                    .collect(),
                "missing original: {seen:?}"
            );
            Ok::<_, anyhow::Error>(())
        }
        .await;
        reader.close().await;
        check_originals?;
        ensure!(
            std::fs::read_to_string(env.repo.join(GUI_HISTORY_FAULT_EXECUTIONS_FILE))?
                .lines()
                .eq([GUI_HISTORY_FAULT_TOOL_MARKER])
        );
        Ok(())
    }
    .await;
    env.finish(checked).await
}

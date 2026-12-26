#[expect(
    dead_code,
    reason = "shared isolated fixtures also serve other integration test binaries"
)]
mod support;

use anyhow::{Context, Result, ensure};
use futures::FutureExt;
use pl_provider_fixture::{Protocol, ReplyStage, Step, WebSocketAction};
use pl_studio_runtime::{
    ChatScope, StudioError, StudioErrorCode, ThreadStatus, ThreadWorkspaceMode, TurnState,
    history::{HistoryDemand, HistoryEventsQuery, decode_event_envelope},
    timeline::{ConversationEvent, LiveStatusPhase, TimelineItem, TimelinePatch},
};
use support::{Environment, prompt_step};
use tokio_util::sync::CancellationToken;

#[path = "support/history_read.rs"]
mod history_read;
use history_read::*;
#[tokio::test]
async fn closing_a_thread_waiting_for_input_drains_history_and_saves_current() -> Result<()> {
    let env = Environment::new(
        vec![prompt_step(
            "waiting-close",
            0,
            support::program_reply(
                "request_user_input",
                "ask",
                serde_json::json!({"questions":[{"id":"choice","header":"Choice","question":"Choose?"}]}),
            ),
        )],
        vec![],
    )
    .await?;
    let result = async {
        let started = env
            .start(ThreadWorkspaceMode::Local, "waiting-close")
            .await?;
        let feed = env
            .runtime
            .open_conversation_feed(&started.thread.id, 64)
            .await?;
        tokio::time::timeout(support::integration_test_deadline()?, async {
            loop {
                let meta = feed.session_meta_snapshot();
                if meta.status == ThreadStatus::WaitingInteraction
                    && meta.active_turn.is_some_and(|turn| {
                        turn.input_id.as_deref() == Some("input-waiting-close")
                            && !turn.state.is_terminal()
                    })
                {
                    return Ok::<_, anyhow::Error>(());
                }
                if feed.next_event().await.is_none() {
                    anyhow::bail!("ConversationFeed closed before reporting the pending question");
                }
            }
        })
        .await??;
        feed.close().await;
        let shutdown = env.runtime.shutdown_runtime().await;
        ensure!(
            shutdown.is_ok(),
            "shutdown={shutdown:?}; persistence={:#?}",
            env.runtime.persistence_queue_snapshot()
        );
        support::saved(&env.home, &started.thread.id).await?;
        ensure!(env.runtime.persistence_queue_snapshot().pending_operations == 0);
        Ok(())
    }
    .await;
    env.finish(result).await
}

#[tokio::test]
async fn two_submit_prompts_before_first_output_keep_input_identity_turn_and_history_order()
-> Result<()> {
    check_submit_during_request(false).await
}

#[tokio::test]
async fn submit_during_output_keeps_only_one_cancelled_prefix_and_one_final_delivery() -> Result<()>
{
    check_submit_during_request(true).await
}

async fn check_submit_during_request(with_prefix: bool) -> Result<()> {
    use pl_studio_runtime::{
        ChatTerminalOutcome, StudioPromptInput, SubmitPromptRequest,
        history::{HistoryEntityState, HistoryEventKind},
    };

    let mut prefix = pl_provider_fixture::responses_text(
        "obsolete studio answer",
        "obsolete-studio",
        support::MODEL,
    );
    let suffix = prefix.split_off(if with_prefix { 3 } else { 0 });

    let old_response = ReplyStage::new();
    let replacement_response = ReplyStage::new();
    let env = Environment::new(
        vec![
            prompt_step(
                "initialize conversation",
                0,
                support::text_reply("ready", "initialized"),
            ),
            prompt_step(
                "original studio request",
                1,
                old_response.gated(prefix, suffix),
            ),
            prompt_step(
                "replacement studio request",
                2,
                replacement_response.gated(
                    vec![],
                    pl_provider_fixture::responses_text(
                        "answer includes the replacement",
                        "replacement-studio",
                        support::MODEL,
                    ),
                ),
            ),
        ],
        vec![],
    )
    .await?;
    let result = tokio::time::timeout(support::integration_test_deadline()?, async {
        // Bootstrap an idle conversation, then exercise submitPrompt twice (not createThread
        // followed by one submit). Only the two explicit submissions below form the tested Turn.
        let started = env
            .start(ThreadWorkspaceMode::Local, "initialize conversation")
            .await?;
        let id = &started.thread.id;
        support::completed(&env, id, "initialize conversation").await?;
        let feed = env.runtime.open_conversation_feed(id, 64).await?;
        let revision = env
            .runtime
            .thread_snapshot(id)
            .await?
            .model_route
            .context("frozen model route")?
            .revision;
        let first = env
            .runtime
            .sessions()
            .submit_prompt_command(
                id.clone(),
                SubmitPromptRequest {
                    input: StudioPromptInput {
                        session_references: Vec::new(),
                        input_id: "input-original-studio".into(),
                        text: "original studio request".into(),
                        attachments: Vec::new(),
                    },
                    expected_model_route_revision: revision,
                },
            )
            .await?;
        ensure!(first.thread_id == *id && first.input_id == "input-original-studio");
        old_response.wait_reached().await;
        let turn_id = loop {
            if let Some(turn) = feed.session_meta_snapshot().active_turn
                && (!with_prefix || matches!(feed.live_status_snapshot().phase,
                    LiveStatusPhase::StreamingText { text, .. } if text == "obsolete studio answer"))
                && turn.input_id.as_deref() == Some(first.input_id.as_str())
                && matches!(turn.state, TurnState::Running(_))
            {
                break turn.id;
            }
            ensure!(
                feed.next_event().await.is_some(),
                "ConversationFeed ended before the first submitted prompt became active"
            );
        };
        let second = env
            .runtime
            .sessions()
            .submit_prompt_command(
                id.clone(),
                SubmitPromptRequest {
                    input: StudioPromptInput {
                        session_references: Vec::new(),
                        input_id: "input-replacement-studio".into(),
                        text: "replacement studio request".into(),
                        attachments: Vec::new(),
                    },
                    expected_model_route_revision: revision,
                },
            )
            .await?;
        ensure!(
            second.thread_id == *id
                && second.input_id == "input-replacement-studio"
                && second.cursor > first.cursor,
            "submitPrompt must acknowledge the second input, not reuse the first receipt: {second:?}"
        );
        // This gate must be reached while the old response is still blocked. A quick receipt
        // alone does not prove that the replacement request actually started.
        replacement_response.wait_reached().await;
        ensure!(!old_response.is_released());
        let active = feed
            .session_meta_snapshot()
            .active_turn
            .context("replacement request lost its active Turn")?;
        ensure!(
            active.id == turn_id
                && active.input_id.as_deref() == Some(first.input_id.as_str())
                && matches!(active.state, TurnState::Running(_)),
            "second input must join the original Turn without replacing its primary input: {active:?}"
        );
        old_response.release();
        replacement_response.release();
        let terminal = support::terminal(&env.runtime, id, Some(&first.input_id)).await?;
        ensure!(terminal.id == turn_id && matches!(terminal.state, TurnState::Completed(_)));

        let history = env
            .runtime
            .sessions()
            .open_history_reader(id, pl_studio_runtime::history::HISTORY_PROTOCOL_VERSION)
            .await?;
        let cut = history.capture().await?;
        let demand = HistoryDemand {
            max_rows: 128,
            max_bytes: 1024 * 1024,
        };
        let mut cursor = None;
        let mut consumed = Vec::new();
        loop {
            let page = history
                .events_page(
                    HistoryEventsQuery::AllEvents,
                    Some(cut.clone()),
                    cursor.take(),
                    demand,
                )
                .await?;
            for event in page.entries {
                if event.kind == HistoryEventKind::InputConsumed
                    && event.entity_id.as_deref().is_some_and(|input| {
                        input == first.input_id || input == second.input_id
                    })
                {
                    let payload: serde_json::Value = serde_json::from_str(&event.payload_json)?;
                    ensure!(payload["inputId"].as_str() == event.entity_id.as_deref());
                    ensure!(payload["turnId"].as_str() == Some(turn_id.as_str()));
                    consumed.push((event.seq, event.entity_id, event.turn_id));
                }
            }
            cursor = page.next;
            if cursor.is_none() {
                break;
            }
        }
        consumed.sort_by_key(|event| event.0);
        ensure!(
            consumed.len() == 2
                && consumed[0].1.as_deref() == Some(first.input_id.as_str())
                && consumed[1].1.as_deref() == Some(second.input_id.as_str())
                && consumed.iter().all(|event| event.2.as_deref() == Some(turn_id.as_str())),
            "each input must be consumed once, in order, in the same Turn: {consumed:?}"
        );
        let mut originals = Vec::new();
        let mut turn_text_channels = Vec::new();
        let mut cursor = None;
        loop {
            let page = history
                .events_page(
                    HistoryEventsQuery::Originals {
                        scope: ChatScope::conversation(None),
                    },
                    Some(cut.clone()),
                    cursor.take(),
                    demand,
                )
                .await?;
            for event in page.entries {
                let envelope = decode_event_envelope(&event)?;
                if event.turn_id.as_deref() == Some(turn_id.as_str())
                    && envelope.item_type == "text"
                    && event.entity_id.as_deref() != Some(first.input_id.as_str())
                    && event.entity_id.as_deref() != Some(second.input_id.as_str())
                {
                    turn_text_channels.push((
                        event.seq,
                        envelope.data["channel"]
                            .as_str()
                            .unwrap_or_default()
                            .to_owned(),
                        envelope.meta.model_recovery.is_some(),
                    ));
                }
                let expected = if event.entity_id.as_deref() == Some(first.input_id.as_str()) {
                    Some("original studio request")
                } else if event.entity_id.as_deref() == Some(second.input_id.as_str()) {
                    Some("replacement studio request")
                } else if event.turn_id.as_deref() == Some(turn_id.as_str())
                    && envelope.item_type == "text"
                    && envelope.data["channel"] == "final"
                {
                    if matches!(envelope.meta.state, HistoryEntityState::KnownTerminal { outcome: ChatTerminalOutcome::Cancelled }) {
                        Some("obsolete studio answer")
                    } else {
                        Some("answer includes the replacement")
                    }
                } else {
                    None
                };
                if let Some(expected) = expected {
                    let bodies = original_bodies(&env.runtime, id, &envelope).await?;
                    ensure!(
                        !bodies.is_empty()
                            && bodies.iter().all(|(_, bytes)| bytes == expected.as_bytes()),
                        "History original differs from the submitted input/final answer: {bodies:?}"
                    );
                    originals.push((event.seq, expected));
                }
            }
            cursor = page.next;
            if cursor.is_none() {
                break;
            }
        }
        originals.sort_by_key(|event| event.0);
        // History orders durable facts. Input acceptance precedes cancellation, while
        // the model context orders the interrupted prefix before the new user input.
        let mut expected = vec!["original studio request", "replacement studio request"];
        if with_prefix {
            expected.push("obsolete studio answer");
        }
        expected.push("answer includes the replacement");
        ensure!(originals.iter().map(|event| event.1).eq(expected),
            "unexpected history order or duplicate text: {originals:?}");
        ensure!(
            turn_text_channels.len() == 1 + usize::from(with_prefix)
                && turn_text_channels.iter().all(|(_, channel, recovery)| channel == "final" && !recovery),
            "unexpected response or recovery notice: {turn_text_channels:?}"
        );
        history.close().await;
        feed.close().await;
        let requests = env.root_provider.recorded();
        ensure!(requests.len() == 3 && requests.iter().all(|request| request.accepted));
        let input = requests[2].body["input"].to_string();
        ensure!(input.matches("obsolete studio answer").count() == usize::from(with_prefix));
        ensure!(input.contains("未完成回复") == with_prefix);
        if with_prefix {
            ensure!(input.find("obsolete studio answer").context("missing partial reply")?
                < input.find("replacement studio request").context("missing replacement input")?);
        }
        Ok(())
    })
    .await
    .context("two submitPrompt requests did not settle before the integration watchdog")
    .and_then(|result| result);
    old_response.release();
    replacement_response.release();
    env.finish(result).await
}

#[tokio::test]
async fn closing_and_reopening_a_feed_preserves_the_streaming_turn() -> Result<()> {
    let deadline = support::integration_test_deadline()?;
    let before_text = ReplyStage::new();
    let before_completion = ReplyStage::new();
    let response_chunks = ["close-retry ", "response"];
    let response_text = response_chunks.concat();
    let mut prefix =
        pl_provider_fixture::responses_text_chunks(&response_chunks, "close-retry", support::MODEL);
    let first_delta = prefix
        .iter()
        .position(|frame| frame["type"] == "response.output_text.delta")
        .context("fixture first text delta")?;
    let last_delta = prefix
        .iter()
        .rposition(|frame| frame["type"] == "response.output_text.delta")
        .context("fixture last text delta")?;
    let suffix = prefix.split_off(last_delta + 1);
    let text = prefix.split_off(first_delta);
    let env = Environment::new(
        vec![prompt_step(
            "close-retry",
            0,
            ReplyStage::staged(
                vec![prefix, text, suffix],
                &[&before_text, &before_completion],
            ),
        )],
        vec![],
    )
    .await?;
    let mut observed_feed = None;
    let mut waiting_for = "starting the worktree thread";
    let result = tokio::time::timeout(deadline, async {
        let thread = env
            .start(ThreadWorkspaceMode::Worktree, "close-retry")
            .await?;
        let id = &thread.thread.id;
        waiting_for = "opening the initial ConversationFeed";
        let feed = observed_feed.insert(env.runtime.open_conversation_feed(id, 64).await?);
        waiting_for = "receiving the initial timeline reset";
        ensure!(matches!(
            feed.next_event().await,
            Some(ConversationEvent::Timeline(TimelinePatch::Reset { .. }))
        ));
        // The observer has its initial cut before the provider can send any text.
        waiting_for = "reaching the provider gate before text";
        before_text.wait_reached().await;
        before_text.release();
        waiting_for = "reaching the provider gate before completion";
        before_completion.wait_reached().await;
        waiting_for = "observing StreamingText and its running Turn before provider completion";
        // Reopening is checked against current state, not a historical status update.
        let (owner, turn_id) = loop {
            if matches!(
                feed.live_status_snapshot().phase,
                LiveStatusPhase::StreamingText { text, .. } if text == response_text
            ) {
                let meta = feed.session_meta_snapshot();
                if let Some(turn) = meta.active_turn
                    && matches!(turn.state, TurnState::Running(_))
                {
                    break (meta.owner_epoch, turn.id);
                }
            }
            match feed.next_event().await {
                Some(ConversationEvent::ResyncRequired { reason }) => {
                    anyhow::bail!(
                        "ConversationFeed required resync before StreamingText: {reason}"
                    );
                }
                Some(_) => {}
                None => anyhow::bail!("ConversationFeed ended before the response stream appeared"),
            }
        };
        ensure!(!owner.is_empty());

        waiting_for = "closing the initial ConversationFeed";
        feed.close().await;
        waiting_for = "checking the closed ConversationFeed";
        ensure!(
            feed.next_event().await.is_none(),
            "event stream survived ConversationFeed close"
        );
        let rejection = match feed.load_older("0".into(), 16).await {
            Ok(_) => anyhow::bail!("closed ConversationFeed remained readable"),
            Err(error) => error,
        };
        ensure!(
            rejection
                .downcast_ref::<StudioError>()
                .is_some_and(|error| error.code == StudioErrorCode::StaleRevision),
            "closed ConversationFeed returned an unexpected error: {rejection:#}"
        );

        waiting_for = "reopening the live ConversationFeed";
        let reopened = observed_feed.insert(env.runtime.open_conversation_feed(id, 64).await?);
        let meta = reopened.session_meta_snapshot();
        ensure!(
            meta.owner_epoch == owner
                && meta.execution_present
                && meta.active_turn.is_some_and(|turn| {
                    turn.id == turn_id && matches!(turn.state, TurnState::Running(_))
                }),
            "reopening did not preserve the live owner and running Turn {turn_id}"
        );
        ensure!(
            matches!(
                reopened.live_status_snapshot().phase,
                LiveStatusPhase::StreamingText { text, .. } if text == response_text
            ),
            "reopened ConversationFeed did not retain the original streaming text"
        );

        before_completion.release();
        waiting_for = "observing the terminal turn after releasing the provider";
        let terminal = support::completed_prompt(&env.runtime, id, "close-retry").await?;
        ensure!(
            terminal.thread_id.as_str() == id
                && terminal.id == turn_id
                && matches!(terminal.state, TurnState::Completed(_)),
            "original streaming Turn {turn_id} did not complete: {terminal:?}"
        );
        waiting_for = "closing the reopened ConversationFeed";
        reopened.close().await;
        ensure!(
            env.root_provider.recorded().len() == 1,
            "closing and reopening the feed made another provider request"
        );
        Ok(())
    })
    .await
    .with_context(|| {
        let feed = observed_feed.as_ref().map(|feed| {
            let meta = feed.session_meta_snapshot();
            (
                feed.live_status_snapshot().phase,
                meta.status,
                meta.owner_epoch,
                meta.execution_present,
            )
        });
        let requests = env.root_provider.live_status();
        format!(
            "timed out while {waiting_for}; before cleanup: \
             text gate (reached={}, released={}), completion gate (reached={}, released={}), \
             feed (phase, status, owner, execution present)={feed:?}, \
             provider requests (accepted={}, rejected={})",
            before_text.wait_reached().now_or_never().is_some(),
            before_text.is_released(),
            before_completion.wait_reached().now_or_never().is_some(),
            before_completion.is_released(),
            requests.accepted,
            requests.rejected,
        )
    })
    .and_then(|result| result);
    before_text.release();
    before_completion.release();
    drop(observed_feed);
    let failure = result.as_ref().err().map(|error| format!("{error:#}"));
    tokio::time::timeout(deadline, env.finish(result))
        .await
        .with_context(|| match failure {
            Some(failure) => format!("fixture cleanup timed out after test failure: {failure}"),
            None => "fixture cleanup timed out".into(),
        })?
}

fn assert_reconnect_presentation(items: &[TimelineItem]) -> Result<()> {
    ensure!(
        items.iter().any(|item| matches!(
            item,
            TimelineItem::ConnectionNotice { state, reason_kind: Some(reason), .. }
                if state == "reconnected" && reason == "connectionLimitReached"
        )),
        "timeline lost the recovered connection"
    );
    ensure!(
        items
            .iter()
            .any(|item| matches!(item, TimelineItem::WorkGroup { .. })),
        "timeline lost the work group"
    );
    ensure!(
        !items.iter().any(|item| matches!(
            item,
            TimelineItem::AssistantText {
                model_recovery: Some(_),
                ..
            }
        )),
        "the connection and model recovery rows duplicate each other"
    );
    Ok(())
}

#[tokio::test]
async fn websocket_reconnect_is_durable_history_but_not_replayed_by_paused_current() -> Result<()> {
    let barrier_reached = CancellationToken::new();
    let release = CancellationToken::new();
    let frames = pl_provider_fixture::responses_reasoning_text(
        &[" a"],
        &[" a"; 96],
        "reconnect",
        support::MODEL,
    );
    let mut actions = frames[..4]
        .iter()
        .cloned()
        .map(WebSocketAction::Event)
        .collect::<Vec<_>>();
    actions.push(WebSocketAction::Barrier {
        reached: barrier_reached.clone(),
        release: release.clone(),
    });
    actions.push(WebSocketAction::Event(serde_json::json!({
        "type":"error",
        "status":400,
        "error":{
            "code":"websocket_connection_limit_reached",
            "message":"Responses websocket connection limit reached (60 minutes). Create a new websocket connection to continue."
        }
    })));
    let mut env = Environment::with_transport(
        vec![
            Step::prompt(
                Protocol::ResponsesWebSocket,
                "reconnect",
                0,
                pl_provider_fixture::Reply::WebSocketScript(actions),
            ),
            Step::prompt(
                Protocol::ResponsesWebSocket,
                "reconnect",
                1,
                pl_provider_fixture::Reply::WebSocket(frames),
            ),
        ],
        vec![],
        pl_model::model::ModelTransportProfile::responses_websocket(),
    )
    .await?;
    let result = async {
        // This script uses OpenAI's connection-lifetime code. Select that policy and
        // a synthetic loopback credential through the isolated runtime's public API.
        env.runtime
            .accounts()
            .patch(pl_studio_runtime::PatchAccountRequest {
                enabled: None,
                operation_id: "reconnect-openai-policy".into(),
                expected_revision: env.runtime.settings().read()?.config.revision,
                account_id: "root-fixture".into(),
                authentication: pl_studio_runtime::AccountAuthenticationIntent::ApiKey,
                remote_compaction_policy: None,
                response_idle_timeout_secs: Default::default(),
                name: Default::default(),
                base_url: Default::default(),
                template_id: Default::default(),
                protocol: pl_studio_runtime::AccountTextPatch::Set {
                    value: pl_model::protocol::providers::openai::ID.to_string(),
                },
                secret: pl_studio_runtime::AccountSecretUpdate::Replace {
                    value: "isolated-reconnect-fixture-token".into(),
                },
                custom_models: Default::default(),
            })
            .await?;
        let thread = env
            .start(ThreadWorkspaceMode::Worktree, "reconnect")
            .await?;
        let id = &thread.thread.id;
        tokio::time::timeout(
            support::integration_test_deadline()?,
            barrier_reached.cancelled(),
        )
        .await
        .context("provider websocket barrier was not reached")?;

        let feed = env.runtime.open_conversation_feed(id, 64).await?;
        let live = feed.session_meta_snapshot();
        ensure!(live.execution_present);
        ensure!(
            live.runtime
                .as_ref()
                .is_some_and(|runtime| runtime.deferred.is_empty()),
            "ordinary websocket state unexpectedly deferred runtime fields"
        );
        let owner = live.owner_epoch.clone();
        let history = env
            .runtime
            .sessions()
            .open_history_reader(id, pl_studio_runtime::history::HISTORY_PROTOCOL_VERSION)
            .await?;
        history
            .capture()
            .await
            .context("live History could not capture a read cut")?;
        release.cancel();
        let terminal = support::completed_prompt(&env.runtime, id, "reconnect").await?;
        ensure!(
            matches!(terminal.state, pl_studio_runtime::TurnState::Completed(_)),
            "websocket reconnect did not complete: {terminal:?}"
        );
        ensure!(terminal.id == live.active_turn.context("live Turn")?.id);
        let mut updated_timeline = Vec::new();
        let deadline = support::integration_test_deadline()?;
        tokio::time::timeout(deadline, async {
            loop {
                match feed
                    .next_event()
                    .await
                    .context("reconnect Feed ended early")?
                {
                    ConversationEvent::Timeline(TimelinePatch::Append { items }) => {
                        let finished = items.iter().any(|item| {
                            matches!(
                                item,
                                TimelineItem::AssistantText {
                                    is_final_turn_delivery: true,
                                    ..
                                }
                            )
                        });
                        updated_timeline.extend(items);
                        if finished {
                            return Ok::<_, anyhow::Error>(());
                        }
                    }
                    ConversationEvent::ResyncRequired { reason } => anyhow::bail!("{reason}"),
                    _ => {}
                }
            }
        })
        .await
        .context("reconnect Feed did not deliver its final output")??;
        assert_reconnect_presentation(&updated_timeline)?;
        feed.close().await;

        let published = public_history(&env.runtime, id, &history).await?;
        let conn_events = connection_boundaries(&history).await?;
        ensure!(
            published.recoveries.len() == 2
                && published.recoveries.iter().all(|(notice, _)| {
                    notice.retry_count == 1
                        && notice.max_retries == 5
                        && notice.failure.as_ref().is_some_and(|failure| {
                            failure.code.as_deref() == Some("websocket_connection_limit_reached")
                                && failure.provider_kind
                                    == Some(pl_protocol::ProviderFailureKind::Transport)
                        })
                })
                && published.recoveries.iter().any(|(notice, _)| {
                    notice.phase == any_agent::model::ModelRecoveryPhase::Recovered
                }),
            "websocket recovery notices lost their failure or successful recovery: {:?}",
            published.recoveries
        );
        ensure!(
            published.outputs.len() == 3 && output_shape(&published) == (3, 196),
            "websocket reconnect changed public output: outputs={}, shape={:?}",
            published.outputs.len(),
            output_shape(&published)
        );
        ensure!(
            conn_events.len() == 2
                && conn_events[0].1 == conn_events[1].1
                && conn_events[0]
                    .1
                    .as_deref()
                    .is_some_and(|id| id.starts_with("conn:model:"))
                && conn_events[0].2["state"] == "reconnected"
                && conn_events[0].2["scope"] == "model"
                && conn_events[0].2["transport"] == "ws"
                && conn_events[1].2["state"] == "disconnected"
                && conn_events[1].2["scope"] == "model"
                && conn_events[1].2["transport"] == "ws"
                && conn_events[1].2["recoverable"] == true
                && conn_events[1].2["reasonKind"] == "connectionLimitReached",
            "websocket reconnect changed connection boundary events: {conn_events:?}"
        );
        history.close().await;

        env.runtime.synchronize_thread_observation(id).await?;
        // Current saves independently; closing the original owner provides its final save.
        env.restart().await?;
        let saved = support::saved(&env.home, id).await?;
        ensure!(saved.current.saved_runtime_epoch.to_string() == owner);
        let current_bytes = std::fs::read(saved.root.join("context.sqlite"))?;
        let provider_requests = env.root_provider.recorded().len();
        ensure!(
            provider_requests == 2,
            "websocket reconnect did not use exactly two provider requests"
        );
        let recorded = env.root_provider.recorded();
        ensure!(
            recorded
                .iter()
                .all(|request| request.accepted && request.method == "WS")
                && recorded[1].body.get("previous_response_id").is_none()
                && recorded[0].body["input"] == recorded[1].body["input"],
            "websocket reconnect changed request identity or admission"
        );

        let paused = env.runtime.open_conversation_feed(id, 64).await?;
        let paused_meta = paused.session_meta_snapshot();
        ensure!(
            paused_meta.owner_epoch == owner && !paused_meta.execution_present,
            "passive cold reading changed saved provenance or replayed execution"
        );
        ensure!(
            paused_meta.active_turn.is_none()
                && matches!(paused.live_status_snapshot().phase, LiveStatusPhase::Idle),
            "paused ConversationFeed replayed execution"
        );
        let Some(ConversationEvent::Timeline(TimelinePatch::Reset { items, .. })) =
            paused.next_event().await
        else {
            anyhow::bail!("paused reconnect Feed did not deliver its initial timeline");
        };
        assert_reconnect_presentation(&items)?;
        let restored_history = env
            .runtime
            .sessions()
            .open_history_reader(id, pl_studio_runtime::history::HISTORY_PROTOCOL_VERSION)
            .await?;
        ensure!(
            public_history(&env.runtime, id, &restored_history).await? == published
                && connection_boundaries(&restored_history).await? == conn_events,
            "restart changed websocket output identities, order, connection boundaries or bytes"
        );
        restored_history.close().await;
        paused.close().await;
        ensure!(
            std::fs::read(saved.root.join("context.sqlite"))? == current_bytes,
            "cold Current/History reads rewrote context.sqlite"
        );
        ensure!(
            env.root_provider.recorded().len() == provider_requests,
            "cold Current/History reads activated the provider"
        );
        Ok(())
    }
    .await;
    release.cancel();
    env.finish(result).await
}

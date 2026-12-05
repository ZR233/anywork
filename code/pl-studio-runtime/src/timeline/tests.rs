use any_agent::thread::{CoreEvent, CoreLiveEvent};
use anyhow::{Context, Result};
use tokio::time::Duration;

use crate::history::{
    EventPayloadEnvelope, HistoryBodyRole, HistoryEntityKind, HistoryEntityState, HistoryEvent,
    HistoryEventKind, HistoryEventMeta, HistoryLimits, HistoryStore, HistoryTimelineRole,
    PendingBody, pack_bodies,
};
use crate::{ChatDeliveryKind, ChatSourceId, ChatTerminalOutcome, ThreadTextChannel};

use super::conversation_feed::{ConversationFeed, SessionMetaLayer};
use super::live_status_layer::{LiveStatusDataLayer, STREAMING_TEXT_COALESCE_INTERVAL};
use super::meta_bus::MetaEventBus;
use super::models::{
    ConversationEvent, LiveStatusPhase, MemberHeadKind, TimelineItem, TimelinePatch,
    WorkGroupMember, WorkMemberHead,
};

async fn member_detail(
    reader: &crate::history::HistoryReader,
    head: &WorkMemberHead,
) -> Result<WorkGroupMember> {
    let detail = reader
        .work_member_detail(head.reference.clone(), None)
        .await?;
    let member = detail.member.context("initial member card")?;
    assert_eq!(member.id(), head.id);
    Ok(*member)
}

fn make_text_event(
    id: &str,
    kind: HistoryEventKind,
    channel: Option<ThreadTextChannel>,
    text: &str,
    turn_id: &str,
    database_id: &str,
) -> Result<HistoryEvent> {
    let (role, entity_kind) = match kind {
        HistoryEventKind::InputAccepted => {
            (HistoryTimelineRole::Boundary, HistoryEntityKind::Input)
        }
        HistoryEventKind::TextCompleted => (HistoryTimelineRole::Boundary, HistoryEntityKind::Text),
        HistoryEventKind::ReasoningCompleted => {
            (HistoryTimelineRole::Work, HistoryEntityKind::Reasoning)
        }
        _ => unreachable!("unsupported text fixture event"),
    };
    let mut event = HistoryEvent::new(id, kind, role, 1_000_000);
    event.occurred_at = Some(1_000_000);
    event.run_id = Some("run-1".into());
    event.turn_id = Some(turn_id.into());
    event.entity_id = Some(id.into());
    if entity_kind == HistoryEntityKind::Input {
        event.source = Some(ChatSourceId::Input {
            input_id: id.into(),
        });
    }
    let bodies = pack_bodies(
        &mut event,
        vec![PendingBody::new(
            "body",
            HistoryBodyRole::Body,
            Some("text/plain; charset=utf-8".into()),
            text.as_bytes().to_vec(),
        )],
        database_id,
    )?;
    let envelope = EventPayloadEnvelope {
        head: None,
        data_ref: None,
        content_catalog: None,
        contract: "anywork.event/1".into(),
        item_type: if entity_kind == HistoryEntityKind::Reasoning {
            "thinking".into()
        } else {
            "text".into()
        },
        meta: HistoryEventMeta {
            entity_id: id.into(),
            entity_kind,
            delivery: if role == HistoryTimelineRole::Work {
                ChatDeliveryKind::Foreground
            } else {
                ChatDeliveryKind::Independent
            },
            state: HistoryEntityState::KnownTerminal {
                outcome: ChatTerminalOutcome::Completed,
            },
            started_at: Some(1_000_000),
            finished_at: Some(1_000_500),
            text_channel: channel,
            model_recovery: None,
            single_visibility: None,
            presentation_contract: None,
            source_order: Some(1),
            content_present: Some(!text.is_empty()),
            wait: None,
            tool: None,
        },
        data: serde_json::json!({ "channel": channel }),
        bodies,
        source_order: Some(1),
        turn_id: Some(turn_id.into()),
        captured_at: Some(1_000_000),
    };
    crate::studio::runtime::chat_item::prepare_product_history(&mut event, database_id, envelope)?;
    Ok(event)
}

pub(super) async fn open_test_feed(
    thread_id: impl Into<String>,
    reader: crate::history::HistoryReader,
    bus: Option<super::MetaEventBus>,
    meta: super::SessionMetaSnapshot,
    limit: u32,
) -> Result<super::ConversationFeed> {
    let (_publisher, updates) = tokio::sync::watch::channel(bus);
    super::ConversationFeed::open(thread_id, reader, updates, meta, limit).await
}

#[allow(clippy::too_many_arguments)]
fn make_tool_event(
    event_id: &str,
    call_id: &str,
    tool_name: &str,
    kind: HistoryEventKind,
    arguments: &str,
    output: Option<&str>,
    turn_id: &str,
    database_id: &str,
) -> Result<HistoryEvent> {
    let mut event = HistoryEvent::new(event_id, kind, HistoryTimelineRole::Work, 1_000_100);
    event.occurred_at = Some(1_000_100);
    event.run_id = Some("run-1".into());
    event.turn_id = Some(turn_id.into());
    event.call_id = Some(call_id.into());
    event.entity_id = Some(format!("tool:{}:{call_id}", call_id.len()));
    event.tool_name = Some(tool_name.into());

    let mut pending = vec![PendingBody::new(
        "tool.arguments",
        HistoryBodyRole::ToolArguments,
        Some("application/json".into()),
        arguments.as_bytes().to_vec(),
    )];
    if let Some(out) = output {
        pending.push(PendingBody::new(
            "tool.result",
            HistoryBodyRole::ToolOutput,
            Some("text/plain".into()),
            out.as_bytes().to_vec(),
        ));
    }
    let bodies = pack_bodies(&mut event, pending, database_id)?;
    let envelope = EventPayloadEnvelope {
        head: None,
        data_ref: None,
        content_catalog: None,
        contract: "anywork.event/1".into(),
        item_type: "tool".into(),
        meta: HistoryEventMeta {
            entity_id: event.entity_id.clone().unwrap(),
            entity_kind: HistoryEntityKind::ToolCall,
            delivery: ChatDeliveryKind::Foreground,
            state: if output.is_some() {
                HistoryEntityState::KnownTerminal {
                    outcome: ChatTerminalOutcome::Completed,
                }
            } else {
                HistoryEntityState::KnownActive {
                    status: crate::ChatActiveStatus::Running,
                }
            },
            started_at: Some(1_000_100),
            finished_at: output.map(|_| 1_000_200),
            text_channel: None,
            model_recovery: None,
            single_visibility: None,
            presentation_contract: Some("shell@1".into()),
            source_order: Some(2),
            content_present: Some(true),
            wait: None,
            tool: Some(crate::ChatToolIdentity {
                call_id: call_id.into(),
                name: tool_name.into(),
            }),
        },
        data: serde_json::json!({
            "invocation": { "toolCallId": call_id, "name": tool_name },
            "state": { "kind": if output.is_some() { "succeeded" } else { "running" } }
        }),
        bodies,
        source_order: Some(2),
        turn_id: Some(turn_id.into()),
        captured_at: Some(1_000_100),
    };
    crate::studio::runtime::chat_item::prepare_product_history(&mut event, database_id, envelope)?;
    Ok(event)
}

fn forwarded_question_events(database_id: &str) -> Result<[HistoryEvent; 4]> {
    use serde_json::json;

    let mut question = make_tool_event(
        "tool:3:ask",
        "ask",
        "request_user_input",
        HistoryEventKind::ToolCompleted,
        "{}",
        Some("User response received."),
        "turn",
        database_id,
    )?;
    question.timeline_role = HistoryTimelineRole::Boundary;
    let mut payload = crate::history::decode_event_envelope(&question.to_record())?;
    payload.meta.entity_kind = HistoryEntityKind::Interaction;
    payload.data["userInput"] = json!({
        "state": {"kind": "resolved", "answers": [{"questionId": "answer", "answerCount": 1}]},
    });
    crate::studio::runtime::chat_item::prepare_product_history(
        &mut question,
        database_id,
        payload,
    )?;

    let healthy = make_tool_event(
        "tool:7:healthy",
        "healthy",
        "shell",
        HistoryEventKind::ToolCompleted,
        "{}",
        Some("public nested result"),
        "turn",
        database_id,
    )?;
    let mut parent = make_tool_event(
        "tool:6:parent",
        "parent",
        pl_tool::lua::TOOL_RUN_CODE,
        HistoryEventKind::ToolCompleted,
        "{}",
        Some(&"answer returned".repeat(2_000)),
        "turn",
        database_id,
    )?;
    let mut payload = crate::history::decode_event_envelope(&parent.to_record())?;
    payload.meta.presentation_contract = Some(pl_tool::lua::PRESENTATION_CONTRACT.into());
    payload.data["state"]["output"] = json!({"forwardedCallIds": ["healthy", "ask"]});
    payload.bodies.extend(pack_bodies(
        &mut parent,
        vec![
            PendingBody::new(
                "native.tool-task.v2",
                HistoryBodyRole::Other {
                    name: "native_tool_task".into(),
                },
                None,
                vec![b'r'; 17 * 1024],
            ),
            PendingBody::new(
                "tool.output-artifacts",
                HistoryBodyRole::Attachment,
                None,
                b"forwarded tool data".to_vec(),
            ),
        ],
        database_id,
    )?);
    payload.head = None;
    crate::studio::runtime::chat_item::prepare_product_history(&mut parent, database_id, payload)?;

    let mut unrelated = make_tool_event(
        "tool:5:other",
        "other",
        pl_tool::lua::TOOL_RUN_CODE,
        HistoryEventKind::ToolCompleted,
        "{}",
        Some("answer returned"),
        "turn",
        database_id,
    )?;
    let mut payload = crate::history::decode_event_envelope(&unrelated.to_record())?;
    payload.meta.presentation_contract = Some(pl_tool::lua::PRESENTATION_CONTRACT.into());
    crate::studio::runtime::chat_item::prepare_product_history(
        &mut unrelated,
        database_id,
        payload,
    )?;

    Ok([question, healthy, parent, unrelated])
}

#[test]
fn live_work_keeps_forwarded_bodies_and_hides_the_internal_receipt() -> Result<()> {
    let [question, healthy, parent, unrelated] = forwarded_question_events("database")?;
    let layer = LiveStatusDataLayer::new();
    let started = HistoryEvent::new(
        "start",
        HistoryEventKind::TurnStarted,
        HistoryTimelineRole::Hidden,
        1_000_000,
    );
    layer.on_history_record(&started.to_record()).unwrap();
    layer.on_history_record(&question.to_record());
    layer.replace_from_baseline(&[]);
    layer.on_history_record(&started.to_record()).unwrap();
    layer.on_history_record(&healthy.to_record()).unwrap();
    layer.on_history_record(&parent.to_record()).unwrap();
    let snapshot = layer.on_history_record(&unrelated.to_record()).unwrap();
    let LiveStatusPhase::Working { items, .. } = snapshot.phase else {
        anyhow::bail!("expected the completed Programs in live work");
    };
    assert!(matches!(
        &items[..],
        [
            WorkGroupMember::ToolCall { call_id: nested, result_preview: Some(public), .. },
            WorkGroupMember::ToolCall { call_id: owner, result_preview: None, bodies, payload_json, .. },
            WorkGroupMember::ToolCall { call_id: other, result_preview: Some(text), .. },
        ] if nested == "healthy" && public == "public nested result"
            && owner == "parent" && bodies.iter().any(|body| body.body_key == "tool.result")
            && bodies.iter().any(|body| body.body_key == "tool.output-artifacts")
            && !payload_json.contains("native.tool-task.v2")
            && other == "other" && text == "answer returned"
    ));
    Ok(())
}

#[tokio::test]
async fn internal_body_ref_is_denied_while_the_original_receipt_remains_readable() -> Result<()> {
    use crate::history::{HistoryDemand, HistoryError, decode_event_envelope};

    let directory = tempfile::tempdir()?;
    let path = directory.path().join("history.sqlite");
    let store = HistoryStore::open(&path, "forwarding", HistoryLimits::default()).await?;
    let events = forwarded_question_events(store.database_id())?;
    let original = events[2].to_record();
    let old_refs: Vec<_> = decode_event_envelope(&original)?
        .bodies
        .into_iter()
        .filter_map(|entry| entry.reference)
        .collect();
    assert_eq!(old_refs.len(), 3);
    store.accept_batch(&events).await?;
    store.close().await?;

    let reader = HistoryStore::open_reader(&path, "forwarding", HistoryLimits::default()).await?;
    let demand = HistoryDemand::default();
    let visible = reader.read_event(original.event_id.clone(), demand).await?;
    assert_eq!(
        decode_event_envelope(&visible)?
            .bodies
            .into_iter()
            .map(|body| body.key)
            .collect::<Vec<_>>(),
        ["tool.arguments", "tool.result", "tool.output-artifacts"]
    );
    let stored = reader
        .list_bodies(original.event_id.clone(), None, demand)
        .await?;
    assert_eq!(stored.entries.len(), 2);
    for reference in old_refs {
        if reference.body_key == "native.tool-task.v2" {
            assert!(matches!(
                reader.read_body(reference.clone(), 0, 16).await,
                Err(HistoryError::NotFound(_))
            ));
            assert!(matches!(
                reader.verify_body(reference).await,
                Err(HistoryError::NotFound(_))
            ));
        } else {
            assert!(
                !reader
                    .read_body(reference.clone(), 0, 16)
                    .await?
                    .bytes
                    .is_empty()
            );
            reader.verify_body(reference).await?;
        }
    }
    assert_eq!(
        reader
            .read_committed_tool_receipt("parent".into(), original.event_id, "native.tool-task.v2")
            .await?,
        Some(vec![b'r'; 17 * 1024])
    );
    reader.close().await;
    Ok(())
}

#[test]
fn wait_and_sleep_fold_to_one_tool_with_original_turn_and_both_deferred_bodies() -> Result<()> {
    let long_arguments = serde_json::json!({ "detail": "a".repeat(17 * 1024) }).to_string();
    let long_result = "r".repeat(17 * 1024);
    let cases = [
        (
            "wait",
            serde_json::json!({
                "intent": { "kind": "events", "data": { "timeoutMs": 1000, "targets": [] } },
                "state": "waiting",
            }),
            Some("turn-finished"),
        ),
        (
            "sleep",
            serde_json::json!({
                "intent": { "kind": "timer", "data": { "durationMs": 1000 } },
                "state": "waiting",
            }),
            None,
        ),
    ];
    for (tool, wait, completed_turn) in cases {
        let mut called = make_tool_event(
            "called",
            "wait-call",
            tool,
            HistoryEventKind::ToolCalled,
            &long_arguments,
            None,
            "turn-called",
            "history",
        )?;
        let mut call_payload: EventPayloadEnvelope = serde_json::from_str(&called.payload_json)?;
        call_payload.data["wait"] = wait.clone();
        crate::studio::runtime::chat_item::prepare_product_history(
            &mut called,
            "database",
            call_payload,
        )?;
        called.seq = 11;
        let mut completed = make_tool_event(
            "completed",
            "wait-call",
            tool,
            HistoryEventKind::ToolCompleted,
            "",
            Some(&long_result),
            "payload-turn",
            "history",
        )?;
        let mut result_payload: EventPayloadEnvelope =
            serde_json::from_str(&completed.payload_json)?;
        result_payload
            .bodies
            .retain(|body| body.key != "tool.arguments");
        crate::studio::runtime::chat_item::prepare_product_history(
            &mut completed,
            "database",
            result_payload,
        )?;
        completed.seq = 15;
        completed.turn_id = completed_turn.map(str::to_owned);

        let members =
            super::fold_work_group_members(vec![called.to_record(), completed.to_record()]);
        let [
            WorkGroupMember::ToolCall {
                id,
                seq,
                call_id,
                turn_id,
                tool_name,
                status,
                bodies,
                wait_json,
                ..
            },
        ] = members.as_slice()
        else {
            panic!("expected one completed {tool} call, got {members:?}");
        };
        assert_eq!(id, "call:wait-call");
        assert_eq!(*seq, 15);
        assert_eq!(call_id, "wait-call");
        assert_eq!(
            turn_id.as_deref(),
            Some(completed_turn.unwrap_or("turn-called"))
        );
        assert_eq!(tool_name, tool);
        assert_eq!(status, "succeeded");
        assert_eq!(wait_json.as_deref(), Some(wait.to_string().as_str()));
        let keys_and_owners: Vec<_> = bodies
            .iter()
            .map(|body| {
                (
                    body.body_key.as_str(),
                    body.owner_event_id.as_str(),
                    body.byte_length,
                )
            })
            .collect();
        assert_eq!(
            keys_and_owners,
            [
                ("tool.arguments", "called", long_arguments.len() as u64),
                ("tool.result", "completed", long_result.len() as u64),
            ]
        );
    }
    Ok(())
}

#[tokio::test]
async fn live_turns_use_committed_rows_and_match_the_reopened_timeline() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let db_path = temp.path().join("history.sqlite");
    let store = HistoryStore::open(&db_path, "thread-1", HistoryLimits::default()).await?;
    let db_id = store.database_id().to_owned();
    let bus = MetaEventBus::open(
        store.clone(),
        any_agent::thread::current::RuntimeEpoch::new(),
    );

    let meta = SessionMetaLayer::empty("thread-1").snapshot();
    let reader = HistoryStore::open_reader(&db_path, "thread-1", HistoryLimits::default()).await?;
    let feed = open_test_feed("thread-1", reader, Some(bus.clone()), meta, 64).await?;

    // Drain initial Reset + LiveStatus(Idle) + SessionMeta.
    let reset = feed.next_event().await.unwrap();
    assert!(matches!(
        reset,
        ConversationEvent::Timeline(TimelinePatch::Reset { items, .. }) if items.is_empty()
    ));
    let _ = feed.next_event().await.unwrap();
    let _ = feed.next_event().await.unwrap();

    // 1. The user input is presented once the transaction is committed.
    let user_ev = make_text_event(
        "input-1",
        HistoryEventKind::InputAccepted,
        Some(ThreadTextChannel::User),
        "run ls",
        "turn-1",
        &db_id,
    )?;
    bus.admit_history(vec![user_ev]).await?;
    assert_eq!(store.durable_head(), 1);

    let mut live_items = Vec::new();
    loop {
        match feed.next_event().await.unwrap() {
            ConversationEvent::Timeline(TimelinePatch::Append { items }) => {
                live_items.extend(items);
                break;
            }
            ConversationEvent::LiveStatus(_) => {}
            other => panic!("expected Append user message, got {other:?}"),
        }
    }
    assert!(matches!(
        feed.next_event().await.unwrap(),
        ConversationEvent::InputPresented { input_id, .. } if input_id == "input-1"
    ));

    // 2. Work items (Reasoning + ToolCalled + ToolCompleted) MUST NOT push to Timeline until sealed.
    let work1 = make_text_event(
        "reason-1",
        HistoryEventKind::ReasoningCompleted,
        None,
        "checking workspace",
        "turn-1",
        &db_id,
    )?;
    let work2 = make_tool_event(
        "tool-called-1",
        "call-1",
        "shell",
        HistoryEventKind::ToolCalled,
        r#"{"command":"ls"}"#,
        None,
        "turn-1",
        &db_id,
    )?;
    let work3 = make_tool_event(
        "tool-done-1",
        "call-1",
        "shell",
        HistoryEventKind::ToolCompleted,
        r#"{"command":"ls"}"#,
        Some("Cargo.toml"),
        "turn-1",
        &db_id,
    )?;
    let seqs = bus.admit_history(vec![work1, work2, work3]).await?;
    let first_work_seq = seqs[0];

    // 3. TextStreamStarted only changes live status; Work stays pending until Boundary.
    bus.emit_core_event(any_agent::thread::CoreEvent::Live(
        CoreLiveEvent::TextStreamStarted {
            attempt_id: "att-1".into(),
            item_id: "text-1".into(),
            generation: 0,
        },
    ))
    .await;

    // The status frame is an ordering barrier: no Timeline patch may precede it.
    loop {
        match tokio::time::timeout(Duration::from_secs(2), feed.next_event()).await? {
            Some(ConversationEvent::LiveStatus(snapshot))
                if matches!(snapshot.phase, LiveStatusPhase::StreamingText { .. }) =>
            {
                break;
            }
            Some(ConversationEvent::LiveStatus(_)) => {}
            other => panic!("unexpected event before Boundary: {other:?}"),
        }
    }

    // 4. Final AssistantText -> Boundary(2).
    let ans = make_text_event(
        "text-1",
        HistoryEventKind::TextCompleted,
        Some(ThreadTextChannel::Final),
        "Done!",
        "turn-1",
        &db_id,
    )?;
    bus.admit_history(vec![ans]).await?;
    loop {
        match tokio::time::timeout(Duration::from_secs(2), feed.next_event()).await? {
            Some(ConversationEvent::Timeline(TimelinePatch::Append { items })) => {
                assert_eq!(
                    items.len(),
                    2,
                    "Boundary must publish group and text together"
                );
                assert!(
                    matches!(&items[0], TimelineItem::WorkGroup { id, member_count: 2, .. }
                    if id == &format!("work:{first_work_seq}"))
                );
                live_items.extend(items);
                break;
            }
            Some(ConversationEvent::LiveStatus(_)) => {}
            other => panic!("unexpected event: {other:?}"),
        }
    }

    // 5. Verify WorkGroup expansion folds `ToolCalled` + `ToolCompleted` into 1 ToolCall member + 1 Reasoning member.
    let members = match &live_items[1] {
        TimelineItem::WorkGroup {
            after_boundary_seq,
            before_boundary_seq,
            ..
        } => {
            feed.load_work_group_members(*after_boundary_seq, *before_boundary_seq, None, 32)
                .await?
                .members
        }
        other => panic!("expected WorkGroup, got {other:?}"),
    };
    assert_eq!(members.len(), 2);
    assert!(matches!(members[0].kind, MemberHeadKind::Reasoning { .. }));
    let member = feed
        .read_work_member_detail(members[1].reference.clone(), None)
        .await?
        .member
        .context("initial member card")?;
    assert!(matches!(
        &*member,
        WorkGroupMember::ToolCall { call_id, status, arguments: Some(args), result_preview: Some(res), .. }
        if call_id == "call-1" && status == "succeeded" && args.contains("ls") && res == "Cargo.toml"
    ));

    // Reopen SQLite and assert that live and rebuilt timeline IDs agree.
    feed.close().await;
    bus.close().await;
    store.close().await?;

    let reopened = HistoryStore::open(&db_path, "thread-1", HistoryLimits::default()).await?;
    let cold_feed = open_test_feed(
        "thread-1",
        reopened.reader(),
        None,
        SessionMetaLayer::empty("thread-1").snapshot(),
        64,
    )
    .await?;
    let cold_items = match cold_feed.next_event().await.unwrap() {
        ConversationEvent::Timeline(TimelinePatch::Reset { items, .. }) => items,
        other => panic!("expected cold Reset, got {other:?}"),
    };
    assert_eq!(
        live_items, cold_items,
        "IDs, ranges and summaries must survive restart"
    );

    cold_feed.close().await;
    reopened.close().await?;
    Ok(())
}

#[test]
fn live_status_state_machine_transitions_and_coalescing() {
    let sm = LiveStatusDataLayer::new();
    assert!(matches!(sm.snapshot().phase, LiveStatusPhase::Idle));

    // Reasoning switches Idle -> Working
    let snap = sm
        .on_live_event(&CoreLiveEvent::ReasoningDelta {
            attempt_id: "a1".into(),
            item_id: "r1".into(),
            generation: 0,
            text: "thinking step".into(),
            replace: false,
            is_summary: false,
        })
        .unwrap();
    assert!(matches!(snap.phase, LiveStatusPhase::Working { .. }));

    // TextStreamStarted switches Working -> StreamingText immediately
    let snap = sm
        .on_live_event(&CoreLiveEvent::TextStreamStarted {
            attempt_id: "a1".into(),
            item_id: "t1".into(),
            generation: 0,
        })
        .unwrap();
    assert!(matches!(snap.phase, LiveStatusPhase::StreamingText { .. }));

    // TextStreamDelta is buffered (None) until 16ms flush_coalesced()
    assert!(
        sm.on_live_event(&CoreLiveEvent::TextStreamDelta {
            attempt_id: "a1".into(),
            item_id: "t1".into(),
            generation: 0,
            text: "Hello ".into(),
            replace: false,
        })
        .is_none()
    );
    assert!(
        sm.on_live_event(&CoreLiveEvent::TextStreamDelta {
            attempt_id: "a1".into(),
            item_id: "t1".into(),
            generation: 0,
            text: "world".into(),
            replace: false,
        })
        .is_none()
    );
    let flushed = sm.flush_coalesced().unwrap();
    assert!(matches!(
        &flushed.phase,
        LiveStatusPhase::StreamingText { text, .. } if text == "Hello world"
    ));
    assert!(STREAMING_TEXT_COALESCE_INTERVAL == Duration::from_millis(16));

    // TextStreamEnded while turn active -> Working
    let snap = sm
        .on_live_event(&CoreLiveEvent::TextStreamEnded {
            attempt_id: "a1".into(),
            item_id: "t1".into(),
            generation: 0,
        })
        .unwrap();
    assert!(matches!(snap.phase, LiveStatusPhase::Working { .. }));

    // CompactionStarted -> Compacting
    let snap = sm
        .on_live_event(&CoreLiveEvent::CompactionStarted {
            turn_id: Some("turn-1".into()),
            revision: 1,
            manual: false,
        })
        .unwrap();
    assert!(matches!(
        snap.phase,
        LiveStatusPhase::Compacting { manual: false, .. }
    ));
}

#[tokio::test]
async fn load_older_preserves_page_seam_work_group_and_seals_bounded_ranges() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let db_path = temp.path().join("history.sqlite");
    let store = HistoryStore::open(&db_path, "thread-pages", HistoryLimits::default()).await?;
    let db_id = store.database_id().to_owned();
    let bus = MetaEventBus::open(
        store.clone(),
        any_agent::thread::current::RuntimeEpoch::new(),
    );

    // Build: B1 (user) -> W1 (tool) -> B2 (assistant) -> W2 (tool) -> B3 (assistant)
    let b1 = make_text_event(
        "b1",
        HistoryEventKind::InputAccepted,
        Some(ThreadTextChannel::User),
        "first",
        "turn-1",
        &db_id,
    )?;
    let w1 = make_tool_event(
        "w1",
        "call-w1",
        "shell",
        HistoryEventKind::ToolCompleted,
        "{}",
        Some("ok1"),
        "turn-1",
        &db_id,
    )?;
    let b2 = make_text_event(
        "b2",
        HistoryEventKind::TextCompleted,
        Some(ThreadTextChannel::Final),
        "second",
        "turn-1",
        &db_id,
    )?;
    let w2 = make_tool_event(
        "w2",
        "call-w2",
        "shell",
        HistoryEventKind::ToolCompleted,
        "{}",
        Some("ok2"),
        "turn-2",
        &db_id,
    )?;
    let b3 = make_text_event(
        "b3",
        HistoryEventKind::TextCompleted,
        Some(ThreadTextChannel::Final),
        "third",
        "turn-2",
        &db_id,
    )?;
    bus.admit_history(vec![b1, w1, b2]).await?;
    store.flush().await?;
    bus.admit_history(vec![w2, b3]).await?;
    let mut layer = super::timeline_layer::TimelineDataLayer::new();
    let reader = store.reader();
    let expected = match layer.load_initial_page(&reader, 64).await? {
        TimelinePatch::Reset { items, .. } => items,
        other => panic!("expected Reset, got {other:?}"),
    };
    assert_eq!(
        expected.iter().map(TimelineItem::id).collect::<Vec<_>>(),
        ["msg:1", "work:2", "msg:3", "work:4", "msg:5"]
    );
    let mut paged = Vec::new();
    let mut page = layer.load_initial_page(&reader, 1).await?;
    loop {
        let (mut items, cursor) = match page {
            TimelinePatch::Reset {
                items,
                older_cursor,
                ..
            }
            | TimelinePatch::PrependOlder {
                items,
                older_cursor,
                ..
            } => (items, older_cursor),
            other => panic!("unexpected page {other:?}"),
        };
        items.append(&mut paged);
        paged = items;
        match cursor {
            Some(cursor) => page = layer.load_older(&reader, cursor, 1).await?,
            None => break,
        }
    }
    assert_eq!(
        paged, expected,
        "paging across a work group boundary must match the full page"
    );
    reader.close().await;
    bus.close().await;
    store.close().await?;

    // Cold open with limit = 1 boundary (gets [B3]), then load_older(1) (must get [B2, WorkGroup(W2)])!
    let reopened = HistoryStore::open(&db_path, "thread-pages", HistoryLimits::default()).await?;
    let feed = open_test_feed(
        "thread-pages",
        reopened.reader(),
        None,
        SessionMetaLayer::empty("thread-pages").snapshot(),
        1,
    )
    .await?;

    let (items0, cursor0) = match feed.next_event().await.unwrap() {
        ConversationEvent::Timeline(TimelinePatch::Reset {
            items,
            has_more_older,
            older_cursor,
            ..
        }) => {
            assert!(has_more_older);
            (items, older_cursor.unwrap())
        }
        other => panic!("expected Reset, got {other:?}"),
    };
    assert_eq!(items0.len(), 1);
    assert!(matches!(&items0[0], TimelineItem::AssistantText { text, .. } if text == "third"));

    let mut cold_paged = items0;
    let patch1 = feed.load_older(cursor0.clone(), 1).await?;
    let repeated = feed.load_older(cursor0, 1).await?;
    let page_items = |patch: TimelinePatch| match patch {
        TimelinePatch::PrependOlder { items, .. } => items,
        other => panic!("expected PrependOlder, got {other:?}"),
    };
    assert_eq!(page_items(repeated), page_items(patch1.clone()));
    match patch1 {
        TimelinePatch::PrependOlder {
            mut items,
            older_cursor,
            ..
        } => {
            assert_eq!(
                items.len(),
                2,
                "expected [B2, WorkGroup(w2)], got {items:?}"
            );
            assert!(
                matches!(&items[0], TimelineItem::AssistantText { text, .. } if text == "second")
            );
            assert!(matches!(
                &items[1],
                TimelineItem::WorkGroup {
                    member_count: 1,
                    ..
                }
            ));
            items.append(&mut cold_paged);
            cold_paged = items;
            match feed
                .load_older(older_cursor.expect("B1 remains"), 1)
                .await?
            {
                TimelinePatch::PrependOlder {
                    mut items,
                    has_more_older: false,
                    ..
                } => {
                    items.append(&mut cold_paged);
                    cold_paged = items;
                }
                other => panic!("expected final older page, got {other:?}"),
            }
        }
        other => panic!("expected PrependOlder, got {other:?}"),
    }
    assert_eq!(
        cold_paged, expected,
        "cold pagination must preserve group IDs and member bounds"
    );

    feed.close().await;
    reopened.close().await?;
    Ok(())
}

#[tokio::test]
async fn live_sealed_work_group_expands_without_leaking_next_turn_and_broadcasts_coalesced_to_two_feeds()
-> Result<()> {
    let temp = tempfile::tempdir()?;
    let db_path = temp.path().join("history.sqlite");
    let store = HistoryStore::open(&db_path, "thread-multi", HistoryLimits::default()).await?;
    let db_id = store.database_id().to_owned();
    let bus = MetaEventBus::open(
        store.clone(),
        any_agent::thread::current::RuntimeEpoch::new(),
    );

    let feed1 = open_test_feed(
        "thread-multi",
        store.reader(),
        Some(bus.clone()),
        SessionMetaLayer::empty("thread-multi").snapshot(),
        64,
    )
    .await?;
    let feed2 = open_test_feed(
        "thread-multi",
        store.reader(),
        Some(bus.clone()),
        SessionMetaLayer::empty("thread-multi").snapshot(),
        64,
    )
    .await?;

    // Drain initial Reset + LiveStatus + SessionMeta on both feeds.
    for f in [&feed1, &feed2] {
        for _ in 0..3 {
            let _ = f.next_event().await.unwrap();
        }
    }

    // Check dual-feed coalesced StreamingText delivery.
    bus.emit_core_event(any_agent::thread::CoreEvent::Live(
        CoreLiveEvent::TextStreamStarted {
            attempt_id: "att-1".into(),
            item_id: "item-1".into(),
            generation: 0,
        },
    ))
    .await;
    bus.emit_core_event(any_agent::thread::CoreEvent::Live(
        CoreLiveEvent::TextStreamDelta {
            attempt_id: "att-1".into(),
            item_id: "item-1".into(),
            generation: 0,
            text: "abc".into(),
            replace: false,
        },
    ))
    .await;
    for f in [&feed1, &feed2] {
        let mut saw_stream = false;
        let mut saw_delta = false;
        for _ in 0..4 {
            if let Ok(Some(ConversationEvent::LiveStatus(snap))) =
                tokio::time::timeout(Duration::from_millis(200), f.next_event()).await
            {
                if matches!(snap.phase, LiveStatusPhase::StreamingText { .. }) {
                    saw_stream = true;
                }
                if matches!(&snap.phase, LiveStatusPhase::StreamingText { text, .. } if text == "abc")
                {
                    saw_delta = true;
                    break;
                }
            }
        }
        assert!(
            saw_stream && saw_delta,
            "each feed must receive coalesced StreamingText"
        );
    }

    // A durable Boundary seals Turn 1; later Turn 2 work must stay outside its range.
    let w_t1 = make_tool_event(
        "w-t1",
        "call-t1",
        "shell",
        HistoryEventKind::ToolCompleted,
        "{}",
        Some("t1"),
        "turn-1",
        &db_id,
    )?;
    bus.admit_history(vec![w_t1]).await?;
    bus.emit_core_event(any_agent::thread::CoreEvent::Live(
        CoreLiveEvent::TextStreamStarted {
            attempt_id: "att-2".into(),
            item_id: "item-2".into(),
            generation: 0,
        },
    ))
    .await;
    bus.admit_history(vec![make_text_event(
        "ans-t1",
        HistoryEventKind::TextCompleted,
        Some(ThreadTextChannel::Final),
        "turn 1 done",
        "turn-1",
        &db_id,
    )?])
    .await?;

    let wg = loop {
        match tokio::time::timeout(Duration::from_secs(2), feed1.next_event()).await? {
            Some(ConversationEvent::Timeline(TimelinePatch::Append { mut items })) => {
                break items.remove(0);
            }
            Some(ConversationEvent::LiveStatus(_)) => {}
            other => panic!("expected Append WorkGroup, got {other:?}"),
        }
    };

    // Append Turn 2 work after the sealing Boundary.
    let w_t2 = make_tool_event(
        "w-t2",
        "call-t2",
        "grep",
        HistoryEventKind::ToolCompleted,
        "{}",
        Some("t2"),
        "turn-2",
        &db_id,
    )?;
    let seqs_t2 = bus.admit_history(vec![w_t2]).await?;
    let w_t2_seq = seqs_t2[0];

    // Expanding `wg` MUST only return `call-t1` (using latest head + bounded `before_boundary_seq`), never `call-t2`!
    let TimelineItem::WorkGroup {
        after_boundary_seq,
        before_boundary_seq,
        ..
    } = wg
    else {
        panic!("expected WorkGroup");
    };
    let members = feed1
        .load_work_group_members(after_boundary_seq, before_boundary_seq, None, 32)
        .await?
        .members;
    assert_eq!(members.len(), 1);
    assert!(
        matches!(&members[0].kind, MemberHeadKind::ToolCall { call_id, .. } if call_id == "call-t1")
    );

    // Seal Turn 2 before reopening in the middle of the next group.
    let ans1 = make_text_event(
        "ans-t2",
        HistoryEventKind::TextCompleted,
        Some(ThreadTextChannel::Final),
        "turn 2 done",
        "turn-2",
        &db_id,
    )?;
    // Admit another Turn 2 work item + mid-turn cold open scenario after a fresh Boundary:
    bus.admit_history(vec![ans1]).await?;
    let w_t3 = make_tool_event(
        "w-t3",
        "call-t3",
        "shell",
        HistoryEventKind::ToolCompleted,
        "{}",
        Some("t3"),
        "turn-3",
        &db_id,
    )?;
    let seqs_t3 = bus.admit_history(vec![w_t3]).await?;
    let w_t3_seq = seqs_t3[0];

    // Mid-turn cold open while `LiveStatusPhase::Working` merges pre-open & post-open work into ONE WorkGroup.
    bus.emit_core_event(any_agent::thread::CoreEvent::Live(
        CoreLiveEvent::ReasoningDelta {
            attempt_id: "att-3".into(),
            item_id: "reason-3".into(),
            generation: 0,
            text: "thinking".into(),
            replace: false,
            is_summary: false,
        },
    ))
    .await;
    // Wait until LiveStatus becomes Working before opening feed3.
    loop {
        if matches!(
            bus.live_status().snapshot().phase,
            LiveStatusPhase::Working { .. }
        ) {
            break;
        }
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
    let feed3 = open_test_feed(
        "thread-multi",
        store.reader(),
        Some(bus.clone()),
        SessionMetaLayer::empty("thread-multi").snapshot(),
        64,
    )
    .await?;
    let reset3 = match feed3.next_event().await.unwrap() {
        ConversationEvent::Timeline(TimelinePatch::Reset { items, .. }) => items,
        other => panic!("expected Reset on mid-turn open, got {other:?}"),
    };
    // `w_t3` must NOT have been prematurely sealed into Reset items while Working live!
    assert!(
        reset3
            .iter()
            .all(|item| item.id() != format!("work:{w_t3_seq}")),
        "mid-turn open must keep trailing w_t3 in pending_work: {reset3:?}"
    );
    assert!(w_t2_seq < w_t3_seq);
    // Pre-open and post-open work must form one group when a Boundary arrives.
    let _ = feed3.next_event().await.unwrap();
    let _ = feed3.next_event().await.unwrap();
    let w_t2_b = make_tool_event(
        "w-t2-b",
        "call-t2-b",
        "read",
        HistoryEventKind::ToolCompleted,
        "{}",
        Some("t2b"),
        "turn-2",
        &db_id,
    )?;
    bus.admit_history(vec![w_t2_b]).await?;
    bus.emit_core_event(any_agent::thread::CoreEvent::Live(
        CoreLiveEvent::TextStreamStarted {
            attempt_id: "att-3".into(),
            item_id: "item-3".into(),
            generation: 0,
        },
    ))
    .await;
    bus.admit_history(vec![make_text_event(
        "ans-t3",
        HistoryEventKind::TextCompleted,
        Some(ThreadTextChannel::Final),
        "turn 3 done",
        "turn-3",
        &db_id,
    )?])
    .await?;
    let sealed_mid = loop {
        match tokio::time::timeout(Duration::from_secs(2), feed3.next_event()).await? {
            Some(ConversationEvent::Timeline(TimelinePatch::Append { mut items })) => {
                break items.remove(0);
            }
            Some(ConversationEvent::LiveStatus(_)) => {}
            other => panic!("expected combined WorkGroup, got {other:?}"),
        }
    };
    assert!(
        matches!(
            sealed_mid,
            TimelineItem::WorkGroup {
                member_count: 2,
                ..
            }
        ),
        "expected combined 2-member WorkGroup, got {sealed_mid:?}"
    );

    feed1.close().await;
    feed2.close().await;
    feed3.close().await;
    bus.close().await;
    store.close().await?;
    Ok(())
}

#[tokio::test]
async fn cold_opened_feed_transitions_seamlessly_when_bus_attaches() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let db_path = temp.path().join("history.sqlite");
    let store = HistoryStore::open(&db_path, "thread-cold-live", HistoryLimits::default()).await?;
    let db_id = store.database_id().to_owned();

    // Seed one completed user turn while still cold.
    let prior_bus = MetaEventBus::open(
        store.clone(),
        any_agent::thread::current::RuntimeEpoch::new(),
    );
    let prior_input = make_text_event(
        "input-old",
        HistoryEventKind::InputAccepted,
        Some(ThreadTextChannel::User),
        "hello",
        "turn-old",
        &db_id,
    )?;
    let prior_reply = make_text_event(
        "reply-old",
        HistoryEventKind::TextCompleted,
        Some(ThreadTextChannel::Final),
        "old reply",
        "turn-old",
        &db_id,
    )?;
    prior_bus
        .admit_history(vec![prior_input, prior_reply])
        .await?;
    store.flush().await?;
    prior_bus.close().await;

    // Open ConversationFeed while no bus is active (bus_tx = None).
    let (bus_tx, bus_rx) = tokio::sync::watch::channel(None);
    let feed = ConversationFeed::open(
        "thread-cold-live",
        HistoryStore::open_reader(&db_path, "thread-cold-live", HistoryLimits::default()).await?,
        bus_rx,
        SessionMetaLayer::empty("thread-cold-live").snapshot(),
        1,
    )
    .await?;

    let Some(ConversationEvent::Timeline(TimelinePatch::Reset {
        items,
        older_cursor,
        ..
    })) = feed.next_event().await
    else {
        panic!("cold feed should open with a reset");
    };
    assert_eq!(items.len(), 1);
    let older_cursor = older_cursor.expect("cold cut must have an older page");
    let _ = feed.next_event().await.unwrap(); // initial Idle LiveStatus
    let _ = feed.next_event().await.unwrap(); // initial SessionMeta

    // Now start a live bus, admit an early commit BEFORE sending bus on watch (testing catchup!),
    // then attach it and emit a live streaming event.
    let live_bus = MetaEventBus::open(
        store.clone(),
        any_agent::thread::current::RuntimeEpoch::new(),
    );
    let early_user = make_text_event(
        "input-new",
        HistoryEventKind::InputAccepted,
        Some(ThreadTextChannel::User),
        "live follow-up",
        "turn-new",
        &db_id,
    )?;
    let early_seq = store.accept_batch(&[early_user]).await?[0];
    // This transaction is already committed before the live owner becomes visible.
    store.flush().await?;
    assert!(store.durable_head() >= early_seq);
    bus_tx.send(Some(live_bus.clone()))?;
    live_bus
        .emit_core_event(any_agent::thread::CoreEvent::Live(
            CoreLiveEvent::TextStreamStarted {
                attempt_id: "att-live".into(),
                item_id: "item-live".into(),
                generation: 0,
            },
        ))
        .await;

    let mut saw_new_user = false;
    let mut saw_stream = false;
    for _ in 0..8 {
        match tokio::time::timeout(Duration::from_secs(2), feed.next_event()).await? {
            Some(ConversationEvent::Timeline(TimelinePatch::Append { items })) => {
                if items
                    .iter()
                    .any(|item| matches!(item, TimelineItem::UserMessage { text, .. } if text == "live follow-up"))
                {
                    saw_new_user = true;
                }
            }
            Some(ConversationEvent::LiveStatus(snap)) => {
                if matches!(snap.phase, LiveStatusPhase::StreamingText { .. }) {
                    saw_stream = true;
                }
            }
            Some(ConversationEvent::InputPresented { .. } | ConversationEvent::SessionMeta(_)) => {}
            other => panic!("unexpected event on cold->live transition: {other:?}"),
        }
        if saw_new_user && saw_stream {
            break;
        }
    }
    assert!(saw_new_user && saw_stream);

    let work = make_tool_event(
        "live-tool-completed",
        "new-call",
        "shell",
        HistoryEventKind::ToolCompleted,
        "{}",
        Some("result"),
        "turn-new",
        &db_id,
    )?;
    let long_reply = "pending long reply ".repeat(4096);
    let reply = make_text_event(
        "reply-new",
        HistoryEventKind::TextCompleted,
        Some(ThreadTextChannel::Final),
        &long_reply,
        "turn-new",
        &db_id,
    )?;
    let sequences = live_bus.admit_history(vec![work, reply]).await?;
    store.flush().await?;
    let (members, body_ref) = loop {
        let event = tokio::time::timeout(Duration::from_secs(2), feed.next_event())
            .await?
            .ok_or_else(|| anyhow::anyhow!("feed closed before the new work group"))?;
        if let ConversationEvent::Timeline(TimelinePatch::Append { items }) = event
            && let Some(TimelineItem::WorkGroup {
                after_boundary_seq,
                before_boundary_seq,
                ..
            }) = items.first()
        {
            let members = feed
                .load_work_group_members(*after_boundary_seq, *before_boundary_seq, None, 32)
                .await?
                .members;
            let Some(TimelineItem::AssistantText {
                body_ref: Some(reference),
                ..
            }) = items.get(1)
            else {
                panic!("new long reply must expose its body reference");
            };
            break (members, reference.clone());
        }
    };
    assert!(store.durable_head() >= sequences[1]);
    assert!(
        matches!(members.as_slice(), [WorkMemberHead { kind: MemberHeadKind::ToolCall { call_id, .. }, .. }] if call_id == "new-call")
    );
    assert!(body_ref.inline_text.is_none());
    let offset = 65_536;
    let window = feed.read_body_window(&body_ref, offset, 4096).await?;
    assert_eq!(window.offset, offset);
    assert_eq!(window.total_bytes, long_reply.len() as u64);
    assert_eq!(
        window.text.as_deref(),
        Some(&long_reply[offset as usize..offset as usize + 4096])
    );
    assert!(!window.eof);
    assert!(matches!(
        feed.load_older(older_cursor, 4).await?,
        TimelinePatch::PrependOlder { items, .. } if items.iter().any(|item|
            matches!(item, TimelineItem::UserMessage { text, .. } if text == "hello"))
    ));

    bus_tx.send(None)?;
    let idle_revision = loop {
        if let Some(ConversationEvent::LiveStatus(snapshot)) =
            tokio::time::timeout(Duration::from_secs(2), feed.next_event()).await?
            && snapshot.phase == LiveStatusPhase::Idle
        {
            break snapshot.revision;
        }
    };
    let restarted_bus = MetaEventBus::open(
        store.clone(),
        any_agent::thread::current::RuntimeEpoch::new(),
    );
    bus_tx.send(Some(restarted_bus.clone()))?;
    restarted_bus
        .emit_core_event(CoreEvent::Live(CoreLiveEvent::TextStreamStarted {
            attempt_id: "att-restarted".into(),
            item_id: "item-restarted".into(),
            generation: 0,
        }))
        .await;
    loop {
        if let Some(ConversationEvent::LiveStatus(snapshot)) =
            tokio::time::timeout(Duration::from_secs(2), feed.next_event()).await?
            && matches!(snapshot.phase, LiveStatusPhase::StreamingText { item_id, .. } if item_id == "item-restarted")
        {
            assert!(snapshot.revision > idle_revision);
            break;
        }
    }

    feed.close().await;
    restarted_bus.close().await;
    live_bus.close().await;
    store.close().await?;
    Ok(())
}

#[tokio::test]
async fn leading_work_before_first_boundary_is_materialized_with_no_more_older() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let db_path = temp.path().join("history.sqlite");
    let store =
        HistoryStore::open(&db_path, "thread-leading-work", HistoryLimits::default()).await?;
    let db_id = store.database_id().to_owned();

    let work = make_tool_event(
        "ev-work-1",
        "call-1",
        "shell",
        HistoryEventKind::ToolCalled,
        r#"{"command":"ls"}"#,
        Some("ok"),
        "turn-1",
        &db_id,
    )?;
    let boundary = make_text_event(
        "ev-text-1",
        HistoryEventKind::TextCompleted,
        Some(ThreadTextChannel::Final),
        "done",
        "turn-1",
        &db_id,
    )?;
    store.accept_batch(&[work, boundary]).await?;
    store.flush().await?;

    let mut layer = super::timeline_layer::TimelineDataLayer::new();
    let patch = layer.load_initial_page(&store.reader(), 64).await?;
    match patch {
        TimelinePatch::Reset {
            items,
            has_more_older,
            older_cursor,
            ..
        } => {
            assert!(!has_more_older, "leading work was already materialized");
            assert!(older_cursor.is_none());
            assert_eq!(items.len(), 2);
            assert!(matches!(items[0], TimelineItem::WorkGroup { .. }));
            assert!(matches!(items[1], TimelineItem::AssistantText { .. }));
        }
        other => panic!("expected Reset patch, got {other:?}"),
    }

    store.close().await?;
    Ok(())
}

#[tokio::test]
async fn idle_and_restarted_tail_waits_for_boundary_with_or_without_prior_boundary() -> Result<()> {
    for prior_boundary in [false, true] {
        let temp = tempfile::tempdir()?;
        let db_path = temp.path().join("history.sqlite");
        let store = HistoryStore::open(&db_path, "tail", HistoryLimits::default()).await?;
        let db_id = store.database_id().to_owned();
        if prior_boundary {
            store
                .accept_batch(&[make_text_event(
                    "input",
                    HistoryEventKind::InputAccepted,
                    Some(ThreadTextChannel::User),
                    "begin",
                    "turn-1",
                    &db_id,
                )?])
                .await?;
        }
        // One long-running call receives revisions spanning several read pages. The next
        // boundary must seal one stable member for it, regardless of the feed's opening cut.
        let updates = (0..270)
            .map(|index| {
                make_tool_event(
                    &format!("w1-{index}"),
                    "call-1",
                    "shell",
                    HistoryEventKind::ToolCalled,
                    "{}",
                    None,
                    "turn-1",
                    &db_id,
                )
            })
            .collect::<Result<Vec<_>>>()?;
        let first_work = store.accept_batch(&updates).await?[0];
        store
            .accept_batch(&[HistoryEvent::new(
                "ended",
                HistoryEventKind::TurnEnded,
                HistoryTimelineRole::Hidden,
                1_000_200,
            )])
            .await?;

        let mut layer = super::timeline_layer::TimelineDataLayer::new();
        let expected_initial = match layer.load_initial_page(&store.reader(), 1).await? {
            TimelinePatch::Reset {
                items,
                has_more_older: false,
                older_cursor: None,
                ..
            } => items,
            other => panic!("unexpected tail page: {other:?}"),
        };
        assert_eq!(
            expected_initial.len(),
            usize::from(prior_boundary),
            "tail must stay pending"
        );
        store.close().await?;

        let reopened = HistoryStore::open(&db_path, "tail", HistoryLimits::default()).await?;
        let mut cold = super::timeline_layer::TimelineDataLayer::new();
        match cold.load_initial_page(&reopened.reader(), 1).await? {
            TimelinePatch::Reset { items, .. } => assert_eq!(items, expected_initial),
            other => panic!("expected cold Reset, got {other:?}"),
        }

        let mut work = make_tool_event(
            "w2",
            "call-2",
            "shell",
            HistoryEventKind::ToolCompleted,
            "{}",
            Some("two"),
            "turn-2",
            &db_id,
        )?;
        let mut boundary = make_text_event(
            "text",
            HistoryEventKind::TextCompleted,
            Some(ThreadTextChannel::Final),
            "done",
            "turn-2",
            &db_id,
        )?;
        let seqs = reopened
            .accept_batch(&[work.clone(), boundary.clone()])
            .await?;
        work.seq = seqs[0];
        boundary.seq = seqs[1];
        let mut expected_append = None;
        for mut layer in [layer, cold] {
            assert!(
                layer
                    .on_history_record(&work.to_record(), None, None)
                    .is_empty()
            );
            let appended = layer.on_history_record(&boundary.to_record(), None, None);
            assert!(
                layer
                    .on_history_record(&boundary.to_record(), None, None)
                    .is_empty()
            );
            match &appended[..] {
                [ConversationEvent::Timeline(TimelinePatch::Append { items })] => {
                    assert_eq!(items.len(), 2);
                    assert!(matches!(&items[0], TimelineItem::WorkGroup {
                        id, member_count: 2, after_boundary_seq, before_boundary_seq, ..
                    } if id == &format!("work:{first_work}")
                        && *after_boundary_seq == prior_boundary.then_some(1)
                        && *before_boundary_seq == Some(boundary.seq)));
                }
                other => panic!("expected group plus Boundary, got {other:?}"),
            }
            if let Some(expected) = &expected_append {
                assert_eq!(&appended, expected);
            } else {
                expected_append = Some(appended);
            }
        }
        reopened.close().await?;
    }
    Ok(())
}

#[tokio::test]
async fn live_work_ignores_hidden_events_until_boundary() -> Result<()> {
    let mut layer = super::timeline_layer::TimelineDataLayer::new();

    let mut work1 = make_tool_event(
        "ev-w1",
        "call-w1",
        "read_file",
        HistoryEventKind::ToolCalled,
        r#"{"path":"a"}"#,
        Some("contents"),
        "turn-1",
        "db-1",
    )?;
    work1.seq = 10;
    assert!(
        layer
            .on_history_record(&work1.to_record(), None, None)
            .is_empty()
    );

    let mut ended = HistoryEvent::new(
        "ended",
        HistoryEventKind::TurnEnded,
        HistoryTimelineRole::Hidden,
        1_000_200,
    );
    ended.seq = 11;
    assert!(
        layer
            .on_history_record(&ended.to_record(), None, None)
            .is_empty()
    );

    let mut work2 = make_tool_event(
        "ev-w2",
        "call-w2",
        "edit_file",
        HistoryEventKind::ToolCalled,
        r#"{"path":"b"}"#,
        Some("edited"),
        "turn-1",
        "db-1",
    )?;
    work2.seq = 12;
    assert!(
        layer
            .on_history_record(&work2.to_record(), None, None)
            .is_empty()
    );

    let mut boundary = make_text_event(
        "ev-b2",
        HistoryEventKind::TextCompleted,
        Some(ThreadTextChannel::Final),
        "all set",
        "turn-1",
        "db-1",
    )?;
    boundary.seq = 15;
    let seal2 = layer.on_history_record(&boundary.to_record(), None, None);
    assert_eq!(seal2.len(), 1);
    match &seal2[0] {
        ConversationEvent::Timeline(TimelinePatch::Append { items }) => {
            assert_eq!(items.len(), 2);
            match &items[0] {
                TimelineItem::WorkGroup {
                    id,
                    member_count,
                    after_boundary_seq,
                    before_boundary_seq,
                    ..
                } => {
                    assert_eq!(id, "work:10");
                    assert_eq!(*member_count, 2);
                    assert_eq!(*after_boundary_seq, None);
                    assert_eq!(*before_boundary_seq, Some(15));
                }
                other => panic!("expected WorkGroup, got {other:?}"),
            }
            assert!(matches!(items[1], TimelineItem::AssistantText { .. }));
        }
        other => panic!("expected Append, got {other:?}"),
    }

    Ok(())
}

#[tokio::test]
async fn live_status_coalesces_reasoning_deltas_and_preserves_tool_progress_summary() -> Result<()>
{
    let layer = LiveStatusDataLayer::new();

    // First reasoning delta transitions Idle -> Working immediately.
    let first = layer.on_live_event(&CoreLiveEvent::ReasoningDelta {
        attempt_id: "att-r".into(),
        item_id: "item-r".into(),
        text: "Step 1".into(),
        replace: false,
        generation: 0,
        is_summary: false,
    });
    assert!(matches!(
        first.map(|s| s.phase),
        Some(LiveStatusPhase::Working {
            reasoning_preview: Some(ref p),
            ..
        }) if p == "Step 1"
    ));

    // Subsequent reasoning deltas while Working coalesce until flush_coalesced().
    assert!(
        layer
            .on_live_event(&CoreLiveEvent::ReasoningDelta {
                attempt_id: "att-r".into(),
                item_id: "item-r".into(),
                text: " and 2".into(),
                replace: false,
                generation: 0,
                is_summary: false,
            })
            .is_none()
    );
    let flushed = layer.flush_coalesced();
    assert!(matches!(
        flushed.map(|s| s.phase),
        Some(LiveStatusPhase::Working {
            reasoning_preview: Some(ref p),
            ..
        }) if p == "Step 1 and 2"
    ));
    assert!(layer.flush_coalesced().is_none());

    // ToolProgress updates result_preview only and never overwrites arguments/tool_name across ToolCompleted.
    let _ = layer.on_live_event(&CoreLiveEvent::ToolProgress {
        task_id: "task-x".into(),
        call_id: "call-x".into(),
        tool_id: "shell".into(),
        progress: any_agent::model::ToolProgress::default().applied(
            &any_agent::model::ToolProgressUpdate::replace("stdout", "running cargo test"),
        ),
    });
    let mut completed = make_tool_event(
        "ev-tx",
        "call-x",
        "shell",
        HistoryEventKind::ToolCompleted,
        r#"{"command":"cargo test"}"#,
        Some("ok"),
        "turn-1",
        "db-1",
    )?;
    completed.seq = 20;
    let snap = layer.on_history_record(&completed.to_record()).unwrap();
    match snap.phase {
        LiveStatusPhase::Working { items, .. } => {
            assert_eq!(items.len(), 2);
            assert!(matches!(&items[0], WorkGroupMember::Reasoning { .. }));
            assert!(matches!(
                &items[1],
                WorkGroupMember::ToolCall {
                    tool_name,
                    status,
                    arguments: Some(args),
                    result_preview: Some(res),
                    ..
                } if tool_name == "shell" && status == "succeeded" && args.contains("cargo test") && res == "ok"
            ));
        }
        other => panic!("expected Working phase, got {other:?}"),
    }

    Ok(())
}

#[tokio::test]
async fn live_status_state_machine_stopping_summary_boundary_and_stray_guard() -> Result<()> {
    use any_agent::thread::{ActiveExecution, ExecutionPhase};

    let layer = LiveStatusDataLayer::new();

    // Stray terminal Work event while Idle must NOT wake Working.
    let mut stray = make_tool_event(
        "ev-stray",
        "call-stray",
        "shell",
        HistoryEventKind::ToolCompleted,
        r#"{"command":"pwd"}"#,
        Some("ok"),
        "turn-0",
        "db-0",
    )?;
    stray.seq = 1;
    assert!(layer.on_history_record(&stray.to_record()).is_none());
    assert!(matches!(layer.snapshot().phase, LiveStatusPhase::Idle));

    // RunActivity(Preparing) transitions Idle -> Working immediately with empty container.
    let prep = layer
        .on_live_event(&CoreLiveEvent::RunActivity {
            execution: Some(ActiveExecution {
                id: "exec-1".into(),
                phase: ExecutionPhase::Preparing,
                turn_id: Some("turn-1".into()),
            }),
        })
        .unwrap();
    assert!(matches!(
        prep.phase,
        LiveStatusPhase::Working { ref items, .. } if items.is_empty()
    ));

    // Unmatched ToolCompleted while active appends completed item directly.
    let mut unmatched = make_tool_event(
        "ev-unmatched",
        "call-u",
        "read_file",
        HistoryEventKind::ToolCompleted,
        r#"{"path":"src/main.rs"}"#,
        Some("content"),
        "turn-1",
        "db-1",
    )?;
    unmatched.seq = 2;
    let snap = layer.on_history_record(&unmatched.to_record()).unwrap();
    match snap.phase {
        LiveStatusPhase::Working { items, .. } => {
            assert_eq!(items.len(), 1);
            assert!(matches!(
                &items[0],
                WorkGroupMember::ToolCall {
                    tool_name,
                    status,
                    finished_at_ms: Some(_),
                    ..
                } if tool_name == "read_file" && status == "succeeded"
            ));
        }
        other => panic!("expected Working, got {other:?}"),
    }

    // ReasoningDelta with is_summary=true takes precedence over body deltas in reasoning_preview.
    let _ = layer.on_live_event(&CoreLiveEvent::ReasoningDelta {
        attempt_id: "a1".into(),
        item_id: "r-sum".into(),
        text: "raw chain of thought".into(),
        replace: false,
        generation: 0,
        is_summary: false,
    });
    let _ = layer.on_live_event(&CoreLiveEvent::ReasoningDelta {
        attempt_id: "a1".into(),
        item_id: "r-sum".into(),
        text: "总结摘要".into(),
        replace: false,
        generation: 0,
        is_summary: true,
    });
    let flushed = layer.flush_coalesced().unwrap();
    assert!(matches!(
        &flushed.phase,
        LiveStatusPhase::Working {
            reasoning_preview: Some(preview),
            ..
        } if preview == "总结摘要"
    ));

    // Boundary clears previous working items without waiting for unfinished tools.
    let mut boundary = make_text_event(
        "ev-b1",
        HistoryEventKind::TextCompleted,
        Some(ThreadTextChannel::Final),
        "done text",
        "turn-1",
        "db-1",
    )?;
    boundary.seq = 3;
    let after_boundary = layer.on_history_record(&boundary.to_record()).unwrap();
    assert!(matches!(
        after_boundary.phase,
        LiveStatusPhase::Working { ref items, ref reasoning_preview, .. }
        if items.is_empty() && reasoning_preview.is_none()
    ));

    // Stopping latches until RunActivity(None) arrives.
    let stopping = layer
        .on_live_event(&CoreLiveEvent::RunActivity {
            execution: Some(ActiveExecution {
                id: "exec-1".into(),
                phase: ExecutionPhase::Stopping,
                turn_id: Some("turn-1".into()),
            }),
        })
        .unwrap();
    assert!(matches!(stopping.phase, LiveStatusPhase::Stopping { .. }));

    // Deltas while Stopping are ignored.
    assert!(
        layer
            .on_live_event(&CoreLiveEvent::TextStreamStarted {
                attempt_id: "a1".into(),
                item_id: "t-late".into(),
                generation: 0,
            })
            .is_none()
    );
    assert!(matches!(
        layer.snapshot().phase,
        LiveStatusPhase::Stopping { .. }
    ));

    // RunActivity(None) resets Stopping -> Idle.
    let idle = layer
        .on_live_event(&CoreLiveEvent::RunActivity { execution: None })
        .unwrap();
    assert!(matches!(idle.phase, LiveStatusPhase::Idle));

    Ok(())
}

#[test]
fn live_status_resets_streaming_text_to_working_on_step_preempted() {
    let layer = LiveStatusDataLayer::new();
    assert!(
        layer
            .on_live_event(&CoreLiveEvent::ReasoningDelta {
                attempt_id: "att-1".into(),
                item_id: "reason-1".into(),
                generation: 0,
                text: "old reasoning summary".into(),
                replace: false,
                is_summary: true,
            })
            .is_some()
    );
    assert!(
        layer
            .on_live_event(&CoreLiveEvent::TextStreamStarted {
                attempt_id: "att-1".into(),
                item_id: "item-1".into(),
                generation: 0,
            })
            .is_some()
    );
    assert!(
        layer
            .on_live_event(&CoreLiveEvent::TextStreamDelta {
                attempt_id: "att-1".into(),
                item_id: "item-1".into(),
                generation: 0,
                text: "partial delta".into(),
                replace: false,
            })
            .is_none()
    );

    let mut record = crate::protocol::history::HistoryEventRecord {
        seq: 1,
        event_id: "step-preempted:1".into(),
        kind: HistoryEventKind::StepPreempted,
        timeline_role: HistoryTimelineRole::Hidden,
        occurred_at: Some(2_000),
        recorded_at: 2_000,
        run_id: Some("run-1".into()),
        turn_id: Some("turn-1".into()),
        attempt_id: Some("att-1".into()),
        call_id: None,
        entity_id: Some("att-1".into()),
        message_id: None,
        tool_name: None,
        source: None,
        original: None,
        row_scope: None,
        row_key: None,
        payload_schema: "anywork.business/1".into(),
        payload_json: "{}".into(),
    };
    let snapshot = layer
        .on_history_record(&record)
        .expect("StepPreempted should immediately transition StreamingText -> Working");
    assert!(matches!(
        &snapshot.phase,
        LiveStatusPhase::Working {
            items,
            reasoning_preview: None,
            ..
        } if items.is_empty()
    ));
    assert!(
        layer.flush_coalesced().is_none(),
        "stale buffered stream_text must not re-emit StreamingText after preemption"
    );

    let stopping = layer
        .on_live_event(&CoreLiveEvent::RunActivity {
            execution: Some(any_agent::thread::ActiveExecution {
                id: "exec-1".into(),
                phase: any_agent::thread::ExecutionPhase::Stopping,
                turn_id: Some("turn-1".into()),
            }),
        })
        .expect("RunActivity(Stopping) should latch Stopping");
    assert!(matches!(stopping.phase, LiveStatusPhase::Stopping { .. }));
    assert!(
        layer.on_history_record(&record).is_none(),
        "StepPreempted must be ignored while Stopping is latched"
    );

    record.kind = HistoryEventKind::TurnEnded;
    let idle = layer
        .on_history_record(&record)
        .expect("TurnEnded should transition Stopping -> Idle");
    assert!(matches!(idle.phase, LiveStatusPhase::Idle));
}

#[test]
fn live_status_reasoning_deltas_across_attempts_and_items_stay_isolated() {
    let layer = LiveStatusDataLayer::new();

    let first = layer
        .on_live_event(&CoreLiveEvent::ReasoningDelta {
            attempt_id: "att-1".into(),
            item_id: "rs-1".into(),
            generation: 0,
            text: "**First thought**".into(),
            replace: false,
            is_summary: true,
        })
        .unwrap();
    assert!(matches!(
        &first.phase,
        LiveStatusPhase::Working {
            reasoning_preview: Some(p),
            items,
            ..
        } if p == "**First thought**" && items.len() == 1
    ));

    assert!(
        layer
            .on_live_event(&CoreLiveEvent::ReasoningDelta {
                attempt_id: "att-2".into(),
                item_id: "rs-1".into(),
                generation: 0,
                text: "**Second thought**".into(),
                replace: false,
                is_summary: true,
            })
            .is_none()
    );
    let flushed = layer.flush_coalesced().unwrap();
    match flushed.phase {
        LiveStatusPhase::Working {
            items,
            reasoning_preview,
            ..
        } => {
            assert_eq!(reasoning_preview.as_deref(), Some("**Second thought**"));
            assert_eq!(items.len(), 2);
            assert!(matches!(
                &items[0],
                WorkGroupMember::Reasoning { summary, .. } if summary == "**First thought**"
            ));
            assert!(matches!(
                &items[1],
                WorkGroupMember::Reasoning { summary, .. } if summary == "**Second thought**"
            ));
        }
        other => panic!("expected Working, got {other:?}"),
    }
}

#[test]
fn latest_reasoning_summary_preview_extracts_latest_bold_segment_and_truncates_right() {
    use super::latest_reasoning_summary_preview;

    assert_eq!(
        latest_reasoning_summary_preview("**A****B****C**").as_deref(),
        Some("**C**")
    );
    assert_eq!(
        latest_reasoning_summary_preview("...**A** body **B**").as_deref(),
        Some("**B**")
    );
    assert_eq!(
        latest_reasoning_summary_preview("**A****B").as_deref(),
        Some("**B")
    );
    assert_eq!(
        latest_reasoning_summary_preview("**First**\n\n**Second** detail").as_deref(),
        Some("**Second** detail")
    );

    let long = format!("**{}", "x".repeat(300));
    let preview = latest_reasoning_summary_preview(&long).unwrap();
    assert!(preview.chars().count() <= 240);
    assert!(preview.starts_with("**"));
    assert!(preview.ends_with("…**"));
    assert_eq!(preview.matches("**").count() % 2, 0);

    assert_eq!(
        latest_reasoning_summary_preview("Now I need to run:\n```lua").as_deref(),
        Some("Now I need to run:")
    );
    assert_eq!(
        latest_reasoning_summary_preview("```lua\nlocal x = 1\n```").as_deref(),
        Some("local x = 1")
    );
    assert_eq!(latest_reasoning_summary_preview("```lua"), None);
    assert_eq!(latest_reasoning_summary_preview("~~~rust"), None);
    assert_eq!(latest_reasoning_summary_preview("---"), None);
    assert_eq!(latest_reasoning_summary_preview(">"), None);
    assert_eq!(
        latest_reasoning_summary_preview("Use ```foo``` here").as_deref(),
        Some("Use ```foo``` here")
    );
}

#[test]
fn live_status_reasoning_completed_matches_fifo_and_refreshes_preview() -> Result<()> {
    let layer = LiveStatusDataLayer::new();

    let _ = layer.on_live_event(&CoreLiveEvent::ReasoningDelta {
        attempt_id: "att-1".into(),
        item_id: "r-1".into(),
        generation: 0,
        text: "**First streaming**".into(),
        replace: false,
        is_summary: true,
    });
    let _ = layer.on_live_event(&CoreLiveEvent::ReasoningDelta {
        attempt_id: "att-1".into(),
        item_id: "r-2".into(),
        generation: 0,
        text: "**Second streaming**".into(),
        replace: false,
        is_summary: true,
    });

    let mut done_1 = make_text_event(
        "ev-r1",
        HistoryEventKind::ReasoningCompleted,
        None,
        "First full reasoning",
        "turn-1",
        "db-1",
    )?;
    done_1.seq = 10;
    let snap_1 = layer.on_history_record(&done_1.to_record()).unwrap();
    match snap_1.phase {
        LiveStatusPhase::Working {
            items,
            reasoning_preview,
            ..
        } => {
            assert_eq!(items.len(), 2);
            // FIFO: first item settled first, second remains running and drives preview.
            assert!(matches!(
                &items[0],
                WorkGroupMember::Reasoning { id, outcome, .. } if id == "ev-r1" && outcome == "completed"
            ));
            assert!(matches!(
                &items[1],
                WorkGroupMember::Reasoning { outcome, summary, .. } if outcome == "running" && summary == "**Second streaming**"
            ));
            assert_eq!(reasoning_preview.as_deref(), Some("**Second streaming**"));
        }
        other => panic!("expected Working, got {other:?}"),
    }

    let mut done_2 = make_text_event(
        "ev-r2",
        HistoryEventKind::ReasoningCompleted,
        None,
        "Second completed summary",
        "turn-1",
        "db-1",
    )?;
    done_2.seq = 11;
    let snap_2 = layer.on_history_record(&done_2.to_record()).unwrap();
    match snap_2.phase {
        LiveStatusPhase::Working {
            items,
            reasoning_preview,
            ..
        } => {
            assert_eq!(items.len(), 2);
            assert!(matches!(
                &items[1],
                WorkGroupMember::Reasoning { id, outcome, .. } if id == "ev-r2" && outcome == "completed"
            ));
            assert_eq!(
                reasoning_preview.as_deref(),
                Some("Second completed summary")
            );
        }
        other => panic!("expected Working, got {other:?}"),
    }

    Ok(())
}

#[test]
fn live_status_tool_progress_preserves_arguments_across_failed_completion() -> Result<()> {
    let layer = LiveStatusDataLayer::new();
    let _ = layer.on_live_event(&CoreLiveEvent::RunActivity {
        execution: Some(any_agent::thread::ActiveExecution {
            id: "exec-1".into(),
            phase: any_agent::thread::ExecutionPhase::Preparing,
            turn_id: Some("turn-1".into()),
        }),
    });

    let mut called = make_tool_event(
        "ev-called",
        "call-sed",
        "exec",
        HistoryEventKind::ToolCalled,
        r#"{"command":"sed -n '1,10p' missing.txt"}"#,
        None,
        "turn-1",
        "db-1",
    )?;
    called.seq = 5;
    let _ = layer.on_history_record(&called.to_record()).unwrap();

    let progress = any_agent::thread::current::SavedToolProgress {
        source_run_id: Default::default(),
        version: 1,
        parts: vec![],
        execution: Some(crate::ToolExecutionMetadata {
            requested_domain: None,
            domain: "workspace".into(),
            target_label: None,
            transport: Some("ssh".into()),
            resolved_cwd: Some("/remote/repo".into()),
        }),
    }
    .restore()?;
    let quiet = layer
        .on_live_event(&CoreLiveEvent::ToolProgress {
            task_id: "task-sed".into(),
            call_id: "call-sed".into(),
            tool_id: "exec".into(),
            progress: progress.clone(),
        })
        .unwrap();
    assert!(
        matches!(quiet.phase, LiveStatusPhase::Working { ref items, .. }
        if matches!(&items[0], WorkGroupMember::ToolCall { execution: Some(target), result_preview: None, .. }
            if target.domain == "workspace" && target.resolved_cwd.as_deref() == Some("/remote/repo")))
    );
    let snap_progress = layer
        .on_live_event(&CoreLiveEvent::ToolProgress {
            task_id: "task-sed".into(),
            call_id: "call-sed".into(),
            tool_id: "exec".into(),
            progress: progress.applied(&any_agent::model::ToolProgressUpdate::replace(
                "stderr",
                "[stderr] sed: missing.txt: No such file or directory",
            )),
        })
        .unwrap();
    match snap_progress.phase {
        LiveStatusPhase::Working { items, .. } => {
            assert!(matches!(
                &items[0],
                WorkGroupMember::ToolCall {
                    tool_name,
                    arguments: Some(args),
                    result_preview: Some(res),
                    ..
                } if tool_name == "exec"
                    && args == r#"{"command":"sed -n '1,10p' missing.txt"}"#
                    && res.contains("[stderr] sed: missing.txt")
            ));
        }
        other => panic!("expected Working, got {other:?}"),
    }

    let mut failed = make_tool_event(
        "ev-failed",
        "call-sed",
        "exec",
        HistoryEventKind::ToolCompleted,
        "",
        Some("exit code 1"),
        "turn-1",
        "db-1",
    )?;
    let mut env: EventPayloadEnvelope = serde_json::from_str(&failed.payload_json)?;
    env.bodies.retain(|b| b.key != "tool.arguments");
    env.meta.state = HistoryEntityState::KnownTerminal {
        outcome: ChatTerminalOutcome::Failed,
    };
    env.data["state"] = serde_json::json!({ "kind": "failed" });
    env.head = None;
    crate::studio::runtime::chat_item::prepare_product_history(&mut failed, "database", env)?;
    failed.seq = 6;

    let snap_failed = layer.on_history_record(&failed.to_record()).unwrap();
    match snap_failed.phase {
        LiveStatusPhase::Working { items, .. } => {
            assert!(matches!(
                &items[0],
                WorkGroupMember::ToolCall {
                    status,
                    execution: Some(target),
                    arguments: Some(args),
                    result_preview: Some(res),
                    ..
                } if status == "failed"
                    && target.resolved_cwd.as_deref() == Some("/remote/repo")
                    && args == r#"{"command":"sed -n '1,10p' missing.txt"}"#
                    && res == "exit code 1"
            ));
        }
        other => panic!("expected Working, got {other:?}"),
    }
    Ok(())
}

#[test]
fn live_status_preserves_structured_agent_file_change_and_skill_members() -> Result<()> {
    let layer = LiveStatusDataLayer::new();
    let _ = layer.on_live_event(&CoreLiveEvent::RunActivity {
        execution: Some(any_agent::thread::ActiveExecution {
            id: "exec-1".into(),
            phase: any_agent::thread::ExecutionPhase::Preparing,
            turn_id: Some("turn-1".into()),
        }),
    });

    let make_work_record = |event_id: &str,
                            seq: u64,
                            kind: HistoryEventKind,
                            entity_id: &str,
                            entity_kind: HistoryEntityKind,
                            item_type: &str,
                            state: HistoryEntityState,
                            data: serde_json::Value|
     -> Result<crate::protocol::history::HistoryEventRecord> {
        let mut ev = HistoryEvent::new(event_id, kind, HistoryTimelineRole::Work, 2_000);
        ev.seq = seq;
        ev.occurred_at = Some(2_000);
        ev.entity_id = Some(entity_id.into());
        let envelope = EventPayloadEnvelope {
            head: None,
            data_ref: None,
            content_catalog: None,
            contract: "anywork.event/1".into(),
            item_type: item_type.into(),
            meta: HistoryEventMeta {
                entity_id: entity_id.into(),
                entity_kind,
                delivery: ChatDeliveryKind::Foreground,
                state,
                started_at: Some(2_000),
                finished_at: None,
                text_channel: None,
                model_recovery: None,
                single_visibility: None,
                presentation_contract: None,
                source_order: Some(1),
                content_present: Some(true),
                wait: None,
                tool: None,
            },
            data,
            bodies: Vec::new(),
            source_order: Some(1),
            turn_id: Some("turn-1".into()),
            captured_at: Some(2_000),
        };
        crate::studio::runtime::chat_item::prepare_product_history(&mut ev, "database", envelope)?;
        Ok(ev.to_record())
    };

    let spawned = make_work_record(
        "ev-ag-1",
        1,
        HistoryEventKind::AgentSpawned,
        "agent-1",
        HistoryEntityKind::Agent,
        "agent",
        HistoryEntityState::KnownActive {
            status: crate::ChatActiveStatus::Running,
        },
        serde_json::json!({
            "identity": {
                "id": "thread-child-1",
                "role": "rust-backend",
                "taskSummary": "Implement Phase A"
            },
            "outcome": { "kind": "running" }
        }),
    )?;
    let _ = layer.on_history_record(&spawned).unwrap();

    let completed = make_work_record(
        "ev-ag-2",
        2,
        HistoryEventKind::AgentCompleted,
        "agent-1",
        HistoryEntityKind::Agent,
        "agent",
        HistoryEntityState::KnownTerminal {
            outcome: ChatTerminalOutcome::Completed,
        },
        serde_json::json!({
            "identity": {
                "id": "thread-child-1",
                "role": "rust-backend",
                "taskSummary": "Implement Phase A"
            },
            "outcome": { "kind": "succeeded", "data": { "completedAt": 2500, "summary": "Done" } }
        }),
    )?;
    let _ = layer.on_history_record(&completed).unwrap();

    let file_ev = make_work_record(
        "ev-file-1",
        3,
        HistoryEventKind::ItemRecorded,
        "file-1",
        HistoryEntityKind::FileChange,
        "file",
        HistoryEntityState::KnownTerminal {
            outcome: ChatTerminalOutcome::Completed,
        },
        serde_json::json!({ "path": "src/main.rs" }),
    )?;
    let _ = layer.on_history_record(&file_ev).unwrap();

    let skill_ev = make_work_record(
        "ev-skill-1",
        4,
        HistoryEventKind::ItemRecorded,
        "skill-1",
        HistoryEntityKind::Skill,
        "skill",
        HistoryEntityState::KnownTerminal {
            outcome: ChatTerminalOutcome::Completed,
        },
        serde_json::json!({ "activation": { "name": "rust-code-quality" } }),
    )?;
    let snap = layer.on_history_record(&skill_ev).unwrap();

    match snap.phase {
        LiveStatusPhase::Working { items, .. } => {
            assert_eq!(items.len(), 3);
            assert!(matches!(
                &items[0],
                WorkGroupMember::Agent {
                    agent_id,
                    name,
                    status,
                    summary,
                    payload_json,
                    ..
                } if agent_id == "thread-child-1"
                    && name == "rust-backend"
                    && status == "completed"
                    && summary == "Implement Phase A"
                    && payload_json.contains("Implement Phase A")
            ));
            assert!(matches!(
                &items[1],
                WorkGroupMember::FileChange { summary, .. } if summary == "src/main.rs"
            ));
            assert!(matches!(
                &items[2],
                WorkGroupMember::Skill { name, .. } if name == "rust-code-quality"
            ));
        }
        other => panic!("expected Working, got {other:?}"),
    }
    Ok(())
}

#[tokio::test]
async fn work_members_page_by_first_occurrence_at_one_cut_with_batched_cross_group_calls()
-> Result<()> {
    let temp = tempfile::tempdir()?;
    let path = temp.path().join("members.sqlite");
    let store = HistoryStore::open(&path, "thread", HistoryLimits::default()).await?;
    let db = store.database_id();
    let original = make_tool_event(
        "cross-start",
        "cross",
        "shell",
        HistoryEventKind::ToolCalled,
        "original-arguments",
        None,
        "turn",
        db,
    )?;
    store.accept_batch(&[original]).await?;
    let older = (0..40)
        .map(|index| {
            let mut event = HistoryEvent::new(
                format!("hidden-{index}"),
                HistoryEventKind::LegacyObserved,
                HistoryTimelineRole::Hidden,
                1_000_001,
            );
            event.call_id = Some("cross".into());
            event
        })
        .collect::<Vec<_>>();
    store.accept_batch(&older).await?;
    let boundary = store
        .accept_batch(&[make_text_event(
            "boundary",
            HistoryEventKind::InputAccepted,
            Some(ThreadTextChannel::User),
            "begin",
            "turn",
            db,
        )?])
        .await?[0];
    let mut completed = make_tool_event(
        "cross-end",
        "cross",
        "shell",
        HistoryEventKind::ToolCompleted,
        "",
        Some("complete"),
        "turn",
        db,
    )?;
    let mut envelope: EventPayloadEnvelope = serde_json::from_str(&completed.payload_json)?;
    envelope.bodies.retain(|item| item.key != "tool.arguments");
    crate::studio::runtime::chat_item::prepare_product_history(&mut completed, db, envelope)?;
    let mut batch = vec![completed];
    for i in 0..79 {
        let call = format!("tool-{i}");
        for (stage, output) in [
            (HistoryEventKind::ToolCalled, None),
            (HistoryEventKind::ToolCompleted, Some("done")),
        ] {
            batch.push(make_tool_event(
                &format!("{call}-{}", stage.as_str()),
                &call,
                &call,
                stage,
                "{}",
                output,
                "turn",
                db,
            )?);
        }
    }
    let body = "large reasoning body ".repeat(8_000);
    let reasoning = make_text_event(
        "reasoning",
        HistoryEventKind::ReasoningCompleted,
        None,
        &body,
        "turn",
        db,
    )?;
    batch.push(reasoning);
    store.accept_batch(&batch).await?;
    let reader = store.reader();
    let started = std::time::Instant::now();
    let load = |cursor| {
        super::TimelineDataLayer::load_work_group_members(&reader, Some(boundary), None, cursor, 9)
    };
    let first = load(None).await?;
    assert_eq!(first.members.len(), 9);
    assert!(
        matches!(&member_detail(&reader, &first.members[0]).await?, WorkGroupMember::ToolCall {
        call_id, arguments: Some(arguments), presentation_contract: Some(contract), ..
    } if call_id == "cross" && arguments == "original-arguments" && contract == "shell@1")
    );
    let second = load(first.next.clone()).await?;
    assert_eq!(second, load(first.next.clone()).await?);
    assert!(
        super::TimelineDataLayer::load_work_group_members(
            &reader,
            None,
            None,
            first.next.clone(),
            9,
        )
        .await
        .is_err()
    );

    store
        .accept_batch(&[make_tool_event(
            "after-cut",
            "late",
            "shell",
            HistoryEventKind::ToolCalled,
            "{}",
            None,
            "turn",
            db,
        )?])
        .await?;
    let mut members = first.members;
    let mut cursor = first.next;
    let mut pages = 1;
    while cursor.is_some() {
        let page = load(cursor).await?;
        members.extend(page.members);
        cursor = page.next;
        pages += 1;
    }
    assert_eq!(pages, 9);
    let ids = members.iter().map(WorkMemberHead::id).collect::<Vec<_>>();
    let mut expected = vec!["call:cross".to_owned()];
    expected.extend((0..79).map(|index| format!("call:tool-{index}")));
    expected.push("reasoning".into());
    assert_eq!(ids, expected);
    let WorkGroupMember::Reasoning {
        body_ref: Some(body_ref),
        ..
    } = member_detail(&reader, members.last().context("reasoning head")?).await?
    else {
        anyhow::bail!("large reasoning must remain a body reference");
    };
    let window =
        super::TimelineDataLayer::read_body_window(&reader, &body_ref, 0, u32::MAX).await?;
    assert_eq!(window.total_bytes, body.len() as u64);
    assert_eq!(window.text.as_deref(), Some(&body[..64 * 1024]));
    let elapsed = started.elapsed();
    drop(reader);
    store.close().await?;
    let reopened = HistoryStore::open(&path, "thread", HistoryLimits::default()).await?;
    let current = super::TimelineDataLayer::load_work_group_members(
        &reopened.reader(),
        Some(boundary),
        None,
        None,
        9,
    )
    .await?;
    assert_eq!(
        current
            .members
            .iter()
            .map(WorkMemberHead::id)
            .collect::<Vec<_>>(),
        members[..9]
            .iter()
            .map(WorkMemberHead::id)
            .collect::<Vec<_>>(),
    );
    assert!(
        reopened
            .reader()
            .work_member_detail(members[0].reference.clone(), None)
            .await
            .is_err()
    );
    eprintln!(
        "work_group_members records={} members={} pages={} elapsed_ms={}",
        batch.len(),
        members.len(),
        pages,
        elapsed.as_millis()
    );
    reopened.close().await?;
    Ok(())
}

#[tokio::test]
async fn work_page_keeps_typed_details_across_large_events_and_page_byte_limits() -> Result<()> {
    use crate::history::HistoryDemand;
    let _tracing = tracing::subscriber::set_default(
        tracing_subscriber::fmt()
            .with_env_filter(tracing_subscriber::EnvFilter::from_default_env())
            .with_test_writer()
            .without_time()
            .with_ansi(false)
            .finish(),
    );
    let temp = tempfile::tempdir()?;
    let store = HistoryStore::open(
        &temp.path().join("history.sqlite"),
        "large-work",
        HistoryLimits::default(),
    )
    .await?;
    let database = store.database_id();
    let large = "中".repeat(370_000);
    let medium = "x".repeat(300_000);
    let arguments = format!("{{\"input\":\"{}\"}}", "a".repeat(130_000));
    let result = "external result ".repeat(10_000);
    let with_extension = |mut event: HistoryEvent, extension: &str| -> Result<HistoryEvent> {
        let mut envelope: EventPayloadEnvelope = serde_json::from_str(&event.payload_json)?;
        envelope.data["legacyExtension"] = extension.into();
        crate::studio::runtime::chat_item::prepare_product_history(&mut event, database, envelope)?;
        Ok(event)
    };
    let call = |id: &str| {
        make_tool_event(
            &format!("{id}-called"),
            id,
            "shell",
            HistoryEventKind::ToolCalled,
            &arguments,
            None,
            "turn",
            database,
        )
    };
    let cross = with_extension(call("cross")?, &large)?;
    let wait = serde_json::json!({
        "intent": {"kind": "events", "data": {"targets": (0..2_000).map(|index|
            format!("observed-tool-{index}-{}", "x".repeat(32))).collect::<Vec<_>>()}},
        "state": "waiting"
    });
    let boundary = store
        .accept_batch(&[
            cross,
            make_text_event(
                "boundary",
                HistoryEventKind::InputAccepted,
                Some(ThreadTextChannel::User),
                "new group",
                "turn",
                database,
            )?,
        ])
        .await?[1];
    let mut events = Vec::new();
    for id in ["large-call", "large-middle", "aggregate", "cross"] {
        if id != "cross" {
            let called = call(id)?;
            events.push(if id == "large-call" {
                with_extension(called, &large)?
            } else {
                called
            });
        }
        let revisions = if id == "aggregate" { 90 } else { 1 };
        let inline_stage = "i".repeat(3000);
        let referenced_stage = "r".repeat(8000);
        for revision in 0..revisions {
            if id == "large-middle" || id == "aggregate" {
                let progress = make_tool_event(
                    &format!("{id}-progress-{revision}"),
                    id,
                    "shell",
                    HistoryEventKind::ToolBackgrounded,
                    &arguments,
                    None,
                    "turn",
                    database,
                )?;
                events.push(with_extension(
                    progress,
                    if id == "large-middle" {
                        &large
                    } else if revision % 3 == 0 {
                        &referenced_stage
                    } else {
                        &inline_stage
                    },
                )?);
            }
        }
        let mut terminal = make_tool_event(
            &format!("{id}-completed"),
            id,
            "shell",
            HistoryEventKind::ToolCompleted,
            "",
            Some(&result),
            "turn",
            database,
        )?;
        let mut payload: EventPayloadEnvelope = serde_json::from_str(&terminal.payload_json)?;
        payload.bodies.retain(|entry| entry.key != "tool.arguments");
        payload.meta.presentation_contract = None;
        if id == "large-call" {
            payload.data["wait"] = wait.clone();
            payload.data["legacyExtension"] = large.clone().into();
        }
        crate::studio::runtime::chat_item::prepare_product_history(
            &mut terminal,
            database,
            payload,
        )?;
        events.push(terminal);
    }
    for index in 0..8 {
        let id = format!("medium-{index}");
        let event = make_tool_event(
            &id,
            &id,
            "shell",
            HistoryEventKind::ToolCompleted,
            "{}",
            Some("ok"),
            "turn",
            database,
        )?;
        events.push(with_extension(event, &medium)?);
    }
    store.accept_batch(&events).await?;
    let reader = store.reader();
    let demand = HistoryDemand {
        max_rows: 5,
        max_bytes: 1024 * 1024,
    };
    let first = reader
        .work_member_page(Some(boundary), None, None, demand)
        .await?;
    assert!(
        first.next.is_some(),
        "remaining heads must have a continuation"
    );
    for (member, id) in
        first
            .members
            .iter()
            .zip(["large-call", "large-middle", "aggregate", "cross"])
    {
        let detail = reader
            .work_member_detail(member.reference.clone(), None)
            .await?;
        let WorkGroupMember::ToolCall {
            call_id,
            status,
            presentation_contract,
            started_at_ms,
            finished_at_ms,
            bodies,
            payload_json,
            ..
        } = detail.member.as_deref().context("initial member card")?
        else {
            anyhow::bail!("expected a typed tool after folding {id}");
        };
        assert_eq!(call_id, id);
        assert_eq!(status, "succeeded");
        assert_eq!(presentation_contract.as_deref(), Some("shell@1"));
        assert_eq!(
            (*started_at_ms, *finished_at_ms),
            (Some(1_000_100), Some(1_000_200))
        );
        if id == "large-call" {
            let super::EventContent::Ref { reference: data } =
                &detail.latest.as_ref().context("terminal stage")?.data
            else {
                anyhow::bail!("terminal Data is deferred");
            };
            assert_eq!(data.owner_event_id, "large-call-completed");
            let window =
                super::TimelineDataLayer::read_body_window(&reader, data, 0, 65_536).await?;
            assert_eq!(window.text.as_ref().map(String::len), Some(65_536));
            let retained = crate::history::stream_body_reference(
                &reader,
                &crate::history::HistoryEventBodyRef {
                    database_id: data.database_id.clone(),
                    owner_event_id: data.owner_event_id.clone(),
                    body_key: data.body_key.clone(),
                    body_id: data.body_id.clone(),
                    byte_start: 0,
                    byte_length: data.byte_length,
                },
            )
            .await?;
            let retained: serde_json::Value = serde_json::from_slice(&retained)?;
            assert_eq!(retained["wait"], wait);
            assert_eq!(retained["legacyExtension"].as_str(), Some(large.as_str()));
        }
        if id == "aggregate" {
            let mut next = detail.next.clone();
            let mut event_ids = Vec::new();
            let mut counts = (0, 0);
            while let Some(cursor) = next {
                let page = reader
                    .work_member_detail(member.reference.clone(), Some(cursor))
                    .await?;
                assert!(page.member.is_none() && page.start.is_none() && page.latest.is_none());
                assert!(!page.stages.is_empty());
                for stage in page.stages {
                    match stage.data {
                        super::EventContent::Inline { .. } => counts.0 += 1,
                        super::EventContent::Ref { reference } => {
                            assert_eq!(reference.owner_event_id, stage.event_id);
                            counts.1 += 1;
                        }
                        _ => anyhow::bail!("valid stage disappeared"),
                    }
                    event_ids.push(stage.event_id);
                }
                next = page.next;
            }
            assert_eq!(counts, (62, 30));
            assert_eq!(event_ids.first().unwrap(), "aggregate-called");
            assert_eq!(event_ids.last().unwrap(), "aggregate-completed");
            assert_eq!(
                event_ids
                    .iter()
                    .collect::<std::collections::HashSet<_>>()
                    .len(),
                92
            );
        }
        assert!(!payload_json.contains("legacyExtension"));
        for (key, expected) in [("tool.arguments", &arguments), ("tool.result", &result)] {
            let reference = bodies
                .iter()
                .find(|body| body.body_key == key)
                .unwrap_or_else(|| panic!("missing {id} {key} body reference"));
            let window =
                super::TimelineDataLayer::read_body_window(&reader, reference, 65536, 65536)
                    .await?;
            assert_eq!(window.total_bytes, expected.len() as u64);
            assert_eq!(
                window.text.as_deref(),
                Some(&expected[65536..expected.len().min(131072)])
            );
        }
    }
    assert_eq!(first.members.len(), 5);
    assert!(serde_json::to_vec(&first)?.len() < 8 * 1024);
    let mut ids = first
        .members
        .iter()
        .map(|item| item.id().to_owned())
        .collect::<Vec<_>>();
    let mut cursor = first.next;
    while cursor.is_some() {
        let page = reader
            .work_member_page(Some(boundary), None, cursor, demand)
            .await?;
        assert!(serde_json::to_vec(&page)?.len() <= demand.max_bytes as usize);
        ids.extend(page.members.iter().map(|item| item.id().to_owned()));
        cursor = page.next;
    }
    let expected = ["large-call", "large-middle", "aggregate", "cross"]
        .into_iter()
        .map(|id| format!("call:{id}"))
        .chain((0..8).map(|index| format!("call:medium-{index}")))
        .collect::<Vec<_>>();
    assert_eq!(ids, expected);
    reader.close().await;
    store.close().await?;
    Ok(())
}

#[tokio::test]
async fn oversized_file_change_preserves_known_detail_and_original_body() -> Result<()> {
    let directory = tempfile::tempdir()?;
    let store = HistoryStore::open(
        &directory.path().join("history.sqlite"),
        "large-file-change",
        HistoryLimits::default(),
    )
    .await?;
    let path = "src/main.rs";
    let body = "file change body\n".repeat(6_000);
    let mut event = make_text_event(
        "file-event",
        HistoryEventKind::ReasoningCompleted,
        None,
        &body,
        "turn",
        store.database_id(),
    )?;
    event.kind = HistoryEventKind::ItemRecorded;
    let mut envelope = crate::history::decode_event_envelope(&event.to_record())?;
    envelope.item_type = "file".into();
    envelope.meta.entity_kind = HistoryEntityKind::FileChange;
    envelope.meta.tool = None;
    envelope.head = None;
    let change = crate::ThreadFileItem::new(path.into(), Some("text/x-rust".into()), 1_000_500);
    let mut details = serde_json::to_value(change)?;
    details["action"] = "modified".into();
    details["changeKind"] = "edit".into();
    details["operation"] = "update".into();
    details["kind"] = "fileChange".into();
    envelope.data = details.clone();
    envelope.data["legacyExtension"] = "x".repeat(1_100_000).into();
    crate::studio::runtime::chat_item::prepare_product_history(
        &mut event,
        store.database_id(),
        envelope,
    )?;
    store.accept_batch(&[event]).await?;

    let reader = store.reader();
    let page =
        super::TimelineDataLayer::load_work_group_members(&reader, None, None, None, 32).await?;
    let [head] = page.members.as_slice() else {
        anyhow::bail!("file change head missing");
    };
    assert!(matches!(&head.kind, MemberHeadKind::FileChange { preview } if preview == path));
    let detail = reader
        .work_member_detail(head.reference.clone(), None)
        .await?;
    let WorkGroupMember::FileChange {
        summary,
        bodies,
        payload_json,
        ..
    } = detail.member.as_deref().context("initial member card")?
    else {
        anyhow::bail!("file change must remain a typed work member");
    };
    assert_eq!(summary, path);
    assert!(
        serde_json::from_str::<EventPayloadEnvelope>(payload_json)?
            .data
            .is_null()
    );
    let super::EventContent::Ref { reference: source } =
        &detail.latest.as_ref().context("latest stage")?.data
    else {
        anyhow::bail!("large original Data needs its own reference");
    };
    let original = crate::history::stream_body_reference(
        &reader,
        &crate::history::HistoryEventBodyRef {
            database_id: source.database_id.clone(),
            owner_event_id: source.owner_event_id.clone(),
            body_id: source.body_id.clone(),
            body_key: source.body_key.clone(),
            byte_start: 0,
            byte_length: source.byte_length,
        },
    )
    .await?;
    details["legacyExtension"] = "x".repeat(1_100_000).into();
    assert_eq!(
        serde_json::from_slice::<serde_json::Value>(&original)?,
        details
    );
    let [reference] = bodies.as_slice() else {
        anyhow::bail!("file change lost its original body reference");
    };
    assert_eq!(reference.owner_event_id, "file-event");
    assert_eq!(reference.body_key, "body");
    let window = super::TimelineDataLayer::read_body_window(&reader, reference, 0, 65_536).await?;
    assert_eq!(window.text.as_deref(), Some(&body[..65_536]));
    assert_eq!(window.total_bytes, body.len() as u64);

    reader.close().await;
    store.close().await?;
    Ok(())
}

#[tokio::test]
async fn oversized_member_details_keep_all_bodies_and_do_not_block_later_heads() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let store = HistoryStore::open(
        &temp.path().join("history.sqlite"),
        "limits",
        HistoryLimits::default(),
    )
    .await?;
    let db = store.database_id();
    let mut earlier = HistoryEvent::new(
        "earlier-owner",
        HistoryEventKind::LegacyObserved,
        HistoryTimelineRole::Hidden,
        0,
    );
    let bytes = b"original alias bytes";
    let reference = pack_bodies(
        &mut earlier,
        vec![PendingBody::new(
            "physical-name",
            HistoryBodyRole::Attachment,
            Some("text/plain".into()),
            bytes.to_vec(),
        )],
        db,
    )?[0]
        .reference
        .clone()
        .unwrap();
    let mut events = vec![earlier];
    for (id, manifests, count, key_length) in [
        ("one-large-manifest", 1, 550, 1800),
        ("merged-manifests", 4, 300, 660),
    ] {
        let called = make_tool_event(
            &format!("{id}-called"),
            id,
            "shell",
            HistoryEventKind::ToolCalled,
            "{}",
            None,
            "turn",
            db,
        )?;
        events.push(called);
        for rev in 0..manifests {
            let kind = if rev + 1 == manifests {
                HistoryEventKind::ToolCompleted
            } else {
                HistoryEventKind::ToolBackgrounded
            };
            let mut event = make_tool_event(
                &format!("{id}-{rev}"),
                id,
                "shell",
                kind,
                "{}",
                Some(&"visible output ".repeat(7_000)),
                "turn",
                db,
            )?;
            let mut env: EventPayloadEnvelope = serde_json::from_str(&event.payload_json)?;
            let pending = (0..count)
                .map(|index| {
                    PendingBody::new(
                        format!("extra-{rev}-{index}-{}", "x".repeat(key_length)),
                        HistoryBodyRole::Attachment,
                        None,
                        vec![0xff, 0x00],
                    )
                })
                .collect();
            env.bodies.extend(pack_bodies(&mut event, pending, db)?);
            if id == "one-large-manifest" {
                for name in ["logical-receipt", "same-original-different-name"] {
                    env.bodies.push(crate::history::HistoryBodyManifestEntry {
                        key: name.into(),
                        role: "attachment".into(),
                        byte_length: bytes.len() as u64,
                        media_type: Some("text/plain".into()),
                        inline_text: None,
                        reference: Some(reference.clone()),
                    });
                }
            }

            crate::studio::runtime::chat_item::prepare_product_history(&mut event, db, env)?;
            let prepared = crate::history::decode_event_envelope(&event.to_record())?;
            assert_eq!(
                prepared.content_catalog,
                Some(if id == "one-large-manifest" {
                    crate::history::ContentCatalog::Links
                } else {
                    crate::history::ContentCatalog::Bodies
                })
            );

            events.push(event);
        }
    }
    events.push(make_tool_event(
        "after",
        "after",
        "shell",
        HistoryEventKind::ToolCompleted,
        "{}",
        Some("normal"),
        "turn",
        db,
    )?);
    store.accept_batch(&events).await?;
    let reader = store.reader();
    let mut next = None;
    for id in ["one-large-manifest", "merged-manifests", "after"] {
        let page =
            super::TimelineDataLayer::load_work_group_members(&reader, None, None, next, 1).await?;
        let detail = reader
            .work_member_detail(page.members[0].reference.clone(), None)
            .await?;
        let WorkGroupMember::ToolCall {
            call_id,
            status,
            bodies,
            presentation_contract,
            ..
        } = detail.member.as_deref().context("initial member card")?
        else {
            anyhow::bail!("valid oversized member was not typed");
        };
        assert_eq!(call_id, id);
        assert_eq!(status, "succeeded");
        assert_eq!(presentation_contract.as_deref(), Some("shell@1"));
        if id != "after" {
            let result = bodies
                .iter()
                .find(|body| body.body_key == "tool.result")
                .context("primary result remains readable")?;
            let window =
                super::TimelineDataLayer::read_body_window(&reader, result, 0, 64 * 1024).await?;
            assert_eq!(window.text.as_ref().map(String::len), Some(65536));
            let last_key = if id == "one-large-manifest" {
                "extra-0-549-"
            } else {
                "extra-3-299-"
            };
            assert!(
                !bodies
                    .iter()
                    .any(|body| body.body_key.starts_with(last_key))
            );
            let catalog = detail
                .latest
                .as_ref()
                .and_then(|stage| stage.catalog.as_ref())
                .context("contents catalog")?;
            if id == "one-large-manifest" {
                let selected = reader
                    .read_event(
                        "one-large-manifest-0".into(),
                        crate::history::HistoryDemand::default(),
                    )
                    .await?;
                let actual = crate::history::read_event_body_bytes(
                    &reader,
                    &selected,
                    "same-original-different-name",
                    Some(128),
                )
                .await?;
                assert_eq!(actual.as_deref(), Some(bytes.as_slice()));
                let mut cursor = None;
                let mut aliases = Vec::new();
                loop {
                    let page = reader
                        .timeline_event_contents(catalog.clone(), cursor.clone(), Vec::new())
                        .await?;
                    for body in page.contents {
                        if let Some(alias) = body.logical_key.as_deref() {
                            assert_eq!(body.body_key, "physical-name");
                            assert_eq!(body.owner_event_id, "earlier-owner");
                            let window =
                                super::TimelineDataLayer::read_body_window(&reader, &body, 0, 64)
                                    .await?;
                            assert_eq!(
                                window.text.as_deref().map(str::as_bytes),
                                Some(bytes.as_slice())
                            );
                            aliases.push(alias.to_owned());
                        }
                    }
                    cursor = page.next;
                    if cursor.is_none() {
                        break;
                    }
                }
                assert_eq!(aliases, ["logical-receipt", "same-original-different-name"]);
            }
            let mut cursor = None;
            let attachment = loop {
                let page = reader
                    .timeline_event_contents(catalog.clone(), cursor, Vec::new())
                    .await?;
                if let Some(attachment) = page
                    .contents
                    .into_iter()
                    .find(|body| body.body_key.starts_with(last_key))
                {
                    break attachment;
                }
                cursor = Some(
                    page.next
                        .context("later attachment is reachable from the catalog")?,
                );
            };
            let window =
                super::TimelineDataLayer::read_body_window(&reader, &attachment, 0, 2).await?;
            assert_eq!(window.bytes_base64.as_deref(), Some("/wA="));
        }
        next = page.next;
    }
    assert!(next.is_none());

    let source = events
        .iter()
        .find(|event| event.event_id == "one-large-manifest-0")
        .context("large event with aliased contents")?;
    let link = source
        .bodies
        .iter()
        .find_map(|body| {
            let descriptor = serde_json::from_slice::<serde_json::Value>(&body.bytes).ok()?;
            (descriptor["key"] == "logical-receipt").then_some((body, descriptor))
        })
        .context("real logical link to the earlier owner")?;
    for (case, change, valid) in [
        ("valid-link", serde_json::Value::Null, true),
        (
            "missing-descriptor",
            serde_json::json!({"reference": null}),
            false,
        ),
        (
            "conflicting-inline",
            serde_json::json!({"inlineText": ""}),
            false,
        ),
        (
            "inconsistent-length",
            serde_json::json!({"byteLength": 1}),
            false,
        ),
        (
            "oversized-descriptor",
            serde_json::json!({"mediaType": "x".repeat(18 * 1024)}),
            false,
        ),
    ] {
        let mut event = source.clone();
        event.event_id = case.into();
        let mut envelope = crate::history::decode_event_envelope(&source.to_record())?;
        envelope.data = serde_json::Value::Null;
        envelope.data_ref = None;
        envelope.bodies.clear();
        event.payload_json = serde_json::to_string(&envelope)?;
        let (link, mut descriptor) = (link.0, link.1.clone());
        if let Some(fields) = change.as_object() {
            for (key, value) in fields {
                descriptor[key] = value.clone();
            }
        }
        let mut stored = crate::history::HistoryBody::new(
            link.body_key.clone(),
            link.role.clone(),
            serde_json::to_vec(&descriptor)?,
        );
        stored.media_type.clone_from(&link.media_type);
        event.bodies = vec![stored];
        let result = store.accept_batch(&[event]).await;
        if valid {
            result?;
        } else {
            assert!(
                matches!(result, Err(crate::history::HistoryError::InvalidEvent(ref error)) if
                    error.contains("logical content") || error.contains("exceeds budget")),
                "{case}: {result:?}",
            );
        }
    }
    reader.close().await;
    store.close().await?;
    Ok(())
}

#[tokio::test]
async fn compact_large_forwarded_work_keeps_private_receipts_hidden() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let store = HistoryStore::open(
        &temp.path().join("history.sqlite"),
        "private-large",
        HistoryLimits::default(),
    )
    .await?;
    let [question, healthy, mut parent, _] = forwarded_question_events(store.database_id())?;
    parent.tool_name = None;
    let mut envelope: EventPayloadEnvelope = serde_json::from_str(&parent.payload_json)?;
    envelope.data["legacyExtension"] = "x".repeat(1_100_000).into();
    crate::studio::runtime::chat_item::prepare_product_history(
        &mut parent,
        store.database_id(),
        envelope,
    )?;
    let boundary = store.accept_batch(&[question, healthy, parent]).await?[0];
    let reader = store.reader();
    let page =
        super::TimelineDataLayer::load_work_group_members(&reader, Some(boundary), None, None, 32)
            .await?;
    assert!(
        matches!(&member_detail(&reader, &page.members[1]).await?, WorkGroupMember::ToolCall {
        call_id, status, result_preview: None, bodies, payload_json, ..
    } if call_id == "parent" && status == "succeeded" && bodies.iter().any(|body| body.body_key == "tool.result")
        && bodies.iter().any(|body| body.body_key == "tool.output-artifacts")
        && !payload_json.contains("native.tool-task.v2")
        && payload_json.contains("forwardedCallIds"))
    );
    reader.close().await;
    store.close().await?;
    Ok(())
}

#[tokio::test]
async fn work_history_keeps_the_indexed_identity_and_valid_state_after_an_invalid_revision()
-> Result<()> {
    let temp = tempfile::tempdir()?;
    let path = temp.path().join("history.sqlite");
    let store = HistoryStore::open(&path, "work-identities", HistoryLimits::default()).await?;
    let mut valid = make_tool_event(
        "original",
        "indexed",
        "shell",
        HistoryEventKind::ToolCompleted,
        "{}",
        Some("failed"),
        "turn",
        store.database_id(),
    )?;
    let mut envelope: EventPayloadEnvelope = serde_json::from_str(&valid.payload_json)?;
    envelope.head = None;
    envelope.data["state"]["kind"] = "failed".into();
    crate::studio::runtime::chat_item::prepare_product_history(
        &mut valid,
        store.database_id(),
        envelope.clone(),
    )?;
    let seq = store.accept_batch(&[valid.clone()]).await?[0];
    let mut updates = Vec::new();
    for missing in ["data", "contract", "type"] {
        let mut invalid = valid.clone();
        invalid.event_id = format!("missing-{missing}");
        invalid.bodies.clear();
        let mut payload = serde_json::to_value(&envelope)?;
        payload.as_object_mut().unwrap().remove(missing);
        invalid.payload_json = payload.to_string();
        updates.push(invalid);
    }
    let mut bad_manifest = valid;
    bad_manifest.event_id = "bad-manifest".into();
    bad_manifest.bodies.clear();
    let mut payload = serde_json::to_value(&envelope)?;
    payload["bodies"] = "invalid".into();
    payload["data"]["state"]["kind"] = "succeeded".into();
    bad_manifest.payload_json = payload.to_string();
    updates.push(bad_manifest.clone());

    let mut orphan = bad_manifest;
    orphan.event_id = "invalid-original".into();
    orphan.call_id = None;
    orphan.entity_id = None;
    orphan.payload_json = "{}".into();
    updates.push(orphan);
    for update in &updates {
        assert!(
            matches!(
                store.accept_batch(std::slice::from_ref(update)).await,
                Err(crate::history::HistoryError::InvalidEvent(_))
            ),
            "{}",
            update.event_id
        );
    }
    for (name, address, value) in [
        (
            "root",
            "/data",
            serde_json::Value::String("x".repeat(crate::history::HEAD_MAX_BYTES)),
        ),
        (
            "preview",
            "/head/preview",
            serde_json::Value::String("x".repeat(5000)),
        ),
        (
            "ref",
            "/dataRef",
            serde_json::json!({
                "databaseId":store.database_id(), "ownerEventId":"not-this-event",
                "bodyKey":crate::history::EVENT_DATA, "bodyId":"missing", "byteStart":0, "byteLength":24
            }),
        ),
    ] {
        let mut invalid = updates[0].clone();
        invalid.event_id = format!("invalid-{name}");
        let mut payload = serde_json::to_value(&envelope)?;
        payload.as_object_mut().unwrap().insert(
            "head".into(),
            serde_json::json!({"status":"failed","preview":{}}),
        );
        if let Some(field) = payload.pointer_mut(address) {
            *field = value;
        } else {
            payload[address.trim_start_matches('/')] = value;
        }
        invalid.payload_json = payload.to_string();
        assert!(
            matches!(
                store.accept_batch(&[invalid]).await,
                Err(crate::history::HistoryError::InvalidEvent(_))
            ),
            "{name}"
        );
    }
    assert_eq!(store.reader().head().await?, seq);
    let through = crate::history::insert_damaged_stage_fixture(&path, &updates).await?;
    let reader = store.reader();
    let cut = reader.capture().await?;
    let cold = reader
        .work_summary(cut, None, None)
        .await?
        .seal(None, Some(through + 1), false);
    let mut committed = super::decoder::WorkGroupSummary::default();
    for (row, member_id) in reader.committed_events_after(0, through, 32).await? {
        committed.push_history(&row, member_id);
    }
    assert_eq!(cold, committed.seal(None, Some(through + 1), false));
    assert!(matches!(
        cold,
        Some(TimelineItem::WorkGroup {
            member_count: 2,
            status: super::WorkGroupStatus::Failed,
            ..
        })
    ));
    let page =
        super::TimelineDataLayer::load_work_group_members(&reader, None, None, None, 32).await?;
    assert!(matches!(page.members.as_slice(), [
        WorkMemberHead { id, kind: MemberHeadKind::ToolCall { status, .. }, .. },
        WorkMemberHead { id: orphan_id, kind: MemberHeadKind::Fallback { .. }, .. },
    ] if id == "call:indexed" && status == "failed" && orphan_id == "invalid-original"));
    let card = reader
        .work_member_detail(page.members[0].reference.clone(), None)
        .await?;
    assert!(matches!(card.member.as_deref(),
        Some(WorkGroupMember::ToolCall { status, .. }) if status == "failed"
    ));
    let stages = reader
        .work_member_detail(page.members[0].reference.clone(), card.next)
        .await?;
    assert!(
        stages.member.is_none()
            && stages
                .stages
                .iter()
                .any(|stage| matches!(stage.data, super::EventContent::Invalid { .. }))
    );
    reader.close().await;
    store.close().await?;
    Ok(())
}

#[tokio::test]
#[ignore = "explicit SQLite pagination, mixed result sizes and latency measurement"]
async fn work_member_pages_scale_without_a_group_cache() -> Result<()> {
    const PAGE_SIZE: u32 = 32;
    let total = std::env::var("ANYWORK_WORK_SCALE_MEMBERS")
        .ok()
        .map(|value| value.parse::<usize>())
        .transpose()?
        .unwrap_or(50_001);
    anyhow::ensure!(total >= PAGE_SIZE as usize);
    let result_size = std::env::var("ANYWORK_WORK_SCALE_RESULT_BYTES")
        .ok()
        .map(|value| value.parse::<usize>())
        .transpose()?
        .unwrap_or(16 * 1024 * 1024);
    let trace = tracing_subscriber::fmt()
        .with_env_filter(tracing_subscriber::EnvFilter::from_default_env())
        .with_test_writer()
        .without_time()
        .finish();
    let _subscriber = tracing::subscriber::set_default(trace);
    let directory = tempfile::tempdir()?;
    let store = HistoryStore::open(
        &directory.path().join("history.sqlite"),
        "work-scale",
        HistoryLimits::default(),
    )
    .await?;
    let db = store.database_id();
    store
        .accept_batch(&[make_tool_event(
            "large-start",
            "large",
            "shell",
            HistoryEventKind::ToolCalled,
            "{\"command\":\"cat result.txt\"}",
            None,
            "turn",
            db,
        )?])
        .await?;
    let lower = store
        .accept_batch(&[make_text_event(
            "open",
            HistoryEventKind::InputAccepted,
            Some(ThreadTextChannel::User),
            "start",
            "turn",
            db,
        )?])
        .await?[0];
    let result = "x".repeat(result_size);
    store
        .accept_batch(&[make_tool_event(
            "large-completion",
            "large",
            "shell",
            HistoryEventKind::ToolCompleted,
            "{}",
            Some(&result),
            "turn",
            db,
        )?])
        .await?;
    drop(result);
    for start in (1..total).step_by(1024) {
        let events = (start..(start + 1024).min(total))
            .map(|index| {
                make_text_event(
                    &format!("work-{index}"),
                    HistoryEventKind::ReasoningCompleted,
                    None,
                    "bounded",
                    "turn",
                    db,
                )
            })
            .collect::<Result<Vec<_>>>()?;
        store.accept_batch(&events).await?;
    }
    let boundary = store
        .accept_batch(&[make_text_event(
            "boundary",
            HistoryEventKind::InputAccepted,
            Some(ThreadTextChannel::User),
            "next",
            "turn",
            db,
        )?])
        .await?[0];
    let reader = store.reader();
    let load = |cursor| {
        super::TimelineDataLayer::load_work_group_members(
            &reader,
            Some(lower),
            Some(boundary),
            cursor,
            PAGE_SIZE,
        )
    };

    let began = std::time::Instant::now();
    let mut cursor = None;
    let mut seen = 0;
    let mut pages = 0;
    let mut middle = None;
    let tail = loop {
        if middle.is_none() && seen >= total / 2 {
            middle = cursor.clone();
        }
        let page = load(cursor.clone()).await?;
        pages += 1;
        assert!(page.members.len() <= PAGE_SIZE as usize);
        for member in page.members {
            let id = if seen == 0 {
                "call:large".into()
            } else {
                format!("work-{seen}")
            };
            assert_eq!(member.id(), id);
            seen += 1;
        }
        let Some(next) = page.next else {
            break cursor;
        };
        cursor = Some(next);
    };
    assert_eq!(seen, total);
    let total_ms = began.elapsed().as_secs_f64() * 1_000.0;
    for (label, cursor) in [("first", None), ("middle", middle), ("tail", tail)] {
        let mut durations = Vec::new();
        let result = load(cursor.clone()).await?;
        let bytes = serde_json::to_vec(&result)?.len();
        for _ in 0..21 {
            let started = std::time::Instant::now();
            let page = load(cursor.clone()).await?;
            durations.push(started.elapsed().as_secs_f64() * 1_000.0);
            assert_eq!(page, result);
        }
        durations.sort_by(f64::total_cmp);
        eprintln!(
            "history_work_scale members={seen} pages={pages} body_bytes={result_size} \
            page={label} p50_ms={:.3} p95_ms={:.3} encoded_bytes={bytes} total_ms={total_ms:.3}",
            durations[10], durations[19]
        );
    }
    reader.close().await;
    store.close().await?;
    Ok(())
}

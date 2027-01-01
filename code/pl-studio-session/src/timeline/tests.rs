use super::work_projection::{work_member_detail, work_member_page};
use any_agent::thread::CoreLiveEvent;
use anyhow::{Context, Result};
use tokio::time::Duration;

use crate::history::{
    EVENT_SCHEMA, EventPayloadEnvelope, HistoryEntityKind, HistoryEntityState, HistoryEvent,
    HistoryEventKind, HistoryEventMeta, HistoryLimits, HistoryStore, HistoryTimelineRole,
};
use crate::{ChatDeliveryKind, ChatTerminalOutcome, ThreadTextChannel};
use pl_studio_storage::resource_store::{FileResourceStore, ResourceReference, ResourceWindow};
use serde_json::{Value, json};

use super::conversation_feed::SessionMetaLayer;
use super::live_status_layer::{LiveStatusDataLayer, STREAMING_TEXT_COALESCE_INTERVAL};
use super::models::{
    ConversationEvent, LiveStatusPhase, MemberHeadKind, TimelineItem, TimelinePatch,
    WorkGroupMember, WorkMemberHead,
};
use super::presentation_source::ThreadPresentationSource;
use super::test_events::{make_text_event, make_tool_event, prepare_event};

#[test]
fn exec_purpose_survives_live_and_history_projection_without_replacing_command() -> Result<()> {
    let directory = tempfile::tempdir()?;
    let resources = FileResourceStore::new(directory.path().join("resources"));
    let command = "  printf '%s\\n' '真实命令'  ";
    for purpose in [Some("检查命令输出"), None] {
        let arguments = match purpose {
            Some(purpose) => json!({"command": command, "purpose": purpose, "cwd": "sub"}),
            None => json!({"command": command, "cwd": "sub"}),
        };
        let mut event = make_tool_event(
            "exec-start",
            "exec-call",
            "exec",
            HistoryEventKind::ToolCalled,
            &arguments.to_string(),
            None,
            "turn-1",
            &resources,
        )?;
        let mut payload: Value = serde_json::from_str(&event.payload_json)?;
        payload["meta"]["presentationContract"] = json!("builtin.exec@3");
        let mut envelope: EventPayloadEnvelope = serde_json::from_value(payload.clone())?;
        envelope.head = None;
        crate::chat_item::prepare_product_history(&mut event, envelope)?;
        payload = serde_json::from_str(&event.payload_json)?;
        assert_eq!(payload["head"]["preview"]["purpose"].as_str(), purpose);
        let unprojected = super::decode_work_group_member(&event.to_record())
            .context("exec member with original arguments")?;
        assert!(matches!(
            &unprojected,
            WorkGroupMember::ToolCall { summary, arguments: Some(raw), .. }
                if summary == purpose.unwrap_or("exec") && raw == &arguments.to_string()
        ));
        // The writer must retain the purpose before replacing raw arguments with command.
        pl_studio_storage::history::publish_event_resources(
            &resources,
            "exec",
            &mut payload,
            None,
        )?;
        assert_eq!(payload["command"], command);
        assert_eq!(payload["cwd"], "sub");
        assert_eq!(payload.get("purpose").and_then(Value::as_str), purpose);
        assert!(payload.get("arguments").is_none());
        event.payload_json = serde_json::to_string(&payload)?;
        let historical = super::decode_work_group_member(&event.to_record())
            .context("historical exec member")?;
        let WorkGroupMember::ToolCall {
            summary,
            payload_json,
            ..
        } = &historical
        else {
            anyhow::bail!("expected exec tool");
        };
        assert_eq!(summary, purpose.unwrap_or("exec"));
        assert_eq!(
            serde_json::from_str::<Value>(payload_json)?["command"],
            command
        );

        let layer = LiveStatusDataLayer::new();
        layer.update_from_snapshot(&any_agent::thread::ThreadSnapshot {
            execution: Some(any_agent::thread::ActiveExecution {
                id: "execution".into(),
                phase: any_agent::thread::ExecutionPhase::Running,
                turn_id: Some("turn-1".into()),
            }),
            ..Default::default()
        });
        let live = layer
            .on_history_record(&event.to_record())
            .context("live exec")?;
        let LiveStatusPhase::Working { items, .. } = live.phase else {
            anyhow::bail!("expected live working phase");
        };
        assert_eq!(items.front(), Some(&historical));
    }
    Ok(())
}

async fn admit_test_history(
    source: &ThreadPresentationSource,
    events: Vec<HistoryEvent>,
) -> Result<Vec<u64>> {
    let positions = source.history().accept_batch(&events).await?;
    source.observe_effect(None, &events, 0);
    Ok(positions)
}

fn snapshot_with_text(attempt_id: &str, text: &str) -> any_agent::thread::ThreadSnapshot {
    use any_agent::model::{
        ActiveModelProgress, AggregateChannel, ModelProgress, ObservedPart, ObservedPartIdentity,
    };
    any_agent::thread::ThreadSnapshot {
        model_progress: Some(ActiveModelProgress {
            attempt_id: attempt_id.into(),
            progress: ModelProgress::new(
                1,
                vec![
                    ObservedPart::new(ObservedPartIdentity::Aggregate {
                        channel: AggregateChannel::Text,
                    })
                    .appended(text),
                ],
            ),
        }),
        ..Default::default()
    }
}

fn snapshot_with_reasoning(attempt_id: &str, text: &str) -> any_agent::thread::ThreadSnapshot {
    use any_agent::model::{
        ActiveModelProgress, AggregateChannel, ModelProgress, ObservedPart, ObservedPartIdentity,
    };
    any_agent::thread::ThreadSnapshot {
        model_progress: Some(ActiveModelProgress {
            attempt_id: attempt_id.into(),
            progress: ModelProgress::new(
                1,
                vec![
                    ObservedPart::new(ObservedPartIdentity::Aggregate {
                        channel: AggregateChannel::Reasoning,
                    })
                    .appended(text),
                ],
            ),
        }),
        ..Default::default()
    }
}

fn payload_ref(payload: &str, pointer: &str) -> Result<ResourceReference> {
    let event: Value = serde_json::from_str(payload)?;
    Ok(serde_json::from_value(
        event
            .pointer(pointer)
            .context("named event resource")?
            .clone(),
    )?)
}

fn has_resource(payload: &str, pointer: &str) -> bool {
    payload_ref(payload, pointer).is_ok()
}

async fn visible_window(
    reader: &crate::history::HistoryReader,
    resources: &FileResourceStore,
    reference: &ResourceReference,
    offset: u64,
    max_bytes: usize,
) -> Result<ResourceWindow> {
    assert_eq!(
        reader.timeline_resource(reference.id()).await?.as_ref(),
        Some(reference)
    );
    Ok(resources.read_range(reference, offset, max_bytes).await?)
}

async fn member_detail(
    reader: &crate::history::HistoryReader,
    head: &WorkMemberHead,
) -> Result<WorkGroupMember> {
    let detail = work_member_detail(reader, head.reference.clone(), None).await?;
    let member = detail.member.context("initial member card")?;
    assert_eq!(member.id(), head.id);
    Ok(*member)
}

pub(super) async fn open_test_feed(
    thread_id: impl Into<String>,
    reader: crate::history::HistoryReader,
    source: Option<ThreadPresentationSource>,
    meta: super::SessionMetaSnapshot,
    limit: u32,
) -> Result<super::ConversationFeed> {
    let (_publisher, updates) = tokio::sync::watch::channel(source);
    super::ConversationFeed::open(
        thread_id,
        reader,
        updates,
        meta,
        limit,
        unavailable_resource(),
    )
    .await
}

pub(super) fn unavailable_resource() -> std::sync::Arc<super::conversation_feed::ResolveFeedResource>
{
    std::sync::Arc::new(|_, _, _| {
        Box::pin(async {
            Err(crate::StudioError::invalid_argument(
                "this feed fixture has no resource owner",
            ))
        })
    })
}

fn forwarded_question_events(resources: &FileResourceStore) -> Result<[HistoryEvent; 4]> {
    use serde_json::json;

    let mut question = make_tool_event(
        "tool:3:ask",
        "ask",
        "request_user_input",
        HistoryEventKind::ToolCompleted,
        "{}",
        Some("User response received."),
        "turn",
        resources,
    )?;
    question.timeline_role = HistoryTimelineRole::Boundary;
    let mut payload = crate::history::decode_event_envelope(&question.to_record())?;
    payload.meta.entity_kind = HistoryEntityKind::Interaction;
    payload.data["userInput"] = json!({
        "state": {"kind": "resolved", "answers": [{"questionId": "answer", "answerCount": 1}]},
    });
    prepare_event(&mut question, resources, payload)?;

    let healthy = make_tool_event(
        "tool:7:healthy",
        "healthy",
        "shell",
        HistoryEventKind::ToolCompleted,
        "{}",
        Some("public nested result"),
        "turn",
        resources,
    )?;
    let mut parent = make_tool_event(
        "tool:6:parent",
        "parent",
        pl_tool::lua::TOOL_RUN_CODE,
        HistoryEventKind::ToolCompleted,
        "{}",
        Some(&"answer returned".repeat(3_000)),
        "turn",
        resources,
    )?;
    let mut payload = crate::history::decode_event_envelope(&parent.to_record())?;
    payload.meta.presentation_contract = Some(pl_tool::lua::PRESENTATION_CONTRACT.into());
    payload.data["state"]["output"] = json!({"forwardedCallIds": ["healthy", "ask"]});
    payload.receipt_ref =
        resources.store_bytes_if_non_empty(&vec![b'r'; 17 * 1024], "application/octet-stream")?;
    let artifact = resources
        .store_bytes_if_non_empty(b"forwarded tool data", "text/plain")?
        .context("artifact")?;
    payload
        .fields
        .insert("outputArtifacts".into(), json!([artifact]));
    payload.head = None;
    prepare_event(&mut parent, resources, payload)?;

    let mut unrelated = make_tool_event(
        "tool:5:other",
        "other",
        pl_tool::lua::TOOL_RUN_CODE,
        HistoryEventKind::ToolCompleted,
        "{}",
        Some("answer returned"),
        "turn",
        resources,
    )?;
    let mut payload = crate::history::decode_event_envelope(&unrelated.to_record())?;
    payload.meta.presentation_contract = Some(pl_tool::lua::PRESENTATION_CONTRACT.into());
    prepare_event(&mut unrelated, resources, payload)?;

    Ok([question, healthy, parent, unrelated])
}

#[test]
fn live_work_keeps_forwarded_bodies_and_hides_the_internal_receipt() -> Result<()> {
    let directory = tempfile::tempdir()?;
    let resources = FileResourceStore::new(directory.path().join("resources"));
    let [question, healthy, parent, unrelated] = forwarded_question_events(&resources)?;
    let layer = LiveStatusDataLayer::new();
    let started = HistoryEvent::new(
        "start",
        HistoryEventKind::TurnStarted,
        HistoryTimelineRole::Hidden,
        1_000_000,
    );
    layer.on_history_record(&started.to_record()).unwrap();
    layer.on_history_record(&question.to_record());
    let closed = any_agent::thread::ThreadSnapshot {
        lifecycle: any_agent::thread::ThreadLifecycle::Closed,
        ..Default::default()
    };
    layer.update_from_snapshot(&closed);
    layer.on_history_record(&started.to_record()).unwrap();
    let first = layer.on_history_record(&healthy.to_record()).unwrap();
    layer.on_history_record(&parent.to_record()).unwrap();
    let snapshot = layer.on_history_record(&unrelated.to_record()).unwrap();
    let LiveStatusPhase::Working { items, .. } = snapshot.phase else {
        anyhow::bail!("expected the completed Programs in live work");
    };
    assert!(matches!(
        first.phase,
        LiveStatusPhase::Working { items: original, .. } if original.len() == 1 && original.front() == items.front()
    ));
    assert!(matches!(
        items.iter().collect::<Vec<_>>().as_slice(),
        [
            WorkGroupMember::ToolCall { call_id: nested, result_preview: Some(public), .. },
            WorkGroupMember::ToolCall { call_id: owner, result_preview: None, payload_json, .. },
            WorkGroupMember::ToolCall { call_id: other, result_preview: Some(text), .. },
        ] if nested == "healthy" && public == "public nested result"
            && owner == "parent" && has_resource(payload_json, "/result")
            && has_resource(payload_json, "/outputArtifacts/0")
            && !payload_json.contains("receiptRef")
            && other == "other" && text == "answer returned"
    ));
    Ok(())
}

#[tokio::test]
async fn internal_resource_is_denied_while_the_original_receipt_remains_readable() -> Result<()> {
    use crate::history::{HistoryDemand, decode_event_envelope};

    let directory = tempfile::tempdir()?;
    let path = directory.path().join("history.sqlite");
    let resources = FileResourceStore::new(directory.path().join("resources"));
    let store = HistoryStore::open(&path, "forwarding", HistoryLimits::default()).await?;
    let events = forwarded_question_events(&resources)?;
    let original = events[2].to_record();
    let hidden = decode_event_envelope(&original)?
        .receipt_ref
        .context("receipt")?;
    store.accept_batch(&events).await?;
    store.close().await?;

    let reader = HistoryStore::open_reader(&path, "forwarding", HistoryLimits::default()).await?;
    let visible = reader
        .read_event(original.event_id.clone(), HistoryDemand::default())
        .await?;
    assert!(decode_event_envelope(&visible)?.receipt_ref.is_none());
    assert_eq!(reader.timeline_resource(hidden.id()).await?, None);
    for (pointer, expected) in [
        ("/result", "answer returned"),
        ("/outputArtifacts/0", "forwarded tool data"),
    ] {
        let reference = payload_ref(&visible.payload_json, pointer)?;
        let window = visible_window(&reader, &resources, &reference, 0, expected.len()).await?;
        assert_eq!(window.text.as_deref(), Some(expected));
    }
    assert_eq!(
        reader
            .committed_tool_receipt_ref("parent".into(), original.event_id)
            .await?,
        Some(hidden.clone())
    );
    let receipt = resources
        .read_range(&hidden, 0, hidden.byte_len() as usize)
        .await?;
    use base64::Engine as _;
    assert_eq!(
        base64::engine::general_purpose::STANDARD
            .decode(receipt.bytes_base64.context("receipt bytes")?)?,
        vec![b'r'; 17 * 1024]
    );
    reader.close().await;
    Ok(())
}

#[test]
fn wait_and_sleep_fold_to_one_tool_with_original_turn_and_both_deferred_bodies() -> Result<()> {
    let directory = tempfile::tempdir()?;
    let resources = &FileResourceStore::new(directory.path().join("resources"));
    let long_arguments = serde_json::json!({ "detail": "a".repeat(33 * 1024) }).to_string();
    let long_result = "r".repeat(33 * 1024);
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
            resources,
        )?;
        let mut call_payload: EventPayloadEnvelope = serde_json::from_str(&called.payload_json)?;
        call_payload.data["wait"] = wait.clone();
        prepare_event(&mut called, resources, call_payload)?;
        called.seq = 11;
        let mut completed = make_tool_event(
            "completed",
            "wait-call",
            tool,
            HistoryEventKind::ToolCompleted,
            "",
            Some(&long_result),
            "payload-turn",
            resources,
        )?;
        let mut result_payload: EventPayloadEnvelope =
            serde_json::from_str(&completed.payload_json)?;
        result_payload.fields.remove("arguments");
        prepare_event(&mut completed, resources, result_payload)?;
        completed.seq = 15;
        completed.turn_id = completed_turn.map(str::to_owned);

        let call_payload_json = called.payload_json.clone();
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
                payload_json,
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
        assert_eq!(
            payload_ref(&call_payload_json, "/arguments")?.byte_len(),
            long_arguments.len() as u64
        );
        assert_eq!(
            payload_ref(payload_json, "/result")?.byte_len(),
            long_result.len() as u64
        );
        assert!(!has_resource(payload_json, "/arguments"));
    }
    Ok(())
}

#[tokio::test]
async fn final_text_gets_the_same_completion_time_live_and_on_reopen() -> Result<()> {
    use pl_studio_storage::history::HistoryBusinessRowScope;
    let temp = tempfile::tempdir()?;
    let db_path = temp.path().join("history.sqlite");
    let store = HistoryStore::open(&db_path, "thread-1", HistoryLimits::default()).await?;
    let resources = FileResourceStore::new(db_path.with_file_name("resources"));
    let report = make_text_event(
        "report",
        HistoryEventKind::TextCompleted,
        Some(ThreadTextChannel::Final),
        "Done!",
        "turn-1",
        &resources,
    )?;
    let mut done = HistoryEvent::new(
        "done",
        HistoryEventKind::TurnEnded,
        HistoryTimelineRole::Hidden,
        124,
    );
    done.turn_id = Some("turn-1".into());
    done.row_scope = Some(HistoryBusinessRowScope::Turn);
    done.row_key = Some("turn:turn-1".into());
    done.is_anchor = true;
    done.payload_schema = "anywork.turn/1".into();
    done.payload_json = json!({"head":{"turnId":"turn-1","state":"completed","contextDisposition":"active","updatedAt":123,"finishedAt":123}}).to_string();
    store.accept_batch(&[report, done]).await?;
    let reader = HistoryStore::open_reader(&db_path, "thread-1", HistoryLimits::default()).await?;
    let mut live = super::TimelineDataLayer::new();
    let mut items = vec![];
    for record in reader.committed_events_after(0, 2, 2).await? {
        for event in live.on_history_record(&record, None, false) {
            if let ConversationEvent::Timeline(TimelinePatch::Append { items: rows }) = event {
                items.extend(rows);
            }
        }
    }
    assert!(matches!(
        items.as_slice(),
        [
            TimelineItem::AssistantText { .. },
            TimelineItem::TurnOutcome {
                occurred_at_ms: Some(123),
                ..
            }
        ]
    ));
    let TimelinePatch::Reset { items: cold, .. } = super::TimelineDataLayer::new()
        .load_initial_page(&reader, 64)
        .await?
    else {
        panic!("expected reset")
    };
    assert_eq!(cold, items);
    Ok(())
}

#[tokio::test]
async fn live_turns_use_committed_rows_and_match_the_reopened_timeline() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let db_path = temp.path().join("history.sqlite");
    let store = HistoryStore::open(&db_path, "thread-1", HistoryLimits::default()).await?;
    let resources = FileResourceStore::new(db_path.with_file_name("resources"));
    let source = ThreadPresentationSource::open(
        store.clone(),
        any_agent::thread::current::RuntimeEpoch::new(),
    );

    let meta = SessionMetaLayer::empty("thread-1").snapshot();
    let reader = HistoryStore::open_reader(&db_path, "thread-1", HistoryLimits::default()).await?;
    let feed = open_test_feed("thread-1", reader, Some(source.clone()), meta, 64).await?;

    // Drain initial Reset + SessionMeta + LiveStatus(Idle).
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
        &resources,
    )?;
    admit_test_history(&source, vec![user_ev]).await?;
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
        &resources,
    )?;
    let work2 = make_tool_event(
        "tool-called-1",
        "call-1",
        "shell",
        HistoryEventKind::ToolCalled,
        r#"{"command":"ls"}"#,
        None,
        "turn-1",
        &resources,
    )?;
    let work3 = make_tool_event(
        "tool-done-1",
        "call-1",
        "shell",
        HistoryEventKind::ToolCompleted,
        r#"{"command":"ls"}"#,
        Some("Cargo.toml"),
        "turn-1",
        &resources,
    )?;
    let seqs = admit_test_history(&source, vec![work1, work2, work3]).await?;
    let first_work_seq = seqs[0];

    // 3. Streaming text only changes live status; Work stays pending until Boundary.
    source.update_from_snapshot(&snapshot_with_text("att-1", ""));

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
        &resources,
    )?;
    admit_test_history(&source, vec![ans]).await?;
    loop {
        match tokio::time::timeout(Duration::from_secs(2), feed.next_event()).await? {
            Some(ConversationEvent::Timeline(TimelinePatch::Append { items })) => {
                assert_eq!(
                    items.len(),
                    2,
                    "Boundary must publish group and text together"
                );
                assert!(matches!(&items[0], TimelineItem::WorkGroup { id, .. }
                    if id == &format!("work:{first_work_seq}")));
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
    source.close();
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
    let resources = FileResourceStore::new(db_path.with_file_name("resources"));
    let source = ThreadPresentationSource::open(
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
        &resources,
    )?;
    let w1 = make_tool_event(
        "w1",
        "call-w1",
        "shell",
        HistoryEventKind::ToolCompleted,
        "{}",
        Some("ok1"),
        "turn-1",
        &resources,
    )?;
    let b2 = make_text_event(
        "b2",
        HistoryEventKind::TextCompleted,
        Some(ThreadTextChannel::Final),
        "second",
        "turn-1",
        &resources,
    )?;
    let w2 = make_tool_event(
        "w2",
        "call-w2",
        "shell",
        HistoryEventKind::ToolCompleted,
        "{}",
        Some("ok2"),
        "turn-2",
        &resources,
    )?;
    let b3 = make_text_event(
        "b3",
        HistoryEventKind::TextCompleted,
        Some(ThreadTextChannel::Final),
        "third",
        "turn-2",
        &resources,
    )?;
    admit_test_history(&source, vec![b1, w1, b2]).await?;
    store.flush().await?;
    admit_test_history(&source, vec![w2, b3]).await?;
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
    source.close();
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
            assert!(matches!(&items[1], TimelineItem::WorkGroup { .. }));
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
    let resources = FileResourceStore::new(db_path.with_file_name("resources"));
    let source = ThreadPresentationSource::open(
        store.clone(),
        any_agent::thread::current::RuntimeEpoch::new(),
    );

    let feed1 = open_test_feed(
        "thread-multi",
        store.reader(),
        Some(source.clone()),
        SessionMetaLayer::empty("thread-multi").snapshot(),
        64,
    )
    .await?;
    let feed2 = open_test_feed(
        "thread-multi",
        store.reader(),
        Some(source.clone()),
        SessionMetaLayer::empty("thread-multi").snapshot(),
        64,
    )
    .await?;

    // Drain initial Reset + SessionMeta + LiveStatus on both feeds.
    for f in [&feed1, &feed2] {
        for _ in 0..3 {
            let _ = f.next_event().await.unwrap();
        }
    }

    // Check dual-feed coalesced StreamingText delivery driven by one-shot dirty deadline.
    assert!(source.next_flush_deadline().is_none());
    source.update_from_snapshot(&snapshot_with_text("att-1", ""));
    source.update_from_snapshot(&snapshot_with_text("att-1", "abc"));
    let deadline = source
        .next_flush_deadline()
        .expect("dirty streaming text must arm one-shot flush deadline");
    tokio::time::sleep_until(deadline).await;
    source.flush_pending_text();
    assert!(source.next_flush_deadline().is_none());

    for f in [&feed1, &feed2] {
        let snap = tokio::time::timeout(Duration::from_millis(200), f.next_event())
            .await?
            .expect("latest coalesced StreamingText");
        assert!(
            matches!(snap, ConversationEvent::LiveStatus(s) if matches!(&s.phase, LiveStatusPhase::StreamingText { text, .. } if text == "abc")),
            "each feed must receive latest coalesced StreamingText"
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
        &resources,
    )?;
    admit_test_history(&source, vec![w_t1]).await?;
    source.update_from_snapshot(&snapshot_with_text("att-2", ""));
    admit_test_history(
        &source,
        vec![make_text_event(
            "ans-t1",
            HistoryEventKind::TextCompleted,
            Some(ThreadTextChannel::Final),
            "turn 1 done",
            "turn-1",
            &resources,
        )?],
    )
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
        &resources,
    )?;
    let seqs_t2 = admit_test_history(&source, vec![w_t2]).await?;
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
        &resources,
    )?;
    // Admit another Turn 2 work item + mid-turn cold open scenario after a fresh Boundary:
    admit_test_history(&source, vec![ans1]).await?;
    let w_t3 = make_tool_event(
        "w-t3",
        "call-t3",
        "shell",
        HistoryEventKind::ToolCompleted,
        "{}",
        Some("t3"),
        "turn-3",
        &resources,
    )?;
    let seqs_t3 = admit_test_history(&source, vec![w_t3]).await?;
    let w_t3_seq = seqs_t3[0];

    // Mid-turn cold open while `LiveStatusPhase::Working` merges pre-open & post-open work into ONE WorkGroup.
    source.update_from_snapshot(&snapshot_with_reasoning("att-3", "thinking"));
    assert!(matches!(
        source.live_status().snapshot().phase,
        LiveStatusPhase::Working { .. }
    ));
    let feed3 = open_test_feed(
        "thread-multi",
        store.reader(),
        Some(source.clone()),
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
        &resources,
    )?;
    admit_test_history(&source, vec![w_t2_b]).await?;
    source.update_from_snapshot(&snapshot_with_text("att-3", ""));
    admit_test_history(
        &source,
        vec![make_text_event(
            "ans-t3",
            HistoryEventKind::TextCompleted,
            Some(ThreadTextChannel::Final),
            "turn 3 done",
            "turn-3",
            &resources,
        )?],
    )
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
    let TimelineItem::WorkGroup {
        after_boundary_seq,
        before_boundary_seq,
        ..
    } = sealed_mid
    else {
        panic!("expected combined WorkGroup, got {sealed_mid:?}");
    };
    let combined_members = feed3
        .load_work_group_members(after_boundary_seq, before_boundary_seq, None, 32)
        .await?
        .members;
    assert_eq!(
        combined_members.len(),
        2,
        "cold open must fold pre-open and post-open work into one group"
    );

    feed1.close().await;
    feed2.close().await;
    feed3.close().await;
    source.close();
    store.close().await?;
    Ok(())
}

#[tokio::test]
async fn leading_work_before_first_boundary_is_materialized_with_no_more_older() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let db_path = temp.path().join("history.sqlite");
    let store =
        HistoryStore::open(&db_path, "thread-leading-work", HistoryLimits::default()).await?;
    let resources = FileResourceStore::new(db_path.with_file_name("resources"));

    let work = make_tool_event(
        "ev-work-1",
        "call-1",
        "shell",
        HistoryEventKind::ToolCalled,
        r#"{"command":"ls"}"#,
        Some("ok"),
        "turn-1",
        &resources,
    )?;
    let boundary = make_text_event(
        "ev-text-1",
        HistoryEventKind::TextCompleted,
        Some(ThreadTextChannel::Final),
        "done",
        "turn-1",
        &resources,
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
        let resources = FileResourceStore::new(db_path.with_file_name("resources"));
        if prior_boundary {
            store
                .accept_batch(&[make_text_event(
                    "input",
                    HistoryEventKind::InputAccepted,
                    Some(ThreadTextChannel::User),
                    "begin",
                    "turn-1",
                    &resources,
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
                    &resources,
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
            &resources,
        )?;
        let mut boundary = make_text_event(
            "text",
            HistoryEventKind::TextCompleted,
            Some(ThreadTextChannel::Final),
            "done",
            "turn-2",
            &resources,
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
                    .on_history_record(&work.to_record(), None, false)
                    .is_empty()
            );
            let appended = layer.on_history_record(&boundary.to_record(), None, false);
            assert!(
                layer
                    .on_history_record(&boundary.to_record(), None, false)
                    .is_empty()
            );
            match &appended[..] {
                [ConversationEvent::Timeline(TimelinePatch::Append { items })] => {
                    assert_eq!(items.len(), 2);
                    assert!(matches!(&items[0], TimelineItem::WorkGroup {
                        id, after_boundary_seq, before_boundary_seq, ..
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
    let directory = tempfile::tempdir()?;
    let resources = &FileResourceStore::new(directory.path().join("resources"));
    let mut layer = super::timeline_layer::TimelineDataLayer::new();

    let mut work1 = make_tool_event(
        "ev-w1",
        "call-w1",
        "read_file",
        HistoryEventKind::ToolCalled,
        r#"{"path":"a"}"#,
        Some("contents"),
        "turn-1",
        resources,
    )?;
    work1.seq = 10;
    assert!(
        layer
            .on_history_record(&work1.to_record(), None, false)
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
            .on_history_record(&ended.to_record(), None, false)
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
        resources,
    )?;
    work2.seq = 12;
    assert!(
        layer
            .on_history_record(&work2.to_record(), None, false)
            .is_empty()
    );

    let mut boundary = make_text_event(
        "ev-b2",
        HistoryEventKind::TextCompleted,
        Some(ThreadTextChannel::Final),
        "all set",
        "turn-1",
        resources,
    )?;
    boundary.seq = 15;
    let seal2 = layer.on_history_record(&boundary.to_record(), None, false);
    assert_eq!(seal2.len(), 1);
    match &seal2[0] {
        ConversationEvent::Timeline(TimelinePatch::Append { items }) => {
            assert_eq!(items.len(), 2);
            match &items[0] {
                TimelineItem::WorkGroup {
                    id,
                    after_boundary_seq,
                    before_boundary_seq,
                    ..
                } => {
                    assert_eq!(id, "work:10");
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
    let directory = tempfile::tempdir()?;
    let resources = &FileResourceStore::new(directory.path().join("resources"));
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
        resources,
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
    let directory = tempfile::tempdir()?;
    let resources = &FileResourceStore::new(directory.path().join("resources"));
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
        resources,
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
        resources,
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
        resources,
    )?;
    boundary.seq = 3;
    let after_boundary = layer.on_history_record(&boundary.to_record()).unwrap();
    assert!(matches!(
        after_boundary.phase,
        LiveStatusPhase::Working { ref items, ref reasoning_preview, .. }
        if items.is_empty() && reasoning_preview.is_none()
    ));

    // Stopping latches until ExecutionEnded arrives.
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

    // ExecutionEnded resets Stopping -> Idle.
    let idle = layer
        .on_live_event(&CoreLiveEvent::ExecutionEnded {
            execution_id: "exec-1".into(),
        })
        .unwrap();
    assert!(matches!(idle.phase, LiveStatusPhase::Idle));

    Ok(())
}

#[test]
fn live_status_event_wait_preserves_work_and_publishes_only_transitions() {
    use any_agent::thread::{ActiveExecution, ExecutionPhase, ThreadSnapshot};
    let layer = LiveStatusDataLayer::new();
    let execution = |phase| ActiveExecution {
        id: "exec".into(),
        phase,
        turn_id: Some("turn".into()),
    };
    let waiting = ThreadSnapshot {
        execution: Some(execution(ExecutionPhase::Waiting)),
        ..Default::default()
    };
    let initial = layer.update_from_snapshot(&waiting).unwrap();
    assert!(matches!(
        initial.phase,
        LiveStatusPhase::Working {
            waiting_for_event: true,
            ..
        }
    ));
    assert!(layer.update_from_snapshot(&waiting).is_none());

    let activity = |phase| CoreLiveEvent::RunActivity {
        execution: Some(execution(phase)),
    };
    let running = activity(ExecutionPhase::Running);
    layer.on_live_event(&running).unwrap();
    layer.on_live_event(&CoreLiveEvent::ReasoningDelta {
        attempt_id: "a".into(),
        item_id: "r".into(),
        text: "整理结果".into(),
        replace: false,
        generation: 0,
        is_summary: true,
    });
    let before = layer.flush_coalesced().unwrap();
    let mut expected = before.phase.clone();
    let LiveStatusPhase::Working {
        waiting_for_event,
        reasoning_preview,
        ..
    } = &mut expected
    else {
        panic!("expected working");
    };
    assert!(!*waiting_for_event);
    assert_eq!(reasoning_preview.as_deref(), Some("整理结果"));
    *waiting_for_event = true;
    let parked = layer.update_from_snapshot(&waiting).unwrap();
    assert_eq!(parked.phase, expected);
    assert_eq!(parked.revision, before.revision + 1);
    assert!(
        layer
            .on_live_event(&activity(ExecutionPhase::Waiting))
            .is_none()
    );
    let resumed = layer.on_live_event(&running).unwrap();
    assert_eq!(resumed.phase, before.phase);
    assert_eq!(resumed.revision, parked.revision + 1);
}

#[test]
fn old_execution_settlement_cannot_clear_or_reopen_the_new_status() {
    use any_agent::thread::{ActiveExecution, ExecutionPhase};
    let layer = LiveStatusDataLayer::new();
    let activity = |id: &str, phase| CoreLiveEvent::RunActivity {
        execution: Some(ActiveExecution {
            id: id.into(),
            phase,
            turn_id: Some(format!("turn-{id}")),
        }),
    };
    layer
        .on_live_event(&activity("a", ExecutionPhase::Stopping))
        .unwrap();
    let end = CoreLiveEvent::ExecutionEnded {
        execution_id: "a".into(),
    };
    assert!(
        layer
            .on_live_event(&CoreLiveEvent::RunActivity { execution: None })
            .is_none()
    );
    assert!(matches!(
        layer.on_live_event(&end).unwrap().phase,
        LiveStatusPhase::Idle
    ));
    layer
        .on_live_event(&activity("b", ExecutionPhase::Running))
        .unwrap();
    let mut receipt = HistoryEvent::new(
        "a:receipt",
        HistoryEventKind::TurnReceiptRecorded,
        HistoryTimelineRole::Boundary,
        2_000,
    );
    receipt.turn_id = Some("turn-a".into());
    assert!(layer.on_history_record(&receipt.to_record()).is_none());
    assert!(layer.on_live_event(&end).is_none());
    assert!(
        layer
            .on_live_event(&activity("a", ExecutionPhase::Stopping))
            .is_none()
    );
    assert!(matches!(
        layer.snapshot().phase,
        LiveStatusPhase::Working { .. }
    ));
}

#[test]
fn legacy_hidden_preemption_remains_readable_without_changing_live_phase() {
    let layer = LiveStatusDataLayer::new();
    let kind: HistoryEventKind = serde_json::from_str(r#""step_preempted""#).unwrap();
    assert_eq!(kind, HistoryEventKind::Other("step_preempted".into()));
    assert_eq!(serde_json::to_string(&kind).unwrap(), r#""step_preempted""#);
    let payload = r#"{ "phase":"tools", "attemptId":"att-1", "source":"legacy" }"#;
    let record = crate::history::HistoryEventRecord {
        seq: 1,
        event_id: "step-preempted:1".into(),
        kind,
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
        payload_json: payload.into(),
    };
    let encoded = serde_json::to_string(&record).unwrap();
    let decoded: crate::history::HistoryEventRecord = serde_json::from_str(&encoded).unwrap();
    assert_eq!(
        decoded.kind,
        HistoryEventKind::Other("step_preempted".into())
    );
    assert_eq!(decoded.timeline_role, HistoryTimelineRole::Hidden);
    assert_eq!(decoded.payload_json, payload);
    assert!(layer.on_history_record(&decoded).is_none());
    assert!(matches!(layer.snapshot().phase, LiveStatusPhase::Idle));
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
    let directory = tempfile::tempdir()?;
    let resources = &FileResourceStore::new(directory.path().join("resources"));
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
        resources,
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
        resources,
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

    // An empty completion must not erase the last useful heading, whether
    // that heading came from a prior item or from this item's own deltas.
    for (id, delta, expected) in [
        ("r-3", None, "Second completed summary"),
        ("r-4", Some("Reading files"), "Reading files"),
    ] {
        if let Some(text) = delta {
            let _ = layer.on_live_event(&CoreLiveEvent::ReasoningDelta {
                attempt_id: "att-1".into(),
                item_id: id.into(),
                generation: 0,
                text: text.into(),
                replace: false,
                is_summary: true,
            });
        }
        let empty = make_text_event(
            &format!("att-1:{id}"),
            HistoryEventKind::ReasoningCompleted,
            None,
            "",
            "turn-1",
            resources,
        )?;
        let snapshot = layer.on_history_record(&empty.to_record()).unwrap();
        assert!(matches!(snapshot.phase, LiveStatusPhase::Working {
            reasoning_preview: Some(ref preview), ..
        } if preview == expected));
    }
    let boundary = make_text_event(
        "answer",
        HistoryEventKind::TextCompleted,
        Some(ThreadTextChannel::Final),
        "done",
        "turn-1",
        resources,
    )?;
    assert!(matches!(
        layer
            .on_history_record(&boundary.to_record())
            .unwrap()
            .phase,
        LiveStatusPhase::Working {
            reasoning_preview: None,
            ..
        }
    ));

    Ok(())
}

#[test]
fn live_status_model_wait_clock_is_scoped_to_running_attempt() {
    use any_agent::thread::{
        ActiveExecution, AttemptStatus, ExecutionPhase, RequestAttempt, ThreadSnapshot,
    };

    let layer = LiveStatusDataLayer::new();
    let snapshot_for_attempt = |attempt_id: &str| ThreadSnapshot {
        execution: Some(ActiveExecution {
            id: "exec".into(),
            phase: ExecutionPhase::Running,
            turn_id: Some("turn".into()),
        }),
        // A running attempt with no phase fact is also a canonical WaitingApi state.
        attempts: std::sync::Arc::from([RequestAttempt::new(
            "turn".into(),
            attempt_id.into(),
            1,
            AttemptStatus::Running,
        )]),
        ..Default::default()
    };
    let first_snapshot = snapshot_for_attempt("attempt-1");

    let first = layer.update_from_snapshot(&first_snapshot).unwrap();
    let LiveStatusPhase::Working {
        started_at_ms,
        waiting_api_started_at_ms,
        ..
    } = first.phase
    else {
        panic!("expected working phase");
    };
    let wait_started = waiting_api_started_at_ms.expect("provider wait has a start time");
    let group_started = started_at_ms.expect("work group has a start time");

    assert!(layer.update_from_snapshot(&first_snapshot).is_none());
    let retained = layer.snapshot();
    assert!(matches!(
        retained.phase,
        LiveStatusPhase::Working {
            waiting_api_started_at_ms: Some(started_at),
            ..
        } if started_at == wait_started
    ));

    let next_snapshot = snapshot_for_attempt("attempt-2");
    let next_attempt = layer.update_from_snapshot(&next_snapshot).unwrap();
    assert!(matches!(
        next_attempt.phase,
        LiveStatusPhase::Working {
            started_at_ms: Some(started),
            waiting_api_started_at_ms: Some(_),
            ..
        } if started == group_started
    ));
    assert!(layer.update_from_snapshot(&next_snapshot).is_none());

    let completed_snapshot = ThreadSnapshot {
        execution: Some(ActiveExecution {
            id: "exec".into(),
            phase: ExecutionPhase::Running,
            turn_id: Some("turn".into()),
        }),
        attempts: std::sync::Arc::from([RequestAttempt::new(
            "turn".into(),
            "attempt-2".into(),
            1,
            AttemptStatus::Committed,
        )]),
        ..Default::default()
    };
    let completed = layer.update_from_snapshot(&completed_snapshot).unwrap();
    assert!(matches!(
        completed.phase,
        LiveStatusPhase::Working {
            started_at_ms: Some(started),
            waiting_api_started_at_ms: None,
            ..
        } if started == group_started
    ));
}

#[test]
fn live_status_tool_progress_preserves_arguments_across_failed_completion() -> Result<()> {
    let directory = tempfile::tempdir()?;
    let resources = &FileResourceStore::new(directory.path().join("resources"));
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
        resources,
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
        resources,
    )?;
    let mut env: EventPayloadEnvelope = serde_json::from_str(&failed.payload_json)?;
    env.fields.remove("arguments");
    env.meta.state = HistoryEntityState::KnownTerminal {
        outcome: ChatTerminalOutcome::Failed,
    };
    env.data["state"] = serde_json::json!({ "kind": "failed" });
    env.head = None;
    prepare_event(&mut failed, resources, env)?;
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

    let ended = CoreLiveEvent::ExecutionEnded {
        execution_id: "exec-1".into(),
    };
    let late_progress_payload = progress.clone();
    let late_progress = CoreLiveEvent::ToolProgress {
        task_id: "task-sed".into(),
        call_id: "call-sed".into(),
        tool_id: "exec".into(),
        progress,
    };
    let idle = layer.on_live_event(&ended).unwrap();
    assert!(matches!(idle.phase, LiveStatusPhase::Idle));
    assert!(layer.on_live_event(&late_progress).is_none());
    assert!(matches!(layer.snapshot().phase, LiveStatusPhase::Idle));
    let mut late_snapshot = any_agent::thread::ThreadSnapshot::default();
    late_snapshot
        .tool_progress
        .insert("task-sed".into(), late_progress_payload);
    assert!(layer.update_from_snapshot(&late_snapshot).is_none());
    assert!(matches!(layer.snapshot().phase, LiveStatusPhase::Idle));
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
     -> Result<crate::history::HistoryEventRecord> {
        let mut ev = HistoryEvent::new(event_id, kind, HistoryTimelineRole::Work, 2_000);
        ev.seq = seq;
        ev.occurred_at = Some(2_000);
        ev.entity_id = Some(entity_id.into());
        let envelope = EventPayloadEnvelope {
            head: None,
            contract: EVENT_SCHEMA.into(),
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
            fields: Default::default(),
            receipt_ref: None,
            source_order: Some(1),
            turn_id: Some("turn-1".into()),
            captured_at: Some(2_000),
        };
        crate::chat_item::prepare_product_history(&mut ev, envelope)?;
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
        serde_json::json!({ "activation": { "name": "rust-code-quality", "source": "project" } }),
    )?;
    let head = super::member_decoder::decode_work_member_list_head(&skill_ev, "skill-1".into());
    assert!(
        matches!(head.kind, MemberHeadKind::Skill { source: Some(source), .. } if source == "project")
    );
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
    let resources = &FileResourceStore::new(path.with_file_name("resources"));
    let original = make_tool_event(
        "cross-start",
        "cross",
        "shell",
        HistoryEventKind::ToolCalled,
        "original-arguments",
        None,
        "turn",
        resources,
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
            resources,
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
        resources,
    )?;
    let mut envelope: EventPayloadEnvelope = serde_json::from_str(&completed.payload_json)?;
    envelope.fields.remove("arguments");
    prepare_event(&mut completed, resources, envelope)?;
    let mut batch = vec![completed];
    // Older writers materialized one completed row per provider item without parts.
    // They must not consume page slots or displace the real reasoning body below.
    for index in 0..20 {
        let id = any_agent::model::presentation::presentation_item_id(
            "attempt",
            0,
            &format!("private-{index}"),
            None,
        );
        let mut empty = make_text_event(
            &id,
            HistoryEventKind::ReasoningCompleted,
            None,
            "",
            "turn",
            resources,
        )?;
        let mut envelope: EventPayloadEnvelope = serde_json::from_str(&empty.payload_json)?;
        envelope.fields.clear();
        envelope.meta.started_at = None;
        envelope.head = None;
        prepare_event(&mut empty, resources, envelope)?;
        batch.push(empty);
    }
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
                resources,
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
        resources,
    )?;
    batch.push(reasoning);
    store.accept_batch(&batch).await?;
    let reader = store.reader();
    let catch_up = reader
        .committed_events_after(boundary, boundary + 22, 22)
        .await?;
    assert_eq!(catch_up.len(), 22);
    assert_eq!(catch_up[0].timeline_role, HistoryTimelineRole::Work);
    assert!(
        catch_up[1..21]
            .iter()
            .enumerate()
            .all(
                |(offset, record)| record.timeline_role == HistoryTimelineRole::Hidden
                    && record.seq == boundary + 2 + offset as u64
            )
    );
    assert_eq!(catch_up[21].timeline_role, HistoryTimelineRole::Work);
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
            resources,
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
        content_ref: Some(body_ref),
        ..
    } = member_detail(&reader, members.last().context("reasoning head")?).await?
    else {
        anyhow::bail!("large reasoning must remain a body reference");
    };
    let window = visible_window(&reader, resources, &body_ref, 0, usize::MAX).await?;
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
        work_member_detail(&reopened.reader(), members[0].reference.clone(), None)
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
    let resources = &FileResourceStore::new(temp.path().join("resources"));
    let large = "中".repeat(370_000);
    let medium = "x".repeat(300_000);
    let arguments = format!("{{\"input\":\"{}\"}}", "a".repeat(130_000));
    let result = "external result ".repeat(10_000);
    let with_extension = |mut event: HistoryEvent, extension: &str| -> Result<HistoryEvent> {
        let mut envelope: EventPayloadEnvelope = serde_json::from_str(&event.payload_json)?;
        envelope
            .fields
            .insert("content".into(), json!({"legacyExtension": extension}));
        prepare_event(&mut event, resources, envelope)?;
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
            resources,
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
                resources,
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
        let referenced_stage = "r".repeat(33_000);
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
                    resources,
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
            resources,
        )?;
        let mut payload: EventPayloadEnvelope = serde_json::from_str(&terminal.payload_json)?;
        payload.fields.remove("arguments");
        payload.meta.presentation_contract = None;
        if id == "large-call" {
            payload.data["wait"] = wait.clone();
            payload
                .fields
                .insert("content".into(), json!({"legacyExtension": large}));
        }
        prepare_event(&mut terminal, resources, payload)?;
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
            resources,
        )?;
        events.push(with_extension(event, &medium)?);
    }
    store.accept_batch(&events).await?;
    let reader = store.reader();
    let demand = HistoryDemand {
        max_rows: 5,
        max_bytes: 1024 * 1024,
    };
    let first = work_member_page(&reader, Some(boundary), None, None, demand).await?;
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
        let detail = work_member_detail(&reader, member.reference.clone(), None).await?;
        let WorkGroupMember::ToolCall {
            call_id,
            status,
            presentation_contract,
            started_at_ms,
            finished_at_ms,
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
            let stage = detail.latest.as_ref().context("terminal stage")?;
            assert_eq!(stage.event_id, "large-call-completed");
            let data = payload_ref(&stage.payload_json, "/content/legacyExtension")?;
            let retained: Value = serde_json::from_str(&stage.payload_json)?;
            let window = visible_window(&reader, resources, &data, 0, 65_536).await?;
            assert_eq!(
                window.text.as_deref(),
                Some(&large[..large.floor_char_boundary(65_536)])
            );
            assert_eq!(window.total_bytes, large.len() as u64);
            assert_eq!(retained["data"]["wait"], wait);
        }
        if id == "aggregate" {
            let mut next = detail.next.clone();
            let mut event_ids = Vec::new();
            let mut counts = (0, 0);
            while let Some(cursor) = next {
                let page =
                    work_member_detail(&reader, member.reference.clone(), Some(cursor)).await?;
                assert!(page.member.is_none() && page.start.is_none() && page.latest.is_none());
                assert!(!page.stages.is_empty());
                for stage in page.stages {
                    let payload: Value = serde_json::from_str(&stage.payload_json)?;
                    assert_eq!(payload["contract"], EVENT_SCHEMA);
                    if has_resource(&stage.payload_json, "/content/legacyExtension") {
                        counts.1 += 1;
                    } else {
                        counts.0 += 1;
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
        for (stage, pointer, expected) in [
            (
                detail.start.as_ref().context("start stage")?,
                "/arguments",
                &arguments,
            ),
            (
                detail.latest.as_ref().context("latest stage")?,
                "/result",
                &result,
            ),
        ] {
            let reference = payload_ref(&stage.payload_json, pointer)?;
            let window = visible_window(&reader, resources, &reference, 65536, 65536).await?;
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
        let page = work_member_page(&reader, Some(boundary), None, cursor, demand).await?;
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
    let resources = FileResourceStore::new(directory.path().join("resources"));
    let path = "src/main.rs";
    let body = "file change body\n".repeat(6_000);
    let mut event = make_text_event(
        "file-event",
        HistoryEventKind::ReasoningCompleted,
        None,
        &body,
        "turn",
        &resources,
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
    envelope.fields.insert(
        "content".into(),
        json!({"legacyExtension": "x".repeat(1_100_000)}),
    );
    prepare_event(&mut event, &resources, envelope)?;
    store.accept_batch(&[event]).await?;

    let reader = store.reader();
    let page =
        super::TimelineDataLayer::load_work_group_members(&reader, None, None, None, 32).await?;
    let [head] = page.members.as_slice() else {
        anyhow::bail!("file change head missing");
    };
    assert!(matches!(&head.kind, MemberHeadKind::FileChange { preview } if preview == path));
    let detail = work_member_detail(&reader, head.reference.clone(), None).await?;
    let WorkGroupMember::FileChange { summary, .. } =
        detail.member.as_deref().context("initial member card")?
    else {
        anyhow::bail!("file change must remain a typed work member");
    };
    assert_eq!(summary, path);
    let stage = detail.latest.as_ref().context("latest stage")?;
    assert_eq!(stage.event_id, "file-event");
    let payload: Value = serde_json::from_str(&stage.payload_json)?;
    assert_eq!(payload["data"], details);
    let extension = payload_ref(&stage.payload_json, "/content/legacyExtension")?;
    let first = visible_window(&reader, &resources, &extension, 0, 65_536).await?;
    assert_eq!(first.total_bytes, 1_100_000);
    assert_eq!(first.text.as_deref(), Some("x".repeat(65_536).as_str()));
    let reference = payload_ref(&stage.payload_json, "/text")?;
    let window = visible_window(&reader, &resources, &reference, 0, 65_536).await?;
    assert_eq!(window.text.as_deref(), Some(&body[..65_536]));
    assert_eq!(window.total_bytes, body.len() as u64);

    reader.close().await;
    store.close().await?;
    Ok(())
}

#[tokio::test]
async fn oversized_member_details_keep_named_resources_and_do_not_block_later_heads() -> Result<()>
{
    let temp = tempfile::tempdir()?;
    let resources = FileResourceStore::new(temp.path().join("resources"));
    let store = HistoryStore::open(
        temp.path().join("history.sqlite"),
        "limits",
        HistoryLimits::default(),
    )
    .await?;
    let shared = resources
        .store_bytes_if_non_empty(b"original alias bytes", "text/plain")?
        .context("shared resource")?;
    let binary = resources
        .store_bytes_if_non_empty(&[0xff, 0x00], "application/octet-stream")?
        .context("binary resource")?;
    let mut events = Vec::new();
    for (id, revisions) in [("large-single", 1), ("large-multi", 4), ("after", 1)] {
        for revision in 0..revisions {
            let kind = if revision + 1 == revisions {
                HistoryEventKind::ToolCompleted
            } else {
                HistoryEventKind::ToolBackgrounded
            };
            let output = if id == "after" {
                "normal".into()
            } else {
                "visible output ".repeat(7_000)
            };
            let mut event = make_tool_event(
                &format!("{id}-{revision}"),
                id,
                "shell",
                kind,
                "{}",
                Some(&output),
                "turn",
                &resources,
            )?;
            if id != "after" {
                let mut envelope = crate::history::decode_event_envelope(&event.to_record())?;
                envelope.fields.insert(
                    "content".into(),
                    json!({
                        "primary": shared, "alias": shared, "binary": binary,
                    }),
                );
                prepare_event(&mut event, &resources, envelope)?;
            }
            events.push(event);
        }
    }
    store.accept_batch(&events).await?;
    let reader = store.reader();
    let mut next = None;
    for id in ["large-single", "large-multi", "after"] {
        let page =
            super::TimelineDataLayer::load_work_group_members(&reader, None, None, next, 1).await?;
        let detail = work_member_detail(&reader, page.members[0].reference.clone(), None).await?;
        assert!(matches!(detail.member.as_deref(),
            Some(WorkGroupMember::ToolCall { call_id, status, presentation_contract, .. })
            if call_id == id && status == "succeeded" && presentation_contract.as_deref() == Some("shell@1")));
        if id != "after" {
            let stage = detail.latest.context("terminal stage")?;
            let result = payload_ref(&stage.payload_json, "/result")?;
            assert_eq!(
                visible_window(&reader, &resources, &result, 0, 64 * 1024)
                    .await?
                    .text
                    .as_ref()
                    .map(String::len),
                Some(65536)
            );
            for name in ["primary", "alias"] {
                let reference = payload_ref(&stage.payload_json, &format!("/content/{name}"))?;
                assert_eq!(reference, shared);
                assert_eq!(
                    visible_window(&reader, &resources, &reference, 0, 64)
                        .await?
                        .text
                        .as_deref(),
                    Some("original alias bytes")
                );
            }
            let reference = payload_ref(&stage.payload_json, "/content/binary")?;
            assert_eq!(
                visible_window(&reader, &resources, &reference, 0, 2)
                    .await?
                    .bytes_base64
                    .as_deref(),
                Some("/wA=")
            );
        }
        next = page.next;
    }
    assert!(next.is_none());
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
    let resources = FileResourceStore::new(temp.path().join("resources"));
    let [question, healthy, mut parent, _] = forwarded_question_events(&resources)?;
    parent.tool_name = None;
    let mut envelope: EventPayloadEnvelope = serde_json::from_str(&parent.payload_json)?;
    envelope.fields.insert(
        "content".into(),
        json!({"legacyExtension": "x".repeat(1_100_000)}),
    );
    prepare_event(&mut parent, &resources, envelope)?;
    let boundary = store.accept_batch(&[question, healthy, parent]).await?[0];
    let reader = store.reader();
    let page =
        super::TimelineDataLayer::load_work_group_members(&reader, Some(boundary), None, None, 32)
            .await?;
    assert!(
        matches!(&member_detail(&reader, &page.members[1]).await?, WorkGroupMember::ToolCall {
        call_id, status, result_preview: None, payload_json, ..
    } if call_id == "parent" && status == "succeeded" && has_resource(payload_json, "/result")
        && has_resource(payload_json, "/outputArtifacts/0")
        && !payload_json.contains("receiptRef")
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
    let resources = FileResourceStore::new(temp.path().join("resources"));
    let mut valid = make_tool_event(
        "original",
        "indexed",
        "shell",
        HistoryEventKind::ToolCompleted,
        "{}",
        Some("failed"),
        "turn",
        &resources,
    )?;
    let mut envelope: EventPayloadEnvelope = serde_json::from_str(&valid.payload_json)?;
    envelope.head = None;
    envelope.data["state"]["kind"] = "failed".into();
    prepare_event(&mut valid, &resources, envelope.clone())?;
    let seq = store.accept_batch(&[valid.clone()]).await?[0];
    let mut updates = Vec::new();
    for missing in ["meta", "contract", "type"] {
        let mut invalid = valid.clone();
        invalid.event_id = format!("missing-{missing}");
        let mut payload = serde_json::to_value(&envelope)?;
        payload.as_object_mut().unwrap().remove(missing);
        invalid.payload_json = payload.to_string();
        updates.push(invalid);
    }
    let mut bad_manifest = valid.clone();
    bad_manifest.event_id = "bad-manifest".into();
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
            "identity",
            "/meta/entityId",
            json!("not-the-indexed-entity"),
        ),
        ("head-status", "/head/status", json!(42)),
        (
            "ref",
            "/result",
            serde_json::json!({
                "resourceId":"invalid-resource", "bytes":24, "mediaType":"text/plain"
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
                Err(crate::history::HistoryError::InvalidEvent(reason))
                    if name != "ref" || reason.contains("invalid resource reference")
            ),
            "{name}"
        );
    }
    assert_eq!(store.reader().head().await?, seq);
    let seeds = updates
        .iter()
        .map(|update| {
            let mut seed = valid.clone();
            seed.event_id.clone_from(&update.event_id);
            seed
        })
        .collect::<Vec<_>>();
    let through = *store
        .accept_batch(&seeds)
        .await?
        .last()
        .context("corruption fixture")?;
    {
        use pl_studio_storage::sqlite_file::{SqliteFileMode, sqlite_file_options};
        use sea_orm::{ConnectionTrait, Database, DatabaseBackend, Statement, TransactionTrait};

        let db = Database::connect(
            sqlite_file_options(&path, SqliteFileMode::ReadWrite, |options| options).await?,
        )
        .await?;
        let tx = db.begin().await?;
        let trigger: String = tx
            .query_one_raw(Statement::from_string(
                DatabaseBackend::Sqlite,
                "SELECT sql FROM sqlite_schema WHERE name='history_events_no_update'",
            ))
            .await?
            .context("append-only trigger")?
            .try_get("", "sql")?;
        tx.execute_unprepared("DROP TRIGGER history_events_no_update")
            .await?;
        for update in updates {
            let affected = tx.execute_raw(Statement::from_sql_and_values(DatabaseBackend::Sqlite,
                "UPDATE history_events SET payload_json=?,call_id=?,entity_id=? WHERE event_id=?",
                vec![update.payload_json.into(), update.call_id.into(), update.entity_id.into(), update.event_id.into()])).await?;
            assert_eq!(affected.rows_affected(), 1);
        }
        tx.execute_unprepared(&trigger).await?;
        tx.commit().await?;
        db.close().await?;
    }
    let reader = store.reader();
    let boundary = make_text_event(
        "after-corrupt-work",
        HistoryEventKind::TextCompleted,
        Some(ThreadTextChannel::Final),
        "next boundary",
        "turn",
        &resources,
    )?;
    let boundary_seq = store.accept_batch(std::slice::from_ref(&boundary)).await?[0];
    assert!(boundary_seq > through);
    store.flush().await?;
    let mut live_layer = super::TimelineDataLayer::new();
    let mut live_items = Vec::new();
    for record in reader.committed_events_after(0, boundary_seq, 32).await? {
        live_items.extend(
            live_layer
                .on_history_record(&record, None, false)
                .into_iter()
                .flat_map(|event| match event {
                    ConversationEvent::Timeline(TimelinePatch::Append { items }) => items,
                    _ => Vec::new(),
                }),
        );
    }
    let TimelinePatch::Reset {
        items: cold_items, ..
    } = super::TimelineDataLayer::new()
        .load_initial_page(&reader, 32)
        .await?
    else {
        anyhow::bail!("expected an initial patch");
    };
    assert_eq!(cold_items, live_items);
    assert!(matches!(
        cold_items.first(),
        Some(TimelineItem::WorkGroup { .. })
    ));
    let page =
        super::TimelineDataLayer::load_work_group_members(&reader, None, None, None, 32).await?;
    assert!(matches!(page.members.as_slice(), [
        WorkMemberHead { id, kind: MemberHeadKind::ToolCall { status, .. }, .. },
        WorkMemberHead { id: orphan_id, kind: MemberHeadKind::Fallback { .. }, .. },
    ] if id == "call:indexed" && status == "failed" && orphan_id == "invalid-original"));
    let card = work_member_detail(&reader, page.members[0].reference.clone(), None).await?;
    assert!(matches!(card.member.as_deref(),
        Some(WorkGroupMember::ToolCall { status, .. }) if status == "failed"
    ));
    let stages = work_member_detail(&reader, page.members[0].reference.clone(), card.next).await?;
    assert!(
        stages.member.is_none()
            && stages
                .stages
                .iter()
                .any(|stage| stage.event_id == "bad-manifest"
                    && stage.payload_json.contains("\"bodies\":\"invalid\""))
    );
    reader.close().await;
    store.close().await?;
    Ok(())
}

#[tokio::test]
async fn timeline_delivers_connection_boundaries_as_separate_ordered_facts() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let path = temp.path().join("connection-facts.sqlite");
    let store = HistoryStore::open(&path, "thread", HistoryLimits::default()).await?;

    let make_conn = |event_id: &str,
                     entity_id: &str,
                     kind: HistoryEventKind,
                     occurred_at: i64,
                     data: serde_json::Value|
     -> Result<HistoryEvent> {
        let mut ev = HistoryEvent::new(event_id, kind, HistoryTimelineRole::Boundary, occurred_at);
        ev.occurred_at = Some(occurred_at);
        crate::chat_item::build_connection_event(&mut ev, entity_id.to_owned(), data)?;
        Ok(ev)
    };

    // Incident 1: adjacent same entity_id disconnect -> reconnect.
    let d1 = make_conn(
        "conn-d1",
        "conn:model:run1:att1:1",
        HistoryEventKind::ConnectionDisconnected,
        1_000,
        json!({
            "state": "disconnected",
            "scope": "model",
            "transport": "ws",
            "attempt": 1,
            "maxAttempts": 5,
            "recoverable": true,
            "reasonKind": "connectionLimitReached",
            "reason": "limit reached"
        }),
    )?;
    let r1 = make_conn(
        "conn-r1",
        "conn:model:run1:att1:1",
        HistoryEventKind::ConnectionReconnected,
        3_200,
        json!({
            "state": "reconnected",
            "scope": "model",
            "transport": "ws",
            "fallbackTransport": "http",
            "attempt": 2,
            "maxAttempts": 5,
            "recoverable": true,
            "durationMs": 2_200
        }),
    )?;
    // Incident 2: an open disconnect at the end of the cold page.
    let d2 = make_conn(
        "conn-d2",
        "conn:ssh:obs:1",
        HistoryEventKind::ConnectionDisconnected,
        5_000,
        json!({
            "state": "disconnected",
            "scope": "ssh",
            "transport": "ssh",
            "target": "dev-box",
            "recoverable": true,
            "reasonKind": "sshDisconnected"
        }),
    )?;
    let seqs = store.accept_batch(&[d1, r1, d2]).await?;

    let reader = store.reader();
    let mut layer = super::TimelineDataLayer::new();
    let initial = layer.load_initial_page(&reader, 64).await?;
    let TimelinePatch::Reset { items, .. } = initial else {
        panic!("expected Reset patch");
    };
    assert_eq!(
        items.len(),
        3,
        "both boundaries of incident 1 stay separate"
    );
    assert_eq!(
        items.iter().map(TimelineItem::seq).collect::<Vec<_>>(),
        seqs,
        "boundaries keep their committed order"
    );
    assert_eq!(
        items.iter().map(TimelineItem::id).collect::<Vec<_>>(),
        seqs.iter()
            .map(|seq| format!("msg:{seq}"))
            .collect::<Vec<_>>(),
        "every boundary keeps its own stable message id"
    );
    assert!(matches!(
        &items[0],
        TimelineItem::ConnectionNotice {
            entity_id: Some(eid),
            state,
            attempt: 1,
            reason_kind: Some(rk),
            reason: Some(reason),
            duration_ms: None,
            occurred_at_ms: Some(1_000),
            ..
        } if eid == "conn:model:run1:att1:1"
            && state == "disconnected"
            && rk == "connectionLimitReached"
            && reason == "limit reached"
    ));
    assert!(matches!(
        &items[1],
        TimelineItem::ConnectionNotice {
            entity_id: Some(eid),
            state,
            fallback_transport: Some(fb),
            attempt: 2,
            duration_ms: Some(2_200),
            occurred_at_ms: Some(3_200),
            ..
        } if eid == "conn:model:run1:att1:1" && state == "reconnected" && fb == "http"
    ));

    // A live adjacent matching reconnect stays its own appended fact.
    let mut r2 = make_conn(
        "conn-r2",
        "conn:ssh:obs:1",
        HistoryEventKind::ConnectionReconnected,
        6_500,
        json!({
            "state": "reconnected",
            "scope": "ssh",
            "transport": "ssh",
            "target": "dev-box",
            "durationMs": 1_500
        }),
    )?;
    r2.seq = store.accept_batch(&[r2.clone()]).await?[0];
    let out = layer.on_history_record(&r2.to_record(), None, false);
    assert_eq!(out.len(), 1);
    let expected_id = format!("msg:{}", r2.seq);
    assert!(matches!(
        &out[0],
        ConversationEvent::Timeline(TimelinePatch::Append { items })
            if matches!(
                items.as_slice(),
                [TimelineItem::ConnectionNotice {
                    id,
                    entity_id: Some(eid),
                    state,
                    target: Some(target),
                    duration_ms: Some(1_500),
                    ..
                }] if id == &expected_id
                    && eid == "conn:ssh:obs:1"
                    && state == "reconnected"
                    && target == "dev-box"
            )
    ));

    // A different entity_id stays separate even when adjacent.
    let mut d3 = make_conn(
        "conn-d3",
        "conn:model:run1:att2:1",
        HistoryEventKind::ConnectionDisconnected,
        7_000,
        json!({
            "state": "disconnected",
            "scope": "model",
            "transport": "ws",
            "recoverable": true
        }),
    )?;
    let mut r3_other = make_conn(
        "conn-r3",
        "conn:model:run1:att2:2",
        HistoryEventKind::ConnectionReconnected,
        8_000,
        json!({
            "state": "reconnected",
            "scope": "model",
            "transport": "ws"
        }),
    )?;
    let seqs = store.accept_batch(&[d3.clone(), r3_other.clone()]).await?;
    d3.seq = seqs[0];
    r3_other.seq = seqs[1];
    let ev_d3 = layer.on_history_record(&d3.to_record(), None, false);
    let ev_r3 = layer.on_history_record(&r3_other.to_record(), None, false);
    assert!(matches!(
        ev_d3.as_slice(),
        [ConversationEvent::Timeline(TimelinePatch::Append { items })]
            if matches!(
                items.as_slice(),
                [TimelineItem::ConnectionNotice { state, .. }] if state == "disconnected"
            )
    ));
    assert!(matches!(
        ev_r3.as_slice(),
        [ConversationEvent::Timeline(TimelinePatch::Append { items })]
            if matches!(
                items.as_slice(),
                [TimelineItem::ConnectionNotice { state, .. }] if state == "reconnected"
            )
    ));

    reader.close().await;
    store.close().await?;
    Ok(())
}

#[tokio::test]
async fn exhausted_retry_covered_by_exact_reconnect_is_hidden_live_and_in_old_history() -> Result<()>
{
    use super::timeline_layer::covers_model_recovery;
    use any_agent::model::ModelRecoveryPhase::{Exhausted, Recovered};
    use pl_protocol::ProviderFailureKind::{ServiceBusy, Transport};

    let temp = tempfile::tempdir()?;
    let db_path = temp.path().join("history.sqlite");
    let resources = FileResourceStore::new(temp.path().join("resources"));
    let store = HistoryStore::open(&db_path, "recovery", HistoryLimits::default()).await?;
    let reader = store.reader();
    let mut live = super::TimelineDataLayer::new();

    let exhausted = |attempt, suffix, retry, kind| {
        recovery_notice(attempt, suffix, retry, kind, Exhausted, &resources)
    };
    // Mix already-written legacy rows with a newer row whose ordinal and local count differ.
    let events = [
        model_recovery_connection("disconnected", "att-1", 1, "ws", false)?,
        model_recovery_connection("reconnected", "att-1", 1, "ws", true)?,
        exhausted("att-1", "retry:1", 1, Transport)?,
        exhausted("att-1", "retry:2", 2, Transport)?,
        exhausted("att-1", "retry:3", 3, ServiceBusy)?,
        recovery_notice("att-1", "retry:4", 1, Transport, Recovered, &resources)?,
        exhausted("att-1", "result", 1, Transport)?,
        model_recovery_connection("other-disconnected", "att-2", 1, "ws", false)?,
        exhausted("att-2", "retry:1", 1, Transport)?,
        // Both transports report retry 1 under the same run/turn/attempt. The
        // WS reconnect did not resolve the later HTTP failure (incident 2).
        model_recovery_connection("ws-disconnected", "att-3", 1, "ws", false)?,
        model_recovery_connection("ws-reconnected", "att-3", 1, "ws", true)?,
        model_recovery_connection("http-disconnected", "att-3", 2, "http", false)?,
        exhausted("att-3", "retry:1", 1, Transport)?,
        exhausted("att-3", "result", 1, Transport)?,
        recovery_failure_card(&resources)?,
    ];
    let seqs = store.accept_batch(&events).await?;
    let records = reader
        .committed_events_after(0, *seqs.last().unwrap(), events.len())
        .await?;
    let mut live_items = Vec::new();
    for record in &records {
        let covered = covers_model_recovery(&reader, record).await?;
        for event in live.on_history_record(record, None, covered) {
            if let ConversationEvent::Timeline(TimelinePatch::Append { items }) = event {
                live_items.extend(items);
            }
        }
    }
    let expected_seqs = seqs
        .iter()
        .copied()
        .enumerate()
        .filter_map(|(index, seq)| (index != 2).then_some(seq))
        .collect::<Vec<_>>();
    assert_eq!(
        live_items.iter().map(TimelineItem::seq).collect::<Vec<_>>(),
        expected_seqs
    );
    assert!(matches!(
        live_items.last(),
        Some(TimelineItem::TurnOutcome { outcome, .. }) if outcome == "failed"
    ));
    assert_eq!(
        records.len(),
        events.len(),
        "presentation must not remove raw rows"
    );
    assert_eq!(
        records[2].entity_id.as_deref(),
        Some("model:5:att-1:recovery:retry:1")
    );
    let old_notice = crate::history::decode_event_envelope(&records[2])?
        .meta
        .model_recovery
        .context("raw exhausted retry notice")?;
    assert_eq!(old_notice.max_retries, 5);

    let mut history = super::TimelineDataLayer::new();
    let TimelinePatch::Reset { items: cold, .. } = history.load_initial_page(&reader, 64).await?
    else {
        panic!("expected Reset");
    };
    assert_eq!(cold, live_items);

    let TimelinePatch::Reset {
        mut items,
        older_cursor,
        ..
    } = history.load_initial_page(&reader, 1).await?
    else {
        panic!("expected Reset");
    };
    let mut cursor = older_cursor;
    while let Some(older) = cursor {
        let TimelinePatch::PrependOlder {
            items: mut older_items,
            older_cursor,
            ..
        } = history.load_older(&reader, older, 1).await?
        else {
            panic!("expected PrependOlder");
        };
        older_items.extend(items);
        items = older_items;
        cursor = older_cursor;
    }
    assert_eq!(
        items.iter().map(TimelineItem::seq).collect::<Vec<_>>(),
        expected_seqs,
        "including when reconnect and retry are in separate pages"
    );
    reader.close().await;
    store.close().await?;
    Ok(())
}

fn model_recovery_connection(
    event_id: &str,
    attempt: &str,
    incident: u32,
    transport: &str,
    reconnected: bool,
) -> Result<HistoryEvent> {
    let (kind, state) = if reconnected {
        (HistoryEventKind::ConnectionReconnected, "reconnected")
    } else {
        (HistoryEventKind::ConnectionDisconnected, "disconnected")
    };
    let mut event = HistoryEvent::new(event_id, kind, HistoryTimelineRole::Boundary, 1_000_000);
    event.run_id = Some("run-1".into());
    event.turn_id = Some("turn-1".into());
    event.attempt_id = Some(attempt.into());
    crate::chat_item::build_connection_event(
        &mut event,
        format!("conn:model:run-1:{attempt}:{incident}"),
        json!({
            "scope": "model",
            "state": state,
            "transport": transport,
            "attempt": 1,
            "maxAttempts": 5,
            "recoverable": true
        }),
    )?;
    Ok(event)
}

fn recovery_notice(
    attempt: &str,
    suffix: &str,
    retry: u32,
    kind: pl_protocol::ProviderFailureKind,
    phase: any_agent::model::ModelRecoveryPhase,
    resources: &FileResourceStore,
) -> Result<HistoryEvent> {
    let id = format!("model:{}:{attempt}:recovery:{suffix}", attempt.len());
    let mut event = make_text_event(
        &id,
        HistoryEventKind::TextCompleted,
        Some(ThreadTextChannel::Commentary),
        if phase == any_agent::model::ModelRecoveryPhase::Recovered {
            "HTTP 已恢复"
        } else {
            "模型请求已用尽 5 次重试，本轮已停止。"
        },
        "turn-1",
        resources,
    )?;
    let mut envelope = crate::history::decode_event_envelope(&event.to_record())?;
    envelope.meta.model_recovery = Some(crate::ModelRecoveryNotice {
        failure_kind: Some(kind),
        reason: None,
        retry_count: retry,
        max_retries: 5,
        effective_wait_millis: None,
        phase,
        failure: None,
    });
    prepare_event(&mut event, resources, envelope)?;
    Ok(event)
}

fn recovery_failure_card(resources: &FileResourceStore) -> Result<HistoryEvent> {
    let mut event = make_text_event(
        "failed-turn",
        HistoryEventKind::TextCompleted,
        None,
        "stream timeout",
        "turn-1",
        resources,
    )?;
    let mut envelope = crate::history::decode_event_envelope(&event.to_record())?;
    event.kind = HistoryEventKind::TurnReceiptRecorded;
    envelope.item_type = "turn".into();
    envelope.meta.entity_kind = HistoryEntityKind::TurnReceipt;
    envelope.meta.state = HistoryEntityState::KnownTerminal {
        outcome: ChatTerminalOutcome::Failed,
    };
    envelope.data = json!({"outcome":{"kind":"failed","data":{"message":"stream timeout"}}});
    prepare_event(&mut event, resources, envelope)?;
    Ok(event)
}

#[test]
fn live_status_projects_typed_model_recovery_metadata() {
    let layer = super::live_status_layer::LiveStatusDataLayer::new();
    let status = any_agent::model::ModelRecoveryStatus {
        phase: any_agent::model::ModelRecoveryPhase::Repairing,
        retry: 2,
        max_retries: 5,
        message: Some("websocket connection limit reached".into()),
        transport: Some("ws".into()),
        fallback_transport: Some("http".into()),
        reason_kind: Some(any_agent::model::ModelConnectionReasonKind::ConnectionLimitReached),
        started_at_ms: Some(1_700_000_000_000),
        retry_after_ms: Some(1_200),
    };
    let snap = layer
        .on_live_event(&CoreLiveEvent::ModelRecovery {
            attempt_id: "att-1".into(),
            status,
        })
        .expect("reconnecting snapshot");
    assert!(matches!(
        snap.phase,
        LiveStatusPhase::Reconnecting {
            ref attempt_id,
            ref message,
            retry_after_ms: Some(1_200),
            attempt: 2,
            max_attempts: 5,
            transport: Some(ref tr),
            fallback_transport: Some(ref fb),
            reason_kind: Some(ref rk),
            started_at_ms: Some(1_700_000_000_000),
        } if attempt_id == "att-1"
            && message == "websocket connection limit reached"
            && tr == "ws"
            && fb == "http"
            && rk == "connectionLimitReached"
    ));
}

#[tokio::test]
async fn snapshot_projection_recovers_after_skipped_updates_and_terminal_appears_once_in_history()
-> Result<()> {
    use any_agent::model::{
        ActiveModelProgress, AggregateChannel, ModelProgress, ObservedPart, ObservedPartIdentity,
    };
    use any_agent::thread::{ActiveExecution, ExecutionPhase, ThreadSnapshot};

    let temp = tempfile::tempdir()?;
    let db_path = temp.path().join("history.sqlite");
    let store = HistoryStore::open(&db_path, "lag-recovery", HistoryLimits::default()).await?;
    let resources = FileResourceStore::new(db_path.with_file_name("resources"));
    let source = ThreadPresentationSource::open(
        store.clone(),
        any_agent::thread::current::RuntimeEpoch::new(),
    );

    let mut snap = ThreadSnapshot {
        execution: Some(ActiveExecution {
            id: "exec-1".into(),
            phase: ExecutionPhase::Running,
            turn_id: Some("turn-1".into()),
        }),
        model_progress: Some(ActiveModelProgress {
            attempt_id: "att-1".into(),
            progress: ModelProgress::new(
                1,
                vec![
                    ObservedPart::new(ObservedPartIdentity::Aggregate {
                        channel: AggregateChannel::Text,
                    })
                    .appended("hello "),
                ],
            ),
        }),
        ..Default::default()
    };
    source.update_from_snapshot(&snap);

    // Simulate skipping 200 intermediate streaming snapshots (full text is authoritative).
    snap.model_progress = Some(ActiveModelProgress {
        attempt_id: "att-1".into(),
        progress: ModelProgress::new(
            1,
            vec![
                ObservedPart::new(ObservedPartIdentity::Aggregate {
                    channel: AggregateChannel::Text,
                })
                .appended("hello world final draft"),
            ],
        ),
    });
    source.update_from_snapshot(&snap);
    source.flush_pending_text();
    assert!(matches!(
        &source.live_status().snapshot().phase,
        LiveStatusPhase::StreamingText { text, .. } if text == "hello world final draft"
    ));

    // Execution finishes and durable terminal text is committed once.
    let final_ev = make_text_event(
        "final-1",
        HistoryEventKind::TextCompleted,
        Some(ThreadTextChannel::Final),
        "hello world final draft",
        "turn-1",
        &resources,
    )?;
    admit_test_history(&source, vec![final_ev]).await?;
    snap.execution = None;
    snap.model_progress = None;
    source.update_from_snapshot(&snap);
    assert!(matches!(
        source.live_status().snapshot().phase,
        LiveStatusPhase::Idle
    ));
    assert!(source.next_flush_deadline().is_none());

    // History timeline contains the terminal item exactly once.
    let reader = store.reader();
    let mut layer = super::timeline_layer::TimelineDataLayer::new();
    let TimelinePatch::Reset { items, .. } = layer.load_initial_page(&reader, 64).await? else {
        panic!("expected Reset patch");
    };
    assert_eq!(items.len(), 1);
    assert_eq!(items[0].id(), "msg:1");

    source.close();
    store.close().await?;
    Ok(())
}

#[test]
fn presentation_source_arms_one_shot_deadline_only_when_dirty() {
    let layer = LiveStatusDataLayer::new();
    assert!(layer.next_flush_deadline().is_none());

    // First streaming frame transitions immediately and does NOT arm an idle timer.
    let first = layer.update_from_snapshot(&snapshot_with_text("att-1", "a"));
    assert!(matches!(
        first.map(|s| s.phase),
        Some(LiveStatusPhase::StreamingText { text, .. }) if text == "a"
    ));
    assert!(layer.next_flush_deadline().is_none());

    // Subsequent text updates coalesce behind a single one-shot deadline.
    assert!(
        layer
            .update_from_snapshot(&snapshot_with_text("att-1", "ab"))
            .is_none()
    );
    let deadline = layer
        .next_flush_deadline()
        .expect("dirty streaming text must arm deadline");
    assert!(
        layer
            .update_from_snapshot(&snapshot_with_text("att-1", "abc"))
            .is_none()
    );
    assert_eq!(
        layer.next_flush_deadline(),
        Some(deadline),
        "burst updates must not push back the armed deadline"
    );

    // Flushing clears dirty state and removes the deadline (zero idle wakeups).
    let flushed = layer.flush_coalesced().expect("dirty text must flush");
    assert!(matches!(
        flushed.phase,
        LiveStatusPhase::StreamingText { text, .. } if text == "abc"
    ));
    assert!(layer.next_flush_deadline().is_none());
    assert!(layer.flush_coalesced().is_none());
}

#[test]
fn completed_commentary_stays_out_of_live_text_until_a_new_item_streams() {
    use any_agent::model::{
        ModelProgress, ModelTextChannel, ObservedItemKind, ObservedPart, ObservedPartIdentity,
        ObservedPartKind, ProviderPartIdentity,
    };
    let part = |id: &str, text: &str| {
        ObservedPart::new(ObservedPartIdentity::Provider(ProviderPartIdentity {
            item_id: id.into(),
            output_index: None,
            item_kind: ObservedItemKind::Text(ModelTextChannel::Commentary),
            part: ObservedPartKind::OutputText,
            content_index: 0,
        }))
        .appended(text)
    };
    let layer = LiveStatusDataLayer::default();
    let mut snapshot = snapshot_with_text("attempt", "working");
    let mut publish = |version, parts| {
        snapshot.model_progress.as_mut().unwrap().progress = ModelProgress::new(version, parts);
        layer.update_from_snapshot(&snapshot);
        layer.snapshot().phase
    };
    let old = part("first", "working");
    assert!(matches!(
        publish(1, vec![old.clone()]),
        LiveStatusPhase::StreamingText { .. }
    ));
    let old = old.ended();
    for version in 2..=4 {
        assert!(matches!(
            publish(version, vec![old.clone()]),
            LiveStatusPhase::Working { .. }
        ));
    }
    assert!(
        matches!(publish(5, vec![old, part("next", "done")]), LiveStatusPhase::StreamingText { text, .. } if text == "done")
    );
}

#[test]
fn snapshot_projection_implicitly_ends_previous_execution_on_switch_or_clear() {
    use any_agent::thread::{ActiveExecution, ExecutionPhase, ThreadSnapshot};

    let layer = LiveStatusDataLayer::new();
    let mut snap = ThreadSnapshot {
        execution: Some(ActiveExecution {
            id: "exec-old".into(),
            phase: ExecutionPhase::Stopping,
            turn_id: Some("turn-old".into()),
        }),
        ..Default::default()
    };
    let stopping = layer.update_from_snapshot(&snap).expect("enter stopping");
    assert!(matches!(stopping.phase, LiveStatusPhase::Stopping { .. }));

    // Switching straight to a new execution retires `exec-old` and enters Working for `exec-new`.
    snap.execution = Some(ActiveExecution {
        id: "exec-new".into(),
        phase: ExecutionPhase::Running,
        turn_id: Some("turn-new".into()),
    });
    let switched = layer.update_from_snapshot(&snap).expect("switch execution");
    assert!(matches!(switched.phase, LiveStatusPhase::Working { .. }));

    // A late receipt for the stopped old turn must be ignored.
    let mut old_receipt = HistoryEvent::new(
        "old:receipt",
        HistoryEventKind::TurnReceiptRecorded,
        HistoryTimelineRole::Boundary,
        2_000,
    );
    old_receipt.turn_id = Some("turn-old".into());
    assert!(layer.on_history_record(&old_receipt.to_record()).is_none());

    // Clearing `execution` in the authoritative snapshot implicitly ends `exec-new` -> Idle.
    snap.execution = None;
    let idle = layer.update_from_snapshot(&snap).expect("implicit end");
    assert!(matches!(idle.phase, LiveStatusPhase::Idle));
    assert!(layer.next_flush_deadline().is_none());
}

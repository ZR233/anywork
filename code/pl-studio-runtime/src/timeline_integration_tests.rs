use anyhow::Result;
use tokio::time::Duration;

use super::{
    ConversationEvent, LiveStatusPhase, MemberHeadKind, SessionMetaLayer, ThreadPresentationSource,
    TimelineItem, TimelinePatch, WorkMemberHead,
};
use crate::ThreadTextChannel;
use crate::history::{HistoryEvent, HistoryEventKind, HistoryLimits, HistoryStore};

#[path = "../../pl-studio-session/tests/support/history_events.rs"]
mod test_events;
use test_events::{make_text_event, make_tool_event};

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

#[tokio::test]
async fn cold_opened_feed_transitions_seamlessly_when_bus_attaches() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let db_path = temp.path().join("history.sqlite");
    let store = HistoryStore::open(&db_path, "thread-cold-live", HistoryLimits::default()).await?;
    let studio = crate::studio::registered_test_store("thread-cold-live", temp.path()).await?;
    let resources = studio.product().session_resources("thread-cold-live")?;

    // Seed one completed user turn while still cold.
    let prior_source = ThreadPresentationSource::open(
        store.clone(),
        any_agent::thread::current::RuntimeEpoch::new(),
    );
    let prior_input = make_text_event(
        "input-old",
        HistoryEventKind::InputAccepted,
        Some(ThreadTextChannel::User),
        "hello",
        "turn-old",
        &resources,
    )?;
    let prior_reply = make_text_event(
        "reply-old",
        HistoryEventKind::TextCompleted,
        Some(ThreadTextChannel::Final),
        "old reply",
        "turn-old",
        &resources,
    )?;
    admit_test_history(&prior_source, vec![prior_input, prior_reply]).await?;
    store.flush().await?;
    prior_source.close();

    // Open ConversationFeed while no live source is active (source_tx = None).
    let (source_tx, source_rx) = tokio::sync::watch::channel(None);
    let feed = crate::timeline::open_conversation_feed(
        studio,
        "thread-cold-live",
        HistoryStore::open_reader(&db_path, "thread-cold-live", HistoryLimits::default()).await?,
        source_rx,
        SessionMetaLayer::empty("thread-cold-live").snapshot(),
        1,
        Default::default(),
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
    let _ = feed.next_event().await.unwrap(); // initial SessionMeta
    let _ = feed.next_event().await.unwrap(); // initial Idle LiveStatus

    // Now start a live source, admit an early commit BEFORE sending source on watch (testing catchup!),
    // then attach it and push a live snapshot projection.
    let live_source = ThreadPresentationSource::open(
        store.clone(),
        any_agent::thread::current::RuntimeEpoch::new(),
    );
    let early_user = make_text_event(
        "input-new",
        HistoryEventKind::InputAccepted,
        Some(ThreadTextChannel::User),
        "live follow-up",
        "turn-new",
        &resources,
    )?;
    let early_seq = store.accept_batch(&[early_user]).await?[0];
    // This transaction is already committed before the live owner becomes visible.
    store.flush().await?;
    assert!(store.durable_head() >= early_seq);
    source_tx.send(Some(live_source.clone()))?;
    live_source.update_from_snapshot(&snapshot_with_text("att-live", ""));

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
        &resources,
    )?;
    let long_reply = "pending long reply ".repeat(4096);
    let reply = make_text_event(
        "reply-new",
        HistoryEventKind::TextCompleted,
        Some(ThreadTextChannel::Final),
        &long_reply,
        "turn-new",
        &resources,
    )?;
    let sequences = admit_test_history(&live_source, vec![work, reply]).await?;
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
                content_ref: Some(reference),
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
    assert_eq!(body_ref.byte_len(), long_reply.len() as u64);
    let offset = 65_536;
    let window = feed
        .read_resource_window(body_ref.id(), offset, 4096)
        .await?;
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

    source_tx.send(None)?;
    let idle_revision = loop {
        if let Some(ConversationEvent::LiveStatus(snapshot)) =
            tokio::time::timeout(Duration::from_secs(2), feed.next_event()).await?
            && snapshot.phase == LiveStatusPhase::Idle
        {
            break snapshot.revision;
        }
    };
    let restarted_source = ThreadPresentationSource::open(
        store.clone(),
        any_agent::thread::current::RuntimeEpoch::new(),
    );
    source_tx.send(Some(restarted_source.clone()))?;
    restarted_source.update_from_snapshot(&snapshot_with_text("att-restarted", ""));
    loop {
        if let Some(ConversationEvent::LiveStatus(snapshot)) =
            tokio::time::timeout(Duration::from_secs(2), feed.next_event()).await?
            && matches!(snapshot.phase, LiveStatusPhase::StreamingText { .. })
        {
            assert!(snapshot.revision > idle_revision);
            break;
        }
    }

    feed.close().await;
    restarted_source.close();
    live_source.close();
    store.close().await?;
    Ok(())
}

use any_agent::{
    context::OpaquePayload,
    thread::input::{InputPurpose, InputRecord, InputState, ThreadInput},
};
use pl_studio_protocol::ChatFactPosition;
use pl_studio_session::chat_item::{accepted_input_draft, build_event_from_draft};

fn at() -> ChatFactPosition {
    ChatFactPosition {
        effect_seq: 7,
        suborder: 2,
    }
}
fn input(id: &str) -> InputRecord {
    InputRecord {
    accepted_sequence: 7,
    input: ThreadInput { id: id.into(), purpose: InputPurpose::Message,
        payload: OpaquePayload::new("pl.studio.prompt",1,
            "{\"text\":\"已接纳\\n🦀\",\"presentation\":\"visible\",\"attachments\":[],\"request\":null}").unwrap(),
        context: vec![],
    },
    ordinal: 11, revision: 1, state: InputState::Pending,
}
}

#[tokio::test]
async fn admission_keeps_public_text_and_attachments_separate_from_the_original_payload()
-> Result<()> {
    use crate::history::{
        HistoryDemand, HistoryEvent, HistoryEventKind, HistoryLimits, HistoryStore,
        HistoryTimelineRole, decode_event_envelope,
    };
    use crate::timeline::{ConversationEvent, SessionMetaLayer, TimelineItem, TimelinePatch};

    let temp = tempfile::tempdir()?;
    let store = HistoryStore::open(
        &temp.path().join("history.sqlite"),
        "thread",
        HistoryLimits::default(),
    )
    .await?;
    let studio = crate::studio::registered_test_store("thread", temp.path()).await?;
    let resources = studio.product().session_resources("thread")?;
    let thread = crate::Thread::placeholder("thread");
    let attachments: Vec<_> = (0..18).map(|i| serde_json::json!({
        "id":format!("asset-{i}"), "threadId":"thread", "modality":"image", "mediaType":"image/png",
        "filename":format!("{i}-{}.png", "picture".repeat(150)), "storagePath":format!("attachments/asset-{i}"), "byteSize":31,
        "contentSha256":"original-digest", "width":2, "height":3, "createdAt":123,
    })).collect();
    let cases = [
        (
            "message-and-attachments",
            "Actual prompt".to_owned(),
            attachments.as_slice(),
        ),
        ("attachment-only", String::new(), attachments.as_slice()),
        ("long-message", "原正文\n".repeat(5_000), &[][..]),
        ("small-message", "Ordinary prompt".to_owned(), &[][..]),
    ];
    let reader = store.reader();
    for (id, text, attachments) in &cases {
        let mut record = input(id);
        let original = serde_json::json!({
            "text":text,"presentation":"visible","attachments":attachments,"request":null,
        })
        .to_string();
        record.input.payload = OpaquePayload::new("pl.studio.prompt", 1, original.as_str())?;
        let draft =
            accepted_input_draft((&thread).into(), &record, at(), 123, store.database_id())?
                .unwrap();
        let atom = &draft.atom;
        assert_eq!(atom.content_present, Some(true));
        let mut event = HistoryEvent::new(
            *id,
            HistoryEventKind::InputAccepted,
            HistoryTimelineRole::Boundary,
            123,
        );
        event.source = Some(atom.source.clone());
        build_event_from_draft(&mut event, atom, &draft)?;
        let mut document = serde_json::from_str(&event.payload_json)?;
        pl_studio_storage::history::publish_event_resources(&resources, "", &mut document, None)?;
        event.payload_json = serde_json::to_string(&document)?;
        store.accept_batch(&[event]).await?;
        let event = reader
            .read_event((*id).into(), HistoryDemand::default())
            .await?;
        let envelope = decode_event_envelope(&event)?;
        assert_eq!(
            envelope.data["attachments"]
                .as_array()
                .map(Vec::len)
                .unwrap_or_default(),
            attachments.len()
        );
        let bytes = pl_studio_storage::thread_writer::resources::read_material(
            &resources,
            &envelope.fields["content"]["accepted.payload"],
            None,
        )
        .await?;
        assert_eq!(bytes, Some(original.into_bytes()));
    }

    let (_owner, changes) = tokio::sync::watch::channel(None);
    let feed = crate::timeline::open_conversation_feed(
        studio,
        "thread",
        store.reader(),
        changes,
        SessionMetaLayer::empty("thread").snapshot(),
        32,
        Default::default(),
    )
    .await?;
    let Some(ConversationEvent::Timeline(TimelinePatch::Reset { items, .. })) =
        feed.next_event().await
    else {
        anyhow::bail!("initial timeline reset missing");
    };
    for (id, expected_text, expected_attachments) in &cases {
        let item = items
            .iter()
            .find(|item| {
                matches!(
                    item,
                    TimelineItem::UserMessage {input_id: Some(input), ..} if input == id
                )
            })
            .expect("production prompt is visible");
        let TimelineItem::UserMessage {
            text,
            content_ref,
            attachments: shown,
            ..
        } = item
        else {
            anyhow::bail!("user message missing");
        };
        let public_attachments = expected_attachments
            .iter()
            .map(|attachment| {
                serde_json::json!({
                    "id": attachment["id"],
                    "modality": attachment["modality"],
                    "mediaType": attachment["mediaType"],
                    "filename": attachment["filename"],
                    "width": attachment["width"],
                    "height": attachment["height"],
                    "byteSize": attachment["byteSize"],
                    "storage": {"kind": "snapshot"},
                })
            })
            .collect::<Vec<_>>();
        assert_eq!(shown, &public_attachments);
        if *id == "long-message" {
            let reference = content_ref.as_ref().expect("long visible text is external");
            assert_eq!(reference.byte_len(), expected_text.len() as u64);
            assert!(text.is_empty());
            let window = feed.read_resource_window(reference.id(), 0, 1000).await?;
            assert!(
                window
                    .text
                    .as_ref()
                    .is_some_and(|text| expected_text.starts_with(text))
            );
        } else {
            assert_eq!(text, expected_text);
            assert!(content_ref.is_none());
        }
    }
    feed.close().await;
    reader.close().await;
    store.close().await?;
    Ok(())
}

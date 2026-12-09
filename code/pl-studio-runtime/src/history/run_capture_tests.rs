use super::{EVENT_SCHEMA, EventPayloadEnvelope, HistoryEvent, RunHistoryLease};
use anyhow::{Context, Result};
use tokio_util::sync::CancellationToken;

use crate::history::{
    HistoryEntityState, HistoryEventKind, HistoryEventMeta, HistoryLimits, HistoryOriginalInfo,
    HistorySingleVisibility, HistoryStore, HistoryTimelineRole,
};
use crate::{
    ChatAtomKind, ChatClassFilter, ChatDeliveryKind, ChatTerminalOutcome, ThreadTextChannel,
};
use pl_studio_storage::resource_store::{FileResourceStore, ResourceReference};

#[tokio::test]
async fn capture_only_grants_resources_in_canonical_slots_at_the_fixed_cut() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let store = HistoryStore::open(
        temp.path().join("history.sqlite"),
        "capture",
        HistoryLimits::default(),
    )
    .await?;
    let resources = FileResourceStore::new(temp.path().join("resources"));
    let bytes = "中".repeat(40_000).into_bytes();
    let reference = resources
        .store_bytes_if_non_empty(&bytes, "text/plain")?
        .context("fixture resource")?;
    let unrelated = resources
        .store_bytes_if_non_empty(b"unrelated material in the same session", "text/plain")?
        .context("separate resource exists")?;
    // The ordinary storage owner can open both; the export lease must not
    // grant this file just because it exists or its reference occurs in opaque data.
    let unrelated_file = resources
        .open_file(unrelated.clone(), CancellationToken::new())
        .await?;
    assert_eq!(unrelated_file.metadata()?.len(), unrelated.byte_len());
    let make_event = |seq, slot: &ResourceReference| -> Result<HistoryEvent> {
        let entity = format!("entity-{seq}");
        let mut event = HistoryEvent::new(
            format!("event-{seq}"),
            HistoryEventKind::TextCompleted,
            HistoryTimelineRole::Boundary,
            seq,
        );
        event.original = Some(HistoryOriginalInfo {
            query_class: serde_json::to_string(&ChatClassFilter::All {})?,
            parent_id: None,
            original_kind: ChatAtomKind::Text,
            tool_name: None,
        });
        crate::studio::runtime::chat_item::prepare_product_history(
            &mut event,
            EventPayloadEnvelope {
                contract: EVENT_SCHEMA.into(),
                item_type: "text".into(),
                meta: HistoryEventMeta {
                    entity_id: entity,
                    entity_kind: ChatAtomKind::Text,
                    delivery: ChatDeliveryKind::Foreground,
                    state: HistoryEntityState::KnownTerminal {
                        outcome: ChatTerminalOutcome::Completed,
                    },
                    started_at: None,
                    finished_at: None,
                    text_channel: Some(ThreadTextChannel::Final),
                    model_recovery: None,
                    single_visibility: Some(HistorySingleVisibility::Content),
                    presentation_contract: None,
                    source_order: None,
                    content_present: Some(true),
                    wait: None,
                    tool: None,
                },
                head: None,
                data: serde_json::json!({"channel": "final", "opaqueResource": unrelated}),
                source_order: None,
                turn_id: None,
                captured_at: None,
                receipt_ref: None,
                fields: serde_json::Map::from_iter([("text".into(), serde_json::to_value(slot)?)]),
            },
        )?;
        Ok(event)
    };

    store.accept_batch(&[make_event(1, &reference)?]).await?;
    let owner = RunHistoryLease::new(&store, resources.clone());
    let delivered = owner.issue_window().await?;

    // Commit a legitimate canonical reference after granting the first
    // window. The visible head must not let the recipient widen its scope.
    store.accept_batch(&[make_event(2, &unrelated)?]).await?;
    assert_eq!(delivered.head().await?, 2);
    assert_eq!(delivered.thread_id(), "capture");
    assert_eq!(delivered.position().sequence, 1);
    assert!(delivered.originals(1).await?.records.is_empty());
    assert!(delivered.originals(2).await.is_err());
    let page = delivered.originals(0).await?;
    assert!(!page.has_more);
    assert_eq!(page.records.len(), 1);
    let original = &page.records[0];
    assert_eq!(original.event.event_id, "event-1");
    assert_eq!(original.resources.len(), 1);
    assert_eq!(original.resources[0].json_pointer, "/text");
    assert!(
        original
            .resources
            .iter()
            .all(|slot| slot.content.reference() != &unrelated),
        "opaque data and later originals must not grant this existing file through the cut"
    );
    let content = &original.resources[0].content;
    assert_eq!(content.reference(), &reference);
    let mut lease = content.open().await?;
    let mut buffer = vec![0; 64 * 1024];
    let mut read = Vec::new();
    loop {
        let n = lease.read(&mut buffer).await?;
        if n == 0 {
            break;
        }
        read.extend_from_slice(&buffer[..n]);
    }
    assert_eq!(read, bytes);

    let renewed = owner.issue_window().await?;
    assert_eq!(renewed.position().sequence, 2);
    let added = renewed.originals(1).await?;
    assert_eq!(added.records.len(), 1);
    assert_eq!(added.records[0].event.event_id, "event-2");
    assert_eq!(added.records[0].resources.len(), 1);
    let added_content = &added.records[0].resources[0].content;
    assert_eq!(added_content.reference(), &unrelated);
    let mut added_bytes = added_content.open().await?;
    let n = added_bytes.read(&mut buffer).await?;
    assert_eq!(&buffer[..n], b"unrelated material in the same session");
    assert!(delivered.originals(1).await?.records.is_empty());
    let wrong_length = ResourceReference::new(
        reference.id().into(),
        reference.byte_len() + 1,
        reference.media_type().into(),
    )?;
    store.accept_batch(&[make_event(3, &wrong_length)?]).await?;
    let renewed = owner.issue_window().await?;
    let wrong = renewed.originals(2).await?;
    assert_eq!(
        wrong.records[0].resources[0].content.reference(),
        &wrong_length
    );
    assert!(wrong.records[0].resources[0].content.open().await.is_err());
    drop(unrelated_file);
    store.close().await?;
    assert!(
        delivered.originals(0).await.is_err(),
        "closing History revokes the canonical window"
    );
    Ok(())
}

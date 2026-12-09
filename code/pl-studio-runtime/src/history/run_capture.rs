//! Canonical History access specifically leased to the reliable run capture port.

use anyhow::{Context, Result, ensure};
use pl_studio_protocol::run_capture::{
    CanonicalOriginal, CaptureFuture, CapturedHistory, LifecycleFact, OriginalResource,
    OriginalsPage, RunHistorySource,
};

use super::event::{EVENT_SCHEMA, EventPayloadEnvelope, visit_product_resource_slots};
use super::{HistoryDemand, HistoryEvent, HistoryReader, decode_event_envelope};
use crate::resource_store::ResourceReference;

impl RunHistorySource for HistoryReader {
    fn capture(&self) -> CaptureFuture<'_, Result<CapturedHistory>> {
        Box::pin(async move {
            let (cut, sequence) = self.capture_position().await?;
            Ok(CapturedHistory { cut, sequence })
        })
    }

    fn head(&self) -> CaptureFuture<'_, Result<u64>> {
        Box::pin(async move { Ok(self.head().await?) })
    }

    fn originals<'a>(
        &'a self,
        position: &'a CapturedHistory,
        pivot: u64,
    ) -> CaptureFuture<'a, Result<OriginalsPage>> {
        Box::pin(async move {
            let (_, entries, has_more) = self
                .export_originals_window(
                    position,
                    pivot,
                    HistoryDemand {
                        max_rows: 128,
                        max_bytes: 1024 * 1024,
                    },
                )
                .await?;
            let records = entries
                .into_iter()
                .map(|event| {
                    ensure!(
                        event.original.is_some(),
                        "History event {} is not a canonical original",
                        event.event_id
                    );
                    let envelope = decode_event_envelope(&event).with_context(|| {
                        format!("decode EventPayloadEnvelope for {}", event.event_id)
                    })?;
                    let mut resources = Vec::new();
                    visit_product_resource_slots(
                        &serde_json::from_str(&event.payload_json)?,
                        true,
                        |pointer, value| {
                            let reference =
                                <ResourceReference as serde::Deserialize>::deserialize(value)?;
                            reference.validate().map_err(anyhow::Error::from)?;
                            resources.push(OriginalResource {
                                json_pointer: pointer.into(),
                                reference,
                            });
                            Ok(())
                        },
                    )?;
                    Ok(CanonicalOriginal {
                        event,
                        meta: envelope.meta,
                        resources,
                    })
                })
                .collect::<Result<_>>()?;
            Ok(OriginalsPage { records, has_more })
        })
    }
}

pub(crate) fn capture_lifecycle(events: &[HistoryEvent]) -> Result<Vec<LifecycleFact>> {
    events
        .iter()
        .filter(|event| event.payload_schema == EVENT_SCHEMA)
        .map(|event| {
            let envelope: EventPayloadEnvelope = serde_json::from_str(&event.payload_json)?;
            Ok(LifecycleFact {
                event_id: event.event_id.clone(),
                event_kind: event.kind.clone(),
                occurred_at: event.occurred_at,
                recorded_at: event.recorded_at,
                head: envelope.meta,
            })
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::history::{
        HistoryEntityState, HistoryEventKind, HistoryEventMeta, HistoryLimits, HistoryOriginalInfo,
        HistorySingleVisibility, HistoryStore, HistoryTimelineRole,
    };
    use crate::resource_store::FileResourceStore;
    use crate::{
        ChatAtomKind, ChatClassFilter, ChatDeliveryKind, ChatTerminalOutcome, ThreadTextChannel,
    };
    use pl_studio_protocol::run_capture::RunResourceSource;

    #[tokio::test]
    async fn capture_retains_a_fixed_original_cut_and_validates_resource_bytes() -> Result<()> {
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
        let make_event = |seq| -> Result<HistoryEvent> {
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
                    data: serde_json::json!({"channel": "final"}),
                    source_order: None,
                    turn_id: None,
                    captured_at: None,
                    receipt_ref: None,
                    fields: serde_json::Map::from_iter([(
                        "text".into(),
                        serde_json::to_value(&reference)?,
                    )]),
                },
            )?;
            Ok(event)
        };

        store.accept_batch(&[make_event(1)?]).await?;
        let reader = store.reader();
        let cut = RunHistorySource::capture(&reader).await?;
        store.accept_batch(&[make_event(2)?]).await?;
        assert_eq!(reader.head().await?, 2);
        let page = reader.originals(&cut, 0).await?;
        assert!(!page.has_more);
        assert_eq!(page.records.len(), 1);
        let original = &page.records[0];
        assert_eq!(original.event.event_id, "event-1");
        assert_eq!(original.resources.len(), 1);
        assert_eq!(original.resources[0].json_pointer, "/text");
        let mut lease = resources
            .open(original.resources[0].reference.clone())
            .await?;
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

        let mismatched = CapturedHistory {
            cut: cut.cut,
            sequence: 2,
        };
        assert!(reader.originals(&mismatched, 0).await.is_err());
        let wrong_length = ResourceReference::new(
            reference.id().into(),
            reference.byte_len() + 1,
            reference.media_type().into(),
        )?;
        assert!(resources.open(wrong_length).await.is_err());
        reader.close().await;
        store.close().await?;
        Ok(())
    }
}

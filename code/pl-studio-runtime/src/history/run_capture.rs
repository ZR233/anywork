//! Canonical History access specifically leased to the reliable run capture port.

use std::sync::Arc;

use anyhow::{Context, Result, ensure};
use pl_studio_protocol::run_capture::{
    CanonicalOriginal, CanonicalResource, CaptureFuture, CapturedHistory, LifecycleFact,
    OriginalBytes, OriginalResource, OriginalsPage, RunHistorySource,
};
use tokio::io::AsyncReadExt as _;
use tokio_util::sync::CancellationToken;

use super::event::{EVENT_SCHEMA, EventPayloadEnvelope, visit_product_resource_slots};
use super::{HistoryDemand, HistoryEvent, HistoryReader, decode_event_envelope};
use crate::resource_store::{FileResourceStore, ResourceReference};

/// The member's History reader and resource owner stay together. The resource
/// owner is never exposed through the capture port.
pub(crate) struct RunHistoryLease {
    reader: HistoryReader,
    resources: FileResourceStore,
}

impl RunHistoryLease {
    pub(crate) fn new(reader: HistoryReader, resources: FileResourceStore) -> Self {
        Self { reader, resources }
    }
}

impl RunHistorySource for RunHistoryLease {
    fn capture(&self) -> CaptureFuture<'_, Result<CapturedHistory>> {
        Box::pin(async move {
            let (cut, sequence) = self.reader.capture_position().await?;
            Ok(CapturedHistory { cut, sequence })
        })
    }

    fn head(&self) -> CaptureFuture<'_, Result<u64>> {
        Box::pin(async move { Ok(self.reader.head().await?) })
    }

    fn originals<'a>(
        &'a self,
        position: &'a CapturedHistory,
        pivot: u64,
    ) -> CaptureFuture<'a, Result<OriginalsPage>> {
        Box::pin(async move {
            let (_, entries, has_more) = self
                .reader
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
                                content: Arc::new(ResourceSlot {
                                    store: self.resources.clone(),
                                    reference,
                                }),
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

// Constructed only by the canonical slot visitor after the reader validates the
// cut and reads the original. Keeping the reference private prevents rebinding
// the capability to an unrelated resource, even in the same session.
struct ResourceSlot {
    store: FileResourceStore,
    reference: ResourceReference,
}

impl CanonicalResource for ResourceSlot {
    fn reference(&self) -> &ResourceReference {
        &self.reference
    }

    fn open(&self) -> CaptureFuture<'_, Result<Box<dyn OriginalBytes>>> {
        Box::pin(async move {
            let cancel = CancellationToken::new();
            let _cancel_on_drop = cancel.clone().drop_guard();
            let file = self.store.open_file(self.reference.clone(), cancel).await?;
            Ok(Box::new(OriginalFile(tokio::fs::File::from_std(file))) as Box<_>)
        })
    }
}

struct OriginalFile(tokio::fs::File);

impl OriginalBytes for OriginalFile {
    fn read<'a>(&'a mut self, buffer: &'a mut [u8]) -> CaptureFuture<'a, Result<usize>> {
        Box::pin(async move { Ok(self.0.read(buffer).await?) })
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
                    fields: serde_json::Map::from_iter([(
                        "text".into(),
                        serde_json::to_value(slot)?,
                    )]),
                },
            )?;
            Ok(event)
        };

        store.accept_batch(&[make_event(1, &reference)?]).await?;
        let reader = store.reader();
        let capture = RunHistoryLease::new(reader.clone(), resources.clone());
        let cut = capture.capture().await?;
        store.accept_batch(&[make_event(2, &unrelated)?]).await?;
        assert_eq!(capture.head().await?, 2);
        let page = capture.originals(&cut, 0).await?;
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

        let mismatched = CapturedHistory {
            cut: cut.cut,
            sequence: 2,
        };
        assert!(capture.originals(&mismatched, 0).await.is_err());
        let wrong_length = ResourceReference::new(
            reference.id().into(),
            reference.byte_len() + 1,
            reference.media_type().into(),
        )?;
        store.accept_batch(&[make_event(3, &wrong_length)?]).await?;
        let new_cut = capture.capture().await?;
        let wrong = capture.originals(&new_cut, 2).await?;
        assert_eq!(
            wrong.records[0].resources[0].content.reference(),
            &wrong_length
        );
        assert!(wrong.records[0].resources[0].content.open().await.is_err());
        drop(unrelated_file);
        reader.close().await;
        store.close().await?;
        Ok(())
    }
}

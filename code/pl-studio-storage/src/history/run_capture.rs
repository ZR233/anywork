//! Canonical History access specifically leased to the reliable run capture port.

use std::sync::Arc;

use anyhow::{Context, Result, ensure};
use pl_studio_protocol::run_capture::{
    CanonicalOriginal, CanonicalResource, CaptureFuture, CapturedHistory, LifecycleFact,
    OriginalBytes, OriginalResource, OriginalsPage, RunHistoryWindow,
};
use tokio::io::AsyncReadExt as _;
use tokio_util::sync::CancellationToken;

use super::event::{EVENT_SCHEMA, visit_product_resource_slots};
use super::{HistoryDemand, HistoryEvent, HistoryReader, HistoryStore, decode_event_envelope};
use crate::resource_store::{FileResourceStore, ResourceReference};

/// Issuing authority retained by the session/History owner, never given to the
/// exporter. Its reader and resource store belong to the same member.
#[derive(Clone)]
pub struct RunHistoryLease {
    thread_id: Arc<str>,
    reader: HistoryReader,
    resources: FileResourceStore,
}

impl RunHistoryLease {
    pub fn new(history: &HistoryStore, resources: FileResourceStore) -> Self {
        Self {
            thread_id: Arc::from(history.thread_id()),
            reader: history.reader(),
            resources,
        }
    }

    /// Freeze the live writer's currently published committed cut without a SQL wait.
    /// Only this lease's reader can issue the capability; callers cannot choose a watermark.
    pub fn issue_published_window(&self) -> Result<Arc<dyn RunHistoryWindow>> {
        let (cut, sequence) = self.reader.capture_published_position()?;
        Ok(Arc::new(FrozenHistoryWindow {
            source: self.clone(),
            position: CapturedHistory { cut, sequence },
        }))
    }

    /// Issue this reader's opaque cut at the owner's committed effect boundary,
    /// even if newer events have already committed.
    pub fn issue_receipt_window(
        &self,
        receipt: &crate::thread_writer::HistoryWriteReceipt,
    ) -> Result<Arc<dyn RunHistoryWindow>> {
        ensure!(
            self.reader.database_id() == receipt.database_id(),
            "History receipt belongs to another database"
        );
        let (cut, sequence) = self
            .reader
            .capture_published_through(Some(receipt.event_sequence()))?;
        Ok(Arc::new(FrozenHistoryWindow {
            source: self.clone(),
            position: CapturedHistory { cut, sequence },
        }))
    }

    pub async fn issue_window(&self) -> Result<Arc<dyn RunHistoryWindow>> {
        let (cut, sequence) = self.reader.capture_position().await?;
        Ok(Arc::new(FrozenHistoryWindow {
            source: self.clone(),
            position: CapturedHistory { cut, sequence },
        }))
    }
}

struct FrozenHistoryWindow {
    source: RunHistoryLease,
    position: CapturedHistory,
}

impl RunHistoryWindow for FrozenHistoryWindow {
    fn thread_id(&self) -> &str {
        &self.source.thread_id
    }

    fn position(&self) -> &CapturedHistory {
        &self.position
    }

    fn head(&self) -> CaptureFuture<'_, Result<u64>> {
        Box::pin(async move { Ok(self.source.reader.head().await?) })
    }

    fn originals(&self, pivot: u64) -> CaptureFuture<'_, Result<OriginalsPage>> {
        Box::pin(async move {
            let (_, entries, has_more) = self
                .source
                .reader
                .export_originals_window(
                    &self.position,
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
                                    store: self.source.resources.clone(),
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

pub fn capture_lifecycle(events: &[HistoryEvent]) -> Result<Vec<LifecycleFact>> {
    // Prepared live events already carry product-owned envelopes. Skip bodies and
    // previews here. The independent disk reader above still validates the full envelope.
    #[derive(serde::Deserialize)]
    struct LifecycleHead {
        meta: super::HistoryEventMeta,
    }
    events
        .iter()
        .filter(|event| event.payload_schema == EVENT_SCHEMA)
        .map(|event| {
            let LifecycleHead { meta } = serde_json::from_str(&event.payload_json)?;
            Ok(LifecycleFact {
                event_id: event.event_id.clone(),
                event_kind: event.kind.clone(),
                occurred_at: event.occurred_at,
                recorded_at: event.recorded_at,
                head: meta,
            })
        })
        .collect()
}

//! Exact archived-resource ownership over the History entity index.
use crate::history::{
    BusinessFactEnvelope, HistoryDemand, HistoryEvent, HistoryEventKind, HistoryEventRecord,
    HistoryEventsQuery, HistoryReader, HistoryTimelineRole,
};
use crate::resource_store::{FileResourceStore, ResourceContentRef, same_archived_bytes};
use crate::studio::storage::thread_writer::batch::events::store_json;
use any_agent::{
    context::{OpaquePayload, ResourceReader, ResourceReference},
    thread::cold::{ProcessCaptureRepair, ProcessCaptureStream},
};
use anyhow::{Context, Result, ensure};
use serde_json::Value;

/// Reads a named immutable value inside a trusted producer record. This is not a public
/// resource admission check. Migration and current producers share these field names.
pub(crate) async fn read_material(
    resources: &FileResourceStore,
    value: &Value,
    max_bytes: Option<usize>,
) -> Result<Option<Vec<u8>>> {
    if value.is_null() {
        return Ok(None);
    }
    if let Some(text) = value.as_str() {
        ensure!(
            max_bytes.is_none_or(|max| text.len() <= max),
            "history material exceeds byte budget"
        );
        return Ok(Some(text.as_bytes().to_vec()));
    }
    let reference: ResourceContentRef = serde_json::from_value(value.clone())?;
    ensure!(
        max_bytes.is_none_or(|max| reference.bytes <= max as u64),
        "history resource exceeds byte budget"
    );
    Ok(Some(
        resources
            .read(
                reference.to_resource_reference()?,
                tokio_util::sync::CancellationToken::new(),
            )
            .await?
            .to_vec(),
    ))
}

pub(crate) async fn observed_event(
    (reference, captures): (&ResourceReference, &[&ProcessCaptureRepair]),
    thread_run: &str,
    call: &str,
    turn: Option<&str>,
    effect: u64,
    at: i64,
    resources: &FileResourceStore,
) -> Result<HistoryEvent> {
    let mut event = HistoryEvent::new(
        format!(
            "resource:{thread_run}:{effect}:{}:{call}:{}",
            call.len(),
            reference.id()
        ),
        HistoryEventKind::RetainedResourceRecorded,
        HistoryTimelineRole::Hidden,
        at,
    );
    event.run_id = Some(thread_run.into());
    event.entity_id = Some(reference.id().into());
    event.call_id = Some(call.into());
    event.turn_id = turn.map(str::to_owned);
    let payload = OpaquePayload::new(
        "pl.studio.retained-tool-resource",
        1,
        serde_json::to_string(reference)?,
    )?;
    let mut fields = serde_json::Map::new();
    fields.insert(
        "resource".into(),
        serde_json::to_value(store_json(resources, serde_json::to_vec(&payload)?).await?)?,
    );
    if !captures.is_empty() {
        fields.insert(
            "captureRepair".into(),
            serde_json::to_value(store_json(resources, serde_json::to_vec(captures)?).await?)?,
        );
    }
    event.payload_schema = "anywork.business/1".into();
    event.payload_json = serde_json::to_string(&BusinessFactEnvelope {
        fact_type: "retained_resource".into(),
        data: None,
        fields,
    })?;
    Ok(event)
}

async fn read_reference(
    resources: &FileResourceStore,
    event: &HistoryEventRecord,
) -> Result<ResourceReference> {
    let payload: Value = serde_json::from_str(&event.payload_json)?;
    let bytes = read_material(resources, &payload["resource"], Some(64 * 1024))
        .await?
        .context("resource fact has no material")?;
    let payload: OpaquePayload = serde_json::from_slice(&bytes)?;
    ensure!(
        payload.format() == "pl.studio.retained-tool-resource" && payload.version() == 1,
        "unsupported resource producer fact"
    );
    let reference: ResourceReference = serde_json::from_str(payload.content())?;
    reference.validate()?;
    ensure!(
        event.entity_id.as_deref() == Some(reference.id()),
        "resource fact identity differs"
    );
    Ok(reference)
}

pub(crate) async fn read_capture_repair(
    reader: &HistoryReader,
    resources: &FileResourceStore,
    call_id: &str,
    stream: ProcessCaptureStream,
) -> Result<Option<ProcessCaptureRepair>> {
    let query = HistoryEventsQuery::Call {
        call_id: call_id.into(),
    };
    let mut cursor = None;
    let mut found = None;
    loop {
        let page = reader
            .events_page(
                query.clone(),
                None,
                cursor,
                HistoryDemand {
                    max_rows: 128,
                    max_bytes: 1024 * 1024,
                },
            )
            .await?;
        for event in page.entries {
            if event.kind != HistoryEventKind::RetainedResourceRecorded {
                continue;
            }
            let payload: Value = serde_json::from_str(&event.payload_json)?;
            let Some(bytes) =
                read_material(resources, &payload["captureRepair"], Some(64 * 1024)).await?
            else {
                continue;
            };
            ensure!(
                event.payload_schema == "anywork.business/1"
                    && payload["type"] == "retained_resource",
                "capture proof is not on a retained resource fact"
            );
            let reference = read_reference(resources, &event).await?;
            for repair in serde_json::from_slice::<Vec<ProcessCaptureRepair>>(&bytes)? {
                ensure!(
                    event.call_id.as_deref() == Some(call_id)
                        && repair.call_id == call_id
                        && same_archived_bytes(&repair.reference, &reference),
                    "capture proof differs from its retained resource fact"
                );
                if repair.stream != stream {
                    continue;
                }
                ensure!(
                    found.as_ref().is_none_or(|previous| previous == &repair),
                    "committed process capture proofs disagree for call {call_id:?}, fd {}",
                    stream.fd()
                );
                found = Some(repair);
            }
        }
        let Some(next) = page.next else {
            return Ok(found);
        };
        cursor = Some(next);
    }
}

pub(crate) async fn read(
    reader: &HistoryReader,
    resources: &crate::resource_store::FileResourceStore,
    id: &str,
) -> Result<Vec<u8>> {
    let mut cursor = None;
    let mut reference = None;
    loop {
        let page = reader
            .events_page(
                HistoryEventsQuery::Entity {
                    entity_id: id.into(),
                },
                None,
                cursor,
                HistoryDemand {
                    max_rows: 128,
                    max_bytes: 64 * 1024,
                },
            )
            .await?;
        for event in page.entries {
            let value = read_reference(resources, &event).await?;
            ensure!(value.id() == id, "resource fact identity differs");
            if let Some(old) = &reference {
                ensure!(
                    same_archived_bytes(old, &value),
                    "resource ownership facts conflict"
                );
            } else {
                reference = Some(value);
            }
        }
        let Some(next) = page.next else {
            break;
        };
        cursor = Some(next);
    }
    let reference = reference.context("Thread has no original proof for this archived resource")?;
    Ok(resources
        .read(reference, tokio_util::sync::CancellationToken::new())
        .await?
        .to_vec())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::history::{HistoryLimits, HistoryStore};
    use std::sync::Arc;

    #[tokio::test]
    async fn archived_resource_cold_read_accepts_old_media_aliases_and_rejects_conflicts()
    -> Result<()> {
        const BYTES: &[u8] = b"# archived\n";
        let directory = tempfile::tempdir()?;
        let resources = FileResourceStore::new(directory.path().join("resources"));
        let text = resources
            .retain_bytes(Arc::from(BYTES), "text/plain")
            .await?;
        let markdown = resources
            .retain_bytes(Arc::from(BYTES), "text/markdown")
            .await?;
        for (name, second, succeeds) in [
            ("media-alias", markdown, true),
            (
                "length",
                ResourceReference::new(
                    text.id().into(),
                    text.content_digest().into(),
                    text.byte_len() + 1,
                    "text/plain".into(),
                )?,
                false,
            ),
            (
                "digest",
                ResourceReference::new(
                    text.id().into(),
                    any_agent::context::content_hash(b"different"),
                    text.byte_len(),
                    "text/plain".into(),
                )?,
                false,
            ),
        ] {
            let path = directory.path().join(format!("{name}.sqlite"));
            let limits = HistoryLimits::default();
            let history = HistoryStore::open(&path, name, limits).await?;
            // Separate calls/effects were accepted by the old writer and keep their original facts.
            history
                .accept_batch(&[
                    observed_event((&text, &[]), "run", "first", None, 1, 1, &resources).await?,
                    observed_event((&second, &[]), "run", "second", None, 2, 2, &resources).await?,
                ])
                .await?;
            history.close().await?;
            let reader = HistoryStore::open_reader(&path, name, HistoryLimits::default()).await?;
            let readback = read(&reader, &resources, text.id()).await;
            reader.close().await;
            if succeeds {
                assert_eq!(readback?, BYTES);
            } else {
                let error = readback.expect_err(name);
                assert!(
                    error
                        .to_string()
                        .contains("resource ownership facts conflict"),
                    "{name}: {error:#}"
                );
            }
        }
        Ok(())
    }
}

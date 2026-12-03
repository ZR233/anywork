//! Exact archived-resource ownership over the History entity index.
use crate::history::{
    HistoryBodyRole, HistoryDemand, HistoryEvent, HistoryEventKind, HistoryEventRecord,
    HistoryEventsQuery, HistoryReader, HistoryTimelineRole, PendingBody,
    body::BusinessFactEnvelope, pack_bodies, read_event_body_bytes,
};
use any_agent::{
    context::{OpaquePayload, ResourceReader, ResourceReference},
    thread::cold::{ProcessCaptureRepair, ProcessCaptureStream},
};
use anyhow::{Context, Result, ensure};

pub(crate) fn observed_event(
    (reference, captures): (&ResourceReference, &[&ProcessCaptureRepair]),
    thread_run: &str,
    call: &str,
    turn: Option<&str>,
    effect: u64,
    at: i64,
    database_id: &str,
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
    let mut bodies = vec![PendingBody::new(
        "resource",
        HistoryBodyRole::CanonicalPayload,
        Some("application/json".into()),
        serde_json::to_vec(&payload)?,
    )];
    if !captures.is_empty() {
        bodies.push(PendingBody::new(
            "native.process-capture-repair.v1",
            HistoryBodyRole::Other {
                name: "native_process_capture_repair".into(),
            },
            Some("application/json".into()),
            serde_json::to_vec(captures)?,
        ));
    }
    let manifest = pack_bodies(&mut event, bodies, database_id)?;
    event.payload_schema = "anywork.business/1".into();
    event.payload_json = serde_json::to_string(&BusinessFactEnvelope {
        fact_type: "retained_resource".into(),
        data: None,
        bodies: manifest,
    })?;
    Ok(event)
}

async fn read_reference(
    reader: &HistoryReader,
    event: &HistoryEventRecord,
) -> Result<ResourceReference> {
    let bytes = read_event_body_bytes(reader, event, "resource", None)
        .await?
        .context("resource fact has no body")?;
    let payload: OpaquePayload = serde_json::from_slice(&bytes)?;
    ensure!(
        payload.format() == "pl.studio.retained-tool-resource" && payload.version() == 1,
        "unsupported resource producer fact"
    );
    let reference: ResourceReference = serde_json::from_str(payload.content())?;
    ensure!(
        event.entity_id.as_deref() == Some(reference.id()),
        "resource fact identity differs"
    );
    Ok(reference)
}

pub(crate) async fn read_capture_repair(
    reader: &HistoryReader,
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
            let Some(bytes) = read_event_body_bytes(
                reader,
                &event,
                "native.process-capture-repair.v1",
                Some(64 * 1024),
            )
            .await?
            else {
                continue;
            };
            let envelope: BusinessFactEnvelope = serde_json::from_str(&event.payload_json)?;
            ensure!(
                event.payload_schema == "anywork.business/1"
                    && envelope.fact_type == "retained_resource",
                "capture proof is not on a retained resource fact"
            );
            for key in ["resource", "native.process-capture-repair.v1"] {
                let mut entries = envelope.bodies.iter().filter(|entry| entry.key == key);
                let entry = entries.next().context("capture fact is missing a body")?;
                ensure!(
                    entries.next().is_none()
                        && entry.reference.as_ref().is_none_or(|reference| {
                            reference.owner_event_id == event.event_id && reference.body_key == key
                        }),
                    "capture fact has duplicate or foreign bodies"
                );
            }
            let reference = read_reference(reader, &event).await?;
            for repair in serde_json::from_slice::<Vec<ProcessCaptureRepair>>(&bytes)? {
                ensure!(
                    event.call_id.as_deref() == Some(call_id)
                        && repair.call_id == call_id
                        && repair.reference == reference,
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
            let value = read_reference(reader, &event).await?;
            ensure!(value.id() == id, "resource fact identity differs");
            if let Some(old) = &reference {
                ensure!(old == &value, "resource ownership facts conflict");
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

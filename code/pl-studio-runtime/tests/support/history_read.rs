use anyhow::{Context, Result, ensure};
use pl_studio_runtime::{
    ChatScope,
    history::{HistoryDemand, HistoryEventsQuery, HistoryReader, decode_event_envelope},
};
use std::collections::HashSet;

pub(crate) async fn original_bodies(
    runtime: &pl_studio_runtime::StudioRuntime,
    thread: &str,
    envelope: &pl_studio_runtime::history::EventPayloadEnvelope,
) -> Result<Vec<(String, Vec<u8>)>> {
    let mut bodies = Vec::new();
    let fields = envelope
        .fields
        .get("content")
        .and_then(serde_json::Value::as_object);
    for (key, material) in envelope
        .fields
        .get("text")
        .map(|text| ("text", text))
        .into_iter()
        .chain(fields.into_iter().flatten().filter_map(|(key, value)| {
            (key.starts_with("part.") && (value.is_string() || value.get("resourceId").is_some()))
                .then_some((key.as_str(), value))
        }))
    {
        let bytes = crate::support::public_event_material(runtime, thread, material)
            .await?
            .context("output material")?;
        bodies.push((key.to_owned(), bytes));
    }
    Ok(bodies)
}

#[derive(Debug, PartialEq, Eq)]
pub(crate) struct OutputOriginal {
    pub(crate) event_id: String,
    pub(crate) payload: Vec<u8>,
    pub(crate) bodies: Vec<(String, Vec<u8>)>,
}

#[derive(Debug, Default, PartialEq, Eq)]
pub(crate) struct PublicHistory {
    pub(crate) outputs: Vec<OutputOriginal>,
    pub(crate) recoveries: Vec<(pl_studio_runtime::ModelRecoveryNotice, OutputOriginal)>,
}

pub(crate) async fn connection_boundaries(
    reader: &HistoryReader,
) -> Result<Vec<(String, Option<String>, serde_json::Value)>> {
    let mut events = Vec::new();
    let mut cursor = None;
    let demand = HistoryDemand {
        max_rows: 128,
        max_bytes: 1024 * 1024,
    };
    loop {
        let page = reader.timeline_page(None, cursor.take(), demand).await?;
        for entry in page.entries {
            let record = entry.event;
            if matches!(
                record.kind,
                pl_studio_runtime::history::HistoryEventKind::ConnectionDisconnected
                    | pl_studio_runtime::history::HistoryEventKind::ConnectionReconnected
            ) {
                ensure!(
                    record.original.is_none(),
                    "connection boundary must not be indexed as Original"
                );
                let envelope = decode_event_envelope(&record)?;
                events.push((record.event_id, record.entity_id, envelope.data));
            }
        }
        if page.next.is_none() {
            break;
        }
        cursor = page.next;
    }
    Ok(events)
}

pub(crate) async fn public_history(
    runtime: &pl_studio_runtime::StudioRuntime,
    thread: &str,
    reader: &HistoryReader,
) -> Result<PublicHistory> {
    let demand = HistoryDemand {
        max_rows: 128,
        max_bytes: 1024 * 1024,
    };
    let mut cursor = None;
    let mut result = PublicHistory::default();
    let mut identities = HashSet::new();
    loop {
        let page = reader
            .events_page(
                HistoryEventsQuery::Originals {
                    scope: ChatScope::conversation(None),
                },
                None,
                cursor.clone(),
                demand,
            )
            .await?;
        for event in page.entries {
            ensure!(
                identities.insert(event.event_id.clone()),
                "History repeated an original identity"
            );
            if event.payload_schema != pl_studio_runtime::history::EVENT_SCHEMA {
                continue;
            }
            let envelope = decode_event_envelope(&event)?;
            ensure!(envelope.contract == pl_studio_runtime::history::EVENT_SCHEMA);
            let payload = event.payload_json.as_bytes().to_vec();
            let output = envelope.item_type == "thinking"
                || (envelope.item_type == "text"
                    && matches!(
                        envelope.data["channel"].as_str(),
                        Some("final" | "commentary")
                    ));
            if !output {
                continue;
            }
            let bodies = original_bodies(runtime, thread, &envelope).await?;
            ensure!(
                !bodies.is_empty(),
                "public output omitted its original body"
            );
            if let Some(notice) = envelope.data.get("modelRecovery") {
                result.recoveries.push((
                    serde_json::from_value(notice.clone())?,
                    OutputOriginal {
                        event_id: event.event_id,
                        payload,
                        bodies,
                    },
                ));
                continue;
            }
            for (key, bytes) in &bodies {
                let (parts, remainder) = bytes.as_chunks::<2>();
                ensure!(
                    remainder.is_empty() && parts.iter().all(|part| part == b" a"),
                    "public body differs from provider output: key={key}"
                );
            }
            result.outputs.push(OutputOriginal {
                event_id: event.event_id,
                payload,
                bodies,
            });
        }
        let Some(next) = page.next else {
            break;
        };
        ensure!(
            cursor.as_ref() != Some(&next),
            "event cursor did not advance"
        );
        cursor = Some(next);
    }
    Ok(result)
}

pub(crate) fn output_shape(history: &PublicHistory) -> (usize, u64) {
    (
        history.outputs.len(),
        history
            .outputs
            .iter()
            .flat_map(|output| output.bodies.iter())
            .map(|(_, bytes)| bytes.len() as u64)
            .sum(),
    )
}

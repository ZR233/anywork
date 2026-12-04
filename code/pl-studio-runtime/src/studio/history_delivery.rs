//! Immutable delivery originals. Query positions belong to History, never to Current admission.
use crate::history::{
    HistoryBodyRole, HistoryDemand, HistoryError, HistoryEvent, HistoryEventKind,
    HistoryEventRecord, HistoryEventsQuery, HistoryReader, HistorySource, HistoryStore,
    HistoryTimelineRole, PendingBody, body::BusinessFactEnvelope, pack_bodies,
    read_event_body_bytes,
};
use any_agent::{
    context::OpaquePayload,
    thread::{
        current::RuntimeEpoch,
        inbox::{InboxRecord, ThreadMessage},
    },
};
use anyhow::{Context, Result, ensure};

pub(crate) fn source(thread_id: &str, kind: &str) -> HistorySource {
    HistorySource::Operation {
        operation_id: format!("studio.{kind}:{thread_id}"),
    }
}

const INBOX_KIND: &str = "inbox_message_received";
const INBOX_BODY: &str = "inbox_record";

fn inbox_id(epoch: RuntimeEpoch, sequence: u64) -> String {
    format!("inbox:{epoch}:{sequence}")
}

pub(crate) fn inbox_event(
    history: &HistoryStore,
    epoch: RuntimeEpoch,
    record: &InboxRecord,
    recorded_at: i64,
) -> Result<HistoryEvent> {
    let mut event = HistoryEvent::new(
        inbox_id(epoch, record.sequence),
        HistoryEventKind::InboxMessageReceived,
        HistoryTimelineRole::Hidden,
        recorded_at,
    );
    event.run_id = Some(epoch.to_string());
    event.message_id = Some(record.message.id.clone());
    event.source = Some(source(history.thread_id(), INBOX_KIND));
    let bodies = pack_bodies(
        &mut event,
        vec![PendingBody::new(
            INBOX_BODY,
            HistoryBodyRole::CanonicalPayload,
            Some("application/json".into()),
            serde_json::to_vec(record)?,
        )],
        history.database_id(),
    )?;
    event.payload_schema = "anywork.business/1".into();
    event.payload_json = serde_json::to_string(&BusinessFactEnvelope {
        fact_type: INBOX_KIND.into(),
        data: None,
        bodies,
    })?;
    Ok(event)
}

pub(crate) async fn read_inbox(
    reader: &HistoryReader,
    thread: &str,
    epoch: RuntimeEpoch,
    sequence: u64,
) -> Result<Option<InboxRecord>> {
    let event = match reader
        .read_event(inbox_id(epoch, sequence), HistoryDemand::default())
        .await
    {
        Ok(event) => event,
        Err(HistoryError::NotFound(_)) => return Ok(None),
        Err(error) => return Err(error.into()),
    };
    let expected_epoch = epoch.to_string();
    ensure!(
        event.kind == HistoryEventKind::InboxMessageReceived
            && event.run_id.as_deref() == Some(expected_epoch.as_str())
            && event.source == Some(source(thread, INBOX_KIND)),
        "Inbox original does not match its Thread and runtime epoch"
    );
    let bytes = read_event_body_bytes(reader, &event, INBOX_BODY, None)
        .await?
        .context("Inbox original has no body")?;
    let record: InboxRecord = serde_json::from_slice(&bytes)?;
    ensure!(
        record.sequence == sequence
            && event.message_id.as_deref() == Some(record.message.id.as_str()),
        "Inbox original does not match its admission identity"
    );
    Ok(Some(record))
}

fn manifest_byte_length(event: &HistoryEventRecord) -> Option<u64> {
    let value: serde_json::Value = serde_json::from_str(&event.payload_json).ok()?;
    let bodies = value.get("bodies")?.as_array()?;
    let entry = bodies
        .iter()
        .find(|item| item.get("key").and_then(serde_json::Value::as_str) == Some("business_fact"))
        .or_else(|| bodies.first())?;
    entry.get("byteLength").and_then(serde_json::Value::as_u64)
}

async fn decode<T: serde::de::DeserializeOwned>(
    reader: &HistoryReader,
    record: &HistoryEventRecord,
    format: &str,
    max_bytes: usize,
) -> Result<(T, usize)> {
    let bytes = read_event_body_bytes(reader, record, "business_fact", Some(max_bytes))
        .await?
        .context("delivery original has no body")?;
    let len = bytes.len();
    let payload: OpaquePayload = serde_json::from_slice(&bytes)?;
    ensure!(
        payload.format() == format && payload.version() == 1,
        "unsupported delivery producer contract"
    );
    Ok((serde_json::from_str(payload.content())?, len))
}

#[derive(serde::Deserialize)]
#[serde(rename_all = "camelCase")]
struct ReportIdentity {
    child_id: String,
    commit_sequence: u64,
}

pub(crate) struct Report {
    pub event_seq: u64,
    pub message: ThreadMessage,
}

/// A bounded page of one Thread's actual parent-report producer facts.
pub(crate) async fn reports(
    reader: &HistoryReader,
    thread: &str,
    after: Option<u64>,
    ascending: bool,
    budget: usize,
) -> Result<Vec<Report>> {
    let (_, events, _) = reader
        .events_window(
            HistoryEventsQuery::Source {
                source: source(thread, "parent_report"),
            },
            None,
            after,
            ascending,
            HistoryDemand {
                max_rows: if after.is_none() && !ascending {
                    1
                } else {
                    128
                },
                max_bytes: 64 * 1024,
            },
        )
        .await?;
    let mut page = Vec::new();
    let mut bytes: usize = 0;
    for event in events {
        if let Some(declared) = manifest_byte_length(&event) {
            let size =
                usize::try_from(declared).context("report size exceeds addressable memory")?;
            if bytes.checked_add(size).is_none_or(|total| total > budget) {
                ensure!(
                    !page.is_empty(),
                    "report cannot fit the requested byte budget"
                );
                break;
            }
        }
        let remaining = budget.saturating_sub(bytes);
        let max_read = if page.is_empty() { budget } else { remaining };
        let (message, size): (ThreadMessage, usize) =
            match decode(reader, &event, "pl.studio.parent-report", max_read).await {
                Ok(result) => result,
                Err(_) if !page.is_empty() && bytes.saturating_add(1) > budget => break,
                Err(error) => return Err(error),
            };
        if bytes.checked_add(size).is_none_or(|total| total > budget) {
            ensure!(
                !page.is_empty(),
                "report cannot fit the requested byte budget"
            );
            break;
        }
        ensure!(
            message.payload.format() == "pl.studio.turn-report",
            "parent report has another producer"
        );
        let identity: ReportIdentity = serde_json::from_str(message.payload.content())?;
        ensure!(
            identity.child_id == thread
                && message.id
                    == crate::studio::agent_close::terminal_report_id(
                        thread,
                        identity.commit_sequence
                    ),
            "report producer identity differs"
        );
        bytes += size;
        page.push(Report {
            event_seq: event.seq,
            message,
        });
    }
    Ok(page)
}

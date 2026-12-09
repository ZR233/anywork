//! Immutable delivery originals. Query positions belong to History, never to Current admission.
use crate::history::{
    HistoryDemand, HistoryError, HistoryEvent, HistoryEventKind, HistoryReader, HistorySource,
    HistoryStore, HistoryTimelineRole,
};
use any_agent::thread::{current::RuntimeEpoch, inbox::InboxRecord};
use anyhow::{Context, Result, ensure};
use pl_studio_storage::resource_store::FileResourceStore;

use super::{history_resources::read_material, storage::thread_writer::batch::events::store_json};
use serde_json::{Value, json};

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

pub(crate) async fn inbox_event(
    history: &HistoryStore,
    resources: &FileResourceStore,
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
    let reference = store_json(resources, serde_json::to_vec(record)?).await?;
    event.payload_schema = "anywork.business/1".into();
    event.payload_json =
        serde_json::to_string(&json!({"type": INBOX_KIND, "content": {INBOX_BODY: reference}}))?;
    Ok(event)
}

pub(crate) async fn read_inbox(
    reader: &HistoryReader,
    resources: &FileResourceStore,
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
    let payload: Value = serde_json::from_str(&event.payload_json)?;
    let bytes = read_material(resources, &payload["content"][INBOX_BODY], None)
        .await?
        .context("Inbox original has no material")?;
    let record: InboxRecord = serde_json::from_slice(&bytes)?;
    ensure!(
        record.sequence == sequence
            && event.message_id.as_deref() == Some(record.message.id.as_str()),
        "Inbox original does not match its admission identity"
    );
    Ok(Some(record))
}

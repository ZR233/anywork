//! Native task queries read the producer receipt carried by the canonical tool original.
use std::sync::Arc;

use any_agent::thread::cold::{DurableToolTask, ProcessCaptureRepair, ProcessCaptureStream};
use any_agent::thread::{ToolDelivery, task::TaskRecord};

use crate::history::{HistoryBody, HistoryBodyRole, HistoryError, HistoryReader, Result};
use serde_json::value::RawValue;

pub(crate) const BODY_KEY: &str = "native.tool-task.v2";

#[derive(serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct StoredToolTask {
    task: TaskRecord,
    delivery: ToolDelivery,
}

impl StoredToolTask {
    fn validate(&self, call_id: &str) -> Result<()> {
        let expected = match &self.delivery.outcome {
            any_agent::thread::ToolOutcome::Succeeded => {
                any_agent::thread::task::TaskStatus::Succeeded
            }
            any_agent::thread::ToolOutcome::Failed(_) => {
                any_agent::thread::task::TaskStatus::Failed
            }
            any_agent::thread::ToolOutcome::Cancelled => {
                any_agent::thread::task::TaskStatus::Cancelled
            }
            any_agent::thread::ToolOutcome::TimedOut => {
                any_agent::thread::task::TaskStatus::TimedOut
            }
            any_agent::thread::ToolOutcome::Interrupted => {
                any_agent::thread::task::TaskStatus::Interrupted
            }
        };
        if self.task.id != format!("task:{call_id}")
            || self.task.call_id != call_id
            || self.delivery.call_id != call_id
            || self.task.tool_id != self.delivery.tool_id
            || self.task.status != expected
            || self.task.invocation.as_ref().is_some_and(|invocation| {
                invocation.call_id != call_id || invocation.tool_id != self.task.tool_id
            })
        {
            return Err(HistoryError::Integrity(
                "native tool receipt identity or outcome mismatch".into(),
            ));
        }
        Ok(())
    }
}

pub(crate) fn body(task: &TaskRecord, delivery: &ToolDelivery) -> Result<HistoryBody> {
    let saved = StoredToolTask {
        task: task.clone(),
        delivery: delivery.clone(),
    };
    saved.validate(&delivery.call_id)?;
    let mut body = HistoryBody::new(
        BODY_KEY,
        HistoryBodyRole::Other {
            name: "native_tool_task".into(),
        },
        Arc::<[u8]>::from(serde_json::to_vec(&saved)?),
    );
    body.media_type = Some("application/json".into());
    Ok(body)
}

/// Converts the retired receipt envelope at the history maintenance boundary.
pub(crate) fn upgrade_v1_body(bytes: &[u8], call_id: &str) -> Result<HistoryBody> {
    #[derive(serde::Deserialize)]
    #[serde(deny_unknown_fields)]
    struct Receipt<'a> {
        task: TaskRecord,
        #[serde(borrow)]
        delivery: &'a RawValue,
    }
    let old: Receipt<'_> = serde_json::from_slice(bytes)?;
    let delivery = super::tool_result_upgrade::decode_delivery(old.delivery.get().as_bytes())?;
    StoredToolTask {
        task: old.task.clone(),
        delivery: delivery.clone(),
    }
    .validate(call_id)?;
    body(&old.task, &delivery)
}

pub(crate) async fn read_by_call(
    reader: &HistoryReader,
    call_id: &str,
) -> Result<Option<DurableToolTask>> {
    let original_id = crate::studio::thread_projection::order::tool_id(call_id);
    let Some(bytes) = reader
        .read_committed_tool_receipt(call_id.to_owned(), original_id, BODY_KEY)
        .await?
    else {
        return Ok(None);
    };
    Ok(Some(decode_original(&bytes, call_id)?))
}

fn decode_original(bytes: &[u8], call_id: &str) -> Result<DurableToolTask> {
    let saved: StoredToolTask = serde_json::from_slice(bytes)?;
    saved.validate(call_id)?;
    Ok(DurableToolTask {
        task: saved.task,
        delivery: Some(saved.delivery),
    })
}

pub(crate) async fn read(reader: &HistoryReader, id: &str) -> Result<Option<DurableToolTask>> {
    if id.is_empty() {
        return Ok(None);
    }
    let by_task = match id
        .strip_prefix("task:")
        .filter(|call_id| !call_id.is_empty())
    {
        Some(call_id) => read_by_call(reader, call_id).await?,
        None => None,
    };
    let by_exact_call = read_by_call(reader, id).await?;
    if by_task.is_some() && by_exact_call.is_some() {
        return Err(HistoryError::Integrity(
            "ambiguous task and call identities".into(),
        ));
    }
    Ok(by_task.or(by_exact_call))
}

/// Reads the exact original body in the frozen event destined for this same SQLite transaction.
pub(crate) fn read_frozen_original(
    event: &crate::history::HistoryEvent,
    call_id: &str,
) -> anyhow::Result<DurableToolTask> {
    use anyhow::{Context, ensure};
    ensure!(
        event.kind == crate::history::HistoryEventKind::ToolCompleted
            && event.call_id.as_deref() == Some(call_id),
        "frozen tool original has the wrong identity"
    );
    let envelope = crate::history::decode_event_envelope(&event.to_record())?;
    let mut bodies = envelope.bodies.iter().filter(|entry| entry.key == BODY_KEY);
    let entry = bodies
        .next()
        .context("frozen tool original lacks its receipt body")?;
    ensure!(
        bodies.next().is_none(),
        "frozen tool original has duplicate receipt bodies"
    );
    let bytes = match (&entry.inline_text, &entry.reference) {
        (Some(text), None) => text.as_bytes(),
        (None, Some(reference)) => {
            ensure!(
                reference.owner_event_id == event.event_id
                    && reference.body_key == BODY_KEY
                    && reference.byte_start == 0
                    && reference.byte_length == entry.byte_length,
                "frozen original receipt points to another body"
            );
            event
                .bodies
                .iter()
                .find(|body| body.body_id == reference.body_id && body.body_key == BODY_KEY)
                .context("frozen original receipt body is missing")?
                .bytes
                .as_ref()
        }
        _ => anyhow::bail!("invalid frozen original receipt manifest"),
    };
    ensure!(
        bytes.len() as u64 == entry.byte_length,
        "frozen original receipt has the wrong length"
    );
    Ok(decode_original(bytes, call_id)?)
}

/// Reads only committed evidence, then checks the actual immutable original again.
pub(crate) async fn read_capture_repair(
    reader: &HistoryReader,
    call_id: &str,
    stream: ProcessCaptureStream,
) -> anyhow::Result<Option<ProcessCaptureRepair>> {
    use anyhow::Context;
    let Some(repair) =
        crate::studio::history_resources::read_capture_repair(reader, call_id, stream).await?
    else {
        return Ok(None);
    };
    let original = read_by_call(reader, call_id)
        .await?
        .context("committed process capture proof has no original terminal")?;
    repair.validate_saved(&original)?;
    Ok(Some(repair))
}

//! Native task queries read the producer receipt carried by the canonical tool original.
use any_agent::thread::cold::{DurableToolTask, ProcessCaptureRepair, ProcessCaptureStream};
use any_agent::thread::{ToolDelivery, task::TaskRecord};

use crate::history::{HistoryError, HistoryReader, Result};
use crate::resource_store::{FileResourceStore, ResourceContentRef};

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

pub(crate) fn store_receipt(
    resources: &FileResourceStore,
    task: &TaskRecord,
    delivery: &ToolDelivery,
) -> anyhow::Result<ResourceContentRef> {
    let bytes = encode_receipt(task, delivery)?;
    resources
        .store_bytes_if_non_empty(&bytes, "application/json")?
        .ok_or_else(|| anyhow::anyhow!("serialized tool receipt was empty"))
}

pub(crate) fn encode_receipt(task: &TaskRecord, delivery: &ToolDelivery) -> Result<Vec<u8>> {
    let saved = StoredToolTask {
        task: task.clone(),
        delivery: delivery.clone(),
    };
    saved.validate(&delivery.call_id)?;
    Ok(serde_json::to_vec(&saved)?)
}

pub(crate) async fn read_by_call(
    reader: &HistoryReader,
    resources: &FileResourceStore,
    call_id: &str,
) -> Result<Option<DurableToolTask>> {
    let original_id = crate::studio::thread_projection::order::tool_id(call_id);
    let Some(reference) = reader
        .committed_tool_receipt_ref(call_id.to_owned(), original_id)
        .await?
    else {
        return Ok(None);
    };
    Ok(Some(read_receipt(resources, &reference, call_id).await?))
}

async fn read_receipt(
    resources: &FileResourceStore,
    reference: &ResourceContentRef,
    call_id: &str,
) -> Result<DurableToolTask> {
    use any_agent::context::ResourceReader as _;
    let reference = reference
        .to_resource_reference()
        .map_err(anyhow::Error::from)?;
    let bytes = resources
        .read(reference, tokio_util::sync::CancellationToken::new())
        .await
        .map_err(anyhow::Error::from)?;
    decode_original(&bytes, call_id)
}

fn decode_original(bytes: &[u8], call_id: &str) -> Result<DurableToolTask> {
    let saved: StoredToolTask = serde_json::from_slice(bytes)?;
    saved.validate(call_id)?;
    Ok(DurableToolTask {
        task: saved.task,
        delivery: Some(saved.delivery),
    })
}

pub(crate) async fn read(
    reader: &HistoryReader,
    resources: &FileResourceStore,
    id: &str,
) -> Result<Option<DurableToolTask>> {
    if id.is_empty() {
        return Ok(None);
    }
    let by_task = match id
        .strip_prefix("task:")
        .filter(|call_id| !call_id.is_empty())
    {
        Some(call_id) => read_by_call(reader, resources, call_id).await?,
        None => None,
    };
    let by_exact_call = read_by_call(reader, resources, id).await?;
    if by_task.is_some() && by_exact_call.is_some() {
        return Err(HistoryError::Integrity(
            "ambiguous task and call identities".into(),
        ));
    }
    Ok(by_task.or(by_exact_call))
}

/// The immutable original can be read from its already published file before SQLite commits it.
pub(crate) async fn read_frozen_original(
    event: &crate::history::HistoryEvent,
    resources: &FileResourceStore,
    call_id: &str,
) -> anyhow::Result<DurableToolTask> {
    use anyhow::{Context, ensure};
    ensure!(
        event.kind == crate::history::HistoryEventKind::ToolCompleted
            && event.call_id.as_deref() == Some(call_id),
        "frozen tool original has the wrong identity"
    );
    let envelope = crate::history::decode_event_envelope(&event.to_record())?;
    let reference = envelope
        .receipt_ref
        .context("frozen tool original lacks its receipt reference")?;
    Ok(read_receipt(resources, &reference, call_id).await?)
}

/// Reads only committed evidence, then checks the actual immutable original again.
pub(crate) async fn read_capture_repair(
    reader: &HistoryReader,
    resources: &FileResourceStore,
    call_id: &str,
    stream: ProcessCaptureStream,
) -> anyhow::Result<Option<ProcessCaptureRepair>> {
    use anyhow::Context;
    let Some(repair) =
        crate::studio::history_resources::read_capture_repair(reader, resources, call_id, stream)
            .await?
    else {
        return Ok(None);
    };
    let original = read_by_call(reader, resources, call_id)
        .await?
        .context("committed process capture proof has no original terminal")?;
    repair.validate_saved(&original)?;
    Ok(Some(repair))
}

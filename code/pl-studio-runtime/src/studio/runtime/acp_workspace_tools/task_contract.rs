//! Shared legacy ACP task-control projection.

use any_agent::thread::{cold::OutputRepair, task::TaskStatus};
use anyhow::Result;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

#[derive(Debug, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub(in crate::studio::runtime) struct TaskStatusView {
    pub task_id: String,
    pub tool_id: String,
    #[schemars(with = "String")]
    pub status: TaskStatus,
    pub cancel_requested: bool,
}

#[derive(Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(in crate::studio::runtime) struct QueryTaskInput {
    pub task_id: String,
    /// UTF-8 byte offset into the immutable complete result. Omit to read status only.
    #[serde(default)]
    pub result_cursor: Option<usize>,
}

#[derive(Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(in crate::studio::runtime) struct CancelTaskInput {
    pub task_id: String,
}

#[derive(Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(in crate::studio::runtime) struct WaitInput {
    /// Exact task IDs accepted by this ACP session. Any selected terminal task wakes the wait.
    /// An empty list waits for the timeout.
    #[serde(default)]
    pub task_ids: Vec<String>,
    /// Maximum wait in milliseconds; defaults to sixty seconds.
    #[serde(default)]
    #[schemars(range(min = 1, max = 300000))]
    pub timeout_ms: Option<u64>,
}

#[derive(Serialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub(in crate::studio::runtime) struct WaitOutput {
    pub tasks: Vec<TaskStatusView>,
    pub timed_out: bool,
}

#[derive(Serialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub(in crate::studio::runtime) struct QueryOutput {
    pub task: TaskStatusView,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub transfer_progress: Option<crate::studio::transfer::ProgressView>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub result: Option<ResultPage>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub archive_error: Option<String>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub output_repairs: Vec<RepairView>,
}

#[derive(Serialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub(in crate::studio::runtime) struct ResultPage {
    pub format: String,
    pub version: u32,
    pub content: String,
    pub total_bytes: usize,
    pub next_cursor: Option<usize>,
}

#[derive(Serialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub(in crate::studio::runtime) struct RepairView {
    call_id: String,
    reference: ResourceView,
}

#[derive(Serialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
struct ResourceView {
    id: String,
    content_digest: String,
    byte_len: u64,
    media_type: String,
}

impl From<&OutputRepair> for RepairView {
    fn from(repair: &OutputRepair) -> Self {
        Self {
            call_id: repair.call_id.clone(),
            reference: ResourceView {
                id: repair.reference.id().into(),
                content_digest: repair.reference.content_digest().into(),
                byte_len: repair.reference.byte_len(),
                media_type: repair.reference.media_type().into(),
            },
        }
    }
}

pub(in crate::studio::runtime) fn result_page(bytes: &[u8], start: usize) -> Result<ResultPage> {
    let text = std::str::from_utf8(bytes)?;
    anyhow::ensure!(
        start <= text.len() && text.is_char_boundary(start),
        "invalid UTF-8 result cursor"
    );
    let mut end = start.saturating_add(8192).min(text.len());
    while !text.is_char_boundary(end) {
        end -= 1;
    }
    Ok(ResultPage {
        format: "pl.host.tool-result".into(),
        version: 1,
        content: text[start..end].to_owned(),
        total_bytes: text.len(),
        next_cursor: (end < text.len()).then_some(end),
    })
}

//! Shared legacy ACP task-control projection.

use any_agent::thread::cold::OutputRepair;
use anyhow::Result;
use pl_agent_tool::{ToolDefinition, typed::output_schema_for};
use pl_tool::task_control::TaskStatusView;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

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

pub(in crate::studio::runtime) fn definition(
    native: ToolDefinition,
    operation: &str,
) -> Result<ToolDefinition> {
    use pl_tool::task_control::{ListTasksInput, QueryTaskInput};
    let (description, input, output) = match operation {
        "list" => (
            "List tasks accepted by this ACP session, including tasks that completed in the original call. Listing leaves their results available.",
            pl_agent_tool::typed::input_schema_for::<ListTasksInput>(),
            output_schema_for::<Vec<TaskStatusView>>(),
        ),
        "wait" => (
            "Wait for any selected ACP task to reach a terminal state, or for the timeout. Use exact task IDs. Empty taskIds waits for the timeout. The selected tasks continue when this observation is cancelled or times out. Read results with anywork_get_tool_task.",
            pl_agent_tool::typed::input_schema_for::<WaitInput>(),
            output_schema_for::<WaitOutput>(),
        ),
        "get" => (
            "Read the status and original result of an ACP task without consuming or repeating it. Omit resultCursor for status only. resultCursor=0 starts UTF-8 pages; append result.content in cursor order until nextCursor is null, then decode the joined HostResult JSON. The author value, when present, is at result.data.value; result.content holds content and is_error records failure. archiveError and outputRepairs report retention failures and subsequent repairs. This cursor does not page raw stdout/stderr files.",
            pl_agent_tool::typed::input_schema_for::<QueryTaskInput>(),
            output_schema_for::<QueryOutput>(),
        ),
        "cancel" => return Ok(native),
        _ => anyhow::bail!("unknown ACP task contract"),
    };
    Ok(ToolDefinition::json(native.name(), description, input)?.with_output_schema(output)?)
}

//! Bounded response assembly over original Program deliveries and immutable Inbox batches.
use super::*;
use any_agent::{
    context::ContextContent,
    control::task_control,
    thread::{AgentHost, ThreadError, task::TaskStatus},
    tool::{ToolOutput, opaque::ToolError},
};
use serde::Serialize;

const MAX_RESULT_BYTES: usize = 16 * 1024;
const MAX_RESPONSE_BYTES: usize = 64 * 1024;
const MAX_SUMMARY_BYTES: usize = 1024;
const MAX_TEXT_COMPAT_BYTES: usize = 2048;
const MAX_RESOURCE_REF_BYTES: usize = 2048;

#[derive(Debug, Clone, Copy, Serialize)]
#[serde(rename_all = "camelCase")]
pub(super) enum Reason {
    ConditionMet,
    ActionableEvent,
    Detached,
    ObservationDeadline,
    Idle,
    Parked,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct Response {
    pub(super) reason: Reason,
    pub(super) events: Vec<Value>,
    pub(super) cursor: String,
    pub(super) has_more: bool,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub(super) settled_targets: Vec<Value>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub(super) target_states: Vec<Value>,
    #[serde(flatten, skip_serializing_if = "Option::is_none")]
    pub(super) program: Option<Program>,
    #[serde(flatten, skip_serializing_if = "Option::is_none")]
    pub(super) park: Option<Park>,
}

#[derive(Serialize)]
pub(super) struct Program {
    pub(super) id: String,
    pub(super) status: TaskStatus,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(super) result: Option<Value>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct Park {
    pub(super) park_id: String,
    pub(super) prompt_id: String,
}

impl Response {
    pub(super) fn receipt(reason: Reason, cursor: String, id: String, status: TaskStatus) -> Self {
        Self {
            reason,
            events: Vec::new(),
            cursor,
            has_more: false,
            settled_targets: Vec::new(),
            target_states: Vec::new(),
            program: Some(Program {
                id,
                status,
                result: None,
            }),
            park: None,
        }
    }

    pub(super) fn into_output(
        self,
        mut media: Vec<ContextContent>,
    ) -> Result<ToolOutput, ToolError> {
        let data = serde_json::to_value(self).map_err(ToolError::new)?;
        let serialized = data.to_string();
        if serialized.len() > MAX_RESPONSE_BYTES - MAX_RESOURCE_REF_BYTES {
            // Never drop acknowledged events to force a response under the cap.
            return Err(ToolError::new(std::io::Error::other(
                "Host MCP observation exceeded the bounded response size",
            )));
        }
        // Mirror small replies for clients that only render MCP text. Never duplicate
        // large event bodies from structuredContent in the bounded text receipt.
        let text = if serialized.len() <= MAX_TEXT_COMPAT_BYTES {
            serialized
        } else {
            let mut receipt = json!({
                "id":data.get("id"),
                "status":data.get("status"),
                "reason":data["reason"],
                "cursor":data["cursor"],
                "hasMore":data["hasMore"],
                "parkId":data.get("parkId"),
                "eventCount":data["events"].as_array().map(Vec::len),
                "note":"Full observation in structuredContent. For Program results use anywork_task with op=read and id. For child reports pass target and reportRef to tools.read_agent_session.",
            });
            // Text-only clients need the exact reportRef even when the event body is large.
            // Keep the batch intact: a partial list could imply other targets are still running.
            let mut text = receipt.to_string();
            if let Some(targets) = data.get("settledTargets") {
                receipt["settledTargets"] = targets.clone();
                let with_targets = receipt.to_string();
                if with_targets.len() <= MAX_TEXT_COMPAT_BYTES {
                    text = with_targets;
                }
            }
            text
        };
        media.insert(0, ContextContent::Text { text: text.into() });
        Ok(ToolOutput::from_data(data, media))
    }
}

pub(super) async fn original_program_result(
    owner: &AgentHost,
    id: &str,
    status: TaskStatus,
    cancellation: CancellationToken,
) -> Result<(Option<Value>, Vec<ContextContent>), ToolError> {
    if !status.is_terminal() {
        return Ok((None, Vec::new()));
    }
    let (task, delivery) = match task_control::query_external_program(owner, id, cancellation).await
    {
        Ok(original) => original,
        Err(ThreadError::TaskNotAvailable | ThreadError::TaskNotFound { .. }) => {
            return Ok((Some(json!({"unavailable":true,"taskId":id})), Vec::new()));
        }
        Err(error) => return Err(ToolError::new(error)),
    };
    let diagnostic = task_control::task_failure(&task, delivery.as_ref());
    let Some(delivery) = delivery else {
        return Ok((
            Some(json!({"unavailable":true,"taskId":id,"diagnostic":diagnostic})),
            Vec::new(),
        ));
    };
    let (result, media) = project_original(&delivery.output, diagnostic, id)?;
    Ok((Some(result), media))
}

fn project_original(
    output: &ToolOutput,
    diagnostic: Option<pl_agent_tool::ToolDiagnostic>,
    id: &str,
) -> Result<(Value, Vec<ContextContent>), ToolError> {
    let mut remaining = MAX_RESOURCE_REF_BYTES / 2;
    let media: Vec<_> = output
        .content()
        .iter()
        .filter_map(|part| {
            let ContextContent::Resource { reference } = part else {
                return None;
            };
            // Bound the metadata that project_result may also include as JSON text.
            let bytes = serde_json::to_vec(reference).ok()?.len() + 32;
            remaining = remaining.checked_sub(bytes)?;
            Some(part.clone())
        })
        .collect();
    let mut result = json!({"truncated":false});
    let mut summary = String::new();
    if let Some(data) = output.data() {
        result["data"] = data.clone();
    } else {
        let mut text = String::new();
        for part in output.content() {
            if let ContextContent::Text { text: part } = part {
                text.push_str(part);
            }
        }
        result["text"] = json!(text);
    }
    if let Some(details) = output.details() {
        result["details"] = details.clone();
    }
    if let Some(diagnostic) = &diagnostic {
        result["diagnostic"] = serde_json::to_value(diagnostic).map_err(ToolError::new)?;
    }
    if output.content().iter().any(|part| {
        matches!(
            part,
            ContextContent::Resource { .. } | ContextContent::Media { .. }
        )
    }) || diagnostic.is_some()
    {
        result["taskId"] = json!(id);
    }
    if result.to_string().len() > MAX_RESULT_BYTES {
        for part in output.content() {
            if let ContextContent::Text { text } = part {
                append_prefix(&mut summary, text);
            }
        }
        result = json!({"truncated":true,"taskId":id,"summary":summary});
        if let Some(diagnostic) = diagnostic {
            let diagnostic = serde_json::to_value(diagnostic).map_err(ToolError::new)?;
            if diagnostic.to_string().len() <= MAX_SUMMARY_BYTES {
                result["diagnostic"] = diagnostic;
            }
        }
    }
    Ok((result, media))
}

fn append_prefix(target: &mut String, text: &str) {
    let mut end = text
        .len()
        .min(MAX_SUMMARY_BYTES.saturating_sub(target.len()));
    while !text.is_char_boundary(end) {
        end -= 1;
    }
    target.push_str(&text[..end]);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn text_only_wait_can_fetch_the_exact_child_report_after_a_large_event() -> Result<(), ToolError>
    {
        let settled = json!([{"runRef":"run-1","status":"succeeded","reportRef":"report-1"}]);
        let response = Response {
            reason: Reason::ConditionMet,
            events: vec![json!({"body":"雨".repeat(1024)})],
            cursor: "cursor-1".into(),
            has_more: false,
            settled_targets: settled.as_array().unwrap().clone(),
            target_states: Vec::new(),
            program: None,
            park: None,
        };
        let output = response.into_output(Vec::new())?;
        let [ContextContent::Text { text }] = output.content() else {
            panic!("wait must return a text receipt");
        };
        let receipt: Value = serde_json::from_str(text).unwrap();
        assert_eq!(receipt["settledTargets"], settled);
        assert_eq!(receipt["cursor"], "cursor-1");
        assert!(text.len() <= MAX_TEXT_COMPAT_BYTES);
        assert_eq!(output.data().unwrap()["settledTargets"], settled);
        assert_eq!(
            output.data().unwrap()["events"][0]["body"],
            "雨".repeat(1024)
        );
        Ok(())
    }

    #[test]
    fn original_json_is_structured_or_available_by_task_reference() -> Result<(), ToolError> {
        let (small, _) = project_original(&ToolOutput::json(json!({"n": 42})), None, "task:1")?;
        assert_eq!(small, json!({"data":{"n":42},"truncated":false}));

        // Use multibyte text across the summary boundary and escaping that inflates JSON.
        let output = ToolOutput::json(json!({"body":"雨\"\\\n".repeat(8000)}));
        let (large, _) = project_original(&output, None, "task:2")?;
        assert_eq!(large["taskId"], "task:2");
        assert_eq!(large["truncated"], true);
        assert!(large.get("data").is_none());
        assert!(large["summary"].as_str().unwrap().len() <= MAX_SUMMARY_BYTES);
        assert!(large.to_string().len() <= MAX_RESULT_BYTES);
        Ok(())
    }
}

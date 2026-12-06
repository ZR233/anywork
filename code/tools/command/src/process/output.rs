//! ProcessResult plus reliable capture metadata, from the same physical observation.
use crate::process::{CommandCaptureStream, CommandOutputSnapshot, ProcessResult};
use serde::Serialize;
use serde_json::{Value, json};

pub fn projection<R: Serialize>(
    snapshot: &CommandOutputSnapshot,
    resources: &[(CommandCaptureStream, R)],
    task_id: Option<&str>,
    requested: usize,
    execution: Option<&Value>,
    output_root: Option<&str>,
) -> Result<pl_agent_tool::ToolResult<String>, serde_json::Error> {
    let resource_for = |stream| {
        resources
            .iter()
            .find(|(kind, _)| *kind == stream)
            .map(|(_, resource)| resource)
    };
    let stdout_resource = resource_for(CommandCaptureStream::Stdout);
    let stderr_resource = resource_for(CommandCaptureStream::Stderr);
    let archived = stdout_resource.is_some() && stderr_resource.is_some();
    let domain = execution
        .and_then(|execution| execution["domain"].as_str())
        .unwrap_or("workspace");
    let mut process =
        ProcessResult::from_snapshot(task_id.unwrap_or(&snapshot.process_id), domain, snapshot);
    let reference_id = |resource: Option<&R>| -> Result<Option<String>, serde_json::Error> {
        let Some(resource) = resource else {
            return Ok(None);
        };
        let value = serde_json::to_value(resource)?;
        Ok(value
            .as_str()
            .or_else(|| value["resourceId"].as_str())
            .map(str::to_owned))
    };
    process.stdout_ref = reference_id(stdout_resource)?;
    process.stderr_ref = reference_id(stderr_resource)?;
    let stream = |kind: CommandCaptureStream| {
        let (body, marker, lossy) = match kind {
            CommandCaptureStream::Stdout => (
                &snapshot.stdout,
                &snapshot.stdout_omission_marker,
                snapshot.stdout_text_lossy,
            ),
            CommandCaptureStream::Stderr => (
                &snapshot.stderr,
                &snapshot.stderr_omission_marker,
                snapshot.stderr_text_lossy,
            ),
        };
        let original_bytes = body.original_length.max(
            snapshot
                .confirmed_bytes(kind)
                .and_then(|bytes| usize::try_from(bytes).ok())
                .unwrap_or(0),
        );
        let displayed = body.content.len();
        let marker_bytes = marker.as_ref().map_or(0, |range| {
            range.end.min(displayed).saturating_sub(range.start)
        });
        let truncated = body.was_truncated || original_bytes > body.original_length;
        json!({
            "originalBytes": original_bytes, "displayedBytes": displayed,
            "omittedBytes": if lossy && truncated { None } else { Some(original_bytes.saturating_sub(displayed.saturating_sub(marker_bytes))) },
            "textLossy": lossy, "wasTruncated": truncated,
        })
    };
    let stdout = stream(CommandCaptureStream::Stdout);
    let stderr = stream(CommandCaptureStream::Stderr);
    process.stdout_truncated = stdout["wasTruncated"].as_bool().unwrap_or(false);
    process.stderr_truncated = stderr["wasTruncated"].as_bool().unwrap_or(false);
    let data = serde_json::to_value(&process)?;
    let mut details = json!({
        "command": {
            "state": snapshot.state,
            "exitCode": snapshot.exit_code,
            "signal": snapshot.signal,
            "outputFailure": snapshot.output_failure,
            "stdout": stdout, "stderr": stderr,
            "captureFile": snapshot.capture_file,
            "stderrCaptureFile": snapshot.stderr_capture_file,
            "stdoutFile": snapshot.output_file,
            "stderrFile": snapshot.stderr_output_file,
            "outputRoot": output_root,
            "confirmedBytes": snapshot.capture.as_ref().and_then(|capture| capture.confirmed_total()),
            "stdoutConfirmedBytes": snapshot.confirmed_bytes(CommandCaptureStream::Stdout),
            "stderrConfirmedBytes": snapshot.confirmed_bytes(CommandCaptureStream::Stderr),
            "capture": snapshot.capture,
            "captureStatus": if !snapshot.state.is_final() { "inProgress" }
                else if snapshot.output_failure.is_some() { "partial" }
                else if snapshot.capture.as_ref().is_some_and(|capture| capture.complete()) { "complete" }
                else { "unknown" },
            "archiveStatus": if archived { "retained" } else if snapshot.state.is_final() { "failed" } else { "pending" },
            "stdoutResource": stdout_resource, "stderrResource": stderr_resource,
            "requestedBodyBytes": requested,
            "effectiveBodyBytes": requested.min(super::MAX_MODEL_BODY_BYTES).min(
                snapshot.model_output_bytes_cap.and_then(|bytes| usize::try_from(bytes).ok()).unwrap_or(usize::MAX)),
        },
    });
    if let Some(execution) = execution {
        details["execution"] = execution.clone();
    }
    let content = vec![serde_json::to_string(&data)?];
    Ok(pl_agent_tool::ToolResult::from_data(data, content).with_details(details))
}

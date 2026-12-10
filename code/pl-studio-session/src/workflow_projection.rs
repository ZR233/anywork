//! Read-side contract for the frozen workflow extension.
use any_agent::{context::OpaquePayload, tool::opaque::ToolError};
use pl_protocol::PureError;
use pl_studio_protocol::workflow_types::WorkflowSessionState;

pub const WORKFLOW_EXTENSION: &str = "studio.workflow";
pub const FORMAT: &str = "pl.studio.workflow";

#[derive(Debug, thiserror::Error)]
#[error("unsupported workflow payload {format} version {version}")]
struct UnsupportedWorkflowPayload {
    format: String,
    version: u32,
}

pub const MAX_WORKFLOW_STATE_BYTES: usize = 256 * 1024;

pub fn validate_session_state_size(state: &WorkflowSessionState) -> Result<(), PureError> {
    let bytes = serde_json::to_vec(state)?;
    if bytes.len() > MAX_WORKFLOW_STATE_BYTES {
        return Err(PureError::ConfigError(format!(
            "workflow state exceeds {MAX_WORKFLOW_STATE_BYTES} bytes"
        )));
    }
    Ok(())
}

/// Decodes an explicitly supported product format; unknown versions are never defaulted.
///
/// # Errors
/// Rejects unknown formats, invalid state JSON and excessive state size.
pub fn decode_workflow_state(payload: &OpaquePayload) -> Result<WorkflowSessionState, ToolError> {
    if payload.format() != FORMAT || payload.version() != 1 {
        return Err(ToolError::new(UnsupportedWorkflowPayload {
            format: payload.format().into(),
            version: payload.version(),
        }));
    }
    let state = serde_json::from_str(payload.content()).map_err(ToolError::new)?;
    validate_session_state_size(&state).map_err(ToolError::new)?;
    Ok(state)
}

//! Validation of frozen Plan extension and confirmation facts shared by tools and Session.
use crate::AGENT_SESSION_PLAN_CONFIRMATION_QUESTION_ID;
use any_agent::{context::OpaquePayload, tool::opaque::ToolError};
use pl_protocol::PureError;
use pl_studio_protocol::plan_types::{
    AgentSessionPlanState, PLAN_PAYLOAD_FORMAT as FORMAT, PLAN_PAYLOAD_VERSION,
};
use pl_tool_plan::{Plan, PlanState};

#[derive(Debug, thiserror::Error)]
#[error("unsupported plan payload {format} version {version}")]
struct UnsupportedPlanPayload {
    format: String,
    version: u32,
}

pub const MAX_PLAN_SESSION_STATE_BYTES: usize = 128 * 1024;

/// Validates domain invariants and persisted byte limit of a `Studio` Plan state wrapper.
///
/// Note: Child agents, ACP agents, and non-interactive sessions can validly enter
/// `PlanState::AwaitingConfirmation` without a pending Native GUI `InteractionRequest`
/// (`pending_interaction_id == None`). Only non-`AwaitingConfirmation` states must never
/// retain a stale `pending_interaction_id`.
pub fn validate_session_state_size(state: &AgentSessionPlanState) -> Result<(), PureError> {
    Plan::from_record(state.plan.clone())
        .map_err(|error| PureError::ConfigError(error.to_string()))?;
    if state.plan.state != PlanState::AwaitingConfirmation && state.pending_interaction_id.is_some()
    {
        return Err(PureError::ConfigError(
            "non-awaiting Plan state cannot retain a pendingInteractionId".into(),
        ));
    }
    let bytes = serde_json::to_vec(state)?.len();
    if bytes > MAX_PLAN_SESSION_STATE_BYTES {
        return Err(PureError::ConfigError(format!(
            "AgentSession Plan state exceeds {MAX_PLAN_SESSION_STATE_BYTES} bytes"
        )));
    }
    Ok(())
}

/// Interprets the standard plan confirmation answer from GUI / Bot Interaction resolution.
///
/// # Errors
/// Rejects missing answers or answers with no confirmation decision.
pub fn confirmation_decision(
    resolution: &crate::UserInputResolution,
) -> Result<AgentSessionPlanConfirmationDecision, String> {
    let answer = resolution
        .answers
        .get(AGENT_SESSION_PLAN_CONFIRMATION_QUESTION_ID)
        .ok_or_else(|| {
            format!(
                "Plan confirmation answer `{AGENT_SESSION_PLAN_CONFIRMATION_QUESTION_ID}` is missing"
            )
        })?;
    let approved = answer.answers.iter().any(|value| value == "Approve");
    let revision = answer.answers.iter().any(|value| value == "Revise");
    if approved && revision {
        return Err("Plan confirmation cannot select both Approve and Revise".to_string());
    }
    if approved {
        return Ok(AgentSessionPlanConfirmationDecision::Approve);
    }
    let feedback = answer
        .answers
        .iter()
        .filter(|value| value.as_str() != "Revise")
        .map(|value| value.trim())
        .filter(|value| !value.is_empty())
        .collect::<Vec<_>>()
        .join("\n");
    if revision || !feedback.is_empty() {
        return Ok(AgentSessionPlanConfirmationDecision::RequestRevision { feedback });
    }
    Err("Plan confirmation must select Approve, Revise, or provide revision feedback".to_string())
}

/// Decodes the current `pl.studio.plan` payload.
///
/// Version 1, including the pre-unification shape, is accepted only at the explicit Current maintenance boundary.
///
/// # Errors
/// Rejects unknown payload formats, obsolete versions, corrupt plan state, and excessive content.
pub fn decode_plan_state(payload: &OpaquePayload) -> Result<AgentSessionPlanState, ToolError> {
    if payload.format() != FORMAT || payload.version() != PLAN_PAYLOAD_VERSION {
        return Err(ToolError::new(UnsupportedPlanPayload {
            format: payload.format().into(),
            version: payload.version(),
        }));
    }
    let state = serde_json::from_str(payload.content()).map_err(ToolError::new)?;
    validate_session_state_size(&state).map_err(ToolError::new)?;
    Ok(state)
}

/// Confirmation decision produced when resolving a pending Plan confirmation dialog.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AgentSessionPlanConfirmationDecision {
    Approve,
    RequestRevision { feedback: String },
}

//! Current Plan facts projected for the model by Studio.
use super::PLAN_CONTEXT_SECTION_ID;
use crate::plan_tool::AgentSessionPlanState;
use crate::plan_tool::state::Plan;
use crate::{ContextSectionId, ModelContextSectionSnapshot, PureError};
use any_agent::context::content_hash as canonical_content_hash;

#[derive(serde::Serialize)]
#[serde(rename_all = "camelCase")]
struct ContextPlanDocument<'a> {
    version: u64,
    content_hash: &'a str,
    markdown: &'a str,
}

#[derive(serde::Serialize)]
#[serde(rename_all = "camelCase")]
struct ContextPlan<'a> {
    revision: u64,
    state: pl_tool_plan::PlanState,
    document: Option<ContextPlanDocument<'a>>,
    pending_interaction_id: Option<&'a str>,
    last_revision_feedback: Option<&'a str>,
    allowed_transitions: &'a [pl_tool_plan::PlanTransitionRule],
    all_states: &'a [pl_tool_plan::PlanState],
    constraint: &'static str,
}

/// Derives a complete canonical Plan snapshot for the model; deduplicated per session facts layer.
///
/// # Errors
/// Rejects invalid Plan state or a failed context encoding.
pub fn plan_model_context_section(
    state: &AgentSessionPlanState,
) -> Result<ModelContextSectionSnapshot, PureError> {
    let plan = Plan::from_record(state.plan.clone())
        .map_err(|error| PureError::ConfigError(error.to_string()))?;
    let snapshot = plan.snapshot();
    let document = snapshot
        .document
        .as_ref()
        .map(|document| ContextPlanDocument {
            version: document.revision,
            content_hash: &document.hash,
            markdown: &document.content,
        });
    let content = serde_json::to_string_pretty(&ContextPlan {
        revision: snapshot.revision,
        state: snapshot.state,
        document,
        pending_interaction_id: state.pending_interaction_id.as_deref(),
        last_revision_feedback: snapshot.last_revision_feedback.as_deref(),
        allowed_transitions: &snapshot.allowed_transitions,
        all_states: &snapshot.all_states,
        constraint: "This agent owns its Plan. Work following an established design does not require a Plan unless requested. When design changes or user instructions require approval, a draft or awaitingConfirmation state is not approval; wait for the actual user decision before dependent implementation. Approval applies only to the user-approved document, task and scope; it survives compaction and restart but is not authorization for a new task or a new design change. Never repeat approval already granted for the same scope.",
    })?;
    Ok(ModelContextSectionSnapshot {
        id: ContextSectionId::new(PLAN_CONTEXT_SECTION_ID)
            .map_err(|error| PureError::ConfigError(error.to_string()))?,
        title: "AgentSession Plan State".to_string(),
        content_hash: canonical_content_hash(content.as_bytes()),
        content,
    })
}

//! Per-agent Plan state machine validation, confirmation interpretation, and options.

pub use pl_tool_plan::{Plan, PlanValidationError};

use crate::MessagePresentation;
use crate::plan_tool::{PlanActor, PlanState};

pub use pl_studio_session::plan_projection::MAX_PLAN_SESSION_STATE_BYTES;

pub use pl_studio_session::plan_projection::AgentSessionPlanConfirmationDecision;

/// Per-agent options controlling confirmation dialog emission.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AgentSessionPlanOptions {
    submitted_plan_presentation: MessagePresentation,
    allow_confirmation_interaction: bool,
}

impl Default for AgentSessionPlanOptions {
    fn default() -> Self {
        Self {
            submitted_plan_presentation: MessagePresentation::Hidden,
            allow_confirmation_interaction: false,
        }
    }
}

impl AgentSessionPlanOptions {
    #[must_use]
    pub const fn with_submitted_plan_presentation(
        mut self,
        presentation: MessagePresentation,
    ) -> Self {
        self.submitted_plan_presentation = presentation;
        self
    }

    #[must_use]
    pub const fn submitted_plan_presentation(&self) -> MessagePresentation {
        self.submitted_plan_presentation
    }

    #[must_use]
    pub const fn with_confirmation_interaction(mut self, enabled: bool) -> Self {
        self.allow_confirmation_interaction = enabled;
        self
    }

    #[must_use]
    pub const fn allow_confirmation_interaction(&self) -> bool {
        self.allow_confirmation_interaction
    }
}

pub use pl_studio_session::plan_projection::{confirmation_decision, validate_session_state_size};

pub(crate) fn user_resolution_command(
    decision: AgentSessionPlanConfirmationDecision,
    expected_revision: u64,
    operation_id: String,
    argument_hash: String,
    now_secs: i64,
) -> pl_tool_plan::PlanTransitionCommand {
    let (target_state, reason, feedback) = match decision {
        AgentSessionPlanConfirmationDecision::Approve => (
            PlanState::Approved,
            Some("User approved the current Plan.".to_string()),
            None,
        ),
        AgentSessionPlanConfirmationDecision::RequestRevision { feedback } => {
            let trimmed = feedback.trim().to_string();
            let reason = if trimmed.is_empty() {
                "User requested a revised Plan.".to_string()
            } else {
                format!("User requested a revised Plan: {trimmed}")
            };
            (
                PlanState::RevisionRequested,
                Some(reason),
                (!trimmed.is_empty()).then_some(trimmed),
            )
        }
    };
    pl_tool_plan::PlanTransitionCommand {
        target_state,
        content: None,
        feedback,
        reason,
        force: false,
        expected_revision: Some(expected_revision),
        idempotency_key: Some(operation_id),
        argument_hash: Some(argument_hash),
        actor: PlanActor::User,
        timestamp_ms: now_secs.saturating_mul(1000),
    }
}

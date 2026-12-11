//! Product Plan adapters and wire projections backed by `pl-tool-plan`.

use serde::{Deserialize, Serialize};

pub use pl_tool_plan::PlanActor;
pub use pl_tool_plan::{Plan, PlanDocument, PlanRecord, PlanSnapshot, PlanState};

use pl_tool_plan::PLAN_TRANSITION_TOOL;

pub const PLAN_EXTENSION: &str = "studio.plan";
pub const PLAN_PAYLOAD_FORMAT: &str = "pl.studio.plan";
pub const PLAN_PAYLOAD_VERSION: u32 = 2;
pub const PLAN_CONFIRMATION_FORMAT: &str = "pl.studio.plan-confirmation";

pub const TOOL_PLAN_TRANSITION: &str = PLAN_TRANSITION_TOOL;
/// Retained only for decoding historical timeline items/events created before unification.
pub const TOOL_PLAN_SUBMIT: &str = "plan_submit";

/// OpenAPI / Studio protocol alias for [`PlanState`].
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum AgentSessionPlanPhase {
    #[default]
    Drafting,
    AwaitingConfirmation,
    RevisionRequested,
    Approved,
}

impl From<PlanState> for AgentSessionPlanPhase {
    fn from(value: PlanState) -> Self {
        match value {
            PlanState::Drafting => Self::Drafting,
            PlanState::AwaitingConfirmation => Self::AwaitingConfirmation,
            PlanState::RevisionRequested => Self::RevisionRequested,
            PlanState::Approved => Self::Approved,
        }
    }
}

impl From<AgentSessionPlanPhase> for PlanState {
    fn from(value: AgentSessionPlanPhase) -> Self {
        match value {
            AgentSessionPlanPhase::Drafting => Self::Drafting,
            AgentSessionPlanPhase::AwaitingConfirmation => Self::AwaitingConfirmation,
            AgentSessionPlanPhase::RevisionRequested => Self::RevisionRequested,
            AgentSessionPlanPhase::Approved => Self::Approved,
        }
    }
}

/// Product Plan Markdown document projection matching GUI runtime expectations.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AgentSessionPlanDocument {
    pub version: u64,
    pub markdown: String,
    pub content_hash: String,
}

impl From<&PlanDocument> for AgentSessionPlanDocument {
    fn from(doc: &PlanDocument) -> Self {
        Self {
            version: doc.revision,
            markdown: doc.content.clone(),
            content_hash: doc.hash.clone(),
        }
    }
}

/// Legacy & current confirmation error result codes used by Studio Interaction resolution.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum AgentSessionPlanResultCode {
    InvalidState,
}

/// Canonical per-agent Plan hot state persisted inside `studio.plan` extension.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AgentSessionPlanState {
    pub plan: PlanRecord,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pending_interaction_id: Option<String>,
}

impl AgentSessionPlanState {
    #[must_use]
    pub fn from_plan(plan: Plan, pending_interaction_id: Option<String>) -> Self {
        Self {
            plan: plan.into_record(),
            pending_interaction_id,
        }
    }

    #[must_use]
    pub fn with_document(
        state: PlanState,
        revision: u64,
        content: impl Into<String>,
        updated_at_ms: i64,
    ) -> Self {
        let content = content.into();
        let hash = pl_tool_plan::content_hash(content.as_bytes());
        Self {
            plan: PlanRecord {
                state,
                revision,
                document: Some(PlanDocument {
                    revision,
                    content,
                    hash,
                    updated_at_ms,
                }),
                updated_at_ms,
                ..Default::default()
            },
            pending_interaction_id: None,
        }
    }

    #[must_use]
    pub fn revision(&self) -> u64 {
        self.plan.revision
    }

    #[must_use]
    pub fn phase(&self) -> AgentSessionPlanPhase {
        self.plan.state.into()
    }
}

/// Plan confirmation Interaction typed binding stored in `InteractionScope`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AgentSessionPlanConfirmationPurpose {
    pub expected_revision: u64,
    pub operation_id: String,
    pub argument_hash: String,
    pub plan_hash: String,
}

/// Thread stream lightweight Plan projection exposed to GUI.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AgentSessionPlanRuntimeSnapshot {
    pub revision: u64,
    pub state: AgentSessionPlanPhase,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub document: Option<AgentSessionPlanDocument>,
    pub updated_at: i64,
}

impl From<&AgentSessionPlanState> for AgentSessionPlanRuntimeSnapshot {
    fn from(value: &AgentSessionPlanState) -> Self {
        Self {
            revision: value.plan.revision,
            state: value.plan.state.into(),
            document: value
                .plan
                .document
                .as_ref()
                .map(AgentSessionPlanDocument::from),
            updated_at: value.plan.updated_at_ms / 1000,
        }
    }
}

impl From<&PlanSnapshot> for AgentSessionPlanRuntimeSnapshot {
    fn from(value: &PlanSnapshot) -> Self {
        Self {
            revision: value.revision,
            state: value.state.into(),
            document: value.document.as_ref().map(AgentSessionPlanDocument::from),
            updated_at: value.updated_at_ms / 1000,
        }
    }
}

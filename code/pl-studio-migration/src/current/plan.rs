//! Retained Plan producer v1. Normal Plan reads only use the current owner.
use any_agent::{context::OpaquePayload, tool::opaque::ToolError};
use pl_studio_protocol::plan_types::{
    AgentSessionPlanDocument, AgentSessionPlanPhase, AgentSessionPlanState, PLAN_PAYLOAD_FORMAT,
    PLAN_PAYLOAD_VERSION, PlanActor, PlanDocument, PlanRecord,
};
use pl_tool_plan::{PlanOperationReceipt, PlanTransitionRecord};
use serde::Deserialize;

/// Upgrade legacy JSON at the saved-Current boundary. The supplied current codec owns
/// size validation and canonical payload encoding.
pub fn upgrade(
    payload: &OpaquePayload,
    encode_current: fn(&AgentSessionPlanState) -> Result<OpaquePayload, ToolError>,
) -> anyhow::Result<Option<OpaquePayload>> {
    if payload.format() != PLAN_PAYLOAD_FORMAT || payload.version() == PLAN_PAYLOAD_VERSION {
        return Ok(None);
    }
    anyhow::ensure!(
        payload.version() == 1,
        "unsupported plan payload {} version {}",
        payload.format(),
        payload.version()
    );
    let state = if let Ok(value) = serde_json::from_str::<serde_json::Value>(payload.content())
        && value.get("plan").is_none()
        && (value.get("state").is_some()
            || value.get("revision").is_some()
            || value.get("historyTail").is_some())
    {
        let legacy: LegacyAgentSessionPlanState =
            serde_json::from_value(value).map_err(ToolError::new)?;
        legacy.into()
    } else {
        serde_json::from_str(payload.content()).map_err(ToolError::new)?
    };
    Ok(Some(encode_current(&state)?))
}

/// Pre-unification `studio.plan` JSON. Decoded only while migrating a version-1 payload.
#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct LegacyAgentSessionPlanState {
    #[serde(default)]
    revision: u64,
    #[serde(default)]
    state: AgentSessionPlanPhase,
    #[serde(default)]
    document: Option<AgentSessionPlanDocument>,
    #[serde(default)]
    pending_interaction_id: Option<String>,
    #[serde(default)]
    last_revision_feedback: Option<String>,
    #[serde(default)]
    history_tail: Vec<LegacyTransitionRecord>,
    #[serde(default)]
    archived_transition_count: u64,
    #[serde(default)]
    archived_transition_digest: String,
    #[serde(default)]
    operation_receipts: Vec<LegacyReceipt>,
    #[serde(default)]
    updated_at: i64,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct LegacyTransitionRecord {
    revision: u64,
    source_state: AgentSessionPlanPhase,
    target_state: AgentSessionPlanPhase,
    operation_id: String,
    reason: String,
    transitioned_at: i64,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct LegacyReceipt {
    operation_id: String,
    argument_hash: String,
    operation_revision: u64,
}

impl From<LegacyAgentSessionPlanState> for AgentSessionPlanState {
    fn from(legacy: LegacyAgentSessionPlanState) -> Self {
        let updated_at_ms = legacy.updated_at.saturating_mul(1000);
        let history = legacy
            .history_tail
            .into_iter()
            .map(|entry| PlanTransitionRecord {
                seq: entry.revision,
                idempotency_key: Some(entry.operation_id),
                from_state: entry.source_state.into(),
                to_state: entry.target_state.into(),
                forced: false,
                actor: PlanActor::Agent,
                reason: Some(entry.reason),
                feedback: None,
                document_hash: None,
                document_revision: None,
                timestamp_ms: entry.transitioned_at.saturating_mul(1000),
            })
            .collect::<Vec<_>>();
        let next_seq = history.last().map_or(legacy.revision, |item| item.seq);
        Self {
            plan: PlanRecord {
                state: legacy.state.into(),
                revision: legacy.revision,
                document: legacy.document.map(|doc| PlanDocument {
                    revision: doc.version,
                    content: doc.markdown,
                    hash: doc.content_hash,
                    updated_at_ms,
                }),
                last_revision_feedback: legacy.last_revision_feedback,
                history,
                archived_transition_count: legacy.archived_transition_count,
                archived_transition_digest: legacy.archived_transition_digest,
                receipts: legacy
                    .operation_receipts
                    .into_iter()
                    .map(|r| PlanOperationReceipt {
                        key: r.operation_id,
                        argument_hash: r.argument_hash,
                        resulting_revision: r.operation_revision,
                    })
                    .collect(),
                next_seq,
                updated_at_ms,
            },
            pending_interaction_id: legacy.pending_interaction_id,
        }
    }
}

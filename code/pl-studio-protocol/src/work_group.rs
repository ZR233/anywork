//! Work members projected by the Studio timeline, independent of the conversation backend.
use any_agent::context::ResourceReference;
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(
    tag = "kind",
    rename_all = "camelCase",
    rename_all_fields = "camelCase"
)]
pub enum WorkGroupMember {
    Reasoning {
        id: String,
        seq: u64,
        text: String,
        summary: String,
        payload_json: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        content_ref: Option<ResourceReference>,
        outcome: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        started_at_ms: Option<i64>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        finished_at_ms: Option<i64>,
    },
    ToolCall {
        id: String,
        seq: u64,
        call_id: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        turn_id: Option<String>,
        tool_name: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        presentation_contract: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        execution: Option<Box<any_agent::model::ToolExecutionMetadata>>,
        status: String,
        summary: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        arguments: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        result_preview: Option<String>,
        payload_json: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        wait_json: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        started_at_ms: Option<i64>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        finished_at_ms: Option<i64>,
    },
    Agent {
        id: String,
        seq: u64,
        agent_id: String,
        name: String,
        status: String,
        summary: String,
        payload_json: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        started_at_ms: Option<i64>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        finished_at_ms: Option<i64>,
    },
    FileChange {
        id: String,
        seq: u64,
        summary: String,
        payload_json: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        occurred_at_ms: Option<i64>,
    },
    Skill {
        id: String,
        seq: u64,
        name: String,
        summary: String,
        payload_json: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        occurred_at_ms: Option<i64>,
    },
    Fallback {
        id: String,
        seq: u64,
        event_id: String,
        event_kind: String,
        reason: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        occurred_at_ms: Option<i64>,
    },
}

impl WorkGroupMember {
    #[must_use]
    pub fn id(&self) -> &str {
        match self {
            Self::Reasoning { id, .. }
            | Self::ToolCall { id, .. }
            | Self::Agent { id, .. }
            | Self::FileChange { id, .. }
            | Self::Skill { id, .. }
            | Self::Fallback { id, .. } => id,
        }
    }

    #[must_use]
    pub fn seq(&self) -> u64 {
        match self {
            Self::Reasoning { seq, .. }
            | Self::ToolCall { seq, .. }
            | Self::Agent { seq, .. }
            | Self::FileChange { seq, .. }
            | Self::Skill { seq, .. }
            | Self::Fallback { seq, .. } => *seq,
        }
    }
}

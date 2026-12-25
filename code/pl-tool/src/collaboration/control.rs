//! Trusted collaboration values, independent of Native tool encoding.
use pl_protocol::{AgentId, AgentWorkspaceAssignmentSnapshot, DelegationSettings};

/// Host-assigned call identity; never decoded from model arguments.
#[derive(Debug, Clone)]
pub struct AgentCallContext {
    pub caller: AgentId,
    pub call_id: String,
    pub cancellation: tokio_util::sync::CancellationToken,
}

#[derive(Debug, thiserror::Error)]
pub enum ControlError {
    #[error("agent coordinator is closed")]
    Closed,
    #[error("agent is missing or not published: {0}")]
    Missing(String),
    #[error("target {target} is not a descendant of caller {caller}")]
    Relationship { caller: String, target: String },
    #[error("invalid agent ancestry")]
    Ancestry,
    #[error("agent {0} has no current execution to stop")]
    StaleExecution(String),
    #[error("{0}")]
    Service(#[source] Box<dyn std::error::Error + Send + Sync>),
}

impl ControlError {
    pub fn service(source: impl std::error::Error + Send + Sync + 'static) -> Self {
        Self::Service(Box::new(source))
    }
}

#[derive(Debug, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SpawnReceipt {
    pub agent_id: String,
    pub profile_id: String,
    pub backend: pl_protocol::AgentBackendKind,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub model: Option<pl_protocol::NewThreadModelRoute>,
    pub delegation: DelegationSettings,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub workspace: Option<AgentWorkspaceAssignmentSnapshot>,
    pub message_accepted: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub message_sequence: Option<u64>,
    /// Opaque reference of the first accepted run; absent if no task was accepted.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub run_ref: Option<String>,
    /// The run was accepted, but the parent could not register it for observation.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub observation_error: Option<String>,
}

/// Publication survives a failure to admit the first input.
#[derive(Debug)]
pub struct AgentSpawnResult {
    pub receipt_wake: Option<any_agent::thread::WakeTicket>,
    pub receipt: SpawnReceipt,
    pub message_error: Option<ControlError>,
}

#[derive(Debug, serde::Serialize, schemars::JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct AgentSendResult {
    #[serde(skip)]
    pub receipt_wake: Option<any_agent::thread::WakeTicket>,
    pub target: String,
    pub message_id: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub sequence: Option<u64>,
    /// Opaque reference of this accepted run, not proof of completion.
    pub run_ref: String,
    /// A registration failure does not retract this acceptance or authorize replay.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub observation_error: Option<String>,
}

#[derive(Debug, serde::Serialize, schemars::JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct AgentInterruptResult {
    pub target: String,
    pub execution_id: String,
    pub interrupted: bool,
}

#[derive(Debug, Clone, serde::Serialize, schemars::JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct AgentCloseOutcome {
    pub target: String,
    pub agents: Vec<AgentCloseResult>,
    /// Committed evaluation receipt, including when execution or cleanup fails later.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub evaluation: Option<pl_protocol::EvaluateAgentReceipt>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<pl_protocol::StateError>,
}

#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize, schemars::JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct AgentCloseResult {
    pub agent_id: String,
    pub execution_closed: bool,
    pub worktree_cleanup: AgentWorktreeCleanup,
}

#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize, schemars::JsonSchema)]
#[serde(
    tag = "kind",
    rename_all = "camelCase",
    rename_all_fields = "camelCase",
    deny_unknown_fields
)]
pub enum AgentWorktreeCleanup {
    Pending,
    NotApplicable,
    NotPresent {
        path: String,
        registration_present: bool,
    },
    Removed {
        path: String,
    },
    Failed {
        path: Option<String>,
        error: pl_protocol::StateError,
    },
}

impl AgentWorktreeCleanup {
    pub fn is_terminal(&self) -> bool {
        matches!(
            self,
            Self::NotApplicable | Self::NotPresent { .. } | Self::Removed { .. }
        )
    }
}

#[cfg(test)]
mod tests {
    use super::{AgentSendResult, SpawnReceipt};
    use pl_protocol::{AgentBackendKind, DelegationSettings, NewThreadModelRoute};
    use serde_json::{json, to_value};

    #[test]
    fn spawn_receipt_serializes_native_and_acp_identity_without_unrelated_fields() {
        let native = SpawnReceipt {
            agent_id: "worker".into(),
            profile_id: "native-profile".into(),
            backend: AgentBackendKind::Native,
            model: Some(NewThreadModelRoute {
                account_id: "models".into(),
                model_id: "chosen".into(),
                effort: None,
            }),
            delegation: DelegationSettings::default(),
            workspace: None,
            message_accepted: true,
            message_sequence: Some(8),
            run_ref: Some("run.native.v1.fixture".into()),
            observation_error: None,
        };
        assert_eq!(
            to_value(&native).unwrap(),
            json!({
                "agentId": "worker",
                "profileId": "native-profile",
                "backend": "native",
                "model": {"accountId": "models", "modelId": "chosen"},
                "delegation": {"mode": "profile", "preference": "balanced"},
                "messageAccepted": true,
                "messageSequence": 8,
                "runRef": "run.native.v1.fixture",
            })
        );
        let acp = SpawnReceipt {
            profile_id: "acp-profile".into(),
            backend: AgentBackendKind::Acp,
            model: None,
            message_sequence: None,
            run_ref: Some("run.acp.v1.fixture".into()),
            ..native
        };
        assert_eq!(
            to_value(acp).unwrap(),
            json!({
                "agentId": "worker",
                "profileId": "acp-profile",
                "backend": "acp",
                "delegation": {"mode": "profile", "preference": "balanced"},
                "messageAccepted": true,
                "runRef": "run.acp.v1.fixture",
            })
        );
    }

    #[test]
    fn receipts_keep_acceptance_distinct_from_observation_failure() {
        let rejected = SpawnReceipt {
            agent_id: "worker".into(),
            profile_id: "acp-profile".into(),
            backend: AgentBackendKind::Acp,
            model: None,
            delegation: DelegationSettings::default(),
            workspace: None,
            message_accepted: false,
            message_sequence: None,
            run_ref: None,
            observation_error: None,
        };
        let mut expected = json!({
            "agentId": "worker",
            "profileId": "acp-profile",
            "backend": "acp",
            "delegation": {"mode": "profile", "preference": "balanced"},
            "messageAccepted": false,
        });
        assert_eq!(to_value(&rejected).unwrap(), expected);

        let accepted = SpawnReceipt {
            message_accepted: true,
            run_ref: Some("run.acp.v1.accepted".into()),
            observation_error: Some("parent observation closed".into()),
            ..rejected
        };
        expected["messageAccepted"] = json!(true);
        expected["runRef"] = json!("run.acp.v1.accepted");
        expected["observationError"] = json!("parent observation closed");
        assert_eq!(to_value(accepted).unwrap(), expected);

        let send = AgentSendResult {
            receipt_wake: None,
            target: "worker".into(),
            message_id: "message-1".into(),
            sequence: None,
            run_ref: "run.acp.v1.accepted".into(),
            observation_error: Some("parent observation closed".into()),
        };
        let mut expected = json!({
            "target": "worker",
            "messageId": "message-1",
            "runRef": "run.acp.v1.accepted",
            "observationError": "parent observation closed",
        });
        assert_eq!(to_value(&send).unwrap(), expected);
        expected.as_object_mut().unwrap().remove("observationError");
        assert_eq!(
            to_value(AgentSendResult {
                observation_error: None,
                ..send
            })
            .unwrap(),
            expected
        );
    }
}

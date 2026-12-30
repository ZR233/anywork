//! Product identity around the exact official ACP payload types.
use serde::{Deserialize, Serialize};

pub use pl_acp::session::schema as acp_schema;
pub use pl_acp::session::schema::{
    AgentCapabilities, ListSessionsRequest, ListSessionsResponse, NewSessionResponse,
    PermissionOptionId, PromptResponse, RequestPermissionRequest, SessionConfigId,
    SessionConfigOption, SessionConfigOptionValue, SessionId as AcpSessionId, SessionModeId,
    SessionModeState, SessionNotification, SetSessionConfigOptionResponse,
};

/// Initial choices obtained in the account's probe directory before any input.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct AcpConfigSnapshot {
    pub account_id: String,
    pub connection_revision: u64,
    pub server_version: Option<String>,
    pub fetched_at: i64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub capabilities: Option<AgentCapabilities>,

    pub config_options: Option<Vec<SessionConfigOption>>,

    pub modes: Option<SessionModeState>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(
    tag = "kind",
    rename_all = "camelCase",
    rename_all_fields = "camelCase"
)]
pub enum AcpConfigCacheState {
    Loading,
    Ready {
        snapshot: Box<AcpConfigSnapshot>,
    },
    Stale {
        snapshot: Box<AcpConfigSnapshot>,
        refreshing: bool,
        failure: Option<super::AcpAuthFailure>,
    },
    Failed {
        failure: super::AcpAuthFailure,
    },
    AuthenticationRequired,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(
    tag = "kind",
    rename_all = "camelCase",
    rename_all_fields = "camelCase"
)]
pub enum AcpOpenIntent {
    New,
    Load {
        session_id: String,
    },
    Resume {
        session_id: String,
    },
    /// Reopen an existing product member using the latest negotiated capabilities.
    Recover {
        session_id: String,
    },
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct OpenAcpSessionRequest {
    pub account_id: String,
    pub expected_connection_revision: u64,
    pub workspace_id: String,
    /// Existing product member to reopen. New product membership omits this field.
    pub thread_id: Option<String>,
    pub intent: AcpOpenIntent,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct AcpSessionTarget {
    pub session_id: String,
    pub agent_id: String,
    pub thread_id: String,
    /// Studio materialization generation; not an SDK run/permission instance.
    pub instance: u64,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
/// Exact SDK qualification returned by prompt/replace, never derived from the target.
pub struct AcpRunId {
    pub instance: u64,
    pub sequence: u64,
}

/// Logical work of one resident ACP session, independent of its connection
/// and of the ordered history of individual prompt requests.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(
    tag = "kind",
    rename_all = "camelCase",
    rename_all_fields = "camelCase"
)]
pub enum AcpSessionActivity {
    #[default]
    Idle,
    Running {
        run: AcpRunId,
    },
    WaitingInteraction {
        prompt_run: Option<AcpRunId>,
        parked_run: Option<AcpRunId>,
    },
    Parked {
        run: AcpRunId,
    },
    /// A resolved interaction still needs to be delivered by the host.
    Waking,
    Stopping {
        run: AcpRunId,
    },
    Completed {
        stop_reason: String,
    },
    Cancelled,
    Failed {
        message: String,
    },
}

impl AcpSessionActivity {
    pub fn directory_activity(&self) -> Option<crate::AcpDirectoryActivity> {
        use crate::AcpDirectoryActivity as Row;
        Some(match self {
            Self::Running { .. } => Row::Running,
            Self::WaitingInteraction { .. } => Row::WaitingInteraction,
            Self::Parked { .. } | Self::Waking => Row::Parked,
            Self::Stopping { .. } => Row::Cancelling,
            _ => return None,
        })
    }
}

#[derive(Debug, Clone)]
pub struct AcpSubmitComposerRequest {
    pub target: AcpSessionTarget,
    pub operation_id: String,
    pub text: String,

    pub attachments: Vec<crate::ComposerAttachmentSource>,
    pub session_references: Vec<crate::SessionReference>,
    /// The observed SDK run to stop before sending. Omitting it requests idle-only admission.
    pub expected_active_run: Option<AcpRunId>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AcpComposerReceipt {
    pub operation_id: String,
    /// Studio observation incarnation. `run.instance` belongs to the ACP SDK.
    pub target_instance: u64,
    pub run: AcpRunId,
    pub submitted_presentation: Vec<AcpSubmittedAttachment>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AcpSubmittedAttachment {
    pub slot: usize,
    pub filename: String,
    pub media_type: String,
    pub delivery: AcpAttachmentDelivery,
    pub fallback_reason: Option<AcpAttachmentFallbackReason>,
    pub preview_attachment_id: Option<String>,
    /// Present for both location delivery methods.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub domain: Option<crate::AttachmentDomain>,
    /// The display path from the verified attachment location.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub location: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum AcpAttachmentDelivery {
    Direct,
    LocationLink,
    LocationText,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum AcpAttachmentFallbackReason {
    Unsupported,
    UnsafeInlineSource,
    Budget,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct AcpPermissionId {
    pub instance: u64,
    pub sequence: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub enum AcpBusinessFailureKind {
    Busy,
    Stale,
    NotReady,
    Closed,
    Unsupported,
    UnsupportedVersion,
    ServerVersionMismatch,
    InvalidOption,
    Rpc,
    InstallRequired,
    InstallationInvalid,
    UnsupportedPlatform,
    MissingExecutable,
    InvalidWorkingDirectory,
    InvalidDefinition,
    Io,
    Cancelled,
    Preparation,
    Publication,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct AcpBusinessFailure {
    pub kind: AcpBusinessFailureKind,
    pub rpc_code: Option<i32>,
    pub message: String,
    pub rpc_data: Option<Box<serde_json::Value>>,
    pub auth_methods: Vec<super::AcpAuthMethod>,
}

impl std::fmt::Display for AcpBusinessFailure {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "ACP {:?}", self.kind)
    }
}
impl std::error::Error for AcpBusinessFailure {}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum AcpObservationGap {
    WindowExceeded,
    Disconnected,
    Encoding,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct AcpTextPerformance {
    pub estimated_output_tokens: u64,
    pub response_millis: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct AcpUsageSnapshot {
    pub used: u64,
    pub size: u64,
    pub updated_at: i64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct AcpCostSnapshot {
    pub amount: f64,
    pub currency: String,
    pub updated_at: i64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct AcpTextPerformanceSnapshot {
    pub estimated_output_tokens: u64,
    pub response_millis: u64,
    pub updated_at: i64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct AcpServerInfoSnapshot {
    pub name: String,
    pub version: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct AcpConfigItemSnapshot {
    pub id: String,
    pub name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub category: Option<String>,
    pub value_id: String,
    pub value_label: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct AcpSessionInfoSnapshot {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub usage: Option<AcpUsageSnapshot>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cost: Option<AcpCostSnapshot>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub text_performance: Option<AcpTextPerformanceSnapshot>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub text_performance_run: Option<AcpRunId>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_stop_reason: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub server_info: Option<AcpServerInfoSnapshot>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub active_config: Vec<AcpConfigItemSnapshot>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub completed_turns: Option<u64>,
    pub updated_at: i64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct AcpWorkflowStateSnapshot {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mode_id: Option<crate::mode_types::ThreadModeId>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mode_display_name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub run: Option<crate::workflow_types::WorkflowRuntimeRunSnapshot>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub graph: Option<crate::workflow_types::WorkflowRuntimeGraphSnapshot>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub plan: Option<crate::plan_types::AgentSessionPlanRuntimeSnapshot>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pending_interaction: Option<AcpPendingInteraction>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "camelCase")]
pub enum AcpPendingInteraction {
    Question {
        id: String,

        questions: Vec<crate::UserQuestion>,
    },
    PlanConfirmation {
        id: String,
    },
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "camelCase")]
pub enum AcpHostInteractionAnswer {
    Question {
        answers: std::collections::HashMap<String, crate::UserInputAnswer>,
    },
    ApprovePlan,
    RevisePlan {
        feedback: String,
    },
    Cancel,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct AcpCompletedRun {
    pub run: AcpRunId,
    pub completion_sequence: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub local_stop: Option<AcpLocalStop>,

    pub result: Result<PromptResponse, AcpBusinessFailure>,
    pub summary: String,
    pub truncated: bool,
    pub text_performance: Option<AcpTextPerformance>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum AcpLocalStop {
    User,
    Replacement,
    Closing,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum AcpEntryKind {
    User,
    Text,
    Thought,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(
    tag = "kind",
    rename_all = "camelCase",
    rename_all_fields = "camelCase"
)]
pub enum AcpEntryChange {
    /// Marks an existing text part after its prompt ended successfully.
    FinalText {
        index: u64,
        part: u64,
        completed_at_ms: i64,
    },
    Message {
        index: u64,
        part: u64,
        #[serde(rename = "entryKind")]
        kind: AcpEntryKind,
        /// Composer operation that admitted the original local user entry.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        operation_id: Option<String>,

        chunks: Vec<acp_schema::ContentChunk>,
    },
    Tool {
        index: u64,

        call: acp_schema::ToolCall,
    },
    Other {
        index: u64,

        update: acp_schema::SessionUpdate,
    },
}

/// Host executions are not ACP peer notifications. The enclosing observation
/// supplies session identity; only Core-owned calls carry a task identity.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AcpHostToolCall {
    pub member: crate::work_group::WorkGroupMember,
    pub task_id: Option<String>,
    pub parent_call_id: Option<String>,
    pub display_id: Option<String>,
    pub historical: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(
    tag = "kind",
    rename_all = "camelCase",
    rename_all_fields = "camelCase"
)]
pub enum AcpSessionEvent {
    ActivityUpdated {
        activity: AcpSessionActivity,
    },
    Initialized {
        capabilities: Box<AgentCapabilities>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        server_info: Option<AcpServerInfoSnapshot>,
    },
    Update {
        update: SessionNotification,
        text_performance: Option<AcpTextPerformance>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        text_performance_run: Option<AcpRunId>,
    },
    EntryPage {
        changes: Vec<AcpEntryChange>,
    },
    TextPerformance {
        performance: AcpTextPerformance,
        run: AcpRunId,
    },
    Ready {
        response: NewSessionResponse,
    },
    Failed {
        error: AcpBusinessFailure,
    },
    Permission {
        id: AcpPermissionId,

        request: RequestPermissionRequest,
        #[serde(default)]
        can_remember_for_session: bool,
    },
    Configured {
        response: SetSessionConfigOptionResponse,
    },
    ModeSet {
        mode_id: SessionModeId,
    },
    Completed {
        completed: AcpCompletedRun,
    },
    WorkflowStateUpdated {
        state: Box<AcpWorkflowStateSnapshot>,
    },
    /// Bounded current Host executions projected from the shared Core facts.
    HostToolsUpdated {
        calls: Vec<AcpHostToolCall>,
    },
    ActiveSkillsUpdated {
        active_skills: Vec<crate::ActiveSkill>,
    },
    Gap {
        gap: AcpObservationGap,
    },
    /// A host prompt was admitted by the original ACP session owner.
    HostPromptStarted {
        run: AcpRunId,
    },
    RunStopping {
        run: AcpRunId,
        stopping: bool,
    },
}

/// Thin transport framing around one admitted open, its owner result and original observation.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(
    tag = "kind",
    rename_all = "camelCase",
    rename_all_fields = "camelCase"
)]
pub enum AcpSessionFrame {
    Accepted {
        target: AcpSessionTarget,
        has_observation: bool,
        #[serde(default)]
        activity: AcpSessionActivity,
        /// The SDK selected Resume, which does not provide history.
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        history_incomplete: bool,
        /// Active SDK run at the same cut as the reattached observation.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        active_run: Option<AcpRunId>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        stopping_run: Option<AcpRunId>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        info_snapshot: Option<Box<AcpSessionInfoSnapshot>>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        workflow_state: Option<Box<AcpWorkflowStateSnapshot>>,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        active_skills: Vec<crate::ActiveSkill>,
    },
    Settled {
        result: Result<(), AcpBusinessFailure>,
    },
    Event {
        event: Box<AcpSessionEvent>,
    },
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct AcpBusinessSnapshot {
    pub target: AcpSessionTarget,
    #[serde(default)]
    pub activity: AcpSessionActivity,
    pub acp_session_id: Option<String>,
    pub ready: bool,
    pub closing: bool,
    pub config_pending: bool,

    pub config_options: Option<Vec<SessionConfigOption>>,

    pub modes: Option<SessionModeState>,
    pub active_run: Option<AcpRunId>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stopping_run: Option<AcpRunId>,
    pub last_completed: Option<AcpCompletedRun>,
    pub observation_gap: Option<AcpObservationGap>,
    pub auth_methods: Vec<super::AcpAuthMethod>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub info_snapshot: Option<AcpSessionInfoSnapshot>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub workflow_state: Option<AcpWorkflowStateSnapshot>,
    /// Host skills successfully loaded by this resident instance.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub active_skills: Vec<crate::ActiveSkill>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct AcpBusinessClose {
    pub local_complete: bool,
    pub sdk_finished: bool,
    pub cleanup_timed_out: bool,
    pub remote_close_error: Option<AcpBusinessFailure>,
    pub sdk_error: Option<AcpBusinessFailure>,
    pub driver_error: Option<String>,
    pub unfinished_prompt: Option<AcpRunId>,
    pub unfinished_controls: bool,
    pub last_completed: Option<AcpCompletedRun>,
    pub owner_failures: Vec<AcpMemberCloseFailure>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct AcpMemberCloseFailure {
    pub thread_id: String,
    pub message: String,
}

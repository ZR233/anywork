//! On-demand agent information from the original Native or ACP owner.

use serde::{Deserialize, Serialize};
use utoipa::ToSchema;

use super::{AcpServerInfoSnapshot, ThreadModelRouteSnapshot};

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct NativeAgentInfoSnapshot {
    pub thread_id: String,
    pub role: String,
    pub is_child: bool,
    pub parent_thread_id: Option<String>,
    pub agent: Option<AgentIdentitySummary>,
    pub mode: Option<AgentModeSummary>,
    pub model_route: Option<ThreadModelRouteSnapshot>,
    pub model_route_frozen: bool,
    pub latest_runtime_model: Option<AgentRuntimeModelSummary>,
    pub workspace: Option<AgentWorkspaceSummary>,
    pub prompt: NativePromptInfo,
    pub delegation_mode: Option<String>,
    pub delegation_preference: Option<String>,
    pub active_skills: Vec<String>,
    pub active_mcp_servers: Vec<String>,
    pub active_lsp_servers: Vec<String>,
    pub owner_epoch: Option<String>,
    /// Revision of the resident snapshot or saved Current used in this read.
    pub meta_revision: Option<u64>,
    pub snapshot_at: i64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct AgentIdentitySummary {
    pub definition_id: String,
    pub display_name: Option<String>,
    pub source: String,
    pub scope: Option<String>,
    pub revision: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct AgentModeSummary {
    pub mode_id: String,
    pub display_name: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct AgentRuntimeModelSummary {
    pub model_id: Option<String>,
    pub context_window: Option<u64>,
    pub max_context_window: Option<u64>,
    pub auto_compact_limit: Option<u64>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct AgentWorkspaceSummary {
    pub mode: String,
    pub workspace_root: Option<String>,
    pub project_root: Option<String>,
    /// Absent means no path narrowing; an empty list means read-only within the project.
    pub writable_paths: Option<Vec<String>>,
    pub read_only_within_project: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct NativePromptInfo {
    pub status: NativePromptStatus,
    pub origin: Option<NativePromptOrigin>,
    pub merged_system_prompt: Option<String>,
    pub content_hash: Option<String>,
    pub char_count: u64,
    pub byte_count: u64,
    pub trusted_blocks: Vec<PromptSourceBlock>,
    pub user_context_blocks: Vec<PromptSourceBlock>,
}

#[derive(Debug, Clone, PartialEq, Copy, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub enum NativePromptStatus {
    Available,
    NotInitialized,
    UnavailableCold,
}

#[derive(Debug, Clone, PartialEq, Copy, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub enum NativePromptOrigin {
    Resident,
    SavedCurrent,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct PromptSourceBlock {
    pub kind: String,
    pub label: String,
    pub path: Option<String>,
    pub content: String,
    pub char_count: u64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct AcpAgentInfoSnapshot {
    pub thread_id: String,
    pub agent_id: Option<String>,
    pub role: String,
    pub is_child: bool,
    pub parent_thread_id: Option<String>,
    pub account_id: String,
    pub account_display_name: Option<String>,
    pub service_kind: Option<String>,
    pub peer_session_id: Option<String>,
    pub connection_status: String,
    pub is_live: bool,
    pub server_info: Option<AcpServerInfoSnapshot>,
    pub capabilities: Option<AcpCapabilitiesSummary>,
    pub reported_model: Option<AcpReportedConfigValue>,
    pub reported_thought_level: Option<AcpReportedConfigValue>,
    pub reported_mode: Option<AcpReportedConfigValue>,
    /// Absent and an explicitly empty list have distinct ACP meanings.
    pub config_options: Option<Vec<AcpConfigOptionDetail>>,
    pub host_mode: Option<AgentModeSummary>,
    pub context_used: Option<u64>,
    pub context_size: Option<u64>,
    pub completed_turns: Option<u64>,
    pub last_stop_reason: Option<String>,
    pub host_instructions: AcpHostInstructionsInfo,
    pub latest_turn_host_state: Option<AcpLatestTurnHostState>,
    pub workspace: Option<AcpWorkspaceBindingSummary>,
    pub host_mcp: Option<AcpHostMcpSummary>,
    pub snapshot_at: i64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct AcpCapabilitiesSummary {
    pub system_prompt: bool,
    pub load_session: bool,
    pub resume_session: bool,
    pub list_sessions: bool,
    pub prompt_image: bool,
    pub prompt_audio: bool,
    pub prompt_embedded_context: bool,
    pub mcp_http: bool,
    pub mcp_sse: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct AcpReportedConfigValue {
    pub config_id: String,
    pub config_name: String,
    pub value_id: String,
    pub value_label: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct AcpConfigOptionDetail {
    pub id: String,
    pub name: String,
    pub description: Option<String>,
    pub category: Option<String>,
    pub kind: String,
    pub current_value_id: String,
    pub current_value_label: String,
    pub option_count: u32,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct AcpHostInstructionsInfo {
    pub delivery: Option<AcpHostInstructionsDelivery>,
    pub state: AcpHostInstructionsState,
    pub merged_text: Option<String>,
    pub char_count: u64,
    pub byte_count: u64,
}

#[derive(Debug, Clone, PartialEq, Copy, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub enum AcpHostInstructionsDelivery {
    SystemPromptAppend,
    AntigravitySystemPromptAppend,
    PromptAssistantContext,
}

#[derive(Debug, Clone, PartialEq, Copy, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub enum AcpHostInstructionsState {
    DeliveredOnOpen,
    DeliveredWithPrompt,
    PendingFirstPrompt,
    UnavailableCold,
    None,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct AcpLatestTurnHostState {
    pub content: String,
    pub workflow_revision: Option<u64>,
    /// ACP SDK prompt run sequence within the resident instance.
    pub run_sequence: Option<u64>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct AcpWorkspaceBindingSummary {
    pub business_workspace_root: Option<String>,
    pub is_ssh_remote: bool,
    pub execution_target_label: Option<String>,
    pub protocol_cwd: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct AcpHostMcpSummary {
    pub injected: bool,
    pub transport: Option<String>,
    pub tool_count: Option<u32>,
    pub observed_tool_calls: u64,
}

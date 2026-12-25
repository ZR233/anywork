//! Typed FRB mirror of the on-demand agent information protocol.

use super::{BridgeAcpServerInfoSnapshot, BridgeThreadModelRouteSnapshot};

#[derive(Debug, Clone, PartialEq)]
pub struct BridgeNativeAgentInfoSnapshot {
    pub thread_id: String,
    pub role: String,
    pub is_child: bool,
    pub parent_thread_id: Option<String>,
    pub agent: Option<BridgeAgentIdentitySummary>,
    pub mode: Option<BridgeAgentModeSummary>,
    pub model_route: Option<BridgeThreadModelRouteSnapshot>,
    pub model_route_frozen: bool,
    pub latest_runtime_model: Option<BridgeAgentRuntimeModelSummary>,
    pub workspace: Option<BridgeAgentWorkspaceSummary>,
    pub prompt: BridgeNativePromptInfo,
    pub delegation_mode: Option<String>,
    pub delegation_preference: Option<String>,
    pub active_skills: Vec<(String, String)>,
    pub active_mcp_servers: Vec<String>,
    pub active_lsp_servers: Vec<String>,
    pub owner_epoch: Option<String>,
    pub meta_revision: Option<u64>,
    pub snapshot_at: i64,
}

#[derive(Debug, Clone, PartialEq)]
pub struct BridgeAgentIdentitySummary {
    pub definition_id: String,
    pub display_name: Option<String>,
    pub source: String,
    pub scope: Option<String>,
    pub revision: Option<String>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct BridgeAgentModeSummary {
    pub mode_id: String,
    pub display_name: Option<String>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct BridgeAgentRuntimeModelSummary {
    pub model_id: Option<String>,
    pub context_window: Option<u64>,
    pub max_context_window: Option<u64>,
    pub auto_compact_limit: Option<u64>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct BridgeAgentWorkspaceSummary {
    pub mode: String,
    pub workspace_root: Option<String>,
    pub project_root: Option<String>,
    /// Absent means no path narrowing; an empty list means read-only within the project.
    pub writable_paths: Option<Vec<String>>,
    pub read_only_within_project: bool,
}

#[derive(Debug, Clone, PartialEq)]
pub struct BridgeNativePromptInfo {
    pub status: BridgeNativePromptStatus,
    pub origin: Option<BridgeNativePromptOrigin>,
    pub merged_system_prompt: Option<String>,
    pub content_hash: Option<String>,
    pub char_count: u64,
    pub byte_count: u64,
    pub trusted_blocks: Vec<BridgePromptSourceBlock>,
    pub user_context_blocks: Vec<BridgePromptSourceBlock>,
}

#[derive(Debug, Clone, PartialEq, Copy, Eq)]
pub enum BridgeNativePromptStatus {
    Available,
    NotInitialized,
    UnavailableCold,
}

#[derive(Debug, Clone, PartialEq, Copy, Eq)]
pub enum BridgeNativePromptOrigin {
    Resident,
    SavedCurrent,
}

#[derive(Debug, Clone, PartialEq)]
pub struct BridgePromptSourceBlock {
    pub kind: String,
    pub label: String,
    pub path: Option<String>,
    pub content: String,
    pub char_count: u64,
}

#[derive(Debug, Clone, PartialEq)]
pub struct BridgeAcpAgentInfoSnapshot {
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
    pub activity: super::BridgeAcpSessionActivity,
    pub server_info: Option<BridgeAcpServerInfoSnapshot>,
    pub capabilities: Option<BridgeAcpCapabilitiesSummary>,
    pub reported_model: Option<BridgeAcpReportedConfigValue>,
    pub reported_thought_level: Option<BridgeAcpReportedConfigValue>,
    pub reported_mode: Option<BridgeAcpReportedConfigValue>,
    /// Absent and an explicitly empty list have distinct ACP meanings.
    pub config_options: Option<Vec<BridgeAcpConfigOptionDetail>>,
    pub host_mode: Option<BridgeAgentModeSummary>,
    pub context_used: Option<u64>,
    pub context_size: Option<u64>,
    pub completed_turns: Option<u64>,
    pub last_stop_reason: Option<String>,
    pub host_instructions: BridgeAcpHostInstructionsInfo,
    pub latest_turn_host_state: Option<BridgeAcpLatestTurnHostState>,
    pub workspace: Option<BridgeAcpWorkspaceBindingSummary>,
    pub host_mcp: Option<BridgeAcpHostMcpSummary>,
    pub active_mcp_servers: Vec<String>,
    pub snapshot_at: i64,
}

#[derive(Debug, Clone, PartialEq)]
pub struct BridgeAcpCapabilitiesSummary {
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

#[derive(Debug, Clone, PartialEq)]
pub struct BridgeAcpReportedConfigValue {
    pub config_id: String,
    pub config_name: String,
    pub value_id: String,
    pub value_label: String,
}

#[derive(Debug, Clone, PartialEq)]
pub struct BridgeAcpConfigOptionDetail {
    pub id: String,
    pub name: String,
    pub description: Option<String>,
    pub category: Option<String>,
    pub kind: String,
    pub current_value_id: String,
    pub current_value_label: String,
    pub option_count: u32,
}

#[derive(Debug, Clone, PartialEq)]
pub struct BridgeAcpHostInstructionsInfo {
    pub delivery: Option<BridgeAcpHostInstructionsDelivery>,
    pub state: BridgeAcpHostInstructionsState,
    pub merged_text: Option<String>,
    pub char_count: u64,
    pub byte_count: u64,
}

#[derive(Debug, Clone, PartialEq, Copy, Eq)]
pub enum BridgeAcpHostInstructionsDelivery {
    SystemPromptAppend,
    AntigravitySystemPromptAppend,
    PromptAssistantContext,
}

#[derive(Debug, Clone, PartialEq, Copy, Eq)]
pub enum BridgeAcpHostInstructionsState {
    DeliveredOnOpen,
    DeliveredWithPrompt,
    PendingFirstPrompt,
    UnavailableCold,
    None,
}

#[derive(Debug, Clone, PartialEq)]
pub struct BridgeAcpLatestTurnHostState {
    pub content: String,
    pub workflow_revision: Option<u64>,
    pub run_sequence: Option<u64>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct BridgeAcpWorkspaceBindingSummary {
    pub business_workspace_root: Option<String>,
    pub is_ssh_remote: bool,
    pub execution_target_label: Option<String>,
    pub protocol_cwd: Option<String>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct BridgeAcpHostMcpSummary {
    pub injected: bool,
    pub transport: Option<String>,
    pub tool_count: Option<u32>,
    pub observed_tool_calls: u64,
}

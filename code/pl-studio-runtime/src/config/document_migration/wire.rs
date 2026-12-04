//! Frozen historical-only nested wire. Shared unchanged persisted values live in `document_wire`.

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use std::collections::{BTreeMap, HashMap};

use crate::config::document_wire::{
    ChatGptAccountInfo30, ConnectionMode, ModelDeclaration34, OpenAiCompactionMode, PermissionMode,
    RuntimeConfigCurrent, SkillsConfigCurrent, SystemSkillsConfig, ToolCapabilityConfig,
    default_auto_learn_min_tool_calls, default_project_skills_dir, default_true, is_default,
};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(in crate::config) struct ChatGptAccountInfo {
    pub issuer: String,
    pub subject: String,
    pub client_id: String,
    pub email: Option<String>,
    pub plan_usage_enabled: bool,
}

impl From<ChatGptAccountInfo> for ChatGptAccountInfo30 {
    fn from(value: ChatGptAccountInfo) -> Self {
        Self {
            issuer: value.issuer,
            subject: value.subject,
            client_id: value.client_id,
            email: value.email,
            plan_usage_enabled: value.plan_usage_enabled,
            codex: None,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(in crate::config) struct ModelInfo {
    pub model_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub observation: Option<ModelObservation>,
    pub display_name: String,
    pub description: Option<String>,

    pub context_window: Option<u64>,
    pub max_context_window: Option<u64>,
    pub auto_compact_token_limit: Option<u64>,

    pub default_temperature: Option<f32>,
    pub max_output_tokens: Option<u64>,
    pub pricing: ModelPricing,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub parameters: Vec<ModelParameter>,

    pub binding: ModelBinding,

    #[serde(default)]
    pub capabilities: ModelCapabilities,

    #[serde(default)]
    pub truncation_policy: TruncationPolicy,

    #[serde(default)]
    pub base_instructions: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
#[serde(deny_unknown_fields)]
pub(in crate::config) struct ModelBinding {
    pub transport: ModelTransportProfile,
    pub request: ModelRequestProfile,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(in crate::config) struct ModelTransportProfile {
    pub protocol: WireApi,
    pub supported_connection_modes: Vec<ConnectionMode>,
    pub default_connection_mode: ConnectionMode,
}

impl Default for ModelTransportProfile {
    fn default() -> Self {
        Self {
            protocol: WireApi::ChatCompletions,
            supported_connection_modes: vec![ConnectionMode::Http],
            default_connection_mode: ConnectionMode::Http,
        }
    }
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(in crate::config) struct ModelRequestProfile {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub api_model: Option<String>,
    #[serde(default, skip_serializing_if = "HashMap::is_empty")]
    pub headers: HashMap<String, String>,
    #[serde(default, skip_serializing_if = "Map::is_empty")]
    pub body: Map<String, Value>,
    pub protocol: ModelProtocolOptions,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub media: Vec<ModelMediaInputProfile>,
    #[serde(default, skip_serializing_if = "is_default")]
    pub media_mix_policy: MediaMixPolicy,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "api", rename_all = "camelCase")]
pub(in crate::config) enum ModelProtocolOptions {
    Responses(ResponsesRequestOptions),
    ChatCompletions(ChatRequestOptions),
}

impl Default for ModelProtocolOptions {
    fn default() -> Self {
        Self::ChatCompletions(ChatRequestOptions::default())
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
#[serde(deny_unknown_fields)]
pub(in crate::config) struct ResponsesRequestOptions {
    pub programmatic_tool_calling: bool,
    pub max_tokens_field: ResponsesMaxTokensField,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
#[serde(deny_unknown_fields)]
pub(in crate::config) struct ChatRequestOptions {
    pub parallel_tool_calls: bool,
    pub max_tokens_field: MaxTokensField,
    pub include_usage: bool,
    pub tool_stream: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(in crate::config) struct ModelMediaInputProfile {
    pub modality: ModelModality,
    pub wire: MediaWireFormat,
    pub first_send: Vec<MediaRepresentation>,
    pub replay: Vec<MediaRepresentation>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(in crate::config) enum MediaWireFormat {
    ChatImageUrl,
    ChatVideoUrl,
    ChatFileUrl,
    ResponsesInputImage,
    ResponsesInputFile,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(in crate::config) enum MediaRepresentation {
    RemoteUrl,
    ProviderFile,
    DataUrl,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(in crate::config) enum MediaMixPolicy {
    #[default]
    Any,
    SingleModality,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(in crate::config) enum MaxTokensField {
    #[default]
    MaxTokens,
    MaxCompletionTokens,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(in crate::config) enum ResponsesMaxTokensField {
    #[default]
    Omit,
    MaxOutputTokens,
    MaxTokens,
    MaxCompletionTokens,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(in crate::config) struct TruncationPolicy {
    pub mode: TruncationMode,
    pub limit: u64,
}

impl Default for TruncationPolicy {
    fn default() -> Self {
        Self {
            mode: TruncationMode::Bytes,
            limit: 10_000,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub(in crate::config) enum TruncationMode {
    Bytes,
    Tokens,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(in crate::config) struct ModelCapabilities {
    #[serde(default)]
    pub streaming: bool,
    #[serde(default)]
    pub temperature: bool,
    #[serde(default)]
    pub reasoning: bool,
    #[serde(default)]
    pub web_search: bool,
    #[serde(default)]
    pub input: Vec<ModelInputCapability>,
    #[serde(default)]
    pub output: Vec<ModelModality>,
    #[serde(default)]
    pub tools: ToolCapabilities,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub interleaved: Option<ReasoningInterleaved>,
    #[serde(default)]
    pub prompt_cache: PromptCacheModelCapabilities,
    #[serde(default, rename = "instructionSnapshotOverrides")]
    pub instruction_snapshot_overrides: bool,
    #[serde(default, rename = "nativeContextFamily")]
    pub native_context_family: Option<String>,
}

impl Default for ModelCapabilities {
    fn default() -> Self {
        Self {
            streaming: true,
            temperature: true,
            reasoning: false,
            web_search: false,
            input: vec![ModelInputCapability {
                modality: ModelModality::Text,
                sources: Vec::new(),
                limits: ModelInputLimits::default(),
            }],
            output: vec![ModelModality::Text],
            tools: ToolCapabilities {
                function_calling: true,
                ..ToolCapabilities::default()
            },
            interleaved: None,
            prompt_cache: PromptCacheModelCapabilities::default(),
            instruction_snapshot_overrides: false,
            native_context_family: None,
        }
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(in crate::config) struct PromptCacheModelCapabilities {
    #[serde(default)]
    pub cache_write_tokens: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub(in crate::config) enum ModelModality {
    Text,
    Image,
    Audio,
    Video,
    File,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(in crate::config) struct ModelInputCapability {
    pub modality: ModelModality,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub sources: Vec<ModelInputSource>,
    #[serde(default)]
    pub limits: ModelInputLimits,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(in crate::config) enum ModelInputSource {
    Local,
    RemoteUrl,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(in crate::config) struct ModelInputLimits {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_count: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_bytes: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_total_bytes: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_width: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_height: Option<u32>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub media_types: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(in crate::config) struct ToolCapabilities {
    #[serde(default)]
    pub function_calling: bool,
    #[serde(default)]
    pub parallel_tool_calls: bool,
    #[serde(default)]
    pub custom_tools: bool,
    #[serde(default)]
    pub freeform_tools: bool,
    #[serde(default)]
    pub programmatic_tool_calling: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(in crate::config) struct ReasoningInterleaved {
    pub field: ReasoningInterleavedField,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(in crate::config) enum ReasoningInterleavedField {
    Reasoning,
    ReasoningContent,
    ReasoningDetails,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(in crate::config) enum ModelMetadataField {
    DisplayName,
    Description,
    ContextWindow,
    MaxContextWindow,
    AutoCompactTokenLimit,
    MaxOutputTokens,
    DefaultTemperature,
    Input,
    Output,
    Streaming,
    Temperature,
    Reasoning,
    WebSearch,
    FunctionCalling,
    ParallelToolCalls,
    CustomTools,
    FreeformTools,
    ProgrammaticToolCalling,
    Parameters,
    Interleaved,
    PromptCache,
    InstructionSnapshotOverrides,
    NativeContextFamily,
    TruncationPolicy,
    BaseInstructions,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(in crate::config) struct ModelObservation {
    pub fields: BTreeMap<ModelMetadataField, u64>,

    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub budgets: BTreeMap<ModelMetadataField, Option<u64>>,

    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub parameter_defaults: BTreeMap<String, ModelParameterDefaultObservation>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub price_order: Option<u64>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(in crate::config) struct ModelParameterDefaultObservation {
    pub value: Option<String>,
    pub order: u64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
#[serde(deny_unknown_fields)]
pub(in crate::config) struct ModelParameter {
    pub name: String,

    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub label: Option<String>,

    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub default: Option<String>,

    pub candidates: Vec<String>,

    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub wire: BTreeMap<String, ParameterWire>,
}

#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
#[serde(deny_unknown_fields)]
pub(in crate::config) struct ParameterWire {
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub set: Vec<WireAssignment>,

    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub remove: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
#[serde(deny_unknown_fields)]
pub(in crate::config) struct WireAssignment {
    pub path: String,

    pub value: Value,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
#[serde(deny_unknown_fields)]
pub(in crate::config) struct TokenPriceTier {
    pub input_from: u64,
    pub input_until: Option<u64>,
    pub output_from: u64,
    pub output_until: Option<u64>,
    pub input_per_mtok: serde_json::Value,
    pub output_per_mtok: serde_json::Value,
    pub cache_read_per_mtok: Option<serde_json::Value>,
    pub cache_write_per_mtok: Option<serde_json::Value>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
#[serde(deny_unknown_fields)]
pub(in crate::config) struct DailyPriceWindow {
    pub start_minute: u16,
    pub end_minute: u16,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
#[serde(deny_unknown_fields)]
pub(in crate::config) struct WeeklyPriceAdjustment {
    pub utc_offset_minutes: i16,

    pub weekdays: Vec<u8>,
    pub windows: Vec<DailyPriceWindow>,
    pub multiplier: serde_json::Value,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(
    tag = "kind",
    rename_all = "camelCase",
    rename_all_fields = "camelCase"
)]
pub(in crate::config) enum ModelPricing {
    #[default]
    Unknown,
    Rates {
        currency: String,
        tiers: Vec<TokenPriceTier>,
        weekly_adjustment: Option<Box<WeeklyPriceAdjustment>>,
        source: String,
        verified_at: i64,
    },
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(in crate::config) enum WireApi {
    Responses,
    #[default]
    ChatCompletions,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(in crate::config) enum PricingMode {
    #[default]
    Catalog,
    Disabled,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub(in crate::config) struct StudioMcpConfig {
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub servers: BTreeMap<String, McpServerConfig>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub builtin_servers: BTreeMap<String, BuiltinMcpServerState>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub(in crate::config) struct StudioLspConfig {
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub servers: BTreeMap<String, LspUserServerConfig>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub(in crate::config) struct RuntimeConfig {
    #[serde(default, skip_serializing_if = "is_default")]
    pub permission_mode: PermissionMode,
    #[serde(default, skip_serializing_if = "is_default")]
    pub tool_capabilities: ToolCapabilityConfig,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub active_skills: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub active_mcp_servers: Vec<String>,
    #[serde(default, skip_serializing_if = "is_default")]
    pub openai_compaction_mode: OpenAiCompactionMode,
}

impl From<RuntimeConfig> for RuntimeConfigCurrent {
    fn from(value: RuntimeConfig) -> Self {
        Self {
            permission_mode: value.permission_mode,
            tool_capabilities: value.tool_capabilities,
            active_skills: value.active_skills,
            openai_compaction_mode: value.openai_compaction_mode,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq, Hash)]
#[serde(deny_unknown_fields)]
pub(in crate::config) struct BuiltinMcpServerState {
    #[serde(default = "default_true", skip_serializing_if = "is_true")]
    pub enabled: bool,
}

impl Default for BuiltinMcpServerState {
    fn default() -> Self {
        Self { enabled: true }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(in crate::config) enum AcpProvider {
    Antigravity,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub(in crate::config) struct AcpAccountConfig {
    pub name: String,
    pub provider: AcpProvider,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub(in crate::config) struct AcpConfig {
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub accounts: BTreeMap<String, AcpAccountConfig>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub(in crate::config) struct SkillsConfig {
    #[serde(default = "default_true")]
    pub enabled: bool,
    #[serde(default = "default_true")]
    pub auto_learn: bool,
    #[serde(default)]
    pub system: SystemSkillsConfig,
    #[serde(default = "default_project_skills_dir")]
    pub project_dir: String,
    #[serde(default = "default_user_skills_dir")]
    pub user_dir: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub external_dirs: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub disabled: Vec<String>,
    #[serde(default = "default_auto_learn_min_tool_calls")]
    pub auto_learn_min_tool_calls: u32,
}

impl From<SkillsConfig> for SkillsConfigCurrent {
    fn from(value: SkillsConfig) -> Self {
        Self {
            enabled: value.enabled,
            auto_learn: value.auto_learn,
            system: value.system,
            project_dir: value.project_dir,
            external_dirs: value.external_dirs,
            disabled: value.disabled,
            auto_learn_min_tool_calls: value.auto_learn_min_tool_calls,
        }
    }
}

impl Default for SkillsConfig {
    fn default() -> Self {
        Self {
            enabled: true,
            auto_learn: true,
            system: SystemSkillsConfig::default(),
            project_dir: default_project_skills_dir(),
            user_dir: default_user_skills_dir(),
            external_dirs: Vec::new(),
            disabled: Vec::new(),
            auto_learn_min_tool_calls: default_auto_learn_min_tool_calls(),
        }
    }
}

fn default_user_skills_dir() -> String {
    "~/.local/share/pl/skills".to_string()
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq, Hash)]
#[serde(deny_unknown_fields)]
pub(in crate::config) struct McpServerConfig {
    #[serde(default = "default_true", skip_serializing_if = "is_true")]
    pub enabled: bool,
    #[serde(default, skip_serializing_if = "is_default")]
    pub transport: McpServerTransport,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub command: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub args: Vec<String>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub env: BTreeMap<String, String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cwd: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub url: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bearer_token_env_var: Option<String>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub headers: BTreeMap<String, String>,

    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub startup_timeout_secs: Option<u64>,

    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tool_timeout_secs: Option<u64>,

    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub enabled_tools: Option<Vec<String>>,

    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub disabled_tools: Vec<String>,
}

impl Default for McpServerConfig {
    fn default() -> Self {
        Self {
            enabled: true,
            transport: McpServerTransport::Stdio,
            command: None,
            args: Vec::new(),
            env: BTreeMap::new(),
            cwd: None,
            url: None,
            bearer_token_env_var: None,
            headers: BTreeMap::new(),
            startup_timeout_secs: None,
            tool_timeout_secs: None,
            enabled_tools: None,
            disabled_tools: Vec::new(),
        }
    }
}

#[derive(Debug, Clone, Copy, Default, Serialize, Deserialize, PartialEq, Eq, Hash)]
#[serde(rename_all = "camelCase")]
pub(in crate::config) enum McpServerTransport {
    #[default]
    Stdio,
    StreamableHttp,
}

impl From<McpServerTransport> for pl_tool::mcp::config::McpServerTransport {
    fn from(value: McpServerTransport) -> Self {
        match value {
            McpServerTransport::Stdio => Self::Stdio,
            McpServerTransport::StreamableHttp => Self::StreamableHttp,
        }
    }
}

impl From<McpServerConfig> for pl_tool::mcp::config::McpServerConfig {
    fn from(value: McpServerConfig) -> Self {
        Self {
            enabled: value.enabled,
            required: false,
            transport: value.transport.into(),
            startup_mode: Default::default(),
            command: value.command,
            args: value.args,
            env: value.env,
            cwd: value.cwd,
            url: value.url,
            bearer_token_env_var: value.bearer_token_env_var,
            headers: value.headers,
            startup_timeout_secs: value.startup_timeout_secs,
            tool_timeout_secs: value.tool_timeout_secs,
            enabled_tools: value.enabled_tools,
            disabled_tools: value.disabled_tools,
        }
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(in crate::config) struct LspUserServerConfig {
    pub command: String,
    #[serde(default)]
    pub args: Vec<String>,
    pub language_ids: Vec<String>,
    #[serde(default)]
    pub detection: Vec<String>,
    #[serde(default)]
    pub extensions: Vec<String>,
    #[serde(default)]
    pub display_name: Option<String>,
    #[serde(default)]
    pub operations: Vec<LspQueryOperation>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(in crate::config) enum LspQueryOperation {
    GoToDefinition,
    FindReferences,
    Hover,
    DocumentSymbol,
    WorkspaceSymbol,
    GoToImplementation,
    PrepareCallHierarchy,
    IncomingCalls,
    OutgoingCalls,
    Diagnostics,
}

fn is_true(value: &bool) -> bool {
    *value
}

impl From<ModelInfo> for ModelDeclaration34 {
    fn from(mut model: ModelInfo) -> Self {
        let effort = model
            .parameters
            .iter()
            .position(|p| p.name == "effort")
            .map(|i| model.parameters.remove(i));
        let default_binding = model.binding.transport == Default::default()
            && model.binding.request
                == ModelRequestProfile {
                    protocol: ModelProtocolOptions::ChatCompletions(ChatRequestOptions {
                        include_usage: true,
                        ..Default::default()
                    }),
                    ..Default::default()
                };
        // Historical config used TOML's absence for None, including nested price and
        // capability fields. Encode those groups through their original TOML contract.
        let mut capabilities = serde_json::json!(
            toml::Value::try_from(&model.capabilities).expect("schema 33 capabilities")
        );
        let mut price = serde_json::to_value(&model.pricing).expect("schema 33 pricing");
        prune_null_fields(&mut price);
        let default_capabilities = model.capabilities == Default::default();
        let default_price = model.pricing == ModelPricing::Unknown;
        let default_truncation = model.truncation_policy == Default::default();
        let mut old = serde_json::to_value(model).expect("schema 33 DTO supports JSON");
        let mut old = std::mem::take(old.as_object_mut().expect("schema 33 model object"));
        let mut base = serde_json::Map::new();
        base.insert(
            "slug".into(),
            old.remove("model_id").expect("required model ID"),
        );
        for key in [
            "display_name",
            "description",
            "context_window",
            "max_context_window",
            "auto_compact_token_limit",
            "truncation_policy",
        ] {
            if let Some(value) = old.remove(key).filter(|v| !v.is_null()) {
                base.insert(key.into(), value);
            }
        }
        // An empty historical label represented the absence of a display override.
        if base
            .get("display_name")
            .and_then(|v| v.as_str())
            .is_some_and(str::is_empty)
        {
            base.remove("display_name");
        }
        if let Some(text) = old
            .remove("base_instructions")
            .filter(|v| v.as_str().is_some_and(|s| !s.is_empty()))
        {
            base.insert(
                "model_messages".into(),
                serde_json::json!({"instructions_template": text}),
            );
        }
        if let Some(parameter) = effort {
            base.insert(
                "supported_reasoning_levels".into(),
                serde_json::json!(
                    parameter
                        .candidates
                        .into_iter()
                        .map(|effort| serde_json::json!({"effort": effort}))
                        .collect::<Vec<_>>()
                ),
            );
            if let Some(default) = parameter.default {
                base.insert("default_reasoning_level".into(), default.into());
            }
            if let Some(label) = parameter.label {
                old.insert("effort_label".into(), label.into());
            }
            if !parameter.wire.is_empty() {
                old.insert("effort_wire".into(), serde_json::json!(parameter.wire));
            }
        }
        if default_binding {
            // A schema 33 hand-written Chat binding can belong to a Responses account.
            old.insert(
                "binding".into(),
                serde_json::json!({"transport": {"protocol": "chat_completions"}}),
            );
        }
        if default_capabilities {
            old.remove("capabilities");
        } else {
            if let Some(tools) = capabilities
                .get_mut("tools")
                .and_then(|t| t.as_object_mut())
                && let Some(parallel) = tools.remove("parallel_tool_calls")
            {
                base.insert("supports_parallel_tool_calls".into(), parallel);
            }
            old.insert("capabilities".into(), capabilities);
        }
        if default_price {
            old.remove("pricing");
        } else {
            old.insert("pricing".into(), price);
        }
        if default_truncation {
            base.remove("truncation_policy");
        }
        old.remove("observation");
        old.retain(|_, v| !v.is_null());
        Self { base, extra: old }
    }
}

fn prune_null_fields(value: &mut serde_json::Value) {
    match value {
        serde_json::Value::Object(fields) => {
            fields.retain(|_, value| !value.is_null());
            fields.values_mut().for_each(prune_null_fields);
        }
        serde_json::Value::Array(values) => values.iter_mut().for_each(prune_null_fields),
        _ => {}
    }
}

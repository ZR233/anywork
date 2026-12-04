//! Shared persisted wire used by current codecs and frozen migrations.
//!
//! These are unchanged wire contracts, not mutable domain types. Preserve their Serde
//! strictness, defaults and field names for every historical schema that uses them;
//! introduce a distinct wire when a future format changes instead of mutating this one.
//! Historical-only values and all old-to-current conversions stay in `document_migration`.

use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};

/// Frozen authentication wire introduced by main schema 28.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) enum AuthenticationMethod {
    ApiKey,
    ChatGpt,
}

/// Frozen authentication metadata introduced by main schema 30.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(super) struct ChatGptAccountInfo30 {
    pub issuer: String,
    pub subject: String,
    pub client_id: String,
    pub email: Option<String>,
    pub plan_usage_enabled: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub codex: Option<CodexAccountInfo30>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(super) struct CodexAccountInfo30 {
    pub account_id: String,
    pub plan_type: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(super) enum StandaloneWebSearchDialect {
    OpenAiSearchApi,

    DeepSeekToolsApi,
    DeepSeekAnthropicMessages,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct WebSearchServiceCapabilities {
    #[serde(default)]
    pub hosted_responses: bool,
    #[serde(default)]
    pub hosted_dialect: HostedWebSearchDialect,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub standalone: Option<StandaloneWebSearchDialect>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(super) enum ImageGenerationDialect {
    OpenAiImages,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct ImageGenerationCapabilities {
    pub dialect: ImageGenerationDialect,

    pub model_prefixes: Vec<String>,

    pub preferred_models: Vec<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct ProtocolServiceCapabilities {
    #[serde(default)]
    pub files: FileUploadCapability,
    #[serde(default)]
    pub remote_compaction: bool,
    #[serde(default)]
    pub web_search: WebSearchServiceCapabilities,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub image_generation: Option<ImageGenerationCapabilities>,
    #[serde(default)]
    pub prompt_cache: PromptCacheServiceCapabilities,
    #[serde(default)]
    pub responses_tools: ResponsesHostedToolCapabilities,
    #[serde(default, rename = "historyInstructionRole")]
    pub history_instruction_role: HistoryInstructionRole,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) enum FileUploadCapability {
    #[default]
    None,
    DeepSeek,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct ResponsesHostedToolCapabilities {
    #[serde(default)]
    pub programmatic_tool_calling: bool,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(super) enum PromptCacheDialect {
    #[default]
    None,
    ImplicitPrefix,
    OpenAiPromptCacheKey,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct PromptCacheServiceCapabilities {
    #[serde(default)]
    pub dialect: PromptCacheDialect,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) enum HistoryInstructionRole {
    #[default]
    None,
    System,
    Developer,
}

#[derive(Debug, Clone, Copy, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub(super) enum ProtocolKind {
    OpenAi,
    DeepSeek,
    Zhipu,
    MiMo,
    Xai,
    Gemini,
    #[serde(rename = "minimax")]
    MiniMax,
    #[default]
    OpenAiCompatible,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(super) enum ConnectionMode {
    WebSocket,
    #[default]
    Http,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(super) enum ToolWirePolicy {
    NativeCustomTools,
    #[default]
    FunctionFallback,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(super) enum ApplyPatchToolType {
    Freeform,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(super) enum HostedWebSearchDialect {
    #[default]
    OpenAiResponses,
    DeepSeekResponses,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub(super) enum WebSearchContextSize {
    Low,
    Medium,
    High,
}

#[derive(Debug, Clone, Copy, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub(super) enum BillingKind {
    Metered,
    Subscription,

    NoCharge,
    #[default]
    Unknown,
}

#[derive(Debug, Clone, Copy, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(super) struct DelegationSettings {
    #[serde(default)]
    pub mode: DelegationMode,

    #[serde(default)]
    pub preference: DelegationPreference,
}

#[derive(Debug, Clone, Copy, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub(super) enum DelegationMode {
    #[default]
    Profile,

    Automatic,
}

#[derive(Debug, Clone, Copy, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub(super) enum DelegationPreference {
    Economy,
    #[default]
    Balanced,
    Fast,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) enum AgentWorkspaceMode {
    Unrestricted,

    #[default]
    Directory,

    Worktree,

    Review,
}

pub(super) const fn default_true() -> bool {
    true
}

#[derive(Debug, Clone, Copy, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub(super) enum WebSearchMode {
    Disabled,
    #[default]
    Cached,
    Indexed,
    Live,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub(super) struct WebSearchLocation {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub country: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub region: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub city: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub timezone: Option<String>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub(super) struct WebSearchConfig {
    #[serde(default)]
    pub mode: WebSearchMode,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub context_size: Option<WebSearchContextSize>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub allowed_domains: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub location: Option<WebSearchLocation>,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub(super) enum StudioUiLanguage {
    System,
    Zh,
    En,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub(super) struct StudioUiConfig {
    // Optional so historical documents keep their original shape; the domain
    // supplies System when this additive preference was not present.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub language: Option<StudioUiLanguage>,
    #[serde(default = "default_true")]
    pub follow_active_turn: bool,
    #[serde(default)]
    pub compact_timeline: bool,
    #[serde(default)]
    pub sidebar_width: Option<u16>,
    #[serde(default)]
    pub pinned_thread_ids: Vec<String>,
    #[serde(default)]
    pub pinned_project_ids: Vec<String>,
}

impl Default for StudioUiConfig {
    fn default() -> Self {
        Self {
            language: None,
            follow_active_turn: true,
            compact_timeline: false,
            sidebar_width: None,
            pinned_thread_ids: Vec::new(),
            pinned_project_ids: Vec::new(),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub(super) struct DeepSeekWebSearchConfig {
    #[serde(default = "default_true")]
    pub enabled: bool,
    #[serde(default = "default_true")]
    pub fetch_enabled: bool,
}

impl Default for DeepSeekWebSearchConfig {
    fn default() -> Self {
        Self {
            enabled: true,
            fetch_enabled: true,
        }
    }
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub(super) struct RuntimeConfigCurrent {
    #[serde(default, skip_serializing_if = "is_default")]
    pub permission_mode: PermissionMode,
    #[serde(default, skip_serializing_if = "is_default")]
    pub tool_capabilities: ToolCapabilityConfig,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub active_skills: Vec<String>,
    #[serde(default, skip_serializing_if = "is_default")]
    pub openai_compaction_mode: OpenAiCompactionMode,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub(super) struct InstructionsConfig {
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub base_override: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub developer: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub user: String,
    #[serde(default = "default_project_doc_max_bytes")]
    pub project_doc_max_bytes: usize,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub project_doc_fallback_filenames: Vec<String>,
}

impl Default for InstructionsConfig {
    fn default() -> Self {
        Self {
            base_override: String::new(),
            developer: String::new(),
            user: String::new(),
            project_doc_max_bytes: default_project_doc_max_bytes(),
            project_doc_fallback_filenames: Vec::new(),
        }
    }
}

fn default_project_doc_max_bytes() -> usize {
    crate::config::DEFAULT_PROJECT_DOC_MAX_BYTES
}

#[cfg(test)]
#[test]
fn omitted_project_doc_limit_matches_current_default() {
    let missing = toml::from_str::<InstructionsConfig>("").expect("legacy instructions");
    let expected = crate::config::InstructionsConfig::default().project_doc_max_bytes;
    assert_eq!(missing.project_doc_max_bytes, expected);
    assert_eq!(
        InstructionsConfig::default().project_doc_max_bytes,
        expected
    );
}

#[derive(Debug, Clone, Copy, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "kebab-case")]
pub(super) enum PermissionMode {
    #[default]
    RequestApproval,
    AutoReview,
    FullAccess,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(super) enum OpenAiCompactionMode {
    #[default]
    RemoteV2,
    Local,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub(super) struct ToolCapabilityConfig {
    #[serde(default = "default_true")]
    pub exec: bool,
    #[serde(default = "default_true")]
    pub workspace_files: bool,
    #[serde(default = "default_true")]
    pub skills: bool,
    #[serde(default = "default_true")]
    pub mcp: bool,
    #[serde(default = "default_true")]
    pub lsp: bool,
    #[serde(default = "default_true")]
    pub ask_user: bool,
    #[serde(default)]
    pub git: bool,
}

impl Default for ToolCapabilityConfig {
    fn default() -> Self {
        Self {
            exec: true,
            workspace_files: true,
            skills: true,
            mcp: true,
            lsp: true,
            ask_user: true,
            git: false,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct SkillsConfigCurrent {
    #[serde(default = "default_true")]
    pub enabled: bool,
    #[serde(default = "default_true")]
    pub auto_learn: bool,
    #[serde(default)]
    pub system: SystemSkillsConfig,
    #[serde(default = "default_project_skills_dir")]
    pub project_dir: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub external_dirs: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub disabled: Vec<String>,
    #[serde(default = "default_auto_learn_min_tool_calls")]
    pub auto_learn_min_tool_calls: u32,
}

impl Default for SkillsConfigCurrent {
    fn default() -> Self {
        Self {
            enabled: true,
            auto_learn: true,
            system: SystemSkillsConfig::default(),
            project_dir: default_project_skills_dir(),
            external_dirs: Vec::new(),
            disabled: Vec::new(),
            auto_learn_min_tool_calls: default_auto_learn_min_tool_calls(),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub(super) struct SystemSkillsConfig {
    #[serde(default = "default_true")]
    pub enabled: bool,
}

impl Default for SystemSkillsConfig {
    fn default() -> Self {
        Self { enabled: true }
    }
}

pub(super) fn default_project_skills_dir() -> String {
    ".agents/skills".to_string()
}

pub(super) fn default_auto_learn_min_tool_calls() -> u32 {
    5
}

pub(super) fn is_default<T: Default + PartialEq>(value: &T) -> bool {
    value == &T::default()
}

/// Schema 34 model document. Values introduced by the provider stay inside the Codex base.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct ModelDeclaration34 {
    pub base: serde_json::Map<String, serde_json::Value>,
    #[serde(default, skip_serializing_if = "serde_json::Map::is_empty")]
    pub extra: serde_json::Map<String, serde_json::Value>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Route {
    pub(super) account_id: String,
    pub(super) model_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(super) effort: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
#[serde(bound(deserialize = "A: Deserialize<'de>"))]
pub(super) struct Models<A> {
    pub(super) accounts: BTreeMap<String, A>,
    #[serde(default)]
    pub(super) routes: BTreeMap<String, Route>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "source", rename_all = "snake_case", deny_unknown_fields)]
#[serde(bound(deserialize = "M: Deserialize<'de>"))]
pub(super) enum Catalog<M> {
    Bundled {
        catalog: String,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        additional_models: Vec<M>,
        #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
        connection_overrides: BTreeMap<String, ConnectionMode>,
        #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
        auto_compact_overrides: BTreeMap<String, u64>,
    },
    Explicit {
        models: Vec<M>,
        #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
        connection_overrides: BTreeMap<String, ConnectionMode>,
        #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
        auto_compact_overrides: BTreeMap<String, u64>,
    },
}

impl<M> Catalog<M> {
    pub(super) fn map<N>(self, convert: impl Fn(M) -> N) -> Catalog<N> {
        match self {
            Self::Bundled {
                catalog,
                additional_models,
                connection_overrides,
                auto_compact_overrides,
            } => Catalog::Bundled {
                catalog,
                additional_models: additional_models.into_iter().map(convert).collect(),
                connection_overrides,
                auto_compact_overrides,
            },
            Self::Explicit {
                models,
                connection_overrides,
                auto_compact_overrides,
            } => Catalog::Explicit {
                models: models.into_iter().map(convert).collect(),
                connection_overrides,
                auto_compact_overrides,
            },
        }
    }
}

#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
#[serde(tag = "source", rename_all = "snake_case", deny_unknown_fields)]
pub(super) enum Capabilities {
    PresetDefaults,
    #[default]
    TemplateDefaults,
    Explicit(ProtocolServiceCapabilities),
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct MainWire<M> {
    pub(super) models: Models<Account<M>>,
    #[serde(default)]
    pub(super) delegation: DelegationSettings,
    #[serde(default)]
    pub(super) mode_model_routes: BTreeMap<String, Route>,
    #[serde(default, skip_serializing_if = "BTreeSet::is_empty")]
    pub(super) disabled_system_agents: BTreeSet<String>,
    #[serde(default)]
    pub(super) web_search: WebSearchConfig,
    #[serde(default)]
    pub(super) deepseek_web_search: DeepSeekWebSearchConfig,
    #[serde(default, skip_serializing_if = "is_default")]
    pub(super) runtime: RuntimeConfigCurrent,
    #[serde(default, skip_serializing_if = "is_default")]
    pub(super) instructions: InstructionsConfig,
    #[serde(default, skip_serializing_if = "is_default")]
    pub(super) skills: SkillsConfigCurrent,
    #[serde(default, skip_serializing_if = "is_default")]
    pub(super) ui: StudioUiConfig,
}

/// Shared unchanged account fields; each format still declares its own version-specific fields.
macro_rules! account {
    ($(#[$attribute:meta])* $visibility:vis $name:ident, $($extras:tt)*) => {
        #[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
        #[serde(deny_unknown_fields)]
        #[serde(bound(deserialize = "M: Deserialize<'de>"))]
        $(#[$attribute])*
        $visibility struct $name<M> {
            #[serde(default)]
            pub(in crate::config) protocol: $crate::config::document_wire::ProtocolKind,
            #[serde(default, skip_serializing_if = "Option::is_none")]
            pub(in crate::config) template: Option<String>,
            pub(in crate::config) name: String,
            pub(in crate::config) base_url: String,
            #[serde(default, skip_serializing_if = "Option::is_none")]
            pub(in crate::config) bearer_token: Option<String>,
            #[serde(default, skip_serializing_if = "Option::is_none")]
            pub(in crate::config) bearer_token_env: Option<String>,
            #[serde(default, skip_serializing_if = "Option::is_none")]
            pub(in crate::config) http_headers: Option<BTreeMap<String, String>>,
            #[serde(default)]
            pub(in crate::config) tool_wire_policy: $crate::config::document_wire::ToolWirePolicy,
            #[serde(default, skip_serializing_if = "Option::is_none")]
            pub(in crate::config) apply_patch_tool_type: Option<$crate::config::document_wire::ApplyPatchToolType>,
            #[serde(default)]
            pub(in crate::config) capabilities: $crate::config::document_wire::Capabilities,
            pub(in crate::config) catalog: $crate::config::document_wire::Catalog<M>,
            #[serde(default, skip_serializing_if = "Option::is_none")]
            pub(in crate::config) billing_kind: Option<$crate::config::document_wire::BillingKind>,
            $($extras)*
        }
    };
}

pub(super) use account;

account!(pub(super) Account,
    pub(super) authentication: AuthenticationMethod,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(super) chatgpt_account: Option<ChatGptAccountInfo30>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub(super) model_enabled_overrides: BTreeMap<String, bool>,
);

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct ProfileNativeWire {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(super) route: Option<ProfileRouteWire>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(super) system_instructions: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct ProfileRouteWire {
    pub(super) account_id: String,
    pub(super) model_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(super) effort: Option<String>,
}

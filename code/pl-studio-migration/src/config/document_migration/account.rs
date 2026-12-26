//! Frozen account wire for historical Studio config documents.

use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashMap};

use super::wire::ConnectionMode;
use pl_model::config::{
    AccountAuthenticationMethod, AccountCapabilitySelection, AccountTemplateId,
};
use pl_model::model::BillingPolicy;
use pl_model::protocol::ProtocolId;

/// Frozen authentication wire introduced by main schema 28.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum AuthenticationMethod {
    ApiKey,
    ChatGpt,
}

/// Frozen authentication metadata introduced by main schema 30.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ChatGptAccountInfo30 {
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
pub struct CodexAccountInfo30 {
    pub account_id: String,
    pub plan_type: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum StandaloneWebSearchDialect {
    OpenAiSearchApi,

    DeepSeekToolsApi,
    DeepSeekAnthropicMessages,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct WebSearchServiceCapabilities {
    #[serde(default)]
    pub hosted_responses: bool,
    #[serde(default)]
    pub hosted_dialect: HostedWebSearchDialect,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub standalone: Option<StandaloneWebSearchDialect>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ImageGenerationDialect {
    OpenAiImages,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ImageGenerationCapabilities {
    pub dialect: ImageGenerationDialect,

    pub model_prefixes: Vec<String>,

    pub preferred_models: Vec<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ProtocolServiceCapabilities {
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
pub enum FileUploadCapability {
    #[default]
    None,
    DeepSeek,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ResponsesHostedToolCapabilities {
    #[serde(default)]
    pub programmatic_tool_calling: bool,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PromptCacheDialect {
    #[default]
    None,
    ImplicitPrefix,
    OpenAiPromptCacheKey,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PromptCacheServiceCapabilities {
    #[serde(default)]
    pub dialect: PromptCacheDialect,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum HistoryInstructionRole {
    #[default]
    None,
    System,
    Developer,
}

#[derive(Debug, Clone, Copy, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum ProtocolKind {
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

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ToolWirePolicy {
    NativeCustomTools,
    #[default]
    FunctionFallback,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ApplyPatchToolType {
    Freeform,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum HostedWebSearchDialect {
    #[default]
    OpenAiResponses,
    DeepSeekResponses,
}

#[derive(Debug, Clone, Copy, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub enum BillingKind {
    Metered,
    Subscription,

    NoCharge,
    #[default]
    Unknown,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "source", rename_all = "snake_case", deny_unknown_fields)]
#[serde(bound(deserialize = "M: Deserialize<'de>"))]
pub enum Catalog<M> {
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

#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
#[serde(tag = "source", rename_all = "snake_case", deny_unknown_fields)]
pub enum Capabilities {
    PresetDefaults,
    #[default]
    TemplateDefaults,
    Explicit(ProtocolServiceCapabilities),
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
#[serde(bound(deserialize = "M: Deserialize<'de>"))]
pub(super) struct Account<M> {
    #[serde(default)]
    pub protocol: ProtocolKind,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub template: Option<String>,
    pub name: String,
    pub base_url: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bearer_token: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bearer_token_env: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub http_headers: Option<BTreeMap<String, String>>,
    #[serde(default)]
    pub tool_wire_policy: ToolWirePolicy,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub apply_patch_tool_type: Option<ApplyPatchToolType>,
    #[serde(default)]
    pub capabilities: Capabilities,
    pub catalog: Catalog<M>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub billing_kind: Option<BillingKind>,

    pub authentication: AuthenticationMethod,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub chatgpt_account: Option<ChatGptAccountInfo30>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub model_enabled_overrides: BTreeMap<String, bool>,
}

/// Frozen schema 36 account wire.
///
/// Schema 36 used the account shape of that schema. The wire states its own fields
/// instead of borrowing the current account type: a later account field must not
/// silently widen what a historical document may contain. The nested value types below
/// did not change since schema 36, so they are reused from the current type system; the
/// frozen copies in this module serve the older schemas only.
macro_rules! frozen_account {
    ($name:ident, $($extra:tt)*) => {
        #[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
        #[serde(deny_unknown_fields)]
        pub(super) struct $name {
            #[serde(default = "default_enabled", skip_serializing_if = "is_enabled")]
            pub enabled: bool,
            #[serde(default)]
            pub authentication: AccountAuthenticationMethod,
            #[serde(default = "default_protocol")]
            pub protocol: ProtocolId,
            #[serde(default, skip_serializing_if = "Option::is_none")]
            pub billing_policy: Option<BillingPolicy>,
            #[serde(default, skip_serializing_if = "Option::is_none")]
            pub template: Option<AccountTemplateId>,
            pub name: String,
            pub base_url: String,
            #[serde(default, skip_serializing_if = "Option::is_none")]
            pub bearer_token: Option<String>,
            #[serde(default, skip_serializing_if = "Option::is_none")]
            pub bearer_token_env: Option<String>,
            #[serde(default, skip_serializing_if = "Option::is_none")]
            pub http_headers: Option<HashMap<String, String>>,
            #[serde(default)]
            pub tool_wire_policy: pl_model::protocol::ToolWirePolicy,
            #[serde(default, skip_serializing_if = "Option::is_none")]
            pub apply_patch_tool_type: Option<pl_model::protocol::ApplyPatchToolType>,
            #[serde(default)]
            pub capabilities: AccountCapabilitySelection,
            pub catalog: Catalog<serde_json::Value>,
            #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
            pub model_enabled_overrides: BTreeMap<String, bool>,
            $($extra)*
        }
    };
}

frozen_account!(
    Account36,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub chatgpt_account: Option<ChatGptAccountInfo30>,
);
frozen_account!(
    Account37,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub chatgpt_account: Option<ChatGptAccountInfo30>,
    #[serde(default, skip_serializing_if = "pl_model::config::RemoteCompactionPolicy::is_auto")]
    pub remote_compaction_policy: pl_model::config::RemoteCompactionPolicy,
);

frozen_account!(
    Account38,
    #[serde(default, skip_serializing_if = "pl_model::config::RemoteCompactionPolicy::is_auto")]
    pub remote_compaction_policy: pl_model::config::RemoteCompactionPolicy,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub chatgpt_account: Option<pl_studio_protocol::ChatGptAccountInfo>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub chatgpt_needs_migration: bool,
);

frozen_account!(
    Account39,
    #[serde(default,skip_serializing_if="Option::is_none")]
    pub response_idle_timeout_secs:Option<u64>,
    #[serde(default, skip_serializing_if = "pl_model::config::RemoteCompactionPolicy::is_auto")]
    pub remote_compaction_policy: pl_model::config::RemoteCompactionPolicy,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub chatgpt_account: Option<pl_studio_protocol::ChatGptAccountInfo>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub chatgpt_needs_migration: bool,
);

fn default_enabled() -> bool {
    true
}

fn is_enabled(enabled: &bool) -> bool {
    *enabled
}

fn default_protocol() -> ProtocolId {
    pl_model::protocol::providers::openai::COMPATIBLE_ID
}

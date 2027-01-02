//! Shared persisted wire used by current codecs and frozen migrations.
//!
//! These are unchanged wire contracts, not mutable domain types. Preserve their Serde
//! strictness, defaults and field names for every historical schema that uses them;
//! introduce a distinct wire when a future format changes instead of mutating this one.
//! Historical-only values and all old-to-current conversions stay in `document_migration`.
//!
//! [`MainWire`] and [`LegacyRuntimeConfig`] are the frozen schema <= 36 wire: they still
//! carry the historical global OpenAI compaction selection so old documents keep decoding.
//! The current schema uses [`CurrentMainWire`] and [`CurrentRuntimeConfig`], which no longer
//! accept that global field.

use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};

use pl_model::config::AccountId;
use pl_studio_protocol::StudioReadAloudVoice;

#[derive(Debug, Clone, Copy, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct DelegationSettings {
    #[serde(default)]
    pub mode: DelegationMode,

    #[serde(default)]
    pub preference: DelegationPreference,
}

#[derive(Debug, Clone, Copy, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub enum DelegationMode {
    #[default]
    Profile,

    Automatic,
}

#[derive(Debug, Clone, Copy, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub enum DelegationPreference {
    Economy,
    #[default]
    Balanced,
    Fast,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum AgentWorkspaceMode {
    Unrestricted,

    #[default]
    Directory,

    Worktree,

    Review,
}

pub const fn default_true() -> bool {
    true
}

#[derive(Debug, Clone, Copy, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum WebSearchMode {
    Disabled,
    #[default]
    Cached,
    Indexed,
    Live,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct WebSearchLocation {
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
pub struct WebSearchConfig {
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
pub enum StudioUiLanguage {
    System,
    Zh,
    En,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct StudioUiConfig {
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
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub chat_gpt_plan_acknowledged_users: Vec<String>,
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
            chat_gpt_plan_acknowledged_users: Vec::new(),
        }
    }
}

/// Current UI wire. Unknown retired UI keys are still ignored by the flattened UI wire.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct CurrentStudioUiConfig {
    #[serde(flatten)]
    pub existing: StudioUiConfig,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub speech_input_account_id: Option<AccountId>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub read_aloud_account_id: Option<AccountId>,
    #[serde(default, skip_serializing_if = "is_default")]
    pub read_aloud_voice: StudioReadAloudVoice,
    #[serde(default = "default_true", skip_serializing_if = "is_true")]
    pub interaction_sound: bool,
    #[serde(default = "default_true", skip_serializing_if = "is_true")]
    pub keep_screen_awake: bool,
}

impl Default for CurrentStudioUiConfig {
    fn default() -> Self {
        StudioUiConfig::default().into()
    }
}

impl From<StudioUiConfig> for CurrentStudioUiConfig {
    fn from(existing: StudioUiConfig) -> Self {
        Self {
            existing,
            speech_input_account_id: None,
            read_aloud_account_id: None,
            read_aloud_voice: StudioReadAloudVoice::default(),
            interaction_sound: true,
            keep_screen_awake: true,
        }
    }
}

pub const fn is_true(value: &bool) -> bool {
    *value
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct DeepSeekWebSearchConfig {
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

/// Frozen schema <= 36 runtime wire.
///
/// It still carries the historical global OpenAI compaction selection. Only frozen
/// migrations decode it; the current schema never reads or writes that field.
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct LegacyRuntimeConfig {
    #[serde(default, skip_serializing_if = "is_default")]
    pub permission_mode: PermissionMode,
    #[serde(default, skip_serializing_if = "is_default")]
    pub tool_capabilities: ToolCapabilityConfig,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub active_skills: Vec<String>,
    #[serde(default, skip_serializing_if = "is_default")]
    pub openai_compaction_mode: LegacyOpenAiCompactionMode,
}

/// Current runtime wire.
///
/// The global OpenAI compaction selection moved to the account level, so this wire no
/// longer has the field and rejects documents that still carry it.
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct CurrentRuntimeConfig {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub remote_mount_enabled: Option<bool>,
    #[serde(default, skip_serializing_if = "is_default")]
    pub permission_mode: PermissionMode,
    #[serde(default, skip_serializing_if = "is_default")]
    pub tool_capabilities: ToolCapabilityConfig,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub active_skills: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct InstructionsConfig {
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
    crate::DEFAULT_PROJECT_DOC_MAX_BYTES
}

#[derive(Debug, Clone, Copy, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "kebab-case")]
pub enum PermissionMode {
    #[default]
    RequestApproval,
    AutoReview,
    FullAccess,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum LegacyOpenAiCompactionMode {
    #[default]
    RemoteV2,
    Local,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct ToolCapabilityConfig {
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
pub struct SkillsConfigCurrent {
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
pub struct SystemSkillsConfig {
    #[serde(default = "default_true")]
    pub enabled: bool,
}

impl Default for SystemSkillsConfig {
    fn default() -> Self {
        Self { enabled: true }
    }
}

pub fn default_project_skills_dir() -> String {
    ".agents/skills".to_string()
}

pub fn default_auto_learn_min_tool_calls() -> u32 {
    5
}

pub fn is_default<T: Default + PartialEq>(value: &T) -> bool {
    value == &T::default()
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Route {
    pub account_id: String,
    pub model_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub effort: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
#[serde(bound(deserialize = "A: Deserialize<'de>"))]
pub struct Models<A> {
    pub accounts: BTreeMap<String, A>,
    #[serde(default)]
    pub routes: BTreeMap<String, Route>,
}

/// Frozen schema <= 36 main document wire.
///
/// Historical migrations decode old documents with it. The current schema uses
/// [`CurrentMainWire`]; the two are separate contracts because the runtime section
/// changed shape.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MainWire<A> {
    pub models: Models<A>,
    #[serde(default)]
    pub delegation: DelegationSettings,
    #[serde(default)]
    pub mode_model_routes: BTreeMap<String, Route>,
    #[serde(default, skip_serializing_if = "BTreeSet::is_empty")]
    pub disabled_system_agents: BTreeSet<String>,
    #[serde(default)]
    pub web_search: WebSearchConfig,
    #[serde(default)]
    pub deepseek_web_search: DeepSeekWebSearchConfig,
    #[serde(default, skip_serializing_if = "is_default")]
    pub runtime: LegacyRuntimeConfig,
    #[serde(default, skip_serializing_if = "is_default")]
    pub instructions: InstructionsConfig,
    #[serde(default, skip_serializing_if = "is_default")]
    pub skills: SkillsConfigCurrent,
    #[serde(default, skip_serializing_if = "is_default")]
    pub ui: StudioUiConfig,
}

/// Current main document wire.
///
/// The current wire no longer accepts global OpenAI compaction and includes new UI preferences.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CurrentMainWire<A> {
    pub models: Models<A>,
    #[serde(default)]
    pub delegation: DelegationSettings,
    #[serde(default)]
    pub mode_model_routes: BTreeMap<String, Route>,
    #[serde(default, skip_serializing_if = "BTreeSet::is_empty")]
    pub disabled_system_agents: BTreeSet<String>,
    #[serde(default)]
    pub web_search: WebSearchConfig,
    #[serde(default)]
    pub deepseek_web_search: DeepSeekWebSearchConfig,
    #[serde(default, skip_serializing_if = "is_default")]
    pub runtime: CurrentRuntimeConfig,
    #[serde(default, skip_serializing_if = "is_default")]
    pub instructions: InstructionsConfig,
    #[serde(default, skip_serializing_if = "is_default")]
    pub skills: SkillsConfigCurrent,
    #[serde(default, skip_serializing_if = "is_default")]
    pub ui: CurrentStudioUiConfig,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ProfileNativeWire {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub route: Option<ProfileRouteWire>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub system_instructions: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ProfileRouteWire {
    pub account_id: String,
    pub model_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub effort: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum WebSearchContextSize {
    Low,
    Medium,
    High,
}

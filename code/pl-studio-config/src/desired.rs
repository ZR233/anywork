//! Desired Studio configuration values and their product-neutral validation.

use std::collections::{BTreeMap, BTreeSet};

use pl_model::config::{
    AccountConfig, AccountId, AgentModelConfig, AgentRoleId, ModelRouteConfig, ReasoningEffort,
};
use pl_protocol::{DelegationSettings, PureError, Result};
use pl_studio_protocol::{StudioReadAloudVoice, StudioUiLanguage, ThreadModeId};
use pl_tool::{search::WebSearchConfig, skill::SkillsConfig, workspace::ToolCapabilityConfig};
use serde::{Deserialize, Serialize};

use crate::{DEFAULT_PROJECT_DOC_MAX_BYTES, STUDIO_CONFIG_SCHEMA_VERSION};

/// 会话级权限模式。
///
/// Pure v1 只实现本地策略层，不提供 OS 沙箱。该模式决定 workspace 外访问
/// 是请求用户审批、请求 reviewer 审批，还是直接放行。
#[derive(Debug, Clone, Copy, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "kebab-case")]
pub enum PermissionMode {
    #[default]
    RequestApproval,
    AutoReview,
    FullAccess,
}

impl PermissionMode {
    pub fn label(self) -> &'static str {
        match self {
            Self::RequestApproval => "request-approval",
            Self::AutoReview => "auto-review",
            Self::FullAccess => "full-access",
        }
    }

    pub fn from_label(label: &str) -> Option<Self> {
        match label {
            "request-approval" => Some(Self::RequestApproval),
            "auto-review" => Some(Self::AutoReview),
            "full-access" => Some(Self::FullAccess),
            _ => None,
        }
    }

    pub fn is_default(&self) -> bool {
        matches!(self, Self::RequestApproval)
    }
}

const DEFAULT_ACCOUNT_ID: &str = "deepseek";
/// Historical root route identity; unlike Agent declarations it is not a child Profile.
pub const ROOT_AGENT_ROUTE_KEY: &str = "planner";

pub fn root_agent_route_id() -> AgentRoleId {
    AgentRoleId::new(ROOT_AGENT_ROUTE_KEY).expect("reserved root Agent route id must be valid")
}

/// Studio UI 本地偏好，与其余 desired settings 一起保存。
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct StudioUiConfig {
    #[serde(default)]
    pub language: StudioUiLanguage,
    #[serde(default = "default_true")]
    pub follow_active_turn: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub speech_input_account_id: Option<AccountId>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub read_aloud_account_id: Option<AccountId>,
    #[serde(default, skip_serializing_if = "crate::document_wire::is_default")]
    pub read_aloud_voice: StudioReadAloudVoice,
    #[serde(
        default = "default_true",
        skip_serializing_if = "crate::document_wire::is_true"
    )]
    pub interaction_sound: bool,
    #[serde(
        default = "default_true",
        skip_serializing_if = "crate::document_wire::is_true"
    )]
    pub keep_screen_awake: bool,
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
            language: StudioUiLanguage::System,
            follow_active_turn: true,
            speech_input_account_id: None,
            read_aloud_account_id: None,
            read_aloud_voice: StudioReadAloudVoice::default(),
            interaction_sound: true,
            keep_screen_awake: true,
            compact_timeline: false,
            sidebar_width: None,
            pinned_thread_ids: Vec::new(),
            pinned_project_ids: Vec::new(),
            chat_gpt_plan_acknowledged_users: Vec::new(),
        }
    }
}

impl StudioUiConfig {
    fn is_default(&self) -> bool {
        self == &Self::default()
    }
}

const fn default_true() -> bool {
    true
}

/// DeepSeek Search & Fetch 的两个独立产品开关。
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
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

/// anywork 的完整配置文档。
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct StudioConfig {
    pub schema_version: u32,
    pub models: AgentModelConfig,
    #[serde(default)]
    pub delegation: DelegationSettings,
    #[serde(default)]
    pub mode_model_routes: BTreeMap<ThreadModeId, ModelRouteConfig>,
    /// Rust 内置 Agent 只能在这里禁用；其余字段不可覆盖，也不存在删除语义。
    #[serde(default, skip_serializing_if = "BTreeSet::is_empty")]
    pub disabled_system_agents: BTreeSet<String>,
    #[serde(default)]
    pub web_search: WebSearchConfig,
    #[serde(default)]
    pub deepseek_web_search: DeepSeekWebSearchConfig,
    #[serde(default, skip_serializing_if = "RuntimeConfig::is_empty")]
    pub runtime: RuntimeConfig,
    #[serde(default, skip_serializing_if = "InstructionsConfig::is_default")]
    pub instructions: InstructionsConfig,
    #[serde(default, skip_serializing_if = "SkillsConfig::is_default")]
    pub skills: SkillsConfig,
    #[serde(default, skip_serializing_if = "StudioUiConfig::is_default")]
    pub ui: StudioUiConfig,
}

impl StudioConfig {
    pub fn default_config() -> Result<Self> {
        let definition = pl_model::model::bundled_model_definition(DEFAULT_ACCOUNT_ID)?;
        let account_id =
            AccountId::new(DEFAULT_ACCOUNT_ID).expect("Studio 内置 account id 必须有效");
        let account = AccountConfig::deepseek_template();
        let route = ModelRouteConfig {
            account_id: account_id.clone(),
            model_id: definition.suggested_model,
            effort: definition.suggested_effort.map(ReasoningEffort::new),
        };
        Ok(Self {
            schema_version: STUDIO_CONFIG_SCHEMA_VERSION,
            delegation: DelegationSettings::default(),
            models: AgentModelConfig {
                accounts: BTreeMap::from([(account_id, account)]),
                routes: BTreeMap::new(),
            },
            mode_model_routes: BTreeMap::from([(ThreadModeId::auto(), route)]),
            disabled_system_agents: BTreeSet::new(),
            web_search: WebSearchConfig::default(),
            deepseek_web_search: DeepSeekWebSearchConfig::default(),
            runtime: RuntimeConfig::default(),
            instructions: InstructionsConfig::default(),
            skills: SkillsConfig::default(),
            ui: StudioUiConfig::default(),
        })
    }

    pub fn validate(
        &self,
        system_profile_ids: impl Fn() -> Result<BTreeSet<String>>,
    ) -> Result<()> {
        self.validate_declarations(system_profile_ids)?;
        self.models.validate()?;
        for route in self.mode_model_routes.values() {
            self.models.resolve_route(root_agent_route_id(), route)?;
        }
        Ok(())
    }

    /// Validates desired integrity while retaining externally unavailable selections.
    pub fn validate_declarations(
        &self,
        system_profile_ids: impl Fn() -> Result<BTreeSet<String>>,
    ) -> Result<()> {
        if self.schema_version != STUDIO_CONFIG_SCHEMA_VERSION {
            return Err(PureError::ConfigError(format!(
                "unsupported Studio config schema version: {}",
                self.schema_version
            )));
        }
        self.models.validate_declarations()?;
        let system_profile_ids = system_profile_ids()?;
        if let Some(profile_id) = self
            .disabled_system_agents
            .iter()
            .find(|profile_id| !system_profile_ids.contains(*profile_id))
        {
            return Err(PureError::ConfigError(format!(
                "disabled_system_agents contains unknown system Agent `{profile_id}`"
            )));
        }
        for (role, route) in &self.models.routes {
            if !system_profile_ids.contains(role.as_str()) {
                return Err(PureError::ConfigError(format!(
                    "models.routes contains unsupported child role: {role}"
                )));
            }
            self.models.route_availability(route)?;
        }
        if !self.mode_model_routes.contains_key(&ThreadModeId::auto()) {
            return Err(PureError::ConfigError(
                "mode_model_routes must define mode.auto".to_string(),
            ));
        }
        for route in self.mode_model_routes.values() {
            self.models.route_availability(route)?;
        }
        pl_tool::skill::validate_skills_config(&self.skills)?;
        Ok(())
    }

    pub fn mode_model_route(&self, mode: &ThreadModeId) -> Result<&ModelRouteConfig> {
        self.mode_model_routes
            .get(mode)
            .or_else(|| self.mode_model_routes.get(&ThreadModeId::auto()))
            .ok_or_else(|| PureError::ConfigError("missing model route for mode.auto".to_string()))
    }
}

/// Persisted Studio execution policy.
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct RuntimeConfig {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub remote_mount_enabled: Option<bool>,
    #[serde(default, skip_serializing_if = "PermissionMode::is_default")]
    pub permission_mode: PermissionMode,
    #[serde(default, skip_serializing_if = "ToolCapabilityConfig::is_default")]
    pub tool_capabilities: ToolCapabilityConfig,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub active_skills: Vec<String>,
}

impl RuntimeConfig {
    pub fn is_empty(&self) -> bool {
        self.remote_mount_enabled.is_none()
            && self.permission_mode.is_default()
            && self.tool_capabilities.is_default()
            && self.active_skills.is_empty()
    }

    /// 本版本产品策略固定完全访问：Studio GUI 不再暴露权限模式选择，执行路径恒用 `full-access`。
    ///
    /// 保留 `permission_mode` 字段与三值语义以便将来恢复；这里只归一化 effective 运行时配置，
    /// 不改写持久化的 desired/canonical 配置。
    pub fn enforce_fixed_permission_mode(&mut self) {
        self.permission_mode = PermissionMode::FullAccess;
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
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
            project_doc_max_bytes: DEFAULT_PROJECT_DOC_MAX_BYTES,
            project_doc_fallback_filenames: Vec::new(),
        }
    }
}

impl InstructionsConfig {
    pub fn is_default(&self) -> bool {
        self == &Self::default()
    }
}

fn default_project_doc_max_bytes() -> usize {
    DEFAULT_PROJECT_DOC_MAX_BYTES
}

/// DeepSeek 搜索工具的选项投影：配置域是这份声明的唯一来源。
pub fn deepseek_search_options(config: &StudioConfig) -> pl_tool::search::WebSearchDeepSeekOptions {
    pl_tool::search::WebSearchDeepSeekOptions {
        enabled: config.deepseek_web_search.enabled,
        fetch_enabled: config.deepseek_web_search.fetch_enabled,
    }
}

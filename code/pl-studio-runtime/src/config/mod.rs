//! anywork 产品配置。
//!
//! `pl-model` 定义可 serde 的模型路由值对象；本模块组合 Studio 的运行时、
//! instructions、skills、MCP 与 UI 配置，并独占文件格式、schema 版本和默认角色。

pub mod acp;
pub mod acp_resource;
mod agent_profile;
mod bot_credentials;
mod chatgpt;
mod credential;
pub(crate) mod credential_commit;
mod current_document;
mod document_migration;
mod fs_util;
pub mod mcp;
pub mod mcp_document;
pub mod mcp_resource;
pub use fs_util::document_revision;
pub(crate) use fs_util::read_optional_file;
pub(crate) mod model_catalog;
mod profiles_resource;
mod runtime;
#[cfg(feature = "config-document-migration")]
mod schema_migration;
mod store;

use std::collections::{BTreeMap, BTreeSet};

use crate::approval::PermissionMode;
use crate::mode::ThreadModeId;
use crate::{PureError, Result};
use pl_tool::search::WebSearchConfig;
use pl_tool::workspace::ToolCapabilityConfig;

use pl_tool::skill::SkillsConfig;

use pl_model::completion::OpenAiCompactionMode;
use pl_model::config::{AccountConfig, AgentModelConfig};
use serde::{Deserialize, Serialize};

#[cfg(feature = "config-document-migration")]
pub(crate) use agent_profile::validate_user_agent_profile_id;
pub use agent_profile::{
    AgentProfileCatalog, AgentProfileDiagnostic, UserAgentProfile, is_system_profile_id,
    resolve_profile_route, save_user_agent_profile, system_profile_ids,
};
pub(crate) use agent_profile::{
    effective_system_profile_route, system_agent_profile, system_agent_profiles,
};
pub use mcp::{build_builtin_effective_config, builtin_mcp_server_ids, is_builtin_mcp_server_id};
pub use mcp_document::{
    MCP_DOCUMENT_SCHEMA_VERSION, McpFileSpecV1, McpFileV1, validate_server_config_strict,
};
pub use mcp_resource::{
    McpCatalogResource, McpDocumentError, ResolvedThreadMcpServer, ScopedEffectiveMcpServer,
    ScopedMcpScan, canonical_document_ref, canonical_mcp_filename,
    ensure_default_host_builtins_if_fresh, resolve_document_path,
    resolve_scoped_servers_for_thread, resolve_stdio_cwd, scan_scope_catalog,
};
pub use pl_tool::mcp::config::EffectiveMcpServerConfig;
pub use pl_tool::mcp::config::McpServerConfig as StudioMcpServerEntry;
pub use pl_tool::mcp::config::McpServerMutationPolicy;
pub use pl_tool::mcp::config::McpServerSourceKind;
pub use pl_tool::mcp::config::McpServerStatusKind;
pub use pl_tool::mcp::config::McpServerTransport;
pub use pl_tool::mcp::config::validate_mcp_identifier;
pub use profiles_resource::{AgentProfilesResource, AgentProfilesSnapshot};

pub use acp::{AcpLaunch, AcpProvider, AcpServiceDefinition};
pub use acp_resource::{
    AcpDefinitionEntry, AcpDefinitionError, AcpDefinitionsResource, AcpDefinitionsSnapshot,
};
#[cfg(test)]
pub(crate) use bot_credentials::test_support::{
    FaultingBotCredentialStore, faulting_bot_capability,
};
pub(crate) use bot_credentials::{
    BotCredentialCapability, BotCredentialRef, BotCredentialRefKind, BotProtectedPayload,
    BotSecretVersion, SelectedBotCredential, try_decode_current_payload,
};
pub(crate) use credential::{
    BotCredentialIoError, BotCredentialIoKind, BotProtectedPersist, BotProtectedRead,
};
pub use pl_model::config::{AccountId, AgentRoleId, ModelRouteConfig, ReasoningEffort};
pub(crate) use runtime::ModeDefinitionCommandOutcome;
pub(crate) use runtime::SettingsCommitObserver;
pub use runtime::{
    ConfigRuntime, ConfigRuntimeError, ConfigRuntimeSnapshot, ModelCatalogRuntimeSnapshot,
    ResolvedAgentProfile,
};
pub use store::{ConfigPaths, ConfigStore};

pub use pl_studio_config::{DEFAULT_PROJECT_DOC_MAX_BYTES, STUDIO_CONFIG_SCHEMA_VERSION};
pub const STUDIO_CONFIG_DIR_NAME: &str = ".anywork";
pub const STUDIO_CONFIG_FILE_NAME: &str = "config.toml";

const DEFAULT_ACCOUNT_ID: &str = "deepseek";
/// Historical root route identity; unlike Agent declarations it is not a child Profile.
pub(crate) const ROOT_AGENT_ROUTE_KEY: &str = "planner";

pub(crate) fn root_agent_route_id() -> AgentRoleId {
    AgentRoleId::new(ROOT_AGENT_ROUTE_KEY).expect("reserved root Agent route id must be valid")
}

pub use pl_model::completion::WebSearchContextSize;
pub use pl_tool::search::{WebSearchLocation, WebSearchMode};

/// Studio UI 本地偏好，由 [`ConfigRuntime`] 与其余 desired settings 一起持有。
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct StudioUiConfig {
    #[serde(default)]
    pub language: crate::StudioUiLanguage,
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
            language: crate::StudioUiLanguage::System,
            follow_active_turn: true,
            compact_timeline: false,
            sidebar_width: None,
            pinned_thread_ids: Vec::new(),
            pinned_project_ids: Vec::new(),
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
    pub delegation: crate::DelegationSettings,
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
            delegation: crate::DelegationSettings::default(),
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

    pub fn validate(&self) -> Result<()> {
        self.validate_declarations()?;
        self.models.validate()?;
        for route in self.mode_model_routes.values() {
            self.models.resolve_route(root_agent_route_id(), route)?;
        }
        Ok(())
    }

    /// Validates desired integrity while retaining externally unavailable selections.
    pub fn validate_declarations(&self) -> Result<()> {
        if self.schema_version != STUDIO_CONFIG_SCHEMA_VERSION {
            return Err(PureError::ConfigError(format!(
                "unsupported Studio config schema version: {}",
                self.schema_version
            )));
        }
        self.models.validate_declarations()?;
        let system_profile_ids = agent_profile::system_profile_ids()?;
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
    #[serde(default, skip_serializing_if = "PermissionMode::is_default")]
    pub permission_mode: PermissionMode,
    #[serde(default, skip_serializing_if = "ToolCapabilityConfig::is_default")]
    pub tool_capabilities: ToolCapabilityConfig,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub active_skills: Vec<String>,
    #[serde(default, skip_serializing_if = "OpenAiCompactionMode::is_default")]
    pub openai_compaction_mode: OpenAiCompactionMode,
}

impl RuntimeConfig {
    pub fn is_empty(&self) -> bool {
        self.permission_mode.is_default()
            && self.tool_capabilities.is_default()
            && self.active_skills.is_empty()
            && self.openai_compaction_mode.is_default()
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

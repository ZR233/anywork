//! anywork 产品配置的组装层。
//!
//! 配置事实、配置 owner 与配置读写实现位于 `pl-studio-config`；本模块只保留组装接线：
//! 注入内置 Agent 目录、凭据恢复闸门与历史 schema 迁移，并保留历史迁移自身。
//! 配置域不反向依赖 Studio Runtime。

pub use pl_studio_config::acp;
pub use pl_studio_config::mcp;
pub mod acp_resource;
mod bot_credentials;
#[cfg(test)]
mod chatgpt;
mod credential;
pub(crate) mod credential_commit;
mod current_document;
mod document_migration;
mod environment;
pub(crate) mod observation;
#[cfg(feature = "config-document-migration")]
mod schema_migration;

pub use environment::BuiltinAgentIds;
pub use environment::config_environment;
pub(crate) use environment::thread_mode_registry;
pub use pl_studio_config::agent_profile::{
    AgentProfileCatalog, AgentProfileDiagnostic, UserAgentProfile, resolve_profile_route,
};
pub(crate) use pl_studio_config::mcp_resource;
pub use pl_studio_config::ports::AgentDefinitionCatalog;

/// 原子创建或保存单个用户 Agent 文件；系统 Profile ID 永远不可写。
///
/// 保留 ID 判定与内置 Agent 目录同源，由组装层注入同一目录端口。
pub fn save_user_agent_profile(
    paths: &ConfigPaths,
    profile_id: &str,
    profile: &UserAgentProfile,
    config: &StudioConfig,
    acp: &AcpDefinitionsSnapshot,
    agents: &dyn AgentDefinitionCatalog,
) -> pl_protocol::Result<bool> {
    pl_studio_config::agent_profile::save_user_agent_profile(
        paths, profile_id, profile, config, acp, agents,
    )
}

/// 内置系统 Profile 的子模型路由；保留 ID 与内置 Agent 目录同源。
pub(crate) fn effective_system_profile_route(
    config: &StudioConfig,
    profile_id: &str,
    agents: &dyn AgentDefinitionCatalog,
) -> pl_protocol::Result<ModelRouteConfig> {
    pl_studio_config::agent_profile::effective_system_profile_route(config, profile_id, agents)
}

/// 内置子 Agent 的系统 Profile。
pub(crate) fn system_agent_profile(
    config: &StudioConfig,
    profile_id: &str,
    agents: &dyn AgentDefinitionCatalog,
) -> pl_protocol::Result<pl_studio_protocol::prelude::AgentProfile> {
    pl_studio_config::agent_profile::system_agent_profile(config, profile_id, agents)
}

/// 全部内置子 Agent 的系统 Profile。
pub(crate) fn system_agent_profiles(
    config: &StudioConfig,
    agents: &dyn AgentDefinitionCatalog,
) -> pl_protocol::Result<Vec<pl_studio_protocol::prelude::AgentProfile>> {
    pl_studio_config::agent_profile::system_agent_profiles(config, agents)
}

/// 用户 Profile 标识不得占用内置或根 Agent 标识。
#[cfg(feature = "config-document-migration")]
pub(crate) fn validate_user_agent_profile_id(
    profile_id: &str,
    agents: &dyn AgentDefinitionCatalog,
) -> pl_protocol::Result<()> {
    pl_studio_config::agent_profile::validate_user_agent_profile_id(profile_id, agents)
}
pub use pl_studio_config::mcp::{
    build_builtin_effective_config, builtin_mcp_server_ids, is_builtin_mcp_server_id,
};
pub use pl_studio_config::mcp_document::{
    MCP_DOCUMENT_SCHEMA_VERSION, McpFileSpecV1, McpFileV1, validate_server_config_strict,
};
pub use pl_studio_config::mcp_resource::{
    McpCatalogResource, McpDocumentError, ResolvedThreadMcpServer, ScopedEffectiveMcpServer,
    ScopedMcpScan, canonical_document_ref, canonical_mcp_filename,
    ensure_default_host_builtins_if_fresh, resolve_document_path,
    resolve_scoped_servers_for_thread, resolve_stdio_cwd, scan_scope_catalog,
};
pub use pl_studio_config::profiles_resource::{AgentProfilesResource, AgentProfilesSnapshot};
pub use pl_tool::mcp::config::EffectiveMcpServerConfig;
pub use pl_tool::mcp::config::McpServerConfig as StudioMcpServerEntry;
pub use pl_tool::mcp::config::McpServerMutationPolicy;
pub use pl_tool::mcp::config::McpServerSourceKind;
pub use pl_tool::mcp::config::McpServerStatusKind;
pub use pl_tool::mcp::config::McpServerTransport;
pub use pl_tool::mcp::config::validate_mcp_identifier;

#[cfg(test)]
pub(crate) use bot_credentials::test_support::{
    FaultingBotCredentialStore, faulting_bot_capability,
};
pub use pl_model::config::{AccountId, AgentRoleId, ModelRouteConfig, ReasoningEffort};
pub use pl_studio_config::ConfigRuntimeError;
pub use pl_studio_config::acp::{AcpLaunch, AcpProvider, AcpServiceDefinition};
pub use pl_studio_config::acp_resource::{
    AcpDefinitionEntry, AcpDefinitionError, AcpDefinitionsResource, AcpDefinitionsSnapshot,
};
pub(crate) use pl_studio_config::runtime::{ModeDefinitionCommandOutcome, SettingsCommitObserver};
pub use pl_studio_config::store::{ConfigEnvironment, ConfigPaths, ConfigStore};
pub use pl_studio_config::{
    ConfigRuntime, ConfigRuntimeSnapshot, ModelCatalogRuntimeSnapshot, ResolvedAgentProfile,
};

pub use pl_studio_config::STUDIO_CONFIG_DIR_NAME;
pub use pl_studio_config::{
    DEFAULT_PROJECT_DOC_MAX_BYTES, STUDIO_CONFIG_FILE_NAME, STUDIO_CONFIG_SCHEMA_VERSION,
};

pub use pl_model::completion::WebSearchContextSize;
pub use pl_studio_config::desired::{
    DeepSeekWebSearchConfig, InstructionsConfig, RuntimeConfig, StudioConfig, StudioUiConfig,
};
pub(crate) use pl_studio_config::desired::{ROOT_AGENT_ROUTE_KEY, root_agent_route_id};
pub use pl_tool::search::{WebSearchLocation, WebSearchMode};

/// 内置系统 Profile 标识集合；保留 ID 判定与内置 Agent 目录同源。
pub fn system_profile_ids(
    agents: &dyn AgentDefinitionCatalog,
) -> pl_protocol::Result<std::collections::BTreeSet<String>> {
    pl_studio_config::agent_profile::system_profile_ids(agents)
}

/// 标识是否为内置系统 Profile。
pub(crate) fn is_system_profile_id(
    profile_id: &str,
    agents: &dyn AgentDefinitionCatalog,
) -> pl_protocol::Result<bool> {
    pl_studio_config::agent_profile::is_system_profile_id(profile_id, agents)
}

/// 测试专用：直接读取随 crate 发布的指令资源目录，构造真实 `InstructionCatalog`。
///
/// 它读取的是与产品相同的磁盘资产，不提供任何编译期正文后备。
#[cfg(test)]
pub(crate) fn test_instructions() -> std::sync::Arc<crate::instruction::InstructionCatalog> {
    let directory = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("assets/instructions");
    std::sync::Arc::new(
        crate::instruction::InstructionCatalog::load_from_dir(&directory)
            .expect("bundled instruction assets must load"),
    )
}

/// 测试专用：由真实指令资源构建内置 Agent 声明目录。
#[cfg(test)]
pub(crate) fn test_builtin_agents() -> std::sync::Arc<crate::agent::catalog::BuiltinAgentCatalog> {
    std::sync::Arc::new(
        crate::agent::catalog::BuiltinAgentCatalog::from_instructions(test_instructions())
            .expect("bundled Agent declarations must validate"),
    )
}

/// 测试专用：由真实内置 Agent 目录构建标准配置域环境。
#[cfg(test)]
pub(crate) fn test_config_environment() -> ConfigEnvironment {
    config_environment(test_builtin_agents())
}

/// 测试专用：实例级 Thread Mode 注册表端口。
#[cfg(test)]
pub(crate) fn test_thread_mode_registry(
    manager: crate::mode::ThreadModeManager,
) -> std::sync::Arc<dyn pl_studio_config::ports::ThreadModeRegistry> {
    thread_mode_registry(manager, test_instructions())
}

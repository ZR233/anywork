//! anywork 产品配置的组装层。
//!
//! 配置事实、配置 owner 与配置读写实现位于 `pl-studio-config`，历史配置 schema 迁移
//! 位于 `pl-studio-migration::config`；本模块只保留组装接线：注入内置 Agent 目录、
//! 凭据恢复闸门与启动期迁移端口。配置域不反向依赖 Studio Runtime。

pub use pl_studio_config::acp;
pub use pl_studio_config::mcp;
#[cfg(all(test, feature = "config-document-migration"))]
mod account_name_migration_tests;
#[cfg(test)]
mod account_name_tests;
pub mod acp_resource;
mod bot_credentials;
mod credential;
pub(crate) mod credential_commit;
#[cfg(test)]
mod current_document;
#[cfg(test)]
mod document_migration;
mod environment;
pub(crate) mod observation;
#[cfg(all(test, feature = "config-document-migration"))]
mod schema_migration_tests;

pub use environment::BuiltinAgentIds;
pub use environment::config_environment;
pub(crate) use environment::thread_mode_registry;
pub use pl_studio_config::agent_profile::{
    AgentProfileCatalog, AgentProfileDiagnostic, UserAgentProfile, resolve_profile_route,
    save_user_agent_profile,
};
pub(crate) use pl_studio_config::agent_profile::{
    effective_system_profile_route, system_agent_profile, system_agent_profiles,
};
pub use pl_studio_config::mcp::{
    build_builtin_effective_config, builtin_mcp_server_ids, is_builtin_mcp_server_id,
};
pub use pl_studio_config::mcp_document::{
    MCP_DOCUMENT_SCHEMA_VERSION, McpFileSpecV1, McpFileV1, validate_server_config_strict,
};
pub(crate) use pl_studio_config::mcp_resource;
pub use pl_studio_config::mcp_resource::{
    McpCatalogResource, McpDocumentError, ResolvedThreadMcpServer, ScopedEffectiveMcpServer,
    ScopedMcpScan, canonical_document_ref, canonical_mcp_filename,
    ensure_default_host_builtins_if_fresh, resolve_document_path,
    resolve_scoped_servers_for_thread, resolve_stdio_cwd, scan_scope_catalog,
};
pub use pl_studio_config::ports::AgentDefinitionCatalog;
pub use pl_studio_config::profiles_resource::{AgentProfilesResource, AgentProfilesSnapshot};
pub use pl_tool::mcp::config::EffectiveMcpServerConfig;
pub use pl_tool::mcp::config::McpServerConfig as StudioMcpServerEntry;
pub use pl_tool::mcp::config::McpServerMutationPolicy;
pub use pl_tool::mcp::config::McpServerSourceKind;
pub use pl_tool::mcp::config::McpServerStartupMode;
pub use pl_tool::mcp::config::McpServerStatusKind;
pub use pl_tool::mcp::config::McpServerTransport;
pub use pl_tool::mcp::config::validate_mcp_identifier;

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

pub use pl_studio_config::agent_profile::{is_system_profile_id, system_profile_ids};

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

/// 测试中把仅含内置目录的账号还原成 34 到 39 版的目录声明。
#[cfg(test)]
pub(crate) fn legacy_bundled_catalogs(document: &mut toml::Value) {
    for (_, account) in document["models"]["accounts"]
        .as_table_mut()
        .unwrap()
        .iter_mut()
    {
        let catalog = account["catalog"].as_table_mut().unwrap();
        let id = catalog.remove("bundled").expect("bundled fixture");
        catalog.insert("source".into(), "bundled".into());
        catalog.insert("catalog".into(), id);
    }
}

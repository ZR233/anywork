//! anywork 产品配置。
//!
//! `pl-model` 定义可 serde 的模型路由值对象；本模块组合 Studio 的运行时、
//! instructions、skills、MCP 与 UI 配置，并独占文件格式、schema 版本和默认角色。

pub use pl_studio_config::acp;
pub mod acp_resource;
mod agent_profile;
mod bot_credentials;
#[cfg(test)]
mod chatgpt;
mod credential;
pub(crate) mod credential_commit;
mod current_document;
mod document_migration;
pub(crate) use pl_studio_config::fs_util;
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

pub use pl_studio_config::{
    DEFAULT_PROJECT_DOC_MAX_BYTES, STUDIO_CONFIG_FILE_NAME, STUDIO_CONFIG_SCHEMA_VERSION,
};
pub const STUDIO_CONFIG_DIR_NAME: &str = ".anywork";

pub use pl_model::completion::WebSearchContextSize;
pub use pl_studio_config::desired::{
    DeepSeekWebSearchConfig, InstructionsConfig, RuntimeConfig, StudioConfig, StudioUiConfig,
};
pub(crate) use pl_studio_config::desired::{ROOT_AGENT_ROUTE_KEY, root_agent_route_id};
pub use pl_tool::search::{WebSearchLocation, WebSearchMode};

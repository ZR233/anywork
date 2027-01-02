//! Studio 持久化配置的事实源与配置 owner。
//!
//! 本 crate 拥有配置文档格式、当前结构解码、凭据提交事务、Profile/MCP/模型目录等
//! 配置资源，以及配置读写、版本与并发控制。历史 schema 迁移、Agent 目录、Thread
//! Mode 注册表和启动备份由各自领域持有，组装层通过 [`ports`] 注入；本 crate 不依赖
//! Studio Runtime。

// 迁移后的实现仍以 crate 名引用本 crate 的模块，保持单一路径。
extern crate self as pl_studio_config;

mod account_names;
pub mod acp;
pub mod acp_resource;
pub mod agent_profile;
pub mod bot_credentials;
pub mod catalog_probe;
mod chatgpt;
pub mod credential;
pub mod credential_commit;
pub mod current_document;
pub mod delegation;
pub mod desired;
pub mod document_wire;
pub mod error;
pub mod fs_util;
pub mod mcp;
pub mod mcp_document;
pub mod mcp_resource;
pub mod mode_document;
pub mod model_catalog;
pub mod paths;
pub mod ports;
pub mod profiles_resource;
pub mod runtime;
pub mod speech;
pub mod store;
pub mod toml_schema;

pub const STUDIO_CONFIG_FILE_NAME: &str = "config.toml";
pub const STUDIO_CONFIG_DIR_NAME: &str = ".anywork";
pub const STUDIO_CONFIG_SCHEMA_VERSION: u32 = 40;
pub const DEFAULT_PROJECT_DOC_MAX_BYTES: usize = 65_536;

pub use pl_model::config::{AccountId, AgentRoleId, ModelRouteConfig, ReasoningEffort};
pub use pl_protocol::{DelegationMode, NewThreadModelRoute, PureError, Result};
pub use pl_studio_protocol::prelude::*;

pub use acp::{AcpLaunch, AcpProvider, AcpServiceDefinition};
pub use acp_resource::{
    AcpDefinitionEntry, AcpDefinitionError, AcpDefinitionsResource, AcpDefinitionsSnapshot,
};
pub use agent_profile::{
    AgentProfileCatalog, AgentProfileDiagnostic, UserAgentProfile, is_system_profile_id,
    resolve_profile_route, save_user_agent_profile, system_profile_ids,
};
pub use desired::{
    DeepSeekWebSearchConfig, InstructionsConfig, RuntimeConfig, StudioConfig, StudioUiConfig,
};
pub use desired::{ROOT_AGENT_ROUTE_KEY, root_agent_route_id};
pub use error::ConfigRuntimeError;
pub use mcp_resource::{McpCatalogResource, McpDocumentError};
pub use profiles_resource::{AgentProfilesResource, AgentProfilesSnapshot};
pub use runtime::{
    ConfigRuntime, ConfigRuntimeSnapshot, ModelCatalogRuntimeSnapshot, ResolvedAgentProfile,
};
pub use store::{ConfigEnvironment, ConfigPaths, ConfigStore};

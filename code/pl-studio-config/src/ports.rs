//! 配置域与其它领域之间的窄端口。
//!
//! 配置域拥有配置事实，不拥有 Agent 目录、Thread Mode 注册表、启动备份与历史迁移。
//! 这些事实由各自领域持有，组装层在这里注入只读端口或维护实现；配置域不反向依赖
//! Runtime，也不复制这些领域的判定。

use std::collections::BTreeSet;
use std::path::Path;

use pl_studio_protocol::mode_types::{
    ThreadModeCatalogSnapshot, ThreadModeDefinition, ThreadModeDescriptor,
};
use pl_studio_protocol::thread_mode_id::ThreadModeId;

use pl_protocol::Result;

#[cfg(feature = "config-document-migration")]
use crate::credential::CredentialStore;
#[cfg(feature = "config-document-migration")]
use crate::desired::StudioConfig;
#[cfg(feature = "config-document-migration")]
use crate::store::ConfigPaths;

/// 一个内置子 Agent 的已解析视图。
///
/// Agent 领域把内置定义解析成配置域构造系统 Profile 所需的最小事实；配置域不读取
/// Agent 资源文件，也不解释 Agent 定义结构。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BuiltinChildAgent {
    pub id: String,
    pub revision: String,
    pub display_name: String,
    pub description: String,
    pub when_to_use: String,
    pub system_instructions: String,
    pub workspace_mode: Option<pl_protocol::AgentWorkspaceMode>,
}

/// 内置 Agent 目录的窄端口。
pub trait AgentDefinitionCatalog: Send + Sync {
    /// 可配置为系统 Profile 的子 Agent 标识集合。
    fn child_ids(&self) -> Result<BTreeSet<String>>;
    /// 全部内置子 Agent 的已解析视图。
    fn children(&self) -> Result<Vec<BuiltinChildAgent>>;
    /// 单个内置子 Agent 的已解析视图。
    fn child(&self, agent_id: &str) -> Result<Option<BuiltinChildAgent>>;
    /// 根 Agent 标识不可作为用户 Profile 标识。
    fn is_root_definition_id(&self, agent_id: &str) -> bool;
}

/// Thread Mode 注册表的窄端口。
///
/// 注册表类型由 Thread 工作模式领域持有（其定义依赖工作流编译），配置域只发布
/// 用户 Mode 文档并读取已发布目录。
pub trait ThreadModeRegistry: Send + Sync {
    /// 注册内置 Thread Mode。
    fn register_builtins(&self) -> anyhow::Result<()>;
    /// 已发布的 Mode 目录。
    fn catalog(&self) -> ThreadModeCatalogSnapshot;
    /// 单个 Mode 的描述符。
    fn descriptor(&self, mode_id: &ThreadModeId) -> Option<ThreadModeDescriptor>;
    /// 单个 Mode 的定义。
    fn definition(&self, mode_id: &ThreadModeId) -> Option<ThreadModeDefinition>;
    /// 原子替换某一来源发布的全部用户 Mode。
    fn replace_user_modes(
        &self,
        source_id: &str,
        definitions: Vec<ThreadModeDefinition>,
    ) -> anyhow::Result<()>;
    /// 撤销某一来源发布的全部用户 Mode。
    fn remove_user_modes(&self, source_id: &str) -> anyhow::Result<()>;
}

/// 凭据恢复闸门：启动备份与目录迁移未完成时禁止读取凭据。
///
/// 判定由存储与启动域持有；配置域只调用闸门，不复制判定。
pub type CredentialRecoveryGate = fn(&Path) -> pl_protocol::Result<()>;

/// 启动期配置维护（历史 schema 迁移）由组装层注入。
///
/// 配置域不持有历史迁移实现，只在启动路径上调用维护实现。
#[cfg(feature = "config-document-migration")]
pub trait StartupMaintenance: Send + Sync {
    /// 接续同一操作的中断迁移。
    fn resume(&self, paths: &ConfigPaths, credentials: &dyn CredentialStore) -> anyhow::Result<()>;
    /// 迁移到当前结构并返回当前配置。
    fn prepare(
        &self,
        paths: &ConfigPaths,
        credentials: &dyn CredentialStore,
        original: Option<&[u8]>,
        write: &dyn Fn(&Path, &[u8]) -> pl_protocol::Result<()>,
    ) -> anyhow::Result<StudioConfig>;
}

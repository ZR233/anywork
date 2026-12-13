//! Studio 产品层的内置 Agent 目录、身份边界与配置域目录端口实现。

pub mod catalog;
pub mod definition;

use std::collections::BTreeSet;

use pl_protocol::Result;
use pl_studio_config::ports::{AgentDefinitionCatalog, BuiltinChildAgent};

pub use catalog::{
    AgentCatalogError, BUILTIN_CHILD_IDS, BuiltinAgentCatalog, BuiltinAgentDefinition,
};
pub use definition::{
    AgentDefinitionIdentity, AgentDefinitionOrigin, AgentDefinitionScope, AgentRootEntry,
    AgentUsageBinding, ResolvedAgentDefinition, STUDIO_ROOT_ID, VerifiedAgentIdentity,
    is_root_definition_id,
};

/// 内置 Agent 目录适配：Agent 领域解析内置定义，配置域只消费已解析视图。
///
/// 目录由本进程已安装的指令资源构建，配置域不持有任何编译期正文后备。
impl AgentDefinitionCatalog for BuiltinAgentCatalog {
    fn validate_startup_entries(&self) -> anyhow::Result<()> {
        BuiltinAgentCatalog::validate_startup_entries(self)
            .map_err(|error| anyhow::anyhow!("{error}"))
    }

    fn child_ids(&self) -> Result<BTreeSet<String>> {
        Ok(BuiltinAgentCatalog::child_ids(self)
            .into_iter()
            .map(str::to_owned)
            .collect())
    }

    fn children(&self) -> Result<Vec<BuiltinChildAgent>> {
        Ok(BuiltinAgentCatalog::definitions(self)
            .iter()
            .filter(|definition| definition.identity.scope == AgentDefinitionScope::Child)
            .map(child_agent)
            .collect())
    }

    fn child(&self, agent_id: &str) -> Result<Option<BuiltinChildAgent>> {
        Ok(BuiltinAgentCatalog::definition(self, agent_id)
            .filter(|definition| definition.identity.scope == AgentDefinitionScope::Child)
            .map(child_agent))
    }

    fn is_root_definition_id(&self, agent_id: &str) -> bool {
        definition::is_root_definition_id(agent_id)
    }
}

/// 一个内置子 Agent 的已解析视图；工作模式缺失时由配置域按原合同报错。
fn child_agent(definition: &BuiltinAgentDefinition) -> BuiltinChildAgent {
    BuiltinChildAgent {
        id: definition.identity.id.clone(),
        revision: definition.identity.revision.clone(),
        display_name: definition.display_name.clone(),
        description: definition.description.clone(),
        when_to_use: definition.when_to_use.clone(),
        system_instructions: definition.instructions.clone(),
        workspace_mode: definition.workspace_mode,
    }
}

/// 仅保留 ID 判定的内置 Agent 目录端口。
///
/// 子 Agent 标识是 Rust 声明，保留 ID 与声明校验不需要已安装的指令资源实例；
/// 需要角色正文的路径必须改用由指令资源构建的 [`BuiltinAgentCatalog`]。
pub struct BuiltinAgentIds;

impl AgentDefinitionCatalog for BuiltinAgentIds {
    fn validate_startup_entries(&self) -> anyhow::Result<()> {
        anyhow::bail!("built-in Agent declarations require installed instruction resources")
    }

    fn child_ids(&self) -> Result<BTreeSet<String>> {
        Ok(BUILTIN_CHILD_IDS
            .iter()
            .map(|id| (*id).to_owned())
            .collect())
    }

    fn children(&self) -> Result<Vec<BuiltinChildAgent>> {
        Err(pl_protocol::PureError::ConfigError(
            "built-in Agent definitions require installed instruction resources".into(),
        ))
    }

    fn child(&self, _agent_id: &str) -> Result<Option<BuiltinChildAgent>> {
        Err(pl_protocol::PureError::ConfigError(
            "built-in Agent definitions require installed instruction resources".into(),
        ))
    }

    fn is_root_definition_id(&self, agent_id: &str) -> bool {
        definition::is_root_definition_id(agent_id)
    }
}

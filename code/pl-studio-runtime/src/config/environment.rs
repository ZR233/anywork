//! 组装层注入的配置域依赖。
//!
//! 内置 Agent 目录、凭据恢复闸门与启动期历史迁移由各自领域持有；这里把它们适配成
//! `pl-studio-config` 的窄端口。配置域不反向依赖 Runtime，也不复制这些判定。

use std::collections::BTreeSet;
use std::path::Path;
use std::sync::Arc;

use pl_protocol::Result;
#[cfg(feature = "config-document-migration")]
use pl_studio_config::ports::StartupMaintenance;
use pl_studio_config::ports::{AgentDefinitionCatalog, BuiltinChildAgent, ThreadModeRegistry};
use pl_studio_config::store::ConfigEnvironment;
#[cfg(feature = "config-document-migration")]
use pl_studio_config::store::ConfigPaths;
use pl_studio_protocol::mode_types::{
    ThreadModeCatalogSnapshot, ThreadModeDefinition, ThreadModeDescriptor, ThreadModeDocument,
    ThreadModeValidationIssue, ThreadModeValidationResult,
};
use pl_studio_protocol::thread_mode_id::ThreadModeId;

use crate::agent::catalog::BuiltinAgentDefinition;

/// 内置 Agent 目录适配：Agent 领域解析内置定义，配置域只消费已解析视图。
pub(crate) struct BuiltinAgentCatalog;

impl AgentDefinitionCatalog for BuiltinAgentCatalog {
    fn validate_startup_entries(&self) -> anyhow::Result<()> {
        crate::agent::catalog::validate_startup_entries()
            .map_err(|error| anyhow::anyhow!("{error}"))
    }

    fn child_ids(&self) -> Result<BTreeSet<String>> {
        crate::agent::catalog::child_ids()
    }

    fn children(&self) -> Result<Vec<BuiltinChildAgent>> {
        Ok(crate::agent::catalog::definitions()?
            .iter()
            .filter(|definition| {
                definition.identity.scope == crate::agent::definition::AgentDefinitionScope::Child
            })
            .map(child_agent)
            .collect())
    }

    fn child(&self, agent_id: &str) -> Result<Option<BuiltinChildAgent>> {
        Ok(crate::agent::catalog::definition(agent_id)?
            .filter(|definition| {
                definition.identity.scope == crate::agent::definition::AgentDefinitionScope::Child
            })
            .map(child_agent))
    }

    fn is_root_definition_id(&self, agent_id: &str) -> bool {
        crate::agent::definition::is_root_definition_id(agent_id)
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
        workspace_mode: definition.workspace_mode.clone(),
    }
}

/// 凭据恢复闸门：启动备份或目录迁移未完成时禁止读取凭据。
///
/// 判定仍由启动与存储域持有；配置域只调用本闸门。
pub(crate) fn credential_recovery_gate(home: &Path) -> Result<()> {
    use pl_studio_config::credential_commit::recovery_required;
    crate::studio::startup::validate_credential_recovery(home).map_err(|_| recovery_required())?;
    let layout = home.join("storage-migration.toml");
    match std::fs::symlink_metadata(&layout) {
        Ok(_) => {
            pl_tool::workspace::path_safety::validate_path_for_write(home, &layout)
                .map_err(|_| recovery_required())?;
            if crate::studio::startup::storage_layout::incomplete_operation(&layout)
                .map_err(|_| recovery_required())?
            {
                return Err(recovery_required());
            }
        }
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
        Err(_) => return Err(recovery_required()),
    }
    Ok(())
}

/// 启动期配置维护：历史 schema 迁移的实现仍留在 Runtime，由组装层注入配置域。
#[cfg(feature = "config-document-migration")]
pub(crate) struct ConfigStartupMaintenance;

#[cfg(feature = "config-document-migration")]
impl StartupMaintenance for ConfigStartupMaintenance {
    fn resume(
        &self,
        paths: &ConfigPaths,
        credentials: &dyn pl_studio_config::credential::CredentialStore,
    ) -> anyhow::Result<()> {
        super::schema_migration::resume_for_startup(paths, credentials)
    }

    fn prepare(
        &self,
        paths: &ConfigPaths,
        credentials: &dyn pl_studio_config::credential::CredentialStore,
        original: Option<&[u8]>,
        write: &dyn Fn(&Path, &[u8]) -> pl_protocol::Result<()>,
    ) -> anyhow::Result<pl_studio_config::StudioConfig> {
        super::schema_migration::prepare_for_startup(paths, credentials, original, write)
    }
}

/// Thread Mode 注册表端口的实现。
///
/// 注册表与文档校验由工作模式领域持有；配置域只经端口发布用户 Mode 文档并读取
/// 已发布目录，不搬运工作流编译，也不复制注册表状态。
pub(crate) struct RuntimeThreadModeRegistry {
    manager: crate::mode::ThreadModeManager,
}

impl RuntimeThreadModeRegistry {
    pub(crate) fn new(manager: crate::mode::ThreadModeManager) -> Self {
        Self { manager }
    }
}

impl ThreadModeRegistry for RuntimeThreadModeRegistry {
    fn register_builtins(&self) -> anyhow::Result<()> {
        crate::studio::thread::register_builtins(&self.manager)
            .map(|_| ())
            .map_err(|error| anyhow::anyhow!("{error}"))
    }

    fn catalog(&self) -> ThreadModeCatalogSnapshot {
        self.manager.snapshot().catalog().clone()
    }

    fn descriptor(&self, mode_id: &ThreadModeId) -> Option<ThreadModeDescriptor> {
        self.manager
            .snapshot()
            .mode(mode_id)
            .map(|mode| mode.descriptor().clone())
    }

    fn definition(&self, mode_id: &ThreadModeId) -> Option<ThreadModeDefinition> {
        self.manager
            .snapshot()
            .mode(mode_id)
            .map(|mode| mode.definition().clone())
    }

    fn replace_user_modes(
        &self,
        source_id: &str,
        definitions: Vec<ThreadModeDefinition>,
    ) -> anyhow::Result<()> {
        let source_id = crate::mode::ThreadModeSourceId::new(source_id)?;
        self.manager
            .replace_source(
                crate::mode::ThreadModeSource {
                    id: source_id,
                    kind: crate::mode::ThreadModeSourceKind::External,
                },
                definitions,
            )
            .map_err(|error| anyhow::anyhow!("{error}"))?;
        Ok(())
    }

    fn remove_user_modes(&self, source_id: &str) -> anyhow::Result<()> {
        let source_id = crate::mode::ThreadModeSourceId::new(source_id)?;
        self.manager.remove_source(&source_id);
        Ok(())
    }

    fn validate_document(
        &self,
        document: ThreadModeDocument,
    ) -> std::result::Result<ThreadModeDocument, Vec<ThreadModeValidationIssue>> {
        crate::mode::validate_mode_document(document)
    }

    fn validate_json(&self, json: &str) -> ThreadModeValidationResult {
        crate::mode::validate_mode_json(json)
    }
}

/// 实例级 Thread Mode 注册表端口。
pub(crate) fn thread_mode_registry(
    manager: crate::mode::ThreadModeManager,
) -> Arc<dyn ThreadModeRegistry> {
    Arc::new(RuntimeThreadModeRegistry::new(manager))
}

/// 标准配置域环境：内置 Agent 目录、凭据恢复闸门、历史缓存迁移与（可用时）启动期历史迁移。
pub fn config_environment() -> ConfigEnvironment {
    let environment = ConfigEnvironment::new(
        Arc::new(BuiltinAgentCatalog),
        credential_recovery_gate,
        crate::config::document_migration::migrate_cached_model,
    );
    #[cfg(feature = "config-document-migration")]
    let environment = environment.with_maintenance(Arc::new(ConfigStartupMaintenance));
    environment
}

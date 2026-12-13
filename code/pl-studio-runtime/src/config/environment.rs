//! 组装层注入的配置域依赖。
//!
//! 内置 Agent 目录与 Thread Mode 注册表端口的实现归属 `pl-studio-catalog`；本模块只保留
//! 与 Runtime 启动维护及存储布局耦合的凭据恢复闸门与配置历史迁移适配。

use std::path::Path;
use std::sync::Arc;

use pl_protocol::Result;
use pl_studio_config::ports::AgentDefinitionCatalog;
#[cfg(feature = "config-document-migration")]
use pl_studio_config::ports::StartupMaintenance;
use pl_studio_config::store::ConfigEnvironment;
#[cfg(feature = "config-document-migration")]
use pl_studio_config::store::ConfigPaths;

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
pub(crate) struct ConfigStartupMaintenance {
    agents: Arc<dyn AgentDefinitionCatalog>,
}

#[cfg(feature = "config-document-migration")]
impl StartupMaintenance for ConfigStartupMaintenance {
    fn resume(
        &self,
        paths: &ConfigPaths,
        credentials: &dyn pl_studio_config::credential::CredentialStore,
    ) -> anyhow::Result<()> {
        super::schema_migration::resume_for_startup(paths, credentials, self.agents.as_ref())
    }

    fn prepare(
        &self,
        paths: &ConfigPaths,
        credentials: &dyn pl_studio_config::credential::CredentialStore,
        original: Option<&[u8]>,
        write: &dyn Fn(&Path, &[u8]) -> pl_protocol::Result<()>,
    ) -> anyhow::Result<pl_studio_config::StudioConfig> {
        super::schema_migration::prepare_for_startup(
            paths,
            credentials,
            original,
            write,
            self.agents.as_ref(),
        )
    }
}

/// 标准配置域环境：内置 Agent 目录、凭据恢复闸门、历史缓存迁移与（可用时）启动期历史迁移。
pub fn config_environment(agents: Arc<dyn AgentDefinitionCatalog>) -> ConfigEnvironment {
    let environment = ConfigEnvironment::new(
        agents.clone(),
        credential_recovery_gate,
        crate::config::document_migration::migrate_cached_model,
    );
    #[cfg(feature = "config-document-migration")]
    let environment = environment.with_maintenance(Arc::new(ConfigStartupMaintenance { agents }));
    environment
}

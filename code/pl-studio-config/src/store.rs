//! 持久化配置的读写 owner。
//!
//! 本模块持有配置目录布局、当前文档读取与保存、凭据文档装配和启动维护调用。
//! 历史 schema 迁移与凭据恢复判定由组装层注入，配置域不复制这些实现。

#[cfg(feature = "config-document-migration")]
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use pl_protocol::{PureError, Result};

use crate::credential::{CredentialStore, MemoryCredentialStore, SystemCredentialStore};
use crate::credential_commit::{CredentialDocument, recovery_required};
use crate::current_document::MainDocumentExt as _;
use crate::current_document::store::DocumentReadError;
#[cfg(feature = "config-document-migration")]
use crate::ports::StartupMaintenance;
use crate::ports::{AgentDefinitionCatalog, CachedModelMigration, CredentialRecoveryGate};
use crate::{STUDIO_CONFIG_DIR_NAME, STUDIO_CONFIG_FILE_NAME, desired::StudioConfig};

pub use crate::current_document::store::{SCHEMA_MIGRATION_DIR, SCHEMA_MIGRATION_JOURNAL};

type ConfigResult<T> = std::result::Result<T, crate::ConfigRuntimeError>;

/// 配置域依赖的外部事实：内置 Agent 目录、凭据恢复闸门与启动期配置维护。
///
/// 三者都由组装层注入；配置域只消费，不持有实现。
#[derive(Clone)]
pub struct ConfigEnvironment {
    agents: Arc<dyn AgentDefinitionCatalog>,
    recovery_gate: CredentialRecoveryGate,
    cached_model_migration: CachedModelMigration,
    #[cfg(feature = "config-document-migration")]
    maintenance: Option<Arc<dyn StartupMaintenance>>,
}

impl ConfigEnvironment {
    /// 注入内置 Agent 目录与凭据恢复闸门。
    pub fn new(
        agents: Arc<dyn AgentDefinitionCatalog>,
        recovery_gate: CredentialRecoveryGate,
        cached_model_migration: CachedModelMigration,
    ) -> Self {
        Self {
            agents,
            recovery_gate,
            cached_model_migration,
            #[cfg(feature = "config-document-migration")]
            maintenance: None,
        }
    }

    /// 注入启动期配置维护（历史 schema 迁移）。
    #[cfg(feature = "config-document-migration")]
    pub fn with_maintenance(mut self, maintenance: Arc<dyn StartupMaintenance>) -> Self {
        self.maintenance = Some(maintenance);
        self
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ConfigPaths {
    config_dir: PathBuf,
    config_file: PathBuf,
    user_configuration: bool,
}

#[derive(Clone)]
pub struct ConfigStore {
    paths: ConfigPaths,
    pub document: CredentialDocument,
    transient: Option<Arc<StudioConfig>>,
    require_existing: bool,
    agents: Arc<dyn AgentDefinitionCatalog>,
    cached_model_migration: CachedModelMigration,
    #[cfg(feature = "config-document-migration")]
    maintenance: Option<Arc<dyn StartupMaintenance>>,
}

impl std::fmt::Debug for ConfigStore {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("ConfigStore")
            .field("paths", &self.paths)
            .finish_non_exhaustive()
    }
}

impl ConfigPaths {
    pub fn for_current_user() -> Result<Self> {
        let home = crate::paths::user_home_dir()
            .map_err(|error| PureError::ConfigError(error.to_string()))?;
        Ok(Self::from_home(home))
    }

    pub fn from_home(home: impl Into<PathBuf>) -> Self {
        let config_dir = home.into().join(STUDIO_CONFIG_DIR_NAME);
        Self::from_config_dir(config_dir)
    }

    pub fn from_config_dir(config_dir: impl Into<PathBuf>) -> Self {
        let config_dir = config_dir.into();
        let config_file = config_dir.join(STUDIO_CONFIG_FILE_NAME);
        Self {
            config_dir,
            config_file,
            user_configuration: true,
        }
    }

    pub fn reads_user_configuration(&self) -> bool {
        self.user_configuration
    }

    pub fn ensure_user_configuration(&self) -> Result<()> {
        if !self.user_configuration {
            return Err(PureError::ConfigError(
                "transient run configuration cannot be persisted".into(),
            ));
        }
        Ok(())
    }

    pub fn config_dir(&self) -> &Path {
        &self.config_dir
    }

    pub fn config_file(&self) -> &Path {
        &self.config_file
    }

    pub fn model_catalogs_dir(&self) -> PathBuf {
        crate::paths::model_catalogs_dir(&self.config_dir)
    }

    /// 用户 Agent Profile 的独立 TOML 目录。
    pub fn agents_dir(&self) -> PathBuf {
        self.config_dir.join("agents")
    }

    pub fn acp_dir(&self) -> PathBuf {
        self.config_dir.join("acp")
    }

    /// 用户工作模式的独立 JSON 目录；每个文件保存一份完整编辑文档。
    pub fn modes_dir(&self) -> PathBuf {
        self.config_dir.join("modes")
    }

    /// 按环境拆分的 MCP 单文件配置根目录（`<StudioHome>/mcp`）。
    pub fn mcp_dir(&self) -> PathBuf {
        self.config_dir.join("mcp")
    }

    /// Host 环境 MCP 单文件目录（`<StudioHome>/mcp/host`）。
    pub fn mcp_host_dir(&self) -> PathBuf {
        self.mcp_dir().join("host")
    }

    /// SSH 环境 MCP 单文件目录（`<StudioHome>/mcp/ssh/<sha256(alias)>`）。
    pub fn mcp_ssh_dir(&self, alias: &str) -> Result<PathBuf> {
        let key = crate::paths::storage_key(alias, "SSH server")
            .map_err(|error| PureError::ConfigError(error.to_string()))?;
        Ok(self.mcp_dir().join("ssh").join(key))
    }
}

impl ConfigStore {
    pub fn default_app(environment: ConfigEnvironment) -> Result<Self> {
        Ok(Self::with_credential_store(
            ConfigPaths::for_current_user()?,
            Arc::new(SystemCredentialStore::default()),
            environment,
        ))
    }

    pub fn for_studio_home(
        studio_home: impl Into<PathBuf>,
        environment: ConfigEnvironment,
    ) -> Self {
        Self::with_credential_store(
            ConfigPaths::from_config_dir(studio_home),
            Arc::new(SystemCredentialStore::default()),
            environment,
        )
    }

    pub fn transient(
        mut paths: ConfigPaths,
        config: StudioConfig,
        environment: ConfigEnvironment,
    ) -> Self {
        paths.user_configuration = false;
        let mut store = Self::new(paths, environment);
        store.transient = Some(Arc::new(config));
        store
    }

    pub fn require_existing(mut self) -> Self {
        self.require_existing = true;
        self
    }

    /// 创建使用进程内凭据存储的隔离配置实例。
    ///
    /// 生产桌面应用必须使用 [`Self::default_app`]，避免测试、fixture 或 driver 修改用户的系统凭据库。
    pub fn new(paths: ConfigPaths, environment: ConfigEnvironment) -> Self {
        Self::with_credential_store(
            paths,
            Arc::new(MemoryCredentialStore::default()),
            environment,
        )
    }

    pub fn with_credential_store(
        paths: ConfigPaths,
        credentials: Arc<dyn CredentialStore>,
        environment: ConfigEnvironment,
    ) -> Self {
        let document = CredentialDocument::new(
            paths.config_dir.clone(),
            paths.user_configuration,
            credentials,
            environment.agents.clone(),
            environment.recovery_gate,
        );
        Self {
            paths,
            document,
            transient: None,
            require_existing: false,
            agents: environment.agents,
            cached_model_migration: environment.cached_model_migration,
            #[cfg(feature = "config-document-migration")]
            maintenance: environment.maintenance,
        }
    }

    /// 测试专用：用调用方持有的内存凭据库构造 store。
    ///
    /// 迁移专项测试需要观察"接续路径是否复制了旧 `provider:<id>` 关联"，因此必须与 fixture 共享
    /// 同一个凭据库；这不是生产构造入口，也不改变任何运行时行为。
    #[cfg(test)]
    pub fn with_shared_credentials(
        paths: ConfigPaths,
        credentials: Arc<crate::credential::MemoryCredentialStore>,
        environment: ConfigEnvironment,
    ) -> Self {
        Self::with_credential_store(paths, credentials, environment)
    }

    pub fn paths(&self) -> &ConfigPaths {
        &self.paths
    }

    /// 内置 Agent 目录端口；Profile 扫描与系统 Profile 构造共用同一份事实。
    pub fn agents(&self) -> &dyn AgentDefinitionCatalog {
        self.agents.as_ref()
    }

    /// 内置 Agent 目录句柄；配置 owner 与资源扫描共用同一份事实。
    pub fn agent_catalog(&self) -> Arc<dyn AgentDefinitionCatalog> {
        self.agents.clone()
    }

    /// 历史模型目录缓存的迁移入口；由组装层注入的迁移域实现提供。
    pub fn cached_model_migration(&self) -> CachedModelMigration {
        self.cached_model_migration
    }

    pub fn load_ssh_password(&self, alias: &str) -> Result<Option<String>> {
        self.document
            .backend()
            .load_ssh(alias)
            .map(|secret| secret.filter(|value| !value.trim().is_empty()))
    }

    pub fn save_ssh_password(&self, alias: &str, secret: &str) -> Result<()> {
        self.document.backend().save_ssh(alias, secret)
    }

    pub fn delete_ssh_password(&self, alias: &str) -> Result<()> {
        self.document.backend().delete_ssh(alias)
    }

    pub fn bot_credentials(&self) -> crate::bot_credentials::BotCredentialCapability {
        self.document.bot_credentials()
    }

    /// Credential-commit recovery is part of the current format. A schema migration
    /// journal is a different operation and must not be resumed by ordinary readers.
    fn load_current(&self, allow_missing: bool) -> ConfigResult<StudioConfig> {
        if let Some(config) = &self.transient {
            return Ok((**config).clone());
        }
        Self::check_schema_journal(&self.paths)?;
        self.document
            .recover_current_credentials(|| self.read_current_main(true).map(|_| ()))
            .map_err(|error| match error {
                crate::ConfigRuntimeError::Core(_) => {
                    crate::ConfigRuntimeError::Migration(recovery_required().into())
                }
                error => error,
            })?;
        let mut config = match self.read_current_main(allow_missing)? {
            Some(config) => config,
            None => StudioConfig::default_config()?,
        };
        self.document.hydrate_credentials(&mut config)?;
        Ok(config)
    }

    fn read_current_main(&self, allow_missing: bool) -> ConfigResult<Option<StudioConfig>> {
        // 当前主文档的读取、日志闸门与当前格式解码属于同一真实服务；本 store 只把
        // wire 文档转成 StudioConfig，并保持原有错误分类。
        let document = crate::current_document::store::read_current_main(
            self.paths.config_file(),
            allow_missing,
            self.require_existing,
        )
        .map_err(|error| match error {
            DocumentReadError::Required { source } => {
                crate::ConfigRuntimeError::RequiredConfiguration { source }
            }
            DocumentReadError::Io(source) => self.document.config_path_error(source.into()).into(),
            DocumentReadError::Decode(error) => crate::current_document::read_error(error),
            DocumentReadError::PendingMigrationJournal(journal) => {
                crate::ConfigRuntimeError::MaintenanceRequired(anyhow::anyhow!(
                    "pending configuration migration journal at {}",
                    journal.display()
                ))
            }
        })?;
        let Some(document) = document else {
            return Ok(None);
        };
        let config = document
            .into_config(|| self.agents.child_ids())
            .map_err(|error| {
                crate::ConfigRuntimeError::Migration(crate::toml_schema::migration_error(
                    self.paths.config_file(),
                    "studio-config",
                    Some(crate::STUDIO_CONFIG_SCHEMA_VERSION),
                    crate::STUDIO_CONFIG_SCHEMA_VERSION,
                    "validate",
                    error,
                ))
            })?;
        Ok(Some(config))
    }

    pub fn check_schema_journal(paths: &ConfigPaths) -> ConfigResult<()> {
        match crate::current_document::store::ensure_no_pending_migration_journal(
            paths.config_dir(),
        ) {
            Ok(()) => Ok(()),
            Err(DocumentReadError::PendingMigrationJournal(journal)) => Err(
                crate::ConfigRuntimeError::MaintenanceRequired(anyhow::anyhow!(
                    "pending configuration migration journal at {}",
                    journal.display()
                )),
            ),
            Err(DocumentReadError::Io(error)) => Err(PureError::from(error).into()),
            Err(other) => Err(crate::ConfigRuntimeError::Migration(anyhow::anyhow!(
                other.to_string()
            ))),
        }
    }

    /// Without the maintainer, check before layout initialization or interactive
    /// backup/reset. This reads persisted documents but does not open the keyring,
    /// recover a credential transaction, create defaults, or change any files.
    #[cfg(not(feature = "config-document-migration"))]
    pub fn check_current_startup(
        paths: ConfigPaths,
        environment: ConfigEnvironment,
    ) -> ConfigResult<()> {
        let store = Self::new(paths, environment);
        Self::check_schema_journal(store.paths())?;
        store.read_current_main(true)?;
        crate::agent_profile::AgentProfileCatalog::load_validated(store.paths(), store.agents())?;
        Ok(())
    }

    pub fn load_current_for_initialization(&self) -> ConfigResult<StudioConfig> {
        self.load_current(!self.require_existing)
    }

    /// 启动期读取并校验配置。
    ///
    /// 只有 `config.toml` 缺失时才采用内存默认配置。其余任何未知/未来版本、不可解析、
    /// 当前 schema 校验失败或含内联凭据的输入都保留原字节并返回错误，不重写文件、
    /// 也不替换为默认配置；已知旧版本走数据保全式迁移路径。
    #[cfg(feature = "config-document-migration")]
    pub fn load_for_startup(&self) -> ConfigResult<StudioConfig> {
        if let Some(config) = &self.transient {
            return Ok((**config).clone());
        }
        if self.require_existing {
            // A profile-only interrupted migration must not substitute defaults for a missing main.
            fs::read(self.paths.config_file())
                .map_err(|source| crate::ConfigRuntimeError::RequiredConfiguration { source })?;
        }
        self.document
            .recover_credentials()
            .map_err(|error| crate::ConfigRuntimeError::Migration(error.into()))?;
        let maintenance = self.maintenance.as_ref().ok_or_else(|| {
            crate::ConfigRuntimeError::Migration(anyhow::anyhow!(
                "startup configuration maintenance is not available"
            ))
        })?;
        // 中断的迁移必须先接续同一操作，不能先按当前结构解析后发布新旧混合状态。
        maintenance
            .resume(&self.paths, self.document.backend().as_ref())
            .map_err(crate::ConfigRuntimeError::Migration)?;
        let content =
            if self.require_existing {
                Some(fs::read(self.paths.config_file()).map_err(|source| {
                    crate::ConfigRuntimeError::RequiredConfiguration { source }
                })?)
            } else if self.document.config_absent()? {
                crate::mcp_resource::ensure_default_host_builtins_if_fresh(&self.paths)
                    .map_err(|error| crate::ConfigRuntimeError::Migration(error.into()))?;
                None
            } else {
                Some(fs::read(self.paths.config_file()).map_err(PureError::from)?)
            };
        let mut config = maintenance
            .prepare(
                &self.paths,
                self.document.backend().as_ref(),
                content.as_deref(),
                &|path, bytes| {
                    pl_tool::workspace::write_file_atomically(path, bytes).map_err(Into::into)
                },
            )
            .map_err(crate::ConfigRuntimeError::Migration)?;
        self.document.hydrate_credentials(&mut config)?;
        Ok(config)
    }

    #[cfg(not(feature = "config-document-migration"))]
    pub fn load_for_startup(&self) -> ConfigResult<StudioConfig> {
        if self.transient.is_none() {
            // Check Profiles before deriving a default configuration or seeding Host MCP.
            crate::agent_profile::AgentProfileCatalog::load_validated(&self.paths, self.agents())?;
        }
        let config = self.load_current_for_initialization()?;
        if self.transient.is_none() && !self.require_existing && self.document.config_absent()? {
            crate::mcp_resource::ensure_default_host_builtins_if_fresh(&self.paths)?;
        }
        Ok(config)
    }

    pub fn load(&self) -> Result<StudioConfig> {
        self.load_current(false).map_err(Into::into)
    }

    /// 读取当前配置；主文档缺失且不要求既有文档时返回内存默认配置。
    ///
    /// 已存在但不可读或不是当前结构的文档仍然是错误，不会被默认值替换。
    pub fn load_or_default(&self) -> Result<StudioConfig> {
        self.load_current(!self.require_existing)
            .map_err(Into::into)
    }

    /// Saves against the binding last observed by this store. Existing unobserved files
    /// require a load first; the current system value is never adopted as an expected binding.
    pub fn save(&self, config: &StudioConfig) -> Result<()> {
        self.document.save(config)
    }
}

#[cfg(feature = "config-document-migration")]
pub fn write_config_backup(config_path: &Path, content: &[u8], kind: &str) -> Result<PathBuf> {
    // 备份写入的文件级实现属于本 crate；本包装只保留原有错误类别与 feature 门控。
    use crate::current_document::store::BackupError;
    match crate::current_document::store::write_config_backup(config_path, content, kind) {
        Ok(path) => Ok(path),
        Err(BackupError::Io(error)) => Err(error.into()),
        Err(BackupError::Exhausted) => Err(PureError::ConfigError(
            "could not allocate a unique Studio config backup path".to_string(),
        )),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ports::{AgentDefinitionCatalog, BuiltinChildAgent};
    use std::collections::BTreeSet;

    struct EmptyAgents;

    impl AgentDefinitionCatalog for EmptyAgents {
        fn validate_startup_entries(&self) -> anyhow::Result<()> {
            Ok(())
        }

        fn child_ids(&self) -> Result<BTreeSet<String>> {
            Ok(BTreeSet::new())
        }

        fn children(&self) -> Result<Vec<BuiltinChildAgent>> {
            Ok(Vec::new())
        }

        fn child(&self, _agent_id: &str) -> Result<Option<BuiltinChildAgent>> {
            Ok(None)
        }

        fn is_root_definition_id(&self, _agent_id: &str) -> bool {
            false
        }
    }

    fn recovery_allowed(_path: &Path) -> Result<()> {
        Ok(())
    }

    fn no_cached_model_migration(value: serde_json::Value) -> anyhow::Result<serde_json::Value> {
        Ok(value)
    }

    fn isolated_store(home: &Path) -> ConfigStore {
        let environment = ConfigEnvironment::new(
            Arc::new(EmptyAgents),
            recovery_allowed,
            no_cached_model_migration,
        );
        ConfigStore::new(ConfigPaths::from_config_dir(home), environment)
    }

    #[test]
    fn optional_missing_main_uses_memory_defaults_without_creating_a_document() {
        let home = tempfile::tempdir().expect("temporary configuration home");
        let store = isolated_store(home.path());

        let loaded = store
            .load_or_default()
            .expect("missing optional main defaults");

        assert_eq!(
            loaded,
            StudioConfig::default_config().expect("default config")
        );
        assert!(!store.paths().config_file().exists());
    }

    #[test]
    fn chat_gpt_plan_acknowledgments_default_empty_and_round_trip() -> anyhow::Result<()> {
        let home = tempfile::tempdir()?;
        let store = isolated_store(home.path());
        let mut config = StudioConfig::default_config()?;
        // Keep [ui] present even with no acknowledgment, as in existing user files.
        config.ui.compact_timeline = true;
        store.save(&config)?;
        let path = store.paths().config_file();
        let empty: toml::Value = toml::from_str(&std::fs::read_to_string(&path)?)?;
        assert!(
            empty["ui"]
                .get("chat_gpt_plan_acknowledged_users")
                .is_none()
        );
        assert!(store.load()?.ui.chat_gpt_plan_acknowledged_users.is_empty());

        let keys = vec!["a1".repeat(32), "b2".repeat(32)];
        config.ui.chat_gpt_plan_acknowledged_users = keys.clone();
        store.save(&config)?;
        let saved: toml::Value = toml::from_str(&std::fs::read_to_string(&path)?)?;
        assert_eq!(
            saved["ui"]["chat_gpt_plan_acknowledged_users"],
            toml::Value::Array(keys.iter().cloned().map(toml::Value::String).collect())
        );
        assert_eq!(store.load()?.ui, config.ui);
        Ok(())
    }

    #[test]
    fn required_missing_and_invalid_main_are_errors_without_rewriting_bytes() {
        let home = tempfile::tempdir().expect("temporary configuration home");
        let required = isolated_store(home.path()).require_existing();
        assert!(required.load_or_default().is_err());

        let bytes = b"not a valid current configuration";
        std::fs::create_dir_all(required.paths().config_dir()).expect("create isolated home");
        std::fs::write(required.paths().config_file(), bytes).expect("write invalid document");
        let optional = isolated_store(home.path());

        assert!(optional.load_or_default().is_err());
        assert_eq!(
            std::fs::read(optional.paths().config_file()).expect("read original bytes"),
            bytes
        );
    }
}

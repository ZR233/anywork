use std::fs;
#[cfg(feature = "config-document-migration")]
use std::fs::OpenOptions;
use std::io::ErrorKind;
#[cfg(feature = "config-document-migration")]
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::Arc;
#[cfg(feature = "config-document-migration")]
use std::time::{SystemTime, UNIX_EPOCH};

use crate::{PureError, Result};

type ConfigResult<T> = std::result::Result<T, super::ConfigRuntimeError>;

use super::credential::{CredentialStore, MemoryCredentialStore, SystemCredentialStore};
use super::current_document::MainDocumentExt as _;
#[cfg(all(test, feature = "config-document-migration"))]
use super::current_document::ProfileDocumentExt as _;
use super::{STUDIO_CONFIG_DIR_NAME, STUDIO_CONFIG_FILE_NAME, StudioConfig};
use pl_studio_config::current_document::store::DocumentReadError;

pub(super) use pl_studio_config::current_document::store::{
    SCHEMA_MIGRATION_DIR, SCHEMA_MIGRATION_JOURNAL,
};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ConfigPaths {
    config_dir: PathBuf,
    config_file: PathBuf,
    user_configuration: bool,
}

#[derive(Clone)]
pub struct ConfigStore {
    paths: ConfigPaths,
    pub(super) credentials: Arc<dyn CredentialStore>,
    observed: Arc<std::sync::Mutex<Option<super::credential_commit::Baseline>>>,
    transient: Option<Arc<StudioConfig>>,
    require_existing: bool,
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
        let home = crate::studio::paths::user_home_dir()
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

    pub(crate) fn reads_user_configuration(&self) -> bool {
        self.user_configuration
    }

    pub(crate) fn ensure_user_configuration(&self) -> Result<()> {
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

    pub(crate) fn model_catalogs_dir(&self) -> PathBuf {
        crate::studio::paths::StudioPaths::from_home(self.config_dir.clone()).model_catalogs_dir()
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
        let key = crate::studio::paths::storage_key(alias, "SSH server")
            .map_err(|error| PureError::ConfigError(error.to_string()))?;
        Ok(self.mcp_dir().join("ssh").join(key))
    }
}

impl ConfigStore {
    pub fn default_app() -> Result<Self> {
        Ok(Self::with_credential_store(
            ConfigPaths::for_current_user()?,
            Arc::new(SystemCredentialStore::default()),
        ))
    }

    pub fn for_studio_home(studio_home: impl Into<PathBuf>) -> Self {
        Self::with_credential_store(
            ConfigPaths::from_config_dir(studio_home),
            Arc::new(SystemCredentialStore::default()),
        )
    }

    pub(crate) fn transient(mut paths: ConfigPaths, config: StudioConfig) -> Self {
        paths.user_configuration = false;
        let mut store = Self::new(paths);
        store.transient = Some(Arc::new(config));
        store
    }

    pub(crate) fn require_existing(mut self) -> Self {
        self.require_existing = true;
        self
    }

    /// 创建使用进程内凭据存储的隔离配置实例。
    ///
    /// 生产桌面应用必须使用 [`Self::default_app`]，避免测试、fixture 或 driver 修改用户的系统凭据库。
    pub fn new(paths: ConfigPaths) -> Self {
        Self::with_credential_store(paths, Arc::new(MemoryCredentialStore::default()))
    }

    pub(super) fn with_credential_store(
        paths: ConfigPaths,
        credentials: Arc<dyn CredentialStore>,
    ) -> Self {
        Self {
            paths,
            credentials,
            observed: Arc::new(std::sync::Mutex::new(None)),
            transient: None,
            require_existing: false,
        }
    }

    /// 测试专用：用调用方持有的内存凭据库构造 store。
    ///
    /// 迁移专项测试需要观察"接续路径是否复制了旧 `provider:<id>` 关联"，因此必须与 fixture 共享
    /// 同一个凭据库；这不是生产构造入口，也不改变任何运行时行为。
    #[cfg(test)]
    pub(super) fn with_shared_credentials(
        paths: ConfigPaths,
        credentials: Arc<super::credential::MemoryCredentialStore>,
    ) -> Self {
        Self::with_credential_store(paths, credentials)
    }

    pub fn paths(&self) -> &ConfigPaths {
        &self.paths
    }

    pub fn load_ssh_password(&self, alias: &str) -> Result<Option<String>> {
        self.credentials
            .load_ssh(alias)
            .map(|secret| secret.filter(|value| !value.trim().is_empty()))
    }

    pub fn save_ssh_password(&self, alias: &str, secret: &str) -> Result<()> {
        self.credentials.save_ssh(alias, secret)
    }

    pub fn delete_ssh_password(&self, alias: &str) -> Result<()> {
        self.credentials.delete_ssh(alias)
    }

    pub(crate) fn bot_credentials(&self) -> crate::config::BotCredentialCapability {
        crate::config::BotCredentialCapability::new(self.credentials.clone())
    }

    /// 判断 `config.toml` 是否真实缺失。
    ///
    /// 只认路径条目本身不存在（`NotFound`）为缺失；权限、元数据或符号链接异常一律返回
    /// `Err`，避免把“存在但不可访问/已损坏”的配置误判为缺失，从而静默落入默认配置或
    /// 在保存路径上覆盖未知文件。
    fn config_absent(&self) -> Result<bool> {
        match fs::symlink_metadata(self.paths.config_file()) {
            Ok(_) => Ok(false),
            Err(error) if error.kind() == ErrorKind::NotFound => Ok(true),
            Err(error) => Err(self.config_path_error(error.into())),
        }
    }

    pub fn load_or_default(&self) -> Result<StudioConfig> {
        self.load_current(!self.require_existing)
            .map_err(Into::into)
    }

    /// Credential-commit recovery is part of the current format. A schema migration
    /// journal is a different operation and must not be resumed by ordinary readers.
    fn load_current(&self, allow_missing: bool) -> ConfigResult<StudioConfig> {
        if let Some(config) = &self.transient {
            return Ok((**config).clone());
        }
        Self::check_schema_journal(&self.paths)?;
        self.recover_current_credentials(|| self.read_current_main(true).map(|_| ()))?;
        let mut config = match self.read_current_main(allow_missing)? {
            Some(config) => config,
            None => StudioConfig::default_config()?,
        };
        self.hydrate_credentials(&mut config)?;
        Ok(config)
    }

    fn read_current_main(&self, allow_missing: bool) -> ConfigResult<Option<StudioConfig>> {
        // 当前主文档的读取、日志闸门与当前格式解码属于 pl-studio-config 的同一真实服务；
        // 本 store 只把 wire 文档转成 StudioConfig，并保持原有错误分类。
        let document = pl_studio_config::current_document::store::read_current_main(
            self.paths.config_file(),
            allow_missing,
            self.require_existing,
        )
        .map_err(|error| match error {
            DocumentReadError::Required { source } => {
                super::ConfigRuntimeError::RequiredConfiguration { source }
            }
            DocumentReadError::Io(source) => self.config_path_error(source.into()).into(),
            DocumentReadError::Decode(error) => super::current_document::read_error(error),
            DocumentReadError::PendingMigrationJournal(journal) => {
                super::ConfigRuntimeError::MaintenanceRequired(anyhow::anyhow!(
                    "pending configuration migration journal at {}",
                    journal.display()
                ))
            }
        })?;
        let Some(document) = document else {
            return Ok(None);
        };
        let config = document.into_config().map_err(|error| {
            super::ConfigRuntimeError::Migration(pl_studio_config::toml_schema::migration_error(
                self.paths.config_file(),
                "studio-config",
                Some(super::STUDIO_CONFIG_SCHEMA_VERSION),
                super::STUDIO_CONFIG_SCHEMA_VERSION,
                "validate",
                error,
            ))
        })?;
        Ok(Some(config))
    }

    pub(super) fn check_schema_journal(paths: &ConfigPaths) -> ConfigResult<()> {
        match pl_studio_config::current_document::store::ensure_no_pending_migration_journal(
            paths.config_dir(),
        ) {
            Ok(()) => Ok(()),
            Err(DocumentReadError::PendingMigrationJournal(journal)) => Err(
                super::ConfigRuntimeError::MaintenanceRequired(anyhow::anyhow!(
                    "pending configuration migration journal at {}",
                    journal.display()
                )),
            ),
            Err(DocumentReadError::Io(error)) => Err(PureError::from(error).into()),
            Err(other) => Err(super::ConfigRuntimeError::Migration(anyhow::anyhow!(
                other.to_string()
            ))),
        }
    }

    /// Without the maintainer, check before layout initialization or interactive
    /// backup/reset. This reads persisted documents but does not open the keyring,
    /// recover a credential transaction, create defaults, or change any files.
    #[cfg(not(feature = "config-document-migration"))]
    pub(crate) fn check_current_startup(paths: ConfigPaths) -> ConfigResult<()> {
        let store = Self::new(paths);
        Self::check_schema_journal(store.paths())?;
        store.read_current_main(true)?;
        super::AgentProfileCatalog::load_validated(store.paths())?;
        Ok(())
    }

    pub(super) fn load_current_for_initialization(&self) -> ConfigResult<StudioConfig> {
        self.load_current(!self.require_existing)
    }

    /// 启动期读取并校验配置。
    ///
    /// 只有 `config.toml` 缺失时才采用内存默认配置。其余任何未知/未来版本、不可解析、
    /// 当前 schema 校验失败或含内联凭据的输入都保留原字节并返回错误，不重写文件、
    /// 也不替换为默认配置；已知旧版本走数据保全式迁移路径。
    #[cfg(feature = "config-document-migration")]
    pub(crate) fn load_for_startup(&self) -> ConfigResult<StudioConfig> {
        if let Some(config) = &self.transient {
            return Ok((**config).clone());
        }
        if self.require_existing {
            // A profile-only interrupted migration must not substitute defaults for a missing main.
            fs::read(self.paths.config_file())
                .map_err(|source| super::ConfigRuntimeError::RequiredConfiguration { source })?;
        }
        self.recover_credentials()
            .map_err(|error| super::ConfigRuntimeError::Migration(error.into()))?;
        // 中断的迁移必须先接续同一操作，不能先按当前结构解析后发布新旧混合状态。
        super::schema_migration::resume_for_startup(&self.paths, self.credentials.as_ref())
            .map_err(super::ConfigRuntimeError::Migration)?;
        let content =
            if self.require_existing {
                Some(fs::read(self.paths.config_file()).map_err(|source| {
                    super::ConfigRuntimeError::RequiredConfiguration { source }
                })?)
            } else if self.config_absent()? {
                super::mcp_resource::ensure_default_host_builtins_if_fresh(&self.paths)
                    .map_err(|error| super::ConfigRuntimeError::Migration(error.into()))?;
                None
            } else {
                Some(fs::read(self.paths.config_file()).map_err(PureError::from)?)
            };
        let mut config = super::schema_migration::prepare_for_startup(
            &self.paths,
            self.credentials.as_ref(),
            content.as_deref(),
            &|path, bytes| {
                pl_tool::workspace::write_file_atomically(path, bytes).map_err(Into::into)
            },
        )
        .map_err(super::ConfigRuntimeError::Migration)?;
        self.hydrate_credentials(&mut config)?;
        Ok(config)
    }

    #[cfg(not(feature = "config-document-migration"))]
    pub(crate) fn load_for_startup(&self) -> ConfigResult<StudioConfig> {
        if self.transient.is_none() {
            // Check Profiles before deriving a default configuration or seeding Host MCP.
            super::AgentProfileCatalog::load_validated(&self.paths)?;
        }
        let config = self.load_current_for_initialization()?;
        if self.transient.is_none() && !self.require_existing && self.config_absent()? {
            super::mcp_resource::ensure_default_host_builtins_if_fresh(&self.paths)?;
        }
        Ok(config)
    }

    /// 为配置文件错误附上 `config.toml` 路径以便定位。保持 `Io` 类别不变，只消化
    /// `PureError` 文本，不引入任何配置内容、token 或凭据。
    fn config_path_error(&self, error: PureError) -> PureError {
        match error {
            PureError::Io(error) => PureError::Io(std::io::Error::new(
                error.kind(),
                format!(
                    "failed to access Studio config {}: {error}",
                    self.paths.config_file().display()
                ),
            )),
            PureError::ConfigError(message) => PureError::ConfigError(format!(
                "failed to load Studio config {}: {message}",
                self.paths.config_file().display()
            )),
            other => other,
        }
    }

    pub fn load(&self) -> Result<StudioConfig> {
        self.load_current(false).map_err(Into::into)
    }

    /// Saves against the binding last observed by this store. Existing unobserved files
    /// require a load first; the current system value is never adopted as an expected binding.
    pub fn save(&self, config: &StudioConfig) -> Result<()> {
        self.paths.ensure_user_configuration()?;
        self.save_with(config, |path, bytes| {
            pl_tool::workspace::write_file_atomically(path, bytes).map_err(Into::into)
        })
    }

    fn save_with(
        &self,
        config: &StudioConfig,
        replace: impl Fn(&Path, &[u8]) -> Result<()>,
    ) -> Result<()> {
        let baseline = self
            .observed
            .lock()
            .map_err(|_| super::credential_commit::recovery_required())?
            .clone();
        let baseline = match baseline {
            Some(value) => value,
            None if self.config_absent()? => super::credential_commit::Baseline::default(),
            None => {
                return Err(PureError::ConfigError(
                    "load configuration before saving its credential bindings".into(),
                ));
            }
        };
        self.commit_against(&baseline, config, &Default::default(), &replace)
    }

    pub(super) fn commit_config(
        &self,
        baseline: &StudioConfig,
        candidate: &StudioConfig,
        intents: &super::credential_commit::CredentialIntents,
    ) -> Result<()> {
        self.commit_config_with(baseline, candidate, intents, &|path, bytes| {
            pl_tool::workspace::write_file_atomically(path, bytes).map_err(Into::into)
        })
    }

    pub(crate) fn commit_config_with(
        &self,
        baseline: &StudioConfig,
        candidate: &StudioConfig,
        intents: &super::credential_commit::CredentialIntents,
        replace: &impl Fn(&Path, &[u8]) -> Result<()>,
    ) -> Result<()> {
        let baseline = super::credential_commit::Baseline::from_config(baseline)?;
        self.commit_against(&baseline, candidate, intents, replace)
    }

    fn commit_against(
        &self,
        baseline: &super::credential_commit::Baseline,
        candidate: &StudioConfig,
        intents: &super::credential_commit::CredentialIntents,
        replace: &impl Fn(&Path, &[u8]) -> Result<()>,
    ) -> Result<()> {
        let committed = super::credential_commit::Baseline::from_config(candidate)?;
        self.commit_credentials(baseline, candidate, intents, replace)?;
        self.remember_bindings(committed)
    }

    fn remember_bindings(&self, bindings: super::credential_commit::Baseline) -> Result<()> {
        *self
            .observed
            .lock()
            .map_err(|_| super::credential_commit::recovery_required())? = Some(bindings);
        Ok(())
    }

    fn hydrate_credentials(&self, config: &mut StudioConfig) -> Result<()> {
        let _locks = self.lock_accounts(config.models.accounts.keys().map(ToString::to_string))?;
        for (account_id, account) in &mut config.models.accounts {
            self.ensure_credential_available(account_id.as_str())?;
            if account.authentication == crate::AccountAuthenticationMethod::ChatGpt {
                account.bearer_token = None;
                let payload = self
                    .credentials
                    .load_strict(account_id.as_str())?
                    .ok_or_else(|| {
                        PureError::ConfigError("ChatGPT credential is missing".into())
                    })?;
                let record: pl_model_auth::chatgpt::ChatGptCredentialRecord =
                    serde_json::from_str(&payload).map_err(|_| {
                        PureError::ConfigError("ChatGPT credential is invalid".into())
                    })?;
                record
                    .validate()
                    .map_err(|error| PureError::ConfigError(error.to_string()))?;
                if account.chatgpt_account.as_ref() != Some(&record.account) {
                    return Err(PureError::ConfigError(
                        "ChatGPT credential identity conflicts with account".into(),
                    ));
                }
                account.chatgpt_session = Some(self.chatgpt_session(account_id.as_str(), &record)?);
                account.chatgpt_credentials = Some(record);
            } else {
                let secret = self.credentials.load(account_id.as_str())?;
                if secret.as_deref().is_some_and(|payload| {
                    serde_json::from_str::<pl_model_auth::chatgpt::ChatGptCredentialRecord>(payload)
                        .is_ok()
                }) {
                    // A crash or external inconsistency between config and keyring must fail
                    // closed, never reinterpret an OAuth record as an API Authorization value.
                    return Err(PureError::ConfigError(
                        "protected credential authentication does not match the account".into(),
                    ));
                }
                account.bearer_token = secret;
            }
        }
        self.remember_bindings(super::credential_commit::Baseline::from_config(config)?)
    }
}

pub(super) fn parse_current_config(content: &str) -> Result<StudioConfig> {
    let document =
        super::current_document::decode_main(Path::new(STUDIO_CONFIG_FILE_NAME), content)
            .map_err(|error| PureError::ConfigError(error.to_string()))?;
    document
        .into_config()
        .map_err(|error| PureError::ConfigError(error.to_string()))
}

#[cfg(feature = "config-document-migration")]
pub(super) fn write_config_backup(
    config_path: &Path,
    content: &[u8],
    kind: &str,
) -> Result<PathBuf> {
    let stamp = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_nanos())
        .unwrap_or_default();
    write_config_backup_at(config_path, content, kind, stamp)
}

#[cfg(feature = "config-document-migration")]
fn write_config_backup_at(
    config_path: &Path,
    content: &[u8],
    kind: &str,
    stamp: u128,
) -> Result<PathBuf> {
    for collision in 0..u32::MAX {
        let backup_path = config_backup_path(config_path, kind, stamp, collision);
        let mut backup = match OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&backup_path)
        {
            Ok(backup) => backup,
            Err(error) if error.kind() == ErrorKind::AlreadyExists => continue,
            Err(error) => return Err(error.into()),
        };
        let result = backup.write_all(content).and_then(|()| backup.sync_all());
        if let Err(error) = result {
            drop(backup);
            let _ = fs::remove_file(&backup_path);
            return Err(error.into());
        }
        return Ok(backup_path);
    }
    Err(PureError::ConfigError(
        "could not allocate a unique Studio config backup path".to_string(),
    ))
}

#[cfg(feature = "config-document-migration")]
fn config_backup_path(config_path: &Path, kind: &str, stamp: u128, collision: u32) -> PathBuf {
    let file_name = config_path
        .file_name()
        .and_then(|name| name.to_str())
        .unwrap_or(super::STUDIO_CONFIG_FILE_NAME);
    let suffix = if collision == 0 {
        format!("{kind}.{stamp}.bak")
    } else {
        format!("{kind}.{stamp}.{collision}.bak")
    };
    config_path.with_file_name(format!("{file_name}.{suffix}"))
}

pub(super) fn serialize_persisted_config(config: &StudioConfig) -> Result<String> {
    let mut persisted = config.clone();
    clear_inline_credentials(&mut persisted);
    super::current_document::main_from_config(&persisted)
        .and_then(|document| document.encode())
        .map_err(|error| {
            PureError::ConfigError(format!("failed to serialize Studio config: {error}"))
        })
}

fn clear_inline_credentials(config: &mut StudioConfig) {
    for account in config.models.accounts.values_mut() {
        account.bearer_token = None;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use pl_model::config::AccountId;

    #[test]
    fn strict_user_loader_requires_existing_main() {
        let directory = tempfile::tempdir().unwrap();
        let store =
            ConfigStore::new(ConfigPaths::from_config_dir(directory.path())).require_existing();
        assert!(matches!(
            store.load_for_startup(),
            Err(super::super::ConfigRuntimeError::RequiredConfiguration { .. })
        ));
        assert!(!store.paths.config_file().exists());
    }

    #[test]
    fn transient_configuration_ignores_disk_and_preserves_secrets_only_in_memory()
    -> anyhow::Result<()> {
        let directory = tempfile::tempdir()?;
        let paths = ConfigPaths::from_config_dir(directory.path());
        std::fs::write(paths.config_file(), "invalid user config")?;
        let mut config = StudioConfig::default_config()?;
        let (_, account) = config.models.accounts.iter_mut().next().unwrap();
        account.bearer_token = Some("one-run-secret".into());
        let store = ConfigStore::transient(paths.clone(), config.clone()).require_existing();
        assert_eq!(store.load_for_startup()?, config);
        assert_eq!(store.load()?, config);
        assert_eq!(store.load_or_default()?, config);
        assert!(store.save(&config).is_err());
        assert_eq!(
            std::fs::read_to_string(paths.config_file())?,
            "invalid user config"
        );
        assert!(!directory.path().join("data").exists());
        Ok(())
    }

    #[test]
    fn ordinary_loads_default_only_for_an_optional_absent_main() -> anyhow::Result<()> {
        let directory = tempfile::tempdir()?;
        let paths = ConfigPaths::from_config_dir(directory.path());
        let store = ConfigStore::new(paths.clone());
        let expected = StudioConfig::default_config()?;
        assert_eq!(store.load_or_default()?, expected);
        assert!(!paths.config_file().exists(), "default is in memory only");
        for strict in [store.clone(), store.clone().require_existing()] {
            assert!(
                matches!(strict.load(), Err(PureError::Io(error)) if error.kind() == ErrorKind::NotFound)
            );
        }
        assert!(matches!(
            store.clone().require_existing().load_or_default(),
            Err(PureError::Io(error)) if error.kind() == ErrorKind::NotFound
        ));

        fs::create_dir(paths.config_file())?;
        assert!(
            store.load_or_default().is_err(),
            "an existing non-file is not absent"
        );
        fs::remove_dir(paths.config_file())?;
        fs::write(paths.config_file(), "invalid current input")?;
        for error in [
            store.load().unwrap_err(),
            store.load_or_default().unwrap_err(),
        ] {
            assert!(
                error
                    .to_string()
                    .contains(&paths.config_file().display().to_string())
            );
        }
        assert_eq!(
            fs::read_to_string(paths.config_file())?,
            "invalid current input"
        );
        Ok(())
    }

    #[test]
    fn chatgpt_save_rolls_back_original_credentials_and_preserves_refresh_markers() {
        use crate::{AccountAuthenticationMethod, ChatGptAccountInfo};
        use pl_model_auth::chatgpt::ChatGptCredentialRecord;
        let (_directory, store) = isolated_store();
        let mut initial = StudioConfig::default_config().unwrap();
        let id = pl_model::config::AccountId::new("transaction-fixture").unwrap();
        let mut api = pl_model::config::builtin_account_catalog()
            .unwrap()
            .templates
            .into_iter()
            .find(|template| template.id.as_str() == "openai")
            .unwrap()
            .account;
        api.bearer_token = Some("original-api-key".into());
        api.bearer_token_env = None;
        initial.models.accounts.insert(id.clone(), api);
        store.save(&initial).unwrap();
        let original_bytes = fs::read(store.paths.config_file()).unwrap();
        let record = ChatGptCredentialRecord {
            schema_version: 1,
            registration_id: "transaction-registration".into(),
            account: ChatGptAccountInfo {
                issuer: "https://auth.openai.com".into(),
                subject: "fixture-subject".into(),
                client_id: "fixture-client".into(),
                email: None,
                plan_usage_enabled: true,
                codex: None,
            },
            ext_agent_host_id: "urn:uuid:00000000-0000-4000-8000-000000000001".into(),
            access_token: "transaction-access".into(),
            refresh_token: "transaction-refresh".into(),
            id_token: "transaction-verified-id".into(),
            scopes: vec!["chatgpt.tokens.use.direct".into()],
            expires_at: crate::studio::unix_seconds() + 3600,
            earliest_refresh_at: None,
            refresh_in_flight: false,
        };
        let mut candidate = initial.clone();
        let account = candidate.models.accounts.get_mut(&id).unwrap();
        account.authentication = AccountAuthenticationMethod::ChatGpt;
        account.chatgpt_account = Some(record.account.clone());
        account.chatgpt_credentials = Some(record.clone());
        account.chatgpt_session = Some(store.chatgpt_session(id.as_str(), &record).unwrap());
        account.bearer_token = None;
        let intents = super::super::credential_commit::CredentialIntents::for_account(
            id.as_str(),
            &crate::AccountAuthenticationIntent::ChatGpt {
                login_id: "fixture-login".into(),
                editor_id: "fixture-editor".into(),
            },
        );
        let calls = std::cell::Cell::new(0);
        let error = store
            .commit_config_with(&initial, &candidate, &intents, &|path, bytes| {
                pl_tool::workspace::write_file_atomically(path, bytes)?;
                calls.set(calls.get() + 1);
                if calls.get() > 1 {
                    return Ok(());
                }
                let protected = store.credentials.load_strict(id.as_str())?.unwrap();
                let written: ChatGptCredentialRecord = serde_json::from_str(&protected).unwrap();
                assert_eq!(written, record);
                Err(PureError::ConfigError(
                    "injected configuration commit failure".into(),
                ))
            })
            .unwrap_err();
        assert!(
            error
                .to_string()
                .contains("injected configuration commit failure")
        );
        assert_eq!(
            store
                .credentials
                .load_strict(id.as_str())
                .unwrap()
                .as_deref(),
            Some("original-api-key")
        );
        assert_eq!(fs::read(store.paths.config_file()).unwrap(), original_bytes);
        assert_eq!(store.load().unwrap(), initial);
        store
            .credentials
            .save_strict(id.as_str(), &serde_json::to_string(&record).unwrap())
            .unwrap();
        assert!(
            store.load().is_err(),
            "an OAuth record is never hydrated as an API key"
        );
        store
            .credentials
            .save_strict(id.as_str(), "original-api-key")
            .unwrap();
        store.commit_config(&initial, &candidate, &intents).unwrap();
        let mut in_flight = record.clone();
        in_flight.refresh_in_flight = true;
        store
            .credentials
            .save_strict(id.as_str(), &serde_json::to_string(&in_flight).unwrap())
            .unwrap();
        // An unrelated settings save carries a cached original record. It must not resurrect
        // a consumed refresh token or erase another process's pending-operation marker.
        store.save(&candidate).unwrap();
        let protected: ChatGptCredentialRecord =
            serde_json::from_str(&store.credentials.load_strict(id.as_str()).unwrap().unwrap())
                .unwrap();
        assert!(protected.refresh_in_flight);
        let encoded = fs::read_to_string(store.paths.config_file()).unwrap();
        assert!(!encoded.contains("transaction-access"));
        assert!(!encoded.contains("transaction-refresh"));
        let hydrated = store.load().unwrap();
        assert_eq!(
            hydrated.models.accounts[&id].chatgpt_credentials.as_ref(),
            Some(&in_flight)
        );
    }

    fn isolated_store() -> (tempfile::TempDir, ConfigStore) {
        let directory = tempfile::tempdir().expect("isolated config directory");
        let store = ConfigStore::new(ConfigPaths::from_config_dir(directory.path()));
        (directory, store)
    }

    fn write_table(path: &Path, table: &toml::Table) {
        fs::write(path, toml::to_string(table).expect("serialize test config"))
            .expect("write test config");
    }

    #[test]
    fn ordinary_read_distinguishes_historical_future_and_pending_schema() -> anyhow::Result<()> {
        let (_directory, store) = isolated_store();
        let config = StudioConfig::default_config()?;
        store.save(&config)?;
        assert_eq!(store.load()?, config);
        let path = store.paths().config_file();
        let mut document = read_table(path);
        for (version, requires_maintenance) in [(33, false), (34, true), (35, true), (37, false)] {
            document["schema_version"] = version.into();
            write_table(path, &document);
            let original = fs::read(path)?;
            let error = store.load_current_for_initialization().unwrap_err();
            let mapped = crate::studio_error_from_anyhow(error.into());
            let direct = store.load_or_default().unwrap_err().to_string();
            if requires_maintenance {
                if cfg!(feature = "config-document-migration") {
                    assert!(
                        direct.contains("restart Studio") && !direct.contains("full build"),
                        "{direct}"
                    );
                    assert!(
                        mapped.message.contains("重启 Studio")
                            && !mapped.message.contains("完整构建"),
                        "{mapped}"
                    );
                } else {
                    assert!(direct.contains("use a full build"), "{direct}");
                    assert!(mapped.message.contains("完整构建"), "{mapped}");
                }
            } else {
                assert!(direct.contains("TOML schema operation failed"), "{direct}");
                assert!(mapped.message.contains("配置迁移失败"), "{mapped}");
                assert!(!direct.contains("needs startup maintenance"), "{direct}");
            }
            assert_eq!(fs::read(path)?, original);
            assert!(migrated_backups(path).is_empty());
        }

        document["schema_version"] = super::super::STUDIO_CONFIG_SCHEMA_VERSION.into();
        write_table(path, &document);
        let journal_dir = store.paths().config_dir().join(SCHEMA_MIGRATION_DIR);
        fs::create_dir(&journal_dir)?;
        let journal = journal_dir.join(SCHEMA_MIGRATION_JOURNAL);
        fs::write(&journal, b"pending journal")?;
        let error = store.load_or_default().unwrap_err();
        assert!(
            error
                .to_string()
                .contains("pending configuration migration journal"),
            "{error}"
        );
        assert_eq!(fs::read(&journal)?, b"pending journal");
        Ok(())
    }

    #[test]
    fn invalid_current_config_preserves_the_original_without_a_migration_backup() {
        let (_directory, store) = isolated_store();
        let config = StudioConfig::default_config().unwrap();
        store.save(&config).unwrap();
        let path = store.paths.config_file();
        let mut table = read_table(path);
        table["models"]["accounts"]["deepseek"]
            .as_table_mut()
            .unwrap()
            .insert(
                "capabilities".into(),
                toml::Value::Table(toml::Table::from_iter([(
                    "source".to_string(),
                    toml::Value::String("preset_defaults".into()),
                )])),
            );
        write_table(path, &table);
        let original = fs::read(path).unwrap();
        assert!(store.load_for_startup().is_err());
        assert_eq!(fs::read(path).unwrap(), original);
        assert!(migrated_backups(path).is_empty());
    }

    fn read_table(path: &Path) -> toml::Table {
        toml::from_str(&fs::read_to_string(path).expect("read test config"))
            .expect("parse test config")
    }

    fn migrated_backups(config_file: &Path) -> Vec<PathBuf> {
        let Some(directory) = config_file.parent() else {
            return Vec::new();
        };
        let prefix = format!(
            "{}.migrated.",
            config_file
                .file_name()
                .and_then(|name| name.to_str())
                .unwrap_or(super::super::STUDIO_CONFIG_FILE_NAME)
        );
        fs::read_dir(directory)
            .expect("read config directory")
            .filter_map(|entry| entry.ok())
            .map(|entry| entry.path())
            .filter(|path| {
                path.file_name()
                    .and_then(|name| name.to_str())
                    .is_some_and(|name| name.starts_with(&prefix) && name.ends_with(".bak"))
            })
            .collect()
    }

    /// 34→当前 schema：前进版本并迁移 schema 1 Profile，Native 账号、路由、搜索设置与用户 Profile 原样保留。
    #[cfg(feature = "config-document-migration")]
    #[test]
    fn schema_34_upgrades_with_native_profiles_and_preserves_config() {
        let (_directory, store) = isolated_store();
        let config = StudioConfig::default_config().expect("bundled defaults");
        store.save(&config).expect("save current schema");
        let path = store.paths.config_file();
        let mut table = read_table(path);
        table.insert("schema_version".into(), toml::Value::Integer(34));
        let _ = table.remove("acp");
        write_table(path, &table);
        let original = fs::read(path).expect("original schema 34 bytes");
        let agents = store.paths.agents_dir();
        fs::create_dir_all(&agents).expect("agents directory");
        let profile = concat!(
            "schema_version = 1\n",
            "display_name = \"Verify\"\n",
            "description = \"Checks conversions\"\n",
            "when_to_use = \"after a migration\"\n",
            "system_instructions = \"verify\"\n",
            "account_id = \"deepseek\"\n",
            "model_id = \"deepseek-flash\"\n",
            "effort = \"high\"\n",
        );
        fs::write(agents.join("verify.toml"), profile).expect("write user profile");

        let loaded = store.load_for_startup().expect("schema 34 migrates");
        assert_eq!(
            loaded.schema_version,
            super::super::STUDIO_CONFIG_SCHEMA_VERSION
        );
        assert!(
            super::super::acp_resource::scan(store.paths())
                .definitions
                .is_empty(),
            "schema 23 carries no ACP accounts"
        );
        assert_eq!(loaded.models.accounts, config.models.accounts);
        assert_eq!(loaded.models.routes, config.models.routes);
        assert_eq!(loaded.mode_model_routes, config.mode_model_routes);
        assert_eq!(loaded.web_search, config.web_search);
        assert_eq!(loaded.deepseek_web_search, config.deepseek_web_search);
        assert_eq!(loaded.skills, config.skills);
        let profile_path = agents.join("verify.toml");
        let current_profile = fs::read_to_string(&profile_path).expect("reread profile");
        let current_profile =
            super::super::document_migration::load_profile(&profile_path, &current_profile)
                .expect("load migrated Profile");
        assert_eq!(current_profile.source_version, 3);
        assert!(!current_profile.migrated);
        let current_profile = current_profile.document.into_profile().unwrap();
        assert_eq!(current_profile.display_name, "Verify");
        assert_eq!(current_profile.description, "Checks conversions");
        assert_eq!(current_profile.when_to_use, "after a migration");
        let crate::AgentBinding::Native(native) = current_profile.binding else {
            panic!("schema 1 Profile must migrate to Native");
        };
        assert_eq!(native.system_instructions.as_deref(), Some("verify"));
        let route = native.route.expect("migrated Native route");
        assert_eq!(route.account_id, "deepseek");
        assert_eq!(route.model_id, "deepseek-flash");
        assert_eq!(route.effort.as_deref(), Some("high"));
        assert_eq!(
            fs::read(migrated_backups(path).pop().expect("migration backup")).expect("read backup"),
            original
        );
    }

    #[cfg(feature = "config-document-migration")]
    #[test]
    fn schema_35_upgrades_explicit_subscription_without_inventing_inclusion() {
        let (_directory, store) = isolated_store();
        let config = StudioConfig::default_config().unwrap();
        store.save(&config).unwrap();
        let path = store.paths.config_file();
        let mut old = read_table(path);
        old.insert("schema_version".into(), 35.into());
        let accounts = old["models"]["accounts"].as_table_mut().unwrap();
        let mut explicit = accounts["deepseek"].clone();
        explicit
            .as_table_mut()
            .unwrap()
            .insert("billing_kind".into(), "subscription".into());
        accounts.insert("explicit".into(), explicit);
        write_table(path, &old);
        let original = fs::read(path).unwrap();

        let upgraded = store.load_for_startup().unwrap();
        assert_eq!(upgraded.schema_version, 36);
        let account = |id| &upgraded.models.accounts[&AccountId::new(id).unwrap()];
        assert_eq!(
            account("explicit").billing_policy,
            Some(crate::BillingPolicy::Subscription {
                overage: crate::OveragePolicy::Unknown,
            })
        );
        assert_eq!(account("deepseek").billing_policy, None);
        assert_eq!(
            account("deepseek").billing_policy().unwrap(),
            crate::BillingPolicy::Metered {
                tariff: crate::AccountTariff::Standard,
            },
        );
        let persisted = fs::read_to_string(path).unwrap();
        assert!(persisted.contains("schema_version = 36"));
        assert!(persisted.contains("billing_policy.overage"));
        assert!(!persisted.contains("billing_kind"));
        let backups = migrated_backups(path);
        assert_eq!(backups.len(), 1);
        assert_eq!(fs::read(&backups[0]).unwrap(), original);
        assert_eq!(store.load_for_startup().unwrap(), upgraded);
        assert_eq!(migrated_backups(path), backups);
    }

    #[test]
    fn unknown_future_schema_fails_closed_without_rewrite() {
        let (_directory, store) = isolated_store();
        let config = StudioConfig::default_config().expect("bundled defaults");
        store.save(&config).expect("save current schema");
        let path = store.paths.config_file();
        let mut table = read_table(path);
        // 真正的"未来版本"：始终比当前 schema 高一级，不随版本提升失效。
        table.insert(
            "schema_version".into(),
            toml::Value::Integer(i64::from(crate::STUDIO_CONFIG_SCHEMA_VERSION) + 1),
        );
        write_table(path, &table);
        let original = fs::read(path).expect("original future-schema bytes");

        let error = store
            .load_for_startup()
            .expect_err("future schema must fail closed");
        assert!(
            matches!(error, super::super::ConfigRuntimeError::Migration(_)),
            "future schema is a config error: {error}"
        );
        assert_eq!(fs::read(path).expect("reread config"), original);
        assert!(
            migrated_backups(path).is_empty(),
            "no backup for fail-closed load"
        );
    }

    #[test]
    fn pre_cutoff_schema_fails_closed_without_rewrite() {
        let (_directory, store) = isolated_store();
        let config = StudioConfig::default_config().expect("bundled defaults");
        store.save(&config).expect("save current schema");
        let path = store.paths.config_file();
        let mut table = read_table(path);
        table.insert("schema_version".into(), toml::Value::Integer(33));
        write_table(path, &table);
        let original = fs::read(path).expect("original schema 33 bytes");

        let error = store
            .load_for_startup()
            .expect_err("pre-cutoff schema 33 must fail closed");
        assert!(
            matches!(error, super::super::ConfigRuntimeError::Migration(_)),
            "pre-cutoff rejection is a migration error: {error}"
        );
        assert_eq!(fs::read(path).expect("reread config"), original);
        assert!(
            migrated_backups(path).is_empty(),
            "no backup for fail-closed load"
        );
    }

    #[test]
    fn user_loader_accepts_gemini_protocol_account_in_current_schema() {
        let directory = tempfile::tempdir().unwrap();
        let toml = r#"schema_version = 36

[models.accounts.vertex]
template = "vertex-ai"
protocol = "gemini"
name = "Vertex AI Gemini"
authentication = "apiKey"
base_url = "https://aiplatform.googleapis.com/v1/publishers/google"
bearer_token_env = "GCP_API_KEY"

[models.accounts.vertex.capabilities]
source = "template_defaults"

[models.accounts.vertex.catalog]
source = "bundled"
catalog = "vertex-ai"

[mode_model_routes."mode.auto"]
account_id = "vertex"
model_id = "gemini-4-hydrogen"
effort = "high"
"#;
        let cli =
            ConfigStore::new(ConfigPaths::from_config_dir(directory.path())).require_existing();
        fs::write(cli.paths.config_file(), toml).unwrap();
        let loaded = cli
            .load_for_startup()
            .expect("schema 36 gemini config loads");
        assert_eq!(
            loaded.models.accounts[&AccountId::new("vertex").unwrap()]
                .protocol
                .as_str(),
            "gemini"
        );
        let serialized = serialize_persisted_config(&loaded).expect("gemini config serializes");
        assert!(serialized.contains("protocol = \"gemini\""));
    }
}

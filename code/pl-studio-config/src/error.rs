//! 配置域的稳定错误类别。
//!
//! 传输适配层按这些类别映射产品错误码；本 crate 不依赖 Runtime 的错误映射实现。

use pl_protocol::PureError;

use crate::acp_resource::AcpDefinitionError;

/// Settings owner 的稳定失败类别。
#[derive(Debug, thiserror::Error)]
pub enum ConfigRuntimeError {
    #[error("Account display name is already in use")]
    DuplicateAccountName,
    #[error("required config.toml could not be read")]
    RequiredConfiguration {
        #[source]
        source: std::io::Error,
    },
    #[error(transparent)]
    AcpDefinition(#[from] AcpDefinitionError),
    #[error("model discovery is unsupported for this account")]
    ModelDiscoveryUnsupported,
    #[error("Native model selection rejected")]
    NativeModelRejected(#[source] pl_studio_protocol::StudioError),
    #[error(
        "bundled Agent product resources are invalid; startup must stop without data recovery: {0:#}"
    )]
    BundledAgentCatalog(#[source] anyhow::Error),
    #[cfg_attr(
        feature = "config-document-migration",
        error(
            "configuration needs startup maintenance; restart Studio to perform it; original files preserved: {0}"
        )
    )]
    #[cfg_attr(
        not(feature = "config-document-migration"),
        error(
            "configuration needs startup maintenance; use a full build with configuration migration enabled; original files preserved: {0}"
        )
    )]
    MaintenanceRequired(#[source] anyhow::Error),
    #[error("configuration migration failed: {0}")]
    Migration(#[source] anyhow::Error),
    #[error("work mode configuration requires repair; original files preserved: {0:#}")]
    ModeDefinitions(#[source] anyhow::Error),
    #[error("Agent Profile {0} changed since it was opened")]
    ProfileConflict(String),
    #[error("settings revision conflict: expected {expected}, actual {actual}")]
    StaleRevision { expected: u64, actual: u64 },
    #[error(transparent)]
    Core(#[from] PureError),
}

impl From<ConfigRuntimeError> for PureError {
    fn from(error: ConfigRuntimeError) -> Self {
        match error {
            ConfigRuntimeError::RequiredConfiguration { source } => PureError::Io(source),
            ConfigRuntimeError::AcpDefinition(error) => PureError::ConfigError(error.to_string()),
            ConfigRuntimeError::ModelDiscoveryUnsupported => {
                PureError::ConfigError("model discovery is unsupported".into())
            }
            ConfigRuntimeError::NativeModelRejected(error) => {
                PureError::ConfigError(error.message.clone())
            }
            ConfigRuntimeError::DuplicateAccountName
            | ConfigRuntimeError::ProfileConflict(_)
            | ConfigRuntimeError::MaintenanceRequired(_) => {
                PureError::ConfigError(error.to_string())
            }
            ConfigRuntimeError::Core(error) => error,
            ConfigRuntimeError::Migration(error) => match error.downcast::<PureError>() {
                Ok(error) => error,
                Err(error) => PureError::ConfigError(error.to_string()),
            },
            ConfigRuntimeError::BundledAgentCatalog(error) => {
                PureError::ConfigError(format!("bundled Agent resources are invalid: {error:#}"))
            }
            ConfigRuntimeError::ModeDefinitions(error) => PureError::ConfigError(format!(
                "work mode configuration requires repair: {error:#}"
            )),
            ConfigRuntimeError::StaleRevision { expected, actual } => PureError::ConfigError(
                format!("settings revision conflict: expected {expected}, actual {actual}"),
            ),
        }
    }
}

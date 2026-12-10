//! Current v5 wire DTO and shared migration-boundary values.
use super::{BOT_CONFIG_SCHEMA_VERSION, BotConfigFile, BotPlatformConfig};
use crate::platforms::feishu::FeishuBotConfig;
use anyhow::Result;
use pl_studio_config::bot_credentials::{BotCredentialRef, BotCredentialRefKind};
use pl_studio_protocol::BotModelRoute;
use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;
use version_migrate::{IntoDomain, Versioned};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct FrozenBotModelRoute {
    pub account_id: String,
    pub model_id: String,
    pub effort: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum FrozenBotCredentialRefKind {
    System,
    Session,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FrozenBotCredentialRef {
    pub kind: FrozenBotCredentialRefKind,
    pub version: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FrozenFeishuBotConfig {
    pub app_id: String,
    pub trusted_open_ids: BTreeSet<String>,
    pub trusted_chat_ids: BTreeSet<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(
    tag = "platform",
    content = "platform_config",
    rename_all = "camelCase"
)]
pub enum FrozenBotPlatformConfig {
    FeishuChina(FrozenFeishuBotConfig),
}

/// Connector project association is optional.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Versioned)]
#[versioned(version = "5.0.0")]
#[serde(deny_unknown_fields)]
pub struct BotConfigV5 {
    pub id: String,
    pub name: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub workspace_id: String,
    #[serde(flatten)]
    pub platform: FrozenBotPlatformConfig,
    pub enabled: bool,
    pub tools_enabled: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model_route: Option<FrozenBotModelRoute>,
    pub config_revision: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub selected_ref: Option<FrozenBotCredentialRef>,
    pub created_at: i64,
    pub updated_at: i64,
}

impl IntoDomain<BotConfigV5> for BotConfigV5 {
    fn into_domain(self) -> BotConfigV5 {
        self
    }
}

impl From<FrozenBotModelRoute> for BotModelRoute {
    fn from(value: FrozenBotModelRoute) -> Self {
        Self {
            account_id: value.account_id,
            model_id: value.model_id,
            effort: value.effort,
        }
    }
}

impl From<BotModelRoute> for FrozenBotModelRoute {
    fn from(value: BotModelRoute) -> Self {
        Self {
            account_id: value.account_id,
            model_id: value.model_id,
            effort: value.effort,
        }
    }
}

impl From<FrozenBotCredentialRef> for BotCredentialRef {
    fn from(value: FrozenBotCredentialRef) -> Self {
        Self {
            kind: match value.kind {
                FrozenBotCredentialRefKind::System => BotCredentialRefKind::System,
                FrozenBotCredentialRefKind::Session => BotCredentialRefKind::Session,
            },
            version: value.version,
        }
    }
}

impl From<BotCredentialRef> for FrozenBotCredentialRef {
    fn from(value: BotCredentialRef) -> Self {
        Self {
            kind: match value.kind {
                BotCredentialRefKind::System => FrozenBotCredentialRefKind::System,
                BotCredentialRefKind::Session => FrozenBotCredentialRefKind::Session,
            },
            version: value.version,
        }
    }
}

impl From<FrozenFeishuBotConfig> for FeishuBotConfig {
    fn from(value: FrozenFeishuBotConfig) -> Self {
        Self {
            app_id: value.app_id,
            trusted_open_ids: value.trusted_open_ids,
            trusted_chat_ids: value.trusted_chat_ids,
        }
    }
}

impl From<&FeishuBotConfig> for FrozenFeishuBotConfig {
    fn from(value: &FeishuBotConfig) -> Self {
        Self {
            app_id: value.app_id.clone(),
            trusted_open_ids: value.trusted_open_ids.clone(),
            trusted_chat_ids: value.trusted_chat_ids.clone(),
        }
    }
}

impl From<FrozenBotPlatformConfig> for BotPlatformConfig {
    fn from(value: FrozenBotPlatformConfig) -> Self {
        match value {
            FrozenBotPlatformConfig::FeishuChina(config) => Self::FeishuChina(config.into()),
        }
    }
}

impl From<&BotPlatformConfig> for FrozenBotPlatformConfig {
    fn from(value: &BotPlatformConfig) -> Self {
        match value {
            BotPlatformConfig::FeishuChina(config) => Self::FeishuChina(config.into()),
        }
    }
}

impl TryFrom<BotConfigV5> for BotConfigFile {
    type Error = anyhow::Error;

    fn try_from(document: BotConfigV5) -> Result<Self> {
        Ok(Self {
            schema_version: BOT_CONFIG_SCHEMA_VERSION,
            id: document.id,
            name: document.name,
            workspace_id: document.workspace_id,
            platform: document.platform.into(),
            enabled: document.enabled,
            tools_enabled: document.tools_enabled,
            model_route: document.model_route.map(Into::into),
            config_revision: document.config_revision,
            selected_ref: document.selected_ref.map(Into::into),
            created_at: document.created_at,
            updated_at: document.updated_at,
        })
    }
}

impl From<&BotConfigFile> for BotConfigV5 {
    fn from(config: &BotConfigFile) -> Self {
        Self {
            id: config.id.clone(),
            name: config.name.clone(),
            workspace_id: config.workspace_id.clone(),
            platform: FrozenBotPlatformConfig::from(&config.platform),
            enabled: config.enabled,
            tools_enabled: config.tools_enabled,
            model_route: config.model_route.clone().map(Into::into),
            config_revision: config.config_revision,
            selected_ref: config.selected_ref.clone().map(Into::into),
            created_at: config.created_at,
            updated_at: config.updated_at,
        }
    }
}

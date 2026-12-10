//! Current connector bot config and its v5 encoding.
use crate::platforms::feishu::{
    FeishuBotConfig,
    protocol::error::{FeishuError, FeishuErrorKind},
};
use pl_studio_config::bot_credentials::BotCredentialRef;
use pl_studio_protocol::BotModelRoute;
use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;
use std::time::{SystemTime, UNIX_EPOCH};
pub mod wire;

pub const BOT_CONFIG_SCHEMA_VERSION: u32 = 5;
pub const BOT_CONFIG_ENTITY: &str = "bot_config";
pub const BOT_CONFIG_VERSION_KEY: &str = "schema_version";

fn unix_seconds() -> i64 {
    i64::try_from(
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |duration| duration.as_secs()),
    )
    .unwrap_or(i64::MAX)
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BotConfigFile {
    /// Disk / snapshot source schema, not the in-memory platform shape.
    pub schema_version: u32,
    pub id: String,
    pub name: String,
    pub workspace_id: String,
    pub platform: BotPlatformConfig,
    pub enabled: bool,
    pub tools_enabled: bool,
    pub model_route: Option<BotModelRoute>,
    pub config_revision: u64,
    pub selected_ref: Option<BotCredentialRef>,
    pub created_at: i64,
    pub updated_at: i64,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(
    tag = "platform",
    content = "platform_config",
    rename_all = "camelCase"
)]
pub enum BotPlatformConfig {
    FeishuChina(FeishuBotConfig),
}

impl BotConfigFile {
    pub fn feishu(&self) -> &FeishuBotConfig {
        match &self.platform {
            BotPlatformConfig::FeishuChina(config) => config,
        }
    }

    pub fn feishu_mut(&mut self) -> &mut FeishuBotConfig {
        match &mut self.platform {
            BotPlatformConfig::FeishuChina(config) => config,
        }
    }

    pub fn new(
        id: String,
        name: String,
        workspace_id: String,
        app_id: String,
    ) -> Result<Self, FeishuError> {
        validate_bot_id(&id)?;
        validate_app_id(&app_id)?;
        if name.trim().is_empty() {
            return Err(FeishuError::new(
                FeishuErrorKind::Rejected,
                "bot name is required",
                false,
                None,
            ));
        }
        let now = unix_seconds();
        Ok(Self {
            schema_version: BOT_CONFIG_SCHEMA_VERSION,
            id,
            name,
            workspace_id,
            platform: BotPlatformConfig::FeishuChina(FeishuBotConfig {
                app_id,
                trusted_open_ids: BTreeSet::new(),
                trusted_chat_ids: BTreeSet::new(),
            }),
            enabled: true,
            tools_enabled: false,
            model_route: None,
            config_revision: 1,
            selected_ref: None,
            created_at: now,
            updated_at: now,
        })
    }

    pub fn bump(&mut self) {
        self.config_revision = self.config_revision.saturating_add(1);
        self.updated_at = unix_seconds();
    }
}

pub fn validate_bot_id(bot_id: &str) -> Result<(), FeishuError> {
    if !pl_studio_protocol::is_bot_id(bot_id) {
        return Err(FeishuError::new(
            FeishuErrorKind::Rejected,
            "invalid bot id",
            false,
            None,
        ));
    }
    Ok(())
}

pub fn validate_app_id(app_id: &str) -> Result<(), FeishuError> {
    if app_id.trim().is_empty() || app_id.len() > 128 {
        return Err(FeishuError::new(
            FeishuErrorKind::Rejected,
            "invalid app id",
            false,
            None,
        ));
    }
    Ok(())
}

pub fn encode_current_config(config: &BotConfigFile) -> Result<String, FeishuError> {
    pl_studio_config::toml_schema::encode(&wire::BotConfigV5::from(config), BOT_CONFIG_VERSION_KEY)
        .map_err(|error| {
            FeishuError::new(
                FeishuErrorKind::Protocol,
                format!("invalid bot config: {error}"),
                false,
                None,
            )
            .with_source(error)
        })
}

fn map_schema_error(error: impl Into<anyhow::Error>) -> FeishuError {
    let error = error.into();
    FeishuError::new(
        FeishuErrorKind::Protocol,
        format!("invalid bot config: {error}"),
        false,
        None,
    )
    .with_source(error)
}

fn validate_current(
    path: &std::path::Path,
    document: wire::BotConfigV5,
) -> Result<BotConfigFile, FeishuError> {
    let config = BotConfigFile::try_from(document).map_err(map_schema_error)?;
    validate_bot_id(&config.id)
        .and_then(|()| validate_app_id(&config.feishu().app_id))
        .map_err(|error| {
            map_schema_error(pl_studio_config::toml_schema::migration_error(
                path,
                BOT_CONFIG_ENTITY,
                Some(BOT_CONFIG_SCHEMA_VERSION),
                BOT_CONFIG_SCHEMA_VERSION,
                "validate",
                error,
            ))
        })?;
    Ok(config)
}

/// Normal admission reads only v5; historical documents belong to migration.
pub fn parse_current_config(
    path: &std::path::Path,
    text: &str,
) -> Result<BotConfigFile, FeishuError> {
    let document = pl_studio_config::toml_schema::decode_current::<wire::BotConfigV5>(
        path,
        text,
        BOT_CONFIG_ENTITY,
        BOT_CONFIG_VERSION_KEY,
    )
    .map_err(map_schema_error)?;
    validate_current(path, document)
}

/// Encode the current journal snapshot with its v5 header.
pub fn encode_current_snapshot(config: &BotConfigFile) -> Result<serde_json::Value, FeishuError> {
    let mut value =
        serde_json::to_value(wire::BotConfigV5::from(config)).map_err(map_schema_error)?;
    let object = value
        .as_object_mut()
        .ok_or_else(|| map_schema_error(anyhow::anyhow!("bot config must be an object")))?;
    if object
        .insert(
            BOT_CONFIG_VERSION_KEY.into(),
            BOT_CONFIG_SCHEMA_VERSION.into(),
        )
        .is_some()
    {
        return Err(map_schema_error(anyhow::anyhow!(
            "document DTO must not contain its root schema header"
        )));
    }
    Ok(value)
}

/// Decode a current journal snapshot without accepting a caller-selected version.
pub fn decode_current_snapshot(
    path: &std::path::Path,
    mut value: serde_json::Value,
) -> Result<BotConfigFile, FeishuError> {
    let object = value
        .as_object_mut()
        .ok_or_else(|| map_schema_error(anyhow::anyhow!("bot config must be an object")))?;
    let version = object
        .remove(BOT_CONFIG_VERSION_KEY)
        .and_then(|value| value.as_u64());
    if version != Some(u64::from(BOT_CONFIG_SCHEMA_VERSION)) {
        return Err(map_schema_error(anyhow::anyhow!(
            "invalid current bot config version"
        )));
    }
    let document = serde_json::from_value(value).map_err(|error| {
        map_schema_error(pl_studio_config::toml_schema::migration_error(
            path,
            BOT_CONFIG_ENTITY,
            Some(BOT_CONFIG_SCHEMA_VERSION),
            BOT_CONFIG_SCHEMA_VERSION,
            "decode",
            error,
        ))
    })?;
    validate_current(path, document)
}

/// Persist current format only; recognized historical rollback belongs to migration.
pub fn save_current_config(
    path: &std::path::Path,
    config: &BotConfigFile,
) -> Result<(), FeishuError> {
    let text = encode_current_config(config)?;
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).map_err(|error| {
            FeishuError::new(
                FeishuErrorKind::Unavailable,
                format!("failed to create bot directory: {error}"),
                true,
                None,
            )
            .with_source(error)
        })?;
    }
    pl_tool::workspace::write_file_atomically(path, text.as_bytes()).map_err(|error| {
        FeishuError::new(
            FeishuErrorKind::Unavailable,
            format!("failed to write bot config: {error}"),
            true,
            None,
        )
        .with_source(error)
    })
}

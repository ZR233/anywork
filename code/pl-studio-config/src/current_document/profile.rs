use super::VERSION_KEY;
use crate::acp::validate_acp_account_id;
use crate::acp_resource::AcpDefinitionsSnapshot;
use crate::desired::StudioConfig;
use crate::document_wire::{
    AgentWorkspaceMode, ProfileNativeWire, ProfileRouteWire, default_true as enabled,
};
use crate::toml_schema;
use anyhow::Result;
use pl_model::config::{AccountId, AgentRoleId, ModelRouteConfig, ReasoningEffort};
use pl_protocol::{AgentWorkspaceMode as CurrentWorkspaceMode, PureError};
use pl_studio_protocol::{AcpAgentConfig, AgentBinding, NativeAgentConfig, NewThreadModelRoute};
use serde::{Deserialize, Serialize};
use std::path::Path;
use version_migrate::{IntoDomain, Versioned};

pub(super) const ENTITY: &str = "agent-profile";
/// First formal version still supported by official startup maintenance.
pub const FIRST_MAINTAINED_SCHEMA: u32 = 1;

/// Current Profile wire; ACP references only the stable user definition id.
#[derive(Debug, Clone, Serialize, Deserialize, Versioned)]
#[versioned(version = "3.0.0")]
#[serde(deny_unknown_fields)]
pub struct ProfileDocument {
    #[serde(default = "enabled")]
    pub enabled: bool,
    pub display_name: String,
    pub description: String,
    pub when_to_use: String,
    #[serde(default)]
    pub workspace_mode: AgentWorkspaceMode,
    pub binding: ProfileBinding,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "camelCase")]
pub enum ProfileBinding {
    Native(ProfileNativeWire),
    Acp(ProfileAcp),
}
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ProfileAcp {
    pub account_id: String,
}

impl From<&AgentBinding> for ProfileBinding {
    fn from(binding: &AgentBinding) -> Self {
        match binding {
            AgentBinding::Native(native) => Self::Native(ProfileNativeWire {
                route: native.route.as_ref().map(|route| ProfileRouteWire {
                    account_id: route.account_id.clone(),
                    model_id: route.model_id.clone(),
                    effort: route.effort.clone(),
                }),
                system_instructions: native.system_instructions.clone(),
            }),
            AgentBinding::Acp(acp) => Self::Acp(ProfileAcp {
                account_id: acp.account_id.clone(),
            }),
        }
    }
}

impl From<ProfileBinding> for AgentBinding {
    fn from(wire: ProfileBinding) -> Self {
        match wire {
            ProfileBinding::Native(native) => Self::Native(NativeAgentConfig {
                route: native.route.map(|route| NewThreadModelRoute {
                    account_id: route.account_id,
                    model_id: route.model_id,
                    effort: route.effort,
                }),
                system_instructions: native.system_instructions,
            }),
            ProfileBinding::Acp(acp) => Self::Acp(AcpAgentConfig {
                account_id: acp.account_id,
            }),
        }
    }
}

impl IntoDomain<ProfileDocument> for ProfileDocument {
    fn into_domain(self) -> Self {
        self
    }
}

impl ProfileDocument {
    pub fn encode(&self) -> Result<String> {
        toml_schema::encode(self, VERSION_KEY)
    }

    /// 转换为领域 Profile；工作区模式经显式共享的持久表示转换。
    pub fn into_profile(self) -> Result<UserAgentProfile> {
        Ok(UserAgentProfile {
            enabled: self.enabled,
            display_name: self.display_name,
            description: self.description,
            when_to_use: self.when_to_use,
            workspace_mode: super::into_current(&self.workspace_mode)?,
            binding: self.binding.into(),
        })
    }
}

/// 由领域 Profile 生成当前线格式文档。
pub fn profile_from_current(profile: &UserAgentProfile) -> Result<ProfileDocument> {
    Ok(ProfileDocument {
        enabled: profile.enabled,
        display_name: profile.display_name.clone(),
        description: profile.description.clone(),
        when_to_use: profile.when_to_use.clone(),
        workspace_mode: super::into_current(&profile.workspace_mode)?,
        binding: (&profile.binding).into(),
    })
}

/// 单个用户 Agent Profile 的领域表示；持久线格式只由 [`ProfileDocument`] 持有。
///
/// 其 TOML 序列化同时是规范化内容修订的输入，字段与线属性不得随实现改变。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct UserAgentProfile {
    #[serde(default = "enabled")]
    pub enabled: bool,
    pub display_name: String,
    pub description: String,
    pub when_to_use: String,
    #[serde(default)]
    pub workspace_mode: CurrentWorkspaceMode,
    pub binding: AgentBinding,
}

/// 校验 Agent Profile 稳定 ID：1..=64 个小写 ASCII 字母/数字/`-`/`_`。
///
/// 文档读写与迁移候选共用同一规则；不复制第二套命名约束，也不放宽到其它字符。
/// 内置与根等保留 ID 由宿主的内置目录判定，不属于格式规则。
pub fn validate_profile_id(profile_id: &str) -> pl_protocol::Result<()> {
    let valid = !profile_id.is_empty()
        && profile_id.len() <= 64
        && profile_id.bytes().all(|byte| {
            byte.is_ascii_lowercase() || byte.is_ascii_digit() || matches!(byte, b'-' | b'_')
        });
    if valid {
        Ok(())
    } else {
        Err(PureError::ConfigError(format!(
            "invalid Agent Profile id `{profile_id}`; use 1-64 lowercase ASCII letters, digits, '-' or '_'"
        )))
    }
}

/// 校验 Profile 可提交：字段规则，加上账号/模型路由或 ACP 定义的引用。
pub fn validate_user_profile(
    profile_id: &str,
    profile: &UserAgentProfile,
    config: &StudioConfig,
    definitions: &AcpDefinitionsSnapshot,
) -> pl_protocol::Result<()> {
    validate_user_profile_fields(profile_id, profile)?;
    match &profile.binding {
        AgentBinding::Native(native) => {
            let route = native.route.as_ref().ok_or_else(|| {
                PureError::ConfigError("child Native Profile has no model route".into())
            })?;
            config
                .models
                .resolve_route(
                    AgentRoleId::new(profile_id)?,
                    &ModelRouteConfig {
                        account_id: AccountId::new(route.account_id.clone())?,
                        model_id: route.model_id.clone(),
                        effort: route.effort.clone().map(ReasoningEffort::new),
                    },
                )
                .map(|_| ())
        }
        AgentBinding::Acp(acp) => {
            let entry = definitions
                .definitions
                .get(&acp.account_id)
                .ok_or_else(|| {
                    PureError::ConfigError(format!("unknown ACP account `{}`", acp.account_id))
                })?;
            entry.definition.validate()
        }
    }
}

/// 字段级规则：元数据非空、Native 路由与指令、ACP 账号 ID；不解析引用。
pub fn validate_user_profile_fields(
    profile_id: &str,
    profile: &UserAgentProfile,
) -> pl_protocol::Result<()> {
    validate_user_profile_metadata(profile_id, profile)?;
    match &profile.binding {
        AgentBinding::Native(native) => {
            let route = native.route.as_ref().ok_or_else(|| {
                PureError::ConfigError("child Native Profile has no model route".into())
            })?;
            AccountId::new(route.account_id.clone())?;
            if route.model_id.trim().is_empty()
                || native
                    .system_instructions
                    .as_deref()
                    .is_none_or(|value| value.trim().is_empty())
            {
                return Err(PureError::ConfigError(format!(
                    "Agent Profile `{profile_id}` requires Native model and instructions"
                )));
            }
        }
        AgentBinding::Acp(acp) => validate_acp_account_id(&acp.account_id)?,
    }
    Ok(())
}

fn validate_user_profile_metadata(
    profile_id: &str,
    profile: &UserAgentProfile,
) -> pl_protocol::Result<()> {
    for (field, value) in [
        ("display_name", profile.display_name.as_str()),
        ("description", profile.description.as_str()),
        ("when_to_use", profile.when_to_use.as_str()),
    ] {
        if value.trim().is_empty() {
            return Err(PureError::ConfigError(format!(
                "Agent Profile `{profile_id}` has empty {field}"
            )));
        }
    }
    Ok(())
}

pub fn profile_schema_version() -> Result<u32> {
    toml_schema::integer_version(ProfileDocument::VERSION)
        .map_err(|error| toml_schema::chain_error(ENTITY, error))
}

pub fn decode_profile(path: &Path, content: &str) -> Result<ProfileDocument> {
    let target = profile_schema_version()?;
    let table = toml_schema::parse(path, content, ENTITY, target)?;
    let source = toml_schema::integer_header(&table, VERSION_KEY);
    // Missing headers alone do not identify a legacy Profile. The unversioned
    // import had root instructions; the current format places them in the binding.
    let unversioned = !table.contains_key(VERSION_KEY) && table.contains_key("system_instructions");
    if unversioned
        || source.is_some_and(|version| (FIRST_MAINTAINED_SCHEMA..target).contains(&version))
    {
        return Err(super::LegacyDocument {
            path: path.to_owned(),
            entity: ENTITY,
            source_version: source,
            target_version: target,
        }
        .into());
    }
    toml_schema::decode_current_table(path, table, ENTITY, VERSION_KEY)
}

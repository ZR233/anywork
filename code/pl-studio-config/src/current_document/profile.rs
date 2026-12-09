use super::VERSION_KEY;
use crate::document_wire::{
    AgentWorkspaceMode, ProfileNativeWire, ProfileRouteWire, default_true as enabled,
};
use crate::toml_schema;
use anyhow::Result;
use pl_studio_protocol::{AcpAgentConfig, AgentBinding, NativeAgentConfig, NewThreadModelRoute};
use serde::{Deserialize, Serialize};
use std::path::Path;
use version_migrate::{IntoDomain, Versioned};

const ENTITY: &str = "agent-profile";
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

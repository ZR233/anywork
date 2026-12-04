use super::{VERSION_KEY, into_current};
use crate::config::document_wire::{
    AgentWorkspaceMode, ProfileNativeWire, ProfileRouteWire, default_true as enabled,
};
use crate::toml_schema;
use crate::{AcpAgentConfig, AgentBinding, NativeAgentConfig, NewThreadModelRoute};
use anyhow::Result;
use serde::{Deserialize, Serialize};
use std::path::Path;
use version_migrate::{IntoDomain, Versioned};

const ENTITY: &str = "agent-profile";

/// Current Profile wire; ACP references only the stable user definition id.
#[derive(Debug, Clone, Serialize, Deserialize, Versioned)]
#[versioned(version = "3.0.0")]
#[serde(deny_unknown_fields)]
pub(in crate::config) struct ProfileDocument {
    #[serde(default = "enabled")]
    pub(in crate::config) enabled: bool,
    pub(in crate::config) display_name: String,
    pub(in crate::config) description: String,
    pub(in crate::config) when_to_use: String,
    #[serde(default)]
    pub(in crate::config) workspace_mode: AgentWorkspaceMode,
    pub(in crate::config) binding: ProfileBinding,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "camelCase")]
pub(in crate::config) enum ProfileBinding {
    Native(ProfileNativeWire),
    Acp(ProfileAcp),
}
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(in crate::config) struct ProfileAcp {
    pub(in crate::config) account_id: String,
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
    pub(in crate::config) fn from_current(
        profile: &crate::config::UserAgentProfile,
    ) -> Result<Self> {
        Ok(Self {
            enabled: profile.enabled,
            display_name: profile.display_name.clone(),
            description: profile.description.clone(),
            when_to_use: profile.when_to_use.clone(),
            workspace_mode: into_current(&profile.workspace_mode)?,
            binding: (&profile.binding).into(),
        })
    }

    pub(in crate::config) fn into_profile(self) -> Result<crate::config::UserAgentProfile> {
        Ok(crate::config::UserAgentProfile {
            enabled: self.enabled,
            display_name: self.display_name,
            description: self.description,
            when_to_use: self.when_to_use,
            workspace_mode: into_current(&self.workspace_mode)?,
            binding: self.binding.into(),
        })
    }

    pub(in crate::config) fn encode(&self) -> Result<String> {
        toml_schema::encode(self, VERSION_KEY)
    }
}

pub(in crate::config) fn profile_schema_version() -> Result<u32> {
    toml_schema::integer_version(ProfileDocument::VERSION)
        .map_err(|error| toml_schema::chain_error(ENTITY, error))
}

pub(in crate::config) fn decode_profile(path: &Path, content: &str) -> Result<ProfileDocument> {
    profile_schema_version()?;
    toml_schema::decode_current(path, content, ENTITY, VERSION_KEY)
}

#[cfg(test)]
mod tests {
    use super::*;

    const CURRENT: &str = r#"schema_version=3
enabled=false
display_name="Saved"
description="d"
when_to_use="w"
workspace_mode="worktree"
[binding]
kind="native"
system_instructions="keep me"
[binding.route]
account_id="a"
model_id="m"
effort="high"
"#;

    #[test]
    fn current_profile_preserves_wire_and_rejects_old_or_unknown_shapes() -> Result<()> {
        let path = Path::new("profile.toml");
        let profile = decode_profile(path, CURRENT)?.into_profile()?;
        assert!(!profile.enabled);
        assert_eq!(profile.workspace_mode, crate::AgentWorkspaceMode::Worktree);
        let AgentBinding::Native(native) = &profile.binding else {
            panic!("current native binding");
        };
        assert_eq!(native.system_instructions.as_deref(), Some("keep me"));
        let route = native.route.as_ref().unwrap();
        assert_eq!(
            (
                route.account_id.as_str(),
                route.model_id.as_str(),
                route.effort.as_deref()
            ),
            ("a", "m", Some("high"))
        );
        let encoded = ProfileDocument::from_current(&profile)?.encode()?;
        assert_eq!(
            toml::from_str::<toml::Table>(&encoded)?,
            toml::from_str::<toml::Table>(CURRENT)?
        );

        for version in ["1", "2", "4", "0", "-1", "'3.0.0'"] {
            let source =
                CURRENT.replacen("schema_version=3", &format!("schema_version={version}"), 1);
            assert!(decode_profile(path, &source).is_err(), "{version}");
        }
        for source in [
            CURRENT.replacen("schema_version=3\n", "", 1),
            CURRENT.replacen("enabled=false", "unknown=true\nenabled=false", 1),
        ] {
            assert!(decode_profile(path, &source).is_err(), "{source}");
        }
        let acp = r#"schema_version=3
display_name="ACP"
description="d"
when_to_use="w"
[binding]
kind="acp"
account_id="saved"
"#;
        let profile = decode_profile(path, acp)?.into_profile()?;
        assert!(
            matches!(profile.binding, AgentBinding::Acp(AcpAgentConfig { account_id }) if account_id == "saved")
        );
        assert!(
            decode_profile(
                path,
                &acp.replace(
                    "account_id=\"saved\"",
                    "account_id=\"saved\"\nconnection_revision=1",
                )
            )
            .is_err(),
            "retired ACP revision is not current wire"
        );
        Ok(())
    }
}

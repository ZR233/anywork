//! Current-only persisted codecs. Startup/import migrations converge here, never the reverse.

use anyhow::{Result, ensure};
pub(super) use pl_studio_config::current_document::{
    MainDocument, ProfileDocument, VERSION_KEY, decode_main, decode_profile, into_current,
};

pub(super) fn read_error(error: anyhow::Error) -> super::ConfigRuntimeError {
    if error.is::<pl_studio_config::current_document::LegacyDocument>() {
        super::ConfigRuntimeError::MaintenanceRequired(error)
    } else {
        super::ConfigRuntimeError::Migration(error)
    }
}

pub(in crate::config) trait MainDocumentExt {
    fn into_config(self) -> Result<crate::config::StudioConfig>;
}

impl MainDocumentExt for MainDocument {
    fn into_config(self) -> Result<crate::config::StudioConfig> {
        let mut value = toml::Value::try_from(self)?;
        value
            .as_table_mut()
            .ok_or_else(|| anyhow::anyhow!("config DTO is not a table"))?
            .insert(
                VERSION_KEY.into(),
                i64::from(crate::config::STUDIO_CONFIG_SCHEMA_VERSION).into(),
            );
        let config: crate::config::StudioConfig = value.try_into()?;
        ensure!(
            config
                .models
                .accounts
                .values()
                .all(|account| account.bearer_token.is_none()),
            "current config forbids inline credentials"
        );
        config.validate_declarations()?;
        Ok(config)
    }
}

pub(in crate::config) fn main_from_config(
    config: &crate::config::StudioConfig,
) -> Result<MainDocument> {
    let mut value = toml::Value::try_from(config)?;
    value
        .as_table_mut()
        .ok_or_else(|| anyhow::anyhow!("config is not a table"))?
        .remove(VERSION_KEY);
    value.try_into().map_err(Into::into)
}

pub(in crate::config) trait ProfileDocumentExt {
    fn into_profile(self) -> Result<crate::config::UserAgentProfile>;
}

impl ProfileDocumentExt for ProfileDocument {
    fn into_profile(self) -> Result<crate::config::UserAgentProfile> {
        Ok(crate::config::UserAgentProfile {
            enabled: self.enabled,
            display_name: self.display_name,
            description: self.description,
            when_to_use: self.when_to_use,
            workspace_mode: into_current(&self.workspace_mode)?,
            binding: self.binding.into(),
        })
    }
}

pub(in crate::config) fn profile_from_current(
    profile: &crate::config::UserAgentProfile,
) -> Result<ProfileDocument> {
    Ok(ProfileDocument {
        enabled: profile.enabled,
        display_name: profile.display_name.clone(),
        description: profile.description.clone(),
        when_to_use: profile.when_to_use.clone(),
        workspace_mode: into_current(&profile.workspace_mode)?,
        binding: (&profile.binding).into(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{AcpAgentConfig, AgentBinding};
    use std::path::Path;

    #[test]
    fn current_main_codec_never_admits_historical_or_unknown_headers() -> anyhow::Result<()> {
        let config = crate::config::StudioConfig::default_config()?;
        let encoded = main_from_config(&config)?.encode()?;
        let original: toml::Table = toml::from_str(&encoded)?;
        assert_eq!(original[VERSION_KEY].as_integer(), Some(36));
        assert_eq!(
            decode_main(Path::new("current.toml"), &encoded)?.into_config()?,
            config
        );
        for version in [0, 17, 18, 33, 34, 35, -1, 37] {
            let mut table = original.clone();
            table.insert(VERSION_KEY.into(), version.into());
            assert!(
                decode_main(Path::new("not-current.toml"), &toml::to_string(&table)?).is_err(),
                "version {version} must not reach a historical chain"
            );
        }
        let mut table = original.clone();
        table.remove(VERSION_KEY);
        assert!(decode_main(Path::new("missing.toml"), &toml::to_string(&table)?).is_err());
        table.insert(VERSION_KEY.into(), "36.0.0".into());
        assert!(decode_main(Path::new("semver.toml"), &toml::to_string(&table)?).is_err());
        let mut table = original;
        table.insert("unknown_current_field".into(), true.into());
        assert!(decode_main(Path::new("unknown.toml"), &toml::to_string(&table)?).is_err());
        Ok(())
    }

    const CURRENT_PROFILE: &str = r#"schema_version=3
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
    fn current_profile_preserves_wire_and_rejects_old_or_unknown_shapes() -> anyhow::Result<()> {
        let path = Path::new("profile.toml");
        let profile = decode_profile(path, CURRENT_PROFILE)?.into_profile()?;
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
        let encoded = profile_from_current(&profile)?.encode()?;
        assert_eq!(
            toml::from_str::<toml::Table>(&encoded)?,
            toml::from_str::<toml::Table>(CURRENT_PROFILE)?
        );

        for version in ["1", "2", "4", "0", "-1", "'3.0.0'"] {
            let source = CURRENT_PROFILE.replacen(
                "schema_version=3",
                &format!("schema_version={version}"),
                1,
            );
            assert!(decode_profile(path, &source).is_err(), "{version}");
        }
        for source in [
            CURRENT_PROFILE.replacen("schema_version=3\n", "", 1),
            CURRENT_PROFILE.replacen("enabled=false", "unknown=true\nenabled=false", 1),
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

use anyhow::Result;

use super::super::StudioRuntime;

impl StudioRuntime {
    pub(crate) fn read_agent_profiles_state(
        &self,
    ) -> Result<crate::StudioAgentProfilesStateSnapshot> {
        Ok(self.config_runtime.agent_profiles_snapshot()?.into())
    }

    /// 原子创建或保存一个用户 Agent Profile TOML。
    pub fn save_user_agent_profile(
        &self,
        operation_id: String,
        expected_revision: Option<&str>,
        profile_id: &str,
        profile: &crate::config::UserAgentProfile,
    ) -> Result<crate::SettingsCommandReply> {
        Self::validate_operation_id(&operation_id)?;
        let (state, changed) =
            self.config_runtime
                .save_user_agent_profile(expected_revision, profile_id, profile)?;
        self.settings_command_reply(
            operation_id,
            &state,
            changed,
            crate::CommandEffectPoint::FutureSession,
        )
    }

    /// 启用或禁用不可编辑、不可删除的系统 Agent Profile。
    pub fn set_system_agent_enabled(
        &self,
        operation_id: String,
        profile_id: &str,
        enabled: bool,
    ) -> Result<crate::SettingsCommandReply> {
        Self::validate_operation_id(&operation_id)?;
        if !crate::config::is_system_profile_id(profile_id)? {
            anyhow::bail!("`{profile_id}` is not a system Agent Profile");
        }
        let profile_id = profile_id.to_string();
        let mut changed = false;
        let state = self
            .config_runtime
            .update_with_effective(None, |config, _| {
                let mut config = config.clone();
                if enabled {
                    changed = config.disabled_system_agents.remove(&profile_id);
                } else {
                    changed = config.disabled_system_agents.insert(profile_id.clone());
                }
                Ok(config)
            })?;
        self.settings_command_reply(
            operation_id,
            &state,
            changed,
            crate::CommandEffectPoint::FutureSession,
        )
    }
}

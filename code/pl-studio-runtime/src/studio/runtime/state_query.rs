use anyhow::Result;

use crate::{StudioBootstrapSnapshot, StudioSkillsStateSnapshot};

use super::StudioRuntime;

const STATE_THREAD_PAGE_LIMIT: usize = 50;

impl StudioRuntime {
    /// Start with navigation, configuration and recovery facts required by the shell.
    pub async fn read_bootstrap_state(&self) -> Result<StudioBootstrapSnapshot> {
        let events = &self.workspaces.directory_state;
        let settings_config = self
            .config_runtime
            .with_consistent_snapshot(|settings, _| {
                super::settings_api::read_settings_config_state(
                    &self.accounts.acp_accounts,
                    settings,
                    &**self.builtin_agents(),
                )
            })??;
        Ok(StudioBootstrapSnapshot {
            owner_epoch: self.session_commands.owner_epoch.clone(),
            runtime: self.runtime_snapshot().await?,
            project_directory: events.read_project_directory().await?,
            thread_directory: events
                .read_thread_directory_page(None, STATE_THREAD_PAGE_LIMIT)
                .await?,
            settings_config,
            recovery: crate::StudioRecoveryStateSnapshot {
                state: self.lifecycle.recovery.state(),
            },
            persistence: self.read_persistence_state(),
        })
    }

    /// Reads a Project Skills owner snapshot without scanning the filesystem.
    pub async fn read_skills_state(&self, workspace_id: &str) -> StudioSkillsStateSnapshot {
        self.catalog.skills.read(workspace_id).await.into()
    }
}

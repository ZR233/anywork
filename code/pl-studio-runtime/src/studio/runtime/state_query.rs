use anyhow::Result;

use crate::{StudioBootstrapSnapshot, StudioSkillsStateSnapshot, StudioThreadDirectoryPage};

use super::StudioRuntime;

const STATE_THREAD_PAGE_LIMIT: usize = 50;

impl StudioRuntime {
    /// Start with navigation, configuration and recovery facts required by the shell.
    pub async fn read_bootstrap_state(&self) -> Result<StudioBootstrapSnapshot> {
        let events = &self.agent_facility.directory_state;
        let settings_config = self
            .config_runtime
            .with_consistent_snapshot(|settings, _| {
                super::settings_api::read_settings_config_state(
                    &self.acp_accounts,
                    settings,
                    &**self.builtin_agents(),
                )
            })??;
        Ok(StudioBootstrapSnapshot {
            owner_epoch: self.owner_epoch.clone(),
            runtime: self.runtime_snapshot().await?,
            project_directory: events.read_project_directory().await?,
            thread_directory: events
                .read_thread_directory_page(None, STATE_THREAD_PAGE_LIMIT)
                .await?,
            settings_config,
            recovery: crate::StudioRecoveryStateSnapshot {
                state: self.recovery.state(),
            },
            persistence: self.read_persistence_state(),
        })
    }

    /// Reads a keyset-paginated Thread directory page from the canonical in-memory index.
    pub async fn list_threads_page(
        &self,
        cursor: Option<&str>,
        limit: usize,
    ) -> Result<StudioThreadDirectoryPage> {
        self.agent_facility
            .directory_state
            .read_thread_directory_page(cursor, limit)
            .await
    }

    pub async fn query_threads(
        &self,
        query: &crate::ThreadDirectoryQuery,
        cursor: Option<&str>,
        limit: usize,
    ) -> Result<StudioThreadDirectoryPage> {
        self.agent_facility
            .directory_state
            .query_threads(query, cursor, limit)
            .await
    }

    /// Reads one canonical Thread without activating its actor.
    pub async fn read_thread(&self, thread_id: &str) -> Result<crate::Thread> {
        self.read_protocol_thread(thread_id).await
    }

    /// Reads a Project Skills owner snapshot without scanning the filesystem.
    pub async fn read_skills_state(&self, workspace_id: &str) -> StudioSkillsStateSnapshot {
        self.skills.read(workspace_id).await.into()
    }
}

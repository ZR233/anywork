use anyhow::Result;

use crate::{
    StudioBootstrapSnapshot, StudioSkillsStateSnapshot, StudioStateSnapshot,
    StudioThreadDirectoryPage,
};

use super::StudioRuntime;

const STATE_THREAD_PAGE_LIMIT: usize = 50;

impl StudioRuntime {
    /// Explicit full-state request used by the public HTTP compatibility endpoint.
    pub async fn read_state(&self) -> Result<StudioStateSnapshot> {
        let mut snapshot = self.read_state_snapshot().await?;
        let directory = self
            .agent_facility
            .directory_state
            .read_thread_directory()
            .await?;
        if let Some(directory) = directory.state.value() {
            let ids = directory
                .rows
                .iter()
                .map(|row| pl_protocol::SessionId::new(row.session_id.as_str()))
                .collect::<Result<Vec<_>, _>>()?;
            (snapshot.session_costs, snapshot.session_cost_errors) =
                self.read_full_state_costs(ids).await;
        }
        Ok(snapshot)
    }

    /// Start with navigation, configuration and recovery facts required by the shell.
    pub async fn read_bootstrap_state(&self) -> Result<StudioBootstrapSnapshot> {
        let events = &self.agent_facility.directory_state;
        let settings_config = self
            .config_runtime
            .with_consistent_snapshot(|settings, _| {
                super::settings_api::read_settings_config_state(&self.acp_accounts, settings)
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

    async fn read_state_snapshot(&self) -> Result<StudioStateSnapshot> {
        let runtime = self.runtime_snapshot().await?;
        let project_directory = self
            .agent_facility
            .directory_state
            .read_project_directory()
            .await?;
        let thread_directory = self
            .agent_facility
            .directory_state
            .read_thread_directory_page(None, STATE_THREAD_PAGE_LIMIT)
            .await?;
        let agent_directory = self
            .agent_facility
            .directory_state
            .read_agent_directory()
            .await;
        let settings = self.read_settings()?;
        let recovery = crate::StudioRecoveryStateSnapshot {
            state: self.recovery.state(),
        };
        let host_mcp_catalog = self.read_mcp_catalog(&crate::McpScope::Host)?;
        let lsp = self.read_lsp_state().await;
        let mut skills_by_project = Vec::new();
        if let Some(directory) = project_directory.state.value() {
            skills_by_project.reserve(directory.projects.len());
            for project in &directory.projects {
                skills_by_project.push(StudioSkillsStateSnapshot::from(
                    self.skills.read(&project.id).await,
                ));
            }
        }
        let (persistence, persistence_queue) = self
            .agent_facility
            .directory_state
            .persistence_writer()
            .with_state_snapshot(|directory| {
                let (thread, queue) = self
                    .store
                    .thread_persistence()
                    .diagnostic_cut(self.store.calls());
                (
                    crate::studio::storage::coordinator::projection::persistence_health(
                        directory.clone(),
                        thread,
                    ),
                    Some(queue),
                )
            });
        Ok(StudioStateSnapshot {
            owner_epoch: self.owner_epoch.clone(),
            runtime,
            project_directory,
            thread_directory,
            agent_directory,
            settings_config: crate::StudioSettingsConfigStateSnapshot {
                state: crate::ObservedResource::ready(
                    settings.config.revision,
                    settings.config.updated_at,
                    settings.config,
                ),
            },
            model_catalog: super::settings_api::model_catalog_state(settings.catalog),
            recovery,
            host_mcp_catalog,
            lsp,
            skills_by_project,
            thread_mode_catalog: self.read_thread_mode_catalog(),
            session_costs: Vec::new(),
            session_cost_errors: Vec::new(),
            updater: self.read_update_state().await,
            persistence,
            persistence_queue,
            agent_profiles: self.read_agent_profiles_state()?,
            bots: self.bots.snapshot().await,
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

    /// Reads the current process-wide Thread Mode catalog.
    pub(crate) fn read_thread_mode_catalog(&self) -> crate::mode::ThreadModeCatalogSnapshot {
        self.config_runtime.read_thread_mode_catalog()
    }
}

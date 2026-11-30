use super::owner::{ConnectorManager, ManagedBot};
use crate::studio::bot_archive_test_host::BotArchiveTestHost;
use crate::{BotSecretUpdate, SaveBotRequest};
use anyhow::Result;
use std::sync::Arc;

pub(in crate::connectors::manager) struct Fixture {
    pub(in crate::connectors::manager) host: BotArchiveTestHost,
    pub(in crate::connectors::manager) bots: ConnectorManager,
    pub(super) managed: Arc<ManagedBot>,
    pub(super) workspace_id: String,
    _temp: tempfile::TempDir,
}

impl Fixture {
    pub(in crate::connectors::manager) async fn new() -> Result<Self> {
        let temp = tempfile::tempdir()?;
        let home = temp.path().join("home");
        let host = BotArchiveTestHost::new(&home).await?;
        let workspace = temp.path().join("workspace");
        tokio::fs::create_dir_all(&workspace).await?;
        let project = host.runtime.open_project(&workspace).await?;
        let bots = host.bots();
        host.runtime
            .save_bot(SaveBotRequest {
                operation_id: "archive-fixture-save".into(),
                bot_id: Some("archive-fixture".into()),
                expected_config_revision: 0,
                name: "Archive fixture".into(),
                workspace_id: project.id.clone(),
                app_id: "cli_archive_fixture".into(),
                secret: BotSecretUpdate::Clear,
                enabled: false,
                tools_enabled: false,
                model_route: None,
            })
            .await?;
        let managed = bots.managed("archive-fixture").await?;
        Ok(Self {
            host,
            managed,
            workspace_id: project.id,
            bots,
            _temp: temp,
        })
    }

    pub(in crate::connectors::manager) async fn shutdown(&self) -> Result<()> {
        if !Arc::ptr_eq(&self.bots.inner, &self.host.bots().inner) {
            self.bots.shutdown().await?;
        }
        self.host.runtime.shutdown_runtime().await?;
        Ok(())
    }
}

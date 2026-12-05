//! Model catalog changes feed the product resource stream through one managed observer.

use std::sync::Arc;

use anyhow::Result;
use tokio::sync::broadcast::error::RecvError;

use super::StudioRuntime;
use super::observation_lifecycle::{
    ObservationCleanupError, ObservationCloseError, ObservationStartError, ObserverTask,
    RuntimeObserver,
};
use super::settings_api::{model_catalog_snapshot, model_catalog_state};
impl StudioRuntime {
    pub(super) async fn start_model_refresh(&self) -> Result<()> {
        let config = self.config_runtime.clone();
        let events = self.agent_facility.product_events.clone();
        self.observations
            .start(
                RuntimeObserver::ModelRefresh,
                move |cancellation| async move {
                    let mut catalogs = config.subscribe_model_catalogs();
                    // Register before capturing the baseline. Changes during the first build stay queued.
                    let mut revision = None;
                    let mut publish = move || -> Result<()> {
                        let (settings, catalog) = config.read_with_catalog()?;
                        if revision.is_none_or(|previous| catalog.revision > previous) {
                            let snapshot = model_catalog_snapshot(&settings, &catalog)?;
                            events.emit_model_catalog_state(model_catalog_state(snapshot));
                            revision = Some(catalog.revision);
                        }
                        Ok(())
                    };
                    publish().map_err(|error| {
                        ObservationCleanupError::InitialSnapshot(Arc::new(error))
                    })?;
                    let task_cancel = cancellation.clone();
                    let task = tokio::spawn(async move {
                        loop {
                            tokio::select! {
                                biased;
                                () = task_cancel.cancelled() => break,
                                received = catalogs.recv() => match received {
                                    Ok(()) | Err(RecvError::Lagged(_)) => {},
                                    Err(RecvError::Closed) => break,
                                },
                            }
                            if let Err(error) = publish() {
                                tracing::error!(%error, "could not publish model catalog snapshot");
                            }
                        }
                    });
                    Ok(ObserverTask::new(cancellation, task))
                },
            )
            .await
            .map(|_| ())
            .map_err(|error| ObservationStartError(error).into())
    }

    pub(super) async fn stop_model_refresh(&self) -> Result<()> {
        let report = self
            .observations
            .close(RuntimeObserver::ModelRefresh, None)
            .await;
        if report.is_clean() {
            return Ok(());
        }
        Err(ObservationCloseError(report).into())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::studio::runtime::bot_archive_test_host::BotArchiveTestHost;
    use crate::{StudioProductEventKind, StudioProductTopic};
    use pl_model::config::{AccountConfig, AccountId, ModelCatalogId};
    use std::time::Duration;

    #[tokio::test]
    async fn catalog_observer_adopts_settings_and_probe_commits() -> Result<()> {
        let temp = tempfile::tempdir()?;
        let host = BotArchiveTestHost::new(temp.path()).await?;
        let runtime = &host.runtime;
        let config = &runtime.config_runtime;
        let bus = &runtime.agent_facility.product_events;
        let mut catalog_events = bus.subscribe_topic(&StudioProductTopic::ModelCatalog);
        let mut settings_events = bus.subscribe_topic(&StudioProductTopic::SettingsConfig);
        let mut catalog_notifications = config.subscribe_model_catalogs();
        let wait = Duration::from_secs(5);

        let (initial, initial_catalog) = config.read_with_catalog()?;
        let setting = config.update(initial.revision, |current| {
            let mut next = current.clone();
            next.instructions.user = "Settings-only revision".into();
            Ok(next)
        })?;
        runtime.publish_settings_state()?;
        runtime.publish_settings_state()?;
        assert_eq!(config.read_catalog()?.revision, initial_catalog.revision);
        assert_eq!(
            catalog_notifications.try_recv(),
            Err(tokio::sync::broadcast::error::TryRecvError::Empty)
        );
        assert!(matches!(
            settings_events.try_recv()?.kind,
            StudioProductEventKind::SettingsConfigStateChanged(state)
                if state.state.revision() == setting.revision
        ));
        assert!(settings_events.try_recv().is_err());

        let id = AccountId::new("catalog-observer")?;
        config.update(setting.revision, |current| {
            let mut next = current.clone();
            let mut account = AccountConfig::from_bundled_catalog(
                pl_model::protocol::providers::openai::endpoint(None),
                ModelCatalogId::new("openai")?,
                vec![],
            );
            account.bearer_token = Some("test-only".into());
            next.models.accounts.insert(id.clone(), account);
            Ok(next)
        })?;
        let changed = config.read_catalog()?.revision;
        assert!(changed > initial_catalog.revision);
        assert!(matches!(
            tokio::time::timeout(wait, catalog_events.recv()).await??.kind,
            StudioProductEventKind::ModelCatalogStateChanged(state)
                if state.state.revision() == changed
        ));
        // Opening the managed observer again is idempotent.
        runtime.start_model_refresh().await?;
        runtime.publish_settings_state()?;

        let probe = config
            .begin_model_catalog_probe(
                id.clone(),
                config.model_catalog_generation(&id)?,
                "catalog-observer-probe".into(),
            )?
            .expect("discovery fixture must admit a probe");
        let probing = config.read_catalog()?.revision;
        assert!(probing > changed);
        assert!(matches!(
            tokio::time::timeout(wait, catalog_events.recv()).await??.kind,
            StudioProductEventKind::ModelCatalogStateChanged(state)
                if state.state.revision() == probing
        ));
        config.finish_model_catalog_probe(
            probe,
            Err(pl_model::protocol::discovery::ModelCatalogQueryError::Timeout),
        )?;
        let settled = config.read_catalog()?.revision;
        assert!(settled > probing);
        assert!(matches!(
            tokio::time::timeout(wait, catalog_events.recv()).await??.kind,
            StudioProductEventKind::ModelCatalogStateChanged(state)
                if state.state.revision() == settled
        ));

        tokio::time::timeout(wait, runtime.stop_model_refresh()).await??;
        config.reload_from_disk(config.read()?.revision)?;
        assert!(config.read_catalog()?.revision > settled);
        assert!(catalog_events.try_recv().is_err());
        runtime.shutdown_runtime().await?;
        Ok(())
    }
}

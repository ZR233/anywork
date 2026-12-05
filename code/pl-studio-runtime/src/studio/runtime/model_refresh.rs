//! Model catalog changes feed the product resource stream through one managed observer.

use std::sync::{Arc, Mutex, PoisonError};

use anyhow::Result;
use tokio::sync::broadcast::error::RecvError;

use super::StudioRuntime;
use super::observation_lifecycle::{
    ObservationCloseError, ObservationStartError, ObserverTask, RuntimeObserver,
};
use super::settings_api::{model_catalog_snapshot, model_catalog_state};
use crate::{ModelCatalogSnapshot, ProductEventBus};

/// Serialize revision admission and event emission across Settings and catalog observations.
#[derive(Clone, Default)]
pub(super) struct ModelCatalogPublication(Arc<Mutex<Option<u64>>>);

impl ModelCatalogPublication {
    pub(super) fn publish(
        &self,
        events: &ProductEventBus,
        revision: u64,
        build: impl FnOnce() -> Result<ModelCatalogSnapshot>,
    ) -> Result<()> {
        let mut published = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        if published.is_some_and(|previous| revision <= previous) {
            return Ok(());
        }
        let catalog = build()?;
        events.emit_model_catalog_state(model_catalog_state(catalog));
        *published = Some(revision);
        Ok(())
    }
}

impl StudioRuntime {
    pub(super) async fn start_model_refresh(&self) -> Result<()> {
        let config = self.config_runtime.clone();
        let events = self.agent_facility.product_events.clone();
        let publication = self.observations.model_catalog_publication.clone();
        self.observations
            .start(
                RuntimeObserver::ModelRefresh,
                move |cancellation| async move {
                    let mut catalogs = config.subscribe_model_catalogs();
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
                            let published = config
                                .read_with_catalog()
                                .map_err(anyhow::Error::from)
                                .and_then(|(settings, catalog)| {
                                    publication.publish(&events, catalog.revision, || {
                                        model_catalog_snapshot(&settings, &catalog)
                                    })
                                });
                            if let Err(error) = published {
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
    use crate::StudioProductEventKind;
    use crate::studio::runtime::bot_archive_test_host::BotArchiveTestHost;

    #[tokio::test]
    async fn settings_reload_publishes_each_settings_and_catalog_revision_once() -> Result<()> {
        let temp = tempfile::tempdir()?;
        let host = BotArchiveTestHost::new(temp.path()).await?;
        let runtime = &host.runtime;
        let (settings, initial) = runtime.config_runtime.read_with_catalog()?;
        let mut events = runtime.agent_facility.product_events.subscribe_internal();

        let reloaded = runtime.reload_settings(settings.revision).await?;
        assert!(reloaded.catalog.revision > initial.revision);
        runtime.publish_settings_state()?;
        runtime.publish_settings_state()?;

        let updated = runtime
            .config_runtime
            .update(reloaded.config.revision, |current| {
                let mut next = current.clone();
                next.instructions.user = "Settings-only revision".into();
                Ok(next)
            })?;
        assert_eq!(
            runtime.config_runtime.read_catalog()?.revision,
            reloaded.catalog.revision
        );
        runtime.publish_settings_state()?;

        let mut revisions = Vec::new();
        let mut settings_revisions = Vec::new();
        loop {
            match events.try_recv() {
                Ok(event) => match event.kind {
                    StudioProductEventKind::ModelCatalogStateChanged(snapshot) => {
                        revisions.push(snapshot.state.revision())
                    }
                    StudioProductEventKind::SettingsConfigStateChanged(snapshot) => {
                        settings_revisions.push(snapshot.state.revision())
                    }
                    _ => {}
                },
                Err(tokio::sync::broadcast::error::TryRecvError::Empty) => break,
                Err(error) => return Err(error.into()),
            }
        }
        assert_eq!(revisions, [reloaded.catalog.revision]);
        assert_eq!(
            settings_revisions,
            [reloaded.config.revision, updated.revision]
        );
        runtime.shutdown_runtime().await?;
        Ok(())
    }

    #[tokio::test]
    async fn catalog_build_runs_once_per_successful_revision() -> Result<()> {
        use std::sync::{
            Barrier,
            atomic::{AtomicUsize, Ordering},
        };

        let temp = tempfile::tempdir()?;
        let host = BotArchiveTestHost::new(temp.path()).await?;
        let events = &host.runtime.agent_facility.product_events;
        let mut updates = events.subscribe_topic(&crate::StudioProductTopic::ModelCatalog);
        let (settings, catalog) = host.runtime.config_runtime.read_with_catalog()?;
        let template = model_catalog_snapshot(&settings, &catalog)?;
        let publication = ModelCatalogPublication::default();
        let attempts = AtomicUsize::new(0);
        assert!(
            publication
                .publish(events, 1, || {
                    attempts.fetch_add(1, Ordering::Relaxed);
                    anyhow::bail!("failed projection");
                })
                .is_err()
        );

        let build = |revision| {
            attempts.fetch_add(1, Ordering::Relaxed);
            Ok(ModelCatalogSnapshot {
                revision,
                ..template.clone()
            })
        };
        publication.publish(events, 1, || build(1))?;
        publication.publish(events, 1, || build(1))?;
        let entered = Barrier::new(2);
        let release = Barrier::new(2);
        std::thread::scope(|scope| -> Result<()> {
            let newer = scope.spawn(|| {
                publication.publish(events, 3, || {
                    entered.wait();
                    release.wait();
                    build(3)
                })
            });
            entered.wait();
            let older = scope.spawn(|| publication.publish(events, 2, || build(2)));
            release.wait();
            newer.join().expect("newer publisher panicked")?;
            older.join().expect("older publisher panicked")?;
            Ok(())
        })?;
        assert_eq!(attempts.load(Ordering::Relaxed), 3);
        for revision in [1, 3] {
            assert!(matches!(
                updates.try_recv()?.kind,
                StudioProductEventKind::ModelCatalogStateChanged(state)
                    if state.state.revision() == revision
            ));
        }
        assert_eq!(
            updates.try_recv(),
            Err(tokio::sync::broadcast::error::TryRecvError::Empty)
        );
        host.runtime.shutdown_runtime().await?;
        Ok(())
    }
}

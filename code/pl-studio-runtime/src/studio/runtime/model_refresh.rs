//! Model catalog changes feed the product resource stream through one managed observer.

use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use anyhow::Result;
use tokio::sync::{Notify, broadcast::error::RecvError, watch};
use tokio::time::Instant;

use super::observation_lifecycle::{
    ObservationCloseError, ObservationStartError, ObserverTask, RuntimeObserver,
};
use super::settings_api::{model_catalog_snapshot, model_catalog_state, settings_config_snapshot};
use super::{StudioRuntime, acp_accounts::AcpAccountRuntime};
use crate::config::{ConfigRuntime, ConfigRuntimeSnapshot};
use crate::{ModelCatalogSnapshot, ProductEventBus};

/// Serialize revision admission and event emission across Settings and catalog observations.
#[derive(Clone, Default)]
pub(super) struct ModelCatalogPublication {
    published: Arc<Mutex<Option<u64>>>,
    pub(super) retry: Arc<Notify>,
    #[cfg(test)]
    faults: Arc<std::sync::atomic::AtomicU8>,
}

pub(super) struct ConfigPublications {
    settings: Result<()>,
    catalog: Result<()>,
}

impl ConfigPublications {
    pub(super) fn needs_retry(&self) -> bool {
        [self.settings.as_ref().err(), self.catalog.as_ref().err()]
            .into_iter()
            .flatten()
            .any(|error| {
                error
                    .downcast_ref::<crate::StudioError>()
                    .is_some_and(|error| error.retryable)
                    || error.downcast_ref::<std::io::Error>().is_some_and(|error| {
                        matches!(
                            error.kind(),
                            std::io::ErrorKind::WouldBlock
                                | std::io::ErrorKind::Interrupted
                                | std::io::ErrorKind::TimedOut
                        )
                    })
            })
    }

    pub(super) fn result(self) -> Result<()> {
        if let (Err(settings), Err(catalog)) = (&self.settings, &self.catalog) {
            tracing::error!(%settings, %catalog, "both configuration publications failed");
        }
        self.catalog.and(self.settings)
    }
}

impl ModelCatalogPublication {
    pub(super) fn publish(
        &self,
        events: &ProductEventBus,
        revision: u64,
        build: impl FnOnce() -> Result<ModelCatalogSnapshot>,
    ) -> Result<()> {
        let mut published = self
            .published
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        if published.is_some_and(|previous| revision <= previous) {
            return Ok(());
        }
        let catalog = build()?;
        events.emit_model_catalog_state(model_catalog_state(catalog));
        *published = Some(revision);
        Ok(())
    }

    pub(super) fn publish_committed(
        &self,
        config: &ConfigRuntime,
        events: &ProductEventBus,
        acp: &AcpAccountRuntime,
        updates: &watch::Sender<ConfigRuntimeSnapshot>,
    ) -> Result<ConfigPublications> {
        Ok(config.with_consistent_snapshot(|settings, catalog| {
            let settings_result = (|| {
                if settings.revision <= updates.borrow().revision {
                    return Ok(());
                }
                #[cfg(test)]
                self.fail_projection(1)?;
                let accounts = acp.settings_view(settings.revision, &settings.acp)?;
                let snapshot = settings_config_snapshot(settings, accounts)?;
                updates.send_replace(settings.clone());
                events.emit_settings_config_state(crate::StudioSettingsConfigStateSnapshot {
                    state: crate::ObservedResource::ready(
                        snapshot.revision,
                        snapshot.updated_at,
                        snapshot,
                    ),
                });
                Ok(())
            })();
            let catalog = self.publish(events, catalog.revision, || {
                #[cfg(test)]
                self.fail_projection(2)?;
                model_catalog_snapshot(settings, catalog)
            });
            ConfigPublications {
                settings: settings_result,
                catalog,
            }
        })?)
    }

    #[cfg(test)]
    fn fail_projection(&self, flag: u8) -> Result<()> {
        if self.faults.load(std::sync::atomic::Ordering::Relaxed) & flag != 0 {
            return Err(std::io::Error::from(std::io::ErrorKind::WouldBlock).into());
        }
        Ok(())
    }
}

impl StudioRuntime {
    pub(super) async fn start_model_refresh(&self) -> Result<()> {
        let config = self.config_runtime.clone();
        let events = self.agent_facility.product_events.clone();
        let publication = self.observations.model_catalog_publication.clone();
        let acp = self.acp_accounts.clone();
        let updates = self.settings_updates.clone();
        self.observations
            .start(
                RuntimeObserver::ModelRefresh,
                move |cancellation| async move {
                    let mut catalogs = config.subscribe_model_catalogs();
                    let task_cancel = cancellation.clone();
                    let task = tokio::spawn(async move {
                        let mut retry_at: Option<Instant> = None;
                        let mut backoff = Duration::from_millis(100);
                        loop {
                            tokio::select! {
                                biased;
                                () = task_cancel.cancelled() => break,
                                received = catalogs.recv() => match received {
                                    Ok(()) | Err(RecvError::Lagged(_)) => {},
                                    Err(RecvError::Closed) => break,
                                },
                                () = publication.retry.notified() => {
                                    retry_at.get_or_insert_with(|| Instant::now() + backoff);
                                    continue;
                                }
                                () = async {
                                    if let Some(deadline) = retry_at {
                                        tokio::time::sleep_until(deadline).await;
                                    } else {
                                        std::future::pending::<()>().await;
                                    }
                                } => {}
                            }
                            // The latest committed cuts replace any pending older revision.
                            // Permanent projection/poison errors keep the typed command
                            // error and observation diagnostic, awaiting a source change.
                            let result = publication.publish_committed(&config, &events, &acp, &updates);
                            if result.as_ref().is_ok_and(ConfigPublications::needs_retry) {
                                retry_at = Some(Instant::now() + backoff);
                                backoff = (backoff * 2).min(Duration::from_secs(5));
                            } else {
                                retry_at = None;
                                backoff = Duration::from_millis(100);
                            }
                            if let Err(error) = result.and_then(ConfigPublications::result) {
                                tracing::error!(%error, "could not publish committed configuration");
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

    #[tokio::test]
    async fn committed_settings_and_catalog_retry_independently() -> Result<()> {
        use std::sync::atomic::Ordering;

        let temp = tempfile::tempdir()?;
        let host = BotArchiveTestHost::new(temp.path()).await?;
        let runtime = &host.runtime;
        let publisher = &runtime.observations.model_catalog_publication;
        let bus = &runtime.agent_facility.product_events;
        let mut settings_events = bus.subscribe_topic(&StudioProductTopic::SettingsConfig);
        let mut catalog_events = bus.subscribe_topic(&StudioProductTopic::ModelCatalog);
        let timeout = Duration::from_secs(5);

        for fault in [2, 1] {
            let settings = runtime.config_runtime.read()?;
            publisher.faults.store(fault, Ordering::Relaxed);
            let committed = runtime.config_runtime.reload_from_disk(settings.revision)?;
            let catalog_revision = runtime.config_runtime.read_catalog()?.revision;
            let error = runtime.publish_settings_state().unwrap_err();
            assert_eq!(
                error
                    .downcast_ref::<std::io::Error>()
                    .map(std::io::Error::kind),
                Some(std::io::ErrorKind::WouldBlock)
            );
            if fault == 2 {
                assert!(matches!(
                    settings_events.try_recv()?.kind,
                    StudioProductEventKind::SettingsConfigStateChanged(state)
                        if state.state.revision() == committed.revision
                ));
                assert!(catalog_events.try_recv().is_err());
                publisher.faults.store(0, Ordering::Relaxed);
                assert!(matches!(
                    tokio::time::timeout(timeout, catalog_events.recv()).await??.kind,
                    StudioProductEventKind::ModelCatalogStateChanged(state)
                        if state.state.revision() == catalog_revision
                ));
            } else {
                assert!(matches!(
                    catalog_events.try_recv()?.kind,
                    StudioProductEventKind::ModelCatalogStateChanged(state)
                        if state.state.revision() == catalog_revision
                ));
                assert!(settings_events.try_recv().is_err());
                publisher.faults.store(0, Ordering::Relaxed);
                assert!(matches!(
                    tokio::time::timeout(timeout, settings_events.recv()).await??.kind,
                    StudioProductEventKind::SettingsConfigStateChanged(state)
                        if state.state.revision() == committed.revision
                ));
            }
            runtime.publish_settings_state()?;
            assert!(settings_events.try_recv().is_err());
            assert!(catalog_events.try_recv().is_err());
        }
        publisher.faults.store(3, Ordering::Relaxed);
        runtime
            .config_runtime
            .reload_from_disk(runtime.config_runtime.read()?.revision)?;
        assert!(runtime.publish_settings_state().is_err());
        tokio::time::timeout(timeout, runtime.stop_model_refresh()).await??;
        runtime.shutdown_runtime().await?;
        Ok(())
    }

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

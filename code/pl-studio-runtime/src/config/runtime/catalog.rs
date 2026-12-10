use super::*;
use crate::config::model_catalog::{CatalogProbe, SuccessCache};
use crate::studio::runtime::latest_observation::LatestObservation;
use crate::studio::runtime::settings_api::{model_catalog_snapshot, model_catalog_state};
use crate::{StudioModelCatalogError, StudioModelCatalogSource};
use pl_lifecycle::CancellationToken;

impl ConfigRuntime {
    /// The directory and effective accounts must come from the same command cut.
    pub(crate) fn observe_model_catalog(
        &self,
        owner_epoch: &str,
        cancellation: CancellationToken,
        runtime_cancellation: CancellationToken,
    ) -> LatestObservation<crate::StudioModelCatalogStateSnapshot> {
        let signal = self.subscribe_model_catalogs();
        let owner = self.clone();
        LatestObservation::open(
            signal,
            owner_epoch,
            cancellation,
            runtime_cancellation,
            move |last| {
                std::future::ready(
                    owner
                        .with_consistent_snapshot(|settings, catalog| {
                            if last == Some(catalog.revision) {
                                return Ok(None);
                            }
                            Ok(Some(model_catalog_state(model_catalog_snapshot(
                                settings, catalog,
                            )?)))
                        })
                        .map_err(anyhow::Error::from)
                        .and_then(|value| value)
                        .map_err(crate::studio_error_from_anyhow),
                )
            },
            |value| value.state.revision(),
        )
    }

    /// A supervisor failure is distinct from a provider/cache failure and never discards last-good.
    pub(crate) fn fail_model_catalog_task(
        &self,
        account: AccountId,
        generation: u64,
    ) -> ConfigRuntimeResult<()> {
        let _command = self
            .command_lock
            .lock()
            .map_err(|_| config_runtime_poisoned())?;
        let mut state = self.state.write().map_err(|_| config_runtime_poisoned())?;
        if state.closing {
            return Ok(());
        }
        let Some(observation) = state.observations.get_mut(&account) else {
            return Ok(());
        };
        if observation.generation != generation {
            return Ok(());
        }
        if !observation.status.probing
            && observation.status.error == Some(StudioModelCatalogError::TaskFailed)
        {
            return Ok(());
        }
        observation.status.probing = false;
        observation.status.error = Some(StudioModelCatalogError::TaskFailed);
        observation.status.checked_at = Some(unix_seconds());
        self.publish_catalog_locked(&mut state, &account);
        Ok(())
    }

    /// Non-secret owner-local query generation. Admission and probe creation recheck this identity.
    pub(crate) fn model_catalog_generation(&self, account: &AccountId) -> ConfigRuntimeResult<u64> {
        let state = self.state.read().map_err(|_| config_runtime_poisoned())?;
        if state.closing {
            return Err(PureError::ConfigError("model catalog owner is closing".into()).into());
        }
        let observation = state
            .observations
            .get(account)
            .ok_or_else(|| PureError::ConfigError("model catalog account does not exist".into()))?;
        if !observation.status.supported {
            return Err(ConfigRuntimeError::ModelDiscoveryUnsupported);
        }
        Ok(observation.generation)
    }

    pub(crate) fn subscribe_model_catalogs(&self) -> watch::Receiver<u64> {
        self.catalog_updates.subscribe()
    }

    /// Called on a blocking worker. No network or asynchronous lock is held here.
    pub(crate) fn begin_model_catalog_probe(
        &self,
        account_id: AccountId,
        expected_generation: u64,
        operation_id: String,
    ) -> ConfigRuntimeResult<Option<CatalogProbe>> {
        let _command = self
            .command_lock
            .lock()
            .map_err(|_| config_runtime_poisoned())?;
        let mut state = self.state.write().map_err(|_| config_runtime_poisoned())?;
        if state.closing {
            return Ok(None);
        }
        if state
            .observations
            .get(&account_id)
            .is_none_or(|value| value.generation != expected_generation)
        {
            return Ok(None);
        }
        if let Some(observation) = state.observations.get_mut(&account_id) {
            observation.status.operation_id = Some(operation_id);
        }
        let account = state
            .desired
            .models
            .accounts
            .get(&account_id)
            .ok_or_else(|| {
                PureError::ConfigError("model catalog account no longer exists".into())
            })?;
        if account.discovery_profile()?.is_none() {
            return Ok(None);
        }
        let query = match pl_model::protocol::discovery::ModelCatalogQuery::for_account(account) {
            Ok(query) => query,
            Err(error) => {
                let error = pl_studio_config::model_catalog::query_error(error)?;
                if let Some(observation) = state.observations.get_mut(&account_id) {
                    observation.status.error = Some(error);
                    observation.status.checked_at = Some(unix_seconds());
                }
                self.publish_catalog_locked(&mut state, &account_id);
                return Ok(None);
            }
        };
        let observation = state
            .observations
            .get_mut(&account_id)
            .ok_or_else(|| PureError::ConfigError("model observation is missing".into()))?;
        if observation.generation != expected_generation {
            return Ok(None);
        }
        if observation.status.probing {
            return Ok(None);
        }
        observation.status.probing = true;
        observation.status.error = None;
        let probe = CatalogProbe {
            account: account_id,
            generation: observation.generation,
            // 迁移来的历史快照没有记录厂商协议：在完整响应重新验证前，它既不继承旧声明
            // 也不参与条件请求，因此不交给解码器。
            previous: observation
                .cache
                .as_ref()
                .filter(|cache| cache.is_verified())
                .map(
                    |cache| pl_model::protocol::discovery::ModelCatalogQueryCache {
                        identity: query.identity().to_owned(),
                        etag: cache.query_etag().map(str::to_owned),
                        models: cache.models.clone(),
                    },
                ),
            query,
            cancellation: observation.cancellation.child_token(),
        };
        let account = probe.account.clone();
        self.publish_catalog_locked(&mut state, &account);
        Ok(Some(probe))
    }

    /// Atomic file replacement precedes publication. The command lock is also the closing gate.
    /// A spawned blocking commit must always be joined, never aborted/detached.
    pub(crate) fn finish_model_catalog_probe(
        &self,
        probe: CatalogProbe,
        result: std::result::Result<
            pl_model::protocol::discovery::ModelCatalogQueryResult,
            pl_model::protocol::discovery::ModelCatalogQueryError,
        >,
    ) -> ConfigRuntimeResult<()> {
        use pl_model::protocol::discovery::ModelCatalogQueryResult;
        let _command = self
            .command_lock
            .lock()
            .map_err(|_| config_runtime_poisoned())?;
        let state = self.state.read().map_err(|_| config_runtime_poisoned())?;
        if state.closing || probe.cancellation.is_cancelled() {
            return Ok(());
        }
        let Some(old) = state.observations.get(&probe.account).cloned() else {
            return Ok(());
        };
        if old.generation != probe.generation
            || old.identity.as_deref() != Some(probe.query.identity())
        {
            return Ok(());
        }
        let cache = match result {
            Ok(ModelCatalogQueryResult::Updated {
                identity,
                etag,
                mut models,
            }) => {
                if identity != probe.query.identity() {
                    return Ok(());
                }
                let minimum = state
                    .observations
                    .values()
                    .filter_map(|observation| observation.cache.as_ref())
                    .flat_map(|cache| &cache.models)
                    .filter_map(|model| model.observation.as_ref())
                    .map(pl_model::model::ModelObservation::latest_order)
                    .max()
                    .unwrap_or(0);
                match pl_studio_config::model_catalog::next_observation_order(
                    &self.store.paths().model_catalogs_dir(),
                    minimum,
                ) {
                    Ok(order) => {
                        for model in &mut models {
                            if let Some(observation) = &mut model.observation {
                                observation.commit(order);
                            }
                        }
                        Ok(SuccessCache::new(
                            &probe.account,
                            &identity,
                            etag,
                            models,
                            unix_seconds(),
                            unix_seconds(),
                        ))
                    }
                    Err(_) => Err(StudioModelCatalogError::CacheWrite),
                }
            }
            Ok(ModelCatalogQueryResult::NotModified { identity, etag }) => {
                if identity != probe.query.identity() {
                    return Ok(());
                }
                match &old.cache {
                    Some(cache) => Ok(cache.not_modified(etag, unix_seconds())),
                    None => Err(StudioModelCatalogError::UnexpectedNotModified),
                }
            }
            Err(error) => Err(pl_studio_config::model_catalog::query_error(error)?),
        };
        let mut next_observations = state.observations.clone();
        let desired = state.desired.clone();
        drop(state);
        let next = next_observations
            .get_mut(&probe.account)
            .ok_or_else(|| PureError::ConfigError("model observation is missing".into()))?;
        next.status.probing = false;
        next.status.checked_at = Some(unix_seconds());
        let mut effective_config = None;
        match cache {
            Ok(cache) => {
                // Validate the complete proposed observation before touching the previous durable file.
                next.cache = Some(cache.clone());
                let accepted = (|| {
                    let effective = effective_runtime_config(&desired, &next_observations)
                        .map_err(|_| StudioModelCatalogError::Protocol)?;
                    effective
                        .validate_declarations(crate::config::system_profile_ids)
                        .map_err(|_| StudioModelCatalogError::Protocol)?;
                    cache
                        .persist(
                            &self.store.paths().model_catalogs_dir(),
                            &probe.account,
                            probe.query.identity(),
                        )
                        .map_err(|_| StudioModelCatalogError::CacheWrite)?;
                    Ok(effective)
                })();
                match accepted {
                    Ok(effective) => {
                        effective_config = Some(effective);
                        let next = next_observations.get_mut(&probe.account).ok_or_else(|| {
                            PureError::ConfigError("model observation is missing".into())
                        })?;
                        next.status.source = StudioModelCatalogSource::Online;
                        next.status.last_success_at = Some(cache.success_at);
                        next.status.checked_at = Some(cache.checked_at);
                        next.status.error = None;
                        next.status.cache_warning = None;
                    }
                    Err(error) => {
                        let next = next_observations.get_mut(&probe.account).ok_or_else(|| {
                            PureError::ConfigError("model observation is missing".into())
                        })?;
                        next.cache = old.cache.clone();
                        next.status.error = Some(error);
                    }
                }
            }
            Err(error) => next.status.error = Some(error),
        }
        let mut state = self.state.write().map_err(|_| config_runtime_poisoned())?;
        let profiles_config = effective_config.clone();
        if let Some(config) = effective_config {
            state.observe_native_config(&config);
            state.snapshot.config = config;
        }
        state.observations = next_observations;
        self.publish_catalog_locked(&mut state, &probe.account);
        drop(state);
        // Model withdrawal/recovery changes whether an otherwise enabled child Profile can run.
        // Publish that availability through the existing Profile owner and generation channel.
        if let Some(config) = profiles_config {
            self.profiles
                .adopt_scan(self.store.paths(), &config, &self.acp.read());
        }
        Ok(())
    }

    fn publish_catalog_locked(&self, state: &mut RuntimeState, source_account: &AccountId) {
        state.catalog.revision = state.catalog.revision.saturating_add(1);
        if let Some(revisions) =
            state
                .account_projection_revisions
                .get_mut(&crate::AccountIdentity::Native {
                    account_id: source_account.to_string(),
                })
        {
            revisions.1 = state.catalog.revision;
        }
        state.catalog.updated_at = unix_seconds();
        state.catalog.catalogs = statuses(&state.observations);
        self.catalog_updates.send_replace(state.catalog.revision);
    }

    /// Serializes with commit, prevents new publication, and cancels outstanding network futures.
    pub(crate) fn close_model_catalogs(&self) -> ConfigRuntimeResult<()> {
        let _command = self
            .command_lock
            .lock()
            .map_err(|_| config_runtime_poisoned())?;
        let mut state = self.state.write().map_err(|_| config_runtime_poisoned())?;
        state.closing = true;
        for observation in state.observations.values_mut() {
            observation.cancellation.cancel();
            if observation.status.probing {
                observation.status.probing = false;
                observation.status.error = Some(StudioModelCatalogError::Closing);
            }
        }
        state.catalog.catalogs = statuses(&state.observations);
        Ok(())
    }
}

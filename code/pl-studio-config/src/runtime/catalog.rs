use super::*;
use crate::catalog_probe::{CatalogProbe, SuccessCache};
use crate::model_catalog::stage_catalog_update;
use crate::{StudioModelCatalogError, StudioModelCatalogSource};

impl ConfigRuntime {
    /// The directory and effective accounts must come from the same command cut.
    /// A supervisor failure is distinct from a provider/cache failure and never discards last-good.
    pub fn fail_model_catalog_task(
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
    pub fn model_catalog_generation(&self, account: &AccountId) -> ConfigRuntimeResult<u64> {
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

    pub fn subscribe_model_catalogs(&self) -> watch::Receiver<u64> {
        self.catalog_updates.subscribe()
    }

    /// Called on a blocking worker. No network or asynchronous lock is held here.
    pub fn begin_model_catalog_probe(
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
    pub fn finish_model_catalog_probe(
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
        let invalidate = result
            .as_ref()
            .is_err_and(|error| probe.query.invalidates_cached_catalog(error));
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
        let current = state.snapshot.config.clone();
        drop(state);
        let next = next_observations
            .get_mut(&probe.account)
            .ok_or_else(|| PureError::ConfigError("model observation is missing".into()))?;
        next.status.probing = false;
        next.status.checked_at = Some(unix_seconds());
        let mut effective_config = None;
        if invalidate {
            if let Some(account) = current.models.accounts.get(&probe.account)
                && let Ok(endpoint) = account.to_endpoint()
                && let Some(subscription) = endpoint.chatgpt_subscription()
            {
                subscription.invalidate_catalog();
            }
            next.cache = None;
            next.status.source = StudioModelCatalogSource::Default;
            next.status.last_success_at = None;
            next.status.cache_warning =
                pl_studio_config::model_catalog::invalidate_subscription_cache(
                    &self.store.paths().model_catalogs_dir(),
                    &probe.account,
                    probe.query.identity(),
                )
                .err()
                .map(|_| pl_studio_protocol::StudioModelCatalogCacheWarning::Read);
        }
        match cache {
            Ok(cache) => {
                next.cache = Some(cache);
                let accepted = prepare_catalog_publication(
                    &current,
                    &probe.account,
                    next,
                    || self.store.agents().child_ids(),
                    |cache| {
                        cache.persist(
                            &self.store.paths().model_catalogs_dir(),
                            &probe.account,
                            probe.query.identity(),
                        )
                    },
                );
                match accepted {
                    Ok(effective) => effective_config = Some(effective),
                    Err(error) => {
                        next.cache = old.cache.clone();
                        next.status.error = Some(error);
                    }
                }
            }
            Err(error) => next.status.error = Some(error),
        }
        if invalidate {
            effective_config = Some(stage_catalog_update(&current, &probe.account, next)?);
        }
        let mut state = self.state.write().map_err(|_| config_runtime_poisoned())?;
        if !invalidate && let Some(config) = &mut effective_config {
            // Publication is the last step: only validated, durable observations may change
            // admission held by previously bound routes.
            if commit_catalog_publication(config, &probe.account).is_err() {
                next.cache = old.cache;
                next.status.error = Some(StudioModelCatalogError::Protocol);
                effective_config = None;
            } else if let Some(cache) = &next.cache {
                next.status.source = StudioModelCatalogSource::Online;
                next.status.last_success_at = Some(cache.success_at);
                next.status.checked_at = Some(cache.checked_at);
                next.status.error = None;
                next.status.cache_warning = None;
            }
        }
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
    pub fn close_model_catalogs(&self) -> ConfigRuntimeResult<()> {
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

fn prepare_catalog_publication(
    current: &StudioConfig,
    account: &AccountId,
    observation: &Observation,
    system_profile_ids: impl Fn() -> Result<BTreeSet<String>>,
    persist: impl FnOnce(&SuccessCache) -> Result<()>,
) -> std::result::Result<StudioConfig, StudioModelCatalogError> {
    let staged = stage_catalog_update(current, account, observation)
        .map_err(|_| StudioModelCatalogError::Protocol)?;
    staged
        .validate_declarations(system_profile_ids)
        .map_err(|_| StudioModelCatalogError::Protocol)?;
    let cache = observation
        .cache
        .as_ref()
        .ok_or(StudioModelCatalogError::Protocol)?;
    persist(cache).map_err(|_| StudioModelCatalogError::CacheWrite)?;
    Ok(staged)
}

fn commit_catalog_publication(config: &mut StudioConfig, account: &AccountId) -> Result<()> {
    config
        .models
        .accounts
        .get_mut(account)
        .ok_or_else(|| PureError::ConfigError("model observation account is missing".into()))?
        .commit_chatgpt_catalog_overlay()
}

#[cfg(test)]
mod tests {
    use super::{commit_catalog_publication, prepare_catalog_publication};
    use crate::catalog_probe::{Observation, SuccessCache};
    use crate::{StudioConfig, StudioModelCatalogError, StudioModelCatalogSource};
    use pl_model::config::{AccountAuthenticationMethod, AccountId, builtin_account_catalog};
    use pl_model::model::{ModelDefinition, ModelTransportProfile};
    use pl_model::protocol::discovery::ModelCatalogQuery;
    use pl_model_auth::chatgpt::{
        CHATGPT_ISSUER, CHATGPT_RESOURCE, ChatGptAccountInfo, ChatGptAuthError,
        ChatGptCredentialRecord, ChatGptCredentialState, ChatGptCredentialStorage, ChatGptSession,
    };
    use std::cell::Cell;
    use std::sync::Arc;

    struct UnusedCredentialStorage;

    impl ChatGptCredentialStorage for UnusedCredentialStorage {
        fn load(&self) -> Result<ChatGptCredentialRecord, ChatGptAuthError> {
            Err(ChatGptAuthError::Storage)
        }
        fn persist(&self, _: &str, _: &ChatGptCredentialRecord) -> Result<(), ChatGptAuthError> {
            Err(ChatGptAuthError::Storage)
        }
    }

    fn observed(slug: &str) -> ModelDefinition {
        let mut model = ModelDefinition::compatible(slug);
        model
            .extra
            .binding
            .set_transport(ModelTransportProfile::responses_http());
        model
    }

    fn subscription_account(
        home: &tempfile::TempDir,
    ) -> anyhow::Result<pl_model::config::AccountConfig> {
        let mut account = builtin_account_catalog()?
            .templates
            .into_iter()
            .find(|entry| entry.id.as_str() == "openai")
            .expect("OpenAI template")
            .account;
        let record = ChatGptCredentialRecord {
            schema_version: 2,
            credential_generation: "catalog-generation".into(),
            issued_client_id: "issued-catalog-client".into(),
            account: Some(ChatGptAccountInfo {
                issuer: CHATGPT_ISSUER.into(),
                subject: "catalog-test-subject".into(),
                issued_client_id: "issued-catalog-client".into(),
                email: None,
                granted_scopes: vec!["chatgpt.tokens.use.direct".into()],
            }),
            state: ChatGptCredentialState::Connected,
            ext_agent_host_id: "urn:uuid:00000000-0000-4000-8000-000000000001".into(),
            access_token: Some("unused-access".into()),
            refresh_token: None,
            id_token: Some("unused-id-hint".into()),
            expires_at: Some(4_102_444_800),
            earliest_refresh_at: None,
            refresh_in_flight: false,
        };
        // The bundled template is for API-key use and carries an OPENAI_API_KEY reference.
        // SIWC accepts only its bound session at the official resource, not a fallback key.
        account.authentication = AccountAuthenticationMethod::ChatGpt;
        account.base_url = CHATGPT_RESOURCE.into();
        account.bearer_token = None;
        account.bearer_token_env = None;
        account.chatgpt_account = record.account.clone();
        account.chatgpt_session = Some(ChatGptSession::new(
            &record,
            Arc::new(UnusedCredentialStorage),
            home.path().join("account.lock"),
        )?);
        account.chatgpt_credentials = Some(record);
        Ok(account)
    }

    #[test]
    fn transient_subscription_preserves_only_a_bound_in_memory_inventory() -> anyhow::Result<()> {
        let home = tempfile::tempdir()?;
        let mut account = subscription_account(&home)?;
        let id = AccountId::new("transient-subscription")?;
        let query = ModelCatalogQuery::for_account(&account)?;
        let model = observed("transient-model");
        account.set_chatgpt_catalog_overlay(query.identity(), vec![model.clone()])?;
        let mut desired = StudioConfig::default_config()?;
        desired.models.accounts.insert(id.clone(), account);
        let disk = crate::model_catalog::reconcile(
            Some(home.path()),
            &desired,
            &Default::default(),
            1,
            Ok,
        )?;
        let persistent = super::super::effective_runtime_config(&desired, &disk, None)?;
        assert!(!persistent.models.accounts[&id].has_model_catalog_overlay());

        let observations =
            crate::model_catalog::reconcile(None, &desired, &Default::default(), 1, Ok)?;
        let mut effective = super::super::effective_runtime_config(&desired, &observations, None)?;
        super::super::commit_staged_catalogs(&mut effective)?;
        let account = &effective.models.accounts[&id];
        assert!(account.has_model_catalog_overlay());
        account.to_endpoint()?.validate_chatgpt_binding(&model)?;
        Ok(())
    }

    #[test]
    fn probe_publishes_admission_only_after_validation_and_durable_cache_write()
    -> anyhow::Result<()> {
        let home = tempfile::tempdir()?;
        let id = AccountId::new("chatgpt-publication")?;
        let mut account = subscription_account(&home)?;
        let identity = ModelCatalogQuery::for_account(&account)?
            .identity()
            .to_owned();
        let cache_dir = home.path().join("catalog");
        let old = observed("previous-model");
        let new = observed("replacement-model");
        SuccessCache::new(&id, &identity, None, vec![old.clone()], 1, 1)
            .persist(&cache_dir, &id, &identity)?;
        account.set_chatgpt_catalog_overlay(&identity, vec![old.clone()])?;
        account.commit_chatgpt_catalog_overlay()?;
        let frozen = account.to_endpoint()?;
        let assert_old_admission = || {
            assert!(frozen.validate_chatgpt_binding(&old).is_ok());
            assert!(frozen.validate_chatgpt_binding(&new).is_err());
        };
        let mut current = StudioConfig::default_config()?;
        current.models.accounts.insert(id.clone(), account);
        let observation = Observation {
            identity: Some(identity.clone()),
            generation: 1,
            cancellation: Default::default(),
            cache: Some(SuccessCache::new(
                &id,
                &identity,
                None,
                vec![new.clone()],
                2,
                2,
            )),
            status: pl_studio_protocol::StudioModelCatalogStatus {
                query_generation: 1,
                operation_id: None,
                supported: true,
                source: StudioModelCatalogSource::Online,
                probing: false,
                last_success_at: Some(1),
                checked_at: Some(1),
                error: None,
                cache_warning: None,
            },
        };

        let validation_reached = Cell::new(false);
        let invalid = prepare_catalog_publication(
            &current,
            &id,
            &observation,
            || {
                validation_reached.set(true);
                assert_old_admission();
                Err(crate::PureError::ConfigError(
                    "test declaration validation failure".into(),
                ))
            },
            |_| panic!("rejected declarations must not be written"),
        );
        assert!(
            validation_reached.get(),
            "candidate must reach declaration validation"
        );
        assert!(matches!(invalid, Err(StudioModelCatalogError::Protocol)));
        assert_old_admission();

        let unwritable = home.path().join("not-a-directory");
        std::fs::write(&unwritable, b"file")?;
        let failed_write = prepare_catalog_publication(
            &current,
            &id,
            &observation,
            || Ok(Default::default()),
            |cache| {
                assert_old_admission();
                cache.persist(&unwritable, &id, &identity)
            },
        );
        assert!(matches!(
            failed_write,
            Err(StudioModelCatalogError::CacheWrite)
        ));
        assert_old_admission();

        let mut accepted = prepare_catalog_publication(
            &current,
            &id,
            &observation,
            || Ok(Default::default()),
            |cache| {
                assert_old_admission();
                cache.persist(&cache_dir, &id, &identity)?;
                assert_old_admission();
                Ok(())
            },
        )
        .expect("valid replacement persisted");
        assert_old_admission();
        commit_catalog_publication(&mut accepted, &id)?;
        assert!(frozen.validate_chatgpt_binding(&old).is_err());
        assert!(frozen.validate_chatgpt_binding(&new).is_ok());
        Ok(())
    }
}

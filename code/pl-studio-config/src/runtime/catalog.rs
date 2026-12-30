use super::*;
use crate::catalog_probe::{CatalogProbe, SuccessCache};
use crate::model_catalog::stage_catalog_update;
use crate::{StudioModelCatalogError, StudioModelCatalogSource};

struct CatalogCredentials {
    account: AccountConfig,
    cache_warning: Option<pl_studio_protocol::StudioModelCatalogCacheWarning>,
}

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
        self.publish_catalog(state, &account);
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
        // The command gate freezes this registration, but readers must remain free
        // while a different credential owner holds the account file lock.
        let state = self.state.read().map_err(|_| config_runtime_poisoned())?;
        if state.closing
            || state
                .observations
                .get(&account_id)
                .is_none_or(|value| value.generation != expected_generation)
        {
            return Ok(None);
        }
        let account = state
            .desired
            .models
            .accounts
            .get(&account_id)
            .filter(|account| account.uses_chatgpt_subscription())
            .cloned();
        let observation = account
            .as_ref()
            .and_then(|_| state.observations.get(&account_id))
            .cloned();
        drop(state);
        let credentials =
            self.read_catalog_credentials(&account_id, account, observation.as_ref())?;
        let mut state = self.state.write().map_err(|_| config_runtime_poisoned())?;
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
        self.apply_catalog_credentials_locked(&mut state, &account_id, credentials)?;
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
                self.publish_catalog(state, &account_id);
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
        self.publish_catalog(state, &account);
        Ok(Some(probe))
    }

    /// Atomic file replacement precedes publication. The command lock is also the closing gate.
    /// A spawned blocking commit must always be joined, never aborted/detached.
    pub fn finish_model_catalog_probe(
        &self,
        probe: CatalogProbe,
        mut result: std::result::Result<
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
        if let Ok(
            ModelCatalogQueryResult::Updated { identity, .. }
            | ModelCatalogQueryResult::NotModified { identity, .. },
        ) = &result
            && identity != probe.query.identity()
        {
            return Ok(());
        }
        let account = state
            .desired
            .models
            .accounts
            .get(&probe.account)
            .filter(|account| account.uses_chatgpt_subscription())
            .cloned();
        drop(state);
        let credentials = self.read_catalog_credentials(&probe.account, account, Some(&old))?;
        let mut state = self.state.write().map_err(|_| config_runtime_poisoned())?;
        self.apply_catalog_credentials_locked(&mut state, &probe.account, credentials)?;
        // A successful response is no longer eligible if a concurrent owner has since
        // revoked permission, begun sign-out, or left an ambiguous rotating refresh.
        let invalid_credentials = probe.query.uses_chatgpt_subscription()
            && state
                .snapshot
                .config
                .models
                .accounts
                .get(&probe.account)
                .is_none_or(|account| !catalog_credentials_active(account));
        if invalid_credentials && result.is_ok() {
            result = Err(pl_model::protocol::discovery::ModelCatalogQueryError::Authentication);
        }
        let invalidate = invalid_credentials
            || result
                .as_ref()
                .is_err_and(|error| probe.query.invalidates_cached_catalog(error));
        let cache = match result {
            Ok(ModelCatalogQueryResult::Updated {
                etag, mut models, ..
            }) => {
                let minimum = old
                    .cache
                    .iter()
                    .flat_map(|cache| &cache.models)
                    .filter_map(|model| model.observation.as_ref())
                    .map(pl_model::model::ModelObservation::latest_order)
                    .max()
                    .unwrap_or(0);
                match minimum.checked_add(1) {
                    Some(order) => {
                        for model in &mut models {
                            if let Some(observation) = &mut model.observation {
                                observation.commit(order);
                            }
                        }
                        Ok(SuccessCache::new(
                            &probe.account,
                            &probe.query,
                            etag,
                            models,
                            unix_seconds(),
                        ))
                    }
                    None => Err(StudioModelCatalogError::CacheWrite),
                }
            }
            Ok(ModelCatalogQueryResult::NotModified { etag, .. }) => match &old.cache {
                Some(cache) => Ok(cache.not_modified(etag, unix_seconds())),
                None => Err(StudioModelCatalogError::UnexpectedNotModified),
            },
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
            if !invalid_credentials {
                next.status.cache_warning =
                    pl_studio_config::model_catalog::invalidate_subscription_cache(
                        &self.store.paths().model_catalogs_dir(),
                        &probe.account,
                        probe.query.identity(),
                    )
                    .err()
                    .map(|_| pl_studio_protocol::StudioModelCatalogCacheWarning::Read);
            }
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
        self.publish_catalog(state, &probe.account);
        // Model withdrawal/recovery changes whether an otherwise enabled child Profile can run.
        // Publish that availability through the existing Profile owner and generation channel.
        if let Some(config) = profiles_config {
            self.profiles
                .adopt_scan(self.store.paths(), &config, &self.acp.read());
        }
        Ok(())
    }

    fn publish_catalog(
        &self,
        mut state: std::sync::RwLockWriteGuard<'_, RuntimeState>,
        source_account: &AccountId,
    ) {
        let revision = state.catalog.revision.saturating_add(1);
        state.catalog.revision = revision;
        if let Some(revisions) =
            state
                .account_projection_revisions
                .get_mut(&crate::AccountIdentity::Native {
                    account_id: source_account.to_string(),
                })
        {
            revisions.1 = revision;
        }
        state.catalog.updated_at = unix_seconds();
        state.catalog.catalogs = statuses(&state.observations);
        self.catalog_updates.send_replace(revision);
        // Summary/detail observations subscribe to the settings clock, not the catalog
        // clock. Only credential changes need a full settings snapshot; notify after unlocking.
        let settings_changed = *self.settings_updates.borrow() != state.snapshot.revision;
        let snapshot = settings_changed.then(|| state.snapshot.clone());
        drop(state);
        if let Some(snapshot) = snapshot {
            self.notify_settings_committed(&snapshot);
        }
    }

    fn read_catalog_credentials(
        &self,
        id: &AccountId,
        account: Option<AccountConfig>,
        observation: Option<&Observation>,
    ) -> ConfigRuntimeResult<Option<CatalogCredentials>> {
        let Some(mut account) = account.filter(AccountConfig::uses_chatgpt_subscription) else {
            return Ok(None);
        };
        self.store
            .document
            .project_chatgpt_credentials(id.as_str(), &mut account)?;
        let cache_warning = if !catalog_credentials_active(&account) {
            observation
                .and_then(|observation| observation.identity.as_ref())
                .and_then(|identity| {
                    pl_studio_config::model_catalog::invalidate_subscription_cache(
                        &self.store.paths().model_catalogs_dir(),
                        id,
                        identity,
                    )
                    .err()
                    .map(|_| pl_studio_protocol::StudioModelCatalogCacheWarning::Read)
                })
        } else {
            None
        };
        Ok(Some(CatalogCredentials {
            account,
            cache_warning,
        }))
    }

    fn apply_catalog_credentials_locked(
        &self,
        state: &mut RuntimeState,
        id: &AccountId,
        credentials: Option<CatalogCredentials>,
    ) -> ConfigRuntimeResult<()> {
        let Some(CatalogCredentials {
            account: projected,
            cache_warning,
        }) = credentials
        else {
            return Ok(());
        };
        let Some(account) = state.desired.models.accounts.get(id) else {
            return Ok(());
        };
        let credentials_changed = account.chatgpt_credentials != projected.chatgpt_credentials
            || account.chatgpt_account != projected.chatgpt_account
            || account.chatgpt_session != projected.chatgpt_session;
        let active = catalog_credentials_active(&projected);
        if active && !credentials_changed {
            return Ok(());
        }
        let mut effective = state.snapshot.config.clone();
        if let Some(account) = effective.models.accounts.get_mut(id) {
            account.chatgpt_credentials = projected.chatgpt_credentials.clone();
            account.chatgpt_account = projected.chatgpt_account.clone();
            account.chatgpt_session = projected.chatgpt_session.clone();
        }
        if !active {
            if let Some(account) = state.snapshot.config.models.accounts.get(id)
                && let Ok(endpoint) = account.to_endpoint()
                && let Some(subscription) = endpoint.chatgpt_subscription()
            {
                subscription.invalidate_catalog();
            }
            if let Some(observation) = state.observations.get_mut(id) {
                observation.cache = None;
                observation.status.source = StudioModelCatalogSource::Default;
                observation.status.last_success_at = None;
                observation.status.cache_warning = cache_warning;
                effective = stage_catalog_update(&effective, id, observation)?;
            }
        }
        state
            .desired
            .models
            .accounts
            .insert(id.clone(), projected.clone());
        state
            .snapshot
            .canonical_config
            .models
            .accounts
            .insert(id.clone(), projected);
        state.observe_native_config(&effective);
        state.snapshot.config = effective;
        if credentials_changed {
            state.snapshot.revision = state.snapshot.revision.saturating_add(1);
            state.snapshot.updated_at = unix_seconds();
            if let Some(revisions) =
                state
                    .account_projection_revisions
                    .get_mut(&crate::AccountIdentity::Native {
                        account_id: id.to_string(),
                    })
            {
                revisions.0 = state.snapshot.revision;
            }
        }
        Ok(())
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

fn catalog_credentials_active(account: &AccountConfig) -> bool {
    account.chatgpt_session.is_some()
        && account.chatgpt_credentials.as_ref().is_some_and(|record| {
            record.state == pl_model_auth::chatgpt::ChatGptCredentialState::Connected
                && !record.refresh_in_flight
                && record
                    .account
                    .as_ref()
                    .is_some_and(pl_model_auth::chatgpt::ChatGptAccountInfo::plan_usage_enabled)
        })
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
    use pl_model::model::{CatalogModel, ModelTransportProfile};
    use pl_model::protocol::discovery::ModelCatalogQuery;
    use pl_model_auth::chatgpt::{
        CHATGPT_ISSUER, CHATGPT_RESOURCE, ChatGptAccountInfo, ChatGptAuthError,
        ChatGptCredentialRecord, ChatGptCredentialState, ChatGptCredentialStorage, ChatGptSession,
    };
    use std::cell::Cell;
    use std::sync::Arc;

    mod credentials {
        use super::*;
        use crate::credential::{CredentialStore, MemoryCredentialStore};
        use crate::ports::{AgentDefinitionCatalog, BuiltinChildAgent, ThreadModeRegistry};
        use crate::{ConfigEnvironment, ConfigPaths, ConfigRuntime, ConfigStore};
        use pl_model::config::AccountConfig;
        use pl_model::protocol::discovery::{ModelCatalogQueryError, ModelCatalogQueryResult};
        use pl_studio_protocol::mode_types::{
            ThreadModeCatalogSnapshot, ThreadModeDefinition, ThreadModeDescriptor,
            ThreadModeDocument, ThreadModeValidationIssue, ThreadModeValidationResult,
        };
        use pl_studio_protocol::thread_mode_id::ThreadModeId;
        use std::collections::BTreeSet;

        #[test]
        fn completed_check_projects_latest_protected_facts_and_wakes_account_readers()
        -> anyhow::Result<()> {
            for transition in [
                "rotation",
                "invalid",
                "ambiguous",
                "permission",
                "signing-out",
                "signed-out",
            ] {
                let home = tempfile::tempdir()?;
                let account = subscription_account(&home)?;
                let (runtime, credentials, id) = fixture(&home, account)?;
                let before = runtime.read()?;
                let mut settings = runtime.subscribe_settings();
                settings.borrow_and_update();
                let probe = begin(&runtime, &id, "explicit-check")?;
                let mut record = before.canonical_config().models.accounts[&id]
                    .chatgpt_credentials
                    .clone()
                    .unwrap();
                match transition {
                    "rotation" => record.access_token = Some("rotated-access".into()),
                    "invalid" => {
                        record.state = ChatGptCredentialState::ReauthorizationRequired;
                        record.access_token = None;
                        record.refresh_token = None;
                        record.expires_at = None;
                    }
                    "ambiguous" => record.refresh_in_flight = true,
                    "permission" => record.account.as_mut().unwrap().granted_scopes.clear(),
                    "signing-out" => record.state = ChatGptCredentialState::SigningOut,
                    "signed-out" => {
                        record.state = ChatGptCredentialState::SigningOut;
                        record.end_interrupted_sign_out()?;
                    }
                    _ => unreachable!(),
                }
                record.validate()?;
                let payload = serde_json::to_string(&record)?;
                credentials.save_strict(id.as_str(), &payload)?;
                let result = if transition == "signed-out" {
                    Ok(ModelCatalogQueryResult::Updated {
                        identity: probe.query.identity().to_owned(),
                        etag: None,
                        models: vec![observed("late-model")],
                    })
                } else {
                    Err(ModelCatalogQueryError::Timeout)
                };
                runtime.finish_model_catalog_probe(probe, result)?;
                let after = runtime.read()?;
                let mut projected = record.clone();
                projected.redact_signing_out();
                assert_eq!(
                    after.config.models.accounts[&id]
                        .chatgpt_credentials
                        .as_ref(),
                    Some(&projected),
                    "{transition}: effective account must not keep the pre-check token/state",
                );
                assert_eq!(
                    after.canonical_config().models.accounts[&id]
                        .chatgpt_credentials
                        .as_ref(),
                    Some(&projected),
                );
                assert!(settings.has_changed()?);
                assert!(after.revision > before.revision);
                assert_eq!(
                    runtime.account_configuration_revision(&crate::AccountIdentity::Native {
                        account_id: id.to_string(),
                    })?,
                    Some(after.revision),
                    "detail readers must not suppress this credential-state publication",
                );
                runtime.with_consistent_snapshot(|_, catalog| {
                    assert_eq!(
                        catalog.catalogs[&id].error,
                        Some(if transition == "signed-out" {
                            StudioModelCatalogError::Configuration
                        } else {
                            StudioModelCatalogError::Timeout
                        }),
                    );
                    assert!(!catalog.catalogs[&id].probing);
                })?;
                if transition == "signed-out" {
                    assert!(
                        runtime
                            .begin_model_catalog_probe(
                                id.clone(),
                                runtime.model_catalog_generation(&id)?,
                                "already-out".into(),
                            )?
                            .is_none(),
                        "a signed-out owner cannot issue a new online check",
                    );
                }
                assert_eq!(credentials.load_strict(id.as_str())?, Some(payload.clone()));
                // A later ordinary save must keep the owner's latest complete protected record.
                runtime.update_with_effective(None, |desired, _| {
                    let mut next = desired.clone();
                    next.models.accounts.get_mut(&id).unwrap().name = "Renamed".into();
                    Ok(next)
                })?;
                assert_eq!(credentials.load_strict(id.as_str())?, Some(payload));
            }
            Ok(())
        }

        #[test]
        fn resource_errors_do_not_invent_logout_or_revoke_scopes_and_api_is_unchanged()
        -> anyhow::Result<()> {
            for subscription in [true, false] {
                for error in [
                    ModelCatalogQueryError::Http { status: 401 },
                    ModelCatalogQueryError::Http { status: 403 },
                    ModelCatalogQueryError::Timeout,
                ] {
                    let home = tempfile::tempdir()?;
                    let account = if subscription {
                        subscription_account(&home)?
                    } else {
                        AccountConfig::deepseek_template()
                    };
                    let transport = account.discovery_profile()?.unwrap().transport;
                    let (runtime, credentials, id) = fixture(&home, account)?;
                    let seed = begin(&runtime, &id, "old-success")?;
                    let identity = seed.query.identity().to_owned();
                    let mut model = observed("fixture-model");
                    model.spec.binding.set_transport(transport);
                    runtime.finish_model_catalog_probe(
                        seed,
                        Ok(ModelCatalogQueryResult::Updated {
                            identity,
                            etag: None,
                            models: vec![model],
                        }),
                    )?;
                    let before = runtime.read()?;
                    let protected = credentials.load_strict(id.as_str())?;
                    let settings = runtime.subscribe_settings();
                    let probe = begin(&runtime, &id, "failed-check")?;
                    runtime.finish_model_catalog_probe(probe, Err(error.clone()))?;
                    let after = runtime.read()?;
                    assert_eq!(after.revision, before.revision);
                    assert!(!settings.has_changed()?);
                    assert_eq!(
                        after.canonical_config().models.accounts[&id],
                        before.canonical_config().models.accounts[&id],
                        "HTTP status alone cannot change credentials or permission",
                    );
                    assert_eq!(credentials.load_strict(id.as_str())?, protected);
                    runtime.with_consistent_snapshot(|_, catalog| {
                        let status = &catalog.catalogs[&id];
                        assert!(
                            status.error.is_some(),
                            "old catalog is not a successful recheck"
                        );
                        assert!(!status.probing);
                        if error == ModelCatalogQueryError::Timeout {
                            assert_eq!(status.source, StudioModelCatalogSource::Online);
                            assert!(status.last_success_at.is_some());
                        }
                    })?;
                }
            }
            Ok(())
        }

        #[test]
        fn late_success_cannot_project_or_reactivate_a_replaced_registration() -> anyhow::Result<()>
        {
            let home = tempfile::tempdir()?;
            let account = subscription_account(&home)?;
            let (runtime, credentials, id) = fixture(&home, account)?;
            let probe = begin(&runtime, &id, "old-check")?;
            let old_identity = probe.query.identity().to_owned();
            let mut next = runtime.read()?.canonical_config().clone();
            let account = next.models.accounts.get_mut(&id).unwrap();
            let record = account.chatgpt_credentials.as_mut().unwrap();
            record.credential_generation = "replacement-generation".into();
            record.access_token = Some("replacement-access".into());
            account.chatgpt_session = Some(runtime.chatgpt_session(id.as_str(), record)?);
            runtime.update_with_credential_intents(
                None,
                crate::credential_commit::CredentialIntents::for_account(
                    id.as_str(),
                    &pl_studio_protocol::AccountAuthenticationIntent::ChatGpt {
                        login_id: "new-login".into(),
                        editor_id: "editor".into(),
                    },
                ),
                |_, _| Ok(next),
            )?;
            let replaced = runtime.read()?;
            let protected = credentials.load_strict(id.as_str())?;
            runtime.finish_model_catalog_probe(
                probe,
                Ok(ModelCatalogQueryResult::Updated {
                    identity: old_identity,
                    etag: None,
                    models: vec![observed("old-model")],
                }),
            )?;
            let after = runtime.read()?;
            assert_eq!(after.revision, replaced.revision);
            assert_eq!(
                after.config.models.accounts[&id],
                replaced.config.models.accounts[&id]
            );
            assert_eq!(credentials.load_strict(id.as_str())?, protected);
            Ok(())
        }

        fn fixture(
            home: &tempfile::TempDir,
            account: AccountConfig,
        ) -> anyhow::Result<(ConfigRuntime, Arc<MemoryCredentialStore>, AccountId)> {
            let id = AccountId::new("catalog-credentials")?;
            let credentials = Arc::new(MemoryCredentialStore::default());
            if let Some(record) = &account.chatgpt_credentials {
                credentials.save_strict(id.as_str(), &serde_json::to_string(record)?)?;
            }
            let paths = ConfigPaths::from_config_dir(home.path());
            let mut config = StudioConfig::default_config()?;
            config.models.accounts.insert(id.clone(), account);
            std::fs::write(
                paths.config_file(),
                crate::current_document::main::serialize_persisted_config(&config)?,
            )?;
            let environment = ConfigEnvironment::new(Arc::new(EmptyPorts), |_| Ok(()), Ok);
            let store =
                ConfigStore::with_shared_credentials(paths, credentials.clone(), environment);
            let runtime = ConfigRuntime::initialize_current_for_test(store, Arc::new(EmptyPorts))?;
            Ok((runtime, credentials, id))
        }

        fn begin(
            runtime: &ConfigRuntime,
            id: &AccountId,
            operation: &str,
        ) -> anyhow::Result<crate::catalog_probe::CatalogProbe> {
            runtime
                .begin_model_catalog_probe(
                    id.clone(),
                    runtime.model_catalog_generation(id)?,
                    operation.into(),
                )?
                .ok_or_else(|| anyhow::anyhow!("expected a catalog probe"))
        }

        struct EmptyPorts;

        impl AgentDefinitionCatalog for EmptyPorts {
            fn validate_startup_entries(&self) -> anyhow::Result<()> {
                Ok(())
            }
            fn child_ids(&self) -> pl_protocol::Result<BTreeSet<String>> {
                Ok(BTreeSet::new())
            }
            fn children(&self) -> pl_protocol::Result<Vec<BuiltinChildAgent>> {
                Ok(Vec::new())
            }
            fn child(&self, _: &str) -> pl_protocol::Result<Option<BuiltinChildAgent>> {
                Ok(None)
            }
            fn is_root_definition_id(&self, _: &str) -> bool {
                false
            }
        }

        impl ThreadModeRegistry for EmptyPorts {
            fn register_builtins(&self) -> anyhow::Result<()> {
                Ok(())
            }
            fn catalog(&self) -> ThreadModeCatalogSnapshot {
                ThreadModeCatalogSnapshot {
                    revision: 0,
                    modes: Vec::new(),
                }
            }
            fn descriptor(&self, _: &ThreadModeId) -> Option<ThreadModeDescriptor> {
                None
            }
            fn definition(&self, _: &ThreadModeId) -> Option<ThreadModeDefinition> {
                None
            }
            fn replace_user_modes(
                &self,
                _: &str,
                _: Vec<ThreadModeDefinition>,
            ) -> anyhow::Result<()> {
                Ok(())
            }
            fn remove_user_modes(&self, _: &str) -> anyhow::Result<()> {
                Ok(())
            }
            fn validate_document(
                &self,
                document: ThreadModeDocument,
            ) -> std::result::Result<ThreadModeDocument, Vec<ThreadModeValidationIssue>>
            {
                Ok(document)
            }
            fn validate_json(&self, _: &str) -> ThreadModeValidationResult {
                ThreadModeValidationResult {
                    document: None,
                    issues: Vec::new(),
                }
            }
        }
    }

    struct UnusedCredentialStorage;

    impl ChatGptCredentialStorage for UnusedCredentialStorage {
        fn load(&self) -> Result<ChatGptCredentialRecord, ChatGptAuthError> {
            Err(ChatGptAuthError::Storage)
        }
        fn persist(&self, _: &str, _: &ChatGptCredentialRecord) -> Result<(), ChatGptAuthError> {
            Err(ChatGptAuthError::Storage)
        }
    }

    fn observed(slug: &str) -> CatalogModel {
        let mut model = CatalogModel::compatible(slug);
        model
            .spec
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
        account
            .to_endpoint()?
            .validate_chatgpt_binding(&model.spec)?;
        Ok(())
    }

    #[test]
    fn probe_publishes_admission_only_after_validation_and_durable_cache_write()
    -> anyhow::Result<()> {
        let home = tempfile::tempdir()?;
        let id = AccountId::new("chatgpt-publication")?;
        let mut account = subscription_account(&home)?;
        let query = ModelCatalogQuery::for_account(&account)?;
        let identity = query.identity().to_owned();
        let cache_dir = home.path().join("catalog");
        let old = observed("previous-model");
        let new = observed("replacement-model");
        SuccessCache::new(&id, &query, None, vec![old.clone()], 1)
            .persist(&cache_dir, &id, &identity)?;
        account.set_chatgpt_catalog_overlay(&identity, vec![old.clone()])?;
        account.commit_chatgpt_catalog_overlay()?;
        let frozen = account.to_endpoint()?;
        let assert_old_admission = || {
            assert!(frozen.validate_chatgpt_binding(&old.spec).is_ok());
            assert!(frozen.validate_chatgpt_binding(&new.spec).is_err());
        };
        let mut current = StudioConfig::default_config()?;
        current.models.accounts.insert(id.clone(), account);
        let observation = Observation {
            identity: Some(identity.clone()),
            generation: 1,
            cancellation: Default::default(),
            cache: Some(SuccessCache::new(&id, &query, None, vec![new.clone()], 2)),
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
        assert!(frozen.validate_chatgpt_binding(&old.spec).is_err());
        assert!(frozen.validate_chatgpt_binding(&new.spec).is_ok());
        Ok(())
    }
}

//! Model selection, context validation and construction for Native resource installation.
use any_agent::{
    context::ContextContent,
    thread::{RuntimeModel, ThreadSnapshot},
};
use anyhow::{Context, Result};
use pl_model::{config::ResolvedModelRoute, runtime::ThreadModel};
use std::sync::Arc;

pub(crate) fn resolve_saved(
    snapshot: &ThreadSnapshot,
    config: &crate::StudioConfig,
) -> Result<ResolvedModelRoute> {
    if let Some((profile, _)) = super::model_route::saved_profile(snapshot)? {
        return resolve_saved_child(snapshot, config, &profile);
    }
    let selector = super::model_route::saved(snapshot)?
        .context("Thread has no frozen model route")?
        .route;
    require_enabled(config, &selector.model)?;
    let route = selector.resolve(config)?;
    super::delegation::validate_credential(&route)?;
    Ok(route)
}

fn require_enabled(
    config: &crate::StudioConfig,
    selector: &pl_model::config::ModelRouteConfig,
) -> Result<()> {
    if let Some(account) = config.models.accounts.get(&selector.account_id)
        && let Some(disabled) = account.current_selection_disabled(&selector.model_id)?
    {
        return Err(crate::studio::delegation::disabled_selection_error(disabled).into());
    }
    Ok(())
}

pub(crate) fn resolve_saved_child(
    snapshot: &ThreadSnapshot,
    config: &crate::StudioConfig,
    profile: &crate::AgentProfileSnapshot,
) -> Result<ResolvedModelRoute> {
    use super::evaluation_identity::EvaluationGroup;
    let selector = super::model_route::profile_route(profile)?;
    require_enabled(config, &selector)?;
    let route = super::delegation::resolve_child_route(config, profile)?;
    if let Some(frozen) = EvaluationGroup::saved(snapshot)? {
        anyhow::ensure!(
            EvaluationGroup::for_route(config, &route)?.as_ref() == Some(&frozen),
            "current child model binding does not match its frozen evaluation identity"
        );
    }
    Ok(route)
}

fn validate_media<'a>(
    content: impl IntoIterator<Item = (&'a ContextContent, bool, bool)>,
    route: &ResolvedModelRoute,
) -> Result<()> {
    use pl_model::attachment_delivery::{FileFacts, Phase, negotiate};
    let mut facts = Vec::new();
    for (content, historical, user) in content {
        let ContextContent::Media { payload } = content else {
            continue;
        };
        let (id, media_type, modality, bytes) =
            if let Some(snapshot) = pl_model::runtime::decode_attachment(payload)? {
                (
                    snapshot.reference.id().to_owned(),
                    snapshot.reference.media_type().to_owned(),
                    snapshot.modality,
                    Some(snapshot.reference.byte_len()),
                )
            } else if let Some(location) = pl_model::runtime::decode_location(payload)? {
                (location.id, location.media_type, location.modality, None)
            } else {
                anyhow::bail!("unrecognized attachment projection in saved model context");
            };
        // Only non-user images are omitted when the target cannot see them.
        if historical
            && !user
            && modality == crate::AttachmentModality::Image
            && !route
                .model
                .spec
                .capabilities
                .supports_input_modality(pl_model::model::ModelModality::Image)
        {
            continue;
        }
        facts.push(FileFacts {
            slot: facts.len(),
            source_id: id.into(),
            phase: if historical {
                Phase::Replay
            } else {
                Phase::FirstSend
            },
            modality,
            media_type: Some(media_type.into()),
            bytes,
            dimensions: None,
            has_safe_url: false,
            may_disclose_location: user,
            has_readable_location: user,
        });
    }
    let methods = pl_model::runtime::file_methods_from_route(route)?;
    negotiate(&facts, &methods, &[])
        .map_err(|error| {
            crate::PureError::ConfigError(format!("所选模型无法读取这些附件：{error}")).into()
        })
        .map(drop)
}

pub(crate) fn validate_context(
    snapshot: &ThreadSnapshot,
    route: &ResolvedModelRoute,
) -> Result<ThreadModel> {
    let history = snapshot.context.records.iter().flat_map(|record| {
        record.content.iter().map(move |content| {
            (
                content,
                true,
                matches!(
                    record.source,
                    any_agent::context::ContextSource::User
                        | any_agent::context::ContextSource::AgentMessage { .. }
                ),
            )
        })
    });
    let pending = snapshot
        .inputs
        .iter()
        .filter(|record| record.state == any_agent::thread::input::InputState::Pending)
        .flat_map(|record| &record.input.context);
    validate_media(
        history.chain(pending.map(|item| (item, false, true))),
        route,
    )?;
    let model = ThreadModel::new(
        pl_model::runtime::from_route(route)?,
        route.reasoning_config(),
    );
    if let Err(error) = model.validate_context_origin(&snapshot.context) {
        if !crate::context_preparation::contains_checkpoint(&snapshot.context) {
            return Err(error.into());
        }
        // Defer incompatible checkpoints to retained-history recovery before admission.
        snapshot.context.validate_complete()?;
    }
    Ok(model)
}

pub(crate) type ModelKey = pl_model::config::AccountModelKey;

pub(crate) fn model_dependency_key(snapshot: &ThreadSnapshot) -> Result<Option<ModelKey>> {
    let selected = if let Some((profile, _)) = super::model_route::saved_profile(snapshot)? {
        Some(super::model_route::profile_route(&profile)?)
    } else {
        super::model_route::saved(snapshot)?.map(|saved| saved.route.model)
    }
    .map(|route| ModelKey {
        account_id: route.account_id.to_string(),
        model_id: route.model_id,
    });
    Ok(selected)
}

/// Prepares matching provider and tools from one settings/catalog cut.
pub(crate) struct NativeModelConfiguration {
    pub route: ResolvedModelRoute,
    pub model: RuntimeModel,
    pub config: crate::StudioConfig,
    revision: u64,
    inputs: Vec<(tokio::sync::watch::Receiver<u64>, u64)>,
}

pub(crate) struct NativeBundleOwner<'a> {
    pub id: &'a str,
    pub session: &'a crate::session::SessionRuntime,
    pub factory: &'a super::StudioThreadFactory,
    pub config: &'a crate::config::ConfigRuntime,
    pub thread: &'a any_agent::thread::AgentHost,
    pub snapshot: &'a ThreadSnapshot,
    /// The authorization already captured by an event-driven catalog refresh.
    pub bot_tools_enabled: Option<bool>,
}

pub(crate) fn bundle_base(
    thread: &any_agent::thread::AgentHost,
    snapshot: &ThreadSnapshot,
) -> any_agent::thread::RuntimeBundleBase {
    let mut base = thread.runtime_bundle_base(snapshot);
    // Workflow tools resolve the frozen mode at invocation. Its per-turn ID can change
    // during catalog assembly without invalidating the registrations.
    base.extension_inputs = any_agent::thread::extensions::ExtensionInputs::capture(
        &snapshot.extensions,
        &[
            super::model_route::MODEL_ROUTE_EXTENSION,
            super::model_route::AGENT_PROFILE_EXTENSION,
            super::workspace_receipt::EXTENSION,
            super::delegation::EXTENSION,
        ],
    );
    base
}

impl NativeModelConfiguration {
    pub fn resolve(
        config_owner: &crate::config::ConfigRuntime,
        snapshot: &ThreadSnapshot,
        locations: Arc<dyn pl_model::files::LocationResolver>,
        thread_modes: &crate::mode::ThreadModeManager,
        instructions: Arc<crate::InstructionCatalog>,
        checkpoint_history: crate::context_preparation::CheckpointHistory,
        account_usage: &crate::studio::runtime::AccountUsageRuntime,
    ) -> Result<Self> {
        let mut inputs = vec![config_owner.subscribe_native_tools()?];
        if let Some(key) = model_dependency_key(snapshot)? {
            inputs.push(config_owner.subscribe_native_model(key, true)?);
        }
        let inputs = inputs
            .into_iter()
            .map(|mut updates| {
                let revision = *updates.borrow_and_update();
                (updates, revision)
            })
            .collect();
        let (config_snapshot, revision) = config_owner.native_snapshot()?;
        let route = resolve_saved(snapshot, &config_snapshot.config)?;
        let quota_observation =
            config_snapshot
                .usage_query_revision(&route.account_id)
                .map(
                    |query_revision| crate::agent_host::quota::NativeQuotaObservation {
                        account_usage: account_usage.clone(),
                        query_revision,
                    },
                );
        let model = crate::agent_host::configured_model(
            &route,
            Some(thread_modes.clone()),
            Some(locations),
            instructions,
            Some(config_owner),
            checkpoint_history,
            quota_observation,
        )?;
        Ok(Self {
            route,
            model,
            config: config_snapshot.config,
            revision,
            inputs,
        })
    }

    pub fn is_installed(&self, state: &ThreadSnapshot) -> bool {
        state.model_available
            && state.runtime_bundle.model_identity.as_deref() == Some(self.model.identity())
    }

    pub fn desired(&self) -> String {
        format!("{}:{}", self.revision, self.model.identity())
    }

    pub async fn prepare_bundle(
        self,
        owner: NativeBundleOwner<'_>,
        cancellation: tokio_util::sync::CancellationToken,
        desired: Arc<str>,
        is_current: impl Fn() -> bool + Send + Sync + 'static,
    ) -> Result<any_agent::thread::RuntimeBundle> {
        use any_agent::thread::{RuntimeBinding, RuntimeBundle, RuntimeTools};

        let NativeBundleOwner {
            id,
            session,
            factory,
            config: config_owner,
            thread,
            snapshot,
            bot_tools_enabled,
        } = owner;
        // Freeze exposure and resolve every fallible control input before physical allocation.
        let profiles = config_owner.agent_profiles_snapshot()?;
        let child = snapshot
            .extensions
            .contains_key(super::model_route::AGENT_PROFILE_EXTENSION);
        let controls = if child {
            session.child_session_tools_for_thread(id, thread)?
        } else {
            let selection = super::delegation::saved(snapshot)?
                .context("Thread has no frozen delegation selection")?;
            session.agent_control_tools_for_thread(id, thread, &profiles, selection)?
        };
        let (tools, ssh_executor, binding) = factory
            .refresh_thread_tools(
                id,
                snapshot,
                &self.config,
                &self.route,
                bot_tools_enabled,
                cancellation.clone(),
            )
            .await?;
        let facts = super::StudioThreadFactory::bundle_facts(&binding, snapshot);
        let registrations = tools
            .into_registrations()
            .into_iter()
            .chain(controls)
            .filter_map(|registration| binding.guard_registration(registration))
            .collect();
        let config_owner = config_owner.clone();
        let wait_for_model_before_input = !self.is_installed(snapshot);
        let inputs = self.inputs;
        let profile_revision = profiles.revision;
        let workspace_endpoint = binding
            .remote
            .as_ref()
            .map(|remote| remote.execution.executor().clone());
        let workspace_unavailable = binding.workspace_unavailable;
        let workspace_lifetime = binding.lifetime.clone();
        let workspace_authorization = binding.workspace_authorization.clone();
        let desired = match &workspace_endpoint {
            Some(executor) => {
                let facts = serde_json::to_value(&binding.execution_facts)?;
                let facts_hash = crate::hash::canonical_json_hash(&facts);
                format!(
                    "{desired}:ssh:{}:{workspace_unavailable}:{facts_hash}",
                    executor.id()
                )
                .into()
            }
            None => desired,
        };
        Ok(RuntimeBundle {
            base: bundle_base(thread, snapshot),
            desired,
            model: Some(self.model),
            require_idle: false,
            wait_for_model_before_input,
            // Project history at the request boundary, not when opening the model.
            model_context_revision: None,
            tools: Some(RuntimeTools {
                registrations,
                binding: RuntimeBinding::new(binding),
                facts,
            }),
            application: None,
            is_current: Arc::new(move || {
                !cancellation.is_cancelled()
                    && ssh_executor.as_ref().is_none_or(|cut| cut.is_current())
                    && (workspace_unavailable
                        || (!workspace_lifetime.target_invalidated()
                            && workspace_authorization.is_active()
                            && workspace_endpoint
                                .as_ref()
                                .is_none_or(|executor| !executor.is_closed())))
                    && inputs
                        .iter()
                        .all(|(source, revision)| *source.borrow() == *revision)
                    && (child
                        || config_owner
                            .agent_profiles_snapshot()
                            .is_ok_and(|current| current.revision == profile_revision))
                    && is_current()
            }),
        })
    }
}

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
        let selector = super::model_route::profile_route(&profile)?;
        require_enabled(config, &selector)?;
        let route = super::delegation::resolve_child_route(config, &profile)?;
        if let Some(frozen) = super::evaluation_identity::EvaluationGroup::saved(snapshot)? {
            anyhow::ensure!(
                super::evaluation_identity::EvaluationGroup::for_route(config, &route)?.as_ref()
                    == Some(&frozen),
                "current child model binding does not match its frozen evaluation identity"
            );
        }
        return Ok(route);
    }
    let selector = super::model_route::saved(snapshot)?
        .context("Thread has no frozen model route")?
        .route;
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
    content: impl IntoIterator<Item = &'a ContextContent>,
    route: &ResolvedModelRoute,
) -> Result<()> {
    use pl_model::attachment_delivery::{FileFacts, Phase, negotiate};
    #[derive(serde::Deserialize)]
    #[serde(rename_all = "camelCase", deny_unknown_fields)]
    struct LocationIdentity {
        id: String,
        media_type: String,
        modality: crate::AttachmentModality,
    }
    let mut facts = Vec::new();
    for content in content {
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
            } else if payload.format() == "pl.model.attachment.location" && payload.version() == 1 {
                // This is the private identity format emitted by Wave 1A's location_attachment_content.
                let location: LocationIdentity = serde_json::from_str(payload.content())?;
                (location.id, location.media_type, location.modality, None)
            } else {
                anyhow::bail!("unrecognized attachment projection in saved model context");
            };
        facts.push(FileFacts {
            slot: facts.len(),
            source_id: id.into(),
            phase: Phase::Replay,
            modality,
            media_type: Some(media_type.into()),
            bytes,
            dimensions: None,
            has_safe_url: false,
            may_disclose_location: true,
            has_readable_location: true,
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
    let history = snapshot
        .context
        .records
        .iter()
        .flat_map(|record| &record.content);
    let pending = snapshot
        .inputs
        .iter()
        .filter(|record| record.state == any_agent::thread::input::InputState::Pending)
        .flat_map(|record| &record.input.context);
    validate_media(history.chain(pending), route)?;
    let model = ThreadModel::new(
        pl_model::runtime::from_route(route)?,
        route.reasoning_config(),
    );
    model.validate_context_origin(&snapshot.context)?;
    Ok(model)
}

pub(crate) type ModelKey = pl_model::config::AccountModelKey;

pub(crate) fn model_dependency_keys(snapshot: &ThreadSnapshot) -> Result<[Option<ModelKey>; 2]> {
    let selected = if let Some((profile, _)) = super::model_route::saved_profile(snapshot)? {
        Some(super::model_route::profile_route(&profile)?)
    } else {
        super::model_route::saved(snapshot)?.map(|saved| saved.route.model)
    }
    .map(|route| ModelKey {
        account_id: route.account_id.to_string(),
        model_id: route.model_id,
    });
    let source = crate::context_preparation::replay_model_key(snapshot)
        .filter(|source| Some(source) != selected.as_ref());
    Ok([selected, source])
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
    base.extension_inputs = any_agent::thread::extensions::ExtensionInputs::capture(
        &snapshot.extensions,
        &[
            "studio.mode",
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
    ) -> Result<Self> {
        let mut inputs = vec![config_owner.subscribe_native_tools()?];
        for (index, key) in model_dependency_keys(snapshot)?.into_iter().enumerate() {
            if let Some(key) = key {
                inputs.push(config_owner.subscribe_native_model(key, index == 0)?);
            }
        }
        let inputs = inputs
            .into_iter()
            .map(|mut updates| {
                let revision = *updates.borrow_and_update();
                (updates, revision)
            })
            .collect();
        let (config, revision) = config_owner.native_configuration()?;
        let route = resolve_saved(snapshot, &config)?;
        let model = crate::agent_host::configured_model(
            &route,
            &config,
            Some(thread_modes.clone()),
            Some(locations),
            instructions,
            Some(config_owner),
        )?;
        Ok(Self {
            route,
            model,
            config,
            revision,
            inputs,
        })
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
        let inputs = self.inputs;
        let replay = crate::context_preparation::replay_model_key(snapshot);
        let context_revision = snapshot.context.revision;
        let compaction_receipt = snapshot
            .extensions
            .get(crate::context_preparation::LATEST_RECEIPT)
            .map(|receipt| receipt.revision);
        let observation = thread.clone();
        let profile_revision = profiles.revision;
        let wait_for_model_before_input = snapshot.runtime_bundle.model_identity.as_deref()
            != Some(self.model.identity())
            || !snapshot.model_available;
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
            // Validate replay in the turn's context preparation, after any old turn settles.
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
                    && {
                        let current = observation.snapshot();
                        let receipt = current
                            .extensions
                            .get(crate::context_preparation::LATEST_RECEIPT)
                            .map(|receipt| receipt.revision);
                        (current.context.revision == context_revision
                            && receipt == compaction_receipt)
                            || crate::context_preparation::replay_model_key(&current) == replay
                    }
                    && (child
                        || config_owner
                            .agent_profiles_snapshot()
                            .is_ok_and(|current| current.revision == profile_revision))
                    && is_current()
            }),
        })
    }
}

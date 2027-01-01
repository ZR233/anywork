//! Builds a native model and its context preparation policy from the same route.

use any_agent::{model::ModelFactory, thread::RuntimeModel};
use anyhow::Result;
use pl_model::{config::ResolvedModelRoute, runtime::ThreadModel};

pub(crate) fn configured_model(
    route: &ResolvedModelRoute,
    modes: Option<crate::mode::ThreadModeManager>,
    locations: Option<std::sync::Arc<dyn pl_model::files::LocationResolver>>,
    instructions: std::sync::Arc<crate::instruction::InstructionCatalog>,
    config_owner: Option<&crate::config::ConfigRuntime>,
    checkpoint_history: crate::context_preparation::CheckpointHistory,
    quota_observation: Option<super::quota::NativeQuotaObservation>,
) -> Result<RuntimeModel> {
    let key = model_identity(route);
    let runtime = match config_owner {
        Some(owner) => owner.bind_model_route(route)?,
        None => pl_model::runtime::from_route(route)?,
    };
    let runtime = match locations {
        Some(locations) => runtime.with_location_resolver(locations),
        None => runtime,
    };
    let runtime = match quota_observation {
        Some(observation) => runtime.with_request_observer(std::sync::Arc::new(
            super::quota::AccountUsageObserver::new(
                observation,
                route.endpoint.protocol.clone(),
                route.account_id.to_string(),
                route.model.spec.metadata.model_id.clone(),
            ),
        )),
        None => runtime,
    };
    let model = ThreadModel::new(runtime, route.reasoning_config());
    Ok(RuntimeModel::new(
        key,
        ModelFactory::new(model.clone()),
        Some(crate::context_preparation::preparer_with_history(
            route,
            model,
            modes,
            instructions,
            checkpoint_history,
        )),
    ))
}

pub(crate) fn model_identity(route: &ResolvedModelRoute) -> String {
    // The key has the existing model-binding identity domain. It never enters model context/logs.
    let mut identity = serde_json::json!({
        "account": route.account_id, "endpoint": route.endpoint, "model": route.model.spec,
        "effort": route.effort, "billingContext": route.billing_context, "contextPolicy": route.context,
        "explicitReference": route.model.rates.explicit_reference, "remoteCompactionPolicy": route.remote_compaction_policy,
    });
    if let Some(timeout) = route.response_idle_timeout {
        identity["responseIdleTimeout"] = serde_json::json!(timeout.as_secs());
    }
    if let Some(service_tier) = &route.service_tier {
        identity["serviceTier"] = serde_json::Value::String(service_tier.clone());
    }
    crate::hash::canonical_json_hash(&identity)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn catalog_refresh_only_rebinds_a_model_when_its_effective_settings_change() -> Result<()> {
        let config = crate::config::StudioConfig::default_config()?;
        let mut route = config.models.resolve_route(
            crate::config::root_agent_route_id(),
            &config.mode_model_routes[&crate::mode::ThreadModeId::auto()],
        )?;
        let initial = model_identity(&route);
        route.model.observation = Some(Default::default());
        route.model.extensions.insert("priority".into(), 123.into());
        assert_eq!(model_identity(&route), initial);
        route.model.spec.metadata.instructions.push_str("more");
        assert_ne!(model_identity(&route), initial);
        Ok(())
    }

    #[test]
    fn explicit_300_second_timeout_is_distinct_from_the_two_phase_defaults() -> Result<()> {
        let config = crate::config::StudioConfig::default_config()?;
        let mut route = config.models.resolve_route(
            crate::config::root_agent_route_id(),
            &config.mode_model_routes[&crate::mode::ThreadModeId::auto()],
        )?;
        route.response_idle_timeout = None;
        let defaults = model_identity(&route);
        route.response_idle_timeout = Some(std::time::Duration::from_secs(300));
        assert_ne!(model_identity(&route), defaults);
        route.response_idle_timeout = None;
        assert_eq!(model_identity(&route), defaults);
        Ok(())
    }
}

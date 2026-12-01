//! Builds a native model and its context preparation policy from the same route.

use any_agent::{model::ModelFactory, thread::RuntimeModel};
use anyhow::Result;
use pl_model::{config::ResolvedModelRoute, runtime::ThreadModel};

pub(crate) fn configured_model(
    route: &ResolvedModelRoute,
    config: &crate::StudioConfig,
    modes: Option<crate::mode::ThreadModeManager>,
    hosted: Vec<pl_model::runtime::HostedTool>,
) -> Result<RuntimeModel> {
    // The key has the existing model-binding identity domain. It never enters model context/logs.
    let mut identity = serde_json::json!({
        "account": route.account_id, "endpoint": route.endpoint, "model": route.model.base.slug,
        "effort": route.effort, "pricing": route.pricing_mode, "contextPolicy": route.context,
        "modelDefinition": route.model, "compaction": config.runtime.openai_compaction_mode,
        "hosted": hosted.iter().map(|tool| match tool {
            pl_model::runtime::HostedTool::WebSearch(options) => crate::ToolSpec::WebSearch { options: options.clone() },
            pl_model::runtime::HostedTool::ProgrammaticToolCalling => crate::ToolSpec::ProgrammaticToolCalling,
        }).collect::<Vec<_>>(),
    });
    if let Some(service_tier) = &route.service_tier {
        identity["serviceTier"] = serde_json::Value::String(service_tier.clone());
    }
    let key = crate::hash::canonical_json_hash(&identity);
    let model = ThreadModel::new(
        pl_model::runtime::from_route(route)?,
        route.reasoning_config(),
    )
    .with_hosted_tools(hosted);
    Ok(RuntimeModel::new(
        key,
        ModelFactory::new(model.clone()),
        Some(crate::context_preparation::preparer(
            route,
            model,
            config.runtime.openai_compaction_mode,
            modes,
            &config.models,
        )),
    ))
}

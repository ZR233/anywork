//! 旧版目录只在此处解码。原始配置与历史观测使用不同的信任边界。
use anyhow::{Context, Result, ensure};
use pl_model::{
    config::AccountModelConfig,
    model::{CatalogModel, ProtocolModel},
    protocol::WireApi,
};
use serde_json::{Map, Value, json};

#[cfg(feature = "config-document-migration")]
pub(super) fn upgrade_account(account: &mut Value) -> Result<()> {
    let fields = account.as_object_mut().context("invalid legacy account")?;
    let enabled = fields.remove("model_enabled_overrides");
    let mut old = fields.remove("catalog").context("missing legacy catalog")?;
    let mut catalog = Map::new();
    if let Some(id) = old.get("catalog") {
        catalog.insert("bundled".into(), id.clone());
    }
    let mut models = Map::new();
    for key in ["models", "additional_models"] {
        if let Some(items) = old.get_mut(key).and_then(Value::as_array_mut) {
            for item in items {
                ensure!(
                    item.pointer("/extra/standard_tariffs").is_none()
                        && item.pointer("/extra/standard_tariff").is_none(),
                    "official tariffs cannot be set in account configuration"
                );
                let source = item
                    .pointer("/extra/account_pricing_source")
                    .cloned()
                    .map(serde_json::from_value::<pl_model::model::TariffSource>)
                    .transpose()?;
                let (id, mut config) = declaration(item.take())?;
                config.pricing_source = source.filter(|s| {
                    s.kind == pl_model::model::TariffSourceKind::AccountConfiguration
                        && config.pricing.is_some()
                });
                ensure!(
                    models
                        .insert(id.clone(), serde_json::to_value(config)?)
                        .is_none(),
                    "duplicate legacy model {id}"
                );
            }
        }
    }
    for (source, key) in [
        (enabled.as_ref(), "enabled"),
        (old.get("auto_compact_overrides"), "auto_compact_limit"),
        (old.get("connection_overrides"), "connection"),
    ] {
        if let Some(map) = source.and_then(Value::as_object) {
            for (id, v) in map {
                models.entry(id.clone()).or_insert_with(|| json!({}))[key] = v.clone();
            }
        }
    }
    if !models.is_empty() {
        catalog.insert("models".into(), Value::Object(models));
    }
    fields.insert("catalog".into(), Value::Object(catalog));
    Ok(())
}

fn declaration(mut old: Value) -> Result<(String, AccountModelConfig)> {
    let mut patch = json!({"manual":true});
    let old = old.as_object_mut().context("expected model declaration")?;
    let mut base = old.remove("base").context("missing model base")?;
    let base = base.as_object_mut().context("expected model base")?;
    base.remove("use_responses_lite");
    let id = base
        .remove("slug")
        .and_then(|v| v.as_str().map(String::from))
        .context("missing model slug")?;
    if let Some(price) = old.remove("reference_usd_per_mtok") {
        patch["reference_usd_per_mtok"] = price;
    }
    for key in [
        "display_name",
        "description",
        "context_window",
        "max_context_window",
        "auto_compact_token_limit",
        "supports_parallel_tool_calls",
        "truncation_policy",
    ] {
        if let Some(value) = base.remove(key) {
            patch[key] = value;
        }
    }
    if let Some(messages) = base
        .get_mut("model_messages")
        .and_then(Value::as_object_mut)
    {
        if let Some(text) = messages.remove("instructions_template") {
            patch["instructions"] = text;
        }
        if messages.is_empty() {
            base.remove("model_messages");
        }
    }
    let mut extra = old.remove("extra").unwrap_or_else(|| json!({}));
    let extra = extra.as_object_mut().context("invalid model extras")?;
    for key in [
        "max_output_tokens",
        "default_temperature",
        "parameters",
        "pricing",
    ] {
        if let Some(v) = extra.remove(key) {
            patch[key] = v;
        }
    }
    let mut interleaved = None;
    if let Some(mut caps) = extra.remove("capabilities") {
        if let Some(map) = caps.as_object_mut() {
            interleaved = map.remove("interleaved");
            for (key, name) in [
                ("prompt_cache", "prompt_cache"),
                ("nativeContextFamily", "native_context_family"),
                (
                    "instructionSnapshotOverrides",
                    "instruction_snapshot_overrides",
                ),
            ] {
                if let Some(value) = map.remove(key) {
                    patch[name] = value;
                }
            }
        }
        patch["capabilities"] = caps;
    }
    if let Some(value) = base.get("input_modalities").and_then(Value::as_array) {
        patch["input_modalities"] = Value::Array(
            value
                .iter()
                .filter(|v| {
                    serde_json::from_value::<pl_model::model::ModelModality>((*v).clone()).is_ok()
                })
                .cloned()
                .collect(),
        );
    }
    if base.contains_key("web_search_tool_type")
        && patch.pointer("/capabilities/web_search").is_none()
    {
        patch["capabilities"]["web_search"] = true.into();
    }
    let binding = extra.remove("binding").unwrap_or(Value::Null);
    if let Some(api) = binding.pointer("/transport/protocol") {
        let api: WireApi = serde_json::from_value(api.clone())?;
        patch["protocol"] = serde_json::to_value(ProtocolModel::for_api(api))?;
    }
    if let Some(transport) = binding.get("transport") {
        for key in ["supported_connection_modes", "default_connection_mode"] {
            if let Some(value) = transport.get(key) {
                patch[key] = value.clone();
            }
        }
    }
    if let Some(request) = binding.get("request").and_then(Value::as_object) {
        for (key, v) in request {
            if key == "protocol"
                && let Some(expected) = patch.pointer("/protocol/api")
                && let Some(api) = v.get("api")
            {
                ensure!(expected == api, "inconsistent legacy protocol for {id}");
            }
            patch[key] = v.clone();
        }
    }
    if let Some(value) = interleaved {
        if patch.get("protocol").is_none() {
            patch["protocol"] = json!({"api":"chatCompletions","includeUsage":true});
        }
        if patch.pointer("/protocol/api") == Some(&json!("chatCompletions")) {
            patch["protocol"]["interleaved"] = value;
        } else {
            base.insert("interleaved".into(), value);
        }
    }
    for (key, name) in [
        ("default_verbosity", "defaultVerbosity"),
        ("support_verbosity", "supportVerbosity"),
        ("default_reasoning_summary", "defaultReasoningSummary"),
    ] {
        if patch.pointer("/protocol/api") == Some(&json!("responses"))
            && let Some(v) = base.remove(key)
        {
            patch["protocol"][name] = v;
        }
    }
    if let Some(levels) = base
        .remove("supported_reasoning_levels")
        .filter(|v| !v.is_null())
    {
        let mut candidates = Vec::new();
        for level in levels
            .as_array()
            .context("expected list of reasoning levels")?
        {
            let effort = level
                .get("effort")
                .unwrap_or(level)
                .as_str()
                .context("missing effort value")?;
            candidates.push(effort.to_owned());
        }
        if !candidates.is_empty() {
            let mut parameter = json!({"name":"effort","candidates":candidates});
            for (k, v) in [
                ("default", base.remove("default_reasoning_level")),
                ("label", extra.remove("effort_label")),
                ("wire", extra.remove("effort_wire")),
            ] {
                if let Some(value) = v {
                    parameter[k] = value;
                }
            }
            if patch.get("parameters").is_none() {
                patch["parameters"] = json!([]);
            }
            patch["parameters"]
                .as_array_mut()
                .context("expected parameters")?
                .insert(0, parameter);
            if patch.pointer("/capabilities/reasoning").is_none() {
                patch["capabilities"]["reasoning"] = true.into();
            }
        }
    }
    if !base.is_empty() {
        patch["extensions"] = Value::Object(std::mem::take(base));
    }
    Ok((id, serde_json::from_value(patch)?))
}

pub(super) fn upgrade_cached(mut old: Value) -> Result<Value> {
    for path in ["/observation/fields", "/observation/budgets"] {
        if let Some(fields) = old.pointer_mut(path).and_then(Value::as_object_mut) {
            fields.remove("interleaved");
            fields.remove("baseInstructions");
        }
    }
    let observation = old
        .get_mut("observation")
        .map(Value::take)
        .map(serde_json::from_value)
        .transpose()?
        .flatten();
    let source: Option<pl_model::model::TariffSource> = old
        .pointer("/extra/account_pricing_source")
        .cloned()
        .map(serde_json::from_value)
        .transpose()?
        .flatten();
    let (id, mut config) = declaration(old)?;
    config.instructions = None;
    let mut model = CatalogModel::compatible(&id);
    let source = source.filter(|s| s.kind == pl_model::model::TariffSourceKind::ProviderDiscovery);
    if source.is_none() {
        config.pricing = None;
    }
    if let Some(parameters) = &config.parameters {
        model.spec.parameters.extend(
            parameters
                .iter()
                .filter(|p| p.name == "service_tier")
                .cloned(),
        );
    }
    config.apply(
        &mut model,
        pl_model::protocol::discovery::DiscoveryPolicy::COMPATIBLE,
    )?;
    model.rates.account_pricing_source = source;
    model.observation = observation;
    Ok(serde_json::to_value(model)?)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn historical_cache_discards_private_fields_and_restores_effort_mapping() -> Result<()> {
        let old = json!({
            "base":{"slug":"proxy","model_messages":{"instructions_template":"not trusted","hint":1},
                    "supported_reasoning_levels":[{"effort":"Ultra-vNext"}]},
            "extra":{"standard_tariffs":[{}]},
            "observation":{"fields":{"baseInstructions":6,"interleaved":6,"parameters":7}}
        });
        let model: CatalogModel = serde_json::from_value(upgrade_cached(old)?)?;
        model.validate()?;
        assert_eq!(model.extensions["model_messages"], json!({"hint":1}));
        assert!(model.spec.metadata.instructions.is_empty());
        assert!(model.rates.standard_tariffs.is_empty());
        assert_eq!(model.default_effort().as_deref(), Some("Ultra-vNext"));
        assert_eq!(model.observation.unwrap().latest_order(), 7);
        Ok(())
    }
}

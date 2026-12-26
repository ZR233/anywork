//! 账号内的解析规则。每个型号仅处理一次，观测顺序只用于处理相互约束的预算。
use super::AgentModelConfig;
use crate::model::{CatalogModel, ModelMetadataField::*, observation};
use pl_protocol::Result;

impl AgentModelConfig {
    pub fn reconcile_model_catalog(&mut self) -> Result<()> {
        for account in self.accounts.values_mut() {
            account.clear_resolved_catalog();
            let entries = account.catalog_with_defaults(crate::protocol::builtin_protocols())?;
            if !account.uses_chatgpt_subscription() {
                account.set_resolved_catalog(entries);
            }
        }
        Ok(())
    }
}

pub(super) fn resolve_observation(model: &mut CatalogModel, local: Option<&CatalogModel>) {
    model.spec.metadata.display_name = observation::resolve_display_name(model, local);
    // 只从账号所绑定的精确条目取得标准资料。
    model.rates.identity = local.and_then(|m| m.rates.identity.clone());
    model.rates.explicit_reference = false;
    model.rates.standard_tariffs = local
        .map(|m| m.rates.standard_tariffs.clone())
        .unwrap_or_default();
    let Some(local) = local else { return };
    model
        .spec
        .metadata
        .instructions
        .clone_from(&local.spec.metadata.instructions);
    let Some(obs) = model.observation.clone() else {
        return;
    };
    for &field in observation::SHARED_FIELDS {
        if matches!(field, DisplayName | ServiceTiers) || obs.fields.contains_key(&field) {
            continue;
        }
        observation::apply_field(model, local, field);
    }
    if !obs.fields.contains_key(&Input) && model.spec.binding.api() == local.spec.binding.api() {
        model
            .spec
            .binding
            .request
            .media
            .clone_from(&local.spec.binding.request.media);
    }
    if let Some(value) = obs.budgets.get(&ContextWindow) {
        model.spec.metadata.context_window = *value;
    }
    if let Some(value) = obs.budgets.get(&MaxContextWindow) {
        model.spec.metadata.max_context_window = *value;
    }
    let m = &mut model.spec.metadata;
    if let (Some(current), Some(max)) = (m.context_window, m.max_context_window)
        && current > max
    {
        if obs.fields.get(&ContextWindow) > obs.fields.get(&MaxContextWindow) {
            m.max_context_window = Some(current);
        } else {
            m.context_window = Some(max);
        }
    }
    if !model.spec.capabilities.reasoning
        && obs.fields.get(&Reasoning) >= obs.fields.get(&Parameters)
    {
        model.spec.parameters.retain(|p| p.name != "effort");
    }
    for p in &mut model.spec.parameters {
        if let Some(default) = obs.parameter_defaults.get(&p.name) {
            p.default = default.value.clone().filter(|v| p.candidates.contains(v));
        }
    }
}

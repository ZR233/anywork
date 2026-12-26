//! 账号模型的稀疏配置。目录键是唯一的型号标识，未填写的字段随来源更新。
use super::ModelCatalogId;
use crate::{
    Result,
    model::{pricing::ModelPriceQuote, *},
    protocol::{ConnectionMode, WireApi},
};
use pl_model_wire::discovery::{Capabilities, DiscoveryPolicy, Record, Tools, apply_capabilities};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

/// 选模时用于比较的美元基础单价，单位为每百万 token。沿用详情的精确十进制字符串。
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ModelUsdRates {
    #[serde(with = "decimal_string")]
    #[schemars(with = "String")]
    pub input: Decimal,
    #[serde(with = "decimal_string")]
    #[schemars(with = "String")]
    pub output: Decimal,
    #[serde(
        default,
        with = "decimal_string::option",
        skip_serializing_if = "Option::is_none"
    )]
    #[schemars(with = "Option<String>")]
    pub cache_read: Option<Decimal>,
    #[serde(
        default,
        with = "decimal_string::option",
        skip_serializing_if = "Option::is_none"
    )]
    #[schemars(with = "Option<String>")]
    pub cache_write: Option<Decimal>,
}

impl From<ModelPriceQuote> for ModelUsdRates {
    fn from(quote: ModelPriceQuote) -> Self {
        Self {
            input: quote.rates.input_per_mtok,
            output: quote.rates.output_per_mtok,
            cache_read: quote.rates.cache_read_per_mtok,
            cache_write: quote.rates.cache_write_per_mtok,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ModelReference {
    pub catalog: ModelCatalogId,
    pub model_id: String,
}

#[derive(Debug, Default, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct AccountModelConfig {
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub manual: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reference: Option<ModelReference>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub enabled: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub connection: Option<ConnectionMode>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub auto_compact_limit: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub pricing: Option<ModelPricing>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub pricing_source: Option<TariffSource>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reference_usd_per_mtok: Option<ModelUsdRates>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub display_name: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub context_window: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub max_context_window: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub auto_compact_token_limit: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub truncation_policy: Option<TruncationPolicy>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub instructions: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub supports_parallel_tool_calls: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub max_output_tokens: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub default_temperature: Option<f32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub parameters: Option<Vec<ModelParameter>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub capabilities: Option<Capabilities>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub input_modalities: Option<Vec<ModelModality>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub prompt_cache: Option<PromptCacheModelCapabilities>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub instruction_snapshot_overrides: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub native_context_family: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub protocol: Option<ProtocolModel>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub supported_connection_modes: Option<Vec<ConnectionMode>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub default_connection_mode: Option<ConnectionMode>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub api_model: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub headers: Option<std::collections::HashMap<String, String>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub body: Option<serde_json::Map<String, serde_json::Value>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub media: Option<Vec<ModelMediaInputProfile>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub media_mix_policy: Option<MediaMixPolicy>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub extensions: Option<serde_json::Map<String, serde_json::Value>>,
}

impl From<CatalogModel> for AccountModelConfig {
    fn from(model: CatalogModel) -> Self {
        let spec = model.spec;
        let m = spec.metadata;
        let c = spec.capabilities;
        let binding_changed = spec.binding != ModelBinding::default();
        let has_capabilities = c != ModelCapabilities::default();
        let request = spec.binding.request;
        Self {
            manual: true,
            display_name: (!m.display_name.is_empty()).then_some(m.display_name),
            description: m.description,
            context_window: m.context_window,
            max_context_window: m.max_context_window,
            auto_compact_token_limit: m.auto_compact_token_limit,
            truncation_policy: (m.truncation_policy != Default::default())
                .then_some(m.truncation_policy),
            instructions: (!m.instructions.is_empty()).then_some(m.instructions),
            supports_parallel_tool_calls: m.supports_parallel_tool_calls,
            max_output_tokens: spec.max_output_tokens,
            default_temperature: spec.default_temperature,
            parameters: (!spec.parameters.is_empty()).then_some(spec.parameters),
            capabilities: has_capabilities.then_some(Capabilities {
                input: Some(c.input),
                output: Some(c.output),
                streaming: Some(c.streaming),
                temperature: Some(c.temperature),
                reasoning: Some(c.reasoning),
                web_search: Some(c.web_search),
                tools: Some(Tools {
                    function_calling: Some(c.tools.function_calling),
                    custom_tools: Some(c.tools.custom_tools),
                    freeform_tools: Some(c.tools.freeform_tools),
                    programmatic_tool_calling: Some(c.tools.programmatic_tool_calling),
                    parallel_tool_calls: None,
                }),
            }),
            prompt_cache: (c.prompt_cache != Default::default()).then_some(c.prompt_cache),
            instruction_snapshot_overrides: c.instruction_snapshot_overrides.then_some(true),
            native_context_family: c.native_context_family,
            protocol: binding_changed.then_some(request.protocol),
            api_model: request.api_model,
            headers: (!request.headers.is_empty()).then_some(request.headers),
            body: (!request.body.is_empty()).then_some(request.body),
            media: binding_changed.then_some(request.media),
            media_mix_policy: binding_changed.then_some(request.media_mix_policy),
            supported_connection_modes: binding_changed
                .then_some(spec.binding.supported_connection_modes),
            default_connection_mode: binding_changed
                .then_some(spec.binding.default_connection_mode),
            pricing_source: model.rates.account_pricing_source.filter(|s| {
                s.kind == TariffSourceKind::AccountConfiguration
                    && model.rates.pricing != ModelPricing::Unknown
            }),
            pricing: (model.rates.pricing != ModelPricing::default())
                .then_some(model.rates.pricing),
            extensions: (!model.extensions.is_empty()).then_some(model.extensions),
            ..Default::default()
        }
    }
}

impl AccountModelConfig {
    pub(crate) fn validate(&self) -> Result<()> {
        if self.pricing_source.as_ref().is_some_and(|s| {
            s.kind != TariffSourceKind::AccountConfiguration || self.pricing.is_none()
        }) {
            return Err(crate::PureError::ConfigError(
                "account pricing source requires an account price".into(),
            ));
        }
        if let Some(price) = &self.pricing {
            price
                .validate()
                .map_err(|e| crate::PureError::ConfigError(e.to_string()))?;
        }
        if let Some(rates) = self.reference_usd_per_mtok
            && [
                Some(rates.input),
                Some(rates.output),
                rates.cache_read,
                rates.cache_write,
            ]
            .into_iter()
            .flatten()
            .any(|v| v < Decimal::ZERO)
        {
            return Err(crate::PureError::ConfigError(
                "negative model reference price".into(),
            ));
        }
        Ok(())
    }
    pub fn apply(&self, model: &mut CatalogModel, policy: DiscoveryPolicy) -> Result<()> {
        self.validate()?;
        let spec = &mut model.spec;
        let m = &mut spec.metadata;
        if self.description.is_some() {
            m.description.clone_from(&self.description);
        }
        if self.context_window.is_some() {
            m.context_window.clone_from(&self.context_window);
        }
        if self.max_context_window.is_some() {
            m.max_context_window.clone_from(&self.max_context_window);
        }
        if self.auto_compact_token_limit.is_some() {
            m.auto_compact_token_limit
                .clone_from(&self.auto_compact_token_limit);
        }
        if self.supports_parallel_tool_calls.is_some() {
            m.supports_parallel_tool_calls
                .clone_from(&self.supports_parallel_tool_calls);
        }
        if let Some(v) = &self.instructions {
            m.instructions.clone_from(v);
        }
        if let Some(v) = &self.display_name {
            m.display_name.clone_from(v);
        }
        if let Some(v) = &self.truncation_policy {
            m.truncation_policy.clone_from(v);
        }
        if self.max_output_tokens.is_some() {
            spec.max_output_tokens.clone_from(&self.max_output_tokens);
        }
        if self.default_temperature.is_some() {
            spec.default_temperature
                .clone_from(&self.default_temperature);
        }
        if let Some(v) = &self.prompt_cache {
            spec.capabilities.prompt_cache.clone_from(v);
        }
        if let Some(v) = &self.instruction_snapshot_overrides {
            spec.capabilities
                .instruction_snapshot_overrides
                .clone_from(v);
        }
        if self.native_context_family.is_some() {
            spec.capabilities
                .native_context_family
                .clone_from(&self.native_context_family);
        }
        if self.max_context_window.is_some()
            && self.context_window.is_none()
            && let (Some(current), Some(max)) = (m.context_window, m.max_context_window)
        {
            m.context_window = Some(current.min(max));
        }
        let binding = &mut spec.binding;
        if let Some(protocol) = &self.protocol {
            if binding.api() != protocol.api() {
                binding.set_transport(match protocol.api() {
                    WireApi::Responses => ModelTransportProfile::responses_http(),
                    WireApi::ChatCompletions => ModelTransportProfile::chat_completions_http(),
                    WireApi::GeminiGenerateContent => ModelTransportProfile::gemini_http(),
                });
                binding.request.media.clear();
                // 切换调用协议时不复用旧协议的参数路径，保留模型声明的候选和默认值。
                if let Some(effort) = spec.parameters.iter_mut().find(|p| p.name == "effort") {
                    effort.wire = effort
                        .candidates
                        .iter()
                        .map(|value| {
                            (
                                value.clone(),
                                wire_set_one((policy.effort_path)(protocol), value),
                            )
                        })
                        .collect();
                }
            }
            binding.request.protocol.clone_from(protocol);
        }
        if let Some(modes) = &self.supported_connection_modes {
            binding.supported_connection_modes.clone_from(modes);
        }
        if let Some(mode) = self.default_connection_mode {
            binding.default_connection_mode = mode;
        }
        if self.api_model.is_some() {
            binding.request.api_model.clone_from(&self.api_model);
        }
        if let Some(headers) = &self.headers {
            binding.request.headers.extend(headers.clone());
        }
        if let Some(media) = &self.media {
            binding.request.media.clone_from(media);
        }
        if let Some(policy) = &self.media_mix_policy {
            binding.request.media_mix_policy.clone_from(policy);
        }
        if let Some(parameters) = &self.parameters {
            spec.parameters.retain(|p| p.name == "service_tier");
            for mut parameter in parameters
                .iter()
                .filter(|p| p.name != "service_tier")
                .cloned()
            {
                // 显式映射优先，其他值使用该供应商在实际调用协议下的字段。
                if parameter.name == "effort" {
                    let path = (policy.effort_path)(&binding.request.protocol);
                    for id in &parameter.candidates {
                        parameter
                            .wire
                            .entry(id.clone())
                            .or_insert_with(|| wire_set_one(path, id));
                    }
                }
                spec.parameters.push(parameter);
            }
        }
        if (self.parameters.is_some() || self.protocol.is_some())
            && let Some(prepare) = policy.prepare
        {
            prepare(spec);
        }
        if let Some(body) = &self.body {
            spec.binding.request.body.extend(body.clone());
        }
        if self.capabilities.is_some() || self.input_modalities.is_some() {
            let mut record = Record {
                capabilities: self.capabilities.clone(),
                input_modalities: self.input_modalities.clone(),
                ..Default::default()
            };
            apply_capabilities(&mut record, model, policy, self.media.is_some());
        }
        if let Some(ext) = &self.extensions {
            model.extensions.extend(ext.clone());
        }
        if let Some(reference) = &self.reference {
            let rates = reference.resolve()?;
            model.rates.standard_tariffs = rates.standard_tariffs;
            model.rates.identity = rates.identity;
            model.rates.explicit_reference = true;
        }
        if let Some(price) = &self.pricing {
            model.rates.pricing = price.clone();
            model.rates.account_pricing_source =
                Some(self.pricing_source.clone().unwrap_or_else(|| TariffSource {
                    kind: TariffSourceKind::AccountConfiguration,
                    reference: "account model configuration".into(),
                    verified_at: 0,
                    service_tier: None,
                    version: None,
                    effective_from: None,
                    effective_until: None,
                }));
        }
        Ok(())
    }
}

impl ModelReference {
    pub(super) fn resolve(&self) -> Result<ModelRates> {
        let mut rates = super::builtin_model_catalog(&self.catalog)?
            .models
            .into_iter()
            .find(|m| m.spec.metadata.model_id == self.model_id)
            .ok_or_else(|| {
                crate::PureError::ConfigError(format!(
                    "unknown reference model: {}/{}",
                    self.catalog, self.model_id
                ))
            })?
            .rates;
        for t in &mut rates.standard_tariffs {
            t.reference_only = true;
        }
        Ok(rates)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn partial_capability_edit_preserves_inherited_values_and_only_serializes_user_keys() {
        let document = json!({"truncation_policy":{"mode":"bytes","limit":10000},"capabilities":{"streaming":false}});
        let edit: AccountModelConfig = serde_json::from_value(document.clone()).unwrap();
        let mut model = CatalogModel::compatible("example");
        model.spec.metadata.truncation_policy.limit = 25_000;
        model.spec.capabilities.reasoning = true;
        model.spec.max_output_tokens = Some(1024);
        edit.apply(&mut model, DiscoveryPolicy::COMPATIBLE).unwrap();
        assert!(!model.spec.capabilities.streaming);
        assert!(model.spec.capabilities.reasoning);
        assert_eq!(model.spec.metadata.truncation_policy.limit, 10_000);
        assert_eq!(model.spec.max_output_tokens, Some(1024));
        assert_eq!(serde_json::to_value(edit).unwrap(), document);
    }
    #[test]
    fn protocol_override_keeps_open_candidates_but_uses_actual_request_field() {
        let mut model = CatalogModel::compatible("example");
        model.spec.parameters = vec![effort_parameter(
            "reasoning_effort",
            &["Ultra-vNext"],
            Some("Ultra-vNext"),
        )];
        for (api, field) in [
            (WireApi::Responses, "reasoning.effort"),
            (
                WireApi::GeminiGenerateContent,
                "generationConfig.thinkingConfig.thinkingLevel",
            ),
            (WireApi::ChatCompletions, "reasoning_effort"),
        ] {
            AccountModelConfig {
                protocol: Some(ProtocolModel::for_api(api)),
                ..Default::default()
            }
            .apply(&mut model, DiscoveryPolicy::COMPATIBLE)
            .unwrap();
            assert_eq!(model.default_effort().as_deref(), Some("Ultra-vNext"));
            assert_eq!(
                model.effort_parameter().unwrap().wire["Ultra-vNext"],
                wire_set_one(field, "Ultra-vNext")
            );
        }
    }

    #[test]
    fn manual_capabilities_drive_responses_wire() {
        let edit: AccountModelConfig = serde_json::from_value(json!({
            "input_modalities":["text","file"],"supports_parallel_tool_calls":true,
            "capabilities":{"web_search":true}, "protocol":{"api":"responses"}
        }))
        .unwrap();
        let mut model = CatalogModel::compatible("example");
        edit.apply(&mut model, DiscoveryPolicy::COMPATIBLE).unwrap();
        model.validate().unwrap();
        assert!(
            model.spec.capabilities.tools.function_calling
                && model.spec.metadata.supports_parallel_tool_calls == Some(true)
        );
        assert!(model.spec.capabilities.supports_web_search());

        assert!(
            model
                .spec
                .binding
                .request
                .media
                .iter()
                .any(|p| p.wire == crate::model::MediaWireFormat::ResponsesInputFile)
        );
    }
}

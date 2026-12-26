//! 供应商解析目录响应后，只把明确声明的字段交给账号内合成。
//!
//! 预算、媒体、参数默认值和校验在这里统一处理。
pub mod reasoning;

pub use crate::discovery_error::ModelCatalogQueryError;
pub use crate::discovery_policy::valid_discovery_transport;
use crate::model::*;
use reasoning::ReasoningDeclaration;
use serde::Deserialize;
use std::collections::HashMap;

/// Parsed single page of an online model catalog response.
#[derive(Debug, Clone, Default)]
pub struct ParsedCatalogPage {
    pub records: Vec<Record>,
    pub next_page_token: Option<String>,
}

/// Rules for normalizing the typed records returned by a provider's catalog parser.
#[derive(Debug, Clone, Copy)]
pub struct DiscoveryPolicy {
    pub media_send_order: MediaSendOrder,
    /// 由供应商选择实际调用协议的强度字段。在线数据不能指定任意写入路径。
    pub effort_path: fn(&ProtocolModel) -> &'static str,
    /// 参数解析完成后，供应商可按实际协议补充固定请求选项。
    pub prepare: Option<fn(&mut ModelSpec)>,
    pub unknown_input: &'static [ModelModality],
}

impl DiscoveryPolicy {
    /// Conservative defaults for a compatible endpoint with sparse model declarations.
    pub const COMPATIBLE: Self = Self {
        media_send_order: MediaSendOrder::RemoteUrlFirst,
        unknown_input: &[ModelModality::Text],
        effort_path: ProtocolModel::effort_path,
        prepare: None,
    };
}

/// 供应商的一条声明。可空字段区分缺失和显式清除。
#[derive(Debug, Clone, Default)]
pub struct Record {
    pub native: Option<NativeDeclaration>,
    pub id: String,
    pub extensions: serde_json::Map<String, serde_json::Value>,
    pub truncation_policy: Option<TruncationPolicy>,
    pub verbosity: Option<bool>,
    pub default_verbosity: Option<String>,
    pub default_summary: Option<String>,
    pub display_name: Option<String>,
    pub description: Option<Option<String>>,
    pub context_window: Option<Option<u64>>,
    pub max_context_window: Option<Option<u64>>,
    pub auto_compact_token_limit: Option<Option<u64>>,
    pub max_output_tokens: Option<Option<u64>>,
    pub default_temperature: Option<Option<f32>>,
    pub input_modalities: Option<Vec<ModelModality>>,
    pub output_modalities: Option<Vec<ModelModality>>,
    pub supports_parallel_tool_calls: Option<bool>,
    pub supports_function_calling: Option<bool>,
    pub supports_temperature: Option<bool>,
    pub supports_streaming: Option<bool>,
    pub supports_reasoning: Option<bool>,
    pub reasoning: ReasoningDeclaration,
    pub service_tiers: crate::service_tiers::ServiceTierDeclaration,
    pub binding: Option<ModelBinding>,
    pub capabilities: Option<Capabilities>,
    /// 该厂商已在响应中声明的 token 价格；`None` 表示本次没有价格声明。
    pub pricing: Option<ModelPricing>,
}

/// Prefer the first readable provider name while retaining presence when every candidate is blank.
pub fn presentation_name(display_name: Option<String>, name: Option<String>) -> Option<String> {
    display_name
        .as_deref()
        .filter(|value| !value.trim().is_empty())
        .map(str::to_owned)
        .or_else(|| {
            name.as_deref()
                .filter(|value| !value.trim().is_empty())
                .map(str::to_owned)
        })
        .or(display_name)
        .or(name)
}

impl Record {
    /// 只在供应商已成功解码一条记录后保存。账号配置及本地推导结果不参与重放。
    pub fn with_native(
        mut self,
        format: CatalogFormat,
        mut fields: serde_json::Map<String, serde_json::Value>,
    ) -> Self {
        for map in [&mut fields, &mut self.extensions] {
            for key in [
                "instructions",
                "base_instructions",
                "standard_tariffs",
                "account_pricing_source",
                "extra",
                "headers",
                "authorization",
                "apiKey",
                "api_key",
                "bearer_token",
            ] {
                map.remove(key);
            }
            if let Some(messages) = map
                .get_mut("model_messages")
                .and_then(serde_json::Value::as_object_mut)
            {
                messages.remove("instructions_template");
            }
        }
        if matches!(self.pricing, None | Some(ModelPricing::Unknown)) {
            fields.remove("pricing");
        }
        self.native = Some(NativeDeclaration { format, fields });
        self
    }

    fn declared_fields(&self) -> Vec<ModelMetadataField> {
        use ModelMetadataField::*;
        let mut fields = Vec::new();
        for (present, field) in [
            (self.display_name.is_some(), DisplayName),
            (self.truncation_policy.is_some(), TruncationPolicy),
            (self.description.is_some(), Description),
            (self.context_window.is_some(), ContextWindow),
            (self.max_context_window.is_some(), MaxContextWindow),
            (
                self.auto_compact_token_limit.is_some(),
                AutoCompactTokenLimit,
            ),
            (self.max_output_tokens.is_some(), MaxOutputTokens),
            (self.default_temperature.is_some(), DefaultTemperature),
            (self.input_modalities.is_some(), Input),
            (self.output_modalities.is_some(), Output),
            (self.supports_streaming.is_some(), Streaming),
            (self.supports_temperature.is_some(), Temperature),
            (self.supports_reasoning.is_some(), Reasoning),
            (self.supports_function_calling.is_some(), FunctionCalling),
            (
                self.supports_parallel_tool_calls.is_some(),
                ParallelToolCalls,
            ),
            (self.reasoning.declares_parameters(), Parameters),
            (self.service_tiers.declared(), ServiceTiers),
        ] {
            if present {
                fields.push(field);
            }
        }
        if let Some(c) = &self.capabilities {
            for (present, field) in [
                (c.input.is_some(), Input),
                (c.output.is_some(), Output),
                (c.streaming.is_some(), Streaming),
                (c.temperature.is_some(), Temperature),
                (c.reasoning.is_some(), Reasoning),
                (c.web_search.is_some(), WebSearch),
            ] {
                if present && !fields.contains(&field) {
                    fields.push(field);
                }
            }
            if let Some(t) = &c.tools {
                for (present, field) in [
                    (t.function_calling.is_some(), FunctionCalling),
                    (t.parallel_tool_calls.is_some(), ParallelToolCalls),
                    (t.custom_tools.is_some(), CustomTools),
                    (t.freeform_tools.is_some(), FreeformTools),
                    (
                        t.programmatic_tool_calling.is_some(),
                        ProgrammaticToolCalling,
                    ),
                ] {
                    if present && !fields.contains(&field) {
                        fields.push(field);
                    }
                }
            }
        }
        // Candidate declarations also define reasoning; an explicit false withdraws inherited effort.
        if self.reasoning.declares_candidates()
            && self.reasoning.supports_effort != Some(false)
            && !fields.contains(&Reasoning)
        {
            fields.push(Reasoning);
        }
        if (self.supports_reasoning == Some(false)
            || self.capabilities.as_ref().and_then(|c| c.reasoning) == Some(false))
            && !fields.contains(&Parameters)
        {
            fields.push(Parameters);
        }
        fields
    }
}

#[derive(Debug, Clone, Default, PartialEq, serde::Serialize, Deserialize)]
pub struct Capabilities {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub input: Option<Vec<ModelInputCapability>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub output: Option<Vec<ModelModality>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub streaming: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub temperature: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reasoning: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub web_search: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tools: Option<Tools>,
}

#[derive(Debug, Clone, Default, PartialEq, serde::Serialize, Deserialize)]
pub struct Tools {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub function_calling: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub parallel_tool_calls: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub custom_tools: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub freeform_tools: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub programmatic_tool_calling: Option<bool>,
}

/// 用于把显式 `null` 与缺失区分开的 canonical nullable 字段。
pub fn nullable<'de, D, T>(deserializer: D) -> Result<Option<Option<T>>, D::Error>
where
    D: serde::Deserializer<'de>,
    T: Deserialize<'de>,
{
    Option::<T>::deserialize(deserializer).map(Some)
}

/// 解析一份成功名单：先由该厂商 typed parser 提取声明，再复用账号内合成与校验。
pub fn models(
    records: Vec<Record>,
    discovery: &crate::config::ModelCatalogDiscovery,
    dialect: DiscoveryPolicy,
    previous: Option<&[CatalogModel]>,
    defaults: &[CatalogModel],
) -> Result<Vec<CatalogModel>, ModelCatalogQueryError> {
    let mut metadata = defaults
        .iter()
        .map(|model| (model.spec.metadata.model_id.clone(), model.clone()))
        .collect::<HashMap<_, _>>();
    for model in previous.into_iter().flatten() {
        let enriched = metadata
            .get(&model.spec.metadata.model_id)
            .and_then(|current| {
                enrich_unknown_model_fallback(model, current, &discovery.transport, dialect)
            });
        metadata.insert(
            model.spec.metadata.model_id.clone(),
            enriched.unwrap_or_else(|| model.clone()),
        );
    }
    let mut positions = HashMap::<String, usize>::new();
    let mut result: Vec<CatalogModel> = Vec::new();
    for record in records {
        let id = &record.id;
        if let Some(&index) = positions.get(id) {
            normalize(record, discovery, dialect, &mut result[index])?;
        } else {
            let mut model = metadata
                .remove(id)
                .unwrap_or_else(|| minimal(id, &discovery.transport, dialect));
            positions.insert(id.clone(), result.len());
            normalize(record, discovery, dialect, &mut model)?;
            result.push(model);
        }
    }
    validate_inventory(&result).map_err(|_| ModelCatalogQueryError::Protocol)?;
    Ok(result)
}

fn normalize(
    mut record: Record,
    discovery: &crate::config::ModelCatalogDiscovery,
    dialect: DiscoveryPolicy,
    model: &mut CatalogModel,
) -> Result<(), ModelCatalogQueryError> {
    let declarations = record.declared_fields();
    let budgets = [
        (ModelMetadataField::ContextWindow, record.context_window),
        (
            ModelMetadataField::MaxContextWindow,
            record.max_context_window,
        ),
    ];
    let clear_context = record.context_window == Some(None);
    let clear_max_context = record.max_context_window == Some(None);
    let clear_compact = record.auto_compact_token_limit == Some(None);
    let clear_output = record.max_output_tokens == Some(None);
    let clear_temperature = record.default_temperature == Some(None);
    if let Some(native) = record.native.take() {
        model.declarations.retain(|row| !native.supersedes(row));
        model.declarations.push(native);
    }
    let pricing = record
        .pricing
        .take()
        .filter(|p| *p != ModelPricing::Unknown);
    let declared_price = pricing.is_some();
    if let Some(pricing) = pricing {
        model.rates.pricing = pricing;
        model.rates.account_pricing_source = Some(crate::model::TariffSource {
            kind: crate::model::TariffSourceKind::ProviderDiscovery,
            reference: "provider model catalog".into(),
            verified_at: 0,
            service_tier: None,
            version: None,
            effective_from: None,
            effective_until: None,
        });
    } else if model
        .observation
        .as_ref()
        .and_then(|o| o.price_order)
        .is_none()
    {
        model.rates.pricing = ModelPricing::Unknown;
    }
    if let Some(value) = record.display_name.take() {
        model.spec.metadata.display_name = value;
    }
    if let Some(value) = record.description.take() {
        model.spec.metadata.description = value;
    }
    // 在线预算只覆盖它实际声明的字段；缺失的配对字段按观测事实单侧收敛，
    // 不凭空补成固定预算。同时声明两者时仍由 validate 要求自身一致。
    match (
        record.context_window.flatten(),
        record.max_context_window.flatten(),
    ) {
        (Some(current), Some(max)) => {
            model.spec.metadata.context_window = Some(current);
            model.spec.metadata.max_context_window = Some(max);
        }
        (Some(current), None) => {
            model.spec.metadata.context_window = Some(current);
            if model
                .spec
                .metadata
                .max_context_window
                .is_some_and(|max| max < current)
            {
                // 观测到的窗口是更新的服务端事实，抬升过时的继承上限。
                model.spec.metadata.max_context_window = Some(current);
            }
        }
        (None, Some(max)) => {
            // 在线只声明更小的上限：继承的当前窗口收敛到该上限，
            // 不能因内置当前窗口更大而拒绝名单或继续使用旧容量。
            model.spec.metadata.max_context_window = Some(max);
            if model
                .spec
                .metadata
                .context_window
                .is_some_and(|current| current > max)
            {
                model.spec.metadata.context_window = Some(max);
            }
        }
        (None, None) => {}
    }
    if let Some(value) = record.max_output_tokens.flatten() {
        model.spec.max_output_tokens = Some(value);
    }
    if let Some(value) = record.auto_compact_token_limit.flatten() {
        model.spec.metadata.auto_compact_token_limit = Some(value);
    }
    if let Some(value) = record.default_temperature.flatten() {
        model.spec.default_temperature = Some(value);
    }
    let explicit_binding = record.binding.is_some();
    if let Some(value) = record.binding.take() {
        // Discovery may declare transport/media, not override endpoint credentials or inject
        // product instructions.
        if value.request.api_model.is_some()
            || !value.request.headers.is_empty()
            || !value.request.body.is_empty()
            || !valid_discovery_transport(&value.transport(), &discovery.transport)
        {
            return Err(ModelCatalogQueryError::Protocol);
        }
        model.spec.binding = value;
        // Canonicalize ordering, never restore a connection candidate the API withdrew.
        model.spec.binding.supported_connection_modes = discovery
            .transport
            .supported_connection_modes
            .iter()
            .copied()
            .filter(|mode| model.spec.binding.supported_connection_modes.contains(mode))
            .collect();
    }
    let explicit_reasoning = record
        .supports_reasoning
        .or_else(|| record.capabilities.as_ref().and_then(|c| c.reasoning));
    apply_capabilities(&mut record, model, dialect, explicit_binding);
    let path = (dialect.effort_path)(&model.spec.binding.request.protocol);
    record.reasoning.apply(model, explicit_reasoning, path)?;
    record.service_tiers.apply(model)?;
    if let Some(prepare) = dialect.prepare {
        prepare(&mut model.spec);
    }
    if clear_context {
        model.spec.metadata.context_window = None;
    }
    if clear_max_context {
        model.spec.metadata.max_context_window = None;
    }
    if clear_compact {
        model.spec.metadata.auto_compact_token_limit = None;
    }
    if clear_output {
        model.spec.max_output_tokens = None;
    }
    if clear_temperature {
        model.spec.default_temperature = None;
    }
    // Priority belongs to this response's inventory, so discard any inherited value.
    model.extensions.remove("priority");
    model.extensions.extend(record.extensions);
    if let Some(policy) = record.truncation_policy {
        model.spec.metadata.truncation_policy = policy;
    }
    if let ProtocolModel::Responses(options) = &mut model.spec.binding.request.protocol {
        if let Some(value) = record.verbosity {
            options.support_verbosity = Some(value);
        }
        if record.default_verbosity.is_some() {
            options.default_verbosity = record.default_verbosity;
        }
        if record.default_summary.is_some() {
            options.default_reasoning_summary = record.default_summary;
        }
    }
    let observation = model
        .observation
        .get_or_insert_with(ModelObservation::default);
    for (field, value) in budgets {
        if let Some(value) = value {
            observation.budgets.insert(field, value);
        }
    }
    if declared_price {
        observation.price_order = Some(0);
    }
    for field in declarations {
        observation.declare(field);
    }
    model
        .validate()
        .map_err(|_| ModelCatalogQueryError::Protocol)?;
    Ok(())
}

/// Apply only explicitly declared model capabilities using the same rules for online
/// records and sparse manual edits. Account authorization remains a separate concern.
pub fn apply_capabilities(
    record: &mut Record,
    model: &mut CatalogModel,
    dialect: DiscoveryPolicy,
    explicit_binding: bool,
) {
    let supplied_media_profile = record
        .capabilities
        .as_ref()
        .is_some_and(|c| c.input.is_some());
    if let Some(capabilities) = record.capabilities.take() {
        if let Some(value) = capabilities.input {
            model.spec.capabilities.input = value;
        }
        if let Some(value) = capabilities.output {
            model.spec.capabilities.output = value;
        }
        if let Some(value) = capabilities.streaming {
            model.spec.capabilities.streaming = value;
        }
        if let Some(value) = capabilities.temperature {
            model.spec.capabilities.temperature = value;
        }
        if let Some(value) = capabilities.reasoning {
            model.spec.capabilities.reasoning = value;
        }
        if let Some(value) = capabilities.web_search {
            model.spec.capabilities.web_search = value;
        }
        if let Some(tools) = capabilities.tools {
            if let Some(value) = tools.function_calling {
                model.spec.capabilities.tools.function_calling = value;
            }
            if let Some(value) = tools.parallel_tool_calls {
                model.spec.metadata.supports_parallel_tool_calls = Some(value);
            }
            if let Some(value) = tools.custom_tools {
                model.spec.capabilities.tools.custom_tools = value;
            }
            if let Some(value) = tools.freeform_tools {
                model.spec.capabilities.tools.freeform_tools = value;
            }
            if let Some(value) = tools.programmatic_tool_calling {
                model.spec.capabilities.tools.programmatic_tool_calling = value;
            }
        }
    }
    if let Some(value) = record.supports_parallel_tool_calls {
        model.spec.metadata.supports_parallel_tool_calls = Some(value);
    }
    if let Some(value) = record.supports_function_calling {
        model.spec.capabilities.tools.function_calling = value;
    }
    if let Some(value) = record.supports_temperature {
        model.spec.capabilities.temperature = value;
    }
    if let Some(value) = record.supports_streaming {
        model.spec.capabilities.streaming = value;
    }
    if let Some(value) = record.supports_reasoning {
        model.spec.capabilities.reasoning = value;
    }
    // 缺省模态只由本厂商 parser 给出（当前仅 OpenAI/Codex），且只用于未知模型。
    if let Some(modalities) = record.input_modalities.take() {
        // Model modalities describe the inputs a model reasons over. A separately
        // declared document decoder can supply text to a text-capable model.
        let file = model
            .spec
            .capabilities
            .input
            .iter()
            .find(|c| c.modality == ModelModality::File)
            .cloned();
        let mut inputs = input_capabilities(modalities);
        if !explicit_binding
            && !supplied_media_profile
            && model.spec.binding.api() == crate::protocol::WireApi::Responses
            && let Some(audio) = inputs
                .iter_mut()
                .find(|c| c.modality == ModelModality::Audio)
        {
            *audio = responses_audio_input();
            let media = &mut model.spec.binding.request.media;
            if !media.iter().any(|p| p.modality == ModelModality::Audio) {
                media.push(responses_audio_profile());
            }
        }
        if !supplied_media_profile
            && let Some(file) = file
            && inputs.iter().any(|c| c.modality == ModelModality::Text)
            && !inputs.iter().any(|c| c.modality == ModelModality::File)
        {
            inputs.push(file);
        }
        if !supplied_media_profile {
            model.spec.capabilities.input = inputs;
        }
        if !explicit_binding {
            let transport = model.spec.binding.transport();
            let media = &mut model.spec.binding.request.media;
            media.retain(|p| model.spec.capabilities.supports_input_modality(p.modality));
            if model
                .spec
                .capabilities
                .supports_input_modality(ModelModality::Image)
                && !media.iter().any(|p| p.modality == ModelModality::Image)
            {
                media.extend(default_image_media(&transport, dialect));
            }
            if model
                .spec
                .capabilities
                .supports_input_modality(ModelModality::File)
                && !media.iter().any(|p| p.modality == ModelModality::File)
            {
                match transport.protocol {
                    crate::protocol::WireApi::Responses => media.push(media_profile(
                        ModelModality::File,
                        MediaWireFormat::ResponsesInputFile,
                        dialect.media_send_order,
                    )),
                    crate::protocol::WireApi::GeminiGenerateContent => {
                        media.push(ModelMediaInputProfile {
                            modality: ModelModality::File,
                            wire: MediaWireFormat::GeminiInlineFile,
                            first_send: vec![MediaRepresentation::DataUrl],
                            replay: vec![MediaRepresentation::DataUrl],
                        });
                    }
                    crate::protocol::WireApi::ChatCompletions => {}
                }
            }
        }
    } else if supplied_media_profile && !explicit_binding {
        // A complete capability declaration needs its corresponding explicit binding; never
        // invent a video/file codec.
        let metadata = &mut model.spec;
        metadata.binding.request.media.retain(|profile| {
            metadata
                .capabilities
                .supports_input_modality(profile.modality)
        });
    }
    if let Some(value) = record.output_modalities.take() {
        model.spec.capabilities.output = value;
    }
}

fn minimal(
    model_id: &str,
    transport: &crate::model::ModelTransportProfile,
    dialect: DiscoveryPolicy,
) -> CatalogModel {
    // Streaming is a discovery default, not a verified provider capability or a promise of
    // tools/embedding support. Modalities come from the vendor's own default policy.
    let modalities = dialect.unknown_input.to_vec();
    let request = match transport.protocol {
        crate::protocol::WireApi::Responses => ModelRequestProfile {
            media: default_media_profiles(transport, dialect, &modalities),
            ..ModelRequestProfile::responses()
        },
        crate::protocol::WireApi::ChatCompletions => ModelRequestProfile {
            media: default_media_profiles(transport, dialect, &modalities),
            ..ModelRequestProfile::default()
        },
        crate::protocol::WireApi::GeminiGenerateContent => ModelRequestProfile {
            media: default_media_profiles(transport, dialect, &modalities),
            ..ModelRequestProfile::gemini()
        },
    };
    CatalogModel {
        observation: None,
        declarations: Vec::new(),
        rates: Default::default(),
        extensions: Default::default(),
        spec: ModelSpec {
            metadata: ModelMetadata {
                model_id: model_id.into(),
                display_name: model_id.into(),
                ..Default::default()
            },
            binding: ModelBinding {
                supported_connection_modes: transport.supported_connection_modes.clone(),
                default_connection_mode: transport.default_connection_mode,
                request,
            },
            capabilities: ModelCapabilities {
                streaming: true,
                temperature: false,
                reasoning: false,
                web_search: false,
                input: input_capabilities(modalities),
                output: vec![ModelModality::Text],
                tools: ToolCapabilities::default(),

                prompt_cache: Default::default(),
                instruction_snapshot_overrides: false,
                native_context_family: None,
            },
            ..Default::default()
        },
    }
}

fn default_media_profiles(
    transport: &crate::model::ModelTransportProfile,
    dialect: DiscoveryPolicy,
    modalities: &[ModelModality],
) -> Vec<ModelMediaInputProfile> {
    let mut profiles = if modalities.contains(&ModelModality::Image) {
        default_image_media(transport, dialect)
    } else {
        Vec::new()
    };
    if transport.protocol == crate::protocol::WireApi::GeminiGenerateContent
        && modalities.contains(&ModelModality::File)
    {
        profiles.push(ModelMediaInputProfile {
            modality: ModelModality::File,
            wire: MediaWireFormat::GeminiInlineFile,
            first_send: vec![MediaRepresentation::DataUrl],
            replay: vec![MediaRepresentation::DataUrl],
        });
    }
    profiles
}

/// Local audio representations supported by the Responses codec.
pub fn responses_audio_input() -> ModelInputCapability {
    let mut audio =
        ModelInputCapability::media(ModelModality::Audio, vec![ModelInputSource::Local]);
    audio.limits.media_types = [
        "audio/mpeg",
        "audio/wav",
        "audio/mp4",
        "audio/ogg",
        "audio/webm",
    ]
    .into_iter()
    .map(str::to_owned)
    .collect();
    audio
}

pub fn responses_audio_profile() -> ModelMediaInputProfile {
    ModelMediaInputProfile {
        modality: ModelModality::Audio,
        wire: MediaWireFormat::ResponsesInputAudio,
        first_send: vec![MediaRepresentation::DataUrl],
        replay: vec![MediaRepresentation::DataUrl],
    }
}

fn input_capabilities(modalities: Vec<ModelModality>) -> Vec<ModelInputCapability> {
    modalities
        .into_iter()
        .map(|modality| match modality {
            ModelModality::Text => ModelInputCapability::text(),
            modality => ModelInputCapability::media(
                modality,
                vec![ModelInputSource::Local, ModelInputSource::RemoteUrl],
            ),
        })
        .collect()
}

fn default_image_media(
    transport: &crate::model::ModelTransportProfile,
    dialect: DiscoveryPolicy,
) -> Vec<ModelMediaInputProfile> {
    let wire = match transport.protocol {
        crate::protocol::WireApi::Responses => MediaWireFormat::ResponsesInputImage,
        crate::protocol::WireApi::ChatCompletions => MediaWireFormat::ChatImageUrl,
        crate::protocol::WireApi::GeminiGenerateContent => MediaWireFormat::GeminiInlineImage,
    };
    image_media_profiles(wire, dialect.media_send_order)
}

/// Presentation fields on a same-ID skeleton do not declare capabilities or budgets.
pub fn enrich_unknown_model_fallback(
    model: &CatalogModel,
    current: &CatalogModel,
    transport: &crate::model::ModelTransportProfile,
    policy: DiscoveryPolicy,
) -> Option<CatalogModel> {
    if model
        .observation
        .as_ref()
        .is_some_and(|o| !o.fields.is_empty())
    {
        return None;
    }
    let mut skeleton = minimal(&model.spec.metadata.model_id, transport, policy);
    skeleton
        .spec
        .metadata
        .display_name
        .clone_from(&model.spec.metadata.display_name);
    skeleton
        .spec
        .metadata
        .description
        .clone_from(&model.spec.metadata.description);
    skeleton.observation.clone_from(&model.observation);
    let uses_current_default = *model == skeleton;
    if !uses_current_default {
        // Only the complete historical skeleton is eligible for same-ID metadata
        // enrichment; richer explicit declarations keep their existing precedence.
        skeleton.spec.capabilities.input = vec![ModelInputCapability::text()];
        skeleton.spec.binding.request.media.clear();
        if *model != skeleton {
            return None;
        }
    }
    let mut enriched = current.clone();
    if uses_current_default {
        enriched
            .spec
            .capabilities
            .input
            .clone_from(&model.spec.capabilities.input);
        enriched
            .spec
            .binding
            .request
            .media
            .clone_from(&model.spec.binding.request.media);
    }
    if model.spec.metadata.display_name != model.spec.metadata.model_id {
        enriched
            .spec
            .metadata
            .display_name
            .clone_from(&model.spec.metadata.display_name);
    }
    if model.spec.metadata.description.is_some() {
        enriched
            .spec
            .metadata
            .description
            .clone_from(&model.spec.metadata.description);
    }
    Some(enriched)
}

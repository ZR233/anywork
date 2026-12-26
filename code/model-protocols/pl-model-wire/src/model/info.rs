use std::collections::HashMap;

use serde::Deserialize;
use serde::Serialize;
use serde_json::Map;
use serde_json::Value;

use crate::model::capabilities::{ModelCapabilities, ModelModality};
use crate::model::parameter::ModelParameter;
use crate::model::profile_error::ModelProfileError;
use crate::protocol::{ConnectionMode, WireApi};

/// 只保存通过目录解析的单条声明，协议决定由哪个供应商解析器重放。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct NativeDeclaration {
    pub format: CatalogFormat,
    pub fields: Map<String, Value>,
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum CatalogFormat {
    OpenAi,
    Codex,
    Gemini,
    Vertex,
    Subscription,
    MiniMax,
}

impl NativeDeclaration {
    pub fn envelope(&self) -> &'static str {
        match self.format {
            CatalogFormat::OpenAi | CatalogFormat::MiniMax => "data",
            CatalogFormat::Gemini | CatalogFormat::Codex | CatalogFormat::Subscription => "models",
            CatalogFormat::Vertex => "publisherModels",
        }
    }
    /// 同一格式的后续记录完全覆盖旧声明后即可丢弃旧记录。缺失与显式 null 仍可区分。
    pub fn supersedes(&self, old: &Self) -> bool {
        fn covers(next: &Map<String, Value>, old: &Map<String, Value>) -> bool {
            old.iter().all(|(key, value)| {
                next.get(key).is_some_and(|new| match (new, value) {
                    (Value::Object(n), Value::Object(o)) => covers(n, o),
                    (Value::Array(n), Value::Array(o))
                        if matches!(
                            key.as_str(),
                            "parameters" | "reasoningEfforts" | "service_tiers"
                        ) =>
                    {
                        !o.iter().any(|item| item.get("default").is_some())
                            || n.iter().any(|item| item.get("default").is_some())
                    }
                    _ => true,
                })
            })
        }
        self.format == old.format && covers(&self.fields, &old.fields)
    }
}

/// 模型目录条目。协议调用只接收 spec，无法将报价或目录扩展序列化进请求。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CatalogModel {
    pub spec: ModelSpec,
    /// 来源目录的原生记录，仅用于重放供应商解析器，不进入请求或账号配置。
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub declarations: Vec<NativeDeclaration>,
    #[serde(default)]
    pub rates: ModelRates,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub observation: Option<super::ModelObservation>,
    #[serde(default, skip_serializing_if = "Map::is_empty")]
    pub extensions: Map<String, Value>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct ModelRates {
    pub identity: Option<super::CanonicalModelId>,
    pub explicit_reference: bool,
    pub standard_tariffs: Vec<super::StandardTariff>,
    pub pricing: super::ModelPricing,
    pub account_pricing_source: Option<super::TariffSource>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct ModelSpec {
    pub metadata: super::ModelMetadata,
    pub default_temperature: Option<f32>,
    pub max_output_tokens: Option<u64>,
    pub parameters: Vec<ModelParameter>,
    pub binding: ModelBinding,
    pub capabilities: ModelCapabilities,
}

impl super::ModelInfo for ModelSpec {
    fn metadata(&self) -> &super::ModelMetadata {
        &self.metadata
    }
    fn capabilities(&self) -> &ModelCapabilities {
        &self.capabilities
    }
    fn parameters(&self) -> &[ModelParameter] {
        &self.parameters
    }
    fn max_output_tokens(&self) -> Option<u64> {
        self.max_output_tokens
    }
}

pub use pl_model_types::model::{TruncationMode, TruncationPolicy};

/// 在线发现但无内置对应、或手动配置的模型，在未显式声明 `auto_compact_token_limit`
/// 时采用的默认自动压缩阈值（256K token）。若上下文已声明，则与上下文 90% 取较小值。
pub const DEFAULT_FALLBACK_AUTO_COMPACT_LIMIT: u64 = 256_000;

/// 未显式声明 `auto_compact_token_limit` 时的默认自动压缩策略。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum AutoCompactDefaultPolicy {
    /// 绑定内置定义的模型（含命中内置 ID 的在线观测）：仅按上下文 90% 推导，上下文未知时保持未启用。
    #[default]
    Bundled,
    /// 无内置对应的在线模型及手动配置模型：未显式声明 `auto_compact_token_limit` 时，
    /// 使用 [`DEFAULT_FALLBACK_AUTO_COMPACT_LIMIT`]（256,000）与上下文 90% 的较小值；上下文未知时取 256,000。
    UnbundledOrManual,
}

/// Adapter binding kept separate from provider-neutral model metadata.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ModelBinding {
    pub supported_connection_modes: Vec<ConnectionMode>,
    pub default_connection_mode: ConnectionMode,
    pub request: ModelRequestProfile,
}

impl Default for ModelBinding {
    fn default() -> Self {
        Self {
            supported_connection_modes: vec![ConnectionMode::Http],
            default_connection_mode: ConnectionMode::Http,
            request: ModelRequestProfile {
                protocol: ProtocolModel::ChatCompletions(ChatRequestOptions {
                    include_usage: true,
                    ..Default::default()
                }),
                ..Default::default()
            },
        }
    }
}

impl ModelBinding {
    /// Changes wire API and its protocol-specific defaults together, preserving same-API options.
    pub fn set_transport(&mut self, transport: ModelTransportProfile) {
        if self.api() != transport.protocol {
            self.request.protocol = ProtocolModel::for_api(transport.protocol);
        }
        self.supported_connection_modes = transport.supported_connection_modes;
        self.default_connection_mode = transport.default_connection_mode;
    }

    pub fn api(&self) -> WireApi {
        self.request.protocol.api()
    }

    pub fn transport(&self) -> ModelTransportProfile {
        ModelTransportProfile {
            protocol: self.api(),
            supported_connection_modes: self.supported_connection_modes.clone(),
            default_connection_mode: self.default_connection_mode,
        }
    }
}

impl ProtocolModel {
    /// 标准思考强度字段由实际调用协议决定。个别型号可在参数中声明特殊映射。
    pub fn effort_path(&self) -> &'static str {
        match self {
            Self::Responses(_) => "reasoning.effort",
            Self::ChatCompletions(_) => "reasoning_effort",
            Self::GeminiGenerateContent(_) => "generationConfig.thinkingConfig.thinkingLevel",
        }
    }
    pub fn for_api(api: WireApi) -> Self {
        match api {
            WireApi::Responses => Self::Responses(Default::default()),
            WireApi::ChatCompletions => Self::ChatCompletions(Default::default()),
            WireApi::GeminiGenerateContent => Self::GeminiGenerateContent(Default::default()),
        }
    }
    pub fn api(&self) -> WireApi {
        match self {
            Self::Responses(_) => WireApi::Responses,
            Self::ChatCompletions(_) => WireApi::ChatCompletions,
            Self::GeminiGenerateContent(_) => WireApi::GeminiGenerateContent,
        }
    }
}

/// 模型拥有的 API wire 与连接策略。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ModelTransportProfile {
    pub protocol: WireApi,
    pub supported_connection_modes: Vec<ConnectionMode>,
    pub default_connection_mode: ConnectionMode,
}

impl ModelTransportProfile {
    pub fn responses_websocket() -> Self {
        Self {
            protocol: WireApi::Responses,
            supported_connection_modes: vec![ConnectionMode::WebSocket, ConnectionMode::Http],
            default_connection_mode: ConnectionMode::WebSocket,
        }
    }

    pub fn responses_http() -> Self {
        Self {
            protocol: WireApi::Responses,
            supported_connection_modes: vec![ConnectionMode::Http],
            default_connection_mode: ConnectionMode::Http,
        }
    }

    pub fn chat_completions_http() -> Self {
        Self {
            protocol: WireApi::ChatCompletions,
            supported_connection_modes: vec![ConnectionMode::Http],
            default_connection_mode: ConnectionMode::Http,
        }
    }

    pub fn gemini_http() -> Self {
        Self {
            protocol: WireApi::GeminiGenerateContent,
            supported_connection_modes: vec![ConnectionMode::Http],
            default_connection_mode: ConnectionMode::Http,
        }
    }
}

impl Default for ModelTransportProfile {
    fn default() -> Self {
        Self::chat_completions_http()
    }
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct ModelRequestProfile {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub api_model: Option<String>,
    #[serde(default, skip_serializing_if = "HashMap::is_empty")]
    pub headers: HashMap<String, String>,
    #[serde(default, skip_serializing_if = "Map::is_empty")]
    pub body: Map<String, Value>,
    pub protocol: ProtocolModel,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub media: Vec<ModelMediaInputProfile>,
    #[serde(default, skip_serializing_if = "MediaMixPolicy::is_default")]
    pub media_mix_policy: MediaMixPolicy,
}

impl ModelRequestProfile {
    /// 所有字段均未设置时返回 true（用于字段级合并判断「用户未提供」）。
    pub fn is_empty(&self) -> bool {
        self.api_model.is_none()
            && self.headers.is_empty()
            && self.body.is_empty()
            && self.protocol == ProtocolModel::default()
            && self.media.is_empty()
            && self.media_mix_policy.is_default()
    }

    pub fn media_profile(&self, modality: ModelModality) -> Option<&ModelMediaInputProfile> {
        self.media
            .iter()
            .find(|profile| profile.modality == modality)
    }
}

/// Only options belonging to the selected wire API are representable.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "api", rename_all = "camelCase")]
pub enum ProtocolModel {
    Responses(ResponsesRequestOptions),
    ChatCompletions(ChatRequestOptions),
    GeminiGenerateContent(GeminiRequestOptions),
}
impl Default for ProtocolModel {
    fn default() -> Self {
        Self::ChatCompletions(ChatRequestOptions::default())
    }
}
/// Session header convention for compatible OpenAI transports, independent of body fields.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum SessionAffinityFormat {
    #[serde(rename = "openai")]
    OpenAi,
    #[serde(rename = "openai-nosession")]
    OpenAiNoSession,
    #[serde(rename = "openrouter")]
    OpenRouter,
}

/// Responses-only request controls.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase", deny_unknown_fields)]
pub struct ResponsesRequestOptions {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub support_verbosity: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub default_verbosity: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub default_reasoning_summary: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session_affinity_format: Option<SessionAffinityFormat>,
    pub programmatic_tool_calling: bool,
    pub max_tokens_field: ResponsesMaxTokensField,
    #[serde(default)]
    pub include_encrypted_reasoning: bool,
}
/// Chat-only request controls. Usage requests are independent of tool streaming.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase", deny_unknown_fields)]
pub struct ChatRequestOptions {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub interleaved: Option<super::ReasoningInterleaved>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub send_session_affinity_headers: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session_affinity_format: Option<SessionAffinityFormat>,
    pub parallel_tool_calls: bool,
    pub max_tokens_field: MaxTokensField,
    pub include_usage: bool,
    pub tool_stream: bool,
}
/// Gemini native `generateContent` request controls.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct GeminiRequestOptions {
    #[serde(default)]
    pub include_thoughts: bool,
    #[serde(default = "default_true")]
    pub use_parameters_json_schema: bool,
}
impl Default for GeminiRequestOptions {
    fn default() -> Self {
        Self {
            include_thoughts: true,
            use_parameters_json_schema: true,
        }
    }
}
const fn default_true() -> bool {
    true
}
impl ModelRequestProfile {
    pub fn responses() -> Self {
        Self {
            protocol: ProtocolModel::Responses(ResponsesRequestOptions::default()),
            ..Self::default()
        }
    }
    pub fn gemini() -> Self {
        Self {
            protocol: ProtocolModel::GeminiGenerateContent(GeminiRequestOptions::default()),
            ..Self::default()
        }
    }
    pub fn supports_programmatic_tool_calling(&self) -> bool {
        matches!(&self.protocol, ProtocolModel::Responses(options) if options.programmatic_tool_calling)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ModelMediaInputProfile {
    pub modality: ModelModality,
    pub wire: MediaWireFormat,
    pub first_send: Vec<MediaRepresentation>,
    pub replay: Vec<MediaRepresentation>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MediaWireFormat {
    ChatImageUrl,
    ChatVideoUrl,
    ChatFileUrl,
    ResponsesInputImage,
    ResponsesInputFile,
    ResponsesInputAudio,
    GeminiInlineImage,
    GeminiInlineFile,
}

impl MediaWireFormat {
    fn modality(self) -> ModelModality {
        match self {
            Self::ChatImageUrl | Self::ResponsesInputImage | Self::GeminiInlineImage => {
                ModelModality::Image
            }
            Self::ChatVideoUrl => ModelModality::Video,
            Self::ResponsesInputAudio => ModelModality::Audio,
            Self::ChatFileUrl | Self::ResponsesInputFile | Self::GeminiInlineFile => {
                ModelModality::File
            }
        }
    }

    fn protocol(self) -> WireApi {
        match self {
            Self::ChatImageUrl | Self::ChatVideoUrl | Self::ChatFileUrl => WireApi::ChatCompletions,
            Self::ResponsesInputImage | Self::ResponsesInputFile | Self::ResponsesInputAudio => {
                WireApi::Responses
            }
            Self::GeminiInlineImage | Self::GeminiInlineFile => WireApi::GeminiGenerateContent,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MediaRepresentation {
    RemoteUrl,
    ProviderFile,
    DataUrl,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MediaMixPolicy {
    #[default]
    Any,
    SingleModality,
}

impl MediaMixPolicy {
    fn is_default(&self) -> bool {
        *self == Self::Any
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MaxTokensField {
    #[default]
    MaxTokens,
    MaxCompletionTokens,
}

impl MaxTokensField {
    pub fn is_default(&self) -> bool {
        *self == Self::MaxTokens
    }
}

/// Controls how a Responses request serializes [`CompletionRequest::max_tokens`](crate::completion::CompletionRequest::max_tokens).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ResponsesMaxTokensField {
    #[default]
    Omit,
    MaxOutputTokens,
    MaxTokens,
    MaxCompletionTokens,
}

impl ResponsesMaxTokensField {
    pub fn is_default(&self) -> bool {
        *self == Self::Omit
    }
}

impl CatalogModel {
    pub fn validate_media_contract(&self) -> Result<(), ModelProfileError> {
        let mut modalities = Vec::new();
        for capability in &self.spec.capabilities.input {
            if modalities.contains(&capability.modality) {
                return Err(ModelProfileError::DuplicateInputModality {
                    model: self.spec.metadata.model_id.clone(),
                    modality: capability.modality,
                });
            }
            modalities.push(capability.modality);
            if capability.modality == ModelModality::Text {
                if !capability.sources.is_empty() {
                    return Err(ModelProfileError::TextInputDeclaresMediaSources {
                        model: self.spec.metadata.model_id.clone(),
                    });
                }
                continue;
            }
            let profile = self
                .spec
                .binding
                .request
                .media_profile(capability.modality)
                .ok_or_else(|| ModelProfileError::ModalityWithoutMediaProfile {
                    model: self.spec.metadata.model_id.clone(),
                    modality: capability.modality,
                })?;
            if capability.sources.is_empty() {
                return Err(ModelProfileError::ModalityWithoutAdmittedSources {
                    model: self.spec.metadata.model_id.clone(),
                    modality: capability.modality,
                });
            }
            if profile.first_send.is_empty() || profile.replay.is_empty() {
                return Err(ModelProfileError::MissingSendOrReplayRepresentations {
                    model: self.spec.metadata.model_id.clone(),
                    modality: capability.modality,
                });
            }
            if profile.wire.modality() != profile.modality {
                return Err(ModelProfileError::WireModalityMismatch {
                    model: self.spec.metadata.model_id.clone(),
                    modality: capability.modality,
                    wire: profile.wire,
                });
            }
            if profile.wire.protocol() != self.spec.binding.api() {
                return Err(ModelProfileError::WireProtocolMismatch {
                    model: self.spec.metadata.model_id.clone(),
                    wire: profile.wire,
                    protocol: self.spec.binding.api(),
                });
            }
            if has_duplicates(&profile.first_send) || has_duplicates(&profile.replay) {
                return Err(ModelProfileError::RepeatedMediaRepresentation {
                    model: self.spec.metadata.model_id.clone(),
                    modality: capability.modality,
                });
            }
            if profile.replay.contains(&MediaRepresentation::RemoteUrl) {
                return Err(ModelProfileError::ReplayUsesRemoteUrl {
                    model: self.spec.metadata.model_id.clone(),
                    modality: capability.modality,
                });
            }
            if capability
                .sources
                .contains(&crate::model::ModelInputSource::Local)
                && !profile.first_send.iter().any(|representation| {
                    matches!(
                        representation,
                        MediaRepresentation::ProviderFile | MediaRepresentation::DataUrl
                    )
                })
            {
                return Err(ModelProfileError::LocalSourceWithoutDurableRepresentation {
                    model: self.spec.metadata.model_id.clone(),
                    modality: capability.modality,
                });
            }
            if profile.first_send.contains(&MediaRepresentation::RemoteUrl)
                && !capability
                    .sources
                    .contains(&crate::model::ModelInputSource::RemoteUrl)
            {
                return Err(ModelProfileError::RemoteUrlStrategyWithoutAdmission {
                    model: self.spec.metadata.model_id.clone(),
                    modality: capability.modality,
                });
            }
            if profile
                .replay
                .iter()
                .all(|representation| *representation == MediaRepresentation::RemoteUrl)
            {
                return Err(ModelProfileError::ReplayNotDurable {
                    model: self.spec.metadata.model_id.clone(),
                    modality: capability.modality,
                });
            }
        }
        let mut profile_modalities = Vec::new();
        for profile in &self.spec.binding.request.media {
            if profile_modalities.contains(&profile.modality) {
                return Err(ModelProfileError::DuplicateMediaProfile {
                    model: self.spec.metadata.model_id.clone(),
                    modality: profile.modality,
                });
            }
            profile_modalities.push(profile.modality);
            if !self
                .spec
                .capabilities
                .supports_input_modality(profile.modality)
            {
                return Err(ModelProfileError::MediaProfileForUndeclaredModality {
                    model: self.spec.metadata.model_id.clone(),
                    modality: profile.modality,
                });
            }
        }
        Ok(())
    }

    /// Validates a complete model binding and its price table before use.
    /// # Errors
    /// Returns the inconsistent transport, media or tariff contract, or a
    /// non-positive default auto-compact token limit.
    pub fn validate(&self) -> Result<(), ModelProfileError> {
        if self.spec.metadata.auto_compact_token_limit == Some(0) {
            return Err(ModelProfileError::InvalidAutoCompactTokenLimit {
                model: self.spec.metadata.model_id.clone(),
            });
        }
        if self
            .resolve_context(None, AutoCompactDefaultPolicy::Bundled)
            .unavailable
            == Some(crate::model::ModelContextUnavailable::InvalidParameters)
            || self
                .spec
                .default_temperature
                .is_some_and(|t| !t.is_finite() || t < 0.0)
        {
            return Err(ModelProfileError::InvalidBudget {
                model: self.spec.metadata.model_id.clone(),
            });
        }
        let mut names = std::collections::BTreeSet::new();
        for parameter in &self.spec.parameters {
            let mut candidates = std::collections::BTreeSet::new();
            if parameter.name.trim().is_empty()
                || !names.insert(parameter.name.clone())
                || parameter.candidates.is_empty()
                || parameter
                    .default
                    .as_ref()
                    .is_some_and(|value| !parameter.candidates.contains(value))
                || parameter
                    .candidates
                    .iter()
                    .any(|c| c.trim().is_empty() || !candidates.insert(c))
                || parameter.wire.len() != candidates.len()
                || parameter.wire.iter().any(|(candidate, wire)| {
                    !candidates.contains(candidate)
                        || wire.set.is_empty() && wire.remove.is_empty()
                        || wire
                            .set
                            .iter()
                            .map(|s| &s.path)
                            .chain(&wire.remove)
                            .any(|path| path.split('.').any(str::is_empty))
                })
            {
                return Err(ModelProfileError::InvalidParameter {
                    model: self.spec.metadata.model_id.clone(),
                });
            }
        }
        self.spec
            .binding
            .transport()
            .validate(&self.spec.metadata.model_id)?;
        for tariff in &self.rates.standard_tariffs {
            tariff
                .pricing
                .validate()
                .map_err(|source| ModelProfileError::InvalidPricing {
                    model: self.spec.metadata.model_id.clone(),
                    source,
                })?;
        }
        self.rates
            .pricing
            .validate()
            .map_err(|source| ModelProfileError::InvalidPricing {
                model: self.spec.metadata.model_id.clone(),
                source,
            })?;
        self.validate_media_contract()
    }

    /// Resolves the complete context policy. Consumers must reuse the catalog's frozen result.
    pub fn resolve_context(
        &self,
        override_limit: Option<u64>,
        default_policy: AutoCompactDefaultPolicy,
    ) -> crate::model::ModelContextResolution {
        use crate::model::{
            ModelContextAdjustment, ModelContextResolution, ModelContextUnavailable,
        };
        let window = self
            .spec
            .metadata
            .context_window
            .or(self.spec.metadata.max_context_window);
        let invalid = [
            self.spec.metadata.context_window,
            self.spec.metadata.max_context_window,
            self.spec.max_output_tokens,
            self.spec.metadata.auto_compact_token_limit,
            override_limit,
        ]
        .contains(&Some(0))
            || self
                .spec
                .metadata
                .context_window
                .zip(self.spec.metadata.max_context_window)
                .is_some_and(|(current, maximum)| current > maximum);
        let capacity = self.spec.metadata.max_context_window.or(window);
        let fallback_limit = match default_policy {
            AutoCompactDefaultPolicy::Bundled => None,
            AutoCompactDefaultPolicy::UnbundledOrManual => {
                Some(DEFAULT_FALLBACK_AUTO_COMPACT_LIMIT)
            }
        };
        let default_ceiling = window.map(ninety_percent);
        let configured_default = self
            .spec
            .metadata
            .auto_compact_token_limit
            .or(fallback_limit);
        let default_limit = match (configured_default, default_ceiling) {
            (Some(limit), Some(ceiling)) => Some(limit.min(ceiling)),
            (limit, ceiling) => limit.or(ceiling),
        };
        let requested = override_limit.or(default_limit);
        let maximum = capacity.map(ninety_percent);
        let effective = requested.map(|limit| maximum.map_or(limit, |max| limit.min(max)));
        ModelContextResolution {
            unavailable: invalid.then_some(ModelContextUnavailable::InvalidParameters),
            context_window: capacity,
            auto_compact_limit: effective.filter(|limit| !invalid && *limit > 0),
            adjustment: (effective != requested).then_some(ModelContextAdjustment::SafetyLimit),
        }
    }

    pub fn max_auto_compact_override(&self) -> Option<u64> {
        self.spec
            .metadata
            .max_context_window
            .or(self.spec.metadata.context_window)
            .map(ninety_percent)
    }

    /// A manually entered model starts with unknown capacities.
    pub fn compatible(model_id: &str) -> Self {
        Self {
            spec: ModelSpec {
                metadata: super::ModelMetadata {
                    model_id: model_id.to_owned(),
                    ..Default::default()
                },
                ..Default::default()
            },
            rates: Default::default(),
            observation: None,
            declarations: Vec::new(),
            extensions: Map::new(),
        }
    }

    pub fn effort_parameter(&self) -> Option<&ModelParameter> {
        self.spec.parameters.iter().find(|p| p.name == "effort")
    }

    /// 返回 effort 参数的候选值字符串列表（GUI 下拉渲染用）。
    /// 若模型未声明 effort 参数，返回空 Vec。
    pub fn supported_efforts(&self) -> Vec<String> {
        self.effort_parameter()
            .map(|parameter| parameter.candidates.clone())
            .unwrap_or_default()
    }

    /// 返回模型声明的默认 effort；未声明默认时使用候选首项。
    pub fn default_effort(&self) -> Option<String> {
        self.effort_parameter()
            .and_then(|parameter| parameter.default_candidate(None))
    }
}

fn has_duplicates<T: PartialEq>(values: &[T]) -> bool {
    values
        .iter()
        .enumerate()
        .any(|(index, value)| values[..index].contains(value))
}

fn ninety_percent(tokens: u64) -> u64 {
    (u128::from(tokens) * 9 / 10) as u64
}

//! Frozen historical-only nested wire used for cached model discovery migration.

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use std::collections::{BTreeMap, HashMap};

use pl_studio_config::document_wire::is_default;

/// Schema 34 model document. Values introduced by the provider stay inside the Codex base.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ModelDeclaration34 {
    pub base: serde_json::Map<String, serde_json::Value>,
    #[serde(default, skip_serializing_if = "serde_json::Map::is_empty")]
    pub extra: serde_json::Map<String, serde_json::Value>,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ConnectionMode {
    WebSocket,
    #[default]
    Http,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ModelInfo {
    pub model_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub observation: Option<ModelObservation>,
    pub display_name: String,
    pub description: Option<String>,

    pub context_window: Option<u64>,
    pub max_context_window: Option<u64>,
    pub auto_compact_token_limit: Option<u64>,

    pub default_temperature: Option<f32>,
    pub max_output_tokens: Option<u64>,
    pub pricing: ModelPricing,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub parameters: Vec<ModelParameter>,

    pub binding: ModelBinding,

    #[serde(default)]
    pub capabilities: ModelCapabilities,

    #[serde(default)]
    pub truncation_policy: TruncationPolicy,

    #[serde(default)]
    pub base_instructions: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
#[serde(deny_unknown_fields)]
pub struct ModelBinding {
    pub transport: ModelTransportProfile,
    pub request: ModelRequestProfile,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ModelTransportProfile {
    pub protocol: WireApi,
    pub supported_connection_modes: Vec<ConnectionMode>,
    pub default_connection_mode: ConnectionMode,
}

impl Default for ModelTransportProfile {
    fn default() -> Self {
        Self {
            protocol: WireApi::ChatCompletions,
            supported_connection_modes: vec![ConnectionMode::Http],
            default_connection_mode: ConnectionMode::Http,
        }
    }
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ModelRequestProfile {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub api_model: Option<String>,
    #[serde(default, skip_serializing_if = "HashMap::is_empty")]
    pub headers: HashMap<String, String>,
    #[serde(default, skip_serializing_if = "Map::is_empty")]
    pub body: Map<String, Value>,
    pub protocol: ModelProtocolOptions,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub media: Vec<ModelMediaInputProfile>,
    #[serde(default, skip_serializing_if = "is_default")]
    pub media_mix_policy: MediaMixPolicy,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "api", rename_all = "camelCase")]
pub enum ModelProtocolOptions {
    Responses(ResponsesRequestOptions),
    ChatCompletions(ChatRequestOptions),
}

impl Default for ModelProtocolOptions {
    fn default() -> Self {
        Self::ChatCompletions(ChatRequestOptions::default())
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
#[serde(deny_unknown_fields)]
pub struct ResponsesRequestOptions {
    pub programmatic_tool_calling: bool,
    pub max_tokens_field: ResponsesMaxTokensField,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
#[serde(deny_unknown_fields)]
pub struct ChatRequestOptions {
    pub parallel_tool_calls: bool,
    pub max_tokens_field: MaxTokensField,
    pub include_usage: bool,
    pub tool_stream: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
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

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MaxTokensField {
    #[default]
    MaxTokens,
    MaxCompletionTokens,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ResponsesMaxTokensField {
    #[default]
    Omit,
    MaxOutputTokens,
    MaxTokens,
    MaxCompletionTokens,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TruncationPolicy {
    pub mode: TruncationMode,
    pub limit: u64,
}

impl Default for TruncationPolicy {
    fn default() -> Self {
        Self {
            mode: TruncationMode::Bytes,
            limit: 10_000,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum TruncationMode {
    Bytes,
    Tokens,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ModelCapabilities {
    #[serde(default)]
    pub streaming: bool,
    #[serde(default)]
    pub temperature: bool,
    #[serde(default)]
    pub reasoning: bool,
    #[serde(default)]
    pub web_search: bool,
    #[serde(default)]
    pub input: Vec<ModelInputCapability>,
    #[serde(default)]
    pub output: Vec<ModelModality>,
    #[serde(default)]
    pub tools: ToolCapabilities,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub interleaved: Option<ReasoningInterleaved>,
    #[serde(default)]
    pub prompt_cache: PromptCacheModelCapabilities,
    #[serde(default, rename = "instructionSnapshotOverrides")]
    pub instruction_snapshot_overrides: bool,
    #[serde(default, rename = "nativeContextFamily")]
    pub native_context_family: Option<String>,
}

impl Default for ModelCapabilities {
    fn default() -> Self {
        Self {
            streaming: true,
            temperature: true,
            reasoning: false,
            web_search: false,
            input: vec![ModelInputCapability {
                modality: ModelModality::Text,
                sources: Vec::new(),
                limits: ModelInputLimits::default(),
            }],
            output: vec![ModelModality::Text],
            tools: ToolCapabilities {
                function_calling: true,
                ..ToolCapabilities::default()
            },
            interleaved: None,
            prompt_cache: PromptCacheModelCapabilities::default(),
            instruction_snapshot_overrides: false,
            native_context_family: None,
        }
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PromptCacheModelCapabilities {
    #[serde(default)]
    pub cache_write_tokens: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ModelModality {
    Text,
    Image,
    Audio,
    Video,
    File,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ModelInputCapability {
    pub modality: ModelModality,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub sources: Vec<ModelInputSource>,
    #[serde(default)]
    pub limits: ModelInputLimits,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ModelInputSource {
    Local,
    RemoteUrl,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ModelInputLimits {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_count: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_bytes: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_total_bytes: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_width: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_height: Option<u32>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub media_types: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ToolCapabilities {
    #[serde(default)]
    pub function_calling: bool,
    #[serde(default)]
    pub parallel_tool_calls: bool,
    #[serde(default)]
    pub custom_tools: bool,
    #[serde(default)]
    pub freeform_tools: bool,
    #[serde(default)]
    pub programmatic_tool_calling: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ReasoningInterleaved {
    pub field: ReasoningInterleavedField,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ReasoningInterleavedField {
    Reasoning,
    ReasoningContent,
    ReasoningDetails,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum ModelMetadataField {
    DisplayName,
    Description,
    ContextWindow,
    MaxContextWindow,
    AutoCompactTokenLimit,
    MaxOutputTokens,
    DefaultTemperature,
    Input,
    Output,
    Streaming,
    Temperature,
    Reasoning,
    WebSearch,
    FunctionCalling,
    ParallelToolCalls,
    CustomTools,
    FreeformTools,
    ProgrammaticToolCalling,
    Parameters,
    Interleaved,
    PromptCache,
    InstructionSnapshotOverrides,
    NativeContextFamily,
    TruncationPolicy,
    BaseInstructions,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ModelObservation {
    pub fields: BTreeMap<ModelMetadataField, u64>,

    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub budgets: BTreeMap<ModelMetadataField, Option<u64>>,

    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub parameter_defaults: BTreeMap<String, ModelParameterDefaultObservation>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub price_order: Option<u64>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ModelParameterDefaultObservation {
    pub value: Option<String>,
    pub order: u64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
#[serde(deny_unknown_fields)]
pub struct ModelParameter {
    pub name: String,

    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub label: Option<String>,

    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub default: Option<String>,

    pub candidates: Vec<String>,

    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub wire: BTreeMap<String, ParameterWire>,
}

#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
#[serde(deny_unknown_fields)]
pub struct ParameterWire {
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub set: Vec<WireAssignment>,

    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub remove: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
#[serde(deny_unknown_fields)]
pub struct WireAssignment {
    pub path: String,

    pub value: Value,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
#[serde(deny_unknown_fields)]
pub struct TokenPriceTier {
    pub input_from: u64,
    pub input_until: Option<u64>,
    pub output_from: u64,
    pub output_until: Option<u64>,
    pub input_per_mtok: serde_json::Value,
    pub output_per_mtok: serde_json::Value,
    pub cache_read_per_mtok: Option<serde_json::Value>,
    pub cache_write_per_mtok: Option<serde_json::Value>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
#[serde(deny_unknown_fields)]
pub struct DailyPriceWindow {
    pub start_minute: u16,
    pub end_minute: u16,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
#[serde(deny_unknown_fields)]
pub struct WeeklyPriceAdjustment {
    pub utc_offset_minutes: i16,

    pub weekdays: Vec<u8>,
    pub windows: Vec<DailyPriceWindow>,
    pub multiplier: serde_json::Value,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(
    tag = "kind",
    rename_all = "camelCase",
    rename_all_fields = "camelCase"
)]
pub enum ModelPricing {
    #[default]
    Unknown,
    Rates {
        currency: String,
        tiers: Vec<TokenPriceTier>,
        weekly_adjustment: Option<Box<WeeklyPriceAdjustment>>,
        source: String,
        verified_at: i64,
    },
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WireApi {
    Responses,
    #[default]
    ChatCompletions,
}

impl From<ModelInfo> for ModelDeclaration34 {
    fn from(mut model: ModelInfo) -> Self {
        let effort = model
            .parameters
            .iter()
            .position(|p| p.name == "effort")
            .map(|i| model.parameters.remove(i));
        let default_binding = model.binding.transport == Default::default()
            && model.binding.request
                == ModelRequestProfile {
                    protocol: ModelProtocolOptions::ChatCompletions(ChatRequestOptions {
                        include_usage: true,
                        ..Default::default()
                    }),
                    ..Default::default()
                };
        // Historical config used TOML's absence for None, including nested price and
        // capability fields. Encode those groups through their original TOML contract.
        let mut capabilities = serde_json::json!(
            toml::Value::try_from(&model.capabilities).expect("schema 33 capabilities")
        );
        let mut price = serde_json::to_value(&model.pricing).expect("schema 33 pricing");
        prune_null_fields(&mut price);
        let default_capabilities = model.capabilities == Default::default();
        let default_price = model.pricing == ModelPricing::Unknown;
        let default_truncation = model.truncation_policy == Default::default();
        let mut old = serde_json::to_value(model).expect("schema 33 DTO supports JSON");
        let mut old = std::mem::take(old.as_object_mut().expect("schema 33 model object"));
        let mut base = serde_json::Map::new();
        base.insert(
            "slug".into(),
            old.remove("model_id").expect("required model ID"),
        );
        for key in [
            "display_name",
            "description",
            "context_window",
            "max_context_window",
            "auto_compact_token_limit",
            "truncation_policy",
        ] {
            if let Some(value) = old.remove(key).filter(|v| !v.is_null()) {
                base.insert(key.into(), value);
            }
        }
        // An empty historical label represented the absence of a display override.
        if base
            .get("display_name")
            .and_then(|v| v.as_str())
            .is_some_and(str::is_empty)
        {
            base.remove("display_name");
        }
        if let Some(text) = old
            .remove("base_instructions")
            .filter(|v| v.as_str().is_some_and(|s| !s.is_empty()))
        {
            base.insert(
                "model_messages".into(),
                serde_json::json!({"instructions_template": text}),
            );
        }
        if let Some(parameter) = effort {
            base.insert(
                "supported_reasoning_levels".into(),
                serde_json::json!(
                    parameter
                        .candidates
                        .into_iter()
                        .map(|effort| serde_json::json!({"effort": effort}))
                        .collect::<Vec<_>>()
                ),
            );
            if let Some(default) = parameter.default {
                base.insert("default_reasoning_level".into(), default.into());
            }
            if let Some(label) = parameter.label {
                old.insert("effort_label".into(), label.into());
            }
            if !parameter.wire.is_empty() {
                old.insert("effort_wire".into(), serde_json::json!(parameter.wire));
            }
        }
        if default_binding {
            // A schema 33 hand-written Chat binding can belong to a Responses account.
            old.insert(
                "binding".into(),
                serde_json::json!({"transport": {"protocol": "chat_completions"}}),
            );
        }
        if default_capabilities {
            old.remove("capabilities");
        } else {
            if let Some(tools) = capabilities
                .get_mut("tools")
                .and_then(|t| t.as_object_mut())
                && let Some(parallel) = tools.remove("parallel_tool_calls")
            {
                base.insert("supports_parallel_tool_calls".into(), parallel);
            }
            old.insert("capabilities".into(), capabilities);
        }
        if default_price {
            old.remove("pricing");
        } else {
            old.insert("pricing".into(), price);
        }
        if default_truncation {
            base.remove("truncation_policy");
        }
        old.remove("observation");
        old.retain(|_, v| !v.is_null());
        Self { base, extra: old }
    }
}

fn prune_null_fields(value: &mut serde_json::Value) {
    match value {
        serde_json::Value::Object(fields) => {
            fields.retain(|_, value| !value.is_null());
            fields.values_mut().for_each(prune_null_fields);
        }
        serde_json::Value::Array(values) => values.iter_mut().for_each(prune_null_fields),
        _ => {}
    }
}

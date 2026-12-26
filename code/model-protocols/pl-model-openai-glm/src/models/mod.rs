//! Zhipu GLM 内建模型目录：通用 API 走 Chat Completions HTTP（effort 联动 thinking wire），
//! Coding Plan 的 OpenAI Response 协议端点走 Responses HTTP（effort 透传 `reasoning.effort`）。

use pl_model_wire::model::pricing::{ModelPricing, TokenPriceTier};
use pl_model_wire::model::{ModelMetadata, TruncationPolicy};
use std::collections::BTreeMap;

use serde_json::Value;

use pl_model_wire::model::capabilities::{
    ModelCapabilities, ModelInputCapability, ModelInputSource, ModelModality,
    PromptCacheModelCapabilities, ReasoningInterleaved, ToolCapabilities,
};
use pl_model_wire::model::family::{ModelFamily, ModelInstanceSpec};
use pl_model_wire::model::info::{
    CatalogModel, MediaWireFormat, ModelRequestProfile, ModelTransportProfile, TruncationMode,
};
use pl_model_wire::model::parameter::{ModelParameter, ParameterWire, WireAssignment};

const ZHIPU_GLM_DEFAULT_MODEL_MODEL_IDS: &[&str] = &[
    "glm-5.3",
    "glm-5.3-flash",
    "glm-5.2",
    "glm-5",
    "glm-5-turbo",
    "glm-4.7",
    "glm-4.7-flashx",
    "glm-4.7-flash",
];

pub fn zhipu_default_model_ids() -> &'static [&'static str] {
    ZHIPU_GLM_DEFAULT_MODEL_MODEL_IDS
}

const ZHIPU_GLM_RESPONSES_DEFAULT_MODEL_MODEL_IDS: &[&str] = &["glm-5.3", "glm-5.3-flash"];

pub fn zhipu_responses_default_model_ids() -> &'static [&'static str] {
    ZHIPU_GLM_RESPONSES_DEFAULT_MODEL_MODEL_IDS
}

mod glm_4_1v_thinking_flash;
mod glm_4_1v_thinking_flashx;
mod glm_4_5_air;
mod glm_4_5_airx;
mod glm_4_5_flash;
mod glm_4_6;
mod glm_4_6v;
mod glm_4_6v_flash;
mod glm_4_7;
mod glm_4_7_flash;
mod glm_4_7_flashx;
mod glm_4_flash_250414;
mod glm_4_flashx_250414;
mod glm_4_long;
mod glm_4v_flash;
mod glm_5;
mod glm_5_2;
mod glm_5_3;
mod glm_5_3_flash;
mod glm_5_turbo;
mod glm_5v_turbo;

struct Definition {
    id: &'static str,
    name: &'static str,
    description: &'static str,
    context: u64,
    max_output_tokens: Option<u64>,
    tiers: &'static [TokenPriceTier],
}

impl Definition {
    fn instantiate(&self, family: &ModelFamily) -> CatalogModel {
        let pricing = if self.tiers.is_empty() {
            None
        } else {
            Some(pl_model_wire::model::StandardTariff {
                reference_only: false,
                requires_cache_write_usage: false,
                model_identity: pl_model_wire::model::CanonicalModelId::new("zhipu", self.id)
                    .expect("catalog identity"),
                pricing: ModelPricing::rates(
                    pl_model_wire::model::Currency::new("CNY").expect("catalog currency"),
                    self.tiers.to_vec(),
                ),
                source: pl_model_wire::model::TariffSource {
                    kind: pl_model_wire::model::TariffSourceKind::Official,
                    reference: "https://open.bigmodel.cn/pricing".into(),
                    verified_at: 1_788_566_400,
                    service_tier: None,
                    version: None,
                    effective_from: None,
                    effective_until: None,
                },
            })
        };
        let mut standard_tariffs: Vec<_> = pricing.into_iter().collect();
        // The international USD reference does not imply a mainland account is billed in USD.
        let international = match self.id {
            "glm-5.3" | "glm-5.2" => Some(("1.4", "4.4", "0.26")),
            "glm-5.3-flash" => Some(("0.15", "0.50", "0.03")),
            "glm-5" => Some(("1", "3.2", "0.2")),
            "glm-5-turbo" => Some(("1.2", "4", "0.24")),
            "glm-4.7" | "glm-4.6" => Some(("0.6", "2.2", "0.11")),
            "glm-4.7-flash" | "glm-4.6v-flash" | "glm-4.5-flash" => Some(("0", "0", "0")),
            "glm-4.7-flashx" => Some(("0.07", "0.4", "0.01")),
            "glm-4.6v" => Some(("0.3", "0.9", "0.05")),
            "glm-4.5-air" => Some(("0.2", "1.1", "0.03")),
            "glm-4.5-airx" => Some(("1.1", "4.5", "0.22")),
            _ => None,
        };
        if let Some((input, output, cached)) = international {
            use pl_model_wire::model::{
                CanonicalModelId, Currency, StandardTariff, TariffSource, TariffSourceKind,
                parse_decimal,
            };
            let decimal = |value| parse_decimal(value).expect("static catalog rate");
            let (reference, verified_at) = match self.id {
                // Z.AI publishes this model's USD rates on its provider endpoint.
                "glm-5-turbo" => (
                    "https://openrouter.ai/api/v1/models/z-ai/glm-5-turbo/endpoints",
                    1_797_206_400,
                ),
                _ => ("https://docs.z.ai/guides/overview/pricing", 1_796_601_600),
            };
            standard_tariffs.push(StandardTariff {
                reference_only: true,
                requires_cache_write_usage: false,
                model_identity: CanonicalModelId::new("zhipu", self.id).expect("catalog identity"),
                pricing: ModelPricing::rates(
                    Currency::new("USD").expect("catalog currency"),
                    vec![TokenPriceTier::flat(
                        decimal(input),
                        decimal(output),
                        Some(decimal(cached)),
                        None,
                    )],
                ),
                source: TariffSource {
                    kind: TariffSourceKind::Official,
                    reference: reference.into(),
                    verified_at,
                    service_tier: None,
                    version: None,
                    effective_from: None,
                    effective_until: None,
                },
            });
        }
        family.instantiate(ModelInstanceSpec {
            provider_id: "zhipu",
            model_id: self.id,
            display_name: self.name,
            description: self.description,
            context_window: self.context,
            max_context_window: self.context,
            max_output_tokens: self.max_output_tokens,
            standard_tariffs,
        })
    }
}

const fn context_tiers(mut short: TokenPriceTier, mut long: TokenPriceTier) -> [TokenPriceTier; 2] {
    short.input_until = Some(32_000);
    long.input_from = 32_000;
    [short, long]
}

const fn context_output_tiers(
    mut short: TokenPriceTier,
    mut medium: TokenPriceTier,
    mut long: TokenPriceTier,
) -> [TokenPriceTier; 3] {
    short.input_until = Some(32_000);
    short.output_until = Some(200);
    medium.input_until = Some(32_000);
    medium.output_from = 200;
    long.input_from = 32_000;
    [short, medium, long]
}

pub fn models() -> Vec<CatalogModel> {
    let zhipu_glm53 = zhipu_glm53_family();
    let zhipu_glm53_flash = zhipu_glm53_flash_family();
    let zhipu_glm52 = zhipu_glm52_family();
    let zhipu_text = zhipu_text_family();
    let zhipu_vision = zhipu_vision_family();
    vec![
        glm_5_3::MODEL.instantiate(&zhipu_glm53),
        glm_5_3_flash::MODEL.instantiate(&zhipu_glm53_flash),
        glm_5_2::MODEL.instantiate(&zhipu_glm52),
        glm_5::MODEL.instantiate(&zhipu_text),
        glm_5_turbo::MODEL.instantiate(&zhipu_text),
        glm_4_7::MODEL.instantiate(&zhipu_text),
        glm_4_7_flashx::MODEL.instantiate(&zhipu_text),
        glm_4_6::MODEL.instantiate(&zhipu_text),
        glm_4_5_air::MODEL.instantiate(&zhipu_text),
        glm_4_5_airx::MODEL.instantiate(&zhipu_text),
        glm_4_long::MODEL.instantiate(&zhipu_text),
        glm_4_flashx_250414::MODEL.instantiate(&zhipu_text),
        glm_4_7_flash::MODEL.instantiate(&zhipu_text),
        glm_4_5_flash::MODEL.instantiate(&zhipu_text),
        glm_4_flash_250414::MODEL.instantiate(&zhipu_text),
        glm_5v_turbo::MODEL.instantiate(&zhipu_vision),
        glm_4_6v::MODEL.instantiate(&zhipu_vision),
        glm_4_1v_thinking_flashx::MODEL.instantiate(&zhipu_vision),
        glm_4_6v_flash::MODEL.instantiate(&zhipu_vision),
        glm_4_1v_thinking_flash::MODEL.instantiate(&zhipu_vision),
        glm_4v_flash::MODEL.instantiate(&zhipu_vision),
    ]
}

// ---- 家族预设 ----

fn zhipu_text_family() -> ModelFamily {
    zhipu_chat_family(zhipu_text_capabilities(), zhipu_plain_effort_parameter())
}

fn zhipu_glm52_family() -> ModelFamily {
    zhipu_chat_family(zhipu_text_capabilities(), zhipu_glm52_effort_parameter())
}

fn zhipu_glm53_family() -> ModelFamily {
    let mut family = zhipu_chat_family(zhipu_text_capabilities(), zhipu_glm53_effort_parameter());
    if let pl_model_wire::model::ProtocolModel::ChatCompletions(options) =
        &mut family.request_profile.protocol
    {
        options.tool_stream = true;
    }
    family
}

/// GLM-5.3-Flash 与 GLM-5.3 共用 effort wire，但官方归类为原生多模态模型。
fn zhipu_glm53_flash_family() -> ModelFamily {
    let mut family = zhipu_chat_family(zhipu_vision_capabilities(), zhipu_glm53_effort_parameter());
    if let pl_model_wire::model::ProtocolModel::ChatCompletions(options) =
        &mut family.request_profile.protocol
    {
        options.tool_stream = true;
    }
    family.request_profile = family.request_profile.with_image_media(
        MediaWireFormat::ChatImageUrl,
        pl_model_wire::model::MediaSendOrder::RemoteUrlFirst,
    );
    family
}

fn zhipu_vision_family() -> ModelFamily {
    let mut family = zhipu_chat_family(zhipu_vision_capabilities(), zhipu_plain_effort_parameter());
    family.request_profile = family.request_profile.with_image_media(
        MediaWireFormat::ChatImageUrl,
        pl_model_wire::model::MediaSendOrder::RemoteUrlFirst,
    );
    family
}

/// Zhipu Chat 家族共享骨架：Chat Completions HTTP + parallel tool calls base profile。
fn zhipu_chat_family(
    capabilities: ModelCapabilities,
    effort_parameter: ModelParameter,
) -> ModelFamily {
    ModelFamily {
        capabilities,
        metadata: ModelMetadata {
            supports_parallel_tool_calls: Some(true),
            truncation_policy: TruncationPolicy {
                mode: TruncationMode::Tokens,
                limit: 10_000,
            },
            ..Default::default()
        },
        parameters: vec![effort_parameter],
        transport: ModelTransportProfile::chat_completions_http(),
        request_profile: chat_parallel_request_profile(),
    }
}

fn chat_parallel_request_profile() -> ModelRequestProfile {
    ModelRequestProfile {
        protocol: pl_model_wire::model::ProtocolModel::ChatCompletions(
            pl_model_wire::model::ChatRequestOptions {
                interleaved: Some(ReasoningInterleaved {
                    field: pl_model_wire::model::reasoning_fields::REASONING_CONTENT,
                }),
                parallel_tool_calls: true,
                ..Default::default()
            },
        ),
        ..ModelRequestProfile::default()
    }
}

// ---- effort 参数声明 ----

/// Zhipu 普通模型 effort：候选值按弱到强 none/enabled，映射 `thinking.type` 开关。
fn zhipu_plain_effort_parameter() -> ModelParameter {
    ModelParameter {
        candidate_display_names: Default::default(),
        default: None,
        name: "effort".to_string(),
        label: None,
        candidates: vec!["none".to_string(), "enabled".to_string()],
        wire: BTreeMap::from([
            (
                "enabled".to_string(),
                ParameterWire {
                    set: vec![
                        WireAssignment {
                            path: "thinking.type".to_string(),
                            value: Value::String("enabled".to_string()),
                        },
                        WireAssignment {
                            path: "thinking.clear_thinking".to_string(),
                            value: Value::Bool(false),
                        },
                    ],
                    remove: Vec::new(),
                },
            ),
            (
                "none".to_string(),
                ParameterWire {
                    set: vec![WireAssignment {
                        path: "thinking.type".to_string(),
                        value: Value::String("disabled".to_string()),
                    }],
                    remove: Vec::new(),
                },
            ),
        ]),
    }
}

/// GLM-5.2 effort：候选值按弱到强 none/high/max，联动 `reasoning_effort` 与 `thinking`。
fn zhipu_glm52_effort_parameter() -> ModelParameter {
    ModelParameter {
        candidate_display_names: Default::default(),
        default: None,
        name: "effort".to_string(),
        label: None,
        candidates: vec!["none".to_string(), "high".to_string(), "max".to_string()],
        wire: BTreeMap::from([
            ("high".to_string(), glm_reasoning_effort_wire("high")),
            ("max".to_string(), glm_reasoning_effort_wire("max")),
            (
                "none".to_string(),
                ParameterWire {
                    set: vec![WireAssignment {
                        path: "thinking.type".to_string(),
                        value: Value::String("disabled".to_string()),
                    }],
                    remove: vec!["reasoning_effort".to_string()],
                },
            ),
        ]),
    }
}

/// GLM-5.3 effort：候选值按弱到强 low/high/max，三档共用「始终思考」wire，仅切换 reasoning_effort。
fn zhipu_glm53_effort_parameter() -> ModelParameter {
    ModelParameter {
        candidate_display_names: Default::default(),
        default: None,
        name: "effort".to_string(),
        label: None,
        candidates: vec!["low".to_string(), "high".to_string(), "max".to_string()],
        wire: BTreeMap::from([
            ("high".to_string(), glm_reasoning_effort_wire("high")),
            ("low".to_string(), glm_reasoning_effort_wire("low")),
            ("max".to_string(), glm_reasoning_effort_wire("max")),
        ]),
    }
}

/// GLM-5.2/GLM-5.3 共用 wire：设 reasoning_effort + 开启 thinking。
fn glm_reasoning_effort_wire(effort: &str) -> ParameterWire {
    ParameterWire {
        set: vec![
            WireAssignment {
                path: "reasoning_effort".to_string(),
                value: Value::String(effort.to_string()),
            },
            WireAssignment {
                path: "thinking.type".to_string(),
                value: Value::String("enabled".to_string()),
            },
            WireAssignment {
                path: "thinking.clear_thinking".to_string(),
                value: Value::Bool(false),
            },
        ],
        remove: Vec::new(),
    }
}

// ---- 能力矩阵 ----

fn zhipu_text_capabilities() -> ModelCapabilities {
    zhipu_capabilities(vec![ModelInputCapability::text()])
}

fn zhipu_vision_capabilities() -> ModelCapabilities {
    zhipu_capabilities(vec![
        ModelInputCapability::text(),
        ModelInputCapability::media(
            ModelModality::Image,
            vec![ModelInputSource::Local, ModelInputSource::RemoteUrl],
        ),
    ])
}

fn zhipu_capabilities(input: Vec<ModelInputCapability>) -> ModelCapabilities {
    ModelCapabilities {
        streaming: true,
        temperature: false,
        reasoning: true,
        web_search: false,
        input,
        output: vec![ModelModality::Text],
        tools: ToolCapabilities {
            function_calling: true,
            custom_tools: false,
            freeform_tools: false,
            programmatic_tool_calling: false,
        },

        prompt_cache: PromptCacheModelCapabilities::default(),
        instruction_snapshot_overrides: false,
        native_context_family: None,
    }
}

// ---- Coding Plan Responses 目录 ----

/// Coding Plan 的 OpenAI Response 协议端点当前按官方文档只承载 GLM-5.3 与 GLM-5.3-Flash。
pub fn responses_models() -> Vec<CatalogModel> {
    vec![
        glm_5_3::MODEL.instantiate(&zhipu_responses_text_family()),
        glm_5_3_flash::MODEL.instantiate(&zhipu_responses_flash_family()),
    ]
}

fn zhipu_responses_text_family() -> ModelFamily {
    zhipu_responses_family(zhipu_text_capabilities(), false)
}

fn zhipu_responses_flash_family() -> ModelFamily {
    zhipu_responses_family(zhipu_vision_capabilities(), true)
}

/// Coding Plan Responses 家族骨架：Responses HTTP + `reasoning.effort` wire。
fn zhipu_responses_family(capabilities: ModelCapabilities, image: bool) -> ModelFamily {
    let mut capabilities = capabilities;
    capabilities.web_search = true;
    let mut request_profile = ModelRequestProfile::responses();
    if image {
        request_profile = request_profile.with_image_media(
            MediaWireFormat::ResponsesInputImage,
            pl_model_wire::model::MediaSendOrder::RemoteUrlFirst,
        );
    }
    ModelFamily {
        capabilities,
        metadata: ModelMetadata {
            supports_parallel_tool_calls: Some(true),
            truncation_policy: TruncationPolicy {
                mode: TruncationMode::Tokens,
                limit: 10_000,
            },
            ..Default::default()
        },
        parameters: vec![pl_model_wire::model::effort_parameter(
            "reasoning.effort",
            &["low", "high", "max"],
            None,
        )],
        transport: ModelTransportProfile::responses_http(),
        request_profile,
    }
    .with_responses_files(
        &["application/pdf"],
        pl_model_wire::model::MediaSendOrder::RemoteUrlFirst,
    )
}

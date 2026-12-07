use std::sync::LazyLock;

use pl_model_wire::model::{
    BundledModelDefinition, MediaSendOrder, ModelDefinitionError,
    capabilities::{
        ModelCapabilities, ModelInputCapability, ModelInputLimits, ModelInputSource, ModelModality,
        ReasoningInterleaved, ToolCapabilities,
    },
    effort_parameter,
    family::{ModelFamily, ModelInstanceSpec},
    info::{MediaWireFormat, ModelRequestProfile, ModelTransportProfile, TruncationMode},
    pricing::{DailyPriceWindow, ModelPricing, TokenPriceTier, WeeklyPriceAdjustment},
    reasoning_fields::REASONING_CONTENT,
};
use pl_model_wire::model::{CodexModel, TruncationPolicy};
use serde_json::{Map, Value};

const FLASH: &str = "deepseek-flash";
const CONTEXT: u64 = 1_000_000;
const MAX_OUTPUT_TOKENS: Option<u64> = Some(384_000);

fn pricing(model: &str, rate: TokenPriceTier) -> Option<pl_model_wire::model::StandardTariff> {
    Some(pl_model_wire::model::StandardTariff {
        model_identity: pl_model_wire::model::CanonicalModelId::new("deepseek", model)
            .expect("catalog identity"),
        pricing: ModelPricing::Rates {
            currency: pl_model_wire::model::Currency::new("CNY").expect("catalog currency"),
            tiers: vec![rate],
            weekly_adjustment: Some(WeeklyPriceAdjustment {
                utc_offset_minutes: 8 * 60,
                weekdays: vec![1, 2, 3, 4, 5],
                windows: vec![
                    DailyPriceWindow {
                        start_minute: 9 * 60,
                        end_minute: 12 * 60,
                    },
                    DailyPriceWindow {
                        start_minute: 14 * 60,
                        end_minute: 18 * 60,
                    },
                ],
                multiplier: pl_model_wire::model::Decimal::from_parts(20, 0, 0, false, 1),
            }),
        },
        source: pl_model_wire::model::TariffSource {
            kind: pl_model_wire::model::TariffSourceKind::Official,
            reference: "https://api-docs.deepseek.com/zh-cn/quick_start/pricing/".into(),
            verified_at: 1_789_084_800,
            service_tier: None,
            version: None,
        },
    })
}

fn text_family() -> ModelFamily {
    let mut request_profile = ModelRequestProfile::responses();
    request_profile.body.insert(
        "thinking".into(),
        Value::Object(Map::from_iter([(
            "type".into(),
            Value::String("enabled".into()),
        )])),
    );
    ModelFamily {
        capabilities: ModelCapabilities {
            temperature: false,
            reasoning: true,
            interleaved: Some(ReasoningInterleaved {
                field: REASONING_CONTENT,
            }),
            instruction_snapshot_overrides: true,
            tools: ToolCapabilities {
                function_calling: true,
                ..Default::default()
            },
            ..ModelCapabilities::text_only()
        },
        base: CodexModel {
            supports_parallel_tool_calls: Some(true),
            truncation_policy: TruncationPolicy {
                mode: TruncationMode::Tokens,
                limit: 10_000,
            },
            ..Default::default()
        },
        parameters: vec![effort_parameter(
            "reasoning_effort",
            &["low", "high", "max"],
            None,
        )],
        transport: ModelTransportProfile::responses_http(),
        request_profile,
    }
    .with_responses_files(
        &["text/plain", "application/pdf"],
        MediaSendOrder::ProviderFileFirst,
    )
}

fn image_family(mut family: ModelFamily) -> ModelFamily {
    const MAX_IMAGE_BYTES: u64 = 32 * 1024 * 1024;
    family.capabilities.input.push(ModelInputCapability {
        modality: ModelModality::Image,
        sources: vec![ModelInputSource::Local, ModelInputSource::RemoteUrl],
        limits: ModelInputLimits {
            max_count: Some(600),
            max_bytes: Some(MAX_IMAGE_BYTES),
            max_total_bytes: Some(MAX_IMAGE_BYTES),
            max_width: Some(4096),
            max_height: Some(4096),
            media_types: ["image/jpeg", "image/png", "image/gif", "image/webp"]
                .map(str::to_owned)
                .to_vec(),
        },
    });
    family
        .request_profile
        .media
        .extend(pl_model_wire::model::image_media_profiles(
            MediaWireFormat::ResponsesInputImage,
            MediaSendOrder::ProviderFileFirst,
        ));
    family
}

static CATALOG: LazyLock<Result<BundledModelDefinition, ModelDefinitionError>> =
    LazyLock::new(|| {
        let text = text_family();
        let flash = image_family(text.clone()).instantiate(ModelInstanceSpec {
            model_id: FLASH,
            display_name: "DeepSeek V4.1 Flash",
            description: "DeepSeek fast multimodal reasoning model with thinking mode.",
            context_window: CONTEXT,
            max_context_window: CONTEXT,
            max_output_tokens: MAX_OUTPUT_TOKENS,
            pricing: pricing(
                FLASH,
                TokenPriceTier::flat(
                    pl_model_wire::model::Decimal::from_parts(10, 0, 0, false, 1),
                    pl_model_wire::model::Decimal::from_parts(40, 0, 0, false, 1),
                    Some(pl_model_wire::model::Decimal::from_parts(2, 0, 0, false, 2)),
                    None,
                ),
            ),
        });
        let pro = text.instantiate(ModelInstanceSpec {
            model_id: "deepseek-v4-pro",
            display_name: "DeepSeek V4 Pro",
            description: "DeepSeek flagship reasoning model with thinking mode.",
            context_window: CONTEXT,
            max_context_window: CONTEXT,
            max_output_tokens: MAX_OUTPUT_TOKENS,
            pricing: pricing(
                "deepseek-v4-pro",
                TokenPriceTier::flat(
                    pl_model_wire::model::Decimal::from_parts(45, 0, 0, false, 1),
                    pl_model_wire::model::Decimal::from_parts(135, 0, 0, false, 1),
                    Some(pl_model_wire::model::Decimal::from_parts(
                        15, 0, 0, false, 2,
                    )),
                    None,
                ),
            ),
        });
        BundledModelDefinition::new(vec![flash, pro], FLASH, Some("high"))
    });

pub fn bundled_definition() -> Result<BundledModelDefinition, ModelDefinitionError> {
    CATALOG.clone()
}

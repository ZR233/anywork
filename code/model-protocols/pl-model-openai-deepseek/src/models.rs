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

fn pricing(
    model: &str,
    cny: TokenPriceTier,
    usd: (&str, &str, &str),
) -> Vec<pl_model_wire::model::StandardTariff> {
    use pl_model_wire::model::{
        CanonicalModelId, Currency, Decimal, StandardTariff, TariffSource, TariffSourceKind,
        parse_decimal,
    };

    // 国办发明电〔2025〕7号, https://www.beijing.gov.cn/zhengce/zhengcefagui/202511/t20251104_4258873.html
    // The provider excludes public holidays and weekends (even make-up work weekends).
    let excluded_dates = [
        "2026-01-01",
        "2026-01-02",
        "2026-01-03",
        "2026-02-15",
        "2026-02-16",
        "2026-02-17",
        "2026-02-18",
        "2026-02-19",
        "2026-02-20",
        "2026-02-21",
        "2026-02-22",
        "2026-02-23",
        "2026-04-04",
        "2026-04-05",
        "2026-04-06",
        "2026-05-01",
        "2026-05-02",
        "2026-05-03",
        "2026-05-04",
        "2026-05-05",
        "2026-06-19",
        "2026-06-20",
        "2026-06-21",
        "2026-09-25",
        "2026-09-26",
        "2026-09-27",
        "2026-10-01",
        "2026-10-02",
        "2026-10-03",
        "2026-10-04",
        "2026-10-05",
        "2026-10-06",
        "2026-10-07",
    ];
    let schedule = WeeklyPriceAdjustment {
        utc_offset_minutes: 0,
        time_zone: Some("Asia/Shanghai".into()),
        effective_from: None,
        effective_until: None,
        excluded_dates: excluded_dates.into_iter().map(String::from).collect(),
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
        multiplier: Decimal::TWO,
    };
    let decimal = |value| parse_decimal(value).expect("static catalog rate");
    let (input, output, cached) = usd;
    [
        (
            "CNY",
            "https://api-docs.deepseek.com/zh-cn/quick_start/pricing/",
            cny,
        ),
        (
            "USD",
            "https://api-docs.deepseek.com/quick_start/pricing/",
            TokenPriceTier::flat(decimal(input), decimal(output), Some(decimal(cached)), None),
        ),
    ]
    .into_iter()
    .map(|(currency, source, tier)| StandardTariff {
        reference_only: currency != "CNY",
        requires_cache_write_usage: false,
        model_identity: CanonicalModelId::new("deepseek", model).expect("catalog identity"),
        pricing: ModelPricing::rates(
            Currency::new(currency).expect("catalog currency"),
            vec![tier],
        )
        .with_weekly_adjustment(schedule.clone()),
        source: TariffSource {
            kind: TariffSourceKind::Official,
            reference: source.into(),
            verified_at: 1_796_601_600,
            service_tier: None,
            version: Some("2026 holiday calendar (国办发明电〔2025〕7号)".into()),
            // Do not imply the definition was effective before it was verified, or price 2027
            // requests without a verified holiday calendar.
            effective_from: Some(1_796_601_600),
            effective_until: Some(1_798_732_800), // 2027-01-01 00:00 Asia/Shanghai
        },
    })
    .collect()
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
            standard_tariffs: pricing(
                FLASH,
                TokenPriceTier::flat(
                    pl_model_wire::model::Decimal::from_parts(10, 0, 0, false, 1),
                    pl_model_wire::model::Decimal::from_parts(40, 0, 0, false, 1),
                    Some(pl_model_wire::model::Decimal::from_parts(2, 0, 0, false, 2)),
                    None,
                ),
                ("0.15", "0.6", "0.003"),
            ),
        });
        let pro = text.instantiate(ModelInstanceSpec {
            model_id: "deepseek-v4-pro",
            display_name: "DeepSeek V4 Pro",
            description: "DeepSeek flagship reasoning model with thinking mode.",
            context_window: CONTEXT,
            max_context_window: CONTEXT,
            max_output_tokens: MAX_OUTPUT_TOKENS,
            standard_tariffs: pricing(
                "deepseek-v4-pro",
                TokenPriceTier::flat(
                    pl_model_wire::model::Decimal::from_parts(45, 0, 0, false, 1),
                    pl_model_wire::model::Decimal::from_parts(135, 0, 0, false, 1),
                    Some(pl_model_wire::model::Decimal::from_parts(
                        15, 0, 0, false, 2,
                    )),
                    None,
                ),
                ("0.66", "1.98", "0.022"),
            ),
        });
        BundledModelDefinition::new(vec![flash, pro], FLASH, Some("high"))
    });

pub fn bundled_definition() -> Result<BundledModelDefinition, ModelDefinitionError> {
    CATALOG.clone()
}

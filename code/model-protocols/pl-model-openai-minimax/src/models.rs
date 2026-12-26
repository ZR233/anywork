use pl_model_wire::model::{family::ModelInstanceSpec, *};

use crate::endpoint::Region;

pub const RECOMMENDED_MODEL: &str = "MiniMax-M4";
pub const MODEL_IDS: &[&str] = &[RECOMMENDED_MODEL, "MiniMax-M3.1-Flash"];

pub(crate) const EFFORTS: [&str; 5] = ["low", "medium", "high", "xhigh", "max"];
pub(crate) const IMAGE_BYTES: u64 = 10_000_000;
pub(crate) const DIRECT_VIDEO_BYTES: u64 = 50_000_000;
pub(crate) const UPLOAD_VIDEO_BYTES: u64 = 512_000_000;
pub(crate) const REQUEST_BYTES: u64 = 128_000_000;
pub(crate) const VIDEO_TYPES: &[&str] = &[
    "video/mp4",
    "video/x-msvideo",
    "video/quicktime",
    "video/x-matroska",
];

pub fn models(region: Region) -> Vec<CatalogModel> {
    const VERIFIED_AT: i64 = 1_796_601_600; // 2026-12-07 UTC
    const CONTEXT_WINDOW: u64 = 1_000_000;
    const COMPACTION_HEADROOM: u64 = 2_048;
    let usd = (
        "USD",
        "https://platform.minimax.io/docs/pricing/overview.md",
        [("0.80", "3.10", "0.05"), ("0.15", "0.60", "0.015")],
    );
    let cny = (
        "CNY",
        "https://platform.minimax.cn/docs/pricing/overview.md",
        [("5.00", "20.00", "0.30"), ("1.00", "4.00", "0.10")],
    );
    let market_rates = match region {
        Region::Global => [usd, cny],
        Region::China => [cny, usd],
    };
    let family = family();
    MODEL_IDS
        .iter()
        .zip([
            ("MiniMax M4", "MiniMax flagship chat model.", 262_144),
            ("MiniMax M3.1 Flash", "MiniMax Flash chat model.", 524_288),
        ])
        .enumerate()
        .map(
            |(index, (&model_id, (display_name, description, max_output_tokens)))| {
                let mut model = family.instantiate(ModelInstanceSpec {
                    provider_id: "minimax",
                    model_id,
                    display_name,
                    description,
                    context_window: CONTEXT_WINDOW,
                    max_context_window: CONTEXT_WINDOW,
                    max_output_tokens: Some(max_output_tokens),
                    standard_tariffs: market_rates
                        .iter()
                        .enumerate()
                        .map(|(market, &(currency, source, rates))| {
                            let (input, output, read) = rates[index];
                            StandardTariff {
                                reference_only: market != 0,
                                requires_cache_write_usage: false,
                                model_identity: CanonicalModelId::new("minimax", model_id)
                                    .expect("catalog identity"),
                                pricing: ModelPricing::rates(
                                    Currency::new(currency).expect("catalog currency"),
                                    vec![TokenPriceTier::flat(
                                        parse_decimal(input).expect("catalog input rate"),
                                        parse_decimal(output).expect("catalog output rate"),
                                        Some(parse_decimal(read).expect("catalog cache read rate")),
                                        None,
                                    )],
                                ),
                                source: TariffSource {
                                    kind: TariffSourceKind::Official,
                                    reference: source.into(),
                                    verified_at: VERIFIED_AT,
                                    service_tier: None,
                                    version: None,
                                    effective_from: None,
                                    effective_until: None,
                                },
                            }
                        })
                        .collect(),
                });
                // Reserve the ordinary request's output budget plus MiniMax Code 0.8.0 headroom.
                model.spec.metadata.auto_compact_token_limit =
                    Some(CONTEXT_WINDOW - (max_output_tokens + COMPACTION_HEADROOM));
                model
            },
        )
        .collect()
}

fn family() -> ModelFamily {
    use MediaRepresentation::{DataUrl, ProviderFile, RemoteUrl};
    let media = |modality, wire, order: &[MediaRepresentation]| ModelMediaInputProfile {
        modality,
        wire,
        first_send: order.to_vec(),
        replay: order
            .iter()
            .copied()
            .filter(|method| *method != RemoteUrl)
            .collect(),
    };
    ModelFamily {
        capabilities: ModelCapabilities {
            streaming: true,
            temperature: false,
            reasoning: true,
            input: vec![
                ModelInputCapability::text(),
                input(
                    ModelModality::Image,
                    200,
                    IMAGE_BYTES,
                    &["image/jpeg", "image/png", "image/gif", "image/webp"],
                ),
                input(ModelModality::Video, 20, 128 * 1024 * 1024, VIDEO_TYPES),
            ],
            output: vec![ModelModality::Text],
            tools: ToolCapabilities {
                function_calling: true,
                ..Default::default()
            },

            ..Default::default()
        },
        metadata: ModelMetadata {
            supports_parallel_tool_calls: Some(false),
            truncation_policy: TruncationPolicy {
                mode: TruncationMode::Tokens,
                limit: 10_000,
            },
            ..Default::default()
        },
        parameters: vec![ModelParameter {
            name: "effort".into(),
            label: Some("Reasoning effort".into()),
            default: Some("max".into()),
            candidates: EFFORTS.map(str::to_owned).to_vec(),
            candidate_display_names: Default::default(),
            wire: EFFORTS
                .into_iter()
                .map(|effort| (effort.to_owned(), wire_set_one("reasoning_effort", effort)))
                .collect(),
        }],
        transport: ModelTransportProfile::chat_completions_http(),
        request_profile: ModelRequestProfile {
            protocol: chat_options(),
            media: vec![
                media(
                    ModelModality::Image,
                    MediaWireFormat::ChatImageUrl,
                    &[RemoteUrl, DataUrl],
                ),
                media(
                    ModelModality::Video,
                    MediaWireFormat::ChatVideoUrl,
                    &[RemoteUrl, ProviderFile, DataUrl],
                ),
            ],
            ..Default::default()
        },
    }
}

pub(crate) fn chat_options() -> ProtocolModel {
    ProtocolModel::ChatCompletions(ChatRequestOptions {
        interleaved: Some(ReasoningInterleaved {
            field: reasoning_fields::REASONING_CONTENT,
        }),
        max_tokens_field: MaxTokensField::MaxCompletionTokens,
        include_usage: true,
        ..Default::default()
    })
}

fn input(
    modality: ModelModality,
    count: u32,
    bytes: u64,
    media_types: &[&str],
) -> ModelInputCapability {
    let mut input = ModelInputCapability::media(
        modality,
        vec![ModelInputSource::Local, ModelInputSource::RemoteUrl],
    );
    input.limits.max_count = Some(count);
    input.limits.max_bytes = Some(bytes);
    input.limits.media_types = media_types.iter().map(|mime| (*mime).into()).collect();
    input
}

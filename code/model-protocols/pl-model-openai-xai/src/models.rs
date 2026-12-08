use std::sync::LazyLock;

use pl_model_wire::model::{
    BundledModelDefinition, CodexModel, MediaSendOrder, ModelDefinition, ModelDefinitionError,
    TruncationPolicy,
    capabilities::{
        ModelCapabilities, ModelInputCapability, ModelInputLimits, ModelInputSource, ModelModality,
        ToolCapabilities,
    },
    effort_parameter,
    family::{ModelFamily, ModelInstanceSpec},
    info::{MediaWireFormat, ModelRequestProfile, ModelTransportProfile, TruncationMode},
    pricing::{ModelPricing, TokenPriceTier},
};

const RECOMMENDED_MODEL: &str = "grok-4.7";
const COMMON_EFFORTS: &[&str] = &["low", "medium", "high", "xhigh"];
const COMMON_RATES: [TokenPriceTier; 2] = context_tiers(
    TokenPriceTier::flat(
        pl_model_wire::model::Decimal::from_parts(20, 0, 0, false, 1),
        pl_model_wire::model::Decimal::from_parts(60, 0, 0, false, 1),
        Some(pl_model_wire::model::Decimal::from_parts(5, 0, 0, false, 1)),
        None,
    ),
    TokenPriceTier::flat(
        pl_model_wire::model::Decimal::from_parts(40, 0, 0, false, 1),
        pl_model_wire::model::Decimal::from_parts(120, 0, 0, false, 1),
        Some(pl_model_wire::model::Decimal::from_parts(
            10, 0, 0, false, 1,
        )),
        None,
    ),
);

const fn context_tiers(
    mut standard: TokenPriceTier,
    mut extended: TokenPriceTier,
) -> [TokenPriceTier; 2] {
    let threshold = 200_000;
    standard.input_until = Some(threshold);
    extended.input_from = threshold;
    [standard, extended]
}

struct Definition {
    id: &'static str,
    name: &'static str,
    description: &'static str,
    context: u64,
    efforts: &'static [&'static str],
    rates: [TokenPriceTier; 2],
}

const MODELS: &[Definition] = &[
    Definition {
        id: RECOMMENDED_MODEL,
        name: "Grok 4.7",
        description: "xAI flagship model for coding, agentic tool calling and knowledge work.",
        context: 500_000,
        efforts: COMMON_EFFORTS,
        rates: COMMON_RATES,
    },
    Definition {
        id: "grok-4.6",
        name: "Grok 4.6",
        description: "xAI coding and agentic model with the same context and rates as Grok 4.7.",
        context: 500_000,
        efforts: COMMON_EFFORTS,
        rates: COMMON_RATES,
    },
    Definition {
        id: "grok-4.5",
        name: "Grok 4.5",
        description: "xAI coding and engineering model. xhigh effort is treated as high by the provider.",
        context: 500_000,
        efforts: &["low", "medium", "high"],
        rates: context_tiers(
            TokenPriceTier::flat(
                pl_model_wire::model::Decimal::from_parts(20, 0, 0, false, 1),
                pl_model_wire::model::Decimal::from_parts(60, 0, 0, false, 1),
                Some(pl_model_wire::model::Decimal::from_parts(3, 0, 0, false, 1)),
                None,
            ),
            TokenPriceTier::flat(
                pl_model_wire::model::Decimal::from_parts(40, 0, 0, false, 1),
                pl_model_wire::model::Decimal::from_parts(120, 0, 0, false, 1),
                Some(pl_model_wire::model::Decimal::from_parts(6, 0, 0, false, 1)),
                None,
            ),
        ),
    },
    Definition {
        id: "grok-4.3",
        name: "Grok 4.3",
        description: "xAI long-context model with configurable reasoning, including none.",
        context: 1_000_000,
        efforts: &["none", "low", "medium", "high", "xhigh"],
        rates: context_tiers(
            TokenPriceTier::flat(
                pl_model_wire::model::Decimal::from_parts(125, 0, 0, false, 2),
                pl_model_wire::model::Decimal::from_parts(25, 0, 0, false, 1),
                Some(pl_model_wire::model::Decimal::from_parts(2, 0, 0, false, 1)),
                None,
            ),
            TokenPriceTier::flat(
                pl_model_wire::model::Decimal::from_parts(25, 0, 0, false, 1),
                pl_model_wire::model::Decimal::from_parts(50, 0, 0, false, 1),
                Some(pl_model_wire::model::Decimal::from_parts(4, 0, 0, false, 1)),
                None,
            ),
        ),
    },
    Definition {
        id: "grok-build-0.1",
        name: "Grok Build 0.1",
        description: "xAI fast model for agentic coding workflows.",
        context: 256_000,
        efforts: &[],
        rates: context_tiers(
            TokenPriceTier::flat(
                pl_model_wire::model::Decimal::from_parts(10, 0, 0, false, 1),
                pl_model_wire::model::Decimal::from_parts(20, 0, 0, false, 1),
                Some(pl_model_wire::model::Decimal::from_parts(2, 0, 0, false, 1)),
                None,
            ),
            TokenPriceTier::flat(
                pl_model_wire::model::Decimal::from_parts(20, 0, 0, false, 1),
                pl_model_wire::model::Decimal::from_parts(40, 0, 0, false, 1),
                Some(pl_model_wire::model::Decimal::from_parts(4, 0, 0, false, 1)),
                None,
            ),
        ),
    },
];

impl Definition {
    fn instantiate(&self, family: &ModelFamily) -> ModelDefinition {
        let mut model = family.instantiate(ModelInstanceSpec {
            model_id: self.id,
            display_name: self.name,
            description: self.description,
            context_window: self.context,
            max_context_window: self.context,
            max_output_tokens: None,
            standard_tariffs: vec![pl_model_wire::model::StandardTariff {
                reference_only: false,
                requires_cache_write_usage: false,
                model_identity: pl_model_wire::model::CanonicalModelId::new("xai", self.id)
                    .expect("catalog identity"),
                pricing: ModelPricing::Rates {
                    currency: pl_model_wire::model::Currency::new("USD").expect("catalog currency"),
                    tiers: self.rates.to_vec(),
                    weekly_adjustment: None,
                },
                source: pl_model_wire::model::TariffSource {
                    kind: pl_model_wire::model::TariffSourceKind::Official,
                    reference: "https://docs.x.ai/developers/pricing".into(),
                    verified_at: if self.id == "grok-build-0.1" {
                        1_760_227_200
                    } else {
                        1_796_601_600
                    },
                    service_tier: None,
                    version: None,
                    effective_from: None,
                    effective_until: None,
                },
            }],
        });
        if !self.efforts.is_empty() {
            model.extra.capabilities.reasoning = true;
            model.set_parameters(vec![effort_parameter(
                "reasoning.effort",
                self.efforts,
                None,
            )]);
        }
        model
    }
}

fn family() -> ModelFamily {
    ModelFamily {
        capabilities: ModelCapabilities {
            temperature: false,
            input: vec![
                ModelInputCapability::text(),
                ModelInputCapability {
                    modality: ModelModality::Image,
                    sources: vec![ModelInputSource::Local, ModelInputSource::RemoteUrl],
                    limits: ModelInputLimits {
                        max_bytes: Some(20 * 1024 * 1024),
                        media_types: vec!["image/jpeg".into(), "image/png".into()],
                        ..Default::default()
                    },
                },
            ],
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
        parameters: Vec::new(),
        transport: ModelTransportProfile::responses_http(),
        request_profile: ModelRequestProfile::responses().with_image_media(
            MediaWireFormat::ResponsesInputImage,
            MediaSendOrder::RemoteUrlFirst,
        ),
    }
}

static CATALOG: LazyLock<Result<BundledModelDefinition, ModelDefinitionError>> =
    LazyLock::new(|| {
        let family = family();
        let models = MODELS
            .iter()
            .map(|model| model.instantiate(&family))
            .collect();
        BundledModelDefinition::new(models, RECOMMENDED_MODEL, Some("high"))
    });

pub fn bundled_definition() -> Result<BundledModelDefinition, ModelDefinitionError> {
    CATALOG.clone()
}

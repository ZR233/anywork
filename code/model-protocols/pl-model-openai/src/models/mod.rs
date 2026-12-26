use std::sync::LazyLock;

use pl_model_wire::model::{
    BundledModelDefinition, CatalogModel, ModelDefinitionError, ModelMetadata, TruncationPolicy,
    capabilities::{
        ModelCapabilities, ModelInputCapability, ModelInputLimits, ModelInputSource, ModelModality,
        ToolCapabilities,
    },
    effort_parameter,
    family::{ModelFamily, ModelInstanceSpec},
    info::{
        MediaRepresentation, MediaWireFormat, ModelMediaInputProfile, ModelRequestProfile,
        ModelTransportProfile, ProtocolModel, ResponsesRequestOptions, TruncationMode,
    },
    pricing::{ModelPricing, TokenPriceTier},
};

mod gpt_5_6_luna;
mod gpt_5_6_sol;
mod gpt_5_6_terra;
mod gpt_6_1_sol;
mod gpt_6_1_terra;
mod gpt_6_2_astra;
mod gpt_6_2_sol;
mod gpt_6_3_astra;
mod gpt_6_astra;
mod gpt_6_luna;
mod gpt_6_sol;

const EXTENDED_CONTEXT: u64 = 1_050_000;
const STANDARD_CONTEXT: u64 = 272_000;
const COMMON_EFFORTS: &[&str] = &["low", "medium", "high", "xhigh", "max"];
const OPTIONAL_EFFORTS: &[&str] = &["none", "low", "medium", "high", "xhigh", "max"];
const PRICING_SOURCE: &str = "https://developers.openai.com/api/docs/pricing";
// Cache-write charges depend on retention; aggregated write usage is not a
// retention observation. No built-in tier advertises an unconditional write rate.
const ASTRA_TIERS: [TokenPriceTier; 2] = context_tiers(
    TokenPriceTier::flat(
        pl_model_wire::model::Decimal::from_parts(80, 0, 0, false, 1),
        pl_model_wire::model::Decimal::from_parts(400, 0, 0, false, 1),
        Some(pl_model_wire::model::Decimal::from_parts(4, 0, 0, false, 1)),
        None,
    ),
    TokenPriceTier::flat(
        pl_model_wire::model::Decimal::from_parts(160, 0, 0, false, 1),
        pl_model_wire::model::Decimal::from_parts(600, 0, 0, false, 1),
        Some(pl_model_wire::model::Decimal::from_parts(8, 0, 0, false, 1)),
        None,
    ),
);
const SOL_TIERS: [TokenPriceTier; 2] = context_tiers(
    TokenPriceTier::flat(
        pl_model_wire::model::Decimal::from_parts(20, 0, 0, false, 1),
        pl_model_wire::model::Decimal::from_parts(100, 0, 0, false, 1),
        Some(pl_model_wire::model::Decimal::from_parts(1, 0, 0, false, 1)),
        None,
    ),
    TokenPriceTier::flat(
        pl_model_wire::model::Decimal::from_parts(40, 0, 0, false, 1),
        pl_model_wire::model::Decimal::from_parts(150, 0, 0, false, 1),
        Some(pl_model_wire::model::Decimal::from_parts(2, 0, 0, false, 1)),
        None,
    ),
);

const fn context_tiers(
    mut standard: TokenPriceTier,
    mut extended: TokenPriceTier,
) -> [TokenPriceTier; 2] {
    let threshold = STANDARD_CONTEXT + 1;
    standard.input_until = Some(threshold);
    extended.input_from = threshold;
    [standard, extended]
}

struct Definition {
    id: &'static str,
    name: &'static str,
    description: &'static str,
    context: u64,
    max_output_tokens: Option<u64>,
    auto_compact_token_limit: Option<u64>,
    efforts: &'static [&'static str],
    default_effort: Option<&'static str>,
    cache_write_tokens: bool,
    tiers: [TokenPriceTier; 2],
    pricing_source: &'static str,
    verified_at: i64,
}

impl Definition {
    fn instantiate(&self, family: &ModelFamily) -> CatalogModel {
        let mut model = family.instantiate(ModelInstanceSpec {
            provider_id: "openai",
            model_id: self.id,
            display_name: self.name,
            description: self.description,
            context_window: self.context,
            max_context_window: self.context,
            max_output_tokens: self.max_output_tokens,
            standard_tariffs: vec![pl_model_wire::model::StandardTariff {
                reference_only: false,
                requires_cache_write_usage: self.cache_write_tokens,
                model_identity: pl_model_wire::model::CanonicalModelId::new("openai", self.id)
                    .expect("catalog identity"),
                pricing: ModelPricing::Rates {
                    currency: pl_model_wire::model::Currency::new("USD").expect("catalog currency"),
                    tiers: self.tiers.to_vec(),
                    weekly_adjustment: None,
                },
                source: pl_model_wire::model::TariffSource {
                    kind: pl_model_wire::model::TariffSourceKind::Official,
                    reference: self.pricing_source.into(),
                    verified_at: match self.id {
                        "gpt-6.2-astra" | "gpt-6.2-sol" | "gpt-6-astra" | "gpt-6.1-sol"
                        | "gpt-6.1-terra" | "gpt-6-luna" => 1_796_601_600,
                        _ => self.verified_at,
                    },
                    service_tier: None,
                    version: None,
                    effective_from: None,
                    effective_until: None,
                },
            }],
        });
        if self.id == gpt_6_3_astra::MODEL.id {
            model
                .spec
                .capabilities
                .input
                .push(pl_model_wire::discovery::responses_audio_input());
            model
                .spec
                .binding
                .request
                .media
                .push(pl_model_wire::discovery::responses_audio_profile());
        }
        model.spec.metadata.auto_compact_token_limit = self.auto_compact_token_limit;
        model.spec.capabilities.prompt_cache.cache_write_tokens = self.cache_write_tokens;
        model.spec.parameters = vec![effort_parameter(
            "reasoning.effort",
            self.efforts,
            self.default_effort,
        )];
        model
    }
}

fn family() -> ModelFamily {
    let sources = vec![ModelInputSource::Local, ModelInputSource::RemoteUrl];
    let media = |modality, wire| ModelMediaInputProfile {
        modality,
        wire,
        first_send: vec![MediaRepresentation::RemoteUrl, MediaRepresentation::DataUrl],
        replay: vec![MediaRepresentation::DataUrl],
    };
    ModelFamily {
        capabilities: ModelCapabilities {
            temperature: false,
            reasoning: true,
            web_search: true,
            input: vec![
                ModelInputCapability::text(),
                ModelInputCapability::media(ModelModality::Image, sources.clone()),
                ModelInputCapability {
                    modality: ModelModality::File,
                    sources,
                    limits: ModelInputLimits {
                        max_bytes: Some(50_000_000),
                        max_total_bytes: Some(50_000_000),
                        media_types: vec!["application/pdf".into(), "text/plain".into()],
                        ..Default::default()
                    },
                },
            ],
            tools: ToolCapabilities {
                function_calling: true,
                custom_tools: true,
                freeform_tools: true,
                programmatic_tool_calling: true,
            },
            ..ModelCapabilities::text_only()
        },
        metadata: ModelMetadata {
            supports_parallel_tool_calls: Some(true),

            truncation_policy: TruncationPolicy {
                mode: TruncationMode::Tokens,
                limit: 10_000,
            },
            ..Default::default()
        },
        parameters: Vec::new(),
        transport: ModelTransportProfile::responses_websocket(),
        request_profile: ModelRequestProfile {
            protocol: ProtocolModel::Responses(ResponsesRequestOptions {
                support_verbosity: Some(true),
                programmatic_tool_calling: true,
                include_encrypted_reasoning: true,
                ..Default::default()
            }),
            media: vec![
                media(ModelModality::Image, MediaWireFormat::ResponsesInputImage),
                media(ModelModality::File, MediaWireFormat::ResponsesInputFile),
            ],
            ..Default::default()
        },
    }
}

static CATALOG: LazyLock<Result<BundledModelDefinition, ModelDefinitionError>> =
    LazyLock::new(|| {
        let family = family();
        let models = [
            gpt_6_3_astra::MODEL,
            gpt_6_2_astra::MODEL,
            gpt_6_2_sol::MODEL,
            gpt_6_astra::MODEL,
            gpt_6_1_sol::MODEL,
            gpt_6_sol::MODEL,
            gpt_6_1_terra::MODEL,
            gpt_6_luna::MODEL,
            gpt_5_6_sol::MODEL,
            gpt_5_6_terra::MODEL,
            gpt_5_6_luna::MODEL,
        ]
        .iter()
        .map(|model| model.instantiate(&family))
        .collect();
        BundledModelDefinition::new(models, gpt_6_2_sol::MODEL.id, Some("medium"))
    });

pub fn bundled_definition() -> Result<BundledModelDefinition, ModelDefinitionError> {
    CATALOG.clone()
}

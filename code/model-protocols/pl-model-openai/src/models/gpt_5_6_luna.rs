use super::{
    COMMON_EFFORTS, Definition, PRICING_SOURCE, STANDARD_CONTEXT, TokenPriceTier, context_tiers,
};

pub(super) const MODEL: Definition = Definition {
    id: "gpt-5.6-luna",
    name: "GPT-5.6 Luna",
    description: "Fast and affordable agentic coding model.",
    context: STANDARD_CONTEXT,
    max_output_tokens: None,
    auto_compact_token_limit: None,
    efforts: COMMON_EFFORTS,
    default_effort: None,
    cache_write_tokens: true,
    tiers: context_tiers(
        TokenPriceTier::flat(
            pl_model_wire::model::Decimal::from_parts(2, 0, 0, false, 1),
            pl_model_wire::model::Decimal::from_parts(12, 0, 0, false, 1),
            Some(pl_model_wire::model::Decimal::from_parts(
                3749838852, 4656612, 0, false, 18,
            )),
            Some(pl_model_wire::model::Decimal::from_parts(
                25, 0, 0, false, 2,
            )),
        ),
        TokenPriceTier::flat(
            pl_model_wire::model::Decimal::from_parts(4, 0, 0, false, 1),
            pl_model_wire::model::Decimal::from_parts(2515861502, 4190951, 0, false, 16),
            Some(pl_model_wire::model::Decimal::from_parts(
                2467954689, 931322, 0, false, 17,
            )),
            Some(pl_model_wire::model::Decimal::from_parts(5, 0, 0, false, 1)),
        ),
    ),
    pricing_source: PRICING_SOURCE,
    verified_at: 1_788_566_400,
};

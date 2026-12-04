use super::{
    Definition, EXTENDED_CONTEXT, OPTIONAL_EFFORTS, PRICING_SOURCE, TokenPriceTier, context_tiers,
};

pub(super) const MODEL: Definition = Definition {
    id: "gpt-6-sol",
    name: "GPT-6 Sol",
    description: "Built to power complex coding and agentic workflows.",
    context: EXTENDED_CONTEXT,
    max_output_tokens: Some(128_000),
    auto_compact_token_limit: None,
    efforts: OPTIONAL_EFFORTS,
    default_effort: None,
    cache_write_tokens: true,
    tiers: context_tiers(
        TokenPriceTier::flat(
            pl_model_wire::model::Decimal::from_parts(20, 0, 0, false, 1),
            pl_model_wire::model::Decimal::from_parts(100, 0, 0, false, 1),
            Some(pl_model_wire::model::Decimal::from_parts(2, 0, 0, false, 1)),
            Some(pl_model_wire::model::Decimal::from_parts(
                25, 0, 0, false, 1,
            )),
        ),
        TokenPriceTier::flat(
            pl_model_wire::model::Decimal::from_parts(40, 0, 0, false, 1),
            pl_model_wire::model::Decimal::from_parts(150, 0, 0, false, 1),
            Some(pl_model_wire::model::Decimal::from_parts(4, 0, 0, false, 1)),
            Some(pl_model_wire::model::Decimal::from_parts(
                50, 0, 0, false, 1,
            )),
        ),
    ),
    pricing_source: PRICING_SOURCE,
    verified_at: 1_788_566_400,
};

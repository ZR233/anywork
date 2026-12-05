use super::{
    COMMON_EFFORTS, Definition, EXTENDED_CONTEXT, PRICING_SOURCE, TokenPriceTier, context_tiers,
};

pub(super) const MODEL: Definition = Definition {
    id: "gpt-6-astra",
    name: "GPT-6 Astra",
    description: "OpenAI flagship model for complex reasoning, coding and agent tasks.",
    context: EXTENDED_CONTEXT,
    max_output_tokens: Some(128_000),
    auto_compact_token_limit: None,
    efforts: COMMON_EFFORTS,
    default_effort: None,
    cache_write_tokens: true,
    tiers: context_tiers(
        TokenPriceTier::flat(
            pl_model_wire::model::Decimal::from_parts(100, 0, 0, false, 1),
            pl_model_wire::model::Decimal::from_parts(500, 0, 0, false, 1),
            Some(pl_model_wire::model::Decimal::from_parts(
                10, 0, 0, false, 1,
            )),
            Some(pl_model_wire::model::Decimal::from_parts(
                125, 0, 0, false, 1,
            )),
        ),
        TokenPriceTier::flat(
            pl_model_wire::model::Decimal::from_parts(200, 0, 0, false, 1),
            pl_model_wire::model::Decimal::from_parts(750, 0, 0, false, 1),
            Some(pl_model_wire::model::Decimal::from_parts(
                20, 0, 0, false, 1,
            )),
            Some(pl_model_wire::model::Decimal::from_parts(
                250, 0, 0, false, 1,
            )),
        ),
    ),
    pricing_source: PRICING_SOURCE,
    verified_at: 1_788_566_400,
};

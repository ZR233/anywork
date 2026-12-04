use super::{
    Definition, EXTENDED_CONTEXT, OPTIONAL_EFFORTS, PRICING_SOURCE, TokenPriceTier, context_tiers,
};

pub(super) const MODEL: Definition = Definition {
    id: "gpt-6-luna",
    name: "GPT-6 Luna",
    description: "Efficient model for focused, high-volume tasks.",
    context: EXTENDED_CONTEXT,
    max_output_tokens: Some(128_000),
    auto_compact_token_limit: None,
    efforts: OPTIONAL_EFFORTS,
    default_effort: None,
    cache_write_tokens: true,
    tiers: context_tiers(
        TokenPriceTier::flat(
            pl_model_wire::model::Decimal::from_parts(1, 0, 0, false, 1),
            pl_model_wire::model::Decimal::from_parts(5, 0, 0, false, 1),
            Some(pl_model_wire::model::Decimal::from_parts(
                1874919426, 2328306, 0, false, 18,
            )),
            Some(pl_model_wire::model::Decimal::from_parts(
                125, 0, 0, false, 3,
            )),
        ),
        TokenPriceTier::flat(
            pl_model_wire::model::Decimal::from_parts(2, 0, 0, false, 1),
            pl_model_wire::model::Decimal::from_parts(75, 0, 0, false, 2),
            Some(pl_model_wire::model::Decimal::from_parts(
                3749838852, 4656612, 0, false, 18,
            )),
            Some(pl_model_wire::model::Decimal::from_parts(
                25, 0, 0, false, 2,
            )),
        ),
    ),
    pricing_source: PRICING_SOURCE,
    verified_at: 1_788_566_400,
};

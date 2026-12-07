use super::{
    COMMON_EFFORTS, Definition, PRICING_SOURCE, STANDARD_CONTEXT, TokenPriceTier, context_tiers,
};

pub(super) const MODEL: Definition = Definition {
    id: "gpt-5.6-sol",
    name: "GPT-5.6 Sol",
    description: "Latest frontier agentic coding model.",
    context: STANDARD_CONTEXT,
    max_output_tokens: None,
    auto_compact_token_limit: None,
    efforts: COMMON_EFFORTS,
    default_effort: None,
    cache_write_tokens: true,
    tiers: context_tiers(
        TokenPriceTier::flat(
            pl_model_wire::model::Decimal::from_parts(40, 0, 0, false, 1),
            pl_model_wire::model::Decimal::from_parts(200, 0, 0, false, 1),
            Some(pl_model_wire::model::Decimal::from_parts(4, 0, 0, false, 1)),
            Some(pl_model_wire::model::Decimal::from_parts(
                50, 0, 0, false, 1,
            )),
        ),
        TokenPriceTier::flat(
            pl_model_wire::model::Decimal::from_parts(80, 0, 0, false, 1),
            pl_model_wire::model::Decimal::from_parts(300, 0, 0, false, 1),
            Some(pl_model_wire::model::Decimal::from_parts(8, 0, 0, false, 1)),
            Some(pl_model_wire::model::Decimal::from_parts(
                100, 0, 0, false, 1,
            )),
        ),
    ),
    pricing_source: PRICING_SOURCE,
    verified_at: 1_788_566_400,
};

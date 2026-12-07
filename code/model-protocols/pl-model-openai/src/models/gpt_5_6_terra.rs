use super::{
    COMMON_EFFORTS, Definition, PRICING_SOURCE, STANDARD_CONTEXT, TokenPriceTier, context_tiers,
};

pub(super) const MODEL: Definition = Definition {
    id: "gpt-5.6-terra",
    name: "GPT-5.6 Terra",
    description: "Balanced agentic coding model for everyday work.",
    context: STANDARD_CONTEXT,
    max_output_tokens: None,
    auto_compact_token_limit: None,
    efforts: COMMON_EFFORTS,
    default_effort: None,
    cache_write_tokens: true,
    tiers: context_tiers(
        TokenPriceTier::flat(
            pl_model_wire::model::Decimal::from_parts(20, 0, 0, false, 1),
            pl_model_wire::model::Decimal::from_parts(120, 0, 0, false, 1),
            Some(pl_model_wire::model::Decimal::from_parts(2, 0, 0, false, 1)),
            Some(pl_model_wire::model::Decimal::from_parts(
                25, 0, 0, false, 1,
            )),
        ),
        TokenPriceTier::flat(
            pl_model_wire::model::Decimal::from_parts(40, 0, 0, false, 1),
            pl_model_wire::model::Decimal::from_parts(180, 0, 0, false, 1),
            Some(pl_model_wire::model::Decimal::from_parts(4, 0, 0, false, 1)),
            Some(pl_model_wire::model::Decimal::from_parts(
                50, 0, 0, false, 1,
            )),
        ),
    ),
    pricing_source: PRICING_SOURCE,
    verified_at: 1_788_566_400,
};

use super::{
    COMMON_EFFORTS, Definition, EXTENDED_CONTEXT, PRICING_SOURCE, TokenPriceTier, context_tiers,
};

pub(super) const MODEL: Definition = Definition {
    id: "gpt-6.2-astra",
    name: "GPT-6.2 Astra",
    description: "OpenAI frontier model for complex reasoning, coding, and professional work.",
    context: EXTENDED_CONTEXT,
    max_output_tokens: Some(128_000),
    auto_compact_token_limit: None,
    efforts: COMMON_EFFORTS,
    default_effort: Some("medium"),
    cache_write_tokens: true,
    tiers: context_tiers(
        TokenPriceTier::flat(
            pl_model_wire::model::Decimal::from_parts(80, 0, 0, false, 1),
            pl_model_wire::model::Decimal::from_parts(400, 0, 0, false, 1),
            Some(pl_model_wire::model::Decimal::from_parts(4, 0, 0, false, 1)),
            Some(pl_model_wire::model::Decimal::from_parts(
                100, 0, 0, false, 1,
            )),
        ),
        TokenPriceTier::flat(
            pl_model_wire::model::Decimal::from_parts(160, 0, 0, false, 1),
            pl_model_wire::model::Decimal::from_parts(600, 0, 0, false, 1),
            Some(pl_model_wire::model::Decimal::from_parts(8, 0, 0, false, 1)),
            Some(pl_model_wire::model::Decimal::from_parts(
                200, 0, 0, false, 1,
            )),
        ),
    ),
    pricing_source: PRICING_SOURCE,
    verified_at: 1_794_960_000,
};

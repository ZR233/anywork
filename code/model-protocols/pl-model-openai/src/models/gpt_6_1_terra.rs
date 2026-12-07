use super::{Definition, EXTENDED_CONTEXT, OPTIONAL_EFFORTS, TokenPriceTier, context_tiers};

pub(super) const MODEL: Definition = Definition {
    id: "gpt-6.1-terra",
    name: "GPT-6.1 Terra",
    description: "OpenAI model for visual reasoning, screen interaction, and natural writing.",
    context: EXTENDED_CONTEXT,
    max_output_tokens: Some(128_000),
    auto_compact_token_limit: None,
    efforts: OPTIONAL_EFFORTS,
    default_effort: Some("medium"),
    cache_write_tokens: true,
    tiers: context_tiers(
        TokenPriceTier::flat(
            pl_model_wire::model::Decimal::from_parts(10, 0, 0, false, 1),
            pl_model_wire::model::Decimal::from_parts(50, 0, 0, false, 1),
            Some(pl_model_wire::model::Decimal::from_parts(5, 0, 0, false, 2)),
            None,
        ),
        TokenPriceTier::flat(
            pl_model_wire::model::Decimal::from_parts(20, 0, 0, false, 1),
            pl_model_wire::model::Decimal::from_parts(75, 0, 0, false, 1),
            Some(pl_model_wire::model::Decimal::from_parts(1, 0, 0, false, 1)),
            None,
        ),
    ),
    pricing_source: "https://developers.openai.com/api/docs/models/gpt-6.1-terra",
    verified_at: 1_793_059_200,
};

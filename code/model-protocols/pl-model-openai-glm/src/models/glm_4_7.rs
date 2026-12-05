use super::{Definition, TokenPriceTier, context_output_tiers};

pub(super) const MODEL: Definition = Definition {
    id: "glm-4.7",
    name: "GLM-4.7",
    description: "Zhipu high-intelligence model for dialogue, reasoning, agents, and coding.",
    context: 200_000,
    max_output_tokens: Some(128_000),
    tiers: &context_output_tiers(
        TokenPriceTier::flat(
            pl_model_wire::model::Decimal::from_parts(20, 0, 0, false, 1),
            pl_model_wire::model::Decimal::from_parts(80, 0, 0, false, 1),
            Some(pl_model_wire::model::Decimal::from_parts(4, 0, 0, false, 1)),
            None,
        ),
        TokenPriceTier::flat(
            pl_model_wire::model::Decimal::from_parts(30, 0, 0, false, 1),
            pl_model_wire::model::Decimal::from_parts(140, 0, 0, false, 1),
            Some(pl_model_wire::model::Decimal::from_parts(6, 0, 0, false, 1)),
            None,
        ),
        TokenPriceTier::flat(
            pl_model_wire::model::Decimal::from_parts(40, 0, 0, false, 1),
            pl_model_wire::model::Decimal::from_parts(160, 0, 0, false, 1),
            Some(pl_model_wire::model::Decimal::from_parts(8, 0, 0, false, 1)),
            None,
        ),
    ),
};

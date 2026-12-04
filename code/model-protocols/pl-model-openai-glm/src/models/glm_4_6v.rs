use super::{Definition, TokenPriceTier, context_tiers};

pub(super) const MODEL: Definition = Definition {
    id: "glm-4.6v",
    name: "GLM-4.6V",
    description: "Zhipu visual reasoning model with native tool calling.",
    context: 128_000,
    max_output_tokens: Some(32_000),
    tiers: &context_tiers(
        TokenPriceTier::flat(
            pl_model_wire::model::Decimal::from_parts(10, 0, 0, false, 1),
            pl_model_wire::model::Decimal::from_parts(30, 0, 0, false, 1),
            Some(pl_model_wire::model::Decimal::from_parts(2, 0, 0, false, 1)),
            None,
        ),
        TokenPriceTier::flat(
            pl_model_wire::model::Decimal::from_parts(20, 0, 0, false, 1),
            pl_model_wire::model::Decimal::from_parts(60, 0, 0, false, 1),
            Some(pl_model_wire::model::Decimal::from_parts(4, 0, 0, false, 1)),
            None,
        ),
    ),
};

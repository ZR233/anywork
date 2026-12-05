use super::{Definition, TokenPriceTier};

pub(super) const MODEL: Definition = Definition {
    id: "glm-4.7-flashx",
    name: "GLM-4.7-FlashX",
    description: "Zhipu lightweight high-speed model for general text tasks.",
    context: 200_000,
    max_output_tokens: Some(128_000),
    tiers: &[TokenPriceTier::flat(
        pl_model_wire::model::Decimal::from_parts(5, 0, 0, false, 1),
        pl_model_wire::model::Decimal::from_parts(30, 0, 0, false, 1),
        Some(pl_model_wire::model::Decimal::from_parts(1, 0, 0, false, 1)),
        None,
    )],
};

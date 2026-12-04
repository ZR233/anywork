use super::{Definition, TokenPriceTier};

pub(super) const MODEL: Definition = Definition {
    id: "glm-4-flash-250414",
    name: "GLM-4-Flash-250414",
    description: "Zhipu free GLM-4 Flash model for long-context multilingual tool use.",
    context: 128_000,
    max_output_tokens: Some(16_000),
    tiers: &[TokenPriceTier::flat(
        pl_model_wire::model::Decimal::from_parts(0, 0, 0, false, 1),
        pl_model_wire::model::Decimal::from_parts(0, 0, 0, false, 1),
        Some(pl_model_wire::model::Decimal::from_parts(0, 0, 0, false, 1)),
        None,
    )],
};

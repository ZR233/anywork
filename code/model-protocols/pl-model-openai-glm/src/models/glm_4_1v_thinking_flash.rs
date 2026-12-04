use super::{Definition, TokenPriceTier};

pub(super) const MODEL: Definition = Definition {
    id: "glm-4.1v-thinking-flash",
    name: "GLM-4.1V-Thinking-Flash",
    description: "Zhipu free visual reasoning model for multi-step analysis.",
    context: 64_000,
    max_output_tokens: Some(16_000),
    tiers: &[TokenPriceTier::flat(
        pl_model_wire::model::Decimal::from_parts(0, 0, 0, false, 1),
        pl_model_wire::model::Decimal::from_parts(0, 0, 0, false, 1),
        Some(pl_model_wire::model::Decimal::from_parts(0, 0, 0, false, 1)),
        None,
    )],
};

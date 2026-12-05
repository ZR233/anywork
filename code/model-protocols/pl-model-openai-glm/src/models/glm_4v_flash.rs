use super::{Definition, TokenPriceTier};

pub(super) const MODEL: Definition = Definition {
    id: "glm-4v-flash",
    name: "GLM-4V-Flash",
    description: "Zhipu free image understanding model with multilingual support.",
    context: 16_000,
    max_output_tokens: Some(1_000),
    tiers: &[TokenPriceTier::flat(
        pl_model_wire::model::Decimal::from_parts(0, 0, 0, false, 1),
        pl_model_wire::model::Decimal::from_parts(0, 0, 0, false, 1),
        Some(pl_model_wire::model::Decimal::from_parts(0, 0, 0, false, 1)),
        None,
    )],
};

use super::{Definition, TokenPriceTier};

pub(super) const MODEL: Definition = Definition {
    id: "glm-4.7-flash",
    name: "GLM-4.7-Flash",
    description: "Zhipu free GLM-4.7 base model.",
    context: 200_000,
    max_output_tokens: Some(128_000),
    tiers: &[TokenPriceTier::flat(
        pl_model_wire::model::Decimal::from_parts(0, 0, 0, false, 1),
        pl_model_wire::model::Decimal::from_parts(0, 0, 0, false, 1),
        Some(pl_model_wire::model::Decimal::from_parts(0, 0, 0, false, 1)),
        None,
    )],
};

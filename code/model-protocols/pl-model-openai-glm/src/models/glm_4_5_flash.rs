use super::{Definition, TokenPriceTier};

pub(super) const MODEL: Definition = Definition {
    id: "glm-4.5-flash",
    name: "GLM-4.5-Flash",
    description: "Zhipu free GLM-4.5 model, marked by the official docs as being phased out.",
    context: 128_000,
    max_output_tokens: Some(96_000),
    tiers: &[TokenPriceTier::flat(
        pl_model_wire::model::Decimal::from_parts(0, 0, 0, false, 1),
        pl_model_wire::model::Decimal::from_parts(0, 0, 0, false, 1),
        Some(pl_model_wire::model::Decimal::from_parts(0, 0, 0, false, 1)),
        None,
    )],
};

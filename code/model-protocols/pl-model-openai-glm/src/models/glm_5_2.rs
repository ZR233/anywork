use super::{Definition, TokenPriceTier};

pub(super) const MODEL: Definition = Definition {
    id: "glm-5.2",
    name: "GLM-5.2",
    description: "Zhipu latest flagship model with stronger coding and long-horizon agent work.",
    context: 1_000_000,
    max_output_tokens: Some(128_000),
    tiers: &[TokenPriceTier::flat(
        pl_model_wire::model::Decimal::from_parts(80, 0, 0, false, 1),
        pl_model_wire::model::Decimal::from_parts(280, 0, 0, false, 1),
        Some(pl_model_wire::model::Decimal::from_parts(
            20, 0, 0, false, 1,
        )),
        None,
    )],
};

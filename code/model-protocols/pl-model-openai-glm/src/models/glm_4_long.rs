use super::{Definition, TokenPriceTier};

pub(super) const MODEL: Definition = Definition {
    id: "glm-4-long",
    name: "GLM-4-Long",
    description: "Zhipu long-context model for very large inputs and memory-heavy tasks.",
    context: 1_000_000,
    max_output_tokens: Some(4_000),
    tiers: &[TokenPriceTier::flat(
        pl_model_wire::model::Decimal::from_parts(10, 0, 0, false, 1),
        pl_model_wire::model::Decimal::from_parts(10, 0, 0, false, 1),
        Some(pl_model_wire::model::Decimal::from_parts(
            10, 0, 0, false, 1,
        )),
        None,
    )],
};

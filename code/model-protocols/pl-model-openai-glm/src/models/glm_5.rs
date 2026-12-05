use super::{Definition, TokenPriceTier, context_tiers};

pub(super) const MODEL: Definition = Definition {
    id: "glm-5",
    name: "GLM-5",
    description: "Zhipu high-intelligence foundation model for coding and agentic planning.",
    context: 200_000,
    max_output_tokens: Some(128_000),
    tiers: &context_tiers(
        TokenPriceTier::flat(
            pl_model_wire::model::Decimal::from_parts(40, 0, 0, false, 1),
            pl_model_wire::model::Decimal::from_parts(180, 0, 0, false, 1),
            Some(pl_model_wire::model::Decimal::from_parts(
                10, 0, 0, false, 1,
            )),
            None,
        ),
        TokenPriceTier::flat(
            pl_model_wire::model::Decimal::from_parts(60, 0, 0, false, 1),
            pl_model_wire::model::Decimal::from_parts(220, 0, 0, false, 1),
            Some(pl_model_wire::model::Decimal::from_parts(
                15, 0, 0, false, 1,
            )),
            None,
        ),
    ),
};

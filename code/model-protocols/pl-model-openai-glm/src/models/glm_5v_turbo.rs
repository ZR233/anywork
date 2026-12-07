use super::{Definition, TokenPriceTier, context_tiers};

pub(super) const MODEL: Definition = Definition {
    id: "glm-5v-turbo",
    name: "GLM-5V-Turbo",
    description: "Zhipu multimodal coding model for visual understanding and agent workflows.",
    context: 200_000,
    max_output_tokens: Some(128_000),
    tiers: &context_tiers(
        TokenPriceTier::flat(
            pl_model_wire::model::Decimal::from_parts(50, 0, 0, false, 1),
            pl_model_wire::model::Decimal::from_parts(220, 0, 0, false, 1),
            Some(pl_model_wire::model::Decimal::from_parts(
                12, 0, 0, false, 1,
            )),
            None,
        ),
        TokenPriceTier::flat(
            pl_model_wire::model::Decimal::from_parts(70, 0, 0, false, 1),
            pl_model_wire::model::Decimal::from_parts(260, 0, 0, false, 1),
            Some(pl_model_wire::model::Decimal::from_parts(
                18, 0, 0, false, 1,
            )),
            None,
        ),
    ),
};

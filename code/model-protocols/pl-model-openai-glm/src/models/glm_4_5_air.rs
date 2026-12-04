use super::{Definition, TokenPriceTier, context_output_tiers};

pub(super) const MODEL: Definition = Definition {
    id: "glm-4.5-air",
    name: "GLM-4.5-Air",
    description: "Zhipu cost-effective model for reasoning, coding, and agent tasks.",
    context: 128_000,
    max_output_tokens: Some(96_000),
    tiers: &context_output_tiers(
        TokenPriceTier::flat(
            pl_model_wire::model::Decimal::from_parts(8, 0, 0, false, 1),
            pl_model_wire::model::Decimal::from_parts(20, 0, 0, false, 1),
            Some(pl_model_wire::model::Decimal::from_parts(
                16, 0, 0, false, 2,
            )),
            None,
        ),
        TokenPriceTier::flat(
            pl_model_wire::model::Decimal::from_parts(8, 0, 0, false, 1),
            pl_model_wire::model::Decimal::from_parts(60, 0, 0, false, 1),
            Some(pl_model_wire::model::Decimal::from_parts(
                16, 0, 0, false, 2,
            )),
            None,
        ),
        TokenPriceTier::flat(
            pl_model_wire::model::Decimal::from_parts(12, 0, 0, false, 1),
            pl_model_wire::model::Decimal::from_parts(80, 0, 0, false, 1),
            Some(pl_model_wire::model::Decimal::from_parts(
                24, 0, 0, false, 2,
            )),
            None,
        ),
    ),
};

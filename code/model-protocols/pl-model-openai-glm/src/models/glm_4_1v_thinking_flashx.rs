use super::{Definition, TokenPriceTier};

pub(super) const MODEL: Definition = Definition {
    id: "glm-4.1v-thinking-flashx",
    name: "GLM-4.1V-Thinking-FlashX",
    description: "Zhipu lightweight visual reasoning model for complex scene understanding.",
    context: 64_000,
    max_output_tokens: Some(16_000),
    tiers: &[TokenPriceTier::flat(
        pl_model_wire::model::Decimal::from_parts(20, 0, 0, false, 1),
        pl_model_wire::model::Decimal::from_parts(20, 0, 0, false, 1),
        Some(pl_model_wire::model::Decimal::from_parts(
            20, 0, 0, false, 1,
        )),
        None,
    )],
};

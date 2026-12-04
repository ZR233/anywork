use super::{Definition, TokenPriceTier};

pub(super) const MODEL: Definition = Definition {
    id: "glm-5.3-flash",
    name: "GLM-5.3-Flash",
    description: "Zhipu native multimodal coding model with always-on thinking and image input.",
    context: 1_000_000,
    max_output_tokens: Some(128_000),
    // Introductory tariff published on 2026-09-05.
    tiers: &[TokenPriceTier::flat(
        pl_model_wire::model::Decimal::from_parts(4, 0, 0, false, 1),
        pl_model_wire::model::Decimal::from_parts(14, 0, 0, false, 1),
        Some(pl_model_wire::model::Decimal::from_parts(
            115, 0, 0, false, 3,
        )),
        None,
    )],
};

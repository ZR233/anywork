use super::{ASTRA_TIERS, COMMON_EFFORTS, Definition, EXTENDED_CONTEXT, PRICING_SOURCE};

pub(super) const MODEL: Definition = Definition {
    id: "gpt-6.3-astra",
    name: "GPT-6.3 Astra",
    description: "OpenAI flagship reasoning model for complex coding, visual design, and research.",
    context: EXTENDED_CONTEXT,
    max_output_tokens: Some(128_000),
    auto_compact_token_limit: None,
    efforts: COMMON_EFFORTS,
    default_effort: Some("medium"),
    cache_write_tokens: true,
    tiers: ASTRA_TIERS,
    pricing_source: PRICING_SOURCE,
    verified_at: 1_797_206_400,
};

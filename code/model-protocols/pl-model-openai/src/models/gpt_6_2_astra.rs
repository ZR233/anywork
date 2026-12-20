use super::{ASTRA_TIERS, COMMON_EFFORTS, Definition, PRICING_SOURCE, STANDARD_CONTEXT};

pub(super) const MODEL: Definition = Definition {
    id: "gpt-6.2-astra",
    name: "GPT-6.2 Astra",
    description: "OpenAI frontier model for complex reasoning, coding, and professional work.",
    context: STANDARD_CONTEXT,
    max_output_tokens: Some(128_000),
    auto_compact_token_limit: None,
    efforts: COMMON_EFFORTS,
    default_effort: Some("medium"),
    cache_write_tokens: true,
    tiers: ASTRA_TIERS,
    pricing_source: PRICING_SOURCE,
    verified_at: 1_794_960_000,
};

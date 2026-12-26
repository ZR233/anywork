//! Fixture counters stay compact until serialization. Chat includes the total by default.
use pl_model_openai_schema::usage::{ProviderTokenUsage, TokenUsageDetails};
use serde::Serialize;

#[derive(Clone, Copy, Serialize)]
#[serde(into = "ProviderTokenUsage")]
pub struct Usage<const CHAT: bool> {
    pub input_tokens: usize,
    pub output_tokens: usize,
    pub total_tokens: Option<usize>,
    cached: Option<usize>,
    reasoning: Option<usize>,
}

impl<const CHAT: bool> Usage<CHAT> {
    pub fn new(input_tokens: usize, output_tokens: usize) -> Self {
        Self {
            input_tokens,
            output_tokens,
            total_tokens: CHAT.then(|| input_tokens + output_tokens),
            cached: None,
            reasoning: None,
        }
    }

    pub fn cached(mut self, cached_tokens: usize) -> Self {
        self.cached = Some(cached_tokens);
        self
    }

    pub fn reasoning(mut self, reasoning_tokens: usize) -> Self {
        self.reasoning = Some(reasoning_tokens);
        self
    }

    pub fn with_total(mut self) -> Self {
        self.total_tokens = Some(self.input_tokens + self.output_tokens);
        self
    }
}

impl<const CHAT: bool> From<Usage<CHAT>> for ProviderTokenUsage {
    fn from(usage: Usage<CHAT>) -> Self {
        let input = Some(usage.input_tokens as u64);
        let output = Some(usage.output_tokens as u64);
        let total_tokens = usage.total_tokens.map(|n| n as u64);
        let cached = usage.cached.map(|n| TokenUsageDetails {
            cached_tokens: Some(n as u64),
            ..Default::default()
        });
        let reasoning = usage.reasoning.map(|n| TokenUsageDetails {
            reasoning_tokens: Some(n as u64),
            ..Default::default()
        });
        if CHAT {
            Self {
                prompt_tokens: input,
                completion_tokens: output,
                total_tokens,
                prompt_tokens_details: cached,
                completion_tokens_details: reasoning,
                ..Default::default()
            }
        } else {
            Self {
                input_tokens: input,
                output_tokens: output,
                total_tokens,
                input_tokens_details: cached,
                output_tokens_details: reasoning,
                ..Default::default()
            }
        }
    }
}

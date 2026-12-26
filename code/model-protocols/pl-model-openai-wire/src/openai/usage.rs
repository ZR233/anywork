//! Typed usage conversion shared by streaming, fixtures and compaction.

use crate::model::UsageReport;
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(transparent)]
pub struct ProviderTokenUsage(pl_model_openai_schema::usage::ProviderTokenUsage);

impl ProviderTokenUsage {
    pub fn from_value(value: &serde_json::Value) -> Option<Self> {
        Self::deserialize(value).ok()
    }

    pub fn to_responses_usage(&self) -> Option<UsageReport> {
        let counters = &self.0;
        let usage = UsageReport {
            input_tokens: counters.input_tokens,
            output_tokens: counters.output_tokens,
            total_tokens: counters.total_tokens,
            cache_read_tokens: counters
                .input_tokens_details
                .as_ref()
                .and_then(|details| details.cached_tokens),
            cache_write_tokens: counters
                .input_tokens_details
                .as_ref()
                .and_then(|details| details.cache_write_tokens),
            reasoning_tokens: counters
                .output_tokens_details
                .as_ref()
                .and_then(|details| details.reasoning_tokens),
        };
        (usage != UsageReport::default()).then_some(usage)
    }

    pub fn to_chat_usage(&self) -> Option<UsageReport> {
        let counters = &self.0;
        let cache_read_tokens = counters.prompt_cache_hit_tokens.or_else(|| {
            counters
                .prompt_tokens_details
                .as_ref()
                .and_then(|details| details.cached_tokens)
        });
        let input_tokens = counters.prompt_tokens.or_else(|| {
            counters
                .prompt_cache_hit_tokens?
                .checked_add(counters.prompt_cache_miss_tokens?)
        });
        let usage = UsageReport {
            input_tokens,
            output_tokens: counters.completion_tokens,
            total_tokens: counters.total_tokens,
            cache_read_tokens,
            cache_write_tokens: counters
                .prompt_tokens_details
                .as_ref()
                .and_then(|details| details.cache_write_tokens),
            reasoning_tokens: counters
                .completion_tokens_details
                .as_ref()
                .and_then(|details| details.reasoning_tokens),
        };
        (usage != UsageReport::default()).then_some(usage)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn responses_and_chat_preserve_none_vs_explicit_zero() {
        let responses = ProviderTokenUsage::from_value(&serde_json::json!({
            "input_tokens": 100,
            "output_tokens": 20,
            "output_tokens_details": { "reasoning_tokens": 0 }
        }))
        .unwrap()
        .to_responses_usage()
        .unwrap();
        assert_eq!(responses.input_tokens, Some(100));
        assert_eq!(responses.output_tokens, Some(20));
        assert_eq!(responses.total_tokens, None);
        assert_eq!(responses.cache_read_tokens, None);
        assert_eq!(responses.cache_write_tokens, None);
        assert_eq!(responses.reasoning_tokens, Some(0));

        let chat = ProviderTokenUsage::from_value(&serde_json::json!({
            "prompt_tokens": 50,
            "completion_tokens": 10,
            "prompt_tokens_details": {}
        }))
        .unwrap()
        .to_chat_usage()
        .unwrap();
        assert_eq!(chat.input_tokens, Some(50));
        assert_eq!(chat.output_tokens, Some(10));
        assert_eq!(chat.cache_read_tokens, None);
        assert_eq!(chat.cache_write_tokens, None);
        assert_eq!(chat.reasoning_tokens, None);
    }

    #[test]
    fn total_only_usage_leaves_input_and_output_none() {
        let chat = ProviderTokenUsage::from_value(&serde_json::json!({
            "total_tokens": 120
        }))
        .unwrap()
        .to_chat_usage()
        .unwrap();
        assert_eq!(chat.total_tokens, Some(120));
        assert_eq!(chat.input_tokens, None);
        assert_eq!(chat.output_tokens, None);
    }
}

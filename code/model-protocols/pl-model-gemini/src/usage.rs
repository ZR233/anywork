pub use pl_model_gemini_schema::response::UsageMetadata as GeminiUsageMetadata;
use pl_model_wire::model::UsageReport;

/// Converts Google `usageMetadata` to canonical `UsageReport`.
///
/// Returns `None` when an intermediate chunk carries only non-count metadata such as
/// `trafficType` without any token counters.
///
/// Note: Gemini `candidatesTokenCount` excludes `thoughtsTokenCount`, whereas billing and
/// throughput (TPS) metrics require `output_tokens` to include thinking tokens without
/// double-counting.
pub fn to_usage_report(metadata: &GeminiUsageMetadata) -> Option<UsageReport> {
    if metadata.prompt_token_count.is_none()
        && metadata.tool_use_prompt_token_count.is_none()
        && metadata.candidates_token_count.is_none()
        && metadata.thoughts_token_count.is_none()
        && metadata.cached_content_token_count.is_none()
        && metadata.total_token_count.is_none()
    {
        return None;
    }
    let input_tokens = match (
        metadata.prompt_token_count,
        metadata.tool_use_prompt_token_count,
    ) {
        (None, None) => None,
        (prompt, tools) => Some(prompt.unwrap_or(0).saturating_add(tools.unwrap_or(0))),
    };
    let output_tokens = match (
        metadata.candidates_token_count,
        metadata.thoughts_token_count,
    ) {
        (None, None) => None,
        (candidates, thoughts) => Some(
            candidates
                .unwrap_or(0)
                .saturating_add(thoughts.unwrap_or(0)),
        ),
    };
    // Gemini REST uses Proto3 JSON serialization, which omits `cachedContentTokenCount` when 0
    // (e.g., short prompts below the 4,096-token implicit cache threshold or cache misses).
    // Normalize omitted cache counts to `Some(0)` whenever prompt token counts are reported so
    // tiered/discounted cache pricing can price cache-miss calls instead of reporting
    // `UnpricedReason::MissingCacheUsage`.
    let cache_read_tokens = if metadata.prompt_token_count.is_some() {
        metadata.cached_content_token_count.or(Some(0))
    } else {
        metadata.cached_content_token_count
    };
    Some(UsageReport {
        input_tokens,
        output_tokens,
        total_tokens: metadata.total_token_count,
        cache_read_tokens,
        cache_write_tokens: None,
        reasoning_tokens: metadata.thoughts_token_count,
    })
}
#[cfg(test)]
mod tests {
    use super::*;
    use pl_model_types::model::*;

    #[test]
    fn empty_metadata_with_only_traffic_type_yields_none() {
        let meta: GeminiUsageMetadata =
            serde_json::from_str(r#"{"trafficType":"ON_DEMAND"}"#).unwrap();
        assert!(to_usage_report(&meta).is_none());
    }

    #[test]
    fn merges_candidates_and_thoughts_into_output_tokens() {
        let meta: GeminiUsageMetadata = serde_json::from_str(
            r#"{
                "promptTokenCount": 120,
                "candidatesTokenCount": 40,
                "thoughtsTokenCount": 30,
                "cachedContentTokenCount": 50,
                "totalTokenCount": 190
            }"#,
        )
        .unwrap();
        let report = to_usage_report(&meta).unwrap();
        assert_eq!(report.input_tokens, Some(120));
        assert_eq!(report.output_tokens, Some(70));
        assert_eq!(report.reasoning_tokens, Some(30));
        assert_eq!(report.cache_read_tokens, Some(50));
        assert_eq!(report.total_tokens, Some(190));
    }

    #[test]
    fn tool_use_prompts_are_input_tokens_without_replacing_the_reported_total() {
        let meta: GeminiUsageMetadata = serde_json::from_value(serde_json::json!({
            "promptTokenCount":120,"toolUsePromptTokenCount":15,"candidatesTokenCount":40,
            "thoughtsTokenCount":30,"cachedContentTokenCount":50,"totalTokenCount":205
        }))
        .unwrap();
        let report = to_usage_report(&meta).unwrap();
        assert_eq!(report.input_tokens, Some(135));
        assert_eq!(report.output_tokens, Some(70));
        assert_eq!(report.total_tokens, Some(205));
        assert_eq!(report.cache_read_tokens, Some(50));
    }

    #[test]
    fn omitted_cached_content_token_count_normalizes_to_zero_when_prompt_tokens_present() {
        let meta: GeminiUsageMetadata = serde_json::from_str(
            r#"{
                "promptTokenCount": 120,
                "candidatesTokenCount": 40,
                "thoughtsTokenCount": 30,
                "totalTokenCount": 190
            }"#,
        )
        .unwrap();
        let report = to_usage_report(&meta).unwrap();
        assert_eq!(report.cache_read_tokens, Some(0));
    }

    #[test]
    fn pricing_estimates_both_cache_miss_and_cache_hit_for_gemini_4_hydrogen() {
        let bundled = crate::bundled_definition().unwrap();
        let hydrogen = bundled
            .models
            .iter()
            .find(|m| m.spec.metadata.model_id == "gemini-4-hydrogen")
            .unwrap();

        let miss: GeminiUsageMetadata = serde_json::from_str(
            r#"{
                "promptTokenCount": 1000,
                "candidatesTokenCount": 200,
                "thoughtsTokenCount": 300,
                "totalTokenCount": 1500
            }"#,
        )
        .unwrap();
        let tariff = hydrogen.rates.standard_tariffs.first().unwrap().clone();
        let ctx = BillingContext {
            account_id: pl_model_types::config::AccountId::new("test").unwrap(),
            account_model_id: None,
            model_identity: tariff.model_identity.clone(),
            started_at: 0,
            service_tier: None,
            standard_tariffs: vec![tariff],
            billing_policy: BillingPolicy::Metered {
                tariff: AccountTariff::Standard,
            },
        };
        let miss_accounting =
            account_usage(to_usage_report(&miss).unwrap(), &ctx, &ChargeEvidence::None);
        let CostValue::Known { amount, .. } = &miss_accounting.costs.standard.value else {
            panic!("expected priced miss")
        };
        assert_eq!(amount.currency.as_str(), "USD");
        assert_eq!(amount.amount, parse_decimal("0.00525").unwrap());
        assert_eq!(
            miss_accounting
                .costs
                .standard
                .breakdown
                .as_ref()
                .unwrap()
                .cache_savings,
            Some(Decimal::ZERO)
        );

        let hit: GeminiUsageMetadata = serde_json::from_str(
            r#"{
                "promptTokenCount": 10000,
                "cachedContentTokenCount": 6000,
                "candidatesTokenCount": 100,
                "thoughtsTokenCount": 100,
                "totalTokenCount": 10200
            }"#,
        )
        .unwrap();
        let hit_accounting =
            account_usage(to_usage_report(&hit).unwrap(), &ctx, &ChargeEvidence::None);
        let CostValue::Known { amount, .. } = &hit_accounting.costs.standard.value else {
            panic!("expected priced hit")
        };
        assert_eq!(amount.amount, parse_decimal("0.00795").unwrap());
        assert_eq!(
            hit_accounting
                .costs
                .standard
                .breakdown
                .as_ref()
                .unwrap()
                .cache_savings,
            Some(parse_decimal("0.00855").unwrap())
        );
    }
}

//! Official API reference prices for known Antigravity model identifiers.
//!
//! These are comparisons, not Antigravity charges. Callers must establish the
//! service identity independently before using this table.
use crate::model::{
    CanonicalModelId, Currency, Decimal, StandardTariff, TariffSource, TariffSourceKind,
    bundled_model_definition, official_usd_quote,
    pricing::{ModelPriceQuote, ModelPricing, TokenPriceTier},
};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AgyModelReference {
    pub summary: String,
    pub quote: Option<ModelPriceQuote>,
    pub planner: Option<ModelPriceQuote>,
    pub executor: Option<ModelPriceQuote>,
}

/// Resolve only exact, documented model IDs and their declared effort variants.
pub fn agy_model_reference(model_id: &str, at: i64) -> Option<AgyModelReference> {
    let base = match model_id {
        "gemini-pro-orchestrator-neon" => {
            return Some(AgyModelReference {
                summary: "Planner: Gemini 4 Neon; default executor: Gemini Helium (may change)"
                    .into(),
                quote: None,
                planner: Some(reference_quote("gemini-4-neon", at)?),
                executor: Some(reference_quote("gemini-helium", at)?),
            });
        }
        "gemini-pro-orchestrator" => {
            return Some(AgyModelReference {
                summary: "Planner: Gemini 4 Carbon; default executor: Gemini Helium (may change)"
                    .into(),
                quote: None,
                planner: Some(reference_quote("gemini-4-carbon", at)?),
                executor: Some(reference_quote("gemini-helium", at)?),
            });
        }
        _ => {
            let mut base = model_id;
            if let Some((candidate, effort)) = model_id.rsplit_once('-') {
                let valid = match candidate {
                    "gemini-4-neon" | "gemini-helium" | "gemini-4-hydrogen" => {
                        matches!(effort, "low" | "medium" | "high" | "xhigh")
                    }
                    "gemini-4-carbon" | "claude-opus-5-5" | "claude-sonnet-5-5" => {
                        matches!(effort, "low" | "medium" | "high")
                    }
                    _ => false,
                };
                if valid {
                    base = candidate;
                }
            }
            base
        }
    };
    let quote = reference_quote(base, at)?;
    let summary = match base {
        "gemini-4-neon" | "gemini-4-carbon" | "gemini-4-hydrogen" => {
            crate::model::bundled_selection_guide("gemini", base)?
                .summary
                .to_owned()
        }
        "gemini-helium" => "Google Gemini Helium 面向高吞吐并行任务。".into(),
        "claude-opus-5-5" => "Antigravity 官方文档中的规划模型候选。".into(),
        "claude-sonnet-5-5" => "Antigravity 官方文档中的执行模型候选。".into(),
        _ => return None,
    };
    Some(AgyModelReference {
        summary,
        quote: Some(quote),
        planner: None,
        executor: None,
    })
}

fn reference_quote(id: &str, at: i64) -> Option<ModelPriceQuote> {
    if matches!(
        id,
        "gemini-4-neon" | "gemini-4-carbon" | "gemini-4-hydrogen"
    ) {
        let catalog = bundled_model_definition("gemini").ok()?;
        let model = catalog
            .models
            .iter()
            .find(|m| m.spec.metadata.model_id == id)?;
        return official_usd_quote(
            model.rates.identity.as_ref(),
            &model.rates.standard_tariffs,
            at,
        )
        .ok();
    }
    let (provider, input, output, cache, source) = match id {
        "gemini-helium" => (
            "google",
            150,
            750,
            75,
            "https://ai.google.dev/gemini-api/docs/pricing",
        ),
        "claude-opus-5-5" => (
            "anthropic",
            400,
            2000,
            200,
            "https://platform.claude.com/docs/en/about-claude/pricing",
        ),
        "claude-sonnet-5-5" => (
            "anthropic",
            200,
            1000,
            100,
            "https://platform.claude.com/docs/en/about-claude/pricing",
        ),
        _ => return None,
    };
    let identity = CanonicalModelId::new(provider, id).ok()?;
    let tariff = StandardTariff {
        reference_only: true,
        requires_cache_write_usage: false,
        model_identity: identity.clone(),
        pricing: ModelPricing::rates(
            Currency::new("USD").ok()?,
            vec![TokenPriceTier::flat(
                Decimal::from_parts(input, 0, 0, false, 2),
                Decimal::from_parts(output, 0, 0, false, 2),
                Some(Decimal::from_parts(cache, 0, 0, false, 3)),
                None,
            )],
        ),
        source: TariffSource {
            kind: TariffSourceKind::Official,
            reference: source.into(),
            verified_at: 1_798_243_200,
            service_tier: None,
            version: None,
            effective_from: None,
            effective_until: None,
        },
    };
    official_usd_quote(Some(&identity), &[tariff], at).ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn summaries_keep_catalog_guidance_and_documented_roles() {
        for id in ["gemini-4-neon", "gemini-4-carbon", "gemini-4-hydrogen"] {
            let expected = crate::model::bundled_selection_guide("gemini", id)
                .unwrap()
                .summary;
            assert_eq!(
                agy_model_reference(id, 1_798_243_200).unwrap().summary,
                expected
            );
            assert_eq!(
                agy_model_reference(&format!("{id}-high"), 1_798_243_200)
                    .unwrap()
                    .summary,
                expected
            );
        }
        assert!(
            agy_model_reference("gemini-helium", 1_798_243_200)
                .unwrap()
                .summary
                .contains("并行")
        );
        assert!(
            agy_model_reference("claude-opus-5-5", 1_798_243_200)
                .unwrap()
                .summary
                .contains("规划")
        );
        assert!(
            agy_model_reference("claude-sonnet-5-5", 1_798_243_200)
                .unwrap()
                .summary
                .contains("执行")
        );
        assert!(
            agy_model_reference("gemini-pro-orchestrator", 1_798_243_200)
                .unwrap()
                .summary
                .contains("may change")
        );
    }

    #[test]
    fn exact_models_and_efforts_have_sourced_reference_prices() {
        for (id, efforts, input, output, cache) in [
            (
                "gemini-4-neon",
                &["low", "medium", "high", "xhigh"][..],
                "3.00",
                "15.00",
                "0.15",
            ),
            (
                "gemini-helium",
                &["low", "medium", "high", "xhigh"][..],
                "1.50",
                "7.50",
                "0.075",
            ),
            (
                "gemini-4-hydrogen",
                &["low", "medium", "high", "xhigh"][..],
                "1.50",
                "7.50",
                "0.075",
            ),
            (
                "gemini-4-carbon",
                &["low", "medium", "high"][..],
                "4.00",
                "20.00",
                "0.20",
            ),
            (
                "claude-opus-5-5",
                &["low", "medium", "high"][..],
                "4.00",
                "20.00",
                "0.200",
            ),
            (
                "claude-sonnet-5-5",
                &["low", "medium", "high"][..],
                "2.00",
                "10.00",
                "0.100",
            ),
        ] {
            for variant in
                std::iter::once(id.to_string()).chain(efforts.iter().map(|e| format!("{id}-{e}")))
            {
                let quote = agy_model_reference(&variant, 1_798_243_200)
                    .unwrap()
                    .quote
                    .unwrap();
                assert_eq!(
                    quote.rates.input_per_mtok,
                    input.parse::<Decimal>().unwrap(),
                    "{variant}"
                );
                assert_eq!(
                    quote.rates.output_per_mtok,
                    output.parse::<Decimal>().unwrap(),
                    "{variant}"
                );
                assert_eq!(
                    quote.rates.cache_read_per_mtok.unwrap(),
                    cache.parse::<Decimal>().unwrap(),
                    "{variant}"
                );
                assert!(!quote.source.is_empty());
                assert!(quote.rates.cache_write_per_mtok.is_none());
            }
        }
        for (id, expected_planner) in [
            ("gemini-pro-orchestrator", "4"),
            ("gemini-pro-orchestrator-neon", "3"),
        ] {
            let result = agy_model_reference(id, 1_798_243_200).unwrap();
            assert!(result.quote.is_none());
            assert_eq!(
                result.planner.unwrap().rates.input_per_mtok,
                expected_planner.parse::<Decimal>().unwrap()
            );
            assert_eq!(
                result.executor.unwrap().rates.input_per_mtok,
                "1.5".parse::<Decimal>().unwrap()
            );
        }
        for id in [
            "unknown",
            "gemini-4-carbon-xhigh",
            "gemini-4-neon-unknown",
            "gemini-pro-orchestrator-low",
            "GEMINI-4-NEON",
        ] {
            assert!(agy_model_reference(id, 1_798_243_200).is_none(), "{id}");
        }
    }
}

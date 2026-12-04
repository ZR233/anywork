//! Accumulates model usage in the Agent-owned execution history.
pub use pl_model_types::usage::*;

use crate::model::ModelUsage;

impl crate::thread::UsageSummary {
    pub fn has_incomplete_usage(&self) -> bool {
        self.diagnostics.legacy_incomplete
            || self.diagnostics.incomplete_calls != 0
            || self.diagnostics.counts_overflowed
    }

    /// Add one terminal invocation. The caller owns effect-sequence idempotence and validates
    /// invocation identity before calling. Overflow retains representable existing totals, marks
    /// the contribution incomplete and never prevents reliable execution history from being saved.
    pub fn add_usage(
        &mut self,
        usage: &ModelUsage,
        source: UsageSource,
        primary: bool,
        throughput: Option<UsageThroughputSample>,
    ) {
        self.add_usage_sample(usage, source, primary, throughput, None);
    }

    /// Accounts for known counters while retaining whether the producer reported a terminal sample.
    /// Legacy records without sample provenance retain the counter-based analysis.
    pub fn add_usage_sample(
        &mut self,
        usage: &ModelUsage,
        source: UsageSource,
        primary: bool,
        throughput: Option<UsageThroughputSample>,
        terminal: Option<bool>,
    ) {
        let analysis = analyze_usage(usage);
        let mut issues = analysis.issues;
        let mut status = analysis.status;
        if terminal == Some(false) {
            issues.push(UsageIssue {
                field: UsageField::Total,
                reason: UsageIssueReason::NonTerminalSample,
            });
            if status == UsageStatus::Reported {
                status = UsageStatus::Partial;
            }
            self.cache.incomplete = true;
        }
        for (current, value, field) in [
            (
                &mut self.totals.inference_count,
                Some(1),
                UsageField::InferenceCount,
            ),
            (
                &mut self.totals.prompt_tokens,
                usage.input_tokens,
                UsageField::Input,
            ),
            (
                &mut self.totals.completion_tokens,
                usage.output_tokens,
                UsageField::Output,
            ),
            (
                &mut self.totals.cached_prompt_tokens,
                usage.cache_read_tokens,
                UsageField::CacheRead,
            ),
            (
                &mut self.totals.cache_write_tokens,
                usage.cache_write_tokens,
                UsageField::CacheWrite,
            ),
            (
                &mut self.totals.reasoning_tokens,
                usage.reasoning_tokens,
                UsageField::Reasoning,
            ),
            (
                &mut self.totals.total_tokens,
                analysis.total_tokens,
                UsageField::Total,
            ),
        ] {
            if let Some(value) = value {
                if let Some(next) = current.checked_add(value) {
                    *current = next;
                } else {
                    push_overflow(&mut issues, field);
                }
            }
        }
        if let Some((input, read)) = analysis.cache_sample {
            match (
                self.cache.input_tokens.checked_add(input),
                self.cache.read_tokens.checked_add(read),
                self.cache.sample_count.checked_add(1),
            ) {
                (Some(input), Some(read), Some(samples)) => {
                    self.cache.input_tokens = input;
                    self.cache.read_tokens = read;
                    self.cache.sample_count = samples;
                }
                _ => {
                    self.cache.incomplete = true;
                    push_overflow(&mut issues, UsageField::CachePair);
                }
            }
        } else {
            self.cache.incomplete = true;
        }
        let mut observation = UsageObservation {
            source,
            status,
            usage: usage.clone(),
            issues,
        };
        if primary {
            self.observe_context(analysis.context_tokens, &mut observation, throughput);
        }
        self.diagnostics.record(observation);
    }

    /// Publishes context and throughput when Core commits an already counted attempt.
    pub fn observe_committed_usage(
        &mut self,
        usage: &ModelUsage,
        source: UsageSource,
        throughput: Option<UsageThroughputSample>,
    ) {
        let analysis = analyze_usage(usage);
        let mut observation = UsageObservation {
            source,
            status: analysis.status,
            usage: usage.clone(),
            issues: analysis.issues,
        };
        self.observe_context(analysis.context_tokens, &mut observation, throughput);
    }

    fn observe_context(
        &mut self,
        context_tokens: Option<u64>,
        observation: &mut UsageObservation,
        throughput: Option<UsageThroughputSample>,
    ) {
        if let Some(tokens) = context_tokens {
            self.context.tokens = tokens;
        }
        if let Some(sample) = throughput
            && observation.source.outcome == UsageOutcome::Succeeded
            && sample.output_tokens > 0
            && sample.response_millis > 0
            && let Some(turn_id) = observation.source.turn_id.as_deref()
        {
            let previous = if self.throughput.turn_id == turn_id {
                self.throughput.clone()
            } else {
                UsageThroughputSummary::default()
            };
            match (
                previous.completion_tokens.checked_add(sample.output_tokens),
                previous.response_millis.checked_add(sample.response_millis),
            ) {
                (Some(tokens), Some(millis)) => {
                    self.throughput = UsageThroughputSummary {
                        turn_id: turn_id.to_owned(),
                        completion_tokens: tokens,
                        response_millis: millis,
                    };
                }
                _ => push_overflow(&mut observation.issues, UsageField::ThroughputPair),
            }
        }
        self.context.latest_call = Some(observation.clone());
    }
}

fn push_overflow(issues: &mut Vec<UsageIssue>, field: UsageField) {
    let issue = UsageIssue {
        field,
        reason: UsageIssueReason::Overflow,
    };
    if !issues.contains(&issue) {
        issues.push(issue);
    }
}

impl crate::thread::UsagePricingSummary {
    pub fn add_costs(&mut self, costs: &pl_model_types::model::UsageCosts) {
        self.standard.add_assessment(&costs.standard);
        self.actual.add_assessment(&costs.actual);
    }

    pub fn mark_unknown(&mut self) {
        let costs = pl_model_types::model::UsageCosts::default();
        self.add_costs(&costs);
    }
}

impl crate::thread::UsageCostSummary {
    fn add_assessment(&mut self, assessment: &pl_model_types::model::CostAssessment) {
        use pl_model_types::model::{CostEvidence, CostValue, Money};
        match &assessment.value {
            CostValue::Known { amount, evidence } => {
                self.known_calls = self.known_calls.saturating_add(1);
                let target = if *evidence == CostEvidence::ProviderConfirmed {
                    &mut self.confirmed_costs
                } else {
                    &mut self.estimated_costs
                };
                if !add_money(target, amount) {
                    self.incomplete = true;
                }
            }
            CostValue::Zero {
                currency, evidence, ..
            } => {
                self.known_calls = self.known_calls.saturating_add(1);
                self.zero_calls = self.zero_calls.saturating_add(1);
                if let Some(currency) = currency {
                    let target = if *evidence == CostEvidence::ProviderConfirmed {
                        &mut self.confirmed_costs
                    } else {
                        &mut self.estimated_costs
                    };
                    if !add_money(
                        target,
                        &Money {
                            currency: currency.clone(),
                            amount: pl_model_types::model::Decimal::ZERO,
                        },
                    ) {
                        self.incomplete = true;
                    }
                }
            }
            CostValue::Unknown { .. } => {
                self.unknown_calls = self.unknown_calls.saturating_add(1);
                self.incomplete = true;
            }
        }
        if let (Some(breakdown), Some(snapshot)) =
            (&assessment.breakdown, &assessment.tariff_snapshot)
            && let Some(amount) = breakdown.cache_savings
            && !add_money(
                &mut self.cache_savings,
                &Money {
                    currency: snapshot.currency().clone(),
                    amount,
                },
            )
        {
            self.incomplete = true;
        }
    }
}

fn add_money(
    totals: &mut Vec<pl_model_types::model::Money>,
    money: &pl_model_types::model::Money,
) -> bool {
    if let Some(previous) = totals
        .iter_mut()
        .find(|value| value.currency == money.currency)
    {
        let Some(amount) =
            pl_model_types::model::checked_add_decimal(previous.amount, money.amount)
        else {
            return false;
        };
        previous.amount = amount;
    } else {
        totals.push(money.clone());
        totals.sort_by(|left, right| left.currency.cmp(&right.currency));
    }
    true
}

#[cfg(test)]
mod dual_cost_tests {
    use pl_model_types::model::*;
    #[test]
    fn dimensions_currencies_and_unknown_coverage_survive_summary_roundtrip() {
        let mut summary = crate::thread::UsagePricingSummary::default();
        let known = |currency, amount| CostAssessment {
            value: CostValue::Known {
                amount: Money {
                    currency: Currency::new(currency).unwrap(),
                    amount: parse_decimal(amount).unwrap(),
                },
                evidence: CostEvidence::OfficialTariff,
            },
            tariff_snapshot: None,
            breakdown: None,
        };
        let zero = CostAssessment {
            value: CostValue::Zero {
                currency: None,
                reason: ZeroCostReason::SubscriptionIncluded,
                evidence: CostEvidence::BillingPolicy,
            },
            tariff_snapshot: None,
            breakdown: None,
        };
        for amount in ["0.000000000001", "0.000000000002"] {
            summary.add_costs(&UsageCosts {
                standard: known("USD", amount),
                actual: zero.clone(),
            });
        }
        summary.add_costs(&UsageCosts {
            standard: known("CNY", "2.5"),
            actual: CostAssessment::unknown(CostUnknownReason::UnknownQuotaConsumption),
        });
        assert_eq!(
            summary.standard.estimated_costs,
            vec![
                Money {
                    currency: Currency::new("CNY").unwrap(),
                    amount: parse_decimal("2.5").unwrap()
                },
                Money {
                    currency: Currency::new("USD").unwrap(),
                    amount: parse_decimal("0.000000000003").unwrap()
                },
            ]
        );
        assert!(!summary.standard.incomplete);
        assert!(summary.actual.incomplete);
        assert_eq!(summary.actual.zero_calls, 2);
        assert_eq!(summary.actual.unknown_calls, 1);
        assert!(summary.actual.estimated_costs.is_empty());
        let raw = serde_json::to_string(&summary).unwrap();
        assert!(raw.contains(r#""amount":"0.000000000003""#));
        assert_eq!(
            serde_json::from_str::<crate::thread::UsagePricingSummary>(&raw).unwrap(),
            summary
        );
        let old = r#"{"incomplete":false,"estimatedCosts":[{"currency":"USD","amount":0.1234567890123456789}],"estimatedCacheSavings":[]}"#;
        let restored: crate::thread::UsagePricingSummary = serde_json::from_str(old).unwrap();
        assert_eq!(restored.legacy_unclassified.as_deref(), Some(old));
        assert!(restored.standard.estimated_costs.is_empty());
        assert!(restored.actual.estimated_costs.is_empty());
        assert!(restored.standard.incomplete && restored.actual.incomplete);
    }
}

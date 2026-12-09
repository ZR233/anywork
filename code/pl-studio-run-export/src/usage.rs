//! Canonical `UsageExportV4` builder and raw-receipt reconciliation against authoritative `UsageSummary`.

use std::collections::BTreeMap;

use any_agent::model::ModelUsage;
use any_agent::thread::{UsagePricingSummary, UsageSummary};
use any_agent::usage::{UsageAnalysis, UsageField, analyze_usage};
use pl_model::completion::InferenceBillingRecord;

use super::types::{
    ModelUsageExportV4, ThreadUsageExportV4, UsageCoverage, UsageExportV4, UsageKnownTotalsV4,
    UsageMetricKey, UsageTotalsV4,
};

#[derive(Debug, Default)]
struct MetricGroupAcc {
    inference_count: Option<u64>,
    known_inference_count: u64,
    input_tokens: Option<u64>,
    known_input_tokens: u64,
    output_tokens: Option<u64>,
    known_output_tokens: u64,
    cache_read_tokens: Option<u64>,
    known_cache_read_tokens: u64,
    cache_write_tokens: Option<u64>,
    known_cache_write_tokens: u64,
    reasoning_tokens: Option<u64>,
    known_reasoning_tokens: u64,
    total_tokens: Option<u64>,
    known_total_tokens: u64,
    costs: UsagePricingSummary,
    any_incomplete_analysis: bool,
    any_overflow: bool,
}

impl MetricGroupAcc {
    fn new_complete_zero() -> Self {
        Self {
            inference_count: Some(0),
            known_inference_count: 0,
            input_tokens: Some(0),
            known_input_tokens: 0,
            output_tokens: Some(0),
            known_output_tokens: 0,
            cache_read_tokens: Some(0),
            known_cache_read_tokens: 0,
            cache_write_tokens: Some(0),
            known_cache_write_tokens: 0,
            reasoning_tokens: Some(0),
            known_reasoning_tokens: 0,
            total_tokens: Some(0),
            known_total_tokens: 0,
            costs: UsagePricingSummary::default(),
            any_incomplete_analysis: false,
            any_overflow: false,
        }
    }

    fn record_call(&mut self, record: &InferenceBillingRecord) {
        let model_usage = pl_model::model::usage::model_usage(&record.accounting.usage);
        let analysis = analyze_usage(&model_usage);
        if !analysis.is_complete()
            || record
                .attempt
                .as_ref()
                .is_some_and(|attempt| !attempt.usage_is_terminal)
        {
            self.any_incomplete_analysis = true;
        }
        let cache_valid = cache_subset_valid(&model_usage);
        let reasoning_valid = reasoning_subset_valid(&model_usage);

        add_u64_metric(
            &mut self.inference_count,
            &mut self.known_inference_count,
            Some(1),
            &mut self.any_overflow,
        );
        add_u64_metric(
            &mut self.input_tokens,
            &mut self.known_input_tokens,
            (cache_valid && !has_field_issue(&analysis, UsageField::Input))
                .then_some(model_usage.input_tokens)
                .flatten(),
            &mut self.any_overflow,
        );
        add_u64_metric(
            &mut self.output_tokens,
            &mut self.known_output_tokens,
            (reasoning_valid && !has_field_issue(&analysis, UsageField::Output))
                .then_some(model_usage.output_tokens)
                .flatten(),
            &mut self.any_overflow,
        );
        add_u64_metric(
            &mut self.cache_read_tokens,
            &mut self.known_cache_read_tokens,
            (cache_valid && !has_field_issue(&analysis, UsageField::CacheRead))
                .then_some(model_usage.cache_read_tokens)
                .flatten(),
            &mut self.any_overflow,
        );
        add_u64_metric(
            &mut self.cache_write_tokens,
            &mut self.known_cache_write_tokens,
            (cache_valid && !has_field_issue(&analysis, UsageField::CacheWrite))
                .then_some(model_usage.cache_write_tokens)
                .flatten(),
            &mut self.any_overflow,
        );
        add_u64_metric(
            &mut self.reasoning_tokens,
            &mut self.known_reasoning_tokens,
            (reasoning_valid && !has_field_issue(&analysis, UsageField::Reasoning))
                .then_some(model_usage.reasoning_tokens)
                .flatten(),
            &mut self.any_overflow,
        );
        // Never copy a provider-contradicted total_tokens into knownTotals or totals.
        let total_contrib = if has_field_issue(&analysis, UsageField::Total) {
            None
        } else {
            analysis.total_tokens
        };
        add_u64_metric(
            &mut self.total_tokens,
            &mut self.known_total_tokens,
            total_contrib,
            &mut self.any_overflow,
        );

        self.costs.add_costs(&record.accounting.costs);
    }

    fn cost_summary(&self, coverage: UsageCoverage) -> UsagePricingSummary {
        let mut costs = self.costs.clone();
        if coverage == UsageCoverage::Partial {
            costs.standard.incomplete = true;
            costs.actual.incomplete = true;
        }
        costs
    }

    fn finish(
        &self,
        coverage: UsageCoverage,
    ) -> (UsageTotalsV4, UsageKnownTotalsV4, Vec<UsageMetricKey>) {
        let complete = coverage == UsageCoverage::Complete;
        let totals = UsageTotalsV4 {
            inference_count: complete.then_some(self.inference_count).flatten(),
            input_tokens: complete.then_some(self.input_tokens).flatten(),
            output_tokens: complete.then_some(self.output_tokens).flatten(),
            cache_read_tokens: complete.then_some(self.cache_read_tokens).flatten(),
            cache_write_tokens: complete.then_some(self.cache_write_tokens).flatten(),
            reasoning_tokens: complete.then_some(self.reasoning_tokens).flatten(),
            total_tokens: complete.then_some(self.total_tokens).flatten(),
        };
        let known_totals = UsageKnownTotalsV4 {
            inference_count: self.known_inference_count,
            input_tokens: self.known_input_tokens,
            output_tokens: self.known_output_tokens,
            cache_read_tokens: self.known_cache_read_tokens,
            cache_write_tokens: self.known_cache_write_tokens,
            reasoning_tokens: self.known_reasoning_tokens,
            total_tokens: self.known_total_tokens,
        };
        let unknown_fields = collect_unknown_fields(&totals);
        (totals, known_totals, unknown_fields)
    }
}

fn cache_subset_valid(usage: &ModelUsage) -> bool {
    let cached = usage
        .cache_read_tokens
        .unwrap_or(0)
        .checked_add(usage.cache_write_tokens.unwrap_or(0));
    match (usage.input_tokens, cached) {
        (Some(input), Some(total_cache)) => total_cache <= input,
        (None, Some(_)) => true,
        (_, None) => false,
    }
}

fn reasoning_subset_valid(usage: &ModelUsage) -> bool {
    match (usage.output_tokens, usage.reasoning_tokens) {
        (Some(output), Some(reasoning)) => reasoning <= output,
        (None, _) | (_, None) => true,
    }
}

fn has_field_issue(analysis: &UsageAnalysis, field: UsageField) -> bool {
    analysis.issues.iter().any(|issue| issue.field == field)
}

fn add_u64_metric(
    total: &mut Option<u64>,
    known: &mut u64,
    contribution: Option<u64>,
    any_overflow: &mut bool,
) {
    let Some(value) = contribution else {
        *total = None;
        return;
    };
    if let Some(next_known) = known.checked_add(value) {
        *known = next_known;
    } else {
        *any_overflow = true;
        *total = None;
    }
    if let Some(current_total) = *total {
        match current_total.checked_add(value) {
            Some(next_total) => *total = Some(next_total),
            None => {
                *any_overflow = true;
                *total = None;
            }
        }
    }
}

fn collect_unknown_fields(totals: &UsageTotalsV4) -> Vec<UsageMetricKey> {
    let mut missing = Vec::new();
    if totals.inference_count.is_none() {
        missing.push(UsageMetricKey::InferenceCount);
    }
    if totals.input_tokens.is_none() {
        missing.push(UsageMetricKey::InputTokens);
    }
    if totals.output_tokens.is_none() {
        missing.push(UsageMetricKey::OutputTokens);
    }
    if totals.cache_read_tokens.is_none() {
        missing.push(UsageMetricKey::CacheReadTokens);
    }
    if totals.cache_write_tokens.is_none() {
        missing.push(UsageMetricKey::CacheWriteTokens);
    }
    if totals.reasoning_tokens.is_none() {
        missing.push(UsageMetricKey::ReasoningTokens);
    }
    if totals.total_tokens.is_none() {
        missing.push(UsageMetricKey::TotalTokens);
    }
    missing
}

/// Authoritative per-thread input supplied to the reconciler & exporter summary builder.
pub struct ThreadUsageInput<'a> {
    pub thread_id: &'a str,
    pub through_effect_seq: u64,
    pub summary: &'a UsageSummary,
}

/// Output of full run usage aggregation + raw-receipt reconciliation.
pub struct BuiltUsageExport {
    pub export: UsageExportV4,
    pub usage_complete: bool,
    pub cost_complete: bool,
    pub reconciled: bool,
    pub reconcile_error: Option<String>,
}

/// Builds the run totals using frozen receipts read from the call ledger.
pub struct UsageAccumulator {
    run: MetricGroupAcc,
    by_model: BTreeMap<(Option<String>, Option<String>), MetricGroupAcc>,
}

impl Default for UsageAccumulator {
    fn default() -> Self {
        Self {
            run: MetricGroupAcc::new_complete_zero(),
            by_model: BTreeMap::new(),
        }
    }
}

impl UsageAccumulator {
    pub fn record(&mut self, record: &InferenceBillingRecord) {
        self.run.record_call(record);
        let account_id = (!record.account_id.is_empty()).then(|| record.account_id.clone());
        let model_id = record
            .model_id
            .as_deref()
            .filter(|id| !id.is_empty())
            .map(str::to_owned);
        self.by_model
            .entry((account_id, model_id))
            .or_insert_with(MetricGroupAcc::new_complete_zero)
            .record_call(record);
    }

    pub fn finish(
        &self,
        members_complete: bool,
        reconcile_error: Option<String>,
        threads: &[ThreadUsageInput<'_>],
    ) -> BuiltUsageExport {
        let reconciled = reconcile_error.is_none();
        let coverage = if members_complete && reconciled {
            UsageCoverage::Complete
        } else {
            UsageCoverage::Partial
        };

        let run_acc = &self.run;
        let mut any_thread_counts_overflowed = false;
        let mut by_thread = Vec::with_capacity(threads.len());

        for thread in threads {
            any_thread_counts_overflowed |= thread.summary.diagnostics.counts_overflowed
                || thread.summary.diagnostics.overflow_calls != 0;
            by_thread.push(ThreadUsageExportV4 {
                thread_id: thread.thread_id.to_string(),
                through_effect_seq: thread.through_effect_seq,
                summary: thread.summary.clone(),
            });
        }

        let (totals, known_totals, run_unknown_fields) = run_acc.finish(coverage);
        let mut by_model = Vec::with_capacity(self.by_model.len());
        let mut any_model_unknown = false;
        for ((account_id, model_id), acc) in &self.by_model {
            let (m_totals, m_known, m_unknown) = acc.finish(coverage);
            let costs = acc.cost_summary(coverage);
            let has_unknown_values =
                costs.standard.incomplete || costs.actual.incomplete || !m_unknown.is_empty();
            any_model_unknown |= has_unknown_values;
            by_model.push(ModelUsageExportV4 {
                costs,
                account_id: account_id.clone(),
                model_id: model_id.clone(),
                coverage,
                has_unknown_values,
                totals: m_totals,
                known_totals: m_known,
                unknown_fields: m_unknown,
            });
        }

        let costs = run_acc.cost_summary(coverage);
        let cost_complete = !costs.standard.incomplete && !costs.actual.incomplete;
        let has_unknown_values =
            !cost_complete || !run_unknown_fields.is_empty() || any_model_unknown;
        let usage_complete = coverage == UsageCoverage::Complete
            && !run_acc.any_incomplete_analysis
            && !run_acc.any_overflow
            && !any_thread_counts_overflowed;

        BuiltUsageExport {
            export: UsageExportV4 {
                costs,
                coverage,
                has_unknown_values,
                totals,
                known_totals,
                by_model,
                by_thread,
            },
            usage_complete,
            cost_complete,
            reconciled,
            reconcile_error,
        }
    }
}

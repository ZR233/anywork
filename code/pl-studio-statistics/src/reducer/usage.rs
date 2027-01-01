//! Reversible per-field aggregate state behind the published usage counters.
//!
//! Uses `pl_model_types::usage::{FieldCoverage, CachePairReport, normalize_field_reports}` as
//! the single pure normalization & folding engine shared with `any-agent`.

use pl_model_types::usage::{
    CachePairReport, CoverageReason, CoverageReasons, FieldCoverage, UsageFieldMask, UsageOutcome,
    normalize_field_reports,
};
use serde::{Deserialize, Serialize};

use super::{StatisticsArithmeticError, StatisticsCounter, overflow};
use crate::{
    AgentUsageTotals, Evidence, KnownCounter, NativeCacheUsage, ObservationUnit, Outcome,
    OutcomeCounts, Source, TerminalObservation, TokenCounters, UsageReportStatus,
};

/// Single-receipt (or orphan legacy summary) per-field contribution.
///
/// Replaces passing lossy thread summaries into [`AgentUsageAccumulator`].
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct UsageContribution {
    pub measured: PopulationCoverage,
    pub estimated: PopulationCoverage,
    pub cache: CacheCoverageAccumulator,
    pub native_inference_calls: FieldCoverage,
    pub native_api_attempts: OutcomeCounts,
    pub acp_prompts: OutcomeCounts,
    pub internal_api_calls: FieldCoverage,
}

impl UsageContribution {
    /// Builds an exact per-field contribution from one normalized [`TerminalObservation`].
    ///
    /// Pass `is_terminal = Some(attempt.usage_is_terminal)` for Native receipts; pass `None`
    /// for ACP prompts/generations where terminal status is implicit.
    pub fn from_terminal(observation: &TerminalObservation, is_terminal: Option<bool>) -> Self {
        let mut contribution = Self::default();
        let is_legacy = observation.usage_status == UsageReportStatus::LegacyUnknown
            || observation.source == Source::LegacyUnknown;

        if is_legacy {
            match observation.evidence {
                Evidence::Estimated => contribution.estimated.add_legacy_unknown_row(),
                Evidence::Measured | Evidence::Unknown => {
                    contribution.measured.add_legacy_unknown_row();
                }
            }
            if observation.unit == ObservationUnit::ApiAttempt {
                contribution.native_inference_calls.legacy_unknown = 1;
                contribution.native_api_attempts.unknown = 1;
                contribution.cache.legacy_unknown_count = 1;
            } else if observation.unit == ObservationUnit::AcpPrompt {
                contribution.acp_prompts.unknown = 1;
            }
            return contribution;
        }

        let outcome = map_outcome(observation.outcome);
        match observation.evidence {
            Evidence::Measured => {
                let reports = normalize_field_reports(
                    &observation.model_usage(),
                    outcome,
                    is_terminal,
                    UsageFieldMask::ALL,
                );
                contribution
                    .measured
                    .apply_reports(&reports, outcome, is_terminal);
                if observation.unit == ObservationUnit::ApiAttempt {
                    contribution.cache.apply_pair(&reports.cache_pair, outcome);
                }
            }
            Evidence::Estimated => {
                let reports = normalize_field_reports(
                    &observation.model_usage(),
                    outcome,
                    is_terminal,
                    UsageFieldMask::ALL,
                );
                contribution
                    .estimated
                    .apply_reports(&reports, outcome, is_terminal);
            }
            Evidence::Unknown => {
                // Unknown-evidence stripped ACP prompt (superseded by AGY generations) contributes
                // no token counters of its own, only the prompt outcome count below.
            }
        }

        match observation.unit {
            ObservationUnit::ApiAttempt => {
                contribution.native_inference_calls.apply_report(
                    pl_model_types::usage::FieldReport::Reported(1),
                    outcome,
                    Some(true),
                );
                add_outcome(&mut contribution.native_api_attempts, observation.outcome);
            }
            ObservationUnit::AcpPrompt => {
                add_outcome(&mut contribution.acp_prompts, observation.outcome);
                if let Some(calls) = observation.call_count {
                    contribution.internal_api_calls.apply_report(
                        pl_model_types::usage::FieldReport::Reported(calls),
                        outcome,
                        Some(true),
                    );
                }
            }
            ObservationUnit::AcpGeneration => {
                contribution.internal_api_calls.apply_report(
                    pl_model_types::usage::FieldReport::Reported(1),
                    outcome,
                    Some(true),
                );
            }
        }
        contribution
    }

    /// Builds a preserved lower-bound contribution from an orphan legacy `call_usage_totals`
    /// summary that has NO matching raw `api_call_ledger` rows. Never fabricates verified API
    /// calls or marks any field `Complete`. Never used for new receipts.
    #[cfg(feature = "ledger")]
    pub fn from_legacy_summary(summary: &any_agent::thread::UsageSummary) -> Self {
        let mut contribution = Self::default();
        let totals = &summary.totals;
        let has_calls = totals.inference_count > 0;
        let legacy_field = |value: u64, has_known: bool| {
            let mut coverage = FieldCoverage::default();
            if has_known {
                coverage.sum = u128::from(value);
            }
            // Mark legacy_unknown so we never claim Complete or fabricate 0 for missing fields.
            if has_calls || has_known {
                coverage.legacy_unknown = 1;
            }
            coverage
        };
        if has_calls {
            contribution.native_inference_calls = FieldCoverage {
                sum: u128::from(totals.inference_count),
                reported: 0,
                legacy_unknown: 1,
                ..FieldCoverage::default()
            };
        }
        contribution.measured = PopulationCoverage {
            input: legacy_field(totals.prompt_tokens, totals.prompt_tokens > 0),
            output: legacy_field(totals.completion_tokens, totals.completion_tokens > 0),
            cache_read: legacy_field(totals.cached_prompt_tokens, totals.cached_prompt_tokens > 0),
            cache_write: legacy_field(totals.cache_write_tokens, totals.cache_write_tokens > 0),
            reasoning: legacy_field(totals.reasoning_tokens, totals.reasoning_tokens > 0),
            total: legacy_field(totals.total_tokens, totals.total_tokens > 0),
        };
        if summary.cache.sample_count > 0 || summary.cache.incomplete {
            contribution.cache = CacheCoverageAccumulator {
                sample_count: u128::from(summary.cache.sample_count),
                input_tokens: u128::from(summary.cache.input_tokens),
                read_tokens: u128::from(summary.cache.read_tokens),
                legacy_unknown_count: 1,
                ..CacheCoverageAccumulator::default()
            };
        }
        contribution
    }

    /// Computes a non-negative `LegacyUsageCarry` lower-bound residual when a thread has BOTH
    /// a legacy `call_usage_totals` summary AND raw `api_call_ledger` rows (`raw_sum`).
    ///
    /// - For each same-unit field where `old > raw`, preserves `old - raw` with
    ///   `legacy_unknown = 1, reported = 0`, so `raw + carry == max(old, raw)` (confirmable
    ///   lower bound without blind subtraction, double-counting, fabricated calls, or claiming
    ///   `Complete`).
    /// - When `has_undecodable_raw` is true, always returns a carry marking `legacy_unknown = 1`.
    /// - Returns `None` only when raw ledger fully covers every legacy field and all raw rows
    ///   decoded cleanly.
    #[cfg(feature = "ledger")]
    pub fn legacy_residual(
        raw_sum: &Self,
        summary: &any_agent::thread::UsageSummary,
        has_undecodable_raw: bool,
    ) -> Option<Self> {
        let totals = &summary.totals;
        let old_calls = u128::from(totals.inference_count);
        let has_uncertain_calls =
            has_undecodable_raw || old_calls > raw_sum.native_inference_calls.sum;
        let mut carry = Self::default();
        let mut has_residual = has_uncertain_calls;
        let residual_field = |raw: &FieldCoverage, old: u64, has_residual: &mut bool| {
            let mut out = FieldCoverage::default();
            let old_u128 = u128::from(old);
            if old_u128 > raw.sum {
                out.sum = old_u128 - raw.sum;
                out.legacy_unknown = 1;
                *has_residual = true;
            } else if has_uncertain_calls {
                // Numeric lower bound does NOT prove historical calls reported this field:
                // mark LegacyUnknown even when carry.sum == 0!
                out.legacy_unknown = 1;
            }
            out
        };
        carry.measured = PopulationCoverage {
            input: residual_field(
                &raw_sum.measured.input,
                totals.prompt_tokens,
                &mut has_residual,
            ),
            output: residual_field(
                &raw_sum.measured.output,
                totals.completion_tokens,
                &mut has_residual,
            ),
            cache_read: residual_field(
                &raw_sum.measured.cache_read,
                totals.cached_prompt_tokens,
                &mut has_residual,
            ),
            cache_write: residual_field(
                &raw_sum.measured.cache_write,
                totals.cache_write_tokens,
                &mut has_residual,
            ),
            reasoning: residual_field(
                &raw_sum.measured.reasoning,
                totals.reasoning_tokens,
                &mut has_residual,
            ),
            total: residual_field(
                &raw_sum.measured.total,
                totals.total_tokens,
                &mut has_residual,
            ),
        };
        if old_calls > raw_sum.native_inference_calls.sum {
            carry.native_inference_calls = FieldCoverage {
                sum: old_calls - raw_sum.native_inference_calls.sum,
                reported: 0,
                legacy_unknown: 1,
                ..FieldCoverage::default()
            };
            has_residual = true;
        } else if has_uncertain_calls {
            carry.native_inference_calls.legacy_unknown = 1;
        }
        if has_uncertain_calls
            || (summary.cache.sample_count > 0
                && u128::from(summary.cache.sample_count) > raw_sum.cache.sample_count)
        {
            carry.cache = CacheCoverageAccumulator {
                legacy_unknown_count: 1,
                ..CacheCoverageAccumulator::default()
            };
            has_residual = true;
        }
        has_residual.then_some(carry)
    }

    /// Accumulates another contribution into `self` (used during ledger rebuild).
    pub fn merge_from(&mut self, other: &Self) -> Result<(), StatisticsArithmeticError> {
        let mut acc = AgentUsageAccumulator::default();
        acc.apply_change(None, Some(self))?;
        acc.apply_change(None, Some(other))?;
        let to_counts = |o: Outcomes| OutcomeCounts {
            succeeded: u64::try_from(o.succeeded).unwrap_or(u64::MAX),
            failed: u64::try_from(o.failed).unwrap_or(u64::MAX),
            cancelled: u64::try_from(o.cancelled).unwrap_or(u64::MAX),
            unknown: u64::try_from(o.unknown).unwrap_or(u64::MAX),
        };
        self.native_api_attempts = to_counts(acc.native_api_attempts);
        self.acp_prompts = to_counts(acc.acp_prompts);
        self.measured = acc.measured;
        self.estimated = acc.estimated;
        self.native_inference_calls = acc.native_inference_calls;
        self.internal_api_calls = acc.internal_api_calls;
        self.cache = acc.native_cache_usage;
        Ok(())
    }
}

fn map_outcome(outcome: Outcome) -> UsageOutcome {
    match outcome {
        Outcome::Succeeded => UsageOutcome::Succeeded,
        Outcome::Failed => UsageOutcome::Failed,
        Outcome::Cancelled => UsageOutcome::Cancelled,
        Outcome::Unknown => UsageOutcome::Interrupted,
    }
}

fn add_outcome(counts: &mut OutcomeCounts, outcome: Outcome) {
    match outcome {
        Outcome::Succeeded => counts.succeeded += 1,
        Outcome::Failed => counts.failed += 1,
        Outcome::Cancelled => counts.cancelled += 1,
        Outcome::Unknown => counts.unknown += 1,
    }
}

/// Exact per-field usage coverage and evidence counts for one statistical scope.
///
/// Every counter holds exact checked `u128` sums so retractions can restore `Complete` and
/// recover from `u64` export overflow without ever saturating.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct AgentUsageAccumulator {
    measured: PopulationCoverage,
    estimated: PopulationCoverage,
    native_api_attempts: Outcomes,
    native_inference_calls: FieldCoverage,
    native_cache_usage: CacheCoverageAccumulator,
    acp_prompts: Outcomes,
    internal_api_calls: FieldCoverage,
}

impl AgentUsageAccumulator {
    #[cfg(feature = "ledger")]
    pub(crate) fn has_internal_api_calls(&self) -> bool {
        self.internal_api_calls.sum > 0
    }

    /// Replace one effective contribution. A failed adjustment leaves the aggregate intact.
    ///
    /// # Errors
    ///
    /// Returns an arithmetic error if the previous contribution cannot be retracted or
    /// the updated sums cannot be represented in `u128`/`u64` evidence counts.
    pub fn apply_change(
        &mut self,
        before: Option<&UsageContribution>,
        after: Option<&UsageContribution>,
    ) -> Result<(), StatisticsArithmeticError> {
        let mut next = *self;
        if let Some(before) = before {
            next.apply(before, Direction::Retract)?;
        }
        if let Some(after) = after {
            next.apply(after, Direction::Add)?;
        }
        *self = next;
        Ok(())
    }

    /// Project representable counters and report whether any field exceeded its `u64` export range.
    ///
    /// Wide `u128` state is kept so subsequent retractions can restore an out-of-range field.
    pub fn snapshot(&self) -> (AgentUsageTotals, bool) {
        self.snapshot_with_gap(false)
    }

    /// Same as [`Self::snapshot`], attaching `CoverageReason::LedgerAdmissionGap` without
    /// altering known sums when `has_admission_gap` is `true`.
    pub fn snapshot_with_gap(&self, has_admission_gap: bool) -> (AgentUsageTotals, bool) {
        let mut overflowed = false;
        let measured = self.measured.totals(has_admission_gap, &mut overflowed);
        let estimated = self.estimated.totals(has_admission_gap, &mut overflowed);
        let native_inference_calls =
            KnownCounter::from_coverage(&self.native_inference_calls, has_admission_gap);
        overflowed |= native_inference_calls.overflow;
        let native_cache_usage = self
            .native_cache_usage
            .snapshot(has_admission_gap, &mut overflowed);
        let known_internal_api_calls =
            KnownCounter::from_coverage(&self.internal_api_calls, has_admission_gap);
        overflowed |= known_internal_api_calls.overflow;
        let totals = AgentUsageTotals {
            measured,
            native_inference_calls,
            native_cache_usage,
            estimated,
            native_api_attempts: self.native_api_attempts.totals(&mut overflowed),
            acp_prompts: self.acp_prompts.totals(&mut overflowed),
            known_internal_api_calls,
        };
        (totals, overflowed)
    }

    fn apply(
        &mut self,
        contribution: &UsageContribution,
        direction: Direction,
    ) -> Result<(), StatisticsArithmeticError> {
        self.measured.apply(&contribution.measured, direction)?;
        self.estimated.apply(&contribution.estimated, direction)?;
        self.native_api_attempts.apply(
            &contribution.native_api_attempts,
            direction,
            StatisticsCounter::NativeApiAttempts,
        )?;
        self.acp_prompts.apply(
            &contribution.acp_prompts,
            direction,
            StatisticsCounter::AcpPrompts,
        )?;
        apply_coverage(
            &mut self.native_inference_calls,
            &contribution.native_inference_calls,
            direction,
            StatisticsCounter::NativeInferenceCalls,
        )?;
        self.native_cache_usage
            .apply(&contribution.cache, direction)?;
        apply_coverage(
            &mut self.internal_api_calls,
            &contribution.internal_api_calls,
            direction,
            StatisticsCounter::InternalApiCalls,
        )
    }
}

#[derive(Clone, Copy)]
enum Direction {
    Add,
    Retract,
}

impl Direction {
    fn apply_u128(
        self,
        target: &mut u128,
        value: u128,
        counter: StatisticsCounter,
    ) -> Result<(), StatisticsArithmeticError> {
        *target = match self {
            Self::Add => target.checked_add(value).ok_or_else(|| overflow(counter))?,
            Self::Retract => target
                .checked_sub(value)
                .ok_or(StatisticsArithmeticError::Underflow { counter })?,
        };
        Ok(())
    }

    fn apply_u64(
        self,
        target: &mut u64,
        value: u64,
        counter: StatisticsCounter,
    ) -> Result<(), StatisticsArithmeticError> {
        *target = match self {
            Self::Add => target.checked_add(value).ok_or_else(|| overflow(counter))?,
            Self::Retract => target
                .checked_sub(value)
                .ok_or(StatisticsArithmeticError::Underflow { counter })?,
        };
        Ok(())
    }
}

fn apply_coverage(
    target: &mut FieldCoverage,
    delta: &FieldCoverage,
    direction: Direction,
    counter: StatisticsCounter,
) -> Result<(), StatisticsArithmeticError> {
    direction.apply_u128(&mut target.sum, delta.sum, counter)?;
    direction.apply_u64(&mut target.reported, delta.reported, counter)?;
    direction.apply_u64(&mut target.unknown, delta.unknown, counter)?;
    direction.apply_u64(&mut target.estimated, delta.estimated, counter)?;
    direction.apply_u64(&mut target.invalid, delta.invalid, counter)?;
    direction.apply_u64(&mut target.non_terminal, delta.non_terminal, counter)?;
    direction.apply_u64(&mut target.not_applicable, delta.not_applicable, counter)?;
    direction.apply_u64(&mut target.legacy_unknown, delta.legacy_unknown, counter)?;
    direction.apply_u64(
        &mut target.cancelled_before_usage,
        delta.cancelled_before_usage,
        counter,
    )?;
    target.overflow = u64::try_from(target.sum).is_err();
    Ok(())
}

/// Per-field [`FieldCoverage`] accumulators for one evidence population (measured or estimated).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct PopulationCoverage {
    pub input: FieldCoverage,
    pub output: FieldCoverage,
    pub cache_read: FieldCoverage,
    pub cache_write: FieldCoverage,
    pub reasoning: FieldCoverage,
    pub total: FieldCoverage,
}

impl PopulationCoverage {
    fn add_legacy_unknown_row(&mut self) {
        self.input.legacy_unknown += 1;
        self.output.legacy_unknown += 1;
        self.cache_read.legacy_unknown += 1;
        self.cache_write.legacy_unknown += 1;
        self.reasoning.legacy_unknown += 1;
        self.total.legacy_unknown += 1;
    }

    fn apply_reports(
        &mut self,
        reports: &pl_model_types::usage::FieldReports,
        outcome: UsageOutcome,
        is_terminal: Option<bool>,
    ) {
        self.input.apply_report(reports.input, outcome, is_terminal);
        self.output
            .apply_report(reports.output, outcome, is_terminal);
        self.cache_read
            .apply_report(reports.cache_read, outcome, is_terminal);
        self.cache_write
            .apply_report(reports.cache_write, outcome, is_terminal);
        self.reasoning
            .apply_report(reports.reasoning, outcome, is_terminal);
        self.total.apply_report(reports.total, outcome, is_terminal);
    }

    fn apply(
        &mut self,
        source: &Self,
        direction: Direction,
    ) -> Result<(), StatisticsArithmeticError> {
        use StatisticsCounter::*;
        for (target, delta, counter) in [
            (&mut self.input, &source.input, InputTokens),
            (&mut self.output, &source.output, OutputTokens),
            (&mut self.cache_read, &source.cache_read, CacheReadTokens),
            (&mut self.cache_write, &source.cache_write, CacheWriteTokens),
            (&mut self.reasoning, &source.reasoning, ReasoningTokens),
            (&mut self.total, &source.total, TotalTokens),
        ] {
            apply_coverage(target, delta, direction, counter)?;
        }
        Ok(())
    }

    fn totals(&self, has_admission_gap: bool, overflowed: &mut bool) -> TokenCounters {
        let project = |coverage: &FieldCoverage, overflowed: &mut bool| {
            let counter = KnownCounter::from_coverage(coverage, has_admission_gap);
            *overflowed |= counter.overflow;
            counter
        };
        TokenCounters {
            input_tokens: project(&self.input, overflowed),
            output_tokens: project(&self.output, overflowed),
            cache_read_tokens: project(&self.cache_read, overflowed),
            cache_write_tokens: project(&self.cache_write, overflowed),
            reasoning_tokens: project(&self.reasoning, overflowed),
            total_tokens: project(&self.total, overflowed),
        }
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
struct Outcomes {
    succeeded: u128,
    failed: u128,
    cancelled: u128,
    unknown: u128,
}

impl Outcomes {
    fn apply(
        &mut self,
        source: &OutcomeCounts,
        direction: Direction,
        counter: StatisticsCounter,
    ) -> Result<(), StatisticsArithmeticError> {
        for (state, value) in [
            (&mut self.succeeded, source.succeeded),
            (&mut self.failed, source.failed),
            (&mut self.cancelled, source.cancelled),
            (&mut self.unknown, source.unknown),
        ] {
            direction.apply_u128(state, u128::from(value), counter)?;
        }
        Ok(())
    }

    fn totals(&self, overflowed: &mut bool) -> OutcomeCounts {
        let mut narrow = |value| match u64::try_from(value) {
            Ok(value) => value,
            Err(_) => {
                *overflowed = true;
                0
            }
        };
        OutcomeCounts {
            succeeded: narrow(self.succeeded),
            failed: narrow(self.failed),
            cancelled: narrow(self.cancelled),
            unknown: narrow(self.unknown),
        }
    }
}

/// Reversible accumulator for valid same-receipt Native prompt-cache pairs.
///
/// Missing `reasoning` or `cache_write` never increments any unconfirmed count here.
/// Non-terminal and invalid pairs (`read + write > input`) are excluded from `sample_count`,
/// `input_tokens`, and `read_tokens`.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct CacheCoverageAccumulator {
    pub sample_count: u128,
    pub input_tokens: u128,
    pub read_tokens: u128,
    pub non_terminal_count: u64,
    pub invalid_count: u64,
    pub unreported_count: u64,
    pub cancelled_before_usage_count: u64,
    pub legacy_unknown_count: u64,
}

impl CacheCoverageAccumulator {
    fn apply_pair(&mut self, pair: &CachePairReport, outcome: UsageOutcome) {
        match *pair {
            CachePairReport::Valid {
                input_tokens,
                read_tokens,
            } => {
                self.sample_count = 1;
                self.input_tokens = u128::from(input_tokens);
                self.read_tokens = u128::from(read_tokens);
            }
            CachePairReport::NonTerminal { .. } => {
                self.non_terminal_count = 1;
            }
            CachePairReport::Invalid(_) => {
                self.invalid_count = 1;
            }
            CachePairReport::Unreported => {
                if outcome == UsageOutcome::Cancelled {
                    self.cancelled_before_usage_count = 1;
                } else {
                    self.unreported_count = 1;
                }
            }
            CachePairReport::NotApplicable => {}
        }
    }

    fn apply(
        &mut self,
        source: &Self,
        direction: Direction,
    ) -> Result<(), StatisticsArithmeticError> {
        use StatisticsCounter::{CacheReadTokens, CacheSamples, InputTokens};
        direction.apply_u128(&mut self.sample_count, source.sample_count, CacheSamples)?;
        direction.apply_u128(&mut self.input_tokens, source.input_tokens, InputTokens)?;
        direction.apply_u128(&mut self.read_tokens, source.read_tokens, CacheReadTokens)?;
        direction.apply_u64(
            &mut self.non_terminal_count,
            source.non_terminal_count,
            CacheSamples,
        )?;
        direction.apply_u64(&mut self.invalid_count, source.invalid_count, CacheSamples)?;
        direction.apply_u64(
            &mut self.unreported_count,
            source.unreported_count,
            CacheSamples,
        )?;
        direction.apply_u64(
            &mut self.cancelled_before_usage_count,
            source.cancelled_before_usage_count,
            CacheSamples,
        )?;
        direction.apply_u64(
            &mut self.legacy_unknown_count,
            source.legacy_unknown_count,
            CacheSamples,
        )
    }

    fn snapshot(&self, has_admission_gap: bool, overflowed: &mut bool) -> NativeCacheUsage {
        let mut reasons = CoverageReasons::EMPTY;
        if self.non_terminal_count > 0 {
            reasons.insert(CoverageReason::NonTerminal);
        }
        if self.invalid_count > 0 {
            reasons.insert(CoverageReason::Invalid);
        }
        if self.unreported_count > 0 {
            reasons.insert(CoverageReason::ProviderUnreported);
        }
        if self.cancelled_before_usage_count > 0 {
            reasons.insert(CoverageReason::CancelledBeforeUsage);
        }
        if self.legacy_unknown_count > 0 {
            reasons.insert(CoverageReason::LegacyUnknown);
        }
        let unconfirmed = self
            .non_terminal_count
            .saturating_add(self.invalid_count)
            .saturating_add(self.unreported_count)
            .saturating_add(self.cancelled_before_usage_count)
            .saturating_add(self.legacy_unknown_count);
        let (sample_count, input_tokens, read_tokens, overflow) = match (
            u64::try_from(self.sample_count),
            u64::try_from(self.input_tokens),
            u64::try_from(self.read_tokens),
        ) {
            (Ok(s), Ok(i), Ok(r)) => (s, i, r, false),
            _ => {
                *overflowed = true;
                reasons.insert(CoverageReason::Overflow);
                (u64::try_from(self.sample_count).unwrap_or(0), 0, 0, true)
            }
        };
        let applicable_count = sample_count.saturating_add(unconfirmed);
        if has_admission_gap && (applicable_count > 0 || sample_count > 0) {
            reasons.insert(CoverageReason::LedgerAdmissionGap);
        }
        let incomplete = unconfirmed > 0 || overflow || (has_admission_gap && applicable_count > 0);
        NativeCacheUsage {
            sample_count,
            input_tokens,
            read_tokens,
            incomplete,
            applicable_count,
            non_terminal_count: self.non_terminal_count,
            invalid_count: self.invalid_count,
            unreported_count: self
                .unreported_count
                .saturating_add(self.cancelled_before_usage_count),
            legacy_unknown_count: self.legacy_unknown_count,
            overflow,
            reasons,
        }
    }
}

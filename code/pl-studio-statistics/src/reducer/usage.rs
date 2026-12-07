//! Reversible aggregate state behind the published usage counters.

use serde::{Deserialize, Serialize};

use super::{StatisticsArithmeticError, StatisticsCounter, overflow};
use crate::{
    AgentUsageTotals, Completeness, KnownCounter, NativeCacheUsage, OutcomeCounts, TokenCounters,
};

/// Exact usage sums and evidence counts for one statistical scope.
///
/// Each contribution represents one terminal or one Native Thread summary. Persist the
/// state directly so removing a contribution can restore completeness and an in-range sum.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct AgentUsageAccumulator {
    measured: Population,
    estimated: Population,
    native_api_attempts: Outcomes,
    native_inference_calls: Counter,
    native_cache_usage: Cache,
    acp_prompts: Outcomes,
    internal_api_calls: Counter,
}

impl AgentUsageAccumulator {
    /// Replace one effective contribution. A failed adjustment leaves the aggregate intact.
    ///
    /// # Errors
    ///
    /// Returns an arithmetic error if the previous contribution cannot be retracted or
    /// the updated sums cannot be represented in the aggregate.
    pub fn apply_change(
        &mut self,
        before: Option<&AgentUsageTotals>,
        after: Option<&AgentUsageTotals>,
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

    /// Project representable counters and report whether any field exceeded its public range.
    ///
    /// Wide state is kept so subsequent retractions can restore an out-of-range field.
    pub fn snapshot(&self) -> (AgentUsageTotals, bool) {
        let mut overflowed = false;
        let totals = AgentUsageTotals {
            measured: self.measured.totals(&mut overflowed),
            estimated: self.estimated.totals(&mut overflowed),
            native_api_attempts: self.native_api_attempts.totals(&mut overflowed),
            native_inference_calls: self.native_inference_calls.total(&mut overflowed),
            native_cache_usage: self.native_cache_usage.snapshot(&mut overflowed),
            acp_prompts: self.acp_prompts.totals(&mut overflowed),
            known_internal_api_calls: self.internal_api_calls.total(&mut overflowed),
        };
        (totals, overflowed)
    }

    fn apply(
        &mut self,
        contribution: &AgentUsageTotals,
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
        self.native_inference_calls.apply(
            &contribution.native_inference_calls,
            direction,
            StatisticsCounter::NativeInferenceCalls,
        )?;
        self.native_cache_usage
            .apply(&contribution.native_cache_usage, direction)?;
        self.internal_api_calls.apply(
            &contribution.known_internal_api_calls,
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
    fn apply(
        self,
        target: &mut u128,
        value: u64,
        counter: StatisticsCounter,
    ) -> Result<(), StatisticsArithmeticError> {
        *target = match self {
            Self::Add => target
                .checked_add(value.into())
                .ok_or_else(|| overflow(counter))?,
            Self::Retract => target
                .checked_sub(value.into())
                .ok_or(StatisticsArithmeticError::Underflow { counter })?,
        };
        Ok(())
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
struct Counter {
    sum: u128,
    reported: u128,
    unreported: u128,
}

impl Counter {
    fn apply(
        &mut self,
        value: &KnownCounter,
        direction: Direction,
        counter: StatisticsCounter,
    ) -> Result<(), StatisticsArithmeticError> {
        if value.completeness != Completeness::Unknown {
            direction.apply(&mut self.sum, value.known, counter)?;
            direction.apply(&mut self.reported, 1, counter)?;
        }
        if value.unreported || value.completeness == Completeness::Partial {
            direction.apply(&mut self.unreported, 1, counter)?;
        }
        Ok(())
    }

    fn total(&self, overflowed: &mut bool) -> KnownCounter {
        let Ok(known) = u64::try_from(self.sum) else {
            *overflowed = true;
            return KnownCounter::default();
        };
        let completeness = match (self.reported > 0, self.unreported > 0) {
            (false, _) => Completeness::Unknown,
            (true, true) => Completeness::Partial,
            (true, false) => Completeness::Complete,
        };
        KnownCounter {
            known,
            completeness,
            unreported: self.unreported > 0,
        }
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
struct Population {
    input: Counter,
    output: Counter,
    cache_read: Counter,
    cache_write: Counter,
    reasoning: Counter,
}

impl Population {
    fn apply(
        &mut self,
        source: &TokenCounters,
        direction: Direction,
    ) -> Result<(), StatisticsArithmeticError> {
        use StatisticsCounter::*;
        for (state, value, counter) in [
            (&mut self.input, &source.input_tokens, InputTokens),
            (&mut self.output, &source.output_tokens, OutputTokens),
            (
                &mut self.cache_read,
                &source.cache_read_tokens,
                CacheReadTokens,
            ),
            (
                &mut self.cache_write,
                &source.cache_write_tokens,
                CacheWriteTokens,
            ),
            (
                &mut self.reasoning,
                &source.reasoning_tokens,
                ReasoningTokens,
            ),
        ] {
            state.apply(value, direction, counter)?;
        }
        Ok(())
    }

    fn totals(&self, overflowed: &mut bool) -> TokenCounters {
        TokenCounters {
            input_tokens: self.input.total(overflowed),
            output_tokens: self.output.total(overflowed),
            cache_read_tokens: self.cache_read.total(overflowed),
            cache_write_tokens: self.cache_write.total(overflowed),
            reasoning_tokens: self.reasoning.total(overflowed),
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
            direction.apply(state, value, counter)?;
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

/// Counts excluded samples separately so retracting the last incomplete contribution
/// can restore a complete pair without recalculating unrelated Native Threads.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
struct Cache {
    samples: u128,
    input: u128,
    read: u128,
    incomplete: u128,
}

impl Cache {
    fn apply(
        &mut self,
        source: &NativeCacheUsage,
        direction: Direction,
    ) -> Result<(), StatisticsArithmeticError> {
        use StatisticsCounter::{CacheReadTokens, CacheSamples, InputTokens};
        direction.apply(&mut self.samples, source.sample_count, CacheSamples)?;
        direction.apply(&mut self.input, source.input_tokens, InputTokens)?;
        direction.apply(&mut self.read, source.read_tokens, CacheReadTokens)?;
        direction.apply(
            &mut self.incomplete,
            u64::from(source.incomplete),
            CacheSamples,
        )
    }

    fn snapshot(&self, overflowed: &mut bool) -> NativeCacheUsage {
        match (
            u64::try_from(self.samples),
            u64::try_from(self.input),
            u64::try_from(self.read),
        ) {
            (Ok(sample_count), Ok(input_tokens), Ok(read_tokens)) => NativeCacheUsage {
                sample_count,
                input_tokens,
                read_tokens,
                incomplete: self.incomplete != 0,
            },
            _ => {
                *overflowed = true;
                NativeCacheUsage {
                    incomplete: true,
                    ..NativeCacheUsage::default()
                }
            }
        }
    }
}

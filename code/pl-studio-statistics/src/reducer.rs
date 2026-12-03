//! Pure computations over admitted facts: live differential rate, weighted performance, totals
//! and cost folds. Nothing here performs IO, starts tasks, holds global state or needs tokio.

use std::fmt;

use serde::{Deserialize, Serialize};

use crate::input::{
    CostObservation, Evidence, LiveObservation, ObservationUnit, Outcome, Source,
    TerminalObservation, UsageCounters,
};
use crate::models::UsageReportStatus;
use crate::snapshot::{
    ActiveStatistics, AgentCostSummary, AgentUsageTotals, CompletedStatistics, Completeness,
    CurrencyCost, KnownCounter, OutcomeCounts, StatisticsGapKind, StatisticsHealth, TokenCounters,
};

/// A checked statistics counter that may overflow.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StatisticsCounter {
    InputTokens,
    OutputTokens,
    CacheReadTokens,
    CacheWriteTokens,
    ReasoningTokens,
    InternalApiCalls,
    NativeApiAttempts,
    AcpPrompts,
    ThroughputOutputTokens,
    ThroughputResponseMillis,
    FirstTokenMillis,
    ThroughputSamples,
    FirstTokenSamples,
    CostObservations,
    CostAmount,
}

impl fmt::Display for StatisticsCounter {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(match self {
            Self::InputTokens => "input tokens",
            Self::OutputTokens => "output tokens",
            Self::CacheReadTokens => "cache read tokens",
            Self::CacheWriteTokens => "cache write tokens",
            Self::ReasoningTokens => "reasoning tokens",
            Self::InternalApiCalls => "internal api calls",
            Self::NativeApiAttempts => "native api attempts",
            Self::AcpPrompts => "acp prompts",
            Self::ThroughputOutputTokens => "throughput output tokens",
            Self::ThroughputResponseMillis => "throughput response millis",
            Self::FirstTokenMillis => "first token millis",
            Self::ThroughputSamples => "throughput samples",
            Self::FirstTokenSamples => "first token samples",
            Self::CostObservations => "cost observations",
            Self::CostAmount => "cost amount",
        })
    }
}

/// A checked accumulation could not represent a value.
///
/// The contribution is rejected and the accumulator keeps its previous value; the caller marks
/// [`StatisticsGapKind::Overflow`] instead of saturating or panicking.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum StatisticsArithmeticError {
    #[error("statistics counter {counter} overflowed; the contribution was rejected")]
    Overflow { counter: StatisticsCounter },
}

fn overflow(counter: StatisticsCounter) -> StatisticsArithmeticError {
    StatisticsArithmeticError::Overflow { counter }
}

/// Throughput between two cumulative live samples of one attempt.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LiveRate {
    pub tokens_per_second: f64,
    pub interval_tokens: u64,
    pub interval_millis: u64,
    pub evidence: Evidence,
}

/// Why a live observation left the reducer unchanged.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LiveIgnoredReason {
    /// The observation belongs to an execution instance that is not the current one.
    StaleInstance,
    /// The bound execution already ended; late samples of it are not live state any more.
    ExecutionEnded,
    /// The sample belongs to an auxiliary call, which never becomes the foreground display.
    Auxiliary,
    /// The producer reported its own usage as invalid.
    InvalidUsage,
    /// The source sequence did not advance past the latest accepted sample of the instance,
    /// including a late sample of an attempt that was already replaced.
    StaleSequence,
    /// Cumulative tokens or elapsed time did not grow, so no rate can be derived.
    NonMonotonic,
}

/// Result of folding one live observation.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LiveSampleOutcome {
    Accepted,
    Ignored(LiveIgnoredReason),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct CumulativeSample {
    output_tokens: u64,
    elapsed_ms: u64,
}

/// Differential live rate of one agent's foreground attempt.
///
/// A rate needs two valid, strictly growing cumulative samples of the same
/// `(instance_id, run_id, transport_attempt)` and evidence; it is `Δtokens * 1000 / Δelapsed_ms`.
/// A new attempt, a lag or a finished run discards the baseline, so a retry is never differenced
/// against the attempt it replaced. Auxiliary calls, samples with invalid usage, stale samples
/// and samples of a finished execution are ignored; samples without output keep the last valid
/// rate. The absence of a rate is `None`, never zero.
#[derive(Debug, Default)]
pub struct LiveRateReducer {
    instance: Option<String>,
    ended: bool,
    active: Option<ActiveStatistics>,
    baseline: Option<CumulativeSample>,
}

impl LiveRateReducer {
    /// Binds live state to a newly materialized execution; observations of any other instance
    /// are stale from now on.
    pub fn start_execution(&mut self, instance_id: impl Into<String>) {
        self.instance = Some(instance_id.into());
        self.ended = false;
        self.active = None;
        self.baseline = None;
    }

    /// The foreground attempt observed most recently, if any.
    pub fn active(&self) -> Option<&ActiveStatistics> {
        self.active.as_ref()
    }

    /// Folds one live observation into the foreground attempt.
    pub fn observe(&mut self, observation: &LiveObservation) -> LiveSampleOutcome {
        use LiveIgnoredReason::{
            Auxiliary, ExecutionEnded, InvalidUsage, NonMonotonic, StaleInstance, StaleSequence,
        };
        if self
            .instance
            .as_deref()
            .is_some_and(|current| current != observation.instance_id)
        {
            return LiveSampleOutcome::Ignored(StaleInstance);
        }
        if self.ended {
            return LiveSampleOutcome::Ignored(ExecutionEnded);
        }
        if observation.purpose.is_some() {
            return LiveSampleOutcome::Ignored(Auxiliary);
        }
        if observation.usage_status == UsageReportStatus::Invalid {
            return LiveSampleOutcome::Ignored(InvalidUsage);
        }
        if let Some(active) = &self.active
            && observation.source_sequence <= active.source_sequence
        {
            return LiveSampleOutcome::Ignored(StaleSequence);
        }
        let current = self.active.as_ref().filter(|active| {
            active.run_id == observation.run_id
                && active.transport_attempt == observation.transport_attempt
                && active.evidence == observation.evidence
        });
        // Another attempt or evidence starts without any baseline from the previous one.
        let baseline = match current {
            Some(_) => self.baseline,
            None => {
                self.baseline = None;
                None
            }
        };
        if let (Some(previous), Some(tokens)) = (baseline, observation.output_tokens)
            && (tokens <= previous.output_tokens || observation.elapsed_ms <= previous.elapsed_ms)
        {
            return LiveSampleOutcome::Ignored(NonMonotonic);
        }
        let live_rate = match (baseline, observation.output_tokens) {
            (Some(previous), Some(tokens)) => {
                let interval_tokens = tokens - previous.output_tokens;
                let interval_millis = observation.elapsed_ms - previous.elapsed_ms;
                Some(LiveRate {
                    tokens_per_second: interval_tokens as f64 * 1_000.0 / interval_millis as f64,
                    interval_tokens,
                    interval_millis,
                    evidence: observation.evidence,
                })
            }
            // A sample without output keeps the last valid rate; it only refreshes the attempt.
            _ => current.and_then(|active| active.live_rate),
        };
        if let Some(tokens) = observation.output_tokens {
            self.baseline = Some(CumulativeSample {
                output_tokens: tokens,
                elapsed_ms: observation.elapsed_ms,
            });
        }
        if self.instance.is_none() {
            self.instance = Some(observation.instance_id.clone());
        }
        self.active = Some(ActiveStatistics {
            instance_id: observation.instance_id.clone(),
            run_id: observation.run_id.clone(),
            transport_attempt: observation.transport_attempt,
            phase: observation.phase,
            live_rate,
            context_used_tokens: observation
                .context_used_tokens
                .or(current.and_then(|active| active.context_used_tokens)),
            context_size_tokens: observation
                .context_size_tokens
                .or(current.and_then(|active| active.context_size_tokens)),
            evidence: observation.evidence,
            source_sequence: observation.source_sequence,
            elapsed_ms: observation.elapsed_ms,
        });
        LiveSampleOutcome::Accepted
    }

    /// Samples of this instance were dropped (lag): the differential baseline is discarded, the
    /// last valid rate stays displayed and the next two valid samples recompute it.
    pub fn mark_lag(&mut self) {
        self.baseline = None;
    }

    /// A run of this instance finished; only that run's attempt ends, so an auxiliary terminal
    /// never clears another run's live state.
    pub fn finish_attempt(&mut self, instance_id: &str, run_id: &str) {
        if self
            .active
            .as_ref()
            .is_some_and(|active| active.instance_id == instance_id && active.run_id == run_id)
        {
            self.active = None;
            self.baseline = None;
        }
    }

    /// The bound execution ended; its live state ends while its instance stays closed to late
    /// samples until the next `start_execution`.
    pub fn end_execution(&mut self) {
        self.ended = true;
        self.active = None;
        self.baseline = None;
    }
}

/// Comparable population a terminal's performance belongs to.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum PerformancePopulation {
    Measured,
    Estimated,
}

/// Classifies the population a terminal's throughput may enter.
///
/// A text estimate is always estimated whatever evidence a producer attached, so it can never
/// reach a measured model ranking. Unknown evidence (legacy rows) enters neither population.
pub fn performance_population(observation: &TerminalObservation) -> Option<PerformancePopulation> {
    match observation.source {
        Source::AcpTextEstimate => Some(PerformancePopulation::Estimated),
        _ => match observation.evidence {
            Evidence::Measured => Some(PerformancePopulation::Measured),
            Evidence::Estimated => Some(PerformancePopulation::Estimated),
            Evidence::Unknown => None,
        },
    }
}

/// A valid numerator/denominator pair of one successful terminal.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ThroughputSample {
    pub output_tokens: u64,
    pub response_millis: u64,
}

impl ThroughputSample {
    /// Output tokens per second over the *total* response time, first-token wait included.
    ///
    /// This is the only comparable speed. `decode_millis` is a post-first-token diagnostic and
    /// must never be the denominator: it would inflate the rate and make a sample with a long
    /// first-token wait look faster than one without it.
    pub fn tokens_per_second(&self) -> f64 {
        self.output_tokens as f64 * 1_000.0 / self.response_millis as f64
    }
}

/// Extracts the throughput pair of a successful terminal under the Native validity gate:
/// succeeded, known non-legacy usage, positive output and a known positive total response time.
/// Any other terminal has no pair; it still remains in the caller's details.
pub fn terminal_throughput_sample(observation: &TerminalObservation) -> Option<ThroughputSample> {
    if observation.outcome != Outcome::Succeeded
        || matches!(
            observation.usage_status,
            UsageReportStatus::Invalid | UsageReportStatus::LegacyUnknown
        )
        || performance_population(observation).is_none()
    {
        return None;
    }
    let output_tokens = observation
        .usage
        .output_tokens
        .filter(|tokens| *tokens > 0)?;
    if !observation.timing.has_throughput_sample() {
        return None;
    }
    Some(ThroughputSample {
        output_tokens,
        response_millis: observation.timing.response_millis?,
    })
}

/// Which parts of one terminal entered a [`PerformanceAggregate`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PerformanceContribution {
    pub throughput: bool,
    pub first_token: bool,
}

impl PerformanceContribution {
    /// Nothing of the terminal entered the aggregate.
    pub const NONE: Self = Self {
        throughput: false,
        first_token: false,
    };
}

/// Weighted performance of one population.
///
/// Throughput is `sum(output_tokens) * 1000 / sum(response_millis)`; a mean of per-sample rates
/// would over-weight short samples and is never computed. The first-token latency is the mean
/// over the known samples only; an unknown latency is not a zero. Samples without output or
/// with invalid timing are excluded here while the caller keeps their details.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PerformanceAggregate {
    population: PerformancePopulation,
    throughput_sample_count: u64,
    output_tokens: u64,
    response_millis: u64,
    first_token_sample_count: u64,
    ttft_millis: u64,
}

impl PerformanceAggregate {
    pub fn new(population: PerformancePopulation) -> Self {
        Self {
            population,
            throughput_sample_count: 0,
            output_tokens: 0,
            response_millis: 0,
            first_token_sample_count: 0,
            ttft_millis: 0,
        }
    }

    pub fn population(&self) -> PerformancePopulation {
        self.population
    }

    /// Folds one terminal. Terminals of another population or without a valid pair contribute
    /// nothing; on overflow nothing is folded.
    ///
    /// # Errors
    ///
    /// Returns [`StatisticsArithmeticError::Overflow`] when a sum would not fit.
    pub fn record(
        &mut self,
        observation: &TerminalObservation,
    ) -> Result<PerformanceContribution, StatisticsArithmeticError> {
        if performance_population(observation) != Some(self.population) {
            return Ok(PerformanceContribution::NONE);
        }
        let Some(sample) = terminal_throughput_sample(observation) else {
            return Ok(PerformanceContribution::NONE);
        };
        let ttft_millis = observation.timing.ttft_sample();
        let output_tokens = self
            .output_tokens
            .checked_add(sample.output_tokens)
            .ok_or_else(|| overflow(StatisticsCounter::ThroughputOutputTokens))?;
        let response_millis = self
            .response_millis
            .checked_add(sample.response_millis)
            .ok_or_else(|| overflow(StatisticsCounter::ThroughputResponseMillis))?;
        let throughput_sample_count = self
            .throughput_sample_count
            .checked_add(1)
            .ok_or_else(|| overflow(StatisticsCounter::ThroughputSamples))?;
        let (first_token_sample_count, ttft_sum) = match ttft_millis {
            Some(ttft_millis) => (
                self.first_token_sample_count
                    .checked_add(1)
                    .ok_or_else(|| overflow(StatisticsCounter::FirstTokenSamples))?,
                self.ttft_millis
                    .checked_add(ttft_millis)
                    .ok_or_else(|| overflow(StatisticsCounter::FirstTokenMillis))?,
            ),
            None => (self.first_token_sample_count, self.ttft_millis),
        };
        self.output_tokens = output_tokens;
        self.response_millis = response_millis;
        self.throughput_sample_count = throughput_sample_count;
        self.first_token_sample_count = first_token_sample_count;
        self.ttft_millis = ttft_sum;
        Ok(PerformanceContribution {
            throughput: true,
            first_token: ttft_millis.is_some(),
        })
    }

    /// Number of terminals that entered the throughput sums.
    pub fn throughput_sample_count(&self) -> u64 {
        self.throughput_sample_count
    }

    /// Number of terminals that entered the first-token mean.
    pub fn first_token_sample_count(&self) -> u64 {
        self.first_token_sample_count
    }

    /// Weighted output throughput; `None` until a valid sample exists.
    pub fn tokens_per_second(&self) -> Option<f64> {
        (self.throughput_sample_count > 0).then(|| {
            ThroughputSample {
                output_tokens: self.output_tokens,
                response_millis: self.response_millis,
            }
            .tokens_per_second()
        })
    }

    /// Mean first-token latency over the known samples only; `None` until one is known.
    pub fn average_ttft_millis(&self) -> Option<f64> {
        (self.first_token_sample_count > 0)
            .then(|| self.ttft_millis as f64 / self.first_token_sample_count as f64)
    }
}

impl KnownCounter {
    /// Folds one reported value; `None` only lowers completeness and never adds a zero.
    ///
    /// # Errors
    ///
    /// Returns [`StatisticsArithmeticError::Overflow`] when the sum would not fit; the counter
    /// then keeps its previous value.
    pub fn record(
        &mut self,
        value: Option<u64>,
        counter: StatisticsCounter,
    ) -> Result<(), StatisticsArithmeticError> {
        match value {
            Some(value) => {
                let known = self
                    .known
                    .checked_add(value)
                    .ok_or_else(|| overflow(counter))?;
                self.known = known;
                if self.completeness == Completeness::Unknown {
                    self.completeness = if self.unreported {
                        Completeness::Partial
                    } else {
                        Completeness::Complete
                    };
                }
            }
            None => {
                self.unreported = true;
                if self.completeness == Completeness::Complete {
                    self.completeness = Completeness::Partial;
                }
            }
        }
        Ok(())
    }
}

impl TokenCounters {
    /// Folds the per-field counters of one usage report.
    ///
    /// # Errors
    ///
    /// Returns the [`StatisticsArithmeticError`] of the first counter that would overflow.
    pub fn record(&mut self, usage: &UsageCounters) -> Result<(), StatisticsArithmeticError> {
        self.input_tokens
            .record(usage.input_tokens, StatisticsCounter::InputTokens)?;
        self.output_tokens
            .record(usage.output_tokens, StatisticsCounter::OutputTokens)?;
        self.cache_read_tokens
            .record(usage.cache_read_tokens, StatisticsCounter::CacheReadTokens)?;
        self.cache_write_tokens.record(
            usage.cache_write_tokens,
            StatisticsCounter::CacheWriteTokens,
        )?;
        self.reasoning_tokens
            .record(usage.reasoning_tokens, StatisticsCounter::ReasoningTokens)
    }
}

impl OutcomeCounts {
    /// Counts one observation under its outcome.
    ///
    /// # Errors
    ///
    /// Returns [`StatisticsArithmeticError::Overflow`] when the count would not fit.
    pub fn record(
        &mut self,
        outcome: Outcome,
        counter: StatisticsCounter,
    ) -> Result<(), StatisticsArithmeticError> {
        let target = match outcome {
            Outcome::Succeeded => &mut self.succeeded,
            Outcome::Failed => &mut self.failed,
            Outcome::Cancelled => &mut self.cancelled,
            Outcome::Unknown => &mut self.unknown,
        };
        *target = target.checked_add(1).ok_or_else(|| overflow(counter))?;
        Ok(())
    }
}

impl AgentUsageTotals {
    /// Folds one terminal: tokens go to the population of their evidence, counts to their unit,
    /// and verified internal calls are only known for ACP prompts.
    ///
    /// # Errors
    ///
    /// Returns the [`StatisticsArithmeticError`] of the first counter that would overflow; on
    /// error no counter changes.
    pub fn record(
        &mut self,
        observation: &TerminalObservation,
    ) -> Result<(), StatisticsArithmeticError> {
        let mut next = *self;
        match observation.evidence {
            Evidence::Measured => next.measured.record(&observation.usage)?,
            Evidence::Estimated => next.estimated.record(&observation.usage)?,
            Evidence::Unknown => {}
        }
        match observation.unit {
            ObservationUnit::ApiAttempt => next
                .native_api_attempts
                .record(observation.outcome, StatisticsCounter::NativeApiAttempts)?,
            ObservationUnit::AcpPrompt => {
                next.acp_prompts
                    .record(observation.outcome, StatisticsCounter::AcpPrompts)?;
                next.known_internal_api_calls
                    .record(observation.call_count, StatisticsCounter::InternalApiCalls)?;
            }
        }
        *self = next;
        Ok(())
    }
}

impl AgentCostSummary {
    /// Folds one terminal's Native cost. A terminal without cost information (every ACP prompt
    /// and every unpriced Native call) counts as unknown; a cost with a currency but no amount
    /// makes that currency partial.
    ///
    /// # Errors
    ///
    /// Returns [`StatisticsArithmeticError::Overflow`] when a count or sum would not fit; on
    /// error nothing changes.
    pub fn record_terminal(
        &mut self,
        cost: Option<&CostObservation>,
    ) -> Result<(), StatisticsArithmeticError> {
        let Some(cost) = cost else {
            self.observations_without_cost = self
                .observations_without_cost
                .checked_add(1)
                .ok_or_else(|| overflow(StatisticsCounter::CostObservations))?;
            return Ok(());
        };
        let mut next = self.clone();
        let entry = next.entry(&cost.currency);
        match cost.amount {
            Some(amount) => {
                let total = entry.native_estimated.unwrap_or(0.0) + amount;
                if !total.is_finite() {
                    return Err(overflow(StatisticsCounter::CostAmount));
                }
                entry.native_estimated = Some(total);
                if entry.completeness == Completeness::Unknown {
                    entry.completeness = Completeness::Complete;
                }
            }
            None => entry.completeness = Completeness::Partial,
        }
        entry.refresh_known_total()?;
        *self = next;
        Ok(())
    }

    /// Adds the attributed and lifetime amounts of one ACP remote-session cost state in
    /// `currency`. Both are cumulative snapshots that were already baselined per session, so
    /// they are summed over sessions and never over repeated notifications.
    ///
    /// # Errors
    ///
    /// Returns [`StatisticsArithmeticError::Overflow`] when a sum is not finite; on error
    /// nothing changes.
    pub fn record_acp_attributed(
        &mut self,
        currency: &str,
        attributed_amount: f64,
        lifetime_amount: f64,
    ) -> Result<(), StatisticsArithmeticError> {
        let mut next = self.clone();
        let entry = next.entry(currency);
        let attributed = entry.reported_acp_attributed.unwrap_or(0.0) + attributed_amount;
        let lifetime = entry.reported_acp_lifetime.unwrap_or(0.0) + lifetime_amount;
        if !attributed.is_finite() || !lifetime.is_finite() {
            return Err(overflow(StatisticsCounter::CostAmount));
        }
        entry.reported_acp_attributed = Some(attributed);
        entry.reported_acp_lifetime = Some(lifetime);
        if entry.completeness == Completeness::Unknown {
            entry.completeness = Completeness::Complete;
        }
        entry.refresh_known_total()?;
        *self = next;
        Ok(())
    }

    /// Marks `currency` partial, e.g. because an ACP cost state kept a regressed amount.
    pub fn mark_partial(&mut self, currency: &str) {
        self.entry(currency).completeness = Completeness::Partial;
    }

    fn entry(&mut self, currency: &str) -> &mut CurrencyCost {
        match self
            .currencies
            .binary_search_by(|entry| entry.currency.as_str().cmp(currency))
        {
            Ok(index) => &mut self.currencies[index],
            Err(index) => {
                self.currencies.insert(
                    index,
                    CurrencyCost {
                        currency: currency.to_owned(),
                        native_estimated: None,
                        reported_acp_attributed: None,
                        reported_acp_lifetime: None,
                        known_attributed_total: None,
                        completeness: Completeness::Unknown,
                    },
                );
                &mut self.currencies[index]
            }
        }
    }
}

impl CurrencyCost {
    fn refresh_known_total(&mut self) -> Result<(), StatisticsArithmeticError> {
        let total = match (self.native_estimated, self.reported_acp_attributed) {
            (Some(native), Some(acp)) => Some(native + acp),
            (Some(only), None) | (None, Some(only)) => Some(only),
            (None, None) => None,
        };
        if total.is_some_and(|total| !total.is_finite()) {
            return Err(overflow(StatisticsCounter::CostAmount));
        }
        self.known_attributed_total = total;
        Ok(())
    }
}

impl CompletedStatistics {
    /// Projects one terminal; the throughput follows the same validity gate as the aggregates.
    pub fn from_terminal(observation: &TerminalObservation) -> Self {
        Self {
            record_id: observation.record_id.clone(),
            source: observation.source,
            unit: observation.unit,
            outcome: observation.outcome,
            completed_at: observation.completed_at,
            tokens_per_second: terminal_throughput_sample(observation)
                .map(|sample| sample.tokens_per_second()),
            ttft_millis: observation.timing.ttft_sample(),
            response_millis: observation.timing.response_millis,
            usage: observation.usage,
            usage_status: observation.usage_status,
            evidence: observation.evidence,
        }
    }

    /// Whether `candidate` replaces this record: a later completion, or a late upgrade of the
    /// same record. An older terminal may update history and totals but never rolls the
    /// agent's last-completed display back.
    pub fn superseded_by(&self, candidate: &TerminalObservation) -> bool {
        candidate.record_id == self.record_id || candidate.completed_at >= self.completed_at
    }
}

impl StatisticsHealth {
    /// Sets the flag that owns `kind`; the flags are independent and never imply each other.
    pub fn mark(&mut self, kind: StatisticsGapKind) {
        match kind {
            StatisticsGapKind::LiveGap => self.live_gap = true,
            StatisticsGapKind::StatisticsPending => self.statistics_pending = true,
            StatisticsGapKind::StatisticsGap
            | StatisticsGapKind::AdmissionFailed
            | StatisticsGapKind::Conflict
            | StatisticsGapKind::Overflow => self.statistics_gap = true,
            StatisticsGapKind::ReadFailed => self.read_failed = true,
            StatisticsGapKind::MeasurementUnavailable => self.measurement_unavailable = true,
        }
    }

    /// Whether the flag owned by `kind` is set.
    pub fn is_marked(&self, kind: StatisticsGapKind) -> bool {
        match kind {
            StatisticsGapKind::LiveGap => self.live_gap,
            StatisticsGapKind::StatisticsPending => self.statistics_pending,
            StatisticsGapKind::StatisticsGap
            | StatisticsGapKind::AdmissionFailed
            | StatisticsGapKind::Conflict
            | StatisticsGapKind::Overflow => self.statistics_gap,
            StatisticsGapKind::ReadFailed => self.read_failed,
            StatisticsGapKind::MeasurementUnavailable => self.measurement_unavailable,
        }
    }
}

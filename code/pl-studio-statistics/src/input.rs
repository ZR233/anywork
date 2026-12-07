//! Source-independent facts admitted into the statistics service.
//!
//! Producers hand over explicit enum values, never JSON with string event names. Every optional
//! field is unknown (`None`) rather than zero-filled, so a reported zero and a missing value stay
//! distinguishable through persistence and into the published snapshot.

use pl_model_types::model::{
    CostAssessment, CostEvidence, CostKind, CostValue, Currency, Decimal, UsageCosts,
    decimal_string,
};
use pl_protocol::FirstOutputSource;
use serde::{Deserialize, Serialize};

use crate::agent::AgentKey;
use crate::models::UsageReportStatus;

/// One fact admitted through a bound statistics sink.
///
/// The bound `AgentKey` is known to the sink and never travels inside the fact.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum StatisticsInput {
    /// Progress of the foreground attempt; latest-value, never billed and never accumulated.
    Live(LiveObservation),
    /// Current context capacity and occupancy, including notifications between prompts.
    Context(ContextObservation),
    /// Final state of one API attempt or ACP prompt; the durable billing fact. Boxed so the
    /// high-frequency live samples do not pay for the terminal's size.
    Terminal(Box<TerminalObservation>),
    /// Verified measurement completing an already admitted ACP terminal with the same record id.
    AcpMeasurement(AcpMeasurement),
    /// Cumulative cost an ACP peer reported for a remote session.
    AcpCost(AcpCostObservation),
    /// The bound execution finished: its live baseline ends and its admission closes.
    ExecutionEnded,
}

/// Absolute context occupancy of the bound execution, never a usage delta.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ContextObservation {
    pub source_sequence: u64,
    pub used_tokens: u64,
    pub size_tokens: u64,
    pub observed_at: i64,
}

/// Nature of the evidence behind a fact.
///
/// This is the sample's quality and never substitutes [`UsageReportStatus`], which only says how
/// complete the original usage report was.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum Evidence {
    Measured,
    Estimated,
    #[default]
    Unknown,
}

/// Producer that observed a fact.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum Source {
    NativeApi,
    AcpProtocol,
    /// ACP prompt text progress converted to tokens; never a measured model call.
    AcpTextEstimate,
    /// Verified generation log of an ACP agent.
    AgYLog,
    #[default]
    LegacyUnknown,
}

/// What one terminal counts as.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum ObservationUnit {
    /// One physical Native API transport attempt; a domain request retry has its own record.
    ApiAttempt,
    /// One ACP prompt whatever happened internally; never an API request count.
    AcpPrompt,
}

/// Final result of one terminal.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum Outcome {
    Succeeded,
    Failed,
    Cancelled,
    #[default]
    Unknown,
}

/// Execution phase carried by a live observation.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum StatisticsPhase {
    Preparing,
    AwaitingStorage,
    #[default]
    Running,
    Stopping,
}

/// Raw usage counters of one report; every counter is independently unknown.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UsageCounters {
    pub input_tokens: Option<u64>,
    pub output_tokens: Option<u64>,
    pub cache_read_tokens: Option<u64>,
    pub cache_write_tokens: Option<u64>,
    pub reasoning_tokens: Option<u64>,
    pub total_tokens: Option<u64>,
}

/// Latencies of one terminal in milliseconds; a missing value was never measured.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TimingObservation {
    pub ttft_millis: Option<u64>,
    /// Post-first-token generation time; a diagnostic, never a throughput denominator.
    pub decode_millis: Option<u64>,
    /// Total response time including the wait for the first token.
    pub response_millis: Option<u64>,
    pub first_output_source: FirstOutputSource,
}

impl TimingObservation {
    /// The first-token boundary is either fully known inside the total response or fully unknown.
    pub fn first_output_boundary_consistent(&self) -> bool {
        match (self.ttft_millis, self.decode_millis) {
            (None, None) => true,
            (Some(ttft_millis), Some(decode_millis)) => match self.response_millis {
                Some(response_millis) => {
                    ttft_millis <= response_millis && decode_millis == response_millis - ttft_millis
                }
                None => false,
            },
            (Some(_), None) | (None, Some(_)) => false,
        }
    }

    /// A known positive total response time with a consistent optional first-token boundary.
    /// Only such timing pairs with output tokens for throughput.
    pub fn has_throughput_sample(&self) -> bool {
        matches!(self.response_millis, Some(response_millis) if response_millis > 0)
            && self.first_output_boundary_consistent()
    }

    /// The measured first-token latency, only when the boundary is consistent.
    pub fn ttft_sample(&self) -> Option<u64> {
        if self.first_output_boundary_consistent() {
            self.ttft_millis
        } else {
            None
        }
    }
}

/// Turn and run a terminal belongs to; either part may be unknown.
#[derive(Debug, Clone, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RunCorrelation {
    pub turn_id: Option<String>,
    pub run_id: Option<String>,
}

pub(crate) fn validate_costs(costs: &UsageCosts) -> Result<(), StatisticsAdmissionError> {
    for assessment in [&costs.standard, &costs.actual] {
        if let CostValue::Known { amount, .. } = &assessment.value
            && amount.amount < Decimal::ZERO
        {
            return Err(StatisticsAdmissionError::Invalid {
                reason: "cost amount must be non-negative",
            });
        }
    }
    Ok(())
}

/// Final state of one API attempt or ACP prompt, normalized from any source.
///
/// `record_id` is the physical record identity (Native `inference_id`, ACP
/// `acp:{generation}:{sequence}`): the same id with the same content is a no-op, the same id
/// with different facts is a conflict. `completed_at` is the original observation time in UTC
/// seconds, not the storage time. Every optional field is unknown rather than defaulted, so a
/// reported zero stays `Some(0)`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TerminalObservation {
    pub record_id: String,
    pub unit: ObservationUnit,
    pub source: Source,
    pub outcome: Outcome,
    /// Original observation time in UTC seconds.
    pub completed_at: i64,
    pub purpose: Option<String>,
    pub account_id: Option<String>,
    pub account_name: Option<String>,
    pub configured_model: Option<String>,
    pub sent_model: Option<String>,
    pub reported_model: Option<String>,
    pub effort: Option<String>,
    pub requested_service_tier: Option<String>,
    pub correlation: RunCorrelation,
    /// Verified internal API calls behind an ACP prompt; unknown without a measurement.
    pub call_count: Option<u64>,
    pub usage: UsageCounters,
    pub timing: TimingObservation,
    pub usage_status: UsageReportStatus,
    pub evidence: Evidence,
    /// Frozen pricing or charge evidence. Even a wholly unpriced record carries two unknowns.
    pub costs: UsageCosts,
    /// Adapter-proven ACP coverage identity; missing positions cannot prove disjointness.
    pub acp_cost_scope: Option<AcpPromptCostScope>,
}

impl TerminalObservation {
    pub const fn cost_coverage_unit(&self) -> CostCoverageUnit {
        match self.unit {
            ObservationUnit::ApiAttempt => CostCoverageUnit::NativeAttempt,
            ObservationUnit::AcpPrompt => CostCoverageUnit::AcpPrompt,
        }
    }

    /// # Errors
    ///
    /// Returns [`StatisticsAdmissionError::Invalid`] for a blank record id or an invalid cost.
    pub fn validate(&self) -> Result<(), StatisticsAdmissionError> {
        if self.record_id.trim().is_empty() {
            return Err(StatisticsAdmissionError::Invalid {
                reason: "terminal record id is empty",
            });
        }
        if let Some(scope) = &self.acp_cost_scope {
            scope.session.validate()?;
            if self.unit != ObservationUnit::AcpPrompt
                || self
                    .account_id
                    .as_ref()
                    .is_some_and(|account| account != &scope.session.account_id)
                || scope
                    .interval
                    .is_some_and(|interval| interval.start >= interval.end)
            {
                return Err(StatisticsAdmissionError::Invalid {
                    reason: "terminal ACP scope is inconsistent or empty",
                });
            }
        }
        validate_costs(&self.costs)
    }
}

/// Progress of the foreground attempt of one execution instance.
///
/// Live data is never billed, never enters the ledger and never accumulates into totals. The
/// `(instance_id, run_id, transport_attempt)` key separates retries and auxiliary calls; a
/// model change is a new run, so samples are never differenced across models.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LiveObservation {
    pub instance_id: String,
    /// Request or prompt the sample belongs to.
    pub run_id: String,
    pub turn_id: Option<String>,
    /// Opaque purpose of an auxiliary call (title, review, compaction); such samples never
    /// become the foreground display.
    pub purpose: Option<String>,
    pub transport_attempt: u32,
    /// Monotonic sequence of the producing source; stale samples are ignored.
    pub source_sequence: u64,
    /// Time since the attempt started, as reported by the source.
    pub elapsed_ms: u64,
    /// Cumulative output tokens reported so far; `None` when this sample carried none.
    pub output_tokens: Option<u64>,
    /// Current context occupancy; this is not a cumulative token count.
    pub context_used_tokens: Option<u64>,
    pub context_size_tokens: Option<u64>,
    pub phase: StatisticsPhase,
    pub usage_status: UsageReportStatus,
    pub evidence: Evidence,
}

impl LiveObservation {
    /// # Errors
    ///
    /// Returns [`StatisticsAdmissionError::Invalid`] for blank identities or a context usage
    /// larger than its size.
    pub fn validate(&self) -> Result<(), StatisticsAdmissionError> {
        if self.instance_id.trim().is_empty() || self.run_id.trim().is_empty() {
            return Err(StatisticsAdmissionError::Invalid {
                reason: "live observation identity is empty",
            });
        }
        if let (Some(used), Some(size)) = (self.context_used_tokens, self.context_size_tokens)
            && used > size
        {
            return Err(StatisticsAdmissionError::Invalid {
                reason: "live context usage exceeds its size",
            });
        }
        Ok(())
    }
}

/// Fixed time window of one measurement read, in UTC milliseconds.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MeasurementWindow {
    pub started_at_millis: i64,
    pub finished_at_millis: i64,
}

/// Verified measurement that completes an ACP terminal with the same record id.
///
/// Only the counters the source log proves are carried; missing counters stay unknown.
/// A model is reported only when all verified steps agree.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AcpMeasurement {
    /// Frozen `record_id` of the ACP terminal this measurement completes.
    pub record_id: String,
    /// Run the measured prompt window belongs to.
    pub run_id: String,
    pub window: MeasurementWindow,
    /// Agent the measured prompt belonged to; must equal the key of the admitting sink.
    pub agent: AgentKey,
    pub account_id: String,
    /// UUID of the source conversation; with the account and prompt index it identifies the
    /// measured fact uniquely across rescans and recoveries.
    pub conversation_id: String,
    pub prompt_index: u64,
    /// Totals of the verified model steps. Output is required and includes reasoning.
    /// Input includes cache reads and writes; both are also recorded separately when known.
    pub usage: UsageCounters,
    /// Sum of the verified model generation times, not the prompt wall time.
    pub response_millis: u64,
    /// Number of verified model steps.
    pub calls: u64,
    /// One concrete source-reported identifier shared by every verified generation.
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub reported_model: Option<String>,
    /// Re-evaluation from verified evidence and the original billing context.
    /// An unknown dimension does not erase existing evidence.
    pub costs: Option<Box<UsageCosts>>,
}

impl AcpMeasurement {
    /// # Errors
    ///
    /// Returns [`StatisticsAdmissionError::Invalid`] for blank identities, missing or zero
    /// output, a zero duration, or an invalid cost.
    pub fn validate(&self) -> Result<(), StatisticsAdmissionError> {
        if self.record_id.trim().is_empty()
            || self.run_id.trim().is_empty()
            || self.account_id.trim().is_empty()
            || self.conversation_id.trim().is_empty()
        {
            return Err(StatisticsAdmissionError::Invalid {
                reason: "measurement identity is empty",
            });
        }
        if self.response_millis == 0 {
            return Err(StatisticsAdmissionError::Invalid {
                reason: "measurement response time must be positive",
            });
        }
        if !matches!(self.usage.output_tokens, Some(output) if output > 0) {
            return Err(StatisticsAdmissionError::Invalid {
                reason: "measurement output tokens must be positive",
            });
        }
        if let Some(costs) = &self.costs {
            validate_costs(costs)?;
        }
        Ok(())
    }

    /// Projects `terminal` with this measurement, replacing the estimate as one group.
    /// Use the reducer when comparing this candidate against already settled evidence.
    ///
    /// Usage, response time, call count, evidence and source change together because
    /// the estimate and the measurement use different time bases. The source-reported model,
    /// when known, is recorded separately from the configured model.
    ///
    /// # Errors
    ///
    /// Returns [`StatisticsAdmissionError::Conflict`] when the record id or the account differs:
    /// the measurement then belongs to another prompt and must not be attached here.
    pub fn upgrade(
        &self,
        terminal: &TerminalObservation,
    ) -> Result<TerminalObservation, StatisticsAdmissionError> {
        self.validate()?;
        if terminal.record_id != self.record_id {
            return Err(StatisticsAdmissionError::Conflict {
                reason: "measurement record id differs from the terminal",
            });
        }
        if let Some(account_id) = &terminal.account_id
            && account_id != &self.account_id
        {
            return Err(StatisticsAdmissionError::Conflict {
                reason: "measurement account differs from the terminal",
            });
        }
        if terminal.unit != ObservationUnit::AcpPrompt
            || terminal
                .correlation
                .run_id
                .as_ref()
                .is_some_and(|run| run != &self.run_id)
            || terminal
                .acp_cost_scope
                .as_ref()
                .is_some_and(|scope| scope.session.account_id != self.account_id)
        {
            return Err(StatisticsAdmissionError::Conflict {
                reason: "measurement scope differs from the terminal",
            });
        }
        let mut upgraded = terminal.clone();
        upgraded.source = Source::AgYLog;
        upgraded.evidence = Evidence::Measured;
        upgraded.call_count = Some(self.calls);
        if let Some(model) = &self.reported_model {
            upgraded.reported_model = Some(model.clone());
        }
        upgraded.usage = self.usage;
        upgraded.timing.ttft_millis = None;
        upgraded.timing.decode_millis = None;
        upgraded.timing.response_millis = Some(self.response_millis);
        upgraded.usage_status = if [
            self.usage.input_tokens,
            self.usage.cache_read_tokens,
            self.usage.cache_write_tokens,
            self.usage.reasoning_tokens,
            self.usage.total_tokens,
        ]
        .into_iter()
        .all(|counter| counter.is_some())
        {
            UsageReportStatus::Reported
        } else {
            UsageReportStatus::Partial
        };
        if let Some(costs) = &self.costs {
            upgraded.costs.standard = upgraded_cost(&terminal.costs.standard, &costs.standard);
            upgraded.costs.actual = upgraded_cost(&terminal.costs.actual, &costs.actual);
        }
        Ok(upgraded)
    }
}

pub(crate) fn cost_evidence_rank(evidence: CostEvidence) -> u8 {
    match evidence {
        CostEvidence::ProviderConfirmed | CostEvidence::BillingPolicy => 2,
        CostEvidence::OfficialTariff
        | CostEvidence::AccountTariff
        | CostEvidence::ProviderReported
        | CostEvidence::LegacyEstimate => 1,
    }
}

pub(crate) fn cost_rank(value: &CostValue) -> u8 {
    match value {
        CostValue::Known { evidence, .. } | CostValue::Zero { evidence, .. } => {
            cost_evidence_rank(*evidence)
        }
        CostValue::Unknown { .. } => 0,
    }
}

fn upgraded_cost(original: &CostAssessment, candidate: &CostAssessment) -> CostAssessment {
    let rank = cost_rank(&candidate.value);
    // Verified usage may replace an estimate based on unverified usage, but cannot
    // contradict an already confirmed terminal charge.
    if rank > 0
        && (rank > cost_rank(&original.value) || rank == 1 && cost_rank(&original.value) == 1)
    {
        candidate.clone()
    } else {
        original.clone()
    }
}

/// Cost classification asserted by the ACP adapter, not inferred from the amount.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum ReportedCostKind {
    Standard,
    Actual,
    Unclassified,
}

impl ReportedCostKind {
    pub const fn classified(self) -> Option<CostKind> {
        match self {
            Self::Standard => Some(CostKind::Standard),
            Self::Actual => Some(CostKind::Actual),
            Self::Unclassified => None,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum CostCoverageUnit {
    NativeAttempt,
    AcpPrompt,
    SessionCumulativeReport,
}

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AcpRemoteSession {
    pub account_id: String,
    pub external_session_id: String,
}

impl AcpRemoteSession {
    fn validate(&self) -> Result<(), StatisticsAdmissionError> {
        if self.account_id.trim().is_empty() || self.external_session_id.trim().is_empty() {
            return Err(StatisticsAdmissionError::Invalid {
                reason: "ACP remote session identity is empty",
            });
        }
        Ok(())
    }
}

/// Half-open interval in an adapter-verified, session-local coverage coordinate.
/// These positions are neither timestamps nor inferred from prompt counts.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AcpCostInterval {
    pub start: u64,
    pub end: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AcpPromptCostScope {
    pub session: AcpRemoteSession,
    pub interval: Option<AcpCostInterval>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", content = "interval", rename_all = "camelCase")]
pub enum AcpCostCoverageScope {
    Unspecified,
    /// Attests continuous coverage from the local monetary baseline through `end`.
    /// A fresh session starts at 0; for an adopted session, the first report's
    /// `end` anchors the baseline. An empty interval can establish that anchor.
    LocalInterval(AcpCostInterval),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum AcpCostSessionOrigin {
    Fresh,
    Adopted,
}

/// Provenance of the amount and the independent basis for classifying its semantics.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AcpCostClassification {
    pub source: String,
    pub basis: Option<String>,
    pub evidence: CostEvidence,
}

/// Cumulative report for a remote session, never a per-call charge.
/// The admitting [`crate::AgentExecutionKey`] supplies Agent and lease identity.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AcpCostObservation {
    #[serde(flatten)]
    pub session: AcpRemoteSession,
    pub currency: Currency,
    #[serde(with = "decimal_string")]
    pub reported_amount: Decimal,
    pub kind: ReportedCostKind,
    pub classification: AcpCostClassification,
    pub coverage_scope: AcpCostCoverageScope,
    /// Only used to initialize a monetary baseline, never to reset an existing stream.
    pub origin: AcpCostSessionOrigin,
    pub instance_id: String,
    /// Monotonic within this execution and stream.
    pub source_sequence: u64,
    /// Observation time in UTC seconds, not the time of an underlying API call.
    pub observed_at: i64,
}

impl AcpCostObservation {
    pub const fn cost_coverage_unit(&self) -> CostCoverageUnit {
        CostCoverageUnit::SessionCumulativeReport
    }

    /// # Errors
    ///
    /// Returns [`StatisticsAdmissionError::Invalid`] for invalid identity, amount or provenance.
    pub fn validate(&self) -> Result<(), StatisticsAdmissionError> {
        self.session.validate()?;
        if self.instance_id.trim().is_empty() || self.classification.source.trim().is_empty() {
            return Err(StatisticsAdmissionError::Invalid {
                reason: "ACP cost identity or source is empty",
            });
        }
        if self.reported_amount < Decimal::ZERO {
            return Err(StatisticsAdmissionError::Invalid {
                reason: "reported cost amount must be non-negative",
            });
        }
        if self.kind.classified().is_some()
            && self
                .classification
                .basis
                .as_deref()
                .is_none_or(|basis| basis.trim().is_empty())
        {
            return Err(StatisticsAdmissionError::Invalid {
                reason: "classified ACP cost requires a classification basis",
            });
        }
        if let AcpCostCoverageScope::LocalInterval(interval) = self.coverage_scope
            && interval.start > interval.end
        {
            return Err(StatisticsAdmissionError::Invalid {
                reason: "ACP cost coverage interval is reversed",
            });
        }
        Ok(())
    }
}

/// Why a producer-side fact was not admitted.
///
/// Admission failures never interrupt the model or ACP business; the producer marks the
/// matching gap on the agent's health instead.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum StatisticsAdmissionError {
    #[error("statistics admission queue is full")]
    QueueFull,
    #[error("statistics admission is closed")]
    Closed,
    #[error("invalid statistics input: {reason}")]
    Invalid { reason: &'static str },
    #[error("conflicting statistics fact: {reason}")]
    Conflict { reason: &'static str },
}

impl StatisticsInput {
    /// Checks the invariants every fact must hold before it is admitted to a queue.
    ///
    /// # Errors
    ///
    /// Returns the [`StatisticsAdmissionError`] of the carried fact; `ExecutionEnded` is always valid.
    pub fn validate(&self) -> Result<(), StatisticsAdmissionError> {
        match self {
            Self::Live(observation) => observation.validate(),
            Self::Terminal(observation) => observation.validate(),
            Self::AcpMeasurement(measurement) => measurement.validate(),
            Self::AcpCost(observation) => observation.validate(),
            Self::Context(_) | Self::ExecutionEnded => Ok(()),
        }
    }
}

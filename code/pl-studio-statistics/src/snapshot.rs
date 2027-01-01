//! Agent-scoped read model: one absolute latest-value snapshot per agent and the history
//! query contract. The types only carry data; every fold lives in [`crate::reducer`].

use pl_model_types::model::{CostKind, Currency, Decimal, UsageCosts, decimal_string};
use pl_model_types::usage::{CoverageReason, CoverageReasons, FieldCoverage, UsageField};
use serde::{Deserialize, Serialize};

use crate::agent::AgentKey;
use crate::feed::StatisticsError;
use crate::input::{
    AcpCostInterval, AcpCostObservation, AcpRemoteSession, CostCoverageUnit, Evidence,
    ObservationUnit, Outcome, ReportedCostKind, Source, StatisticsPhase, TerminalObservation,
    UsageCounters,
};
use crate::models::UsageReportStatus;
use crate::reducer::LiveRate;

/// Page size of [`HistoryQuery`] unless the caller asks for another one.
pub const DEFAULT_HISTORY_LIMIT: u32 = 64;
/// Largest page size [`HistoryQuery`] accepts.
pub const MAX_HISTORY_LIMIT: u32 = 128;

/// Absolute, latest-value snapshot of one agent's statistics.
///
/// A new subscriber always receives a complete snapshot. Real-time values never take part in
/// the committed totals; admitted-but-uncommitted facts are not included.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AgentStatisticsSnapshot {
    pub agent: AgentKey,
    /// Identity of the publishing owner; `revision` is only comparable within one epoch.
    pub owner_epoch: String,
    /// Monotonic within `owner_epoch`; equal revisions carry equal material.
    pub revision: u64,
    /// Durable revision of the committed material for this Agent.
    #[serde(default)]
    pub committed_revision: u64,
    /// Publication time in UTC seconds.
    pub updated_at: i64,
    pub active: Option<ActiveStatistics>,
    pub context: Option<ContextStatistics>,
    pub last_completed: Option<CompletedStatistics>,
    /// 最近具有实测用量与耗时的 ACP 生成。所属轮次可以仍在进行。
    pub latest_acp_generation: Option<CompletedStatistics>,
    pub totals: AgentUsageTotals,
    pub costs: CostSummary,
    pub health: StatisticsHealth,
}

impl AgentStatisticsSnapshot {
    /// Snapshot of an agent without statistics. Costs are empty, not unknown or zero.
    pub fn empty(agent: AgentKey, owner_epoch: impl Into<String>, updated_at: i64) -> Self {
        Self {
            agent,
            owner_epoch: owner_epoch.into(),
            revision: 0,
            committed_revision: 0,
            updated_at,
            active: None,
            context: None,
            last_completed: None,
            latest_acp_generation: None,
            totals: AgentUsageTotals::default(),
            costs: CostSummary::default(),
            health: StatisticsHealth::default(),
        }
    }
}

/// Most recent context occupancy reported by the bound execution. Counts are
/// exact decimal strings so JSON and the bridge preserve the full ACP u64 range.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ContextStatistics {
    pub used_tokens: String,
    pub size_tokens: String,
    pub previous_used_tokens: Option<String>,
    pub observed_at: i64,
}

/// Foreground execution currently observed for the agent; auxiliary calls never replace it.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ActiveStatistics {
    pub instance_id: String,
    pub run_id: String,
    pub transport_attempt: u32,
    pub phase: StatisticsPhase,
    /// Differential rate of the last two valid cumulative samples; `None` until two exist.
    pub live_rate: Option<LiveRate>,
    pub context_used_tokens: Option<u64>,
    pub context_size_tokens: Option<u64>,
    pub evidence: Evidence,
    /// Sequence of the source that produced the latest accepted sample.
    pub source_sequence: u64,
    /// Time since the attempt started, as reported by the source.
    pub elapsed_ms: u64,
}

/// Most recent terminal of the agent; a late measurement may upgrade the same record in place.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CompletedStatistics {
    pub record_id: String,
    pub source: Source,
    pub unit: ObservationUnit,
    pub outcome: Outcome,
    /// Original observation time in UTC seconds.
    pub completed_at: i64,
    /// Output throughput over the total response time; `None` when it is not a valid sample.
    pub tokens_per_second: Option<f64>,
    /// `None` when the first-token latency was not measured.
    pub ttft_millis: Option<u64>,
    /// `None` when the total response time was not measured.
    pub response_millis: Option<u64>,
    pub usage: UsageCounters,
    pub costs: UsageCosts,
    pub usage_status: UsageReportStatus,
    pub evidence: Evidence,
}

pub use pl_model_types::usage::Completeness;

fn reasons_empty(reasons: &CoverageReasons) -> bool {
    reasons.is_empty()
}

/// A counter that distinguishes "known to be zero" from "never reported" with per-field coverage.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct KnownCounter {
    /// Exact representable sum of reported (and non-terminal lower-bound) values;
    /// `0` when `completeness` is `Unknown` or when `overflow` is `true` (never saturated).
    pub known: u64,
    pub completeness: Completeness,
    /// Count of valid final measured observations (including explicit `0`).
    #[serde(default)]
    pub covered: u64,
    /// Denominator of applicable observations (excluding `not_applicable` and `estimated`).
    #[serde(default)]
    pub applicable: u64,
    /// Finite sorted reasons explaining why this counter is not `Complete`.
    #[serde(default, skip_serializing_if = "reasons_empty")]
    pub reasons: CoverageReasons,
    /// `true` when the exact `u128` sum cannot be represented as `u64` (never saturated).
    #[serde(default)]
    pub overflow: bool,
}

impl KnownCounter {
    /// Builds a simple counter for unit counts or test fixtures.
    pub const fn new(known: u64, completeness: Completeness) -> Self {
        let count = if matches!(completeness, Completeness::Unknown) {
            0
        } else {
            1
        };
        Self {
            known,
            completeness,
            covered: count,
            applicable: count,
            reasons: CoverageReasons::EMPTY,
            overflow: false,
        }
    }

    /// Projects a [`FieldCoverage`] accumulator into a public counter without saturating.
    pub fn from_coverage(coverage: &FieldCoverage, has_admission_gap: bool) -> Self {
        let (known, overflow) = coverage.known_u64();
        let covered = coverage.covered();
        let applicable = coverage.applicable();
        let effective_gap =
            has_admission_gap && (applicable > 0 || covered > 0 || coverage.non_terminal > 0);
        let mut reasons = coverage.reasons(effective_gap);
        let completeness = if overflow {
            reasons.insert(CoverageReason::Overflow);
            if covered > 0 || coverage.non_terminal > 0 {
                Completeness::Partial
            } else {
                Completeness::Unknown
            }
        } else {
            coverage.completeness(effective_gap)
        };
        Self {
            known: if completeness == Completeness::Unknown || overflow {
                0
            } else {
                known
            },
            completeness,
            covered,
            applicable,
            reasons,
            overflow,
        }
    }

    /// Attaches `LedgerAdmissionGap` and demotes `Complete` to `Partial` without altering known values.
    pub fn with_admission_gap(mut self) -> Self {
        if self.applicable == 0 && self.completeness == Completeness::Unknown {
            return self;
        }
        self.reasons.insert(CoverageReason::LedgerAdmissionGap);
        if self.completeness == Completeness::Complete {
            self.completeness = Completeness::Partial;
        }
        self
    }
}

/// Known token counters of one evidence population.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TokenCounters {
    pub input_tokens: KnownCounter,
    pub output_tokens: KnownCounter,
    pub cache_read_tokens: KnownCounter,
    pub cache_write_tokens: KnownCounter,
    pub reasoning_tokens: KnownCounter,
    #[serde(default)]
    pub total_tokens: KnownCounter,
}

/// Observation counts of one unit, classified by outcome.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct OutcomeCounts {
    pub succeeded: u64,
    pub failed: u64,
    pub cancelled: u64,
    pub unknown: u64,
}

/// Native prompt-cache totals from valid final same-receipt `(input, cache_read)` pairs.
///
/// Missing `reasoning` or `cache_write` never contaminates this metric. Non-terminal and
/// invalid pairs (`read + write > input`) are excluded from the trusted ratio.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct NativeCacheUsage {
    pub sample_count: u64,
    pub input_tokens: u64,
    pub read_tokens: u64,
    pub incomplete: bool,
    #[serde(default)]
    pub applicable_count: u64,
    #[serde(default)]
    pub non_terminal_count: u64,
    #[serde(default)]
    pub invalid_count: u64,
    #[serde(default)]
    pub unreported_count: u64,
    #[serde(default)]
    pub legacy_unknown_count: u64,
    #[serde(default)]
    pub overflow: bool,
    #[serde(default, skip_serializing_if = "reasons_empty")]
    pub reasons: CoverageReasons,
}

impl NativeCacheUsage {
    /// Trusted hit ratio `read_tokens / input_tokens`, never `> 1.0`.
    pub fn hit_rate(&self) -> Option<f64> {
        (!self.overflow && self.input_tokens > 0 && self.read_tokens <= self.input_tokens)
            .then(|| self.read_tokens as f64 / self.input_tokens as f64)
    }

    /// Marks durable admission gap on cache pair coverage without altering valid sums.
    pub fn with_admission_gap(mut self) -> Self {
        if self.applicable_count == 0 && self.sample_count == 0 {
            return self;
        }
        self.incomplete = true;
        self.reasons.insert(CoverageReason::LedgerAdmissionGap);
        self
    }
}

/// Known usage of one agent. Measured and estimated tokens are accumulated separately, and an
/// ACP prompt is never counted as an API request.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AgentUsageTotals {
    /// Tokens of measured terminals (Native API reports, AGY-verified ACP prompts).
    pub measured: TokenCounters,
    /// Inference count used by the Native execution usage display.
    #[serde(default)]
    pub native_inference_calls: KnownCounter,
    #[serde(default)]
    pub native_cache_usage: NativeCacheUsage,
    /// Tokens of estimated terminals (ACP text estimates); never mixed into `measured`.
    pub estimated: TokenCounters,
    /// Native API transport attempts by outcome; one domain request may span several.
    pub native_api_attempts: OutcomeCounts,
    /// ACP prompts by outcome.
    pub acp_prompts: OutcomeCounts,
    /// Verified internal API calls behind ACP prompts; unknown until a measurement reports them.
    pub known_internal_api_calls: KnownCounter,
}

/// Both independent cost dimensions over the same selection of statistics.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CostSummary {
    pub standard: CostTotals,
    pub actual: CostTotals,
}

impl CostSummary {
    pub const fn get(&self, kind: CostKind) -> &CostTotals {
        match kind {
            CostKind::Standard => &self.standard,
            CostKind::Actual => &self.actual,
        }
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CostTotals {
    /// Currency order is stable; no conversions or inferred currency for zero.
    pub amounts: Vec<CurrencyTotal>,
    pub coverage: CostCoverage,
    pub completeness: CostCompleteness,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CurrencyTotal {
    pub currency: Currency,
    #[serde(with = "decimal_string")]
    pub known_amount: Decimal,
    /// Unconfirmed amounts, including estimates and classified but unconfirmed peer reports.
    #[serde(default, with = "decimal_string::option")]
    pub estimated_amount: Option<Decimal>,
    #[serde(default, with = "decimal_string::option")]
    pub confirmed_amount: Option<Decimal>,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum CostCompleteness {
    #[default]
    Empty,
    CompleteZero,
    Complete,
    Partial,
    Unknown,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CostCoverage {
    /// Effective physical attempt/prompt records only; never the denominator of a cross-unit ratio.
    pub known_nonzero_records: u64,
    pub zero_cost_records: u64,
    pub unknown_records: u64,
    pub native_attempts: CostRecordCoverage,
    pub acp_prompts: CostRecordCoverage,
    /// At least one cumulative report has unresolved coverage.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub has_unresolved_reports: bool,
    /// Scopes settled by cumulative reports are not represented as prompt amounts.
    pub session_reports: Vec<AcpCostScopeCoverage>,
    /// At least one amount could not be represented exactly.
    pub arithmetic_gap: bool,
    /// A rejected terminal or measurement left its original effective cost in place.
    pub record_conflict: bool,
}

impl CostCoverage {
    /// Cumulative report coverage is interval-based; see `session_reports` instead of record counts.
    pub const fn records(&self, unit: CostCoverageUnit) -> Option<&CostRecordCoverage> {
        match unit {
            CostCoverageUnit::NativeAttempt => Some(&self.native_attempts),
            CostCoverageUnit::AcpPrompt => Some(&self.acp_prompts),
            CostCoverageUnit::AcpGeneration | CostCoverageUnit::SessionCumulativeReport => None,
        }
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CostRecordCoverage {
    pub known_nonzero_records: u64,
    pub zero_cost_records: u64,
    pub unknown_records: u64,
    pub estimated_records: u64,
    pub confirmed_records: u64,
    /// Counted in neither known nor unknown: use `session_reports` for this scope's amount.
    pub covered_by_session_report: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AcpCostScopeCoverage {
    pub session: AcpRemoteSession,
    pub currency: Currency,
    pub kind: ReportedCostKind,
    pub covered_scope: Option<AcpCostInterval>,
    pub unresolved_scope: Vec<AcpCostGap>,
    /// Effective report-time movements, or the first explicitly covered zero. No call count.
    pub estimated_reports: u64,
    pub confirmed_reports: u64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum AcpCostGap {
    Unclassified,
    UnspecifiedCoverage,
    AmbiguousOverlap,
    AdoptedPrefix,
    CurrencyChanged,
    StaleExecution,
    OutOfOrder,
    Regression,
    Conflict,
    Arithmetic,
}

/// Attributed movement of the cumulative counter, at report time.
/// Only selected movements are effective contributions; diagnostic movements are not totals.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AcpCostDelta {
    pub observed_at: i64,
    #[serde(with = "decimal_string")]
    pub amount: Decimal,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AcpCostStreamSnapshot {
    pub agent: AgentKey,
    /// Last accepted report (including remote lifetime); never used directly as a total.
    pub report: AcpCostObservation,
    #[serde(with = "decimal_string")]
    pub baseline: Decimal,
    pub deltas: Vec<AcpCostDelta>,
    pub gaps: Vec<AcpCostGap>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AgentCostSnapshot {
    pub agent: AgentKey,
    pub revision: u64,
    pub costs: CostSummary,
    pub health: StatisticsHealth,
}

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(tag = "kind", content = "value", rename_all = "camelCase")]
pub enum CostGroupKey {
    Agent(AgentKey),
    Account(String),
    Model(String),
    Purpose(String),
    /// UTC day index since the Unix epoch, derived from settlement/report time.
    Day(i64),
    Unattributed,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CostGroup {
    pub key: CostGroupKey,
    pub costs: CostSummary,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CostProjection {
    pub revision: u64,
    pub costs: CostSummary,
    pub groups: Vec<CostGroup>,
    pub health: StatisticsHealth,
}

/// Why a part of the agent's statistics is missing or incomplete.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum StatisticsGapKind {
    /// Live samples were dropped or lagged; only the live rate baseline was lost.
    LiveGap,
    /// Admitted facts are not committed yet, or persisted material is still being loaded.
    StatisticsPending,
    /// A durable fact was lost, rejected or conflicted; committed totals are incomplete.
    StatisticsGap,
    /// Persisted statistics could not be read.
    ReadFailed,
    /// An optional AGY measurement was unavailable; the text estimate remains.
    MeasurementUnavailable,
    /// `try_submit` failed on the producer side; the fact was never admitted.
    AdmissionFailed,
    /// A fact contradicted an already settled record; the settled record was kept.
    Conflict,
    /// A counter could not represent a contribution; the contribution was rejected.
    Overflow,
}

impl StatisticsGapKind {
    /// Whether the loss is permanent and must stay visible after later successful reads.
    pub const fn is_permanent(self) -> bool {
        matches!(
            self,
            Self::StatisticsGap | Self::AdmissionFailed | Self::Conflict | Self::Overflow
        )
    }
}

/// Typed process-local loss reason; the same labels also decode preserved legacy gap rows.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum AdmissionGapReason {
    QueueFull,
    QueueBytes,
    WriterClosed,
    Unattributed,
    Invalid,
    Conflict,
    Overflow,
    WriterPanic,
    PostLeaseRejected,
}

impl AdmissionGapReason {
    /// Total number of distinct durable admission gap reasons (bounds fixed Global overflow buckets).
    pub const COUNT: usize = 9;

    pub const fn label(self) -> &'static str {
        match self {
            Self::QueueFull => "queueFull",
            Self::QueueBytes => "queueBytes",
            Self::WriterClosed => "writerClosed",
            Self::Unattributed => "unattributed",
            Self::Invalid => "invalid",
            Self::Conflict => "conflict",
            Self::Overflow => "overflow",
            Self::WriterPanic => "writerPanic",
            Self::PostLeaseRejected => "postLeaseRejected",
        }
    }

    pub fn from_label(label: &str) -> Option<Self> {
        match label {
            "queueFull" => Some(Self::QueueFull),
            "queueBytes" => Some(Self::QueueBytes),
            "writerClosed" => Some(Self::WriterClosed),
            "unattributed" => Some(Self::Unattributed),
            "invalid" => Some(Self::Invalid),
            "conflict" => Some(Self::Conflict),
            "overflow" => Some(Self::Overflow),
            "writerPanic" => Some(Self::WriterPanic),
            "postLeaseRejected" => Some(Self::PostLeaseRejected),
            _ => None,
        }
    }
}

/// Attribution scope of a persisted admission-gap bucket.
///
/// Exact per-agent losses stay [`Self::Agent`]. Under extreme key/byte pressure, overflow
/// collapses first to [`Self::Session`] and finally to fixed O(1) [`Self::Global`] buckets
/// so memory stays strictly bounded without ever silently dropping a gap or attributing a
/// shared count to an individual agent.
#[derive(
    Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Default, Serialize, Deserialize,
)]
#[serde(rename_all = "camelCase")]
pub enum AdmissionGapScope {
    #[default]
    Agent,
    Session,
    Global,
}

/// Bounded durable admission-gap summary for one `(scope, reason)` bucket.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AdmissionGapSummary {
    #[serde(default)]
    pub scope: AdmissionGapScope,
    pub reason: AdmissionGapReason,
    pub count: u64,
    pub first_at: i64,
    pub last_at: i64,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub recent_record_ids: Vec<String>,
}

/// Independent health flags of one agent.
///
/// A lost live sample (`live_gap`) is not a lost usage source (`statistics_gap` /
/// `admission_gaps`), a pending commit is not a read failure, and a permanent loss is never
/// cleared by a later successful read.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct StatisticsHealth {
    pub live_gap: bool,
    pub statistics_pending: bool,
    /// Permanent once set: committed totals are known to be incomplete.
    pub statistics_gap: bool,
    pub read_failed: bool,
    pub measurement_unavailable: bool,
    /// Transient uncertainty: durable gap watermark read retries exhausted; cleared on next fresh read.
    #[serde(default)]
    pub gaps_stale: bool,
    /// Bounded persisted admission/writer gap summaries applicable to this agent (never includes `live_gap`).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub admission_gaps: Vec<AdmissionGapSummary>,
}

impl StatisticsHealth {
    /// Whether this agent has a durable ledger admission/writer gap (never `live_gap`).
    pub fn has_admission_gap(&self) -> bool {
        !self.admission_gaps.is_empty()
    }
}

/// Keyset-paged history request; no offset is accepted.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HistoryQuery {
    /// Position after the last returned record; `None` starts at the newest record.
    pub cursor: Option<HistoryCursor>,
    /// Page size between 1 and [`MAX_HISTORY_LIMIT`].
    pub limit: u32,
    /// Return only calls that have missing/invalid/non-terminal/legacy field diagnostics.
    #[serde(default)]
    pub missing_only: bool,
    /// Restrict results to calls with an issue affecting this specific usage field.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub field: Option<UsageField>,
}

impl Default for HistoryQuery {
    fn default() -> Self {
        Self {
            cursor: None,
            limit: DEFAULT_HISTORY_LIMIT,
            missing_only: false,
            field: None,
        }
    }
}

impl HistoryQuery {
    /// # Errors
    ///
    /// Returns [`StatisticsError::InvalidPageLimit`] outside `1..=128` and
    /// [`StatisticsError::InvalidReference`] for a cursor without a record id.
    pub fn validate(&self) -> Result<(), StatisticsError> {
        if self.limit == 0 || self.limit > MAX_HISTORY_LIMIT {
            return Err(StatisticsError::InvalidPageLimit);
        }
        if let Some(cursor) = &self.cursor
            && cursor.record_id.trim().is_empty()
        {
            return Err(StatisticsError::InvalidReference);
        }
        Ok(())
    }
}

/// Stable keyset position of one history record.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct HistoryCursor {
    /// Storage time in UTC seconds; history is ordered by this, not by completion time.
    pub recorded_at: i64,
    pub kind: StatisticsRecordKind,
    pub record_id: String,
}

/// Kind of ledger record a history item comes from.
///
/// The order of the variants is the storage order (`kind ASC` over the stable labels).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum StatisticsRecordKind {
    Acp,
    /// Pre-ledger ACP text estimate without a terminal row; shown as legacy and never counted
    /// as a real call.
    LegacyEstimate,
    Native,
}

impl StatisticsRecordKind {
    /// Stable label stored in the ledger and used for cursor ordering.
    pub const fn label(self) -> &'static str {
        match self {
            Self::Acp => "acp",
            Self::LegacyEstimate => "legacy",
            Self::Native => "native",
        }
    }
}

/// One persisted history record of an agent.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AgentStatisticsRecord {
    /// Storage time in UTC seconds.
    pub recorded_at: i64,
    pub kind: StatisticsRecordKind,
    /// Normalized terminal; a legacy estimate carries its estimate and `LegacyUnknown` usage.
    pub observation: TerminalObservation,
}

impl AgentStatisticsRecord {
    /// Dual assessments of this record, regardless of its role in wider aggregates.
    pub fn cost_summary(&self) -> CostSummary {
        CostSummary::from_terminal(&self.observation)
    }

    /// The keyset position that follows this record.
    pub fn cursor(&self) -> HistoryCursor {
        HistoryCursor {
            recorded_at: self.recorded_at,
            kind: self.kind,
            record_id: self.observation.record_id.clone(),
        }
    }
}

/// One page of agent history, newest first (`recorded_at` DESC, `kind` ASC, `record_id` DESC).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AgentStatisticsPage {
    pub items: Vec<AgentStatisticsRecord>,
    /// Position after the last item; `None` when the history is exhausted.
    pub next_cursor: Option<HistoryCursor>,
}

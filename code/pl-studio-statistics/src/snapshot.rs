//! Agent-scoped read model: one absolute latest-value snapshot per agent and the history
//! query contract. The types only carry data; every fold lives in [`crate::reducer`].

use serde::{Deserialize, Serialize};

use crate::agent::AgentKey;
use crate::feed::StatisticsError;
use crate::input::{
    Evidence, ObservationUnit, Outcome, Source, StatisticsPhase, TerminalObservation, UsageCounters,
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
    /// Publication time in UTC seconds.
    pub updated_at: i64,
    pub active: Option<ActiveStatistics>,
    pub context: Option<ContextStatistics>,
    pub last_completed: Option<CompletedStatistics>,
    pub totals: AgentUsageTotals,
    pub cost: AgentCostSummary,
    pub health: StatisticsHealth,
}

impl AgentStatisticsSnapshot {
    /// The snapshot of an agent that exists but has no statistics: everything is unknown and
    /// nothing is reported as zero consumption.
    pub fn empty(agent: AgentKey, owner_epoch: impl Into<String>, updated_at: i64) -> Self {
        Self {
            agent,
            owner_epoch: owner_epoch.into(),
            revision: 0,
            updated_at,
            active: None,
            context: None,
            last_completed: None,
            totals: AgentUsageTotals::default(),
            cost: AgentCostSummary::default(),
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
    pub usage_status: UsageReportStatus,
    pub evidence: Evidence,
}

/// How much of a value is actually known; `Partial` always means "a known part".
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum Completeness {
    Complete,
    Partial,
    /// Nothing was ever reported; `known` is not a zero and must not be displayed as one.
    #[default]
    Unknown,
}

/// A counter that distinguishes "known to be zero" from "never reported".
#[derive(Debug, Clone, Copy, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct KnownCounter {
    /// Sum of the reported values; meaningful only when `completeness` is not `Unknown`.
    pub known: u64,
    pub completeness: Completeness,
    /// An observation without this field was already folded; the next reported value makes the
    /// counter partial instead of complete.
    #[serde(skip)]
    pub(crate) unreported: bool,
}

impl KnownCounter {
    /// Builds a counter from persisted material; [`KnownCounter::record`] derives the
    /// completeness of newly folded observations.
    pub const fn new(known: u64, completeness: Completeness) -> Self {
        Self {
            known,
            completeness,
            unreported: matches!(completeness, Completeness::Partial),
        }
    }
}

/// Equality covers the published value only; the fold bookkeeping is not part of it.
impl PartialEq for KnownCounter {
    fn eq(&self, other: &Self) -> bool {
        self.known == other.known && self.completeness == other.completeness
    }
}

impl Eq for KnownCounter {}

/// Known token counters of one evidence population.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TokenCounters {
    pub input_tokens: KnownCounter,
    pub output_tokens: KnownCounter,
    pub cache_read_tokens: KnownCounter,
    pub cache_write_tokens: KnownCounter,
    pub reasoning_tokens: KnownCounter,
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

/// Known usage of one agent. Measured and estimated tokens are accumulated separately, and an
/// ACP prompt is never counted as an API request.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AgentUsageTotals {
    /// Tokens of measured terminals (Native API reports, AGY-verified ACP prompts).
    pub measured: TokenCounters,
    /// Tokens of estimated terminals (ACP text estimates); never mixed into `measured`.
    pub estimated: TokenCounters,
    /// Native API transport attempts by outcome; one domain request may span several.
    pub native_api_attempts: OutcomeCounts,
    /// ACP prompts by outcome.
    pub acp_prompts: OutcomeCounts,
    /// Verified internal API calls behind ACP prompts; unknown until a measurement reports them.
    pub known_internal_api_calls: KnownCounter,
}

/// Known cost of one agent, grouped by currency.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AgentCostSummary {
    /// One entry per currency, ordered by currency code; amounts are never summed across currencies.
    pub currencies: Vec<CurrencyCost>,
    /// Terminals without any cost information (currency included); every displayed total is
    /// therefore a known part while this is non-zero.
    pub observations_without_cost: u64,
}

/// Cost known in one currency.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CurrencyCost {
    pub currency: String,
    /// Native price estimates plus declared no-charge zeros; `None` when no Native call
    /// reported either.
    pub native_estimated: Option<f64>,
    /// ACP peer-reported cost attributed to this agent (reported minus baseline).
    pub reported_acp_attributed: Option<f64>,
    /// ACP peer-reported lifetime cost of the remote sessions; display only, never added.
    pub reported_acp_lifetime: Option<f64>,
    /// `native_estimated + reported_acp_attributed` over the known parts; `None` when neither
    /// is known.
    pub known_attributed_total: Option<f64>,
    /// `Partial` as soon as one observation of this currency carried no amount.
    pub completeness: Completeness,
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

/// Independent health flags of one agent.
///
/// A lost live sample is not a lost usage source, a pending commit is not a read failure, and a
/// permanent loss is never cleared by a later successful read.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct StatisticsHealth {
    pub live_gap: bool,
    pub statistics_pending: bool,
    /// Permanent once set: committed totals are known to be incomplete.
    pub statistics_gap: bool,
    pub read_failed: bool,
    pub measurement_unavailable: bool,
}

/// Keyset-paged history request; no offset is accepted.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HistoryQuery {
    /// Position after the last returned record; `None` starts at the newest record.
    pub cursor: Option<HistoryCursor>,
    /// Page size between 1 and [`MAX_HISTORY_LIMIT`].
    pub limit: u32,
}

impl Default for HistoryQuery {
    fn default() -> Self {
        Self {
            cursor: None,
            limit: DEFAULT_HISTORY_LIMIT,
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

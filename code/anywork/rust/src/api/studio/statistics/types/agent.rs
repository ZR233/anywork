//! Bridge DTOs for per-agent statistics and the owner's narrow output-speed projection.
//! DTOs that use Serde use camelCase wire names. The bridge never recomputes a rate, total or cost.

use crate::api::studio::types::cost::{
    BridgeAcpPromptCostScope, BridgeCostSummary, BridgeUsageCosts,
};
use serde::{Deserialize, Serialize};

use crate::api::studio::types::{BridgeFirstOutputSource, BridgeUsageReportStatus};

/// Identity of one session member the statistics are keyed by; a session id, an agent id and a
/// thread id are different identities even when their bytes are equal.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct BridgeAgentKey {
    pub session_id: String,
    pub agent_id: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum BridgeStatisticsEvidence {
    Measured,
    Estimated,
    Unknown,
}

/// Where the statistics owner obtained the observed output speed.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum BridgeTokenSpeedSource {
    Live,
    LastCompleted,
    Unavailable,
}

/// The owner's narrow output-speed value. Identity and stamps belong to the frame.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct BridgeTokenSpeedSnapshot {
    pub tokens_per_second: Option<f64>,
    pub source: BridgeTokenSpeedSource,
    pub evidence: Option<BridgeStatisticsEvidence>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum BridgeStatisticsSource {
    NativeApi,
    AcpProtocol,
    AcpTextEstimate,
    AgYLog,
    LegacyUnknown,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum BridgeStatisticsUnit {
    /// One physical Native API transport attempt.
    ApiAttempt,
    /// One ACP prompt whatever happened internally; never an API request count.
    AcpPrompt,
    /// One verified generation of an ACP conversation archive; the counted unit of ACP
    /// measurement. It belongs to exactly one prompt and is never a prompt itself.
    AcpGeneration,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum BridgeStatisticsOutcome {
    Succeeded,
    Failed,
    Cancelled,
    Unknown,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum BridgeStatisticsPhase {
    Preparing,
    AwaitingStorage,
    Running,
    Stopping,
}

/// How much of a value is actually known; `Partial` always means "a known part".
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum BridgeStatisticsCompleteness {
    Complete,
    Partial,
    /// Nothing was ever reported; `known` is not a zero and must not be displayed as one.
    Unknown,
}

/// Finite reason explaining why a usage field or cache pair is not `Complete`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum BridgeCoverageReason {
    ProviderUnreported,
    NotApplicable,
    NonTerminal,
    CancelledBeforeUsage,
    Invalid,
    LegacyUnknown,
    LedgerAdmissionGap,
    Overflow,
}

/// Identifies a usage field in diagnostics and filtered history queries.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum BridgeUsageField {
    Input,
    Output,
    CacheRead,
    CacheWrite,
    Reasoning,
    Total,
    InferenceCount,
    CachePair,
    ThroughputPair,
}

/// One per-field diagnostic entry explaining why a field is missing, invalid, non-terminal, or legacy.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BridgeFieldDiagnostic {
    pub field: BridgeUsageField,
    pub reason: BridgeCoverageReason,
}

/// Durable admission-gap reason persisted in `statistics_admission_gaps` (never `liveGap`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum BridgeAdmissionGapReason {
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

/// Scope at which a durable admission-gap summary was aggregated.
#[derive(
    Debug, Clone, Copy, Default, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize,
)]
#[serde(rename_all = "camelCase")]
pub enum BridgeAdmissionGapScope {
    #[default]
    Agent,
    Session,
    Global,
}

/// Bounded durable admission-gap summary for one `(scope, reason)` bucket.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BridgeAdmissionGapSummary {
    #[serde(default)]
    pub scope: BridgeAdmissionGapScope,
    pub reason: BridgeAdmissionGapReason,
    pub count: u64,
    pub first_at: i64,
    pub last_at: i64,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub recent_record_ids: Vec<String>,
}

/// A counter that distinguishes "known to be zero" from "never reported" with per-field coverage.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BridgeKnownCounter {
    pub known: u64,
    pub completeness: BridgeStatisticsCompleteness,
    #[serde(default)]
    pub covered: u64,
    #[serde(default)]
    pub applicable: u64,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub reasons: Vec<BridgeCoverageReason>,
    #[serde(default)]
    pub overflow: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BridgeTokenCounters {
    pub input_tokens: BridgeKnownCounter,
    pub output_tokens: BridgeKnownCounter,
    pub cache_read_tokens: BridgeKnownCounter,
    pub cache_write_tokens: BridgeKnownCounter,
    pub reasoning_tokens: BridgeKnownCounter,
    pub total_tokens: BridgeKnownCounter,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BridgeOutcomeCounts {
    pub succeeded: u64,
    pub failed: u64,
    pub cancelled: u64,
    pub unknown: u64,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BridgeNativeCacheUsage {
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
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub reasons: Vec<BridgeCoverageReason>,
}

/// Known usage of one agent; an ACP prompt is never counted as an API request.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BridgeAgentUsageTotals {
    pub measured: BridgeTokenCounters,
    pub estimated: BridgeTokenCounters,
    pub native_api_attempts: BridgeOutcomeCounts,
    pub native_inference_calls: BridgeKnownCounter,
    pub native_cache_usage: BridgeNativeCacheUsage,
    pub acp_prompts: BridgeOutcomeCounts,
    pub known_internal_api_calls: BridgeKnownCounter,
}

/// Throughput between two cumulative live samples of one attempt.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BridgeLiveRate {
    pub tokens_per_second: f64,
    pub interval_tokens: u64,
    pub interval_millis: u64,
    pub evidence: BridgeStatisticsEvidence,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BridgeActiveStatistics {
    pub instance_id: String,
    pub run_id: String,
    pub transport_attempt: u32,
    pub phase: BridgeStatisticsPhase,
    /// `None` until two valid cumulative samples exist.
    pub live_rate: Option<BridgeLiveRate>,
    pub context_used_tokens: Option<u64>,
    pub context_size_tokens: Option<u64>,
    pub evidence: BridgeStatisticsEvidence,
    pub source_sequence: u64,
    pub elapsed_ms: u64,
}

/// Raw usage counters of one report; every counter is independently unknown.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BridgeUsageCounters {
    pub input_tokens: Option<u64>,
    pub output_tokens: Option<u64>,
    pub cache_read_tokens: Option<u64>,
    pub cache_write_tokens: Option<u64>,
    pub reasoning_tokens: Option<u64>,
    pub total_tokens: Option<u64>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BridgeTimingObservation {
    pub ttft_millis: Option<u64>,
    pub decode_millis: Option<u64>,
    pub response_millis: Option<u64>,
    pub first_output_source: BridgeFirstOutputSource,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BridgeRunCorrelation {
    pub turn_id: Option<String>,
    pub run_id: Option<String>,
}

/// Normalized final state of one API attempt or ACP prompt.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BridgeTerminalObservation {
    pub record_id: String,
    pub unit: BridgeStatisticsUnit,
    pub source: BridgeStatisticsSource,
    pub outcome: BridgeStatisticsOutcome,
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
    pub correlation: BridgeRunCorrelation,
    pub call_count: Option<u64>,
    pub usage: BridgeUsageCounters,
    pub timing: BridgeTimingObservation,
    pub usage_status: BridgeUsageReportStatus,
    pub evidence: BridgeStatisticsEvidence,
    pub costs: BridgeUsageCosts,
    pub acp_cost_scope: Option<BridgeAcpPromptCostScope>,
    /// Derived per-field diagnostics (never raw API payload).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub field_issues: Vec<BridgeFieldDiagnostic>,
}

/// Most recent terminal of the agent; a late measurement may upgrade the same record in place.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BridgeCompletedStatistics {
    pub record_id: String,
    pub source: BridgeStatisticsSource,
    pub unit: BridgeStatisticsUnit,
    pub outcome: BridgeStatisticsOutcome,
    pub completed_at: i64,
    pub tokens_per_second: Option<f64>,
    pub ttft_millis: Option<u64>,
    pub response_millis: Option<u64>,
    pub usage: BridgeUsageCounters,
    pub costs: BridgeUsageCosts,
    pub usage_status: BridgeUsageReportStatus,
    pub evidence: BridgeStatisticsEvidence,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BridgeStatisticsHealth {
    pub live_gap: bool,
    pub statistics_pending: bool,
    /// Permanent once set: committed totals are known to be incomplete.
    pub statistics_gap: bool,
    pub read_failed: bool,
    pub measurement_unavailable: bool,
    /// True when watermark-synchronized gap reads exhausted bounded retries.
    #[serde(default)]
    pub gaps_stale: bool,
    /// Bounded persisted admission/writer gap summaries (never includes `live_gap`).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub admission_gaps: Vec<BridgeAdmissionGapSummary>,
}

/// Most recent absolute context occupancy, retaining exact decimal counts.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BridgeContextStatistics {
    pub used_tokens: String,
    pub size_tokens: String,
    pub previous_used_tokens: Option<String>,
    pub observed_at: i64,
}

/// Absolute latest-value snapshot of one agent's statistics.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BridgeAgentStatisticsSnapshot {
    pub agent: BridgeAgentKey,
    pub owner_epoch: String,
    /// Monotonic within `owner_epoch`; equal revisions carry equal material.
    pub revision: u64,
    pub committed_revision: u64,
    pub updated_at: i64,
    pub active: Option<BridgeActiveStatistics>,
    pub context: Option<BridgeContextStatistics>,
    pub last_completed: Option<BridgeCompletedStatistics>,
    pub latest_acp_generation: Option<BridgeCompletedStatistics>,
    pub totals: BridgeAgentUsageTotals,
    pub costs: BridgeCostSummary,
    pub health: BridgeStatisticsHealth,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum BridgeStatisticsRecordKind {
    Acp,
    /// Pre-ledger ACP text estimate without a terminal row; shown as legacy, never a real call.
    LegacyEstimate,
    Native,
}

/// Stable keyset position of one history record.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct BridgeHistoryCursor {
    /// Storage time in UTC seconds.
    pub recorded_at: i64,
    pub kind: BridgeStatisticsRecordKind,
    pub record_id: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BridgeAgentStatisticsRecord {
    pub recorded_at: i64,
    pub kind: BridgeStatisticsRecordKind,
    pub observation: BridgeTerminalObservation,
}

/// One page of agent history, newest first.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BridgeAgentStatisticsPage {
    pub items: Vec<BridgeAgentStatisticsRecord>,
    /// Position after the last item; `None` when the history is exhausted.
    pub next_cursor: Option<BridgeHistoryCursor>,
}

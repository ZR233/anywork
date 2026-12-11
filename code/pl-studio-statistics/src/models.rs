use std::sync::Arc;

use serde::{Deserialize, Serialize};

use crate::{CostSummary, Evidence, ObservationUnit, Source};

/// Global performance projection retained for the existing HTTP product API.
///
/// GUI readers use the independently versioned feed and immutable read scopes in this module.
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct StudioModelPerformanceSnapshot {
    pub revision: u64,
    pub updated_at: i64,
    #[serde(default)]
    pub statistics_pending: bool,
    #[serde(default)]
    pub statistics_gap: bool,
    #[serde(default)]
    pub read_failed: bool,
    /// Global effective costs from the same committed publication.
    pub costs: Arc<CostSummary>,
    /// Frozen by the owner and shared with product events and feed read scopes.
    /// Serde still encodes the inner array; pointer identity is process-local only.
    pub summaries: Arc<Vec<StudioModelPerformanceSummary>>,
    pub history: Arc<Vec<StudioModelPerformanceSample>>,
}

/// One `(account_id, model_id)` aggregate; effort is a group-local breakdown.
///
/// Native samples use the frozen configured model; verified AGY measurements use the model
/// reported by the archive. Display names are not keys, and Native sent or reported aliases
/// do not split an aggregate.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct StudioModelPerformanceSummary {
    pub account_id: String,
    pub account_display_name: String,
    pub model_id: String,
    /// Eligible performance samples, not the number of internal calls in ACP prompts.
    pub sample_count: u64,
    pub completion_tokens: u64,
    /// Total first-token latency over the independent `ttft_sample_count` denominator.
    pub total_ttft_millis: u64,
    pub ttft_sample_count: u64,
    /// Total response latency, including time-to-first-token.
    pub total_response_millis: u64,
    pub tokens_per_second: f64,
    /// Unknown when no first-token measurement exists.
    pub average_ttft_millis: Option<f64>,
    pub average_response_millis: f64,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub effort_breakdowns: Vec<StudioModelPerformanceEffortSummary>,
}

/// A breakdown by effort and frozen request service tier within one account/model aggregate.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct StudioModelPerformanceEffortSummary {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub effort: Option<String>,
    /// `standard`, `notApplicable`, or `tier:<exact id>`; absent when not recorded.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub requested_service_tier: Option<String>,
    pub sample_count: u64,
    pub completion_tokens: u64,
    pub total_ttft_millis: u64,
    pub ttft_sample_count: u64,
    pub total_response_millis: u64,
    pub tokens_per_second: f64,
    pub average_ttft_millis: Option<f64>,
    pub average_response_millis: f64,
}

/// One successful sample in the retained recent-history window.
///
/// A missing configured model remains unknown; sent and reported identities are frozen
/// diagnostics and are never used to infer or repair the configured model.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct StudioModelPerformanceSample {
    pub thread_id: String,
    pub call_id: String,
    pub agent: Option<crate::AgentKey>,
    pub purpose: Option<String>,
    #[serde(default)]
    pub source: Source,
    #[serde(default)]
    pub evidence: Evidence,
    /// Unclassified historical samples have no known observation unit.
    pub unit: Option<ObservationUnit>,
    /// Verified internal model calls within this prompt, when measured.
    pub call_count: Option<u64>,
    /// Verified AGY usage details from the retained ledger, not a second sample.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub usage: Option<crate::UsageCounters>,
    pub first_output_source: pl_protocol::FirstOutputSource,
    pub usage_status: UsageReportStatus,
    pub ttft_availability: MetricAvailability,
    pub throughput_availability: MetricAvailability,
    pub completed_at: i64,
    pub account_id: String,
    pub account_display_name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sent_model: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reported_model: Option<String>,
    #[serde(default)]
    pub model_match_state: ModelMatchState,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub effort: Option<String>,
    /// Original request grouping key, not the tier reported by the provider.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub requested_service_tier: Option<String>,
    pub completion_tokens: Option<u64>,
    pub ttft_millis: Option<u64>,
    pub decode_millis: Option<u64>,
    pub total_response_millis: Option<u64>,
    pub tokens_per_second: Option<f64>,
}

/// Provider-reported usage completeness status for one model call.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum UsageReportStatus {
    LegacyUnknown,
    Missing,
    Partial,
    Reported,
    Invalid,
}

/// Why an individual performance metric can or cannot be displayed.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum MetricAvailability {
    Available,
    NotCollected,
    NoVisibleOutput,
    MissingOutput,
    ZeroOutput,
    InvalidUsage,
    InvalidTiming,
    LegacyUnknown,
}

/// Relationship between the sent wire model name and the provider-reported model name.
#[derive(Debug, Clone, Copy, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub enum ModelMatchState {
    Matched,
    Mismatched,
    Unreported,
    #[default]
    LegacyUnknown,
}

impl ModelMatchState {
    /// Classifies whether the provider-reported model matches the sent wire model.
    pub fn from_observation(sent_model: &str, reported_model: Option<&str>) -> Self {
        match reported_model {
            Some(reported) if reported == sent_model => Self::Matched,
            Some(_) => Self::Mismatched,
            None => Self::Unreported,
        }
    }
}

pub fn usage_report_status(status: pl_model_types::usage::UsageStatus) -> crate::UsageReportStatus {
    use crate::UsageReportStatus as Wire;
    use pl_model_types::usage::UsageStatus as Core;
    match status {
        Core::LegacyUnknown => Wire::LegacyUnknown,
        Core::Missing => Wire::Missing,
        Core::Partial => Wire::Partial,
        Core::Reported => Wire::Reported,
        Core::Invalid => Wire::Invalid,
    }
}

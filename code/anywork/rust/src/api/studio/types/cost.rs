use serde::{Deserialize, Serialize};

use super::billing::{BridgeTariffSource, BridgeTokenPriceTier, BridgeWeeklyPriceAdjustment};
use crate::api::studio::statistics::types::agent::{BridgeAgentKey, BridgeStatisticsHealth};

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BridgeCostSummary {
    pub standard: BridgeCostTotals,
    pub actual: BridgeCostTotals,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BridgeCostTotals {
    pub amounts: Vec<BridgeCurrencyTotal>,
    pub coverage: BridgeCostCoverage,
    pub completeness: BridgeCostCompleteness,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BridgeCurrencyTotal {
    pub currency: String,
    pub known_amount: String,
    pub estimated_amount: Option<String>,
    pub confirmed_amount: Option<String>,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum BridgeCostCompleteness {
    #[default]
    Empty,
    CompleteZero,
    Complete,
    Partial,
    Unknown,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BridgeCostCoverage {
    pub known_nonzero_records: u64,
    pub zero_cost_records: u64,
    pub unknown_records: u64,
    pub native_attempts: BridgeCostRecordCoverage,
    pub acp_prompts: BridgeCostRecordCoverage,
    pub has_unresolved_reports: bool,
    pub session_reports: Vec<BridgeAcpCostScopeCoverage>,
    pub arithmetic_gap: bool,
    pub record_conflict: bool,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BridgeCostRecordCoverage {
    pub known_nonzero_records: u64,
    pub zero_cost_records: u64,
    pub unknown_records: u64,
    pub estimated_records: u64,
    pub confirmed_records: u64,
    pub covered_by_session_report: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BridgeAcpCostScopeCoverage {
    pub session: BridgeAcpCostRemoteSession,
    pub currency: String,
    pub kind: BridgeReportedCostKind,
    pub covered_scope: Option<BridgeAcpCostInterval>,
    pub unresolved_scope: Vec<BridgeAcpCostGap>,
    pub estimated_reports: u64,
    pub confirmed_reports: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BridgeAcpCostRemoteSession {
    pub account_id: String,
    pub external_session_id: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BridgeAcpCostInterval {
    pub start: u64,
    pub end: u64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum BridgeReportedCostKind {
    Standard,
    Actual,
    Unclassified,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum BridgeAcpCostGap {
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

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BridgeCostProjection {
    pub revision: u64,
    pub costs: BridgeCostSummary,
    pub groups: Vec<BridgeCostGroup>,
    pub health: BridgeStatisticsHealth,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BridgeCostGroup {
    pub key: BridgeCostGroupKey,
    pub costs: BridgeCostSummary,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BridgeCostGroupKey {
    Agent {
        agent: BridgeAgentKey,
    },
    Account {
        account_id: String,
    },
    Model {
        model_id: String,
    },
    Purpose {
        purpose: String,
    },
    /// UTC day index since the Unix epoch.
    Day {
        utc_day: i64,
    },
    /// A valid contribution (e.g. cumulative ACP cost) has no identity at this grouping level.
    Unattributed,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BridgeMoney {
    pub currency: String,
    pub amount: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BridgeUsageCosts {
    pub standard: BridgeCostAssessment,
    pub actual: BridgeCostAssessment,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BridgeCostAssessment {
    pub value: BridgeCostValue,
    pub tariff_snapshot: Option<BridgeTariffSnapshot>,
    pub breakdown: Option<BridgeCostBreakdown>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(
    tag = "kind",
    rename_all = "camelCase",
    rename_all_fields = "camelCase"
)]
pub enum BridgeCostValue {
    Known {
        amount: BridgeMoney,
        evidence: BridgeCostEvidence,
    },
    Zero {
        currency: Option<String>,
        reason: BridgeZeroCostReason,
        evidence: BridgeCostEvidence,
    },
    Unknown {
        reason: BridgeCostUnknownReason,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum BridgeCostEvidence {
    OfficialTariff,
    AccountTariff,
    BillingPolicy,
    ProviderReported,
    ProviderConfirmed,
    LegacyEstimate,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum BridgeZeroCostReason {
    SubscriptionIncluded,
    FreeQuota,
    NoCharge,
    ZeroRate,
    NoBillableUsage,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum BridgeCostUnknownReason {
    MissingUsage,
    MissingPrice,
    MissingCacheUsage,
    InvalidUsage,
    UnknownModel,
    UnknownBillingPolicy,
    UnknownQuotaConsumption,
    AmbiguousProviderReport,
    LegacyUnknown,
    Disabled,
    ArithmeticOverflow,
    UnsupportedServiceTier,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BridgeCostBreakdown {
    pub input: Option<String>,
    pub output: String,
    pub cache_read: Option<String>,
    pub cache_write: Option<String>,
    pub total: String,
    /// Counterfactual only; not a charge.
    pub cache_savings: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BridgeTariffSnapshot {
    pub provider_id: String,
    pub model_id: String,
    pub currency: String,
    pub service_tier: Option<String>,
    pub source: BridgeTariffSource,
    pub tier: BridgeTokenPriceTier,
    pub weekly_adjustment: Option<BridgeWeeklyPriceAdjustment>,
    pub multiplier: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BridgeAcpPromptCostScope {
    pub session: BridgeAcpCostRemoteSession,
    pub interval: Option<BridgeAcpCostInterval>,
}

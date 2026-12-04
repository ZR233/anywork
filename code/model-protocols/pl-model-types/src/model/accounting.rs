//! The provider-reported usage and immutable monetary outcomes for a physical invocation.

use serde::{Deserialize, Serialize};

use super::billing::TariffSnapshot;
use super::money::{Currency, Decimal, Money, decimal_string, round_cost};

/// Provider-reported counters. Absence means unknown, not zero.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UsageReport {
    pub input_tokens: Option<u64>,
    pub output_tokens: Option<u64>,
    pub cache_read_tokens: Option<u64>,
    pub cache_write_tokens: Option<u64>,
    pub reasoning_tokens: Option<u64>,
    pub total_tokens: Option<u64>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum CostKind {
    Standard,
    Actual,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum CostEvidence {
    OfficialTariff,
    AccountTariff,
    BillingPolicy,
    ProviderReported,
    ProviderConfirmed,
    LegacyEstimate,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum ZeroCostReason {
    SubscriptionIncluded,
    FreeQuota,
    NoCharge,
    ZeroRate,
    NoBillableUsage,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum CostUnknownReason {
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
#[serde(
    tag = "kind",
    rename_all = "camelCase",
    rename_all_fields = "camelCase"
)]
pub enum CostValue {
    Known {
        amount: Money,
        evidence: CostEvidence,
    },
    Zero {
        currency: Option<Currency>,
        reason: ZeroCostReason,
        evidence: CostEvidence,
    },
    Unknown {
        reason: CostUnknownReason,
    },
}

impl CostValue {
    pub(super) fn from_amount(
        currency: &Currency,
        exact_amount: Decimal,
        zero_reason: ZeroCostReason,
        evidence: CostEvidence,
    ) -> Self {
        if exact_amount.is_zero() {
            Self::Zero {
                currency: Some(currency.clone()),
                reason: zero_reason,
                evidence,
            }
        } else {
            Self::Known {
                amount: Money {
                    currency: currency.clone(),
                    amount: round_cost(exact_amount),
                },
                evidence,
            }
        }
    }
}

/// Exact charges for observed categories. `None` is an unreported split, not a zero charge.
/// `total` is the rounded assessment amount; `cache_savings` is an exact counterfactual, never
/// an extra charge. Exact components may retain more scale than the rounded total.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CostBreakdown {
    #[serde(default, with = "decimal_string::option")]
    pub input: Option<Decimal>,
    #[serde(with = "decimal_string")]
    pub output: Decimal,
    #[serde(default, with = "decimal_string::option")]
    pub cache_read: Option<Decimal>,
    #[serde(default, with = "decimal_string::option")]
    pub cache_write: Option<Decimal>,
    #[serde(with = "decimal_string")]
    pub total: Decimal,
    #[serde(default, with = "decimal_string::option")]
    pub cache_savings: Option<Decimal>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CostAssessment {
    pub value: CostValue,
    pub tariff_snapshot: Option<TariffSnapshot>,
    pub breakdown: Option<CostBreakdown>,
}

impl CostAssessment {
    pub const fn unknown(reason: CostUnknownReason) -> Self {
        Self {
            value: CostValue::Unknown { reason },
            tariff_snapshot: None,
            breakdown: None,
        }
    }

    pub(super) fn from_evidence(value: CostValue) -> Self {
        Self {
            value,
            tariff_snapshot: None,
            breakdown: None,
        }
    }

    pub(super) fn with_evidence(mut self, replacement: CostEvidence) -> Self {
        match &mut self.value {
            CostValue::Known { evidence, .. } | CostValue::Zero { evidence, .. } => {
                *evidence = replacement;
            }
            CostValue::Unknown { .. } => {}
        }
        self
    }
}

impl Default for CostAssessment {
    fn default() -> Self {
        Self::unknown(CostUnknownReason::MissingUsage)
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UsageCosts {
    pub standard: CostAssessment,
    pub actual: CostAssessment,
}

impl UsageCosts {
    pub fn get(&self, kind: CostKind) -> &CostAssessment {
        match kind {
            CostKind::Standard => &self.standard,
            CostKind::Actual => &self.actual,
        }
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct InferenceAccounting {
    pub usage: UsageReport,
    pub costs: UsageCosts,
    /// `None` is reserved for historical records whose request start is not known.
    pub request_started_at: Option<i64>,
}

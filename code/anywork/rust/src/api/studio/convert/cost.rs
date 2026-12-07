use pl_studio_statistics::{
    AcpCostGap, AcpCostInterval, AcpCostScopeCoverage, AcpPromptCostScope, AcpRemoteSession,
    CostAssessment, CostBreakdown, CostCompleteness, CostCoverage, CostEvidence,
    CostRecordCoverage, CostSummary, CostTotals, CostUnknownReason, CostValue, CurrencyTotal,
    Money, ReportedCostKind, TariffSnapshot, UsageCosts, ZeroCostReason,
};

use crate::api::studio::types::cost::*;

pub(crate) fn format_decimal(amount: pl_model::model::Decimal) -> String {
    amount.normalize().to_string()
}

macro_rules! mirror_variants {
    ($domain:ident => $bridge:ident { $($variant:ident),+ $(,)? }) => {
        impl From<$domain> for $bridge {
            fn from(value: $domain) -> Self {
                match value { $($domain::$variant => Self::$variant),+ }
            }
        }
    };
}
mirror_variants!(CostCompleteness => BridgeCostCompleteness { Empty, CompleteZero, Complete, Partial, Unknown });
mirror_variants!(AcpCostGap => BridgeAcpCostGap {
    Unclassified, UnspecifiedCoverage, AmbiguousOverlap, AdoptedPrefix, CurrencyChanged,
    StaleExecution, OutOfOrder, Regression, Conflict, Arithmetic
});
mirror_variants!(ReportedCostKind => BridgeReportedCostKind { Standard, Actual, Unclassified });
mirror_variants!(CostEvidence => BridgeCostEvidence {
    OfficialTariff, AccountTariff, BillingPolicy, ProviderReported, ProviderConfirmed, LegacyEstimate
});
mirror_variants!(ZeroCostReason => BridgeZeroCostReason { SubscriptionIncluded, FreeQuota, NoCharge, ZeroRate, NoBillableUsage });
mirror_variants!(CostUnknownReason => BridgeCostUnknownReason {
    MissingUsage, MissingPrice, MissingCacheUsage, InvalidUsage, UnknownModel, UnknownBillingPolicy,
    UnknownQuotaConsumption, AmbiguousProviderReport, LegacyUnknown, Disabled, ArithmeticOverflow,
    UnsupportedServiceTier
});

impl From<&CostSummary> for BridgeCostSummary {
    fn from(value: &CostSummary) -> Self {
        Self {
            standard: (&value.standard).into(),
            actual: (&value.actual).into(),
        }
    }
}

impl From<&CostTotals> for BridgeCostTotals {
    fn from(value: &CostTotals) -> Self {
        Self {
            amounts: value.amounts.iter().map(Into::into).collect(),
            coverage: (&value.coverage).into(),
            completeness: value.completeness.into(),
        }
    }
}

impl From<&CurrencyTotal> for BridgeCurrencyTotal {
    fn from(value: &CurrencyTotal) -> Self {
        Self {
            currency: value.currency.to_string(),
            known_amount: format_decimal(value.known_amount),
            estimated_amount: value.estimated_amount.map(format_decimal),
            confirmed_amount: value.confirmed_amount.map(format_decimal),
        }
    }
}

impl From<&CostCoverage> for BridgeCostCoverage {
    fn from(value: &CostCoverage) -> Self {
        Self {
            known_nonzero_records: value.known_nonzero_records,
            zero_cost_records: value.zero_cost_records,
            unknown_records: value.unknown_records,
            native_attempts: (&value.native_attempts).into(),
            acp_prompts: (&value.acp_prompts).into(),
            has_unresolved_reports: value.has_unresolved_reports,
            session_reports: value.session_reports.iter().map(Into::into).collect(),
            arithmetic_gap: value.arithmetic_gap,
            record_conflict: value.record_conflict,
        }
    }
}

impl From<&CostRecordCoverage> for BridgeCostRecordCoverage {
    fn from(value: &CostRecordCoverage) -> Self {
        Self {
            known_nonzero_records: value.known_nonzero_records,
            zero_cost_records: value.zero_cost_records,
            unknown_records: value.unknown_records,
            estimated_records: value.estimated_records,
            confirmed_records: value.confirmed_records,
            covered_by_session_report: value.covered_by_session_report,
        }
    }
}

impl From<&AcpCostScopeCoverage> for BridgeAcpCostScopeCoverage {
    fn from(value: &AcpCostScopeCoverage) -> Self {
        Self {
            session: (&value.session).into(),
            currency: value.currency.to_string(),
            kind: value.kind.into(),
            covered_scope: value.covered_scope.map(Into::into),
            unresolved_scope: value
                .unresolved_scope
                .iter()
                .copied()
                .map(Into::into)
                .collect(),
            estimated_reports: value.estimated_reports,
            confirmed_reports: value.confirmed_reports,
        }
    }
}

impl From<&AcpRemoteSession> for BridgeAcpCostRemoteSession {
    fn from(value: &AcpRemoteSession) -> Self {
        Self {
            account_id: value.account_id.clone(),
            external_session_id: value.external_session_id.clone(),
        }
    }
}

impl From<AcpCostInterval> for BridgeAcpCostInterval {
    fn from(value: AcpCostInterval) -> Self {
        Self {
            start: value.start,
            end: value.end,
        }
    }
}

impl From<&AcpPromptCostScope> for BridgeAcpPromptCostScope {
    fn from(value: &AcpPromptCostScope) -> Self {
        Self {
            session: (&value.session).into(),
            interval: value.interval.map(Into::into),
        }
    }
}

impl From<&Money> for BridgeMoney {
    fn from(value: &Money) -> Self {
        Self {
            currency: value.currency.to_string(),
            amount: format_decimal(value.amount),
        }
    }
}

impl From<&UsageCosts> for BridgeUsageCosts {
    fn from(value: &UsageCosts) -> Self {
        Self {
            standard: (&value.standard).into(),
            actual: (&value.actual).into(),
        }
    }
}

impl From<&CostAssessment> for BridgeCostAssessment {
    fn from(value: &CostAssessment) -> Self {
        Self {
            value: (&value.value).into(),
            tariff_snapshot: value.tariff_snapshot.as_ref().map(Into::into),
            breakdown: value.breakdown.as_ref().map(Into::into),
        }
    }
}

impl From<&CostValue> for BridgeCostValue {
    fn from(value: &CostValue) -> Self {
        match value {
            CostValue::Known { amount, evidence } => Self::Known {
                amount: amount.into(),
                evidence: (*evidence).into(),
            },
            CostValue::Zero {
                currency,
                reason,
                evidence,
            } => Self::Zero {
                currency: currency.as_ref().map(ToString::to_string),
                reason: (*reason).into(),
                evidence: (*evidence).into(),
            },
            CostValue::Unknown { reason } => Self::Unknown {
                reason: (*reason).into(),
            },
        }
    }
}

impl From<&CostBreakdown> for BridgeCostBreakdown {
    fn from(value: &CostBreakdown) -> Self {
        Self {
            input: value.input.map(format_decimal),
            output: format_decimal(value.output),
            cache_read: value.cache_read.map(format_decimal),
            cache_write: value.cache_write.map(format_decimal),
            total: format_decimal(value.total),
            cache_savings: value.cache_savings.map(format_decimal),
        }
    }
}

impl From<&TariffSnapshot> for BridgeTariffSnapshot {
    fn from(value: &TariffSnapshot) -> Self {
        Self {
            provider_id: value.model_identity().provider_id().into(),
            model_id: value.model_identity().model_id().into(),
            currency: value.currency().to_string(),
            service_tier: value.service_tier().map(str::to_owned),
            source: value.source().into(),
            tier: value.tier().into(),
            weekly_adjustment: value.weekly_adjustment().map(Into::into),
            multiplier: format_decimal(value.multiplier()),
        }
    }
}

/// ACP's peer readout already arrived as a float. Do not present it as a categorized or
/// exact ledger assessment; preserve the available precision and canonicalize signed zero.
pub(crate) fn acp_diagnostic_amount(amount: f64) -> String {
    if amount == 0.0 {
        "0".into()
    } else {
        amount.to_string()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn assessment_keeps_explicit_zero_distinct_from_unknown_and_preserves_breakdown() {
        let source: UsageCosts = serde_json::from_value(serde_json::json!({
            "standard": {
                "value": { "kind": "known", "amount": {"currency": "USD", "amount": "0.125"}, "evidence": "officialTariff" },
                "breakdown": { "input": "0.1", "output": "0.02", "cacheRead": "0.005", "total": "0.125", "cacheSavings": "0.07" }
            },
            "actual": { "value": { "kind": "zero", "reason": "subscriptionIncluded", "evidence": "billingPolicy" } }
        })).unwrap();
        let bridge = BridgeUsageCosts::from(&source);
        assert!(matches!(
            bridge.actual.value,
            BridgeCostValue::Zero {
                currency: None,
                reason: BridgeZeroCostReason::SubscriptionIncluded,
                ..
            }
        ));
        assert!(bridge.actual.breakdown.is_none());
        let standard = bridge.standard.breakdown.unwrap();
        assert_eq!(standard.cache_savings.as_deref(), Some("0.07"));
        assert_eq!(standard.cache_write, None);
        assert_eq!(standard.total, "0.125");

        let unknown = BridgeUsageCosts::from(&UsageCosts::default());
        assert!(matches!(
            unknown.actual.value,
            BridgeCostValue::Unknown {
                reason: BridgeCostUnknownReason::MissingUsage
            }
        ));
    }
}

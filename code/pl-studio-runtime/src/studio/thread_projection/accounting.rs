//! Monetary accumulation shared by committed Native call projections.
pub(in crate::studio) fn fold_billing_pricing(
    summary: &mut any_agent::thread::UsageSummary,
    record: &crate::InferenceBillingRecord,
) {
    summary.pricing.add_costs(&record.accounting.costs);
}

use pl_model::completion::legacy_billing::{LegacyPricingOutcomeV1, LegacyUnpricedReasonV1};
use pl_studio_statistics::{
    CostAssessment, CostEvidence, CostUnknownReason, CostValue, UsageCosts, ZeroCostReason,
};

/// An old estimate did not label the tariff as standard or actual. Leave the
/// original amount in the immutable payload; absence of a label is not zero.
pub(in crate::studio) fn legacy_receipt_costs(pricing: &LegacyPricingOutcomeV1) -> UsageCosts {
    let reason = match pricing {
        LegacyPricingOutcomeV1::Estimated { .. } | LegacyPricingOutcomeV1::NoCharge => {
            CostUnknownReason::LegacyUnknown
        }
        LegacyPricingOutcomeV1::Disabled => CostUnknownReason::Disabled,
        LegacyPricingOutcomeV1::Unpriced { reason } => match reason {
            LegacyUnpricedReasonV1::MissingUsage => CostUnknownReason::MissingUsage,
            LegacyUnpricedReasonV1::InvalidUsage => CostUnknownReason::InvalidUsage,
            LegacyUnpricedReasonV1::MissingPrice => CostUnknownReason::MissingPrice,
            LegacyUnpricedReasonV1::MissingCacheUsage => CostUnknownReason::MissingCacheUsage,
            LegacyUnpricedReasonV1::UnsupportedServiceTier => {
                CostUnknownReason::UnsupportedServiceTier
            }
        },
    };
    let standard = CostAssessment::unknown(reason);
    let actual = if matches!(pricing, LegacyPricingOutcomeV1::NoCharge) {
        CostAssessment {
            value: CostValue::Zero {
                currency: None,
                reason: ZeroCostReason::NoCharge,
                evidence: CostEvidence::BillingPolicy,
            },
            tariff_snapshot: None,
            breakdown: None,
        }
    } else {
        standard.clone()
    };
    UsageCosts { standard, actual }
}

//! Canonical tariff identity, actual billing policy, and pure invocation settlement.

use serde::{Deserialize, Deserializer, Serialize, de};

use crate::config::{AccountId, BillingKind, ModelCatalogId};

use super::accounting::{
    CostAssessment, CostEvidence, CostUnknownReason, CostValue, InferenceAccounting, UsageCosts,
    UsageReport, ZeroCostReason,
};
use super::money::{Currency, Decimal, Money, decimal_string};
use super::pricing::{ModelPricing, TokenPriceTier, WeeklyPriceAdjustment};

/// A resolved vendor/model pair, not a route, transport protocol, requested alias or display name.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct CanonicalModelId {
    #[serde(deserialize_with = "deserialize_identity_component")]
    provider_id: String,
    #[serde(deserialize_with = "deserialize_identity_component")]
    model_id: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[error("model identity components must be non-empty, without leading or trailing whitespace")]
pub struct CanonicalModelIdError;

impl CanonicalModelId {
    pub fn new(
        provider_id: impl Into<String>,
        model_id: impl Into<String>,
    ) -> Result<Self, CanonicalModelIdError> {
        Ok(Self {
            provider_id: identity_component(provider_id.into())?,
            model_id: identity_component(model_id.into())?,
        })
    }

    pub fn provider_id(&self) -> &str {
        &self.provider_id
    }

    pub fn model_id(&self) -> &str {
        &self.model_id
    }
}

fn deserialize_identity_component<'de, D: Deserializer<'de>>(
    deserializer: D,
) -> Result<String, D::Error> {
    identity_component(String::deserialize(deserializer)?).map_err(de::Error::custom)
}

fn identity_component(value: String) -> Result<String, CanonicalModelIdError> {
    if value.is_empty() || value.trim() != value {
        return Err(CanonicalModelIdError);
    }
    Ok(value)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum TariffSourceKind {
    Official,
    AccountConfiguration,
    ProviderDiscovery,
    AccountContract,
}

/// Provenance is owned here, not duplicated in the numerical rate table.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TariffSource {
    pub kind: TariffSourceKind,
    /// Official URL, account configuration reference, or other verifiable source.
    pub reference: String,
    /// UTC Unix seconds.
    pub verified_at: i64,
    /// Optional source scope. If specified, only that exact service tier is covered.
    pub service_tier: Option<String>,
    pub version: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct StandardTariff {
    pub model_identity: CanonicalModelId,
    pub pricing: ModelPricing,
    pub source: TariffSource,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AccountTariffDefinition {
    pub pricing: ModelPricing,
    pub source: TariffSource,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", content = "value", rename_all = "camelCase")]
pub enum AccountTariff {
    Standard,
    Custom(Box<AccountTariffDefinition>),
    #[default]
    Unknown,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", content = "value", rename_all = "camelCase")]
pub enum OveragePolicy {
    Included,
    Metered(AccountTariff),
    #[default]
    Unknown,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(
    tag = "kind",
    rename_all = "camelCase",
    rename_all_fields = "camelCase"
)]
pub enum BillingPolicy {
    Metered {
        tariff: AccountTariff,
    },
    Subscription {
        overage: OveragePolicy,
    },
    NoCharge,
    #[default]
    Unknown,
}

impl BillingPolicy {
    pub fn billing_kind(&self) -> BillingKind {
        match self {
            Self::Metered { .. } => BillingKind::Metered,
            Self::Subscription { .. } => BillingKind::Subscription,
            Self::NoCharge => BillingKind::NoCharge,
            Self::Unknown => BillingKind::Unknown,
        }
    }
}

/// Trusted, invocation-scoped facts passed in by the provider adapter, not inferred from status.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", content = "value", rename_all = "camelCase")]
pub enum ChargeEvidence {
    #[default]
    None,
    FreeQuotaConfirmed,
    ProviderConfirmed(Money),
    VerifiedOverageUsage(UsageReport),
    AmbiguousProviderReport,
}

/// Owned facts frozen by the caller for one physical invocation. Resolve aliases and choose any
/// applicable official tariff before construction; this type does not perform catalog lookup.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BillingContext {
    pub account_id: AccountId,
    pub account_model_id: Option<ModelCatalogId>,
    pub model_identity: CanonicalModelId,
    /// UTC Unix seconds at the start of this request.
    pub started_at: i64,
    pub service_tier: Option<String>,
    pub standard_tariff: Option<StandardTariff>,
    pub billing_policy: BillingPolicy,
}

/// Immutable matched pricing rules and provenance. Later catalog edits cannot affect this value.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TariffSnapshot {
    model_identity: CanonicalModelId,
    currency: Currency,
    service_tier: Option<String>,
    source: TariffSource,
    tier: TokenPriceTier,
    weekly_adjustment: Option<WeeklyPriceAdjustment>,
    #[serde(with = "decimal_string")]
    multiplier: Decimal,
}

impl TariffSnapshot {
    pub(super) fn new(
        ctx: &BillingContext,
        currency: &Currency,
        source: &TariffSource,
        tier: &TokenPriceTier,
        weekly_adjustment: Option<&WeeklyPriceAdjustment>,
        multiplier: Decimal,
    ) -> Self {
        Self {
            model_identity: ctx.model_identity.clone(),
            currency: currency.clone(),
            service_tier: ctx.service_tier.clone(),
            source: source.clone(),
            tier: tier.clone(),
            weekly_adjustment: weekly_adjustment.cloned(),
            multiplier,
        }
    }

    /// Stable `sha256:` content identity, scoped to the v1 snapshot format.
    pub fn snapshot_id(&self) -> Result<String, serde_json::Error> {
        let bytes = serde_json::to_vec(&("pl.model.tariff-snapshot.v1", self))?;
        Ok(crate::context::content_hash(&bytes))
    }

    pub fn currency(&self) -> &Currency {
        &self.currency
    }

    pub fn source(&self) -> &TariffSource {
        &self.source
    }

    pub fn model_identity(&self) -> &CanonicalModelId {
        &self.model_identity
    }

    pub fn service_tier(&self) -> Option<&str> {
        self.service_tier.as_deref()
    }

    pub fn tier(&self) -> &TokenPriceTier {
        &self.tier
    }

    pub fn weekly_adjustment(&self) -> Option<&WeeklyPriceAdjustment> {
        self.weekly_adjustment.as_ref()
    }

    pub fn multiplier(&self) -> Decimal {
        self.multiplier
    }
}

/// Account for the same raw usage in two independent dimensions, using only frozen inputs.
pub fn account_usage(
    usage: UsageReport,
    ctx: &BillingContext,
    evidence: &ChargeEvidence,
) -> InferenceAccounting {
    let standard = calculate_standard(&usage, &usage, ctx, CostEvidence::OfficialTariff);
    let actual = calculate_actual(&usage, ctx, evidence, &standard);
    InferenceAccounting {
        usage,
        costs: UsageCosts { standard, actual },
        request_started_at: Some(ctx.started_at),
    }
}

fn calculate_standard(
    charged: &UsageReport,
    physical: &UsageReport,
    ctx: &BillingContext,
    evidence: CostEvidence,
) -> CostAssessment {
    let unavailable = match &ctx.standard_tariff {
        Some(tariff) if tariff.model_identity != ctx.model_identity => {
            CostUnknownReason::UnknownModel
        }
        Some(tariff) if tariff.source.kind == TariffSourceKind::Official => {
            return tariff
                .pricing
                .assess(charged, physical, ctx, &tariff.source, evidence);
        }
        _ => CostUnknownReason::MissingPrice,
    };
    match super::pricing::validate_usage(charged) {
        Ok(()) => CostAssessment::unknown(unavailable),
        Err(reason) => CostAssessment::unknown(reason),
    }
}

fn calculate_actual(
    usage: &UsageReport,
    ctx: &BillingContext,
    evidence: &ChargeEvidence,
    standard: &CostAssessment,
) -> CostAssessment {
    match evidence {
        ChargeEvidence::ProviderConfirmed(money) if money.amount < Decimal::ZERO => {
            return CostAssessment::unknown(CostUnknownReason::AmbiguousProviderReport);
        }
        ChargeEvidence::ProviderConfirmed(money) => {
            return CostAssessment::from_evidence(CostValue::from_amount(
                &money.currency,
                money.amount,
                ZeroCostReason::NoCharge,
                CostEvidence::ProviderConfirmed,
            ));
        }
        ChargeEvidence::FreeQuotaConfirmed => return zero_actual(ZeroCostReason::FreeQuota),
        _ => {}
    }

    match &ctx.billing_policy {
        BillingPolicy::NoCharge => zero_actual(ZeroCostReason::NoCharge),
        BillingPolicy::Subscription {
            overage: OveragePolicy::Included,
        } => zero_actual(ZeroCostReason::SubscriptionIncluded),
        BillingPolicy::Subscription {
            overage: OveragePolicy::Metered(tariff),
        } => {
            let ChargeEvidence::VerifiedOverageUsage(overage) = evidence else {
                return CostAssessment::unknown(CostUnknownReason::UnknownQuotaConsumption);
            };
            if !overage_is_consistent(overage, usage) {
                return CostAssessment::unknown(CostUnknownReason::InvalidUsage);
            }
            assess_account_tariff(tariff, overage, usage, ctx)
        }
        BillingPolicy::Subscription {
            overage: OveragePolicy::Unknown,
        } => CostAssessment::unknown(CostUnknownReason::UnknownQuotaConsumption),
        BillingPolicy::Metered {
            tariff: AccountTariff::Standard,
        } => standard.clone().with_evidence(CostEvidence::AccountTariff),
        BillingPolicy::Metered { tariff } => assess_account_tariff(tariff, usage, usage, ctx),
        BillingPolicy::Unknown => CostAssessment::unknown(
            if matches!(evidence, ChargeEvidence::AmbiguousProviderReport) {
                CostUnknownReason::AmbiguousProviderReport
            } else {
                CostUnknownReason::UnknownBillingPolicy
            },
        ),
    }
}

fn zero_actual(reason: ZeroCostReason) -> CostAssessment {
    CostAssessment::from_evidence(CostValue::Zero {
        currency: None,
        reason,
        evidence: CostEvidence::BillingPolicy,
    })
}

fn assess_account_tariff(
    tariff: &AccountTariff,
    charged: &UsageReport,
    physical: &UsageReport,
    ctx: &BillingContext,
) -> CostAssessment {
    match tariff {
        AccountTariff::Standard => {
            calculate_standard(charged, physical, ctx, CostEvidence::AccountTariff)
        }
        AccountTariff::Custom(tariff) => tariff.pricing.assess(
            charged,
            physical,
            ctx,
            &tariff.source,
            CostEvidence::AccountTariff,
        ),
        AccountTariff::Unknown => CostAssessment::unknown(CostUnknownReason::MissingPrice),
    }
}

fn overage_is_consistent(overage: &UsageReport, physical: &UsageReport) -> bool {
    // In addition to reported categories, prevent charging a derived subset for which the
    // physical counters independently establish a smaller upper bound.
    fn uncached(usage: &UsageReport) -> Option<u64> {
        usage
            .input_tokens?
            .checked_sub(usage.cache_read_tokens?)?
            .checked_sub(usage.cache_write_tokens?)
    }
    fn non_reasoning(usage: &UsageReport) -> Option<u64> {
        usage.output_tokens?.checked_sub(usage.reasoning_tokens?)
    }
    [
        (overage.input_tokens, physical.input_tokens),
        (overage.output_tokens, physical.output_tokens),
        (overage.cache_read_tokens, physical.cache_read_tokens),
        (overage.cache_write_tokens, physical.cache_write_tokens),
        (overage.reasoning_tokens, physical.reasoning_tokens),
        (overage.total_tokens, physical.total_tokens),
        (uncached(overage), uncached(physical)),
        (non_reasoning(overage), non_reasoning(physical)),
    ]
    .into_iter()
    .all(|(part, whole)| part.zip(whole).is_none_or(|(part, whole)| part <= whole))
}

#[cfg(test)]
mod tests;

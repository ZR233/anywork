//! Canonical tariff identity, actual billing policy, and pure invocation settlement.

use serde::{Deserialize, Deserializer, Serialize, de};

use crate::config::{AccountId, BillingKind, ModelCatalogId};

use super::accounting::{
    CostAssessment, CostEvidence, CostUnknownReason, CostValue, InferenceAccounting, UsageCosts,
    UsageReport, ZeroCostReason,
};
use super::money::{Currency, Decimal, Money, decimal_string};
use super::pricing::{
    ModelPriceQuote, ModelPriceTierDto, ModelPricing, ResolvedBand, TokenPriceTier,
    WeeklyPriceAdjustment, validate_pricing_usage,
};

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
    /// UTC Unix seconds, inclusive.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub effective_from: Option<i64>,
    /// UTC Unix seconds, exclusive.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub effective_until: Option<i64>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct StandardTariff {
    /// An official comparison table from a different market; never selects an account rate.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub reference_only: bool,
    /// Cache-write usage must be known even if no unconditional write rate is available.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub requires_cache_write_usage: bool,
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

/// Owned facts frozen by the caller for one physical invocation. Resolve aliases before
/// construction; resolution of the frozen definitions does not perform catalog lookup.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BillingContext {
    pub account_id: AccountId,
    pub account_model_id: Option<ModelCatalogId>,
    pub model_identity: CanonicalModelId,
    /// UTC Unix seconds at the start of this request.
    pub started_at: i64,
    pub service_tier: Option<String>,
    /// Frozen official tables. Order does not select the account billing currency.
    #[serde(
        default,
        alias = "standardTariff",
        deserialize_with = "deserialize_standard_tariffs"
    )]
    pub standard_tariffs: Vec<StandardTariff>,
    pub billing_policy: BillingPolicy,
}

/// Decodes pre-list persisted records at the serialization boundary, without making up rates.
pub fn deserialize_standard_tariffs<'de, D: Deserializer<'de>>(
    deserializer: D,
) -> Result<Vec<StandardTariff>, D::Error> {
    #[derive(Deserialize)]
    #[serde(untagged)]
    enum Encoded {
        Current(Vec<StandardTariff>),
        Previous(Box<StandardTariff>),
    }
    Ok(match Option::<Encoded>::deserialize(deserializer)? {
        Some(Encoded::Current(tariffs)) => tariffs,
        Some(Encoded::Previous(tariff)) => vec![*tariff],
        None => Vec::new(),
    })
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
    #[serde(default, skip_serializing_if = "Option::is_none")]
    resolved_at: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    resolved_rates: Option<ModelPriceTierDto>,
}

impl TariffSnapshot {
    pub(super) fn new(
        ctx: &BillingContext,
        currency: &Currency,
        source: &TariffSource,
        tier: &TokenPriceTier,
        weekly_adjustment: Option<&WeeklyPriceAdjustment>,
        multiplier: Decimal,
        resolved_rates: ModelPriceTierDto,
    ) -> Self {
        Self {
            model_identity: ctx.model_identity.clone(),
            currency: currency.clone(),
            service_tier: ctx.service_tier.clone(),
            source: source.clone(),
            tier: tier.clone(),
            weekly_adjustment: weekly_adjustment.cloned(),
            multiplier,
            resolved_at: Some(ctx.started_at),
            resolved_rates: Some(resolved_rates),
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
    let standard = assess_official(&usage, &usage, ctx, OfficialTariffUse::UsdReference);
    let actual = calculate_actual(&usage, ctx, evidence);
    InferenceAccounting {
        usage,
        costs: UsageCosts { standard, actual },
        request_started_at: Some(ctx.started_at),
    }
}

/// Resolve the official USD baseline for model selection using zero for every token counter.
pub fn official_usd_quote(
    tariffs: &[StandardTariff],
    at: i64,
) -> Result<ModelPriceQuote, CostUnknownReason> {
    let identity = &tariffs
        .first()
        .ok_or(CostUnknownReason::MissingPrice)?
        .model_identity;
    let zero = UsageReport {
        input_tokens: Some(0),
        output_tokens: Some(0),
        reasoning_tokens: Some(0),
        cache_read_tokens: Some(0),
        cache_write_tokens: Some(0),
        total_tokens: Some(0),
    };
    resolve_official(
        tariffs,
        identity,
        OfficialTariffUse::UsdReference,
        &zero,
        at,
        None,
    )?
    .quote()
}

#[derive(Clone, Copy)]
enum OfficialTariffUse {
    UsdReference,
    Account,
}

impl OfficialTariffUse {
    fn includes(self, tariff: &StandardTariff) -> bool {
        match self {
            Self::UsdReference => tariff
                .pricing
                .currency()
                .is_some_and(|currency| currency.as_str() == "USD"),
            Self::Account => !tariff.reference_only,
        }
    }

    fn evidence(self) -> CostEvidence {
        match self {
            Self::UsdReference => CostEvidence::OfficialTariff,
            Self::Account => CostEvidence::AccountTariff,
        }
    }
}

fn resolve_official<'a>(
    tariffs: &'a [StandardTariff],
    identity: &CanonicalModelId,
    purpose: OfficialTariffUse,
    usage: &UsageReport,
    at: i64,
    service_tier: Option<&str>,
) -> Result<ResolvedBand<'a>, CostUnknownReason> {
    let mut matched = None;
    let mut missing = CostUnknownReason::MissingPrice;
    let mut missing_usage = false;
    for tariff in tariffs {
        if !purpose.includes(tariff) {
            continue;
        }
        if &tariff.model_identity != identity {
            missing = CostUnknownReason::UnknownModel;
            continue;
        }
        if tariff.source.kind != TariffSourceKind::Official {
            continue;
        }
        match tariff
            .pricing
            .resolve(usage, at, service_tier, &tariff.source)
        {
            Ok(mut band) if matched.is_none() => {
                band.requires_cache_write_usage = tariff.requires_cache_write_usage;
                matched = Some(band);
            }
            // Applicable tables must select a unique price, even across currencies.
            Ok(_) => return Err(CostUnknownReason::MissingPrice),
            Err(CostUnknownReason::MissingUsage) => missing_usage = true,
            Err(reason) => missing = reason,
        }
    }
    // An unresolved band might also apply. Do not select another table on incomplete facts.
    if missing_usage {
        return Err(CostUnknownReason::MissingUsage);
    }
    matched.ok_or(missing)
}

fn assess_official(
    charged: &UsageReport,
    physical: &UsageReport,
    ctx: &BillingContext,
    purpose: OfficialTariffUse,
) -> CostAssessment {
    if let Err(reason) = validate_pricing_usage(charged, physical) {
        return CostAssessment::unknown(reason);
    }
    match resolve_official(
        &ctx.standard_tariffs,
        &ctx.model_identity,
        purpose,
        physical,
        ctx.started_at,
        ctx.service_tier.as_deref(),
    ) {
        Ok(band) => band.assess(charged, ctx, purpose.evidence()),
        Err(reason) => CostAssessment::unknown(reason),
    }
}

fn calculate_actual(
    usage: &UsageReport,
    ctx: &BillingContext,
    evidence: &ChargeEvidence,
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
            assess_official(charged, physical, ctx, OfficialTariffUse::Account)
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

//! Provider-independent rate tables. The same evaluator prices both billing dimensions.

use serde::{Deserialize, Serialize};

use super::accounting::{
    CostAssessment, CostBreakdown, CostEvidence, CostUnknownReason, CostValue, UsageReport,
    ZeroCostReason,
};
use super::billing::{BillingContext, TariffSnapshot, TariffSource};
use super::money::{
    Currency, Decimal, checked_add_decimal, checked_product, checked_sub_decimal, decimal_string,
};

pub use crate::usage::UsageStatus;

/// One rate table selected by service tier and the physical request's full input/output lengths.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TokenPriceTier {
    /// `None` matches only the request's unnamed/default service tier.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub service_tier: Option<String>,
    pub input_from: u64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub input_until: Option<u64>,
    pub output_from: u64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub output_until: Option<u64>,
    #[serde(with = "decimal_string")]
    pub input_per_mtok: Decimal,
    #[serde(with = "decimal_string")]
    pub output_per_mtok: Decimal,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        with = "decimal_string::option"
    )]
    pub cache_read_per_mtok: Option<Decimal>,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        with = "decimal_string::option"
    )]
    pub cache_write_per_mtok: Option<Decimal>,
}

impl TokenPriceTier {
    /// A rate table applying to all request lengths at the unnamed service tier.
    pub const fn flat(
        input: Decimal,
        output: Decimal,
        cache_read: Option<Decimal>,
        cache_write: Option<Decimal>,
    ) -> Self {
        Self {
            service_tier: None,
            input_from: 0,
            input_until: None,
            output_from: 0,
            output_until: None,
            input_per_mtok: input,
            output_per_mtok: output,
            cache_read_per_mtok: cache_read,
            cache_write_per_mtok: cache_write,
        }
    }

    pub fn with_service_tier(mut self, service_tier: impl Into<String>) -> Self {
        self.service_tier = Some(service_tier.into());
        self
    }

    fn applies(&self, physical: &UsageReport) -> bool {
        fn in_range(tokens: Option<u64>, from: u64, until: Option<u64>) -> bool {
            tokens.map_or(from == 0 && until.is_none(), |count| {
                count >= from && until.is_none_or(|end| count < end)
            })
        }
        in_range(physical.input_tokens, self.input_from, self.input_until)
            && in_range(physical.output_tokens, self.output_from, self.output_until)
    }

    fn overlaps(&self, other: &Self) -> bool {
        self.service_tier == other.service_tier
            && self.input_until.is_none_or(|end| other.input_from < end)
            && other.input_until.is_none_or(|end| self.input_from < end)
            && self.output_until.is_none_or(|end| other.output_from < end)
            && other.output_until.is_none_or(|end| self.output_from < end)
    }
}

/// A half-open local time interval, in minutes since midnight.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DailyPriceWindow {
    pub start_minute: u16,
    pub end_minute: u16,
}

/// An adjustment applied at the frozen request start, never at completion or read time.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WeeklyPriceAdjustment {
    pub utc_offset_minutes: i16,
    /// ISO weekdays: Monday = 1, Sunday = 7.
    pub weekdays: Vec<u8>,
    pub windows: Vec<DailyPriceWindow>,
    #[serde(with = "decimal_string")]
    pub multiplier: Decimal,
}

impl WeeklyPriceAdjustment {
    fn multiplier_at(&self, at: i64) -> Decimal {
        let local = i128::from(at) + i128::from(self.utc_offset_minutes) * 60;
        let day = local.div_euclid(86_400);
        // 1970-01-01 was Thursday. Euclidean division also supports pre-epoch timestamps.
        let weekday = (day + 3).rem_euclid(7) as u8 + 1;
        let minute = (local.rem_euclid(86_400) / 60) as u16;
        if self.weekdays.contains(&weekday)
            && self
                .windows
                .iter()
                .any(|window| minute >= window.start_minute && minute < window.end_minute)
        {
            self.multiplier
        } else {
            Decimal::ONE
        }
    }

    fn is_valid(&self) -> bool {
        self.utc_offset_minutes.unsigned_abs() <= 840
            && !self.weekdays.is_empty()
            && self.weekdays.iter().all(|day| (1..=7).contains(day))
            && self.multiplier > Decimal::ZERO
            && !self.windows.is_empty()
            && self.windows.iter().enumerate().all(|(index, window)| {
                window.start_minute < window.end_minute
                    && window.end_minute <= 1440
                    && self.windows[..index].iter().all(|previous| {
                        previous.end_minute <= window.start_minute
                            || window.end_minute <= previous.start_minute
                    })
            })
    }

    fn display_schedule(&self) -> String {
        let windows = self
            .windows
            .iter()
            .map(|window| {
                format!(
                    "{:02}:{:02}–{:02}:{:02}",
                    window.start_minute / 60,
                    window.start_minute % 60,
                    window.end_minute / 60,
                    window.end_minute % 60,
                )
            })
            .collect::<Vec<_>>()
            .join(", ");
        let sign = if self.utc_offset_minutes < 0 {
            '-'
        } else {
            '+'
        };
        let offset = self.utc_offset_minutes.unsigned_abs();
        format!(
            "weekdays {:?}, {windows}, UTC{sign}{}:{:02}",
            self.weekdays,
            offset / 60,
            offset % 60
        )
    }
}

/// Provenance-free numerical rates. Unknown prices never imply a free model.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(
    tag = "kind",
    rename_all = "camelCase",
    rename_all_fields = "camelCase"
)]
pub enum ModelPricing {
    #[default]
    Unknown,
    Rates {
        currency: Currency,
        tiers: Vec<TokenPriceTier>,
        weekly_adjustment: Option<WeeklyPriceAdjustment>,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum PricingError {
    #[error("price table needs at least one tariff")]
    EmptyTable,
    #[error("token prices must be non-negative")]
    InvalidRate,
    #[error("price tier intervals must be non-empty")]
    InvalidInterval,
    #[error("price tiers overlap")]
    OverlappingTiers,
    #[error("service tier must be non-empty, without leading or trailing whitespace")]
    InvalidServiceTier,
    #[error("weekly price adjustment has invalid weekdays, times, offset or multiplier")]
    InvalidSchedule,
}

/// Display projection of all applicable price bands, per million tokens.
#[derive(
    schemars::JsonSchema, Debug, Clone, Serialize, Deserialize, PartialEq, Eq, utoipa::ToSchema,
)]
#[serde(rename_all = "camelCase")]
pub struct ModelPricingDto {
    #[schemars(with = "String")]
    #[schema(value_type = String)]
    pub currency: Currency,
    pub tiers: Vec<ModelPriceTierDto>,
    pub source: String,
    pub verified_at: i64,
}

/// A display row with already-adjusted exact rates; consumers only format these strings.
#[derive(
    schemars::JsonSchema, Debug, Clone, Serialize, Deserialize, PartialEq, Eq, utoipa::ToSchema,
)]
#[serde(rename_all = "camelCase")]
pub struct ModelPriceTierDto {
    pub label: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub service_tier: Option<String>,
    #[serde(with = "decimal_string")]
    #[schemars(with = "String")]
    #[schema(value_type = String)]
    pub input_per_mtok: Decimal,
    #[serde(with = "decimal_string")]
    #[schemars(with = "String")]
    #[schema(value_type = String)]
    pub output_per_mtok: Decimal,
    #[serde(default, with = "decimal_string::option")]
    #[schemars(with = "Option<String>")]
    #[schema(value_type = Option<String>)]
    #[serde(skip_serializing_if = "Option::is_none")]
    pub cache_read_per_mtok: Option<Decimal>,
    #[serde(default, with = "decimal_string::option")]
    #[schemars(with = "Option<String>")]
    #[schema(value_type = Option<String>)]
    #[serde(skip_serializing_if = "Option::is_none")]
    pub cache_write_per_mtok: Option<Decimal>,
}

impl ModelPricing {
    pub fn rates(currency: Currency, tiers: Vec<TokenPriceTier>) -> Self {
        Self::Rates {
            currency,
            tiers,
            weekly_adjustment: None,
        }
    }

    pub fn with_weekly_adjustment(mut self, adjustment: WeeklyPriceAdjustment) -> Self {
        if let Self::Rates {
            weekly_adjustment, ..
        } = &mut self
        {
            *weekly_adjustment = Some(adjustment);
        }
        self
    }

    /// Rejects invalid supplied tables; uncovered length bands are allowed and price as unknown.
    pub fn validate(&self) -> Result<(), PricingError> {
        let Self::Rates {
            tiers,
            weekly_adjustment,
            ..
        } = self
        else {
            return Ok(());
        };
        if tiers.is_empty() {
            return Err(PricingError::EmptyTable);
        }
        for (index, tier) in tiers.iter().enumerate() {
            if [
                Some(tier.input_per_mtok),
                Some(tier.output_per_mtok),
                tier.cache_read_per_mtok,
                tier.cache_write_per_mtok,
            ]
            .into_iter()
            .flatten()
            .any(|rate| rate < Decimal::ZERO)
            {
                return Err(PricingError::InvalidRate);
            }
            if tier
                .service_tier
                .as_deref()
                .is_some_and(|tier| tier.is_empty() || tier.trim() != tier)
            {
                return Err(PricingError::InvalidServiceTier);
            }
            if tier.input_until.is_some_and(|end| end <= tier.input_from)
                || tier.output_until.is_some_and(|end| end <= tier.output_from)
            {
                return Err(PricingError::InvalidInterval);
            }
            if tiers[..index].iter().any(|other| tier.overlaps(other)) {
                return Err(PricingError::OverlappingTiers);
            }
        }
        if weekly_adjustment
            .as_ref()
            .is_some_and(|rule| !rule.is_valid())
        {
            return Err(PricingError::InvalidSchedule);
        }
        Ok(())
    }

    /// Projects all price bands within the source scope, including scheduled rates.
    pub fn catalog_pricing(
        &self,
        source: &TariffSource,
    ) -> Result<Option<ModelPricingDto>, CostUnknownReason> {
        self.validate()
            .map_err(|_| CostUnknownReason::MissingPrice)?;
        let Self::Rates {
            currency,
            tiers,
            weekly_adjustment,
        } = self
        else {
            return Ok(None);
        };
        let mut rows = Vec::new();
        for tier in tiers.iter().filter(|tier| {
            source
                .service_tier
                .as_ref()
                .is_none_or(|scope| tier.service_tier.as_ref() == Some(scope))
        }) {
            let input_end = tier
                .input_until
                .map_or_else(|| "∞".into(), |end| end.to_string());
            let output_end = tier
                .output_until
                .map_or_else(|| "∞".into(), |end| end.to_string());
            let label = format!(
                "input [{}, {input_end}), output [{}, {output_end})",
                tier.input_from, tier.output_from
            );
            rows.push(ModelPriceTierDto {
                label: if weekly_adjustment.is_some() {
                    format!("{label}; off-peak")
                } else {
                    label.clone()
                },
                service_tier: tier.service_tier.clone(),
                input_per_mtok: tier.input_per_mtok,
                output_per_mtok: tier.output_per_mtok,
                cache_read_per_mtok: tier.cache_read_per_mtok,
                cache_write_per_mtok: tier.cache_write_per_mtok,
            });
            if let Some(rule) = weekly_adjustment {
                let scale = |rate| exact(checked_product([rate, rule.multiplier], 0));
                rows.push(ModelPriceTierDto {
                    label: format!("{label}; {}", rule.display_schedule()),
                    service_tier: tier.service_tier.clone(),
                    input_per_mtok: scale(tier.input_per_mtok)?,
                    output_per_mtok: scale(tier.output_per_mtok)?,
                    cache_read_per_mtok: tier.cache_read_per_mtok.map(scale).transpose()?,
                    cache_write_per_mtok: tier.cache_write_per_mtok.map(scale).transpose()?,
                });
            }
        }
        if rows.is_empty() {
            return Ok(None);
        }
        Ok(Some(ModelPricingDto {
            currency: currency.clone(),
            tiers: rows,
            source: source.reference.clone(),
            verified_at: source.verified_at,
        }))
    }

    pub(super) fn assess(
        &self,
        charged: &UsageReport,
        physical: &UsageReport,
        ctx: &BillingContext,
        source: &TariffSource,
        evidence: CostEvidence,
    ) -> CostAssessment {
        let matched = self.select(charged, physical, ctx, source);
        let (currency, tier, schedule) = match matched {
            Ok(band) => band,
            Err(reason) => return CostAssessment::unknown(reason),
        };
        let multiplier = schedule.map_or(Decimal::ONE, |rule| rule.multiplier_at(ctx.started_at));
        let snapshot = TariffSnapshot::new(ctx, currency, source, tier, schedule, multiplier);
        let (value, breakdown) = match price(charged, tier, multiplier) {
            Ok((mut breakdown, zero_reason)) => {
                let value =
                    CostValue::from_amount(currency, breakdown.total, zero_reason, evidence);
                if let CostValue::Known { amount, .. } = &value {
                    breakdown.total = amount.amount;
                }
                (value, Some(breakdown))
            }
            Err(reason) => (CostValue::Unknown { reason }, None),
        };
        CostAssessment {
            value,
            tariff_snapshot: Some(snapshot),
            breakdown,
        }
    }

    fn select(
        &self,
        charged: &UsageReport,
        physical: &UsageReport,
        ctx: &BillingContext,
        source: &TariffSource,
    ) -> Result<(&Currency, &TokenPriceTier, Option<&WeeklyPriceAdjustment>), CostUnknownReason>
    {
        validate_usage(charged)?;
        if !std::ptr::eq(charged, physical)
            && super::usage::analyze(physical).status == UsageStatus::Invalid
        {
            return Err(CostUnknownReason::InvalidUsage);
        }
        self.validate()
            .map_err(|_| CostUnknownReason::MissingPrice)?;
        let Self::Rates {
            currency,
            tiers,
            weekly_adjustment,
        } = self
        else {
            return Err(CostUnknownReason::MissingPrice);
        };
        if source.reference.trim().is_empty() {
            return Err(CostUnknownReason::MissingPrice);
        }
        if source
            .service_tier
            .as_ref()
            .is_some_and(|scope| ctx.service_tier.as_ref() != Some(scope))
        {
            return Err(CostUnknownReason::UnsupportedServiceTier);
        }
        let mut service_tiers = tiers
            .iter()
            .filter(|tier| tier.service_tier == ctx.service_tier)
            .peekable();
        if service_tiers.peek().is_none() {
            return Err(CostUnknownReason::UnsupportedServiceTier);
        }
        let tier = service_tiers
            .find(|tier| tier.applies(physical))
            .ok_or_else(|| {
                if physical.input_tokens.is_none() || physical.output_tokens.is_none() {
                    CostUnknownReason::MissingUsage
                } else {
                    CostUnknownReason::MissingPrice
                }
            })?;
        Ok((currency, tier, weekly_adjustment.as_ref()))
    }
}

pub(super) fn validate_usage(usage: &UsageReport) -> Result<(), CostUnknownReason> {
    match super::usage::analyze(usage).status {
        UsageStatus::Invalid => Err(CostUnknownReason::InvalidUsage),
        UsageStatus::Reported => Ok(()),
        UsageStatus::Missing | UsageStatus::Partial | UsageStatus::LegacyUnknown => {
            Err(CostUnknownReason::MissingUsage)
        }
    }
}

fn exact<T>(value: Option<T>) -> Result<T, CostUnknownReason> {
    value.ok_or(CostUnknownReason::ArithmeticOverflow)
}

fn price(
    usage: &UsageReport,
    tier: &TokenPriceTier,
    multiplier: Decimal,
) -> Result<(CostBreakdown, ZeroCostReason), CostUnknownReason> {
    let input = usage.input_tokens.ok_or(CostUnknownReason::MissingUsage)?;
    let output = usage.output_tokens.ok_or(CostUnknownReason::MissingUsage)?;
    let read_known =
        usage.cache_read_tokens.is_some() || usage.cache_write_tokens == Some(input) || input == 0;
    if !read_known
        && tier
            .cache_read_per_mtok
            .is_some_and(|rate| rate != tier.input_per_mtok)
    {
        return Err(CostUnknownReason::MissingCacheUsage);
    }
    let read = usage.cache_read_tokens.unwrap_or(0);
    let write_known = usage.cache_write_tokens.is_some() || read == input;
    if !write_known && tier.cache_write_per_mtok.is_some() {
        return Err(CostUnknownReason::MissingCacheUsage);
    }
    let write = usage.cache_write_tokens.unwrap_or(0);
    let ordinary = input
        .checked_sub(read)
        .and_then(|left| left.checked_sub(write))
        .ok_or(CostUnknownReason::InvalidUsage)?;
    let cache_rate = |tokens, rate: Option<Decimal>| {
        if tokens == 0 {
            Ok(Decimal::ZERO)
        } else {
            rate.ok_or(CostUnknownReason::MissingPrice)
        }
    };
    let read_rate = cache_rate(read, tier.cache_read_per_mtok)?;
    let write_rate = cache_rate(write, tier.cache_write_per_mtok)?;
    let charge = |tokens: u64, rate| {
        exact(checked_product(
            [Decimal::from(tokens), rate, multiplier],
            6,
        ))
    };
    let input_cost = charge(ordinary, tier.input_per_mtok)?;
    let output_cost = charge(output, tier.output_per_mtok)?;
    let read_cost = charge(read, read_rate)?;
    let write_cost = charge(write, write_rate)?;
    let total = exact(
        [output_cost, read_cost, write_cost]
            .into_iter()
            .try_fold(input_cost, checked_add_decimal),
    )?;
    let savings = if usage.cache_read_tokens.is_some() || usage.cache_write_tokens.is_some() {
        let ordinary_cached = charge(
            read.checked_add(write)
                .ok_or(CostUnknownReason::InvalidUsage)?,
            tier.input_per_mtok,
        )?;
        let billed_cache = exact(checked_add_decimal(read_cost, write_cost))?;
        Some(exact(checked_sub_decimal(ordinary_cached, billed_cache))?)
    } else {
        None
    };
    let breakdown = CostBreakdown {
        input: (read_known && write_known).then_some(input_cost),
        output: output_cost,
        cache_read: read_known.then_some(read_cost),
        cache_write: write_known.then_some(write_cost),
        total,
        cache_savings: savings,
    };
    let zero_reason = if input == 0 && output == 0 {
        ZeroCostReason::NoBillableUsage
    } else {
        ZeroCostReason::ZeroRate
    };
    Ok((breakdown, zero_reason))
}

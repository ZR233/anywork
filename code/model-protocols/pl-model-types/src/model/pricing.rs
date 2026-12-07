//! Provider-independent rate tables. The same evaluator prices both billing dimensions.

use jiff::{
    Timestamp,
    tz::{Offset, TimeZone},
};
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

    fn usage_match(&self, physical: &UsageReport) -> UsageMatch {
        use UsageMatch::{Excluded, Matches, NeedsUsage};
        fn in_range(tokens: Option<u64>, from: u64, until: Option<u64>) -> UsageMatch {
            match tokens {
                Some(count) if count >= from && until.is_none_or(|end| count < end) => Matches,
                Some(_) => Excluded,
                None if from == 0 && until.is_none() => Matches,
                None => NeedsUsage,
            }
        }
        match (
            in_range(physical.input_tokens, self.input_from, self.input_until),
            in_range(physical.output_tokens, self.output_from, self.output_until),
        ) {
            (Excluded, _) | (_, Excluded) => Excluded,
            (NeedsUsage, _) | (_, NeedsUsage) => NeedsUsage,
            (Matches, Matches) => Matches,
        }
    }

    fn overlaps(&self, other: &Self) -> bool {
        self.service_tier == other.service_tier
            && self.input_until.is_none_or(|end| other.input_from < end)
            && other.input_until.is_none_or(|end| self.input_from < end)
            && self.output_until.is_none_or(|end| other.output_from < end)
            && other.output_until.is_none_or(|end| self.output_from < end)
    }
}

/// An excluded band cannot become applicable by learning another token count.
enum UsageMatch {
    Excluded,
    NeedsUsage,
    Matches,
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
    #[serde(default)]
    pub utc_offset_minutes: i16,
    /// IANA zone from the provider's rate contract; fixed offsets remain readable for old tables.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub time_zone: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub effective_from: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub effective_until: Option<i64>,
    /// Local ISO dates on which the adjustment is not applied.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub excluded_dates: Vec<String>,
    /// ISO weekdays: Monday = 1, Sunday = 7.
    pub weekdays: Vec<u8>,
    pub windows: Vec<DailyPriceWindow>,
    #[serde(with = "decimal_string")]
    pub multiplier: Decimal,
}

impl WeeklyPriceAdjustment {
    fn zone(&self) -> Result<TimeZone, jiff::Error> {
        match &self.time_zone {
            Some(zone) => TimeZone::get(zone),
            None => {
                Offset::from_seconds(i32::from(self.utc_offset_minutes) * 60).map(TimeZone::fixed)
            }
        }
    }

    fn multiplier_at(&self, at: i64) -> Result<Decimal, CostUnknownReason> {
        if !effective_at(at, self.effective_from, self.effective_until) {
            return Ok(Decimal::ONE);
        }
        let local = Timestamp::from_second(at)
            .and_then(|time| self.zone().map(|zone| time.to_zoned(zone)))
            .map_err(|_| CostUnknownReason::MissingPrice)?;
        let applies = |date: jiff::civil::Date| {
            self.weekdays
                .contains(&(date.weekday().to_monday_one_offset() as u8))
                && !self.excluded_dates.contains(&date.to_string())
        };
        let today = applies(local.date());
        let yesterday = local.date().yesterday().is_ok_and(applies);
        let minute = local.hour() as u16 * 60 + local.minute() as u16;
        let active = self.windows.iter().any(|window| {
            if window.start_minute < window.end_minute {
                today && minute >= window.start_minute && minute < window.end_minute
            } else {
                (today && minute >= window.start_minute)
                    || (yesterday && minute < window.end_minute)
            }
        });
        Ok(if active {
            self.multiplier
        } else {
            Decimal::ONE
        })
    }

    fn is_valid(&self) -> bool {
        self.utc_offset_minutes.unsigned_abs() <= 840
            && (self.time_zone.is_none() || self.utc_offset_minutes == 0)
            && self.zone().is_ok()
            && valid_effective_period(self.effective_from, self.effective_until)
            && self
                .excluded_dates
                .iter()
                .all(|date| date.parse::<jiff::civil::Date>().is_ok())
            && !self.weekdays.is_empty()
            && self.weekdays.iter().all(|day| (1..=7).contains(day))
            && self.multiplier > Decimal::ZERO
            && !self.windows.is_empty()
            && self.windows.iter().enumerate().all(|(index, window)| {
                window.start_minute < 1440
                    && window.end_minute <= 1440
                    && window.start_minute != window.end_minute
                    && self.windows[..index].iter().all(|previous| {
                        let segments = |window: &DailyPriceWindow| {
                            if window.start_minute < window.end_minute {
                                [(window.start_minute, window.end_minute), (0, 0)]
                            } else {
                                [(window.start_minute, 1440), (0, window.end_minute)]
                            }
                        };
                        segments(window).into_iter().all(|(from, until)| {
                            segments(previous)
                                .into_iter()
                                .all(|(other_from, other_until)| {
                                    from >= until
                                        || other_from >= other_until
                                        || from >= other_until
                                        || other_from >= until
                                })
                        })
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
        let zone = self
            .time_zone
            .clone()
            .unwrap_or_else(|| format!("UTC{sign}{}:{:02}", offset / 60, offset % 60));
        let period = match (self.effective_from, self.effective_until) {
            (None, None) => String::new(),
            (from, until) => format!("; effective UTC seconds {from:?}–{until:?}"),
        };
        let exclusions = if self.excluded_dates.is_empty() {
            ""
        } else {
            "; excluding listed local holidays"
        };
        format!(
            "weekdays {:?}, {windows}, {zone}{period}{exclusions}",
            self.weekdays
        )
    }
}

pub(super) fn effective_at(at: i64, from: Option<i64>, until: Option<i64>) -> bool {
    from.is_none_or(|from| at >= from) && until.is_none_or(|until| at < until)
}

pub(super) fn valid_effective_period(from: Option<i64>, until: Option<i64>) -> bool {
    from.zip(until).is_none_or(|(from, until)| from < until)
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
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source_version: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub effective_from: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub effective_until: Option<i64>,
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

/// One resolved USD unit price, not an invocation's computed cost.
#[derive(
    schemars::JsonSchema, Debug, Clone, Serialize, Deserialize, PartialEq, Eq, utoipa::ToSchema,
)]
#[serde(rename_all = "camelCase")]
pub struct ModelPriceQuote {
    pub currency: String,
    pub rates: ModelPriceTierDto,
    pub source: String,
    pub verified_at: i64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source_version: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub effective_from: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub effective_until: Option<i64>,
    pub resolved_at: i64,
}

fn price_row(
    tier: &TokenPriceTier,
    condition: Option<&str>,
    multiplier: Decimal,
) -> Result<ModelPriceTierDto, CostUnknownReason> {
    let end = |end: Option<u64>| end.map_or_else(|| "∞".into(), |end| end.to_string());
    let mut label = format!(
        "input [{}, {}), output [{}, {})",
        tier.input_from,
        end(tier.input_until),
        tier.output_from,
        end(tier.output_until)
    );
    if let Some(condition) = condition {
        label.push_str("; ");
        label.push_str(condition);
    }
    let scale = |rate| exact(checked_product([rate, multiplier], 0));
    Ok(ModelPriceTierDto {
        label,
        service_tier: tier.service_tier.clone(),
        input_per_mtok: scale(tier.input_per_mtok)?,
        output_per_mtok: scale(tier.output_per_mtok)?,
        cache_read_per_mtok: tier.cache_read_per_mtok.map(scale).transpose()?,
        cache_write_per_mtok: tier.cache_write_per_mtok.map(scale).transpose()?,
    })
}

pub(super) struct ResolvedBand<'a> {
    pub currency: &'a Currency,
    pub source: &'a TariffSource,
    pub requires_cache_write_usage: bool,
    tier: &'a TokenPriceTier,
    schedule: Option<&'a WeeklyPriceAdjustment>,
    multiplier: Decimal,
    at: i64,
}

impl ResolvedBand<'_> {
    fn rates(&self) -> Result<ModelPriceTierDto, CostUnknownReason> {
        let condition = match self.schedule {
            Some(rule) if self.multiplier == rule.multiplier && self.multiplier != Decimal::ONE => {
                Some(rule.display_schedule())
            }
            Some(rule) => Some(format!("outside {}", rule.display_schedule())),
            None => None,
        };
        price_row(self.tier, condition.as_deref(), self.multiplier)
    }

    pub(super) fn quote(&self) -> Result<ModelPriceQuote, CostUnknownReason> {
        Ok(ModelPriceQuote {
            currency: self.currency.to_string(),
            rates: self.rates()?,
            source: self.source.reference.clone(),
            verified_at: self.source.verified_at,
            source_version: self.source.version.clone(),
            effective_from: self.source.effective_from,
            effective_until: self.source.effective_until,
            resolved_at: self.at,
        })
    }

    pub(super) fn assess(
        self,
        charged: &UsageReport,
        ctx: &BillingContext,
        evidence: CostEvidence,
    ) -> CostAssessment {
        let rates = match self.rates() {
            Ok(rates) => rates,
            Err(reason) => return CostAssessment::unknown(reason),
        };
        let snapshot = TariffSnapshot::new(
            ctx,
            self.currency,
            self.source,
            self.tier,
            self.schedule,
            self.multiplier,
            rates,
        );
        let (value, breakdown) = match price(
            charged,
            self.tier,
            self.multiplier,
            self.requires_cache_write_usage,
        ) {
            Ok((mut breakdown, zero_reason)) => {
                let value =
                    CostValue::from_amount(self.currency, breakdown.total, zero_reason, evidence);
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
            rows.push(price_row(
                tier,
                weekly_adjustment.as_ref().map(|_| "off-peak"),
                Decimal::ONE,
            )?);
            if let Some(rule) = weekly_adjustment {
                rows.push(price_row(
                    tier,
                    Some(&rule.display_schedule()),
                    rule.multiplier,
                )?);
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
            source_version: source.version.clone(),
            effective_from: source.effective_from,
            effective_until: source.effective_until,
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
        if let Err(reason) = validate_pricing_usage(charged, physical) {
            return CostAssessment::unknown(reason);
        }
        match self.resolve(
            physical,
            ctx.started_at,
            ctx.service_tier.as_deref(),
            source,
        ) {
            Ok(band) => band.assess(charged, ctx, evidence),
            Err(reason) => CostAssessment::unknown(reason),
        }
    }

    pub fn currency(&self) -> Option<&Currency> {
        match self {
            Self::Rates { currency, .. } => Some(currency),
            Self::Unknown => None,
        }
    }

    pub(super) fn resolve<'a>(
        &'a self,
        physical: &UsageReport,
        at: i64,
        service_tier: Option<&str>,
        source: &'a TariffSource,
    ) -> Result<ResolvedBand<'a>, CostUnknownReason> {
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
        if source.reference.trim().is_empty()
            || !valid_effective_period(source.effective_from, source.effective_until)
            || !effective_at(at, source.effective_from, source.effective_until)
        {
            return Err(CostUnknownReason::MissingPrice);
        }
        if source
            .service_tier
            .as_ref()
            .is_some_and(|scope| service_tier != Some(scope.as_str()))
        {
            return Err(CostUnknownReason::UnsupportedServiceTier);
        }
        let mut service_tiers = tiers
            .iter()
            .filter(|tier| tier.service_tier.as_deref() == service_tier)
            .peekable();
        if service_tiers.peek().is_none() {
            return Err(CostUnknownReason::UnsupportedServiceTier);
        }
        let mut matched = None;
        let mut needs_usage = false;
        for tier in service_tiers {
            match tier.usage_match(physical) {
                UsageMatch::Excluded => {}
                UsageMatch::NeedsUsage => needs_usage = true,
                // Table validation guarantees there are no overlapping bands.
                UsageMatch::Matches => matched = Some(tier),
            }
        }
        if needs_usage {
            return Err(CostUnknownReason::MissingUsage);
        }
        let tier = matched.ok_or(CostUnknownReason::MissingPrice)?;
        let schedule = weekly_adjustment.as_ref();
        let multiplier = schedule.map_or(Ok(Decimal::ONE), |rule| rule.multiplier_at(at))?;
        Ok(ResolvedBand {
            currency,
            source,
            requires_cache_write_usage: false,
            tier,
            schedule,
            multiplier,
            at,
        })
    }
}

pub(super) fn validate_pricing_usage(
    charged: &UsageReport,
    physical: &UsageReport,
) -> Result<(), CostUnknownReason> {
    validate_usage(charged)?;
    if !std::ptr::eq(charged, physical)
        && super::usage::analyze(physical).status == UsageStatus::Invalid
    {
        return Err(CostUnknownReason::InvalidUsage);
    }
    Ok(())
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
    requires_cache_write_usage: bool,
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
    if !write_known && (requires_cache_write_usage || tier.cache_write_per_mtok.is_some()) {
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

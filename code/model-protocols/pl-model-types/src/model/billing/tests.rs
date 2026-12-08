use super::*;
use crate::model::{CostBreakdown, Decimal, TokenPriceTier, parse_decimal};

fn dec(text: &str) -> Decimal {
    parse_decimal(text).unwrap()
}

fn report(input: u64, output: u64) -> UsageReport {
    UsageReport {
        input_tokens: Some(input),
        output_tokens: Some(output),
        ..Default::default()
    }
}

fn rates(currency: &str, input: &str, output: &str) -> ModelPricing {
    ModelPricing::rates(
        Currency::new(currency).unwrap(),
        vec![TokenPriceTier::flat(dec(input), dec(output), None, None)],
    )
}

fn source(kind: TariffSourceKind, reference: &str) -> TariffSource {
    TariffSource {
        kind,
        reference: reference.into(),
        verified_at: 42,
        service_tier: None,
        version: None,
        effective_from: None,
        effective_until: None,
    }
}

fn context(pricing: ModelPricing, billing_policy: BillingPolicy) -> BillingContext {
    let identity = CanonicalModelId::new("official", "shared-name").unwrap();
    BillingContext {
        account_id: AccountId::new("account").unwrap(),
        account_model_id: None,
        model_identity: identity.clone(),
        started_at: 0,
        service_tier: None,
        standard_tariffs: vec![StandardTariff {
            reference_only: false,
            requires_cache_write_usage: false,
            model_identity: identity,
            pricing,
            source: source(
                TariffSourceKind::Official,
                "https://official.example/pricing",
            ),
        }],
        billing_policy,
    }
}

fn metered(tariff: AccountTariff) -> BillingPolicy {
    BillingPolicy::Metered { tariff }
}

fn subscription(overage: OveragePolicy) -> BillingPolicy {
    BillingPolicy::Subscription { overage }
}

fn custom(pricing: ModelPricing) -> AccountTariff {
    AccountTariff::Custom(Box::new(AccountTariffDefinition {
        pricing,
        source: source(
            TariffSourceKind::AccountConfiguration,
            "configured contract",
        ),
    }))
}

fn known(currency: &str, amount: &str, evidence: CostEvidence) -> CostValue {
    CostValue::Known {
        amount: Money {
            currency: Currency::new(currency).unwrap(),
            amount: dec(amount),
        },
        evidence,
    }
}

fn free(reason: ZeroCostReason) -> CostValue {
    CostValue::Zero {
        currency: None,
        reason,
        evidence: CostEvidence::BillingPolicy,
    }
}

fn unknown(reason: CostUnknownReason) -> CostValue {
    CostValue::Unknown { reason }
}

#[test]
fn same_usage_has_invariant_standard_assessment_across_account_policies() {
    use CostEvidence::{AccountTariff as AccountEstimate, OfficialTariff};
    use CostUnknownReason::*;
    use ZeroCostReason::*;
    let mut ctx = context(rates("USD", "4", "6"), BillingPolicy::Unknown);
    let usage = report(1_000_000, 1_000_000);
    let reference = account_usage(usage.clone(), &ctx, &ChargeEvidence::None)
        .costs
        .standard;
    assert_eq!(reference.value, known("USD", "10", OfficialTariff));
    assert_eq!(reference.breakdown.as_ref().unwrap().total, dec("10"));

    for (kind, policy, expected_actual) in [
        (
            BillingKind::Metered,
            metered(AccountTariff::Standard),
            known("USD", "10", AccountEstimate),
        ),
        (
            BillingKind::Subscription,
            subscription(OveragePolicy::Included),
            free(SubscriptionIncluded),
        ),
        (
            BillingKind::NoCharge,
            BillingPolicy::NoCharge,
            free(NoCharge),
        ),
        (
            BillingKind::Metered,
            metered(custom(rates("USD", "2", "3"))),
            known("USD", "5", AccountEstimate),
        ),
        (
            BillingKind::Unknown,
            BillingPolicy::Unknown,
            unknown(UnknownBillingPolicy),
        ),
    ] {
        ctx.billing_policy = policy;
        let accounting = account_usage(usage.clone(), &ctx, &ChargeEvidence::None);
        assert_eq!(ctx.billing_policy.billing_kind(), kind);
        assert_eq!(accounting.usage, usage);
        assert_eq!(accounting.request_started_at, Some(0));
        assert_eq!(accounting.costs.standard, reference);
        assert_eq!(accounting.costs.actual.value, expected_actual);
    }
}

#[test]
fn missing_data_and_the_different_meanings_of_zero_remain_distinct() {
    use CostUnknownReason::*;
    use ZeroCostReason::*;
    let mut ctx = context(rates("USD", "4", "6"), BillingPolicy::NoCharge);
    ctx.standard_tariffs = Vec::new();
    let usage = report(1_000_000, 1_000_000);
    let run = |usage, ctx: &BillingContext| account_usage(usage, ctx, &ChargeEvidence::None).costs;
    let both = run(usage.clone(), &ctx);
    assert_eq!(both.standard, CostAssessment::unknown(MissingPrice));
    assert_eq!(both.actual.value, free(NoCharge));
    assert_eq!(both.actual.tariff_snapshot, None);
    assert_eq!(both.actual.breakdown, None);

    ctx.billing_policy = metered(custom(rates("CNY", "2", "3")));
    let both = run(usage.clone(), &ctx);
    assert_eq!(both.standard.value, unknown(MissingPrice));
    assert_eq!(
        both.actual.value,
        known("CNY", "5", CostEvidence::AccountTariff)
    );
    assert_eq!(
        both.actual.tariff_snapshot.unwrap().source().reference,
        "configured contract"
    );

    ctx.standard_tariffs = context(rates("USD", "0", "0"), BillingPolicy::Unknown).standard_tariffs;
    ctx.billing_policy = subscription(OveragePolicy::Included);
    let both = run(UsageReport::default(), &ctx);
    assert_eq!(both.standard.value, unknown(MissingUsage));
    assert_eq!(both.actual.value, free(SubscriptionIncluded));

    let both = run(usage, &ctx);
    let usd = Currency::new("USD").unwrap();
    assert_eq!(
        both.standard.value,
        CostValue::Zero {
            currency: Some(usd.clone()),
            reason: ZeroRate,
            evidence: CostEvidence::OfficialTariff,
        }
    );
    assert_eq!(
        run(report(0, 0), &ctx).standard.value,
        CostValue::Zero {
            currency: Some(usd),
            reason: NoBillableUsage,
            evidence: CostEvidence::OfficialTariff,
        }
    );
}

#[test]
fn confirmed_charge_and_quota_evidence_do_not_change_standard_cost() {
    use CostUnknownReason::*;
    let mut ctx = context(rates("USD", "4", "6"), BillingPolicy::Unknown);
    let usage = report(1_000_000, 1_000_000);
    let run = |ctx: &BillingContext, evidence| account_usage(usage.clone(), ctx, &evidence).costs;
    let confirmed = |amount| {
        ChargeEvidence::ProviderConfirmed(Money {
            currency: Currency::new("CNY").unwrap(),
            amount: dec(amount),
        })
    };
    let standard = run(&ctx, ChargeEvidence::None).standard;
    for (evidence, expected) in [
        (
            ChargeEvidence::FreeQuotaConfirmed,
            free(ZeroCostReason::FreeQuota),
        ),
        (
            confirmed("1.2345678901235"),
            known("CNY", "1.234567890124", CostEvidence::ProviderConfirmed),
        ),
        (
            confirmed("0"),
            CostValue::Zero {
                currency: Some(Currency::new("CNY").unwrap()),
                reason: ZeroCostReason::NoCharge,
                evidence: CostEvidence::ProviderConfirmed,
            },
        ),
        (confirmed("-1"), unknown(AmbiguousProviderReport)),
        (
            ChargeEvidence::AmbiguousProviderReport,
            unknown(AmbiguousProviderReport),
        ),
    ] {
        let costs = run(&ctx, evidence);
        assert_eq!(costs.standard, standard);
        assert_eq!(costs.actual.value, expected);
        assert!(costs.actual.tariff_snapshot.is_none());
    }
    ctx.billing_policy = BillingPolicy::NoCharge;
    assert_eq!(
        run(&ctx, confirmed("1")).actual.value,
        known("CNY", "1", CostEvidence::ProviderConfirmed)
    );

    let costs = account_usage(UsageReport::default(), &ctx, &confirmed("1")).costs;
    assert_eq!(costs.standard.value, unknown(MissingUsage));
    assert_eq!(
        costs.actual.value,
        known("CNY", "1", CostEvidence::ProviderConfirmed)
    );
}

#[test]
fn subscription_uses_confirmed_overage_quantity_but_full_request_price_band() {
    use CostUnknownReason::*;
    let pricing = ModelPricing::rates(
        Currency::new("USD").unwrap(),
        vec![
            TokenPriceTier {
                input_until: Some(1_000_000),
                ..TokenPriceTier::flat(dec("2"), Decimal::ZERO, None, None)
            },
            TokenPriceTier {
                input_from: 1_000_000,
                ..TokenPriceTier::flat(dec("10"), Decimal::ZERO, None, None)
            },
        ],
    );
    let usage = report(1_000_000, 0);
    let overage = ChargeEvidence::VerifiedOverageUsage(report(200_000, 0));
    let mut ctx = context(pricing.clone(), subscription(OveragePolicy::Unknown));
    let evaluate = |ctx: &BillingContext, evidence: &ChargeEvidence| {
        account_usage(usage.clone(), ctx, evidence).costs
    };
    assert_eq!(
        evaluate(&ctx, &overage).actual.value,
        unknown(UnknownQuotaConsumption)
    );

    for tariff in [AccountTariff::Standard, custom(pricing)] {
        ctx.billing_policy = subscription(OveragePolicy::Metered(tariff));
        assert_eq!(
            evaluate(&ctx, &ChargeEvidence::None).actual.value,
            unknown(UnknownQuotaConsumption)
        );
        assert_eq!(
            evaluate(&ctx, &overage).standard.value,
            known("USD", "10", CostEvidence::OfficialTariff)
        );
        let actual = evaluate(&ctx, &overage).actual;
        assert_eq!(actual.value, known("USD", "2", CostEvidence::AccountTariff));
        assert_eq!(actual.tariff_snapshot.unwrap().tier().input_from, 1_000_000);
        assert_eq!(
            evaluate(
                &ctx,
                &ChargeEvidence::VerifiedOverageUsage(report(1_000_001, 0))
            )
            .actual
            .value,
            unknown(InvalidUsage),
        );
        let missing_physical_length = account_usage(UsageReport::default(), &ctx, &overage).costs;
        assert_eq!(missing_physical_length.actual.value, unknown(MissingUsage));
    }

    ctx.billing_policy = subscription(OveragePolicy::Metered(custom(rates("USD", "10", "0"))));
    assert_eq!(
        account_usage(UsageReport::default(), &ctx, &overage)
            .costs
            .actual
            .value,
        known("USD", "2", CostEvidence::AccountTariff),
    );
    let physical = UsageReport {
        cache_read_tokens: Some(9),
        cache_write_tokens: Some(0),
        ..report(10, 0)
    };
    let inconsistent = UsageReport {
        cache_read_tokens: Some(0),
        cache_write_tokens: Some(0),
        ..report(2, 0)
    };
    assert_eq!(
        account_usage(
            physical,
            &ctx,
            &ChargeEvidence::VerifiedOverageUsage(inconsistent)
        )
        .costs
        .actual
        .value,
        unknown(InvalidUsage),
    );
}

#[test]
fn exact_canonical_identity_and_official_provenance_are_required_for_standard() {
    use CostUnknownReason::*;
    let mut ctx = context(
        rates("USD", "4", "6"),
        metered(custom(rates("CNY", "2", "3"))),
    );
    let evaluate = |ctx: &BillingContext| {
        account_usage(report(1_000_000, 1_000_000), ctx, &ChargeEvidence::None).costs
    };
    // A wire/request alias has no effect once a trusted resolver has returned the canonical ID.
    ctx.account_model_id = Some(ModelCatalogId::new("wire-alias").unwrap());
    assert_eq!(
        evaluate(&ctx).standard.value,
        known("USD", "10", CostEvidence::OfficialTariff)
    );
    let canonical = ctx.model_identity.clone();
    for (provider, model) in [
        ("third-party", "shared-name"),
        ("official", "wire-alias"),
        ("official", "actual-different-model"),
    ] {
        ctx.model_identity = CanonicalModelId::new(provider, model).unwrap();
        let costs = evaluate(&ctx);
        assert_eq!(costs.standard.value, unknown(UnknownModel));
        assert_eq!(
            costs.actual.value,
            known("CNY", "5", CostEvidence::AccountTariff)
        );
    }

    ctx.model_identity = canonical;
    ctx.standard_tariffs.first_mut().unwrap().source.kind = TariffSourceKind::ProviderDiscovery;
    assert_eq!(evaluate(&ctx).standard.value, unknown(MissingPrice));
    ctx.standard_tariffs.first_mut().unwrap().source = source(TariffSourceKind::Official, " ");
    assert_eq!(evaluate(&ctx).standard.value, unknown(MissingPrice));
    assert!(
        serde_json::from_value::<CanonicalModelId>(serde_json::json!({
            "providerId": "", "modelId": "model"
        }))
        .is_err()
    );
}

#[test]
fn price_bands_are_half_open_on_both_axes_and_do_not_fallback_across_service_tiers() {
    let flat = |price| TokenPriceTier::flat(dec(price), dec(price), None, None);
    let pricing = ModelPricing::rates(
        Currency::new("USD").unwrap(),
        vec![
            TokenPriceTier {
                input_until: Some(10),
                output_until: Some(20),
                ..flat("1000000")
            },
            TokenPriceTier {
                input_from: 10,
                output_until: Some(20),
                ..flat("2000000")
            },
            TokenPriceTier {
                output_from: 20,
                ..flat("3000000")
            },
            flat("4000000").with_service_tier("priority"),
        ],
    );
    let mut ctx = context(pricing, metered(AccountTariff::Standard));
    for (input, output, service_tier, expected) in [
        (
            9,
            19,
            None,
            known("USD", "28", CostEvidence::OfficialTariff),
        ),
        (
            10,
            19,
            None,
            known("USD", "58", CostEvidence::OfficialTariff),
        ),
        (
            9,
            20,
            None,
            known("USD", "87", CostEvidence::OfficialTariff),
        ),
        (
            10,
            20,
            None,
            known("USD", "90", CostEvidence::OfficialTariff),
        ),
        (
            10,
            20,
            Some("priority"),
            known("USD", "120", CostEvidence::OfficialTariff),
        ),
        (
            10,
            20,
            Some("auto"),
            unknown(CostUnknownReason::UnsupportedServiceTier),
        ),
    ] {
        ctx.service_tier = service_tier.map(str::to_owned);
        let costs = account_usage(report(input, output), &ctx, &ChargeEvidence::None).costs;
        assert_eq!(
            costs.standard.value, expected,
            "{input}/{output}/{service_tier:?}"
        );
        if let Some(snapshot) = costs.standard.tariff_snapshot {
            assert_eq!(snapshot.service_tier(), service_tier);
        }
    }

    ctx.service_tier = None;
    ctx.standard_tariffs
        .first_mut()
        .unwrap()
        .source
        .service_tier = Some("priority".into());
    let costs = account_usage(report(10, 20), &ctx, &ChargeEvidence::None).costs;
    assert_eq!(
        costs.standard.value,
        unknown(CostUnknownReason::UnsupportedServiceTier)
    );
}

#[test]
fn cache_categories_are_subsets_and_counterfactual_savings_never_change_total() {
    let price = |rate| TokenPriceTier::flat(dec("10"), dec("20"), Some(dec("2")), Some(dec(rate)));
    let usage = UsageReport {
        input_tokens: Some(1_000_000),
        output_tokens: Some(100_000),
        cache_read_tokens: Some(200_000),
        cache_write_tokens: Some(100_000),
        reasoning_tokens: Some(40_000),
        total_tokens: Some(1_100_000),
    };
    for (write_rate, write_charge, savings, total) in
        [("20", "2", "0.6", "11.4"), ("40", "4", "-1.4", "13.4")]
    {
        let pricing = ModelPricing::rates(Currency::new("USD").unwrap(), vec![price(write_rate)]);
        let ctx = context(pricing, BillingPolicy::NoCharge);
        let costs = account_usage(usage.clone(), &ctx, &ChargeEvidence::None).costs;
        assert_eq!(
            costs.standard.breakdown.unwrap(),
            CostBreakdown {
                input: Some(dec("7")),
                output: dec("2"),
                cache_read: Some(dec("0.4")),
                cache_write: Some(dec(write_charge)),
                total: dec(total),
                cache_savings: Some(dec(savings)),
            }
        );
        assert_eq!(
            costs.standard.value,
            known("USD", total, CostEvidence::OfficialTariff)
        );
    }

    let pricing = ModelPricing::rates(Currency::new("USD").unwrap(), vec![price("20")]);
    let ctx = context(pricing, metered(AccountTariff::Standard));
    for (bad, reason) in [
        (
            UsageReport {
                cache_read_tokens: None,
                ..usage.clone()
            },
            CostUnknownReason::MissingCacheUsage,
        ),
        (
            UsageReport {
                cache_write_tokens: None,
                ..usage.clone()
            },
            CostUnknownReason::MissingCacheUsage,
        ),
        (
            UsageReport {
                cache_read_tokens: Some(950_000),
                ..usage.clone()
            },
            CostUnknownReason::InvalidUsage,
        ),
        (
            UsageReport {
                reasoning_tokens: Some(100_001),
                ..usage.clone()
            },
            CostUnknownReason::InvalidUsage,
        ),
        (
            UsageReport {
                total_tokens: Some(1_200_000),
                ..usage.clone()
            },
            CostUnknownReason::InvalidUsage,
        ),
    ] {
        let costs = account_usage(bad, &ctx, &ChargeEvidence::None).costs;
        assert_eq!(costs.standard.value, unknown(reason));
        assert_eq!(costs.actual.value, unknown(reason));
        assert!(costs.actual.breakdown.is_none());
    }

    let ctx = context(rates("USD", "10", "20"), BillingPolicy::NoCharge);
    let costs = account_usage(usage, &ctx, &ChargeEvidence::None).costs;
    assert_eq!(
        costs.standard.value,
        unknown(CostUnknownReason::MissingPrice)
    );
    let costs = account_usage(report(1_000_000, 0), &ctx, &ChargeEvidence::None).costs;
    let split = costs.standard.breakdown.unwrap();
    assert_eq!(split.total, dec("10"));
    assert_eq!(
        (
            split.input,
            split.cache_read,
            split.cache_write,
            split.cache_savings
        ),
        (None, None, None, None)
    );
}

#[test]
fn published_deepseek_flash_fixture_uses_frozen_local_weekday_and_window_edges() {
    use crate::model::{DailyPriceWindow, WeeklyPriceAdjustment};
    // Repository DeepSeek Flash fixture: CNY 1 input, 4 output, 0.02 hit; weekday peak x2.
    let schedule = WeeklyPriceAdjustment {
        utc_offset_minutes: 480,
        time_zone: None,
        effective_from: None,
        effective_until: None,
        excluded_dates: vec![],
        weekdays: vec![1, 2, 3, 4, 5],
        windows: vec![
            DailyPriceWindow {
                start_minute: 540,
                end_minute: 720,
            },
            DailyPriceWindow {
                start_minute: 840,
                end_minute: 1080,
            },
        ],
        multiplier: dec("2"),
    };
    let pricing = ModelPricing::rates(
        Currency::new("CNY").unwrap(),
        vec![TokenPriceTier::flat(
            dec("1"),
            dec("4"),
            Some(dec("0.02")),
            None,
        )],
    )
    .with_weekly_adjustment(schedule.clone());
    let mut ctx = context(pricing, metered(AccountTariff::Standard));
    let usage = UsageReport {
        cache_read_tokens: Some(500_000),
        ..report(1_000_000, 100_000)
    };
    const MONDAY_UTC: i64 = -3 * 86_400;
    for (unix_time, total, savings, multiplier) in [
        (MONDAY_UTC - 86_400 + 3_600, "0.91", "0.49", "1"), // Sunday
        (MONDAY_UTC + 3_599, "0.91", "0.49", "1"),          // Monday 08:59:59 local
        (MONDAY_UTC + 3_600, "1.82", "0.98", "2"),
        (MONDAY_UTC + 14_399, "1.82", "0.98", "2"),
        (MONDAY_UTC + 14_400, "0.91", "0.49", "1"), // 12:00:00 local
        (MONDAY_UTC + 21_600, "1.82", "0.98", "2"),
        (MONDAY_UTC + 36_000, "0.91", "0.49", "1"), // 18:00:00 local
    ] {
        ctx.started_at = unix_time;
        let accounting = account_usage(usage.clone(), &ctx, &ChargeEvidence::None);
        assert_eq!(accounting.request_started_at, Some(unix_time));
        let costs = accounting.costs;
        assert_eq!(
            costs.standard.value,
            unknown(CostUnknownReason::MissingPrice)
        );
        assert_eq!(
            costs.actual.value,
            known("CNY", total, CostEvidence::AccountTariff)
        );
        assert_eq!(
            costs.actual.breakdown.unwrap().cache_savings,
            Some(dec(savings))
        );
        let snapshot = costs.actual.tariff_snapshot.unwrap();
        assert_eq!(snapshot.multiplier(), dec(multiplier));
        assert_eq!(snapshot.weekly_adjustment(), Some(&schedule));
    }
    let tariff = ctx.standard_tariffs.into_iter().next().unwrap();
    let display = tariff
        .pricing
        .catalog_pricing(&tariff.source)
        .unwrap()
        .unwrap();
    let display = serde_json::to_value(display).unwrap();
    assert_eq!(display["currency"], "CNY");
    assert_eq!(display["tiers"][0]["cacheReadPerMtok"], "0.02");
    assert_eq!(display["tiers"][1]["cacheReadPerMtok"], "0.04");
}

#[test]
fn published_gemini_hydrogen_fixture_matches_cached_and_uncached_calls() {
    let pricing = ModelPricing::rates(
        Currency::new("USD").unwrap(),
        vec![TokenPriceTier::flat(
            dec("1.50"),
            dec("7.50"),
            Some(dec("0.075")),
            None,
        )],
    );
    let ctx = context(pricing, metered(AccountTariff::Standard));
    for (input, output, reasoning, read, total, savings) in [
        (1_000, 500, 300, 0, "0.00525", "0"),
        (10_000, 200, 100, 6_000, "0.00795", "0.00855"),
    ] {
        let usage = UsageReport {
            cache_read_tokens: Some(read),
            reasoning_tokens: Some(reasoning),
            total_tokens: Some(input + output),
            ..report(input, output)
        };
        let costs = account_usage(usage, &ctx, &ChargeEvidence::None).costs;
        assert_eq!(
            costs.standard.value,
            known("USD", total, CostEvidence::OfficialTariff)
        );
        assert_eq!(
            costs.standard.breakdown.unwrap().cache_savings,
            Some(dec(savings))
        );
    }
}

#[test]
fn snapshot_identity_tracks_complete_frozen_content_and_provenance() {
    let mut ctx = context(
        rates("USD", "4.0000", "6"),
        metered(AccountTariff::Standard),
    );
    let evaluate =
        |ctx: &BillingContext| account_usage(report(100, 10), ctx, &ChargeEvidence::None).costs;
    let costs = evaluate(&ctx);
    assert_eq!(costs.standard.tariff_snapshot, costs.actual.tariff_snapshot);
    let snapshot = costs.standard.tariff_snapshot.unwrap();
    let id = snapshot.snapshot_id().unwrap();
    assert!(id.starts_with("sha256:"));
    assert_eq!(id.len(), 71);
    let wire = serde_json::to_value(&snapshot).unwrap();
    assert_eq!(wire["tier"]["inputPerMtok"], "4");
    assert_eq!(wire["multiplier"], "1");
    let reloaded: TariffSnapshot = serde_json::from_value(wire).unwrap();
    assert_eq!(snapshot, reloaded);
    assert_eq!(id, reloaded.snapshot_id().unwrap());
    assert_eq!(snapshot.model_identity(), &ctx.model_identity);
    assert_eq!(snapshot.currency().as_str(), "USD");
    assert_eq!(
        snapshot.source(),
        &ctx.standard_tariffs.first().unwrap().source
    );

    let select = |ctx: &BillingContext| {
        evaluate(ctx)
            .standard
            .tariff_snapshot
            .unwrap()
            .snapshot_id()
            .unwrap()
    };
    assert_eq!(select(&ctx), id, "identical frozen content is stable");
    let mut other_account = ctx.clone();
    other_account.account_id = AccountId::new("other-account").unwrap();
    assert_eq!(
        select(&other_account),
        id,
        "unpersisted account metadata is not part of the snapshot"
    );

    // The attempt start time is persisted as resolved_at, so it changes snapshot content.
    ctx.started_at = 42;
    let time_change = select(&ctx);
    assert_ne!(time_change, id);
    assert_eq!(
        select(&ctx),
        time_change,
        "identical frozen content is stable"
    );
    ctx.standard_tariffs.first_mut().unwrap().source.version = Some("v2".into());
    let version_change = select(&ctx);
    assert_ne!(version_change, time_change);
    ctx.standard_tariffs.first_mut().unwrap().pricing = rates("USD", "5", "6");
    assert_ne!(select(&ctx), version_change);
    assert_eq!(snapshot.snapshot_id().unwrap(), id);
}

#[test]
fn rejects_invalid_declarative_tables_and_uncovered_bands() {
    use crate::model::{DailyPriceWindow, PricingError, WeeklyPriceAdjustment};
    use PricingError::*;
    let table = |tiers| ModelPricing::rates(Currency::new("USD").unwrap(), tiers);
    let flat = TokenPriceTier::flat(dec("1"), dec("1"), None, None);
    let gap = TokenPriceTier {
        input_from: 2,
        ..flat.clone()
    };
    let schedule = WeeklyPriceAdjustment {
        utc_offset_minutes: 0,
        time_zone: None,
        effective_from: None,
        effective_until: None,
        excluded_dates: vec![],
        weekdays: vec![4],
        windows: vec![DailyPriceWindow {
            start_minute: 10,
            end_minute: 20,
        }],
        multiplier: Decimal::ONE,
    };
    for (pricing, error) in [
        (table(vec![]), EmptyTable),
        (
            table(vec![TokenPriceTier {
                cache_write_per_mtok: Some(dec("-1")),
                ..flat.clone()
            }]),
            InvalidRate,
        ),
        (
            table(vec![TokenPriceTier {
                input_until: Some(0),
                ..flat.clone()
            }]),
            InvalidInterval,
        ),
        (table(vec![flat.clone(), gap.clone()]), OverlappingTiers),
        (
            table(vec![flat.clone().with_service_tier(" ")]),
            InvalidServiceTier,
        ),
        (
            table(vec![flat.clone()]).with_weekly_adjustment(WeeklyPriceAdjustment {
                windows: vec![
                    DailyPriceWindow {
                        start_minute: 36,
                        end_minute: 37,
                    },
                    DailyPriceWindow {
                        start_minute: 34,
                        end_minute: 38,
                    },
                ],
                ..schedule.clone()
            }),
            InvalidSchedule,
        ),
        (
            table(vec![flat.clone()]).with_weekly_adjustment(WeeklyPriceAdjustment {
                multiplier: Decimal::ZERO,
                ..schedule
            }),
            InvalidSchedule,
        ),
    ] {
        assert_eq!(pricing.validate(), Err(error));
        let ctx = context(pricing, BillingPolicy::NoCharge);
        assert_eq!(
            account_usage(report(1, 1), &ctx, &ChargeEvidence::None)
                .costs
                .standard
                .value,
            unknown(CostUnknownReason::MissingPrice)
        );
    }

    let pricing = table(vec![gap]);
    assert_eq!(pricing.validate(), Ok(()));
    let ctx = context(pricing, BillingPolicy::NoCharge);
    assert_eq!(
        account_usage(report(1, 1), &ctx, &ChargeEvidence::None)
            .costs
            .standard
            .value,
        unknown(CostUnknownReason::MissingPrice)
    );

    let mut wire = serde_json::to_value(flat).unwrap();
    assert_eq!(wire["inputPerMtok"], "1");
    wire.as_object_mut().unwrap().remove("inputPerMtok");
    assert!(serde_json::from_value::<TokenPriceTier>(wire).is_err());
}

#[test]
fn rounds_the_total_once_and_preserves_positive_estimates_below_resolution() {
    for (rate, expected) in [
        ("0.0000005", "0"),
        ("0.0000015", "0.000000000002"),
        ("0.0000025", "0.000000000002"),
        ("0.000002500001", "0.000000000003"),
    ] {
        let ctx = context(rates("USD", rate, "0"), BillingPolicy::NoCharge);
        let assessment = account_usage(report(1, 0), &ctx, &ChargeEvidence::None)
            .costs
            .standard;
        assert_eq!(
            assessment.value,
            known("USD", expected, CostEvidence::OfficialTariff)
        );
        assert_eq!(assessment.breakdown.unwrap().total, dec(expected));
    }

    let ctx = context(
        rates("USD", "0.0000005", "0.0000005"),
        BillingPolicy::NoCharge,
    );
    let assessment = account_usage(report(1, 1), &ctx, &ChargeEvidence::None)
        .costs
        .standard;
    assert_eq!(
        assessment.value,
        known("USD", "0.000000000001", CostEvidence::OfficialTariff)
    );
    assert_eq!(assessment.breakdown.unwrap().output, dec("0.0000000000005"));
}

#[test]
fn exact_small_costs_aggregate_without_binary_drift_or_per_addition_rounding() {
    let ctx = context(
        rates("USD", "0.012345", "0"),
        metered(AccountTariff::Standard),
    );
    let assessment = account_usage(report(1, 0), &ctx, &ChargeEvidence::None)
        .costs
        .actual;
    let CostValue::Known { amount, .. } = assessment.value else {
        panic!("expected known actual estimate");
    };
    assert_eq!(amount.amount, dec("0.000000012345"));
    let sum = (0..100_000).try_fold(Decimal::ZERO, |sum, _| {
        crate::model::checked_add_decimal(sum, amount.amount)
    });
    assert_eq!(sum, Some(dec("0.0012345")));
}

#[test]
fn overflow_and_unrepresentable_intermediates_are_never_silently_rounded() {
    let max = "79228162514264337593543950335";
    for (input, output, input_rate, output_rate) in [
        (1_000_001, 0, max, "0"),                      // product exceeds range
        (1_000_000, 1, max, "1"), // adding 0.000001 must not report an unchanged total
        (1, 0, "0.0000000000000000000000000001", "0"), // exact product needs scale 34
    ] {
        let ctx = context(
            rates("USD", input_rate, output_rate),
            metered(AccountTariff::Standard),
        );
        let costs = account_usage(report(input, output), &ctx, &ChargeEvidence::None).costs;
        assert_eq!(
            costs.standard.value,
            unknown(CostUnknownReason::ArithmeticOverflow)
        );
        assert_eq!(
            costs.actual.value,
            unknown(CostUnknownReason::ArithmeticOverflow)
        );
        assert!(costs.standard.tariff_snapshot.is_some());
        assert_eq!(costs.standard.breakdown, None);
    }
    let ctx = context(rates("USD", max, "0"), BillingPolicy::NoCharge);
    assert_eq!(
        account_usage(report(1_000_000, 0), &ctx, &ChargeEvidence::None)
            .costs
            .standard
            .value,
        known("USD", max, CostEvidence::OfficialTariff), // factor cancellation makes it exact
    );
}

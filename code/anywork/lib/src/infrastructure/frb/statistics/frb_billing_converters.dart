import 'dart:typed_data';

import 'package:anywork_client/statistics.dart';
import 'package:flutter_rust_bridge/flutter_rust_bridge_for_generated.dart'
    show PlatformInt64Util;

import '../../../rust/api/studio/types/billing.dart' as frb;
import '../../../rust/api/studio/types/cost.dart' as frb;
import '../../../rust/api/studio/types/presentation.dart' as frb;

CostSummary costSummaryFromFrb(frb.BridgeCostSummary v) => CostSummary(
  standard: costTotalsFromFrb(v.standard),
  actual: costTotalsFromFrb(v.actual),
);

CostTotals costTotalsFromFrb(frb.BridgeCostTotals v) => CostTotals(
  completeness: CostCompleteness.values.byName(v.completeness.name),
  amounts: [
    for (final a in v.amounts)
      CurrencyTotal(
        currency: a.currency,
        knownAmount: a.knownAmount,
        estimatedAmount: a.estimatedAmount,
        confirmedAmount: a.confirmedAmount,
      ),
  ],
  coverage: CostCoverage(
    knownNonzeroRecords: v.coverage.knownNonzeroRecords.toInt(),
    zeroCostRecords: v.coverage.zeroCostRecords.toInt(),
    unknownRecords: v.coverage.unknownRecords.toInt(),
    nativeAttempts: _recordCoverage(v.coverage.nativeAttempts),
    acpPrompts: _recordCoverage(v.coverage.acpPrompts),
    hasUnresolvedReports: v.coverage.hasUnresolvedReports,
    sessionReports: [
      for (final s in v.coverage.sessionReports)
        AcpCostScopeCoverage(
          session: _remoteSession(s.session),
          currency: s.currency,
          kind: ReportedCostKind.values.byName(s.kind.name),
          coveredScope: _interval(s.coveredScope),
          unresolvedScope: [
            for (final g in s.unresolvedScope) AcpCostGap.values.byName(g.name),
          ],
          estimatedReports: s.estimatedReports.toInt(),
          confirmedReports: s.confirmedReports.toInt(),
        ),
    ],
    arithmeticGap: v.coverage.arithmeticGap,
    recordConflict: v.coverage.recordConflict,
  ),
);

CostRecordCoverage _recordCoverage(frb.BridgeCostRecordCoverage v) =>
    CostRecordCoverage(
      knownNonzeroRecords: v.knownNonzeroRecords.toInt(),
      zeroCostRecords: v.zeroCostRecords.toInt(),
      unknownRecords: v.unknownRecords.toInt(),
      estimatedRecords: v.estimatedRecords.toInt(),
      confirmedRecords: v.confirmedRecords.toInt(),
      coveredBySessionReport: v.coveredBySessionReport.toInt(),
    );

AcpRemoteSession _remoteSession(frb.BridgeAcpCostRemoteSession v) =>
    AcpRemoteSession(
      accountId: v.accountId,
      externalSessionId: v.externalSessionId,
    );
AcpCostInterval? _interval(frb.BridgeAcpCostInterval? v) => v == null
    ? null
    : AcpCostInterval(start: v.start.toInt(), end: v.end.toInt());
AcpPromptCostScope? acpPromptCostScopeFromFrb(
  frb.BridgeAcpPromptCostScope? v,
) => v == null
    ? null
    : AcpPromptCostScope(
        session: _remoteSession(v.session),
        interval: _interval(v.interval),
      );

Money _money(frb.BridgeMoney v) =>
    Money(currency: v.currency, amount: v.amount);
UsagePricingSummary usagePricingFromFrb(frb.BridgeUsagePricingSummary v) =>
    UsagePricingSummary(
      standard: _usageCost(v.standard),
      actual: _usageCost(v.actual),
    );
UsageCostSummary _usageCost(frb.BridgeUsageCostSummary v) => UsageCostSummary(
  incomplete: v.incomplete,
  knownCalls: v.knownCalls.toInt(),
  unknownCalls: v.unknownCalls.toInt(),
  zeroCalls: v.zeroCalls.toInt(),
  estimates: v.estimates.map(_money).toList(),
  confirmations: v.confirmations.map(_money).toList(),
  cacheSavings: v.cacheSavings.map(_money).toList(),
);

UsageCosts usageCostsFromFrb(frb.BridgeUsageCosts v) => UsageCosts(
  standard: _assessment(v.standard),
  actual: _assessment(v.actual),
);

CostEvidence _evidence(frb.BridgeCostEvidence v) =>
    CostEvidence.values.byName(v.name);

CostAssessment _assessment(frb.BridgeCostAssessment v) => CostAssessment(
  value: switch (v.value) {
    frb.BridgeCostValue_Known(:final amount, :final evidence) =>
      CostValue.known(_money(amount), _evidence(evidence)),
    frb.BridgeCostValue_Zero(:final currency, :final reason, :final evidence) =>
      CostValue.zero(
        ZeroCostReason.values.byName(reason.name),
        _evidence(evidence),
        currency: currency,
      ),
    frb.BridgeCostValue_Unknown(:final reason) => CostValue.unknown(
      CostUnknownReason.values.byName(reason.name),
    ),
  },
  breakdown: switch (v.breakdown) {
    final b? => CostBreakdown(
      input: b.input,
      output: b.output,
      cacheRead: b.cacheRead,
      cacheWrite: b.cacheWrite,
      total: b.total,
      cacheSavings: b.cacheSavings,
    ),
    null => null,
  },
  tariffSnapshot: switch (v.tariffSnapshot) {
    final t? => TariffSnapshot(
      modelIdentity: CanonicalModelId(
        providerId: t.providerId,
        modelId: t.modelId,
      ),
      currency: t.currency,
      serviceTier: t.serviceTier,
      source: _source(t.source),
      tier: _tier(t.tier),
      weeklyAdjustment: _weekly(t.weeklyAdjustment),
      multiplier: t.multiplier,
    ),
    null => null,
  },
);

TariffSource _source(frb.BridgeTariffSource v) => TariffSource(
  kind: TariffSourceKind.values.byName(v.kind.name),
  reference: v.reference,
  verifiedAt: v.verifiedAt.toInt(),
  serviceTier: v.serviceTier,
  version: v.version,
  effectiveFrom: v.effectiveFrom?.toInt(),
  effectiveUntil: v.effectiveUntil?.toInt(),
);
TokenPriceTier _tier(frb.BridgeTokenPriceTier v) => TokenPriceTier(
  serviceTier: v.serviceTier,
  inputFrom: v.inputFrom.toInt(),
  inputUntil: v.inputUntil?.toInt(),
  outputFrom: v.outputFrom.toInt(),
  outputUntil: v.outputUntil?.toInt(),
  inputPerMtok: v.inputPerMtok,
  outputPerMtok: v.outputPerMtok,
  cacheReadPerMtok: v.cacheReadPerMtok,
  cacheWritePerMtok: v.cacheWritePerMtok,
);
WeeklyPriceAdjustment? _weekly(frb.BridgeWeeklyPriceAdjustment? v) => v == null
    ? null
    : WeeklyPriceAdjustment(
        utcOffsetMinutes: v.utcOffsetMinutes,
        timeZone: v.timeZone,
        excludedDates: List.unmodifiable(v.excludedDates),
        effectiveFrom: v.effectiveFrom?.toInt(),
        effectiveUntil: v.effectiveUntil?.toInt(),
        weekdays: v.weekdays,
        windows: [
          for (final w in v.windows)
            DailyPriceWindow(
              startMinute: w.startMinute,
              endMinute: w.endMinute,
            ),
        ],
        multiplier: v.multiplier,
      );

BillingPolicy billingPolicyFromFrb(frb.BridgeBillingPolicy v) => switch (v) {
  frb.BridgeBillingPolicy_Metered(:final tariff) => BillingPolicy.metered(
    _tariff(tariff),
  ),
  frb.BridgeBillingPolicy_Subscription(:final overage) =>
    BillingPolicy.subscription(switch (overage) {
      frb.BridgeOveragePolicy_Included() => const OveragePolicy.included(),
      frb.BridgeOveragePolicy_Unknown() => const OveragePolicy.unknown(),
      frb.BridgeOveragePolicy_Metered(:final field0) => OveragePolicy.metered(
        _tariff(field0),
      ),
    }),
  frb.BridgeBillingPolicy_NoCharge() => const BillingPolicy.noCharge(),
  frb.BridgeBillingPolicy_Unknown() => const BillingPolicy.unknown(),
};

AccountTariff _tariff(frb.BridgeAccountTariff v) => switch (v) {
  frb.BridgeAccountTariff_Standard() => const AccountTariff.standard(),
  frb.BridgeAccountTariff_Unknown() => const AccountTariff.unknown(),
  frb.BridgeAccountTariff_Custom(:final field0) => AccountTariff.custom(
    AccountTariffDefinition(
      source: _source(field0.source),
      pricing: switch (field0.pricing) {
        frb.BridgeTariffRates_Unknown() => const ModelPricing.unknown(),
        frb.BridgeTariffRates_Rates(
          :final currency,
          :final tiers,
          :final weeklyAdjustment,
        ) =>
          ModelPricing.rates(
            currency,
            tiers.map(_tier),
            weeklyAdjustment: _weekly(weeklyAdjustment),
          ),
      },
    ),
  ),
};

frb.BridgeBillingPolicy billingPolicyToFrb(BillingPolicy v) => switch (v.kind) {
  BillingKind.metered => frb.BridgeBillingPolicy.metered(
    tariff: _tariffToFrb(v.tariff!),
  ),
  BillingKind.subscription => frb.BridgeBillingPolicy.subscription(
    overage: switch (v.overage!.kind) {
      OveragePolicyKind.included => const frb.BridgeOveragePolicy.included(),
      OveragePolicyKind.unknown => const frb.BridgeOveragePolicy.unknown(),
      OveragePolicyKind.metered => frb.BridgeOveragePolicy.metered(
        _tariffToFrb(v.overage!.value!),
      ),
    },
  ),
  BillingKind.noCharge => const frb.BridgeBillingPolicy.noCharge(),
  BillingKind.unknown => const frb.BridgeBillingPolicy.unknown(),
};

frb.BridgeAccountTariff _tariffToFrb(AccountTariff v) => switch (v.kind) {
  AccountTariffKind.standard => const frb.BridgeAccountTariff.standard(),
  AccountTariffKind.unknown => const frb.BridgeAccountTariff.unknown(),
  AccountTariffKind.custom => frb.BridgeAccountTariff.custom(
    _definition(v.value!),
  ),
};

frb.BridgeAccountTariffDefinition _definition(AccountTariffDefinition v) {
  final pricing = v.pricing;
  final source = v.source;
  return frb.BridgeAccountTariffDefinition(
    source: frb.BridgeTariffSource(
      kind: frb.BridgeTariffSourceKind.values.byName(source.kind.name),
      reference: source.reference,
      verifiedAt: PlatformInt64Util.from(source.verifiedAt),
      serviceTier: source.serviceTier,
      version: source.version,
      effectiveFrom: source.effectiveFrom == null
          ? null
          : PlatformInt64Util.from(source.effectiveFrom!),
      effectiveUntil: source.effectiveUntil == null
          ? null
          : PlatformInt64Util.from(source.effectiveUntil!),
    ),
    pricing: switch (pricing.kind) {
      ModelPricingKind.unknown => const frb.BridgeTariffRates.unknown(),
      ModelPricingKind.rates => frb.BridgeTariffRates.rates(
        currency: pricing.currency!,
        tiers: [
          for (final t in pricing.tiers)
            frb.BridgeTokenPriceTier(
              serviceTier: t.serviceTier,
              inputFrom: BigInt.from(t.inputFrom),
              inputUntil: t.inputUntil == null
                  ? null
                  : BigInt.from(t.inputUntil!),
              outputFrom: BigInt.from(t.outputFrom),
              outputUntil: t.outputUntil == null
                  ? null
                  : BigInt.from(t.outputUntil!),
              inputPerMtok: t.inputPerMtok,
              outputPerMtok: t.outputPerMtok,
              cacheReadPerMtok: t.cacheReadPerMtok,
              cacheWritePerMtok: t.cacheWritePerMtok,
            ),
        ],
        weeklyAdjustment: switch (pricing.weeklyAdjustment) {
          final w? => frb.BridgeWeeklyPriceAdjustment(
            utcOffsetMinutes: w.utcOffsetMinutes,
            timeZone: w.timeZone,
            excludedDates: w.excludedDates,
            effectiveFrom: w.effectiveFrom == null
                ? null
                : PlatformInt64Util.from(w.effectiveFrom!),
            effectiveUntil: w.effectiveUntil == null
                ? null
                : PlatformInt64Util.from(w.effectiveUntil!),
            weekdays: Uint8List.fromList(w.weekdays),
            windows: [
              for (final d in w.windows)
                frb.BridgeDailyPriceWindow(
                  startMinute: d.startMinute,
                  endMinute: d.endMinute,
                ),
            ],
            multiplier: w.multiplier,
          ),
          null => null,
        },
      ),
    },
  );
}

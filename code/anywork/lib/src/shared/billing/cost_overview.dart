import 'package:anywork_client/statistics.dart';
import 'package:material_ui/material_ui.dart';

import '../../l10n/studio_l10n.dart';
import 'cost_format.dart';

enum CostOverviewLayout { compact, inline, detailed, dashboard }

class CostOverview extends StatelessWidget {
  const CostOverview({
    super.key,
    required this.costs,
    this.layout = CostOverviewLayout.compact,
    this.standardDetails,
    this.actualDetails,
  });

  final CostSummary costs;
  final CostOverviewLayout layout;
  final Widget? standardDetails;
  final Widget? actualDetails;

  @override
  Widget build(BuildContext context) {
    final standard = CostDimensionView(
      totals: costs.standard,
      standard: true,
      layout: layout,
      details: standardDetails,
    );
    final actual = CostDimensionView(
      totals: costs.actual,
      standard: false,
      layout: layout,
      details: actualDetails,
    );
    final vertical = Column(
      crossAxisAlignment: CrossAxisAlignment.start,
      mainAxisSize: MainAxisSize.min,
      children: [
        standard,
        if (layout == CostOverviewLayout.detailed)
          const Divider()
        else
          const SizedBox(height: 6),
        actual,
      ],
    );
    if (layout == CostOverviewLayout.compact ||
        layout == CostOverviewLayout.detailed) {
      return vertical;
    }
    return LayoutBuilder(
      builder: (context, constraints) {
        final horizontal = switch (layout) {
          CostOverviewLayout.inline => 250.0,
          CostOverviewLayout.dashboard => 470.0,
          _ => double.infinity,
        };
        if (constraints.hasBoundedWidth && constraints.maxWidth >= horizontal) {
          return Row(
            crossAxisAlignment: CrossAxisAlignment.start,
            children: [
              Expanded(child: standard),
              const SizedBox(width: 16),
              Expanded(child: actual),
            ],
          );
        }
        return vertical;
      },
    );
  }
}

class CostDimensionView extends StatelessWidget {
  const CostDimensionView({
    super.key,
    required this.totals,
    required this.standard,
    required this.layout,
    this.details,
  });
  final CostTotals totals;
  final bool standard;
  final CostOverviewLayout layout;
  final Widget? details;

  @override
  Widget build(BuildContext context) {
    final l10n = context.l10n;
    final theme = Theme.of(context).textTheme;
    final expanded =
        layout == CostOverviewLayout.detailed ||
        layout == CostOverviewLayout.dashboard;
    final style = expanded
        ? (standard ? theme.headlineSmall : theme.titleMedium)
        : (standard ? theme.bodyMedium : theme.bodySmall);
    final coverage = totals.coverage;
    final amounts =
        totals.completeness == CostCompleteness.unknown ||
            totals.completeness == CostCompleteness.empty
        ? const <CurrencyTotal>[]
        : totals.amounts;
    return Column(
      mainAxisSize: MainAxisSize.min,
      crossAxisAlignment: CrossAxisAlignment.start,
      children: [
        Semantics(
          header: expanded,
          child: Text(
            standard ? l10n.costStandard : l10n.costActual,
            style: theme.labelMedium,
          ),
        ),
        if (amounts.isEmpty)
          Text(switch (totals.completeness) {
            CostCompleteness.empty => l10n.costNoRecords,
            CostCompleteness.completeZero => l10n.costZero,
            _ => l10n.costUnknown,
          }, style: style),
        for (final amount in amounts) ...[
          Text(
            costCurrencyLabel(context, amount),
            style: style,
            semanticsLabel: amount.estimatedAmount == null
                ? null
                : '${l10n.costEstimated} ${costMoneyLabel(context, amount.currency, amount.knownAmount)}',
          ),
          if (amount.confirmedAmount != null && amount.estimatedAmount == null)
            Text(l10n.costConfirmed, style: theme.bodySmall),
          if (expanded &&
              amount.confirmedAmount != null &&
              amount.estimatedAmount != null) ...[
            Text(
              '${l10n.costEstimated}: ${costMoneyLabel(context, amount.currency, amount.estimatedAmount!)}',
              style: theme.bodySmall,
            ),
            Text(
              '${l10n.costConfirmed}: ${costMoneyLabel(context, amount.currency, amount.confirmedAmount!)}',
              style: theme.bodySmall,
            ),
          ],
        ],
        if (totals.completeness == CostCompleteness.partial)
          Text(l10n.costPartial, style: theme.bodySmall),
        if (expanded) CostCoverageView(coverage: coverage),
        ?details,
      ],
    );
  }
}

class CostCoverageView extends StatelessWidget {
  const CostCoverageView({super.key, required this.coverage});
  final CostCoverage coverage;
  @override
  Widget build(BuildContext context) {
    final l10n = context.l10n;
    final style = Theme.of(context).textTheme.bodySmall;
    final lines = <String>[];
    for (final (label, count) in [
      (l10n.costNativeAttempts, coverage.nativeAttempts),
      (l10n.costAcpPrompts, coverage.acpPrompts),
    ]) {
      final known = count.knownNonzeroRecords + count.zeroCostRecords;
      final total = known + count.unknownRecords;
      if (total > 0) {
        lines.add('$label: ${l10n.costCoverage('$known', '$total')}');
      }
      if (count.coveredBySessionReport > 0) {
        lines.add(
          '$label: ${l10n.costCoveredByReport('${count.coveredBySessionReport}')}',
        );
      }
    }
    if (coverage.sessionReports.any((r) => r.unresolvedScope.isNotEmpty)) {
      lines.add(l10n.costReportGap);
    }
    if (coverage.arithmeticGap) lines.add(l10n.costArithmeticGap);
    if (coverage.recordConflict) lines.add(l10n.costConflict);
    return Column(
      mainAxisSize: MainAxisSize.min,
      crossAxisAlignment: CrossAxisAlignment.start,
      children: [for (final line in lines) Text(line, style: style)],
    );
  }
}

String costMoneyLabel(BuildContext context, String currency, String amount) =>
    formatCostAmount(
      currency,
      amount,
      locale: Localizations.localeOf(context).toLanguageTag(),
    );

String costCurrencyLabel(BuildContext context, CurrencyTotal amount) {
  final text = costMoneyLabel(context, amount.currency, amount.knownAmount);
  return amount.estimatedAmount == null ? text : '≈ $text';
}

List<String> ledgerHealthLabels(
  BuildContext context, {
  required bool pending,
  required bool gap,
  required bool readFailed,
}) => [
  if (pending) context.l10n.costPending,
  if (gap) context.l10n.costLedgerGap,
  if (readFailed) context.l10n.costReadFailed,
];

/// Live thread pricing is not a ledger total or evidence of ledger coverage.
class ThreadPricingDetails extends StatelessWidget {
  const ThreadPricingDetails({super.key, required this.summary});
  final UsageCostSummary summary;

  @override
  Widget build(BuildContext context) {
    final l10n = context.l10n;
    final text = Theme.of(context).textTheme;
    return Column(
      mainAxisSize: MainAxisSize.min,
      crossAxisAlignment: CrossAxisAlignment.start,
      spacing: 2,
      children: [
        Text(l10n.costThreadUsage, style: text.labelMedium),
        for (final (label, amounts) in [
          (l10n.costEstimated, summary.estimates),
          (l10n.costConfirmed, summary.confirmations),
          (l10n.costCacheSavings, summary.cacheSavings),
        ])
          for (final money in amounts)
            Text(
              '$label: ${costMoneyLabel(context, money.currency, money.amount)}',
              style: text.bodySmall,
            ),
        if (summary.estimates.isEmpty && summary.confirmations.isEmpty)
          Text(
            summary.unknownCalls > 0 || summary.incomplete
                ? l10n.costUnknown
                : summary.zeroCalls > 0
                ? l10n.costZero
                : l10n.costNoRecords,
            style: text.bodySmall,
          ),
        if (summary.incomplete || summary.unknownCalls > 0)
          Text(l10n.costPartial, style: text.bodySmall),
        if (summary.knownCalls + summary.zeroCalls + summary.unknownCalls > 0)
          Text(
            l10n.costCoverage(
              '${summary.knownCalls + summary.zeroCalls}',
              '${summary.knownCalls + summary.zeroCalls + summary.unknownCalls}',
            ),
            style: text.bodySmall,
          ),
      ],
    );
  }
}

/// One terminal observation. The frozen tariff, not today's account settings,
/// supplies the currency for an available breakdown.
class UsageCostDetails extends StatelessWidget {
  const UsageCostDetails({super.key, required this.assessment});
  final CostAssessment assessment;

  @override
  Widget build(BuildContext context) {
    final l10n = context.l10n;
    final text = Theme.of(context).textTheme;
    final value = assessment.value;
    final tariff = assessment.tariffSnapshot;
    final breakdown = assessment.breakdown;
    final label = switch (value.kind) {
      CostValueKind.known => costMoneyLabel(
        context,
        value.amount!.currency,
        value.amount!.amount,
      ),
      CostValueKind.zero =>
        value.currency == null
            ? l10n.costZero
            : costMoneyLabel(context, value.currency!, '0'),
      CostValueKind.unknown => l10n.costUnknown,
    };
    final evidence = switch (value.evidence) {
      CostEvidence.officialTariff ||
      CostEvidence.accountTariff => l10n.costEstimated,
      CostEvidence.providerReported => l10n.costEvidenceProviderReported,
      CostEvidence.providerConfirmed => l10n.costConfirmed,
      CostEvidence.billingPolicy => l10n.costEvidencePolicy,
      CostEvidence.legacyEstimate => l10n.costEvidenceLegacy,
      null => null,
    };
    final reason = switch (value.zeroReason) {
      ZeroCostReason.subscriptionIncluded => l10n.costOverageIncluded,
      ZeroCostReason.freeQuota => l10n.costReasonFreeQuota,
      ZeroCostReason.noCharge => l10n.costReasonNoCharge,
      ZeroCostReason.zeroRate => l10n.costReasonZeroRate,
      ZeroCostReason.noBillableUsage => l10n.costReasonNoBillableUsage,
      null => switch (value.unknownReason) {
        CostUnknownReason.missingUsage => l10n.costReasonMissingUsage,
        CostUnknownReason.missingPrice => l10n.costReasonMissingPrice,
        CostUnknownReason.missingCacheUsage => l10n.costReasonMissingCacheUsage,
        CostUnknownReason.invalidUsage => l10n.costReasonInvalidUsage,
        CostUnknownReason.unknownModel => l10n.costReasonUnknownModel,
        CostUnknownReason.unknownBillingPolicy =>
          l10n.costReasonUnknownBillingPolicy,
        CostUnknownReason.unknownQuotaConsumption =>
          l10n.costReasonUnknownQuotaConsumption,
        CostUnknownReason.ambiguousProviderReport =>
          l10n.costReasonAmbiguousProviderReport,
        CostUnknownReason.legacyUnknown => l10n.costReasonLegacyUnknown,
        CostUnknownReason.disabled => l10n.costReasonDisabled,
        CostUnknownReason.arithmeticOverflow =>
          l10n.costReasonArithmeticOverflow,
        CostUnknownReason.unsupportedServiceTier =>
          l10n.costReasonUnsupportedServiceTier,
        null => null,
      },
    };
    final currency =
        tariff?.currency ?? value.amount?.currency ?? value.currency;
    return Column(
      mainAxisSize: MainAxisSize.min,
      crossAxisAlignment: CrossAxisAlignment.start,
      spacing: 2,
      children: [
        Text(l10n.costLatestCall, style: text.labelMedium),
        Text([label, ?evidence, ?reason].join(' · '), style: text.bodySmall),
        if (breakdown != null && currency != null)
          for (final (name, amount) in [
            (l10n.costInput, breakdown.input),
            (l10n.costOutput, breakdown.output),
            (l10n.costCacheRead, breakdown.cacheRead),
            (l10n.costCacheWrite, breakdown.cacheWrite),
            (l10n.costCacheSavings, breakdown.cacheSavings),
          ])
            if (amount != null)
              Text(
                '$name: ${costMoneyLabel(context, currency, amount)}',
                style: text.bodySmall,
              ),
        if (tariff != null)
          Text(tariff.source.reference, style: text.bodySmall),
      ],
    );
  }
}

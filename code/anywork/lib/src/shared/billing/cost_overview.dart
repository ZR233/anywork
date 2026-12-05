import 'package:anywork_client/statistics.dart';
import 'package:material_ui/material_ui.dart';

import '../../l10n/studio_l10n.dart';
import 'cost_format.dart';

/// A bounded standard-cost readout for toolbars and status bars.
class CostSummaryReadout extends StatelessWidget {
  const CostSummaryReadout({super.key, required this.totals});

  final CostTotals totals;

  @override
  Widget build(BuildContext context) {
    final l10n = context.l10n;
    final value = switch (totals.completeness) {
      CostCompleteness.empty => l10n.statusCost,
      CostCompleteness.unknown => '—',
      _ =>
        totals.amounts.length > 1
            ? l10n.costCurrencyCount(totals.amounts.length)
            : _totalLabels(context, totals).single,
    };
    final partial = totals.completeness == CostCompleteness.partial;
    final style = Theme.of(context).textTheme.labelLarge?.copyWith(
      color: Theme.of(context).colorScheme.onSurfaceVariant,
      fontFeatures: const [FontFeature.tabularFigures()],
    );
    return Semantics(
      excludeSemantics: true,
      label: [
        l10n.costStandard,
        _totalLabels(context, totals).join(', '),
        if (partial) l10n.costPartialSubtotal,
      ].join(' · '),
      child: ConstrainedBox(
        constraints: const BoxConstraints(maxWidth: 152),
        child: Row(
          mainAxisSize: MainAxisSize.min,
          spacing: 5,
          children: [
            Flexible(
              child: Text(
                value,
                maxLines: 1,
                overflow: TextOverflow.ellipsis,
                style: style,
              ),
            ),
            if (partial)
              Text(
                l10n.costPartialShort,
                maxLines: 1,
                style: style?.copyWith(
                  fontSize: Theme.of(context).textTheme.labelSmall?.fontSize,
                ),
              ),
          ],
        ),
      ),
    );
  }
}

/// Shared dual-dimension detail, with compact sections for grouped amounts.
class CostDetails extends StatelessWidget {
  const CostDetails({
    super.key,
    required this.costs,
    this.compact = false,
    this.standardDetails,
    this.actualDetails,
  });

  final CostSummary costs;
  final bool compact;
  final Widget? standardDetails;
  final Widget? actualDetails;

  @override
  Widget build(BuildContext context) => Column(
    mainAxisSize: MainAxisSize.min,
    crossAxisAlignment: CrossAxisAlignment.start,
    spacing: compact ? 4 : 8,
    children: [
      _CostDimension(
        totals: costs.standard,
        standard: true,
        compact: compact,
        details: standardDetails,
      ),
      _CostDimension(
        totals: costs.actual,
        standard: false,
        compact: compact,
        details: actualDetails,
      ),
    ],
  );
}

List<String> _totalLabels(BuildContext context, CostTotals totals) {
  final l10n = context.l10n;
  return switch (totals.completeness) {
    CostCompleteness.empty => [l10n.costNoRecords],
    CostCompleteness.unknown => [l10n.costUnknown],
    CostCompleteness.completeZero when totals.amounts.isEmpty => [
      l10n.costZero,
    ],
    _ when totals.amounts.isEmpty => [l10n.costUnknown],
    _ => [
      for (final amount in totals.amounts) costCurrencyLabel(context, amount),
    ],
  };
}

class _CostDimension extends StatelessWidget {
  const _CostDimension({
    required this.totals,
    required this.standard,
    required this.compact,
    this.details,
  });
  final CostTotals totals;
  final bool standard;
  final bool compact;
  final Widget? details;

  @override
  Widget build(BuildContext context) {
    final l10n = context.l10n;
    final theme = Theme.of(context).textTheme;
    final primary = standard && !compact;
    final values = _totalLabels(context, totals);
    final label = Text(
      standard ? l10n.costStandard : l10n.costActual,
      style: theme.labelMedium,
    );
    final amounts = Column(
      mainAxisSize: MainAxisSize.min,
      crossAxisAlignment: primary
          ? CrossAxisAlignment.start
          : CrossAxisAlignment.end,
      children: [
        for (final (index, value) in values.indexed)
          Text(
            value,
            semanticsLabel: compact && index < totals.amounts.length
                ? [
                    value,
                    if (totals.amounts[index].estimatedAmount != null)
                      l10n.costEstimated,
                    if (totals.amounts[index].confirmedAmount != null)
                      l10n.costConfirmed,
                  ].join(' · ')
                : null,
            style: (primary ? theme.titleMedium : theme.bodySmall)?.copyWith(
              fontFeatures: const [FontFeature.tabularFigures()],
              fontWeight: standard ? FontWeight.w600 : null,
            ),
          ),
      ],
    );
    return Column(
      mainAxisSize: MainAxisSize.min,
      crossAxisAlignment: CrossAxisAlignment.start,
      children: [
        if (primary) ...[
          label,
          amounts,
        ] else
          OverflowBar(
            spacing: 10,
            alignment: MainAxisAlignment.spaceBetween,
            overflowAlignment: OverflowBarAlignment.start,
            children: [label, amounts],
          ),
        if (totals.completeness == CostCompleteness.partial)
          Text(l10n.costPartial, style: theme.bodySmall),
        if (!compact)
          for (final amount in totals.amounts)
            if (amount.estimatedAmount != null ||
                amount.confirmedAmount != null)
              Text(
                [
                  if (amount.estimatedAmount case final value?)
                    amount.confirmedAmount == null
                        ? l10n.costEstimated
                        : '${l10n.costEstimated} ${costMoneyLabel(context, amount.currency, value)}',
                  if (amount.confirmedAmount case final value?)
                    amount.estimatedAmount == null
                        ? l10n.costConfirmed
                        : '${l10n.costConfirmed} ${costMoneyLabel(context, amount.currency, value)}',
                ].join(' · '),
                style: theme.bodySmall,
              ),
        if (!compact) CostCoverageView(coverage: totals.coverage),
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
    if (coverage.hasUnresolvedReports ||
        coverage.sessionReports.any((r) => r.unresolvedScope.isNotEmpty)) {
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

String costCurrencyLabel(BuildContext context, CurrencyTotal amount) =>
    costMoneyLabel(context, amount.currency, amount.knownAmount);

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
  const UsageCostDetails({
    super.key,
    required this.label,
    required this.assessment,
  });
  final String label;
  final CostAssessment assessment;

  @override
  Widget build(BuildContext context) {
    final l10n = context.l10n;
    final text = Theme.of(context).textTheme;
    final value = assessment.value;
    final tariff = assessment.tariffSnapshot;
    final breakdown = assessment.breakdown;
    final amount = switch (value.kind) {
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
        Text(label, style: text.labelMedium),
        Text([amount, ?evidence, ?reason].join(' · '), style: text.bodySmall),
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

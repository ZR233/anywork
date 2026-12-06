import 'package:anywork_client/statistics.dart';
import 'package:material_ui/material_ui.dart';

import '../../l10n/studio_l10n.dart';
import 'cost_format.dart';

/// Which of the two ledger dimensions a readout or chart currently shows.
enum CostDimension { standard, actual }

extension CostDimensionTotals on CostDimension {
  CostTotals of(CostSummary costs) =>
      this == CostDimension.standard ? costs.standard : costs.actual;
}

/// Compact multi-currency label: at most [maxCurrencies] amounts plus `+N`.
/// The main surface never shows a currency count or a partial-coverage mark.
String compactCostLabel(
  BuildContext context,
  CostTotals totals, {
  int maxCurrencies = 2,
}) {
  final l10n = context.l10n;
  if (totals.completeness == CostCompleteness.empty ||
      totals.completeness == CostCompleteness.unknown) {
    return '—';
  }
  if (totals.amounts.isEmpty) return l10n.costZero;
  final ordered = [...totals.amounts]
    ..sort((a, b) => compareCostCurrencies(a.currency, b.currency));
  final visible = ordered
      .take(maxCurrencies)
      .map((amount) => costCurrencyLabel(context, amount))
      .join(' + ');
  final hidden = ordered.length - maxCurrencies;
  return hidden > 0 ? '$visible +$hidden' : visible;
}

/// Slot width for one readout, stepped by how many currencies it can show so
/// a streaming amount never moves its neighbouring toolbar controls.
double costSlotMinWidth(CostTotals totals) {
  if (totals.completeness == CostCompleteness.empty ||
      totals.completeness == CostCompleteness.unknown) {
    return 48;
  }
  return totals.amounts.length > 1 ? 132 : 72;
}

/// A bounded standard-cost readout for toolbars and status bars.
class CostSummaryReadout extends StatelessWidget {
  const CostSummaryReadout({super.key, required this.totals});

  final CostTotals totals;

  @override
  Widget build(BuildContext context) {
    final theme = Theme.of(context);
    return Semantics(
      excludeSemantics: true,
      label: [
        context.l10n.costStandard,
        _totalLabels(context, totals).join(', '),
      ].join(' · '),
      child: ConstrainedBox(
        constraints: BoxConstraints(
          minWidth: costSlotMinWidth(totals),
          maxWidth: 184,
        ),
        child: Text(
          compactCostLabel(context, totals),
          maxLines: 1,
          overflow: TextOverflow.ellipsis,
          textAlign: TextAlign.center,
          style: theme.textTheme.labelLarge?.copyWith(
            color: theme.colorScheme.onSurfaceVariant,
            fontFeatures: const [FontFeature.tabularFigures()],
          ),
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
    this.standardCacheSavings = const [],
    this.actualCacheSavings = const [],
  });

  final CostSummary costs;
  final bool compact;
  final Widget? standardDetails;
  final Widget? actualDetails;
  final List<Money> standardCacheSavings;
  final List<Money> actualCacheSavings;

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
        cacheSavings: standardCacheSavings,
      ),
      _CostDimension(
        totals: costs.actual,
        standard: false,
        compact: compact,
        details: actualDetails,
        cacheSavings: actualCacheSavings,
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

/// Full multi-currency label of one dimension, for tooltips and details.
String costTotalsLabel(BuildContext context, CostTotals totals) =>
    _totalLabels(context, totals).join(' + ');

/// Priced-record ratio of one dimension, for tooltips and diagnostics.
String costCoverageRatio(BuildContext context, CostCoverage coverage) {
  final l10n = context.l10n;
  final parts = [
    _kindSummary(l10n.costNativeAttempts, coverage.nativeAttempts),
    _kindSummary(l10n.costAcpPrompts, coverage.acpPrompts),
  ].whereType<String>();
  return parts.isEmpty ? '—' : parts.join(' · ');
}

class _CostDimension extends StatelessWidget {
  const _CostDimension({
    required this.totals,
    required this.standard,
    required this.compact,
    required this.cacheSavings,
    this.details,
  });
  final CostTotals totals;
  final bool standard;
  final bool compact;
  final List<Money> cacheSavings;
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
    final badge = compact ? null : _evidenceBadge(context, totals);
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
        if (badge != null) Text(badge, style: theme.bodySmall),
        if (!compact) CostCoverageView(coverage: totals.coverage),
        for (final money in cacheSavings)
          Text(
            '${l10n.costCacheSavings}: ${costMoneyLabel(context, money.currency, money.amount)}',
            style: theme.bodySmall,
          ),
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

/// Deduplicated evidence tag for one dimension: a card that mixes estimated and
/// confirmed amounts says so once instead of repeating a row per currency.
String? _evidenceBadge(BuildContext context, CostTotals totals) {
  final l10n = context.l10n;
  final estimated = totals.amounts.any(
    (amount) => amount.estimatedAmount != null,
  );
  final confirmed = totals.amounts.any(
    (amount) => amount.confirmedAmount != null,
  );
  if (estimated && confirmed) return l10n.costEstimatedConfirmed;
  if (estimated) return l10n.costEstimated;
  if (confirmed) return l10n.costConfirmed;
  return null;
}

/// Standard and actual cards side by side; the selected card drives the chart
/// below it. No progress bars and no partial-coverage marks.
class CostDualKpiStrip extends StatelessWidget {
  const CostDualKpiStrip({
    super.key,
    required this.costs,
    required this.selected,
    required this.onSelected,
  });

  final CostSummary costs;
  final CostDimension selected;
  final ValueChanged<CostDimension> onSelected;

  @override
  Widget build(BuildContext context) => Row(
    spacing: 8,
    children: [
      for (final dimension in CostDimension.values)
        Expanded(
          child: _CostKpiCard(
            dimension: dimension,
            totals: dimension.of(costs),
            selected: dimension == selected,
            onTap: () => onSelected(dimension),
          ),
        ),
    ],
  );
}

class _CostKpiCard extends StatelessWidget {
  const _CostKpiCard({
    required this.dimension,
    required this.totals,
    required this.selected,
    required this.onTap,
  });

  final CostDimension dimension;
  final CostTotals totals;
  final bool selected;
  final VoidCallback onTap;

  @override
  Widget build(BuildContext context) {
    final theme = Theme.of(context);
    final colors = theme.colorScheme;
    final l10n = context.l10n;
    final radius = BorderRadius.circular(12);
    final amounts = [...totals.amounts]
      ..sort((a, b) => compareCostCurrencies(a.currency, b.currency));
    final badge = _evidenceBadge(context, totals);
    final tabular = const [FontFeature.tabularFigures()];
    return Material(
      color: selected
          ? colors.primaryContainer.withValues(alpha: 0.35)
          : colors.surfaceContainerHighest.withValues(alpha: 0.4),
      borderRadius: radius,
      child: InkWell(
        borderRadius: radius,
        onTap: onTap,
        child: Container(
          padding: const EdgeInsets.all(12),
          decoration: BoxDecoration(
            borderRadius: radius,
            border: Border.all(
              color: selected ? colors.primary : colors.outlineVariant,
              width: selected ? 1.5 : 1,
            ),
          ),
          child: Column(
            crossAxisAlignment: CrossAxisAlignment.start,
            spacing: 6,
            children: [
              Row(
                mainAxisAlignment: MainAxisAlignment.spaceBetween,
                children: [
                  Flexible(
                    child: Text(
                      dimension == CostDimension.standard
                          ? l10n.costStandard
                          : l10n.costActual,
                      maxLines: 1,
                      overflow: TextOverflow.ellipsis,
                      style: theme.textTheme.labelMedium,
                    ),
                  ),
                  if (badge != null) ...[
                    const SizedBox(width: 6),
                    Flexible(
                      child: Text(
                        badge,
                        maxLines: 1,
                        overflow: TextOverflow.ellipsis,
                        textAlign: TextAlign.end,
                        style: theme.textTheme.labelSmall,
                      ),
                    ),
                  ],
                ],
              ),
              if (amounts.isEmpty)
                Text(
                  _totalLabels(context, totals).single,
                  style: theme.textTheme.titleMedium?.copyWith(
                    fontFeatures: tabular,
                  ),
                )
              else
                Text.rich(
                  TextSpan(
                    children: [
                      for (final (index, amount) in amounts.indexed) ...[
                        if (index > 0)
                          TextSpan(
                            text: ' + ',
                            style: theme.textTheme.titleMedium?.copyWith(
                              color: colors.onSurfaceVariant,
                            ),
                          ),
                        TextSpan(
                          text: costCurrencyLabel(context, amount),
                          style: index == 0
                              ? theme.textTheme.titleLarge?.copyWith(
                                  fontWeight: FontWeight.w600,
                                  fontFeatures: tabular,
                                )
                              : theme.textTheme.titleMedium?.copyWith(
                                  fontFeatures: tabular,
                                ),
                        ),
                      ],
                    ],
                  ),
                  maxLines: 2,
                  overflow: TextOverflow.ellipsis,
                ),
            ],
          ),
        ),
      ),
    );
  }
}

/// One grouped row of a cost breakdown, already resolved to display text by
/// its owner. [primary] marks the main agent and [indented] a child agent.
class CostBreakdownRow {
  const CostBreakdownRow({
    required this.id,
    required this.label,
    required this.costs,
    this.tag,
    this.role,
    this.primary = false,
    this.indented = false,
    this.details,
  });

  final String id;
  final String label;
  final String? tag;
  final String? role;
  final bool primary;
  final bool indented;
  final CostSummary costs;
  final Widget? details;
}

/// Horizontal bars grouped by currency. Currencies are never added together,
/// and rows without an amount in [dimension] collect in one unpriced area.
class CostBreakdownBarList extends StatefulWidget {
  const CostBreakdownBarList({
    super.key,
    required this.rows,
    required this.dimension,
    this.showInlineCoverage = false,
    this.collapseUnpriced = false,
  });

  final List<CostBreakdownRow> rows;
  final CostDimension dimension;
  final bool showInlineCoverage;
  final bool collapseUnpriced;

  @override
  State<CostBreakdownBarList> createState() => _CostBreakdownBarListState();
}

class _CostBreakdownBarListState extends State<CostBreakdownBarList> {
  String? _expanded;
  var _unpricedOpen = false;

  @override
  Widget build(BuildContext context) {
    if (widget.rows.isEmpty) {
      return Text(
        context.l10n.costNoRecords,
        style: Theme.of(context).textTheme.bodySmall,
      );
    }
    final byCurrency = <String, List<_CostBarEntry>>{};
    final unpriced = <CostBreakdownRow>[];
    for (final row in widget.rows) {
      final totals = widget.dimension.of(row.costs);
      if (totals.amounts.isEmpty) {
        unpriced.add(row);
        continue;
      }
      for (final amount in totals.amounts) {
        (byCurrency[amount.currency] ??= []).add(
          _CostBarEntry(row: row, totals: totals, amount: amount),
        );
      }
    }
    final currencies = byCurrency.keys.toList()..sort(compareCostCurrencies);
    return Column(
      crossAxisAlignment: CrossAxisAlignment.start,
      spacing: 12,
      children: [
        for (final (index, currency) in currencies.indexed) ...[
          if (index > 0) const Divider(height: 1),
          _CostCurrencyGroup(
            currency: currency,
            entries: byCurrency[currency]!,
            showCurrencyHeader: currencies.length > 1,
            showInlineCoverage: widget.showInlineCoverage,
            expanded: _expanded,
            onToggle: (key) =>
                setState(() => _expanded = _expanded == key ? null : key),
          ),
        ],
        if (unpriced.isNotEmpty)
          _CostUnpricedArea(
            rows: unpriced,
            dimension: widget.dimension,
            collapsed: widget.collapseUnpriced,
            open: _unpricedOpen,
            onToggle: () => setState(() => _unpricedOpen = !_unpricedOpen),
          ),
      ],
    );
  }
}

class _CostBarEntry {
  const _CostBarEntry({
    required this.row,
    required this.totals,
    required this.amount,
  });

  final CostBreakdownRow row;
  final CostTotals totals;
  final CurrencyTotal amount;
}

class _CostCurrencyGroup extends StatelessWidget {
  const _CostCurrencyGroup({
    required this.currency,
    required this.entries,
    required this.showCurrencyHeader,
    required this.showInlineCoverage,
    required this.expanded,
    required this.onToggle,
  });

  final String currency;
  final List<_CostBarEntry> entries;
  final bool showCurrencyHeader;
  final bool showInlineCoverage;
  final String? expanded;
  final ValueChanged<String> onToggle;

  @override
  Widget build(BuildContext context) {
    final theme = Theme.of(context);
    final ordered = [...entries]
      ..sort(
        (a, b) =>
            compareCostAmounts(b.amount.knownAmount, a.amount.knownAmount),
      );
    final maximum = ordered.first.amount.knownAmount;
    final total = sumCostAmounts([
      for (final entry in ordered) entry.amount.knownAmount,
    ]);
    return Column(
      crossAxisAlignment: CrossAxisAlignment.start,
      spacing: 2,
      children: [
        if (showCurrencyHeader)
          Row(
            mainAxisAlignment: MainAxisAlignment.spaceBetween,
            children: [
              Text(
                currency,
                style: theme.textTheme.labelMedium?.copyWith(
                  fontWeight: FontWeight.w600,
                ),
              ),
              const SizedBox(width: 8),
              Flexible(
                child: Text(
                  costMoneyLabel(context, currency, total),
                  maxLines: 1,
                  overflow: TextOverflow.ellipsis,
                  textAlign: TextAlign.end,
                  style: theme.textTheme.labelMedium?.copyWith(
                    fontFeatures: const [FontFeature.tabularFigures()],
                  ),
                ),
              ),
            ],
          ),
        for (final entry in ordered)
          _CostBarRow(
            key: ValueKey('$currency/${entry.row.id}'),
            entry: entry,
            currency: currency,
            maximum: maximum,
            total: total,
            showInlineCoverage: showInlineCoverage,
            expanded: expanded == '$currency/${entry.row.id}',
            onToggle: () => onToggle('$currency/${entry.row.id}'),
          ),
      ],
    );
  }
}

class _CostBarRow extends StatelessWidget {
  const _CostBarRow({
    super.key,
    required this.entry,
    required this.currency,
    required this.maximum,
    required this.total,
    required this.showInlineCoverage,
    required this.expanded,
    required this.onToggle,
  });

  final _CostBarEntry entry;
  final String currency;
  final String maximum;
  final String total;
  final bool showInlineCoverage;
  final bool expanded;
  final VoidCallback onToggle;

  @override
  Widget build(BuildContext context) {
    final theme = Theme.of(context);
    final colors = theme.colorScheme;
    final l10n = context.l10n;
    final row = entry.row;
    final tabular = const [FontFeature.tabularFigures()];
    final coverage = _recordCoverage(entry.totals.coverage);
    return Column(
      crossAxisAlignment: CrossAxisAlignment.start,
      children: [
        InkWell(
          borderRadius: BorderRadius.circular(8),
          onTap: onToggle,
          child: Padding(
            padding: const EdgeInsets.symmetric(horizontal: 4, vertical: 6),
            child: Column(
              spacing: 4,
              children: [
                LayoutBuilder(
                  builder: (context, constraints) {
                    final amount = costMoneyLabel(
                      context,
                      currency,
                      entry.amount.knownAmount,
                    );
                    final coverageLabel =
                        showInlineCoverage && coverage.total > 0
                        ? Text(
                            l10n.costCoverage(
                              '${coverage.known}',
                              '${coverage.total}',
                            ),
                            style: theme.textTheme.labelSmall?.copyWith(
                              color: colors.onSurfaceVariant,
                              fontFeatures: tabular,
                            ),
                          )
                        : null;
                    final coverageFits = constraints.maxWidth >= 360;
                    return Column(
                      crossAxisAlignment: CrossAxisAlignment.end,
                      spacing: 2,
                      children: [
                        Row(
                          spacing: 8,
                          children: [
                            Expanded(
                              child: Row(
                                spacing: 4,
                                children: [
                                  if (row.indented)
                                    Text(
                                      '↳',
                                      style: theme.textTheme.bodySmall
                                          ?.copyWith(
                                            color: colors.onSurfaceVariant,
                                          ),
                                    ),
                                  if (row.primary)
                                    _CostTag(
                                      text: l10n.costMainAgentBadge,
                                      color: colors.primary,
                                      prominent: true,
                                    )
                                  else if (row.role case final role?)
                                    Flexible(
                                      child: _CostTag(
                                        text: role,
                                        color: colors.tertiary,
                                      ),
                                    ),
                                  Flexible(
                                    flex: 3,
                                    child: Text(
                                      row.label,
                                      maxLines: 1,
                                      overflow: TextOverflow.ellipsis,
                                      style: theme.textTheme.bodyMedium,
                                    ),
                                  ),
                                  if (row.tag case final tag?)
                                    Flexible(
                                      flex: 2,
                                      child: Text(
                                        tag,
                                        maxLines: 1,
                                        overflow: TextOverflow.ellipsis,
                                        style: theme.textTheme.bodySmall
                                            ?.copyWith(
                                              color: colors.onSurfaceVariant,
                                            ),
                                      ),
                                    ),
                                ],
                              ),
                            ),
                            if (coverageFits && coverageLabel != null)
                              coverageLabel,
                            Text(
                              '${costSharePercent(entry.amount.knownAmount, total)}%',
                              style: theme.textTheme.labelSmall?.copyWith(
                                color: colors.onSurfaceVariant,
                                fontFeatures: tabular,
                              ),
                            ),
                            ConstrainedBox(
                              constraints: BoxConstraints(
                                minWidth: 56,
                                maxWidth:
                                    constraints.maxWidth.clamp(224.0, 448.0) /
                                    4,
                              ),
                              child: Tooltip(
                                message: amount,
                                excludeFromSemantics: true,
                                child: Text(
                                  amount,
                                  maxLines: 1,
                                  overflow: TextOverflow.ellipsis,
                                  textAlign: TextAlign.end,
                                  style: theme.textTheme.bodyMedium?.copyWith(
                                    fontWeight: FontWeight.w600,
                                    fontFeatures: tabular,
                                  ),
                                ),
                              ),
                            ),
                          ],
                        ),
                        if (!coverageFits && coverageLabel != null)
                          coverageLabel,
                      ],
                    );
                  },
                ),
                Container(
                  height: 6,
                  decoration: BoxDecoration(
                    color: colors.surfaceContainerHighest,
                    borderRadius: BorderRadius.circular(3),
                  ),
                  child: Align(
                    alignment: AlignmentDirectional.centerStart,
                    child: FractionallySizedBox(
                      heightFactor: 1,
                      widthFactor:
                          costBarPercent(entry.amount.knownAmount, maximum) /
                          100,
                      child: DecoratedBox(
                        decoration: BoxDecoration(
                          color: row.primary ? colors.primary : colors.tertiary,
                          borderRadius: BorderRadius.circular(3),
                        ),
                      ),
                    ),
                  ),
                ),
              ],
            ),
          ),
        ),
        if (expanded)
          Padding(
            padding: const EdgeInsets.fromLTRB(8, 0, 8, 8),
            child: Column(
              crossAxisAlignment: CrossAxisAlignment.start,
              spacing: 2,
              children: [
                _CostDetailLine(
                  label: l10n.costStandard,
                  value: _totalLabels(context, row.costs.standard).join(' + '),
                ),
                _CostDetailLine(
                  label: l10n.costActual,
                  value: _totalLabels(context, row.costs.actual).join(' + '),
                ),
                _CostDetailLine(
                  label: l10n.costNativeAttempts,
                  value: _coverageText(
                    context,
                    entry.totals.coverage.nativeAttempts,
                  ),
                ),
                _CostDetailLine(
                  label: l10n.costAcpPrompts,
                  value: _coverageText(
                    context,
                    entry.totals.coverage.acpPrompts,
                  ),
                ),
                if (row.details != null) row.details!,
              ],
            ),
          ),
      ],
    );
  }
}

class _CostUnpricedArea extends StatelessWidget {
  const _CostUnpricedArea({
    required this.rows,
    required this.dimension,
    required this.collapsed,
    required this.open,
    required this.onToggle,
  });

  final List<CostBreakdownRow> rows;
  final CostDimension dimension;
  final bool collapsed;
  final bool open;
  final VoidCallback onToggle;

  @override
  Widget build(BuildContext context) {
    final theme = Theme.of(context);
    final l10n = context.l10n;
    int callsOf(CostBreakdownRow row) =>
        _recordCoverage(dimension.of(row.costs).coverage).total;
    final calls = rows.fold<int>(0, (sum, row) => sum + callsOf(row));
    final muted = theme.textTheme.labelSmall?.copyWith(
      color: theme.colorScheme.onSurfaceVariant,
      fontFeatures: const [FontFeature.tabularFigures()],
    );
    final pills = Wrap(
      spacing: 12,
      runSpacing: 4,
      children: [
        for (final row in rows)
          Text(
            '${row.label} · ${l10n.costUnpricedItemCalls(callsOf(row))}',
            style: muted,
          ),
      ],
    );
    if (!collapsed) {
      return Column(
        crossAxisAlignment: CrossAxisAlignment.start,
        spacing: 4,
        children: [
          Text(l10n.costUnpricedInline(rows.length), style: muted),
          pills,
        ],
      );
    }
    return Column(
      crossAxisAlignment: CrossAxisAlignment.start,
      children: [
        InkWell(
          borderRadius: BorderRadius.circular(8),
          onTap: onToggle,
          child: Padding(
            padding: const EdgeInsets.symmetric(vertical: 6),
            child: Row(
              children: [
                Icon(
                  open ? Icons.expand_less : Icons.expand_more,
                  size: 18,
                  color: theme.colorScheme.onSurfaceVariant,
                ),
                const SizedBox(width: 6),
                Text(
                  l10n.costUnpricedBucket(rows.length, calls),
                  style: theme.textTheme.labelMedium?.copyWith(
                    fontFeatures: const [FontFeature.tabularFigures()],
                  ),
                ),
              ],
            ),
          ),
        ),
        if (open) Padding(padding: const EdgeInsets.only(top: 4), child: pills),
      ],
    );
  }
}

/// Default-collapsed pricing coverage and ledger diagnostics.
class CostTelemetryDrawer extends StatefulWidget {
  const CostTelemetryDrawer({
    super.key,
    required this.costs,
    this.title,
    this.extraLines = const <String>[],
  });

  final CostSummary costs;
  final String? title;
  final List<String> extraLines;

  @override
  State<CostTelemetryDrawer> createState() => _CostTelemetryDrawerState();
}

class _CostTelemetryDrawerState extends State<CostTelemetryDrawer> {
  var _open = false;

  @override
  Widget build(BuildContext context) {
    final theme = Theme.of(context);
    final l10n = context.l10n;
    final standard = widget.costs.standard;
    final summary = [
      _kindSummary(l10n.costNativeAttempts, standard.coverage.nativeAttempts),
      _kindSummary(l10n.costAcpPrompts, standard.coverage.acpPrompts),
      if (standard.amounts.any((amount) => amount.estimatedAmount != null))
        l10n.costEstimated,
    ].whereType<String>().join(' · ');
    return Column(
      crossAxisAlignment: CrossAxisAlignment.start,
      children: [
        InkWell(
          borderRadius: BorderRadius.circular(8),
          onTap: () => setState(() => _open = !_open),
          child: Padding(
            padding: const EdgeInsets.symmetric(vertical: 6),
            child: Row(
              children: [
                Icon(
                  _open ? Icons.expand_less : Icons.expand_more,
                  size: 18,
                  color: theme.colorScheme.onSurfaceVariant,
                ),
                const SizedBox(width: 6),
                Text(
                  widget.title ?? l10n.costTelemetryTitle,
                  style: theme.textTheme.labelMedium,
                ),
                const SizedBox(width: 8),
                Expanded(
                  child: Text(
                    summary,
                    maxLines: 1,
                    overflow: TextOverflow.ellipsis,
                    style: theme.textTheme.bodySmall?.copyWith(
                      color: theme.colorScheme.onSurfaceVariant,
                      fontFeatures: const [FontFeature.tabularFigures()],
                    ),
                  ),
                ),
              ],
            ),
          ),
        ),
        if (_open)
          Padding(
            padding: const EdgeInsets.only(top: 4, bottom: 8),
            child: Column(
              crossAxisAlignment: CrossAxisAlignment.start,
              spacing: 8,
              children: [
                Row(
                  crossAxisAlignment: CrossAxisAlignment.start,
                  spacing: 16,
                  children: [
                    Expanded(
                      child: _CostTelemetryColumn(
                        title: l10n.costTelemetryStandardBasis,
                        totals: widget.costs.standard,
                      ),
                    ),
                    Expanded(
                      child: _CostTelemetryColumn(
                        title: l10n.costTelemetryActualBasis,
                        totals: widget.costs.actual,
                      ),
                    ),
                  ],
                ),
                for (final line in [
                  ..._anomalyLines(context, widget.costs),
                  ...widget.extraLines,
                ])
                  Text(line, style: theme.textTheme.bodySmall),
              ],
            ),
          ),
      ],
    );
  }
}

class _CostTelemetryColumn extends StatelessWidget {
  const _CostTelemetryColumn({required this.title, required this.totals});

  final String title;
  final CostTotals totals;

  @override
  Widget build(BuildContext context) {
    final theme = Theme.of(context);
    final l10n = context.l10n;
    String money(String? Function(CurrencyTotal amount) pick) {
      final values = [
        for (final amount in totals.amounts)
          if (pick(amount) case final value?)
            costMoneyLabel(context, amount.currency, value),
      ];
      return values.isEmpty ? '—' : values.join(' + ');
    }

    return Column(
      crossAxisAlignment: CrossAxisAlignment.start,
      spacing: 2,
      children: [
        Text(title, style: theme.textTheme.labelMedium),
        _CostDetailLine(
          label: l10n.costNativeAttempts,
          value: _coverageText(context, totals.coverage.nativeAttempts),
        ),
        _CostDetailLine(
          label: l10n.costAcpPrompts,
          value: _coverageText(context, totals.coverage.acpPrompts),
        ),
        _CostDetailLine(
          label: l10n.costEstimated,
          value: money((amount) => amount.estimatedAmount),
        ),
        _CostDetailLine(
          label: l10n.costConfirmed,
          value: money((amount) => amount.confirmedAmount),
        ),
      ],
    );
  }
}

class _CostDetailLine extends StatelessWidget {
  const _CostDetailLine({required this.label, required this.value});

  final String label;
  final String value;

  @override
  Widget build(BuildContext context) {
    final theme = Theme.of(context);
    return Row(
      mainAxisAlignment: MainAxisAlignment.spaceBetween,
      children: [
        Text(
          label,
          style: theme.textTheme.bodySmall?.copyWith(
            color: theme.colorScheme.onSurfaceVariant,
          ),
        ),
        const SizedBox(width: 8),
        Flexible(
          child: Text(
            value,
            textAlign: TextAlign.end,
            style: theme.textTheme.bodySmall?.copyWith(
              fontFeatures: const [FontFeature.tabularFigures()],
            ),
          ),
        ),
      ],
    );
  }
}

class _CostTag extends StatelessWidget {
  const _CostTag({
    required this.text,
    required this.color,
    this.prominent = false,
  });

  final String text;
  final Color color;
  final bool prominent;

  @override
  Widget build(BuildContext context) => Container(
    padding: const EdgeInsets.symmetric(horizontal: 6, vertical: 1),
    decoration: BoxDecoration(
      color: prominent ? color : color.withValues(alpha: 0.14),
      borderRadius: BorderRadius.circular(4),
    ),
    child: Text(
      text,
      maxLines: 1,
      overflow: TextOverflow.ellipsis,
      style: Theme.of(context).textTheme.labelSmall?.copyWith(
        color: prominent ? Theme.of(context).colorScheme.onPrimary : color,
      ),
    ),
  );
}

({int known, int total}) _recordCoverage(CostCoverage coverage) {
  final known =
      coverage.nativeAttempts.knownNonzeroRecords +
      coverage.nativeAttempts.zeroCostRecords +
      coverage.acpPrompts.knownNonzeroRecords +
      coverage.acpPrompts.zeroCostRecords;
  return (
    known: known,
    total:
        known +
        coverage.nativeAttempts.unknownRecords +
        coverage.acpPrompts.unknownRecords,
  );
}

String _coverageText(BuildContext context, CostRecordCoverage count) {
  final known = count.knownNonzeroRecords + count.zeroCostRecords;
  final total = known + count.unknownRecords;
  return total == 0 ? '—' : context.l10n.costCoverage('$known', '$total');
}

String? _kindSummary(String label, CostRecordCoverage count) {
  final known = count.knownNonzeroRecords + count.zeroCostRecords;
  final total = known + count.unknownRecords;
  return total == 0 ? null : '$label $known/$total';
}

List<String> _anomalyLines(BuildContext context, CostSummary costs) {
  final l10n = context.l10n;
  final lines = <String>{};
  for (final coverage in [costs.standard.coverage, costs.actual.coverage]) {
    if (coverage.hasUnresolvedReports ||
        coverage.sessionReports.any(
          (report) => report.unresolvedScope.isNotEmpty,
        )) {
      lines.add(l10n.costReportGap);
    }
    if (coverage.arithmeticGap) lines.add(l10n.costArithmeticGap);
    if (coverage.recordConflict) lines.add(l10n.costConflict);
  }
  return lines.toList();
}

import 'package:anywork_client/statistics.dart';
import 'package:anywork_client/statistics_ports.dart' show UsageCostGroupBy;
import 'package:material_ui/material_ui.dart';
import 'package:intl/intl.dart';

import '../../../../domain/models/cost_ledger.dart';
import '../../../../l10n/studio_l10n.dart';
import '../../../../shared/billing/cost_format.dart';
import '../../../../shared/billing/cost_overview.dart';

enum CostPeriod { allTime, lastWeek }

enum CostDimension { standard, actual }

class CostStatisticsPanel extends StatefulWidget {
  const CostStatisticsPanel({
    super.key,
    required this.projection,
    required this.loading,
    required this.error,
    required this.groupBy,
    required this.period,
    required this.onGroupByChanged,
    required this.onPeriodChanged,
  });

  final CostLedgerProjection? projection;
  final bool loading;
  final bool error;
  final UsageCostGroupBy groupBy;
  final CostPeriod period;
  final ValueChanged<UsageCostGroupBy> onGroupByChanged;
  final ValueChanged<CostPeriod> onPeriodChanged;

  @override
  State<CostStatisticsPanel> createState() => _CostStatisticsPanelState();
}

class _CostStatisticsPanelState extends State<CostStatisticsPanel> {
  CostDimension _dimension = CostDimension.standard;
  int _page = 0;
  static const _pageSize = 50;

  @override
  void didUpdateWidget(CostStatisticsPanel oldWidget) {
    super.didUpdateWidget(oldWidget);
    if (widget.groupBy != oldWidget.groupBy ||
        widget.period != oldWidget.period) {
      _page = 0;
    }
  }

  @override
  Widget build(BuildContext context) {
    final l10n = context.l10n;
    final data = widget.projection;
    final ranked =
        <String, List<({CostLedgerGroup group, CurrencyTotal amount})>>{};
    final withoutCurrency = <CostLedgerGroup>[];
    final missing = <CostLedgerGroup>[];
    CostTotals selected(CostLedgerGroup group) =>
        _dimension == CostDimension.standard
        ? group.costs.standard
        : group.costs.actual;
    for (final group in data?.groups ?? const <CostLedgerGroup>[]) {
      final totals = selected(group);
      if (totals.completeness == CostCompleteness.unknown ||
          totals.completeness == CostCompleteness.empty ||
          totals.amounts.isEmpty) {
        if (totals.completeness == CostCompleteness.completeZero) {
          withoutCurrency.add(group);
        } else {
          missing.add(group);
        }
        continue;
      }
      for (final amount in totals.amounts) {
        (ranked[amount.currency] ??= []).add((group: group, amount: amount));
      }
    }
    final currencies = ranked.keys.toList()..sort();
    final maxAmounts = ranked.map(
      (currency, entries) => MapEntry(
        currency,
        entries
            .map((row) => row.amount.knownAmount)
            .reduce((a, b) => compareCostAmounts(a, b) >= 0 ? a : b),
      ),
    );

    for (final entries in ranked.values) {
      if (widget.groupBy == UsageCostGroupBy.utcDay) {
        entries.sort(
          (a, b) => (a.group.utcDay ?? 0).compareTo(b.group.utcDay ?? 0),
        );
      } else {
        entries.sort((a, b) {
          final byAmount = compareCostAmounts(
            b.amount.knownAmount,
            a.amount.knownAmount,
          );
          return byAmount == 0
              ? _groupLabel(
                  context,
                  a.group,
                ).compareTo(_groupLabel(context, b.group))
              : byAmount;
        });
      }
    }
    final ordered = [
      for (final currency in currencies)
        for (final entry in ranked[currency]!)
          (group: entry.group, amount: entry.amount, currency: currency),
      for (final group in [...withoutCurrency, ...missing])
        (group: group, amount: null, currency: null),
    ];
    final maxPage = ordered.isEmpty ? 0 : (ordered.length - 1) ~/ _pageSize;
    final page = _page.clamp(0, maxPage);
    final visible = ordered.skip(page * _pageSize).take(_pageSize);
    return Card.outlined(
      child: Padding(
        padding: const EdgeInsets.all(16),
        child: Column(
          crossAxisAlignment: CrossAxisAlignment.stretch,
          children: [
            Wrap(
              spacing: 16,
              runSpacing: 4,
              alignment: WrapAlignment.spaceBetween,
              crossAxisAlignment: WrapCrossAlignment.center,
              children: [
                Text(
                  l10n.costStatistics,
                  style: Theme.of(context).textTheme.titleLarge,
                ),
                DropdownButton<CostPeriod>(
                  value: widget.period,
                  items: [
                    DropdownMenuItem(
                      value: CostPeriod.allTime,
                      child: Text(l10n.costAllTime),
                    ),
                    DropdownMenuItem(
                      value: CostPeriod.lastWeek,
                      child: Text(l10n.costLastWeek),
                    ),
                  ],
                  onChanged: (value) {
                    if (value != null) widget.onPeriodChanged(value);
                  },
                ),
              ],
            ),
            if (widget.loading) const LinearProgressIndicator(),
            if (widget.error) Text(l10n.costReadFailed),
            if (data != null) ...[
              CostOverview(
                key: const ValueKey('statistics-dual-cost-overview'),
                costs: data.costs,
                layout: CostOverviewLayout.dashboard,
              ),
              for (final line in ledgerHealthLabels(
                context,
                pending: data.health.statisticsPending,
                gap: data.health.statisticsGap,
                readFailed: data.health.readFailed && !widget.error,
              ))
                Text(line),
              const Divider(height: 28),
              Wrap(
                spacing: 16,
                runSpacing: 10,
                crossAxisAlignment: WrapCrossAlignment.center,
                children: [
                  SegmentedButton<CostDimension>(
                    key: const ValueKey('statistics-cost-dimension'),
                    showSelectedIcon: false,
                    segments: [
                      ButtonSegment(
                        value: CostDimension.standard,
                        label: Text(l10n.costStandard),
                      ),
                      ButtonSegment(
                        value: CostDimension.actual,
                        label: Text(l10n.costActual),
                      ),
                    ],
                    selected: {_dimension},
                    onSelectionChanged: (selection) => setState(() {
                      _dimension = selection.single;
                      _page = 0;
                    }),
                  ),
                  DropdownButton<UsageCostGroupBy>(
                    key: const ValueKey('statistics-cost-group'),
                    value: widget.groupBy,
                    hint: Text(l10n.costGroupBy),
                    items: [
                      for (final group in UsageCostGroupBy.values)
                        DropdownMenuItem(
                          value: group,
                          child: Text(switch (group) {
                            UsageCostGroupBy.agent => l10n.costGroupAgent,
                            UsageCostGroupBy.account => l10n.costGroupAccount,
                            UsageCostGroupBy.model => l10n.costGroupModel,
                            UsageCostGroupBy.purpose => l10n.costGroupPurpose,
                            UsageCostGroupBy.utcDay => l10n.costGroupDay,
                          }),
                        ),
                    ],
                    onChanged: (value) {
                      if (value != null) widget.onGroupByChanged(value);
                    },
                  ),
                ],
              ),
              if (ordered.isEmpty) Text(l10n.costNoRecords),
              for (final (index, row) in visible.indexed) ...[
                if (row.currency != null &&
                    (index == 0 ||
                        ordered[page * _pageSize + index - 1].currency !=
                            row.currency))
                  Padding(
                    padding: const EdgeInsets.only(top: 12),
                    child: Text(
                      row.currency!,
                      style: Theme.of(context).textTheme.titleSmall,
                    ),
                  ),
                _CostRankRow(
                  label: _groupLabel(context, row.group),
                  totals: selected(row.group),
                  amount: row.amount,
                  percent: row.amount == null
                      ? 0
                      : costBarPercent(
                          row.amount!.knownAmount,
                          maxAmounts[row.currency]!,
                        ),
                ),
              ],
              if (maxPage > 0)
                Row(
                  mainAxisAlignment: MainAxisAlignment.end,
                  children: [
                    IconButton(
                      tooltip: MaterialLocalizations.of(context)
                          .previousPageTooltip,
                      onPressed: page > 0
                          ? () => setState(() => _page = page - 1)
                          : null,
                      icon: const Icon(Icons.chevron_left),
                    ),
                    Text('${page + 1}/${maxPage + 1}'),
                    IconButton(
                      tooltip: MaterialLocalizations.of(context)
                          .nextPageTooltip,
                      onPressed: page < maxPage
                          ? () => setState(() => _page = page + 1)
                          : null,
                      icon: const Icon(Icons.chevron_right),
                    ),
                  ],
                ),
            ],
          ],
        ),
      ),
    );
  }
}

String _groupLabel(BuildContext context, CostLedgerGroup group) {
  if (group.utcDay case final day?) {
    return DateFormat.yMMMd(context.l10n.localeName).format(
      DateTime.fromMillisecondsSinceEpoch(
        day * Duration.millisecondsPerDay,
        isUtc: true,
      ),
    );
  }
  if (group.id == null) return context.l10n.costUnattributed;
  return group.id!;
}

class _CostRankRow extends StatelessWidget {
  const _CostRankRow({
    required this.label,
    required this.totals,
    required this.amount,
    required this.percent,
  });
  final String label;
  final CostTotals totals;
  final CurrencyTotal? amount;
  final int percent;

  @override
  Widget build(BuildContext context) {
    final l10n = context.l10n;
    final amountLabel = amount == null
        ? switch (totals.completeness) {
            CostCompleteness.completeZero => l10n.costZero,
            CostCompleteness.empty => l10n.costNoRecords,
            _ => l10n.costUnknown,
          }
        : costCurrencyLabel(context, amount!);
    return Padding(
      padding: const EdgeInsets.symmetric(vertical: 6),
      child: Column(
        crossAxisAlignment: CrossAxisAlignment.start,
        children: [
          Row(
            crossAxisAlignment: CrossAxisAlignment.start,
            spacing: 12,
            children: [
              Expanded(child: Text(label)),
              Flexible(
                flex: 2,
                child: Align(
                  alignment: AlignmentDirectional.centerEnd,
                  child: Text(
                    amountLabel,
                    textAlign: TextAlign.end,
                    style: Theme.of(context).textTheme.titleSmall,
                  ),
                ),
              ),
            ],
          ),
          if (percent > 0)
            ExcludeSemantics(
              child: Row(
                children: [
                  Expanded(
                    flex: percent,
                    child: ColoredBox(
                      color: Theme.of(context).colorScheme.primary,
                      child: const SizedBox(height: 4),
                    ),
                  ),
                  if (percent < 100) Spacer(flex: 100 - percent),
                ],
              ),
            ),
          if (totals.completeness == CostCompleteness.partial)
            Text(l10n.costPartial),
          CostCoverageView(coverage: totals.coverage),
        ],
      ),
    );
  }
}

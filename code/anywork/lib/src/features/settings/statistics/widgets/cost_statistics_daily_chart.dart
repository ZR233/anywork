import 'package:anywork_client/statistics.dart';
import 'package:material_ui/material_ui.dart';
import 'package:intl/intl.dart';

import '../../../../domain/models/cost_ledger.dart';
import '../../../../l10n/studio_l10n.dart';
import '../../../../shared/billing/cost_format.dart';
import '../../../../shared/billing/cost_overview.dart';

/// Currency lanes have independent scales. Dates remain UTC, including near
/// midnight in a viewer's local timezone.
class CostStatisticsDailyChart extends StatelessWidget {
  const CostStatisticsDailyChart({
    required this.groups,
    required this.dimension,
    required this.showInlineCoverage,
    super.key,
  });

  final List<CostLedgerGroup> groups;
  final CostDimension dimension;
  final bool showInlineCoverage;

  @override
  Widget build(BuildContext context) {
    final byCurrency =
        <String, List<({CostLedgerGroup group, CurrencyTotal amount})>>{};
    final unpriced = <CostBreakdownRow>[];
    for (final (index, group) in groups.indexed) {
      final totals = dimension.of(group.costs);
      if (totals.amounts.isEmpty) {
        unpriced.add(
          CostBreakdownRow(
            id: group.utcDay?.toString() ?? 'unattributed-$index',
            label: group.utcDay == null
                ? context.l10n.costUnattributed
                : _date(context, group.utcDay!),
            costs: group.costs,
          ),
        );
      }
      for (final amount in totals.amounts) {
        (byCurrency[amount.currency] ??= []).add((
          group: group,
          amount: amount,
        ));
      }
    }
    final currencies = byCurrency.keys.toList()..sort(compareCostCurrencies);
    return Column(
      crossAxisAlignment: CrossAxisAlignment.stretch,
      spacing: 16,
      children: [
        if (groups.isEmpty) Text(context.l10n.costNoRecords),
        for (final currency in currencies)
          Builder(
            builder: (context) {
              final entries = byCurrency[currency]!
                ..sort(
                  (a, b) =>
                      (a.group.utcDay ?? 0).compareTo(b.group.utcDay ?? 0),
                );
              final maximum = entries
                  .map((entry) => entry.amount.knownAmount)
                  .reduce((a, b) => compareCostAmounts(a, b) >= 0 ? a : b);
              return Column(
                crossAxisAlignment: CrossAxisAlignment.start,
                spacing: 8,
                children: [
                  Text(
                    '$currency · ${sumCostAmounts(entries.map((e) => e.amount.knownAmount))}',
                  ),
                  SingleChildScrollView(
                    scrollDirection: Axis.horizontal,
                    child: Row(
                      crossAxisAlignment: CrossAxisAlignment.end,
                      spacing: 8,
                      children: [
                        for (final entry in entries)
                          Tooltip(
                            message:
                                '${entry.group.utcDay == null ? context.l10n.costUnattributed : _date(context, entry.group.utcDay!)} · ${costCurrencyLabel(context, entry.amount)}'
                                '${showInlineCoverage ? ' · ${costCoverageRatio(context, dimension.of(entry.group.costs).coverage)}' : ''}',
                            child: Semantics(
                              label:
                                  '${entry.group.utcDay} $currency ${entry.amount.knownAmount}',
                              child: SizedBox(
                                width: 64,
                                child: Column(
                                  mainAxisAlignment: MainAxisAlignment.end,
                                  children: [
                                    SizedBox(
                                      height: 144,
                                      child: Align(
                                        alignment: Alignment.bottomCenter,
                                        child: Container(
                                          key: ValueKey(
                                            'statistics-day:$currency/${entry.group.utcDay}',
                                          ),
                                          width: 32,
                                          height:
                                              144 *
                                              costBarPercent(
                                                entry.amount.knownAmount,
                                                maximum,
                                              ) /
                                              100,
                                          decoration: BoxDecoration(
                                            color: Theme.of(context)
                                                .colorScheme
                                                .primary,
                                            borderRadius:
                                                const BorderRadius.vertical(
                                                  top: Radius.circular(4),
                                                ),
                                          ),
                                        ),
                                      ),
                                    ),
                                    const SizedBox(height: 6),
                                    Text(
                                      entry.group.utcDay == null
                                          ? '—'
                                          : DateFormat.Md(
                                              context.l10n.localeName,
                                            ).format(
                                              DateTime.fromMillisecondsSinceEpoch(
                                                entry.group.utcDay! *
                                                    Duration.millisecondsPerDay,
                                                isUtc: true,
                                              ),
                                            ),
                                    ),
                                  ],
                                ),
                              ),
                            ),
                          ),
                      ],
                    ),
                  ),
                ],
              );
            },
          ),
        if (unpriced.isNotEmpty)
          CostBreakdownBarList(
            rows: unpriced,
            dimension: dimension,
            collapseUnpriced: true,
          ),
      ],
    );
  }

  String _date(BuildContext context, int day) =>
      DateFormat.yMMMd(context.l10n.localeName).format(
        DateTime.fromMillisecondsSinceEpoch(
          day * Duration.millisecondsPerDay,
          isUtc: true,
        ),
      );
}

import 'package:anywork_client/statistics.dart';
import 'package:anywork_client/models.dart' show StudioAgentView;
import 'package:material_ui/material_ui.dart';
import 'package:intl/intl.dart';

import '../../../../app/theme/studio_tokens.dart';
import '../../../../domain/models/cost_ledger.dart';
import '../../../../l10n/studio_l10n.dart';
import '../../../../shared/billing/cost_format.dart';
import '../../../../shared/billing/cost_overview.dart';
import '../../../../shared/account_display_label.dart';
import 'cost_statistics_daily_chart.dart';

enum CostPeriod { today, lastWeek, last30Days, allTime }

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
    this.snapshotGroupBy,
    this.accountNames = const {},
    this.agents = const [],
  });

  final CostLedgerProjection? projection;
  final bool loading;
  final bool error;
  final UsageCostGroupBy groupBy;
  // Retained data may belong to the previous grouping until the new query
  // completes. Its labels/chart must keep their original meaning.
  final UsageCostGroupBy? snapshotGroupBy;
  final CostPeriod period;
  final Map<String, String> accountNames;
  final List<StudioAgentView> agents;
  final ValueChanged<UsageCostGroupBy> onGroupByChanged;
  final ValueChanged<CostPeriod> onPeriodChanged;

  @override
  State<CostStatisticsPanel> createState() => _CostStatisticsPanelState();
}

class _CostStatisticsPanelState extends State<CostStatisticsPanel> {
  CostDimension _dimension = CostDimension.standard;
  bool _showCoverage = false;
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

  CostBreakdownRow _row(
    BuildContext context,
    CostLedgerGroup group,
    int index,
  ) {
    final groupBy = widget.snapshotGroupBy ?? widget.groupBy;
    final agent = group.agent == null
        ? null
        : widget.agents
              .where(
                (agent) =>
                    agent.sessionId == group.agent!.sessionId &&
                    agent.agentId == group.agent!.agentId,
              )
              .firstOrNull;
    var label = group.id ?? context.l10n.costUnattributed;
    if (groupBy == UsageCostGroupBy.utcDay && group.utcDay != null) {
      label = DateFormat.yMMMd(context.l10n.localeName).format(
        DateTime.fromMillisecondsSinceEpoch(
          group.utcDay! * Duration.millisecondsPerDay,
          isUtc: true,
        ),
      );
    } else if (groupBy == UsageCostGroupBy.account) {
      label = group.id == null
          ? context.l10n.costUnattributed
          : accountDisplayLabel(
                  accountId: group.id!,
                  currentName: widget.accountNames[group.id],
                ) ??
                context.l10n.accountUnavailable;
    } else if (groupBy == UsageCostGroupBy.agent && agent != null) {
      label = agent.task.isEmpty ? agent.agentId : agent.task;
    }
    return CostBreakdownRow(
      id: group.id ?? group.utcDay?.toString() ?? 'unattributed-$index',
      label: label,
      costs: group.costs,
      primary:
          groupBy == UsageCostGroupBy.agent && (agent?.isRootAgent ?? false),
      indented:
          groupBy == UsageCostGroupBy.agent && (agent?.isChildAgent ?? false),
      tag: groupBy == UsageCostGroupBy.agent
          ? agent?.frozenModel?.modelId
          : null,
      role:
          groupBy == UsageCostGroupBy.agent &&
              agent?.isChildAgent == true &&
              agent!.role.trim().isNotEmpty
          ? agent.role.trim()
          : null,
    );
  }

  @override
  Widget build(BuildContext context) {
    final l10n = context.l10n;
    final data = widget.projection;
    final byDay =
        (widget.snapshotGroupBy ?? widget.groupBy) == UsageCostGroupBy.utcDay;
    final groups = [...?data?.groups];
    // Page groups, not individual currency entries. A multi-currency group
    // always remains intact. All amount comparisons retain decimal precision.
    groups.sort((a, b) {
      if (byDay) return (a.utcDay ?? 0).compareTo(b.utcDay ?? 0);
      final aa = [..._dimension.of(a.costs).amounts]
        ..sort((a, b) => compareCostCurrencies(a.currency, b.currency));
      final bb = [..._dimension.of(b.costs).amounts]
        ..sort((a, b) => compareCostCurrencies(a.currency, b.currency));
      if (aa.isEmpty || bb.isEmpty) {
        if (aa.isEmpty != bb.isEmpty) return aa.isEmpty ? 1 : -1;
      } else {
        final currency = compareCostCurrencies(
          aa.first.currency,
          bb.first.currency,
        );
        if (currency != 0) return currency;
        final amount = compareCostAmounts(
          bb.first.knownAmount,
          aa.first.knownAmount,
        );
        if (amount != 0) return amount;
      }
      return (a.id ?? '').compareTo(b.id ?? '');
    });
    final pageCount = groups.isEmpty
        ? 1
        : (groups.length + _pageSize - 1) ~/ _pageSize;
    final page = _page.clamp(0, pageCount - 1);
    final visible = groups.skip(page * _pageSize).take(_pageSize).toList();
    final rows = [
      for (final (index, group) in visible.indexed) _row(context, group, index),
    ];
    return Card.outlined(
      clipBehavior: Clip.antiAlias,
      child: Stack(
        children: [
          Padding(
            padding: const EdgeInsets.all(16),
            child: Column(
              crossAxisAlignment: CrossAxisAlignment.stretch,
              spacing: 16,
              children: [
                SingleChildScrollView(
                  scrollDirection: Axis.horizontal,
                  child: SegmentedButton<CostPeriod>(
                    key: const ValueKey('statistics-cost-period'),
                    showSelectedIcon: false,
                    segments: [
                      ButtonSegment(
                        value: CostPeriod.today,
                        label: Text(l10n.costToday),
                      ),
                      ButtonSegment(
                        value: CostPeriod.lastWeek,
                        label: Text(l10n.costLastWeek),
                      ),
                      ButtonSegment(
                        value: CostPeriod.last30Days,
                        label: Text(l10n.costLastMonth),
                      ),
                      ButtonSegment(
                        value: CostPeriod.allTime,
                        label: Text(l10n.costAllTime),
                      ),
                    ],
                    selected: {widget.period},
                    onSelectionChanged: (values) =>
                        widget.onPeriodChanged(values.single),
                  ),
                ),
                if (widget.error) Text(l10n.costReadFailed),
                if (data == null && widget.loading)
                  const SizedBox(
                    height: 24,
                    child: Center(child: CircularProgressIndicator()),
                  )
                else if (data == null)
                  Text(l10n.costNoRecords),
                if (data != null) ...[
                  AnimatedOpacity(
                    opacity: widget.loading ? 0.62 : 1,
                    duration: const Duration(milliseconds: 150),
                    child: CostDualKpiStrip(
                      key: const ValueKey('statistics-dual-cost-overview'),
                      costs: data.costs,
                      selected: _dimension,
                      onSelected: (value) => setState(() {
                        _dimension = value;
                        _page = 0;
                      }),
                    ),
                  ),
                  Wrap(
                    alignment: WrapAlignment.spaceBetween,
                    spacing: 16,
                    runSpacing: 8,
                    crossAxisAlignment: WrapCrossAlignment.center,
                    children: [
                      Wrap(
                        key: const ValueKey('statistics-cost-group'),
                        spacing: 8,
                        runSpacing: 8,
                        children: [
                          for (final group in [
                            UsageCostGroupBy.model,
                            UsageCostGroupBy.account,
                            UsageCostGroupBy.purpose,
                            UsageCostGroupBy.agent,
                            UsageCostGroupBy.utcDay,
                          ])
                            ChoiceChip(
                              key: ValueKey(
                                'statistics-cost-group-${group.name}',
                              ),
                              label: Text(switch (group) {
                                UsageCostGroupBy.agent => l10n.costGroupAgent,
                                UsageCostGroupBy.account =>
                                  l10n.costGroupAccount,
                                UsageCostGroupBy.model => l10n.costGroupModel,
                                UsageCostGroupBy.purpose =>
                                  l10n.costGroupPurpose,
                                UsageCostGroupBy.utcDay => l10n.costGroupDay,
                              }),
                              selected: widget.groupBy == group,
                              onSelected: (_) => widget.onGroupByChanged(group),
                            ),
                        ],
                      ),
                      InkWell(
                        borderRadius: BorderRadius.circular(StudioRadii.md),
                        onTap: () =>
                            setState(() => _showCoverage = !_showCoverage),
                        child: Row(
                          mainAxisSize: MainAxisSize.min,
                          children: [
                            Flexible(child: Text(l10n.costTelemetryTitle)),
                            Semantics(
                              label: l10n.costTelemetryTitle,
                              child: Switch(
                                value: _showCoverage,
                                onChanged: (value) =>
                                    setState(() => _showCoverage = value),
                              ),
                            ),
                          ],
                        ),
                      ),
                    ],
                  ),
                  if (byDay)
                    CostStatisticsDailyChart(
                      groups: visible,
                      dimension: _dimension,
                      showInlineCoverage: _showCoverage,
                    )
                  else
                    CostBreakdownBarList(
                      rows: rows,
                      dimension: _dimension,
                      showInlineCoverage: _showCoverage,
                      collapseUnpriced: true,
                    ),
                  const Divider(height: 1),
                  CostTelemetryDrawer(
                    title: l10n.costLedgerDiagnostics,
                    costs: data.costs,
                    extraLines: ledgerHealthLabels(
                      context,
                      pending: data.health.statisticsPending,
                      gap: data.health.statisticsGap,
                      readFailed: data.health.readFailed,
                    ),
                  ),
                  Wrap(
                    key: const ValueKey('statistics-cost-range'),
                    alignment: WrapAlignment.spaceBetween,
                    crossAxisAlignment: WrapCrossAlignment.center,
                    children: [
                      Text(
                        l10n.statisticsItemRange(
                          groups.isEmpty ? 0 : page * _pageSize + 1,
                          ((page + 1) * _pageSize).clamp(0, groups.length),
                          groups.length,
                        ),
                      ),
                      Wrap(
                        crossAxisAlignment: WrapCrossAlignment.center,
                        children: [
                          IconButton(
                            tooltip: l10n.statisticsPreviousPage,
                            onPressed: page > 0
                                ? () => setState(() => _page = page - 1)
                                : null,
                            icon: const Icon(Icons.chevron_left),
                          ),
                          Text(
                            l10n.statisticsPageNumber(
                              groups.isEmpty ? 0 : page + 1,
                              groups.isEmpty ? 0 : pageCount,
                            ),
                          ),
                          IconButton(
                            tooltip: l10n.statisticsNextPage,
                            onPressed: page + 1 < pageCount
                                ? () => setState(() => _page = page + 1)
                                : null,
                            icon: const Icon(Icons.chevron_right),
                          ),
                        ],
                      ),
                    ],
                  ),
                ],
              ],
            ),
          ),
          if (widget.loading)
            const Positioned(
              top: 0,
              left: 0,
              right: 0,
              child: LinearProgressIndicator(minHeight: 2),
            ),
        ],
      ),
    );
  }
}

import 'package:anywork/src/features/settings/statistics/state/statistics_view_state.dart';
import 'package:anywork/src/features/settings/statistics/views/statistics_view.dart';
import 'package:anywork_client/statistics.dart';
import 'package:anywork/src/domain/models/cost_ledger.dart';
import 'package:anywork/src/features/settings/statistics/widgets/cost_statistics_panel.dart';

import '../../../billing/previews/billing_preview_fixtures.dart';

import 'package:flutter/widget_previews.dart';
import 'package:material_ui/material_ui.dart';

import '../../accounts/previews/account_preview_host.dart';
import 'statistics_preview_fixtures.dart';

@Preview(
  name: '请求档位 · 标准 / Fast / Ultrafast · 宽屏',
  group: 'Settings · Statistics',
  size: Size(1320, 1000),
)
Widget statisticsServiceTiersZhWidePreview() => statisticsServiceTiersPreview();

@Preview(
  name: '性能统计 · 最近 3,000 条有效样本 · 中文宽屏',
  group: 'Settings · Statistics',
  size: Size(1180, 900),
)
Widget statisticsPerformanceZhWidePreview() => accountPreviewHost(
  (_) => _StatisticsScenario(snapshot: statisticsServiceTierSnapshot()),
  scenarioIdentity: 'statistics-performance-wide',
);

@Preview(
  name: '性能统计 · 最近 3,000 条有效样本 · 窄屏',
  group: 'Settings · Statistics',
  size: Size(420, 1100),
)
Widget statisticsPerformanceZhCompactPreview() => accountPreviewHost(
  (_) => _StatisticsScenario(snapshot: statisticsServiceTierSnapshot()),
  scenarioIdentity: 'statistics-performance-compact',
);

@Preview(
  name: 'Request tiers · Standard / Fast / Ultrafast · Wide',
  group: 'Settings · Statistics',
  size: Size(1320, 1000),
)
Widget statisticsServiceTiersEnWidePreview() =>
    statisticsServiceTiersPreview(locale: const Locale('en'));

@Preview(
  name: '请求档位 · 可组合历史筛选 · 窄屏',
  group: 'Settings · Statistics',
  size: Size(420, 1200),
)
Widget statisticsServiceTiersZhCompactPreview() =>
    statisticsServiceTiersPreview();

@Preview(
  name: 'Request tiers · Combined history filters · Compact',
  group: 'Settings · Statistics',
  size: Size(420, 1200),
)
Widget statisticsServiceTiersEnCompactPreview() =>
    statisticsServiceTiersPreview(locale: const Locale('en'));

@Preview(
  name: '调用记录 · 分页交互 · 宽屏',
  group: 'Settings · Statistics',
  size: Size(1320, 900),
)
Widget statisticsPaginationZhWidePreview() => statisticsPaginationPreview();

@Preview(
  name: '调用记录 · 分页交互 · 窄屏',
  group: 'Settings · Statistics',
  size: Size(420, 900),
)
Widget statisticsPaginationZhCompactPreview() => statisticsPaginationPreview();

@Preview(
  name: '调用记录 · AGY 词元明细',
  group: 'Settings · Statistics',
  size: Size(1320, 900),
)
Widget statisticsUsageDetailsPreview() => accountPreviewHost(
  (_) => _StatisticsScenario(
    initialSection: StatisticsSection.history,
    snapshot: statisticsUsageSnapshot(),
  ),
  scenarioIdentity: 'statistics-usage-details',
);

@Preview(
  name: '三分页 · 费用默认页 · 多币种与未计价',
  group: 'Settings · Statistics',
  size: Size(1320, 1000),
)
Widget statisticsCostsPreview() => accountPreviewHost(
  (_) => const _StatisticsScenario(
    initialSection: StatisticsSection.costs,
    initialCostPeriod: CostPeriod.lastWeek,
  ),
  scenarioIdentity: 'statistics-costs',
);

@Preview(
  name: '费用 · 今天 · 宽屏',
  group: 'Settings · Statistics',
  size: Size(1320, 1000),
)
Widget statisticsTodayCostsPreview() => accountPreviewHost(
  (_) => const _StatisticsScenario(
    initialSection: StatisticsSection.costs,
    initialCostPeriod: CostPeriod.today,
  ),
  scenarioIdentity: 'statistics-today-costs',
);

@Preview(
  name: '三分页 · 按日柱状图 · 窄屏',
  group: 'Settings · Statistics',
  size: Size(420, 1000),
)
Widget statisticsDailyCostsPreview() => accountPreviewHost(
  (_) => const _StatisticsScenario(
    initialSection: StatisticsSection.costs,
    initialCostGroup: UsageCostGroupBy.utcDay,
  ),
  scenarioIdentity: 'statistics-costs-daily',
);

@Preview(
  name: '历史筛选 · 短窗 · 1.5 倍字号',
  group: 'Settings · Statistics',
  size: Size(420, 520),
)
Widget statisticsHistoryShortZhPreview() =>
    statisticsPaginationPreview(textScale: 1.5);

@Preview(
  name: 'History filters · Short window · 1.5x text',
  group: 'Settings · Statistics',
  size: Size(420, 520),
)
Widget statisticsHistoryShortEnPreview() =>
    statisticsPaginationPreview(locale: const Locale('en'), textScale: 1.5);

Widget statisticsServiceTiersPreview({Locale locale = const Locale('zh')}) =>
    accountPreviewHost(
      (_) => const _StatisticsScenario(),
      scenarioIdentity: 'statistics-request-tiers',
      locale: locale,
    );

Widget statisticsPaginationPreview({
  Locale locale = const Locale('zh'),
  double textScale = 1,
}) => accountPreviewHost(
  (_) => const _StatisticsPaginationScenario(),
  scenarioIdentity: 'statistics-pagination',
  locale: locale,
  textScale: textScale,
);

/// Derives the presentation state from preview-only interaction values; page
/// clamping reuses the production [StatisticsViewState] helpers instead of a
/// preview-local pagination algorithm.
StatisticsViewState _statisticsPreviewState({
  required StatisticsSnapshot snapshot,
  required bool refreshing,
  required String? modelFilter,
  required String? effortFilter,
  required String? serviceTierFilter,
  required bool mismatchesOnly,
  required StatisticsSection section,
  required int summaryPageIndex,
  required int historyPageIndex,
}) {
  final filteredHistory = _filteredPreviewHistory(
    snapshot.history,
    modelFilter: modelFilter,
    effortFilter: effortFilter,
    serviceTierFilter: serviceTierFilter,
    mismatchesOnly: mismatchesOnly,
  );
  return StatisticsViewState(
    repository: StatisticsRepositoryState(
      snapshot: snapshot,
      connection: StatisticsConnectionState(
        phase: refreshing
            ? StatisticsConnectionPhase.reconnecting
            : StatisticsConnectionPhase.ready,
      ),
    ),
    modelFilter: modelFilter,
    effortFilter: effortFilter,
    serviceTierFilter: serviceTierFilter,
    mismatchesOnly: mismatchesOnly,
    filteredHistory: filteredHistory,
    section: section,
    summaryPageIndex: summaryPageIndex.clamp(
      0,
      StatisticsViewState.pagesFor(snapshot.summaries.length) - 1,
    ),
    historyPageIndex: historyPageIndex.clamp(
      0,
      StatisticsViewState.pagesFor(filteredHistory.length) - 1,
    ),
  );
}

List<StatisticsSample> _filteredPreviewHistory(
  List<StatisticsSample> history, {
  required String? modelFilter,
  required String? effortFilter,
  required String? serviceTierFilter,
  required bool mismatchesOnly,
}) => history
    .where(
      (sample) =>
          (modelFilter == null || sample.filterKey == modelFilter) &&
          (effortFilter == null || sample.effortKey == effortFilter) &&
          (serviceTierFilter == null ||
              sample.serviceTierKey == serviceTierFilter) &&
          (!mismatchesOnly ||
              sample.modelMatchState == StatisticsModelMatchState.mismatched),
    )
    .toList(growable: false);

/// Only fixture interaction state lives here; all layout is the production View.
class _StatisticsScenario extends StatefulWidget {
  const _StatisticsScenario({
    this.initialSection = StatisticsSection.summaries,
    this.snapshot,
    this.initialCostGroup = UsageCostGroupBy.model,
    this.initialCostPeriod = CostPeriod.today,
  });

  final UsageCostGroupBy initialCostGroup;
  final CostPeriod initialCostPeriod;
  final StatisticsSection initialSection;
  final StatisticsSnapshot? snapshot;

  @override
  State<_StatisticsScenario> createState() => _StatisticsScenarioState();
}

class _StatisticsScenarioState extends State<_StatisticsScenario> {
  late final _snapshot = widget.snapshot ?? statisticsServiceTierSnapshot();
  late StatisticsSection _section = widget.initialSection;
  int _summaryPageIndex = 0;
  int _historyPageIndex = 0;
  String? _model;
  String? _effort;
  String? _tier;
  bool _mismatchesOnly = false;
  late var _costPeriod = widget.initialCostPeriod;
  late var _costGroup = widget.initialCostGroup;

  @override
  Widget build(BuildContext context) => StatisticsView(
    state: _statisticsPreviewState(
      snapshot: _snapshot,
      refreshing: false,
      modelFilter: _model,
      effortFilter: _effort,
      serviceTierFilter: _tier,
      mismatchesOnly: _mismatchesOnly,
      section: _section,
      summaryPageIndex: _summaryPageIndex,
      historyPageIndex: _historyPageIndex,
    ),
    costStatistics: CostStatisticsPanel(
      projection: _previewCostProjection(_costGroup, _costPeriod),
      loading: false,
      error: false,
      groupBy: _costGroup,
      period: _costPeriod,
      accountNames: const {'preview-account': 'ChatGPT · Preview'},
      onGroupByChanged: (value) => setState(() => _costGroup = value),
      onPeriodChanged: (value) => setState(() => _costPeriod = value),
    ),
    onOpenHistoryForModel: (key) => setState(() {
      _model = key;
      _effort = null;
      _tier = null;
      _mismatchesOnly = false;
      _section = StatisticsSection.history;
      _historyPageIndex = 0;
    }),
    visible: true,
    onModelChanged: (value) => setState(() {
      _model = value;
      _historyPageIndex = 0;
    }),
    onEffortChanged: (value) => setState(() {
      _effort = value;
      _historyPageIndex = 0;
    }),
    onServiceTierChanged: (value) => setState(() {
      _tier = value;
      _historyPageIndex = 0;
    }),
    onMismatchesOnlyChanged: (value) => setState(() {
      _mismatchesOnly = value;
      _historyPageIndex = 0;
    }),
    // 固定数据演示：刷新按钮可点击，但不改变合成结果（仅视觉）。
    onRefresh: () {},
    onSectionChanged: (section) => setState(() => _section = section),
    onPageChanged: (page) => setState(() {
      if (_section == StatisticsSection.summaries) {
        _summaryPageIndex = page;
      } else {
        _historyPageIndex = page;
      }
    }),
  );
}

/// Paged history scenario. The first screen lands on the history section so
/// the pagination controls are visible immediately; refresh briefly shows the
/// production busy state, then adopts another fixed synthetic result.
class _StatisticsPaginationScenario extends StatefulWidget {
  const _StatisticsPaginationScenario();

  @override
  State<_StatisticsPaginationScenario> createState() =>
      _StatisticsPaginationScenarioState();
}

class _StatisticsPaginationScenarioState
    extends State<_StatisticsPaginationScenario> {
  final _fixtures = statisticsPaginationFixtures();
  late StatisticsSnapshot _snapshot = _fixtures.snapshot;
  StatisticsSection _section = StatisticsSection.history;
  int _summaryPageIndex = 0;
  int _historyPageIndex = 0;
  String? _model;
  String? _effort;
  String? _tier;
  bool _mismatchesOnly = false;
  bool _refreshing = false;
  var _costPeriod = CostPeriod.lastWeek;
  var _costGroup = UsageCostGroupBy.model;

  Future<void> _refresh() async {
    if (_refreshing) return;
    setState(() => _refreshing = true);
    // Preview-only action feedback: a short delay, then adopt the second
    // fixed fixture. No timers, no network; guarded against unmount.
    await Future<void>.delayed(const Duration(milliseconds: 600));
    if (!mounted) return;
    setState(() {
      _snapshot = _fixtures.refreshedSnapshot;
      _refreshing = false;
    });
  }

  @override
  Widget build(BuildContext context) => StatisticsView(
    state: _statisticsPreviewState(
      snapshot: _snapshot,
      refreshing: _refreshing,
      modelFilter: _model,
      effortFilter: _effort,
      serviceTierFilter: _tier,
      mismatchesOnly: _mismatchesOnly,
      section: _section,
      summaryPageIndex: _summaryPageIndex,
      historyPageIndex: _historyPageIndex,
    ),
    costStatistics: CostStatisticsPanel(
      projection: _previewCostProjection(_costGroup, _costPeriod),
      loading: false,
      error: false,
      groupBy: _costGroup,
      period: _costPeriod,
      accountNames: const {'preview-account': 'ChatGPT · Preview'},
      onGroupByChanged: (value) => setState(() => _costGroup = value),
      onPeriodChanged: (value) => setState(() => _costPeriod = value),
    ),
    onOpenHistoryForModel: (key) => setState(() {
      _model = key;
      _effort = null;
      _tier = null;
      _mismatchesOnly = false;
      _section = StatisticsSection.history;
      _historyPageIndex = 0;
    }),
    visible: true,
    onModelChanged: (value) => setState(() {
      _model = value;
      _historyPageIndex = 0;
    }),
    onEffortChanged: (value) => setState(() {
      _effort = value;
      _historyPageIndex = 0;
    }),
    onServiceTierChanged: (value) => setState(() {
      _tier = value;
      _historyPageIndex = 0;
    }),
    onMismatchesOnlyChanged: (value) => setState(() {
      _mismatchesOnly = value;
      _historyPageIndex = 0;
    }),
    onRefresh: _refresh,
    onSectionChanged: (section) => setState(() => _section = section),
    onPageChanged: (page) => setState(() {
      if (_section == StatisticsSection.summaries) {
        _summaryPageIndex = page;
      } else {
        _historyPageIndex = page;
      }
    }),
  );
}

// Hand-calculated fixture: USD 7+6+5+4+3=25, actual 1+2+3+4+5=15;
// CNY stays independent at 2 / 1. Two unknown groups remain unpriced.
CostLedgerProjection _previewCostProjection(
  UsageCostGroupBy group,
  CostPeriod period,
) {
  final byDay = group == UsageCostGroupBy.utcDay;
  if (period == CostPeriod.today) {
    final costs = CostSummary(
      standard: previewPriced('0.68'),
      actual: previewPriced('0.12'),
    );
    return (
      revision: BigInt.one,
      costs: costs,
      health: const StatisticsHealth(),
      groups: [
        (
          id: byDay
              ? null
              : group == UsageCostGroupBy.account
              ? 'preview-account'
              : 'model-0',
          utcDay: byDay ? 20756 : null,
          agent: null,
          costs: costs,
        ),
      ],
    );
  }

  CostTotals totals(String usd, String? cny) => CostTotals(
    amounts: [
      ...previewPriced(usd).amounts,
      if (cny != null) ...previewPriced(cny, currency: 'CNY').amounts,
    ],
    coverage: previewPriced(usd).coverage,
    completeness: CostCompleteness.partial,
  );
  return (
    revision: BigInt.one,
    costs: CostSummary(standard: totals('25', '2'), actual: totals('15', '1')),
    health: const StatisticsHealth(),
    groups: [
      for (var i = 0; i < 7; i++)
        (
          id: byDay
              ? null
              : group == UsageCostGroupBy.account
              ? 'preview-account-$i'
              : 'model-$i',
          utcDay: byDay ? 20750 + i : null,
          agent: null,
          costs: i < 5
              ? CostSummary(
                  standard: totals('${7 - i}', i == 0 ? '2' : null),
                  actual: totals('${i + 1}', i == 0 ? '1' : null),
                )
              : const CostSummary(
                  standard: previewUnknown,
                  actual: previewUnknown,
                ),
        ),
    ],
  );
}

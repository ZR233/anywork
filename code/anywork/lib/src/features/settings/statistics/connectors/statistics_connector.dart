import 'package:anywork_client/models.dart'
    show UsageCostGroupBy, StudioAgentView;

import '../../../../domain/models/cost_ledger.dart';
import '../../../../presentation/providers/account_domains.dart';
import '../../../../presentation/providers/project_store.dart';
import '../../../../presentation/providers/cost_ledger_provider.dart';
import '../widgets/cost_statistics_panel.dart';

import 'package:material_ui/material_ui.dart';
import 'package:flutter_riverpod/flutter_riverpod.dart';

import '../state/statistics_view_state.dart';
import '../view_models/statistics_view_model.dart';
import '../views/statistics_view.dart';

({int? startUtc, int? endUtc}) costPeriodTimeRange(
  CostPeriod period,
  DateTime now,
) {
  final localNow = now.isUtc ? now.toLocal() : now;
  final nowUtc = localNow.toUtc().millisecondsSinceEpoch ~/ 1000;
  switch (period) {
    case CostPeriod.today:
      final localMidnight = DateTime(
        localNow.year,
        localNow.month,
        localNow.day,
      );
      final startUtc = localMidnight.toUtc().millisecondsSinceEpoch ~/ 1000;
      // The ledger end is exclusive. Include the current second and keep the
      // interval nonempty even at midnight or across a local clock change.
      final endUtc = nowUtc >= startUtc ? nowUtc + 1 : startUtc + 1;
      return (startUtc: startUtc, endUtc: endUtc);
    case CostPeriod.lastWeek:
      return (
        startUtc: nowUtc - const Duration(days: 7).inSeconds,
        endUtc: nowUtc,
      );
    case CostPeriod.last30Days:
      return (
        startUtc: nowUtc - const Duration(days: 30).inSeconds,
        endUtc: nowUtc,
      );
    case CostPeriod.allTime:
      return (startUtc: null, endUtc: null);
  }
}

/// Connects shell-provided visibility to the SDK-only repository demand lease.
///
/// Every panel subscribes to its own projection and keeps the pure child it
/// already built while that projection is unchanged, so a publication that
/// touches one partition never rebuilds another panel or an unchanged row.
class StatisticsConnector extends ConsumerStatefulWidget {
  const StatisticsConnector({
    required this.visible,
    this.now = DateTime.now,
    super.key,
  });

  final bool visible;
  final DateTime Function() now;

  @override
  ConsumerState<StatisticsConnector> createState() =>
      _StatisticsConnectorState();
}

class _StatisticsConnectorState extends ConsumerState<StatisticsConnector> {
  var _groupBy = UsageCostGroupBy.model;
  var _period = CostPeriod.today;
  late DateTime _now = widget.now();

  CostLedgerProjection? _lastProjection;
  UsageCostGroupBy? _lastGroupBy;
  CostPeriod? _lastPeriod;

  CostLedgerQuery get _query {
    final range = costPeriodTimeRange(_period, _now);
    return (
      sessionId: null,
      groupBy: _groupBy,
      startUtc: range.startUtc,
      endUtc: range.endUtc,
    );
  }

  @override
  void initState() {
    super.initState();
    _applyVisibility();
  }

  @override
  void didUpdateWidget(covariant StatisticsConnector oldWidget) {
    super.didUpdateWidget(oldWidget);
    if (!oldWidget.visible && widget.visible) _now = widget.now();
    if (oldWidget.visible != widget.visible) _applyVisibility();
  }

  void _applyVisibility() {
    WidgetsBinding.instance.addPostFrameCallback((_) {
      if (!mounted) return;
      ref.read(statisticsViewModelProvider.notifier).setVisible(widget.visible);
    });
  }

  void _onGroupByChanged(UsageCostGroupBy value) =>
      setState(() => _groupBy = value);

  void _onPeriodChanged(CostPeriod value) => setState(() {
    _period = value;
    _now = widget.now();
  });

  void _refresh() {
    final section = ref.read(statisticsViewModelProvider).section;
    final isCosts = section == StatisticsSection.costs;
    setState(() => _now = widget.now());
    if (widget.visible && isCosts) ref.invalidate(costLedgerProvider(_query));
    if (!isCosts) ref.read(statisticsViewModelProvider.notifier).refresh();
  }

  @override
  Widget build(BuildContext context) {
    // The shell subscribes to the partition and the window only; the ledger
    // demand follows the costs partition and never the performance material.
    final section = ref.watch(
      statisticsViewModelProvider.select((state) => state.section),
    );
    final window = ref.watch(
      statisticsViewModelProvider.select((state) => state.window),
    );
    final showsCosts = widget.visible && section == StatisticsSection.costs;
    final query = _query;
    final ledger = showsCosts ? ref.watch(costLedgerProvider(query)) : null;
    if (ledger?.value case final projection?) {
      _lastProjection = projection;
      _lastGroupBy = _groupBy;
      _lastPeriod = _period;
    }
    // Retain the previous result while switching periods, but not after a
    // different period's query fails: its amounts do not describe this view.
    final reuseLastProjection =
        ledger != null &&
        ledger.value == null &&
        _lastProjection != null &&
        (!ledger.hasError || _lastPeriod == _period);
    final displayProjection = reuseLastProjection
        ? _lastProjection
        : ledger?.value;
    // These are display projections only. Do not acquire unrelated directory
    // demands while the costs pane is hidden.
    final displayGroup = reuseLastProjection ? _lastGroupBy : _groupBy;
    final needsAccountNames =
        widget.visible &&
        ((displayProjection != null &&
                displayGroup == UsageCostGroupBy.account) ||
            section != StatisticsSection.costs);
    final accountNames = needsAccountNames
        ? ref.watch(accountDisplayNamesProvider)
        : const <String, String>{};
    final showAgents =
        displayProjection != null && displayGroup == UsageCostGroupBy.agent;
    if (showAgents) ref.watch(agentDirectoryDemandProvider);
    final agents = showAgents
        ? ref.watch(projectStoreProvider).agents?.values.toList() ??
              const <StudioAgentView>[]
        : const <StudioAgentView>[];
    return StatisticsPageScaffold(
      header: _StatisticsHeaderSlot(
        visible: widget.visible,
        // 复用本次 build 已观察的分区状态：页头不再重复订阅同一 provider。
        isCosts: section == StatisticsSection.costs,
        costRefreshing: ledger?.isLoading ?? false,
        onRefresh: _refresh,
      ),
      toolbar: _StatisticsToolbarSlot(accountNames: accountNames),
      footer: section == StatisticsSection.costs
          ? null
          : const _StatisticsPaginationSlot(),
      child: _StatisticsBodySlot(
        window: window,
        accountNames: accountNames,
        costStatistics: ledger == null
            ? null
            : CostStatisticsPanel(
                projection: displayProjection,
                snapshotGroupBy: displayGroup,
                accountNames: accountNames,
                agents: agents,
                loading: ledger.isLoading,
                error: ledger.hasError,
                groupBy: _groupBy,
                period: _period,
                onGroupByChanged: _onGroupByChanged,
                onPeriodChanged: _onPeriodChanged,
              ),
      ),
    );
  }
}

/// Status header of the page; it reads the connection and health projection.
class _StatisticsHeaderSlot extends ConsumerStatefulWidget {
  const _StatisticsHeaderSlot({
    required this.visible,
    required this.isCosts,
    required this.costRefreshing,
    required this.onRefresh,
  });

  final bool visible;
  final bool isCosts;
  final bool costRefreshing;
  final VoidCallback onRefresh;

  @override
  ConsumerState<_StatisticsHeaderSlot> createState() =>
      _StatisticsHeaderSlotState();
}

class _StatisticsHeaderSlotState extends ConsumerState<_StatisticsHeaderSlot> {
  StatisticsStatusProjection? _status;
  bool? _isCosts;
  bool? _visible;
  bool? _costRefreshing;
  VoidCallback? _onRefresh;
  Widget? _child;

  @override
  Widget build(BuildContext context) {
    final status = ref.watch(
      statisticsViewModelProvider.select((state) => state.status),
    );
    if (_child == null ||
        !identical(status, _status) ||
        _isCosts != widget.isCosts ||
        _visible != widget.visible ||
        _costRefreshing != widget.costRefreshing ||
        _onRefresh != widget.onRefresh) {
      _status = status;
      _isCosts = widget.isCosts;
      _visible = widget.visible;
      _costRefreshing = widget.costRefreshing;
      _onRefresh = widget.onRefresh;
      _child = StatisticsHeaderView(
        status: status,
        visible: widget.visible,
        refreshing: widget.isCosts
            ? widget.costRefreshing
            : status.isRefreshing,
        showPerformanceStatus: !widget.isCosts,
        onRefresh: widget.onRefresh,
      );
    }
    return _child!;
  }
}

/// Section switch and filter bar; it reads the partition and its filters.
class _StatisticsToolbarSlot extends ConsumerStatefulWidget {
  const _StatisticsToolbarSlot({required this.accountNames});

  final Map<String, String> accountNames;

  @override
  ConsumerState<_StatisticsToolbarSlot> createState() =>
      _StatisticsToolbarSlotState();
}

class _StatisticsToolbarSlotState
    extends ConsumerState<_StatisticsToolbarSlot> {
  StatisticsSection? _section;
  StatisticsFiltersProjection? _filters;
  Object? _notifier;
  StatisticsToolbarView? _child;

  @override
  Widget build(BuildContext context) {
    final section = ref.watch(
      statisticsViewModelProvider.select((state) => state.section),
    );
    final filters = ref.watch(
      statisticsViewModelProvider.select((state) => state.filters),
    );
    final viewModel = ref.read(statisticsViewModelProvider.notifier);
    if (_child == null ||
        _section != section ||
        !identical(_child?.accountNames, widget.accountNames) ||
        !identical(filters, _filters) ||
        !identical(viewModel, _notifier)) {
      _section = section;
      _filters = filters;
      _notifier = viewModel;
      _child = StatisticsToolbarView(
        section: section,
        filters: filters,
        onSectionChanged: viewModel.selectSection,
        onModelChanged: viewModel.selectModel,
        onEffortChanged: viewModel.selectEffort,
        onServiceTierChanged: viewModel.selectServiceTier,
        onObservationFiltersChanged: viewModel.selectObservations,
        onMismatchesOnlyChanged: viewModel.setMismatchesOnly,
        accountNames: widget.accountNames,
      );
    }
    return _child!;
  }
}

/// Page window of the visible partition.
class _StatisticsPaginationSlot extends ConsumerStatefulWidget {
  const _StatisticsPaginationSlot();

  @override
  ConsumerState<_StatisticsPaginationSlot> createState() =>
      _StatisticsPaginationSlotState();
}

class _StatisticsPaginationSlotState
    extends ConsumerState<_StatisticsPaginationSlot> {
  StatisticsPaginationProjection? _pagination;
  Object? _notifier;
  Widget? _child;

  @override
  Widget build(BuildContext context) {
    final pagination = ref.watch(
      statisticsViewModelProvider.select((state) => state.pagination),
    );
    final viewModel = ref.read(statisticsViewModelProvider.notifier);
    if (_child == null ||
        !identical(pagination, _pagination) ||
        !identical(viewModel, _notifier)) {
      _pagination = pagination;
      _notifier = viewModel;
      _child = StatisticsPaginationView(
        pagination: pagination,
        onPageChanged: viewModel.selectPage,
      );
    }
    return _child!;
  }
}

/// Body of the visible partition.
class _StatisticsBodySlot extends ConsumerStatefulWidget {
  const _StatisticsBodySlot({
    required this.window,
    required this.accountNames,
    required this.costStatistics,
  });

  final StatisticsWindow window;
  final Map<String, String> accountNames;
  final Widget? costStatistics;

  @override
  ConsumerState<_StatisticsBodySlot> createState() =>
      _StatisticsBodySlotState();
}

class _StatisticsBodySlotState extends ConsumerState<_StatisticsBodySlot> {
  Object? _projection;
  StatisticsWindow? _window;
  Map<String, String>? _accountNames;
  Widget? _costStatistics;
  Object? _notifier;
  Widget? _child;

  @override
  Widget build(BuildContext context) {
    final projection = ref.watch(
      statisticsViewModelProvider.select(
        (state) => (
          section: state.section,
          status: state.status,
          summaries: state.summaries,
          history: state.history,
          mismatchesOnly: state.filters.mismatchesOnly,
        ),
      ),
    );
    final viewModel = ref.read(statisticsViewModelProvider.notifier);
    if (_child == null ||
        _projection != projection ||
        _window != widget.window ||
        !identical(_accountNames, widget.accountNames) ||
        !identical(_costStatistics, widget.costStatistics) ||
        !identical(viewModel, _notifier)) {
      _projection = projection;
      _window = widget.window;
      _accountNames = widget.accountNames;
      _costStatistics = widget.costStatistics;
      _notifier = viewModel;
      _child = StatisticsBodyView(
        window: widget.window,
        section: projection.section,
        status: projection.status,
        summaries: projection.summaries,
        history: projection.history,
        mismatchesOnly: projection.mismatchesOnly,
        accountNames: widget.accountNames,
        costStatistics: widget.costStatistics,
        onOpenHistoryForModel: viewModel.openHistoryForModel,
      );
    }
    return _child!;
  }
}

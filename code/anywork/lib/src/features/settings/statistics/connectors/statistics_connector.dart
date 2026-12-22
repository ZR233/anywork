import 'dart:async';

import 'package:anywork_client/models.dart'
    show UsageCostGroupBy, StudioAgentView;
import 'package:anywork_client/accounts.dart' show ChatGptConnectionState;

import '../../../../domain/models/cost_ledger.dart';
import '../../../../platform/chatgpt_usage_launcher.dart';
import '../../../../presentation/providers/account_domains.dart';
import '../../../../presentation/providers/project_store.dart';
import '../../../../presentation/providers/cost_ledger_provider.dart';
import '../widgets/cost_statistics_panel.dart';

import 'package:material_ui/material_ui.dart';
import 'package:flutter_riverpod/flutter_riverpod.dart';

import '../state/statistics_view_state.dart';
import '../view_models/statistics_view_model.dart';
import '../views/statistics_view.dart';

/// Connects shell-provided visibility to the SDK-only repository demand lease.
///
/// Every panel subscribes to its own projection and keeps the pure child it
/// already built while that projection is unchanged, so a publication that
/// touches one partition never rebuilds another panel or an unchanged row.
class StatisticsConnector extends ConsumerStatefulWidget {
  const StatisticsConnector({required this.visible, super.key});

  final bool visible;

  @override
  ConsumerState<StatisticsConnector> createState() =>
      _StatisticsConnectorState();
}

class _StatisticsConnectorState extends ConsumerState<StatisticsConnector> {
  var _groupBy = UsageCostGroupBy.model;
  var _period = CostPeriod.lastWeek;
  var _endUtc = DateTime.now().toUtc().millisecondsSinceEpoch ~/ 1000;

  CostLedgerProjection? _lastProjection;
  UsageCostGroupBy? _lastGroupBy;

  CostLedgerQuery get _query => (
    sessionId: null,
    groupBy: _groupBy,
    startUtc: switch (_period) {
      CostPeriod.lastWeek => _endUtc - const Duration(days: 7).inSeconds,
      CostPeriod.last30Days => _endUtc - const Duration(days: 30).inSeconds,
      CostPeriod.allTime => null,
    },
    endUtc: _period == CostPeriod.allTime ? null : _endUtc,
  );

  @override
  void initState() {
    super.initState();
    _applyVisibility();
  }

  @override
  void didUpdateWidget(covariant StatisticsConnector oldWidget) {
    super.didUpdateWidget(oldWidget);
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

  void _onPeriodChanged(CostPeriod value) => setState(() => _period = value);

  void _refresh() {
    final section = ref.read(statisticsViewModelProvider).section;
    final isCosts = section == StatisticsSection.costs;
    if (widget.visible && isCosts) ref.invalidate(costLedgerProvider(_query));
    setState(
      () => _endUtc = DateTime.now().toUtc().millisecondsSinceEpoch ~/ 1000,
    );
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
    }
    // These are display projections only. Do not acquire unrelated directory
    // demands while the costs pane is hidden.
    final displayGroup = ledger?.value == null ? _lastGroupBy : _groupBy;
    final accounts = showsCosts ? ref.watch(accountsStateProvider) : null;
    final accountNames =
        accounts != null && displayGroup == UsageCostGroupBy.account
        ? {
            for (final account in accounts.accounts)
              account.identity.accountId: account.name,
          }
        : const <String, String>{};
    final hasChatGptPlan =
        accounts != null &&
        !accounts.stale &&
        accounts.accounts.any(
          (account) =>
              account.chatgptConnection ==
              ChatGptConnectionState.connectedWithSubscription,
        );
    final showAgents = ledger != null && displayGroup == UsageCostGroupBy.agent;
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
      toolbar: const _StatisticsToolbarSlot(),
      footer: section == StatisticsSection.costs
          ? null
          : const _StatisticsPaginationSlot(),
      child: _StatisticsBodySlot(
        window: window,
        costStatistics: ledger == null
            ? null
            : CostStatisticsPanel(
                projection: ledger.value ?? _lastProjection,
                snapshotGroupBy: ledger.value == null ? _lastGroupBy : _groupBy,
                accountNames: accountNames,
                onManageChatGptUsage: hasChatGptPlan
                    ? () => unawaited(openChatGptUsage(context, ref))
                    : null,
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
  const _StatisticsToolbarSlot();

  @override
  ConsumerState<_StatisticsToolbarSlot> createState() =>
      _StatisticsToolbarSlotState();
}

class _StatisticsToolbarSlotState
    extends ConsumerState<_StatisticsToolbarSlot> {
  StatisticsSection? _section;
  StatisticsFiltersProjection? _filters;
  Object? _notifier;
  Widget? _child;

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
    required this.costStatistics,
  });

  final StatisticsWindow window;
  final Widget? costStatistics;

  @override
  ConsumerState<_StatisticsBodySlot> createState() =>
      _StatisticsBodySlotState();
}

class _StatisticsBodySlotState extends ConsumerState<_StatisticsBodySlot> {
  Object? _projection;
  StatisticsWindow? _window;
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
        !identical(_costStatistics, widget.costStatistics) ||
        !identical(viewModel, _notifier)) {
      _projection = projection;
      _window = widget.window;
      _costStatistics = widget.costStatistics;
      _notifier = viewModel;
      _child = StatisticsBodyView(
        window: widget.window,
        section: projection.section,
        status: projection.status,
        summaries: projection.summaries,
        history: projection.history,
        mismatchesOnly: projection.mismatchesOnly,
        costStatistics: widget.costStatistics,
        onOpenHistoryForModel: viewModel.openHistoryForModel,
      );
    }
    return _child!;
  }
}

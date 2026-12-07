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

/// Connects shell-provided visibility to the SDK-only repository demand lease.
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

  @override
  Widget build(BuildContext context) {
    final state = ref.watch(statisticsViewModelProvider);
    final viewModel = ref.read(statisticsViewModelProvider.notifier);
    final query = _query;
    final ledger = widget.visible && state.section == StatisticsSection.costs
        ? ref.watch(costLedgerProvider(query))
        : null;
    if (ledger?.value case final projection?) {
      _lastProjection = projection;
      _lastGroupBy = _groupBy;
    }
    // These are display projections only. Do not acquire unrelated directory
    // demands while the costs pane is hidden.
    final displayGroup = ledger?.value == null ? _lastGroupBy : _groupBy;
    final accountNames =
        ledger != null && displayGroup == UsageCostGroupBy.account
        ? {
            for (final account in ref.watch(accountsStateProvider).accounts)
              account.identity.accountId: account.name,
          }
        : const <String, String>{};
    final showAgents = ledger != null && displayGroup == UsageCostGroupBy.agent;
    if (showAgents) ref.watch(agentDirectoryDemandProvider);
    final agents = showAgents
        ? ref.watch(projectStoreProvider).agents?.values.toList() ??
              const <StudioAgentView>[]
        : const <StudioAgentView>[];
    return StatisticsView(
      costRefreshing: ledger?.isLoading ?? false,
      costStatistics: ledger == null
          ? null
          : CostStatisticsPanel(
              projection: ledger.value ?? _lastProjection,
              snapshotGroupBy: ledger.value == null ? _lastGroupBy : _groupBy,
              accountNames: accountNames,
              agents: agents,
              loading: ledger.isLoading,
              error: ledger.hasError,
              groupBy: _groupBy,
              period: _period,
              onGroupByChanged: (value) => setState(() => _groupBy = value),
              onPeriodChanged: (value) => setState(() => _period = value),
            ),
      state: state,
      visible: widget.visible,
      onModelChanged: viewModel.selectModel,
      onEffortChanged: viewModel.selectEffort,
      onServiceTierChanged: viewModel.selectServiceTier,
      onObservationFiltersChanged: viewModel.selectObservations,
      onMismatchesOnlyChanged: viewModel.setMismatchesOnly,
      onRefresh: () {
        if (ledger != null) ref.invalidate(costLedgerProvider(query));
        setState(
          () => _endUtc = DateTime.now().toUtc().millisecondsSinceEpoch ~/ 1000,
        );
        if (state.section != StatisticsSection.costs) viewModel.refresh();
      },
      onSectionChanged: viewModel.selectSection,
      onPageChanged: viewModel.selectPage,
      onOpenHistoryForModel: viewModel.openHistoryForModel,
    );
  }
}

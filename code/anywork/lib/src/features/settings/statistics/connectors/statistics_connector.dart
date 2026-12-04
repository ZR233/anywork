import 'package:anywork_client/statistics_ports.dart' show UsageCostGroupBy;

import '../../../../domain/models/cost_ledger.dart';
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

  CostLedgerQuery get _query => (
    sessionId: null,
    groupBy: _groupBy,
    startUtc: _period == CostPeriod.lastWeek
        ? _endUtc - const Duration(days: 7).inSeconds
        : null,
    endUtc: _period == CostPeriod.lastWeek ? _endUtc : null,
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
    final ledger =
        widget.visible && state.section == StatisticsSection.summaries
        ? ref.watch(costLedgerProvider(query))
        : null;
    return StatisticsView(
      costStatistics: ledger == null
          ? null
          : CostStatisticsPanel(
              projection: ledger.value,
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
        viewModel.refresh();
      },
      onSectionChanged: viewModel.selectSection,
      onPageChanged: viewModel.selectPage,
      onOpenHistoryForModel: viewModel.openHistoryForModel,
    );
  }
}

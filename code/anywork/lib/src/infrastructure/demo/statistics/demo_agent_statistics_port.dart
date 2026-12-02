import 'dart:async';

import 'package:anywork_client/statistics.dart';
import 'package:anywork_client/statistics_ports.dart';

/// Deterministic in-process per-agent statistics source for the Demo
/// AppGraph. It answers the same port as the FRB adapter: a known demo agent
/// publishes one saved Native terminal, every other identity is NotFound, and
/// a read never activates anything. Usage and cost stay unknown because the
/// demo owns no ledger behind them.
final class DemoAgentStatisticsPort implements AgentStatisticsPort {
  DemoAgentStatisticsPort({DateTime? now})
    : _now = (now ?? DateTime.now()).toUtc(),
      _ownerEpoch =
          'demo-agent-statistics:${DateTime.now().microsecondsSinceEpoch}';

  final DateTime _now;
  final String _ownerEpoch;

  /// Output throughput of the demo roots' last completed Native attempts,
  /// mirroring the Turn pairs of the demo runtime fixtures.
  static const Map<String, double> _tokensPerSecond = {
    'thread-main': 150,
    'thread-alt': 86.4,
  };

  AgentStatisticsSnapshot? _snapshotOf(AgentKey agent) {
    // Demo roots are their own session and agent.
    final tokensPerSecond = agent.sessionId == agent.agentId
        ? _tokensPerSecond[agent.agentId]
        : null;
    if (tokensPerSecond == null) return null;
    return AgentStatisticsSnapshot(
      agent: agent,
      ownerEpoch: _ownerEpoch,
      revision: 1,
      updatedAt: _now.millisecondsSinceEpoch ~/ 1000,
      lastCompleted: CompletedStatistics(
        recordId: 'demo:${agent.encoded}',
        source: StatisticsSource.nativeApi,
        unit: ObservationUnit.apiAttempt,
        outcome: ObservationOutcome.succeeded,
        completedAt: _now.millisecondsSinceEpoch ~/ 1000,
        tokensPerSecond: tokensPerSecond,
        usage: const UsageCounters(),
        usageStatus: UsageReportStatus.reported,
        evidence: StatisticsEvidence.measured,
      ),
      totals: const AgentUsageTotals(),
      cost: AgentCostSummary.empty,
      health: const StatisticsHealth(),
    );
  }

  @override
  Future<AgentStatisticsQueryResult<AgentStatisticsFeed>> openFeed(
    AgentKey agent,
  ) async {
    final snapshot = _snapshotOf(agent);
    if (snapshot == null) return AgentStatisticsNotFound(agent);
    return AgentStatisticsFound(_DemoAgentStatisticsFeed(snapshot));
  }

  @override
  Future<AgentStatisticsQueryResult<AgentStatisticsSnapshot>> readSnapshot(
    AgentKey agent,
  ) async {
    final snapshot = _snapshotOf(agent);
    if (snapshot == null) return AgentStatisticsNotFound(agent);
    return AgentStatisticsFound(snapshot);
  }

  @override
  Future<AgentStatisticsQueryResult<AgentCostSummary>> readCost(
    AgentKey agent,
  ) async {
    if (_snapshotOf(agent) == null) return AgentStatisticsNotFound(agent);
    return AgentStatisticsFound(AgentCostSummary.empty);
  }

  @override
  Future<AgentStatisticsQueryResult<AgentStatisticsPage>> readHistory(
    AgentKey agent,
    HistoryQuery query,
  ) async {
    if (_snapshotOf(agent) == null) return AgentStatisticsNotFound(agent);
    return AgentStatisticsFound(AgentStatisticsPage(items: const []));
  }
}

/// One opened demo feed: the complete baseline once, then quiet until closed.
final class _DemoAgentStatisticsFeed implements AgentStatisticsFeed {
  _DemoAgentStatisticsFeed(this.snapshot);

  final AgentStatisticsSnapshot snapshot;
  final Completer<void> _sealed = Completer<void>();
  bool _closeRequested = false;

  @override
  Stream<AgentStatisticsEvent> events() async* {
    yield AgentStatisticsSnapshotEvent(snapshot);
    await _sealed.future;
  }

  @override
  void requestClose() {
    if (_closeRequested) return;
    _closeRequested = true;
    _sealed.complete();
  }

  @override
  Future<void> close() async => requestClose();
}

import 'dart:async';

import 'package:anywork_client/models.dart' show ThreadRuntimeView;
import 'package:anywork_client/statistics.dart';
import 'package:anywork_client/statistics_ports.dart';

/// Deterministic in-process per-agent statistics source for the Demo
/// AppGraph. It answers the same port as the FRB adapter: a known demo agent
/// publishes one saved Native terminal, every other identity is NotFound, and
/// a read never activates anything. Cumulative usage reuses the demo fixture.
final class DemoAgentStatisticsPort implements AgentStatisticsPort {
  DemoAgentStatisticsPort({required this.readRuntime, DateTime? now})
    : _now = (now ?? DateTime.now()).toUtc(),
      _ownerEpoch =
          'demo-agent-statistics:${DateTime.now().microsecondsSinceEpoch}';

  final ThreadRuntimeView? Function(String) readRuntime;
  final DateTime _now;
  final String _ownerEpoch;

  /// Output throughput of the demo roots' last completed Native attempts,
  /// mirroring the Turn pairs of the demo runtime fixtures.
  static const Map<String, double> _tokensPerSecond = {
    'thread-main': 150,
    'thread-alt': 86.4,
  };

  // Demo roots are their own session and agent.
  static double? fixtureOutputSpeed(AgentKey agent) =>
      agent.sessionId == agent.agentId ? _tokensPerSecond[agent.agentId] : null;

  AgentStatisticsSnapshot? _snapshotOf(AgentKey agent) {
    final tokensPerSecond = fixtureOutputSpeed(agent);
    if (tokensPerSecond == null) return null;
    final runtime = readRuntime(agent.agentId);
    if (runtime == null) return null;
    return AgentStatisticsSnapshot(
      agent: agent,
      ownerEpoch: _ownerEpoch,
      revision: 1,
      committedRevision: 1,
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
      totals: AgentUsageTotals(
        measured: runtime.hasUsage
            ? TokenCounters(
                inputTokens: _reported(runtime.promptTokens),
                outputTokens: _reported(runtime.completionTokens),
                reasoningTokens: _reported(runtime.reasoningTokens),
              )
            : const TokenCounters(),
        nativeInferenceCalls: runtime.hasUsage
            ? _reported(runtime.inferenceCount)
            : const KnownCounter(),
        nativeCacheUsage: NativeCacheUsage(
          sampleCount: runtime.cacheUsage.sampleCount,
          inputTokens: runtime.cacheUsage.inputTokens,
          readTokens: runtime.cacheUsage.cacheReadTokens,
          incomplete: runtime.cacheUsage.hasIncompleteUsage,
        ),
      ),
      costs: runtime.costs,
      health: const StatisticsHealth(),
    );
  }

  KnownCounter _reported(int value) =>
      KnownCounter(known: value, completeness: StatisticsCompleteness.complete);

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
  Future<AgentStatisticsQueryResult<CostSummary>> readCost(
    AgentKey agent,
  ) async {
    final snapshot = _snapshotOf(agent);
    if (snapshot == null) return AgentStatisticsNotFound(agent);
    return AgentStatisticsFound(snapshot.costs);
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

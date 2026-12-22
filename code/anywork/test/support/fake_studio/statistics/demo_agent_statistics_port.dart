import 'package:anywork_client/models.dart' show ThreadRuntimeView;
import 'package:anywork_client/statistics.dart';
import 'package:anywork_client/statistics_ports.dart';

/// Deterministic in-process per-agent statistics source for the Demo
/// AppGraph. It answers the same read-only query port as the FRB adapter; live
/// observation is served by `DemoStudioTransport` through
/// `StudioObservation.agentStatistics`.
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

  AgentStatisticsSnapshot? snapshotOf(AgentKey agent) => buildFixtureSnapshot(
    agent,
    readRuntime: readRuntime,
    now: _now,
    ownerEpoch: _ownerEpoch,
  );

  static AgentStatisticsSnapshot? buildFixtureSnapshot(
    AgentKey agent, {
    required ThreadRuntimeView? Function(String) readRuntime,
    DateTime? now,
    String ownerEpoch = 'demo-agent-statistics',
  }) {
    final tokensPerSecond = fixtureOutputSpeed(agent);
    if (tokensPerSecond == null) return null;
    final runtime = readRuntime(agent.agentId);
    if (runtime == null) return null;
    final at = (now ?? DateTime.now()).toUtc().millisecondsSinceEpoch ~/ 1000;
    KnownCounter reported(int value) => KnownCounter(
      known: value,
      completeness: StatisticsCompleteness.complete,
      covered: 1,
      applicable: 1,
    );
    return AgentStatisticsSnapshot(
      agent: agent,
      ownerEpoch: ownerEpoch,
      revision: 1,
      committedRevision: 1,
      updatedAt: at,
      lastCompleted: CompletedStatistics(
        recordId: 'demo:${agent.encoded}',
        source: StatisticsSource.nativeApi,
        unit: ObservationUnit.apiAttempt,
        outcome: ObservationOutcome.succeeded,
        completedAt: at,
        tokensPerSecond: tokensPerSecond,
        usage: const UsageCounters(),
        usageStatus: UsageReportStatus.reported,
        evidence: StatisticsEvidence.measured,
      ),
      totals: AgentUsageTotals(
        measured: runtime.hasUsage
            ? TokenCounters(
                inputTokens: reported(runtime.promptTokens),
                outputTokens: reported(runtime.completionTokens),
                reasoningTokens: reported(runtime.reasoningTokens),
              )
            : const TokenCounters(),
        nativeInferenceCalls: runtime.hasUsage
            ? reported(runtime.inferenceCount)
            : const KnownCounter(),
        nativeCacheUsage: NativeCacheUsage(
          sampleCount: runtime.cacheUsage.sampleCount,
          applicableCount: runtime.cacheUsage.sampleCount,
          inputTokens: runtime.cacheUsage.inputTokens,
          readTokens: runtime.cacheUsage.cacheReadTokens,
          incomplete: runtime.cacheUsage.hasIncompleteUsage,
        ),
      ),
      costs: runtime.costs,
      health: const StatisticsHealth(),
    );
  }

  @override
  Future<AgentStatisticsQueryResult<AgentStatisticsSnapshot>> readSnapshot(
    AgentKey agent,
  ) async {
    final snapshot = snapshotOf(agent);
    if (snapshot == null) return AgentStatisticsNotFound(agent);
    return AgentStatisticsFound(snapshot);
  }

  @override
  Future<AgentStatisticsQueryResult<CostSummary>> readCost(
    AgentKey agent,
  ) async {
    final snapshot = snapshotOf(agent);
    if (snapshot == null) return AgentStatisticsNotFound(agent);
    return AgentStatisticsFound(snapshot.costs);
  }

  @override
  Future<AgentStatisticsQueryResult<AgentStatisticsPage>> readHistory(
    AgentKey agent,
    HistoryQuery query,
  ) async {
    if (snapshotOf(agent) == null) return AgentStatisticsNotFound(agent);
    return AgentStatisticsFound(AgentStatisticsPage(items: const []));
  }
}

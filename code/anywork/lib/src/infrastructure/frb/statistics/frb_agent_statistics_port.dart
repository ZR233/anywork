import 'package:anywork_client/statistics.dart';
import 'package:anywork_client/statistics_ports.dart';

import '../../../rust/api/studio/statistics/agent.dart' as frb_statistics;
import '../../../rust/api/studio/types/error.dart' as frb_error;
import 'frb_agent_statistics_converters.dart';
import 'frb_billing_converters.dart';
import 'frb_statistics_bridge.dart';

/// Native per-agent statistics adapter over the typed read-only query
/// entrances. Live observation goes exclusively through
/// `open_observation(BridgeObservationRequest.agentStatistics(..))`.
final class FrbAgentStatisticsPort implements AgentStatisticsPort {
  const FrbAgentStatisticsPort({this.ensureReady});

  final Future<void> Function()? ensureReady;

  @override
  Future<AgentStatisticsQueryResult<AgentStatisticsSnapshot>> readSnapshot(
    AgentKey agent,
  ) => _answer(
    agent,
    () async => agentSnapshotFromFrb(
      await frb_statistics.queryAgentStatistics(agent: agentKeyToFrb(agent)),
    ),
  );

  @override
  Future<AgentStatisticsQueryResult<CostSummary>> readCost(AgentKey agent) =>
      _answer(
        agent,
        () async => costSummaryFromFrb(
          await frb_statistics.queryAgentCost(agent: agentKeyToFrb(agent)),
        ),
      );

  @override
  Future<AgentStatisticsQueryResult<AgentStatisticsPage>> readHistory(
    AgentKey agent,
    HistoryQuery query,
  ) => _answer(
    agent,
    () async => agentPageFromFrb(
      await frb_statistics.queryAgentStatisticsHistory(
        agent: agentKeyToFrb(agent),
        cursor: historyCursorToFrb(query.cursor),
        limit: query.limit,
        missingOnly: query.missingOnly,
        field: usageFieldToFrb(query.field),
      ),
    ),
  );

  Future<AgentStatisticsQueryResult<T>> _answer<T>(
    AgentKey agent,
    Future<T> Function() call,
  ) async {
    try {
      await ensureReady?.call();
      return AgentStatisticsFound(await call());
    } on frb_error.BridgeError catch (error) {
      if (isStatisticsNotFound(error)) return AgentStatisticsNotFound(agent);
      throw statisticsFailureFromBridge(error);
    }
  }
}

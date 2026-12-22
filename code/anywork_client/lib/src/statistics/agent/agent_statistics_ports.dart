import '../../observation/observation_client.dart';
import 'data/agent_statistics_repository_impl.dart';
import 'domain/agent_statistics_models.dart';
import 'domain/agent_statistics_repository.dart';

/// Read-only query port for one runtime owner's per-agent statistics.
///
/// Live observation goes exclusively through [ObservationClient]
/// (`StudioObservation.agentStatistics`). An identity the runtime does not
/// know is answered as [AgentStatisticsNotFound]; every other failure is thrown
/// and mapped to a [StatisticsFailure] by the repository.
abstract interface class AgentStatisticsPort {
  Future<AgentStatisticsQueryResult<AgentStatisticsSnapshot>> readSnapshot(
    AgentKey agent,
  );

  Future<AgentStatisticsQueryResult<CostSummary>> readCost(AgentKey agent);

  Future<AgentStatisticsQueryResult<AgentStatisticsPage>> readHistory(
    AgentKey agent,
    HistoryQuery query,
  );
}

/// AppGraph composition entry: one SDK-only agent statistics repository per
/// application instance, delegating live observation to the shared
/// [ObservationClient] when supplied.
AgentStatisticsRepository createAgentStatisticsRepository({
  required AgentStatisticsPort port,
  required String owner,
  ObservationClient? observations,
}) => AgentStatisticsRepositoryImpl(
  port: port,
  owner: owner,
  observations: observations,
);

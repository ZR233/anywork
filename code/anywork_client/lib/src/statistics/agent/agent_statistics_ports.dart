import 'data/agent_statistics_repository_impl.dart';
import 'domain/agent_statistics_models.dart';
import 'domain/agent_statistics_repository.dart';

/// Read-only statistics source of one runtime owner, implemented by an FRB or
/// HTTP adapter.
///
/// Every method answers the committed facts of the runtime owner it belongs
/// to. An identity the runtime does not know is answered as
/// [AgentStatisticsNotFound]; every other failure is thrown and mapped to a
/// [StatisticsFailure] by the repository. Reads never activate an agent.
abstract interface class AgentStatisticsPort {
  /// Opens the latest-value feed of [agent].
  ///
  /// The adapter registers the subscription before it captures the baseline,
  /// so the first event of [AgentStatisticsFeed.events] is the complete
  /// [AgentStatisticsSnapshotEvent] of the same revision. One feed belongs to
  /// exactly one [AgentStatisticsSnapshot.ownerEpoch]; when the owner changes
  /// the adapter ends the stream instead of mixing epochs inside one feed.
  Future<AgentStatisticsQueryResult<AgentStatisticsFeed>> openFeed(
    AgentKey agent,
  );

  Future<AgentStatisticsQueryResult<AgentStatisticsSnapshot>> readSnapshot(
    AgentKey agent,
  );

  Future<AgentStatisticsQueryResult<AgentCostSummary>> readCost(AgentKey agent);

  Future<AgentStatisticsQueryResult<AgentStatisticsPage>> readHistory(
    AgentKey agent,
    HistoryQuery query,
  );
}

/// One opened agent feed. The repository is its only consumer.
abstract interface class AgentStatisticsFeed {
  /// Ordered events: the baseline snapshot first, then newer snapshots and
  /// finally an optional deletion notice.
  Stream<AgentStatisticsEvent> events();

  /// Synchronously seals local admission: [events] ends promptly afterwards,
  /// before the asynchronous [close] join begins.
  void requestClose();

  /// Joins the close of this exact feed; after a failure a later call retries
  /// the same handle and never opens a replacement.
  Future<void> close();
}

sealed class AgentStatisticsEvent {
  const AgentStatisticsEvent();
}

/// A complete absolute snapshot; intermediate updates may be coalesced, the
/// last state is never dropped.
final class AgentStatisticsSnapshotEvent extends AgentStatisticsEvent {
  const AgentStatisticsSnapshotEvent(this.snapshot);

  final AgentStatisticsSnapshot snapshot;
}

/// The agent's statistics were permanently deleted; the stream ends after it.
final class AgentStatisticsDeletedEvent extends AgentStatisticsEvent {
  const AgentStatisticsDeletedEvent({
    required this.agent,
    required this.revision,
  });

  final AgentKey agent;
  final int revision;
}

/// AppGraph composition entry: one SDK-only agent statistics repository per
/// application instance.
AgentStatisticsRepository createAgentStatisticsRepository({
  required AgentStatisticsPort port,
  required String owner,
}) => AgentStatisticsRepositoryImpl(port: port, owner: owner);

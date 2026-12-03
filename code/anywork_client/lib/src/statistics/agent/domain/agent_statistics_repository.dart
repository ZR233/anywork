import '../../../../lifecycle.dart' show ClientCloseBudget, Observation;
import '../../../lifecycle/close_report.dart' show CloseReport;
import '../../domain/statistics_failure.dart';
import 'agent_statistics_models.dart';

/// Lifecycle of one observed agent feed.
enum AgentStatisticsPhase {
  /// A feed is being opened and no snapshot has been received yet.
  connecting,

  /// The latest snapshot of the current feed; [AgentStatisticsState.snapshot]
  /// is complete.
  ready,

  /// A new baseline is being read while the previous snapshot is retained as
  /// the last-known value.
  reconnecting,

  /// The runtime does not know this agent identity.
  notFound,

  /// The agent's statistics were permanently deleted; the feed has ended.
  deleted,

  /// Opening, streaming or cleanup failed; the cause is retained in
  /// [AgentStatisticsState.failure] and the last snapshot is kept.
  failed,

  /// The last observer left and the feed is closing, or a new feed is waiting
  /// for the previous owner's close to settle.
  closing,

  /// The repository is closed; no further feed will be opened.
  closed,
}

/// Last complete snapshot and the current condition of one agent's feed.
///
/// During [AgentStatisticsPhase.reconnecting], [AgentStatisticsPhase.failed]
/// and [AgentStatisticsPhase.closed], [snapshot] keeps the previous complete
/// value while [phase] explains why it is not a ready value.
/// [AgentStatisticsPhase.notFound] and [AgentStatisticsPhase.deleted] carry
/// no snapshot.
final class AgentStatisticsState {
  const AgentStatisticsState({
    required this.agent,
    required this.phase,
    this.snapshot,
    this.failure,
  });

  final AgentKey agent;
  final AgentStatisticsPhase phase;
  final AgentStatisticsSnapshot? snapshot;
  final StatisticsFailure? failure;

  bool get hasSnapshot => snapshot != null;

  @override
  bool operator ==(Object other) =>
      identical(this, other) ||
      other is AgentStatisticsState &&
          agent == other.agent &&
          phase == other.phase &&
          snapshot == other.snapshot &&
          failure == other.failure;

  @override
  int get hashCode => Object.hash(agent, phase, snapshot, failure);
}

/// Outcome of a one-shot read: the runtime knows the agent, or it does not.
///
/// "Known" does not mean "has data": an agent that exists without any
/// statistics answers with an empty snapshot, unknown usage and unknown cost,
/// never with zero consumption. The runtime not knowing the identity is an
/// expected business outcome, so it is a value rather than an exception;
/// transport, protocol and closed failures are still thrown as
/// [StatisticsFailure].
sealed class AgentStatisticsQueryResult<T> {
  const AgentStatisticsQueryResult();
}

/// The runtime knows the agent and answered [value].
final class AgentStatisticsFound<T> extends AgentStatisticsQueryResult<T> {
  const AgentStatisticsFound(this.value);

  final T value;

  @override
  bool operator ==(Object other) =>
      identical(this, other) ||
      other is AgentStatisticsFound<T> && value == other.value;

  @override
  int get hashCode => Object.hash(AgentStatisticsFound, value);
}

/// The runtime has no statistics identity for [agent].
final class AgentStatisticsNotFound<T> extends AgentStatisticsQueryResult<T> {
  const AgentStatisticsNotFound(this.agent);

  final AgentKey agent;

  @override
  bool operator ==(Object other) =>
      identical(this, other) ||
      other is AgentStatisticsNotFound<T> && agent == other.agent;

  @override
  int get hashCode => Object.hash(AgentStatisticsNotFound, agent);
}

/// Synchronous observation registration for one agent.
///
/// [initialState] is the state at the same synchronous instant the listener
/// was registered, so a baseline that arrives later cannot be missed between
/// "read the value" and "listen for changes". Cancelling releases this
/// observer's demand; the last observer of an agent closes its feed. A paused
/// observation keeps only the latest state, never a queue of missed updates.
abstract interface class AgentStatisticsObservation implements Observation {
  AgentKey get agent;

  AgentStatisticsState get initialState;

  /// Idempotent. Never cancels the agent, its collection or other observers.
  @override
  void cancel();
}

/// The per-agent statistics read model of one application instance.
///
/// Every [AgentKey] has at most one shared feed while at least one observer
/// holds it; observers of the same key receive the same latest-value states,
/// and the feed closes automatically when the last observer leaves. Late
/// events of a retired owner or another agent are dropped, so the previous
/// agent's data is never shown for the current one. Queries read committed
/// facts without activating the agent.
abstract interface class AgentStatisticsRepository {
  /// The current state of an observed [agent], or `null` when nobody observes
  /// it. This is a read-only diagnostic view; use [query] for a one-shot read.
  AgentStatisticsState? stateOf(AgentKey agent);

  /// Current snapshot of committed material plus the latest live observation.
  ///
  /// Cold agents answer from persisted facts without being activated.
  Future<AgentStatisticsQueryResult<AgentStatisticsSnapshot>> query(
    AgentKey agent,
  );

  /// Saved cost facts only; the runtime never contacts a provider, reruns a
  /// model or re-prices history.
  Future<AgentStatisticsQueryResult<AgentCostSummary>> queryCost(
    AgentKey agent,
  );

  /// One keyset page of persisted history, newest first.
  Future<AgentStatisticsQueryResult<AgentStatisticsPage>> queryHistory(
    AgentKey agent,
    HistoryQuery query,
  );

  /// Registers [listener] for the latest-value states of [agent].
  ///
  /// Throws a closed [StatisticsFailure] once the repository is closed.
  AgentStatisticsObservation observe(
    AgentKey agent,
    void Function(AgentStatisticsState state) listener,
  );

  /// Reads a fresh baseline for an observed agent, coalescing repeated calls
  /// while a feed is opening, closing or already being rebuilt. A no-op when
  /// nobody observes [agent].
  void refresh(AgentKey agent);

  /// Seals admission, closes every feed and joins their cleanup. Failure
  /// retains the owner for [retryCleanup]; nothing is masked by a replacement.
  Future<CloseReport> close({ClientCloseBudget? budget});

  /// Retries cleanup of the same unresolved feeds; never opens a replacement.
  Future<CloseReport> retryCleanup({ClientCloseBudget? budget});
}

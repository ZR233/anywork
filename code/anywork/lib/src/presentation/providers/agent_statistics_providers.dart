import 'package:anywork_client/statistics.dart';
import 'package:flutter_riverpod/flutter_riverpod.dart';

import '../../app/app_graph.dart';
import '../../domain/models/studio_reactive_projections.dart';
import 'thread_directory_store.dart';

/// The per-agent statistics read model owned by the AppGraph. Conversation
/// features borrow it; none composes a second repository or reads the port.
final agentStatisticsRepositoryProvider = Provider<AgentStatisticsRepository>(
  (ref) => ref.watch(appGraphProvider).agentStatisticsRepository,
);

/// Identity of the session member behind [threadId], resolved by the
/// directory owner from the committed row: `session_id` is the directory
/// session and `agent_id` the member. A thread the directory does not know
/// has no statistics identity yet, so nothing is subscribed for it.
final agentKeyForThreadProvider = Provider.autoDispose
    .family<AgentKey?, String>((ref, threadId) {
      final row = ref.watch(threadMetadataStoreProvider(threadId)).frame?.row;
      return row == null
          ? null
          : AgentKey(sessionId: row.sessionId, agentId: row.agentId);
    });

/// Latest state of the current member's feed, or `null` while [threadId] has
/// no directory identity.
///
/// The repository answers `connecting` until the first snapshot arrives and
/// keeps the last snapshot through reconnecting, failure and closing.
/// Observer demand is the only demand: when the last reader leaves, the
/// observation is cancelled and the repository closes the feed without
/// cancelling the agent or its collection.
final agentStatisticsStateProvider = Provider.autoDispose
    .family<AgentStatisticsState?, String>((ref, threadId) {
      final demand = ref.watch(_agentStatisticsDemandProvider(threadId));
      if (demand == null) return null;
      // Every publication rebuilds this cheap projection only.
      demand.onPublish = () {
        if (ref.mounted) ref.invalidateSelf();
      };
      ref.onDispose(() => demand.onPublish = null);
      return demand.state;
    });

/// Output speed of the current member from its Agent statistics snapshot:
/// the live rate while an attempt is producing, otherwise the last completed
/// observation. A member without a snapshot (connecting, not found or
/// deleted) has no speed; the interface never derives one.
final agentTokenSpeedProvider = Provider.autoDispose
    .family<StudioThroughputProjection?, String>((ref, threadId) {
      final snapshot = ref
          .watch(agentStatisticsStateProvider(threadId))
          ?.snapshot;
      if (snapshot == null) return null;
      final live = snapshot.active?.liveRate;
      if (live != null) {
        return StudioThroughputProjection(
          threadId: threadId,
          tokensPerSecond: live.tokensPerSecond,
          evidence: live.evidence,
        );
      }
      final completed = snapshot.lastCompleted;
      final tokensPerSecond = completed?.tokensPerSecond;
      if (completed == null || tokensPerSecond == null) return null;
      return StudioThroughputProjection(
        threadId: threadId,
        tokensPerSecond: tokensPerSecond,
        evidence: completed.evidence,
      );
    });

/// One observed feed per thread. A member switch rebuilds this demand for
/// the new key: the previous observation is cancelled before the new one is
/// registered, and the repository drops the previous owner's late events.
///
/// The listener joins in the same synchronous transaction that captures the
/// baseline, so no publication can slip between "read the value" and "listen
/// for changes". Publications never rebuild this demand, which would churn
/// the feed; only [agentStatisticsStateProvider] is rebuilt.
final _agentStatisticsDemandProvider = Provider.autoDispose
    .family<_AgentStatisticsDemand?, String>((ref, threadId) {
      final key = ref.watch(agentKeyForThreadProvider(threadId));
      if (key == null) return null;
      final demand = _AgentStatisticsDemand();
      final observation = ref
          .watch(agentStatisticsRepositoryProvider)
          .observe(key, demand.publish);
      demand
        ..observation = observation
        ..newest ??= observation.initialState;
      ref.onDispose(observation.cancel);
      return demand;
    });

/// Newest state of one observed feed; Ref owns only the observation.
final class _AgentStatisticsDemand {
  late final AgentStatisticsObservation observation;
  AgentStatisticsState? newest;

  /// The state projection's rebuild request, set while it is mounted.
  void Function()? onPublish;

  AgentStatisticsState get state => newest!;

  void publish(AgentStatisticsState state) {
    newest = state;
    onPublish?.call();
  }
}

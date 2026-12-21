import 'package:anywork_client/statistics.dart';
import 'package:flutter_riverpod/flutter_riverpod.dart';

import '../../app/app_graph.dart';
import 'thread_directory_store.dart';
import 'typed_observation.dart';

/// The per-agent statistics query repository owned by the AppGraph.
final agentStatisticsRepositoryProvider = Provider<AgentStatisticsRepository>(
  (ref) => ref.watch(appGraphProvider).agentStatisticsRepository,
);

/// Identity of the session member behind [threadId], resolved by the
/// directory owner from the committed row.
final agentKeyForThreadProvider = Provider.autoDispose
    .family<AgentKey?, String>((ref, threadId) {
      final row = ref.watch(threadMetadataStoreProvider(threadId)).frame?.row;
      return row == null
          ? null
          : AgentKey(sessionId: row.sessionId, agentId: row.agentId);
    });

/// Latest state of the current member's statistics observation, backed by the
/// shared `ObservationClient` / `ObservationRegistry` lease.
final agentStatisticsStateProvider = Provider.autoDispose
    .family<AgentStatisticsState?, String>((ref, threadId) {
      final key = ref.watch(agentKeyForThreadProvider(threadId));
      if (key == null) return null;
      final state = ref.watch(observe<AgentStatisticsSnapshot>(key));
      return agentStatisticsStateFromObservation(key, state);
    });

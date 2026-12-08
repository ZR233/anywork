import 'package:anywork_client/observations.dart' show ObservationLease;
import 'package:anywork_client/studio_client.dart'
    show AgentDirectoryState, CanonicalClockState, ProjectStoreState;
import 'package:flutter_riverpod/flutter_riverpod.dart' show Provider;
import 'package:riverpod_annotation/riverpod_annotation.dart';

import 'client_provider.dart';
import 'observe_client.dart';
import 'use_client_resource.dart';

export 'package:anywork_client/studio_client.dart' show ProjectStoreState;

part 'project_store.g.dart';

/// Riverpod owns this display observation; the Client owns the resource.
@riverpod
ProjectStoreState projectStore(Ref ref) {
  final source = ref.watch(anyworkClientProvider).project.source;
  return observeClient(ref, source, (_) => ref.invalidateSelf());
}

/// Directory demand for displays outside the conversation workspace.
final agentDirectoryDemandProvider =
    Provider.autoDispose<ObservationLease<AgentDirectoryState>>((ref) {
      final client = ref.watch(anyworkClientProvider);
      return useClientResource(
        ref,
        client.channels.observeAgentDirectory,
        owner: 'display-agent-directory',
      );
    });

final sessionAgentsProvider = Provider.autoDispose
    .family<CanonicalClockState<AgentDirectoryState>?, String>((
      ref,
      sessionId,
    ) {
      final client = ref.watch(anyworkClientProvider);
      observeClient(
        ref,
        client.sessionAgentRegistrations,
        (_) => ref.invalidateSelf(),
      );
      final source = client.sessionAgentSource(sessionId);
      return source == null
          ? null
          : observeClient(ref, source, (_) => ref.invalidateSelf());
    });

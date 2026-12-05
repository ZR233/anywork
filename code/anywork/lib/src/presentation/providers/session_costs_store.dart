import 'package:anywork_client/studio_client.dart'
    show
        CanonicalClockState,
        DomainSyncPhase,
        DomainSyncStatus,
        SessionCostsStateView;
import 'package:flutter_riverpod/flutter_riverpod.dart';
import 'package:riverpod_annotation/riverpod_annotation.dart';

import 'client_provider.dart';
import 'observe_client.dart';
import 'use_client_resource.dart';

export 'package:anywork_client/studio_client.dart' show CanonicalClockState;

part 'session_costs_store.g.dart';

/// Riverpod owns this display observation; the Client owns the resource.
@riverpod
CanonicalClockState<SessionCostsStateView> sessionCostsStore(
  Ref ref,
  String rootThreadId,
) {
  final owner = ref
      .watch(anyworkClientProvider)
      .existingSessionCosts(rootThreadId);
  if (owner != null) {
    return observeClient(ref, owner.source, (_) => ref.invalidateSelf());
  }
  final failure = observeClientDemand(
    ref,
    ownsFailure: (owner) =>
        owner == 'costs:$rootThreadId' ||
        owner.startsWith('selection-topics:') &&
            owner.endsWith('/$rootThreadId'),
  );
  return CanonicalClockState<SessionCostsStateView>(
    sync: DomainSyncStatus(
      phase: failure == null ? DomainSyncPhase.idle : DomainSyncPhase.failed,
      errorMessage: failure?.reason.toString(),
    ),
  );
}

/// A mounted cost detail borrows the canonical Client topic from selection.
final visibleSessionCostsProvider = Provider.autoDispose
    .family<CanonicalClockState<SessionCostsStateView>, String>((
      ref,
      sessionId,
    ) {
      final client = ref.watch(anyworkClientProvider);
      useClientResource(
        ref,
        () => client.channels.acquireSessionCosts(sessionId),
        owner: 'costs:$sessionId',
      );
      return ref.watch(sessionCostsStoreProvider(sessionId));
    });

import 'package:anywork_client/studio_client.dart'
    show
        CanonicalClockState,
        DomainSyncPhase,
        DomainSyncStatus,
        SessionCostsStore,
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
    return _observeCosts(ref, owner);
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

final _sessionCostsDemandProvider = Provider.autoDispose
    .family<SessionCostsStore, String>((ref, rootThreadId) {
      final client = ref.watch(anyworkClientProvider);
      useClientResource(
        ref,
        () => client.channels.acquireSessionCosts(rootThreadId),
        owner: 'costs:$rootThreadId',
      );
      // Acquiring the topic installs its mirror before the first read.
      return client.existingSessionCosts(rootThreadId)!;
    });

/// Mounted details share the demand while their read-only state is refreshed.
final visibleSessionCostsProvider = Provider.autoDispose
    .family<CanonicalClockState<SessionCostsStateView>, String>(
      (ref, rootThreadId) => _observeCosts(
        ref,
        ref.watch(_sessionCostsDemandProvider(rootThreadId)),
      ),
    );

CanonicalClockState<SessionCostsStateView> _observeCosts(
  Ref ref,
  SessionCostsStore owner,
) => observeClient(ref, owner.source, (_) => ref.invalidateSelf());

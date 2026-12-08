import 'package:anywork_client/observations.dart' show ObservationLease;
import 'package:anywork_client/studio_client.dart'
    show CanonicalClockState, SessionCostsStore, SessionCostsStateView;
import 'package:flutter_riverpod/flutter_riverpod.dart';

import 'client_provider.dart';
import 'observe_client.dart';
import 'use_client_resource.dart';

export 'package:anywork_client/studio_client.dart' show CanonicalClockState;

final _sessionCostsDemandProvider = Provider.autoDispose
    .family<
      ({
        ObservationLease<SessionCostsStateView> lease,
        SessionCostsStore store,
      }),
      String
    >((ref, sessionId) {
      final client = ref.watch(anyworkClientProvider);
      final lease = useClientResource(
        ref,
        () => client.channels.observeSessionCosts(sessionId),
        owner: 'costs:$sessionId',
      );
      // Acquiring the topic installs its mirror before the first read.
      return (lease: lease, store: client.existingSessionCosts(sessionId)!);
    });

/// Mounted details share the demand while their read-only state is refreshed.
final visibleSessionCostsProvider = Provider.autoDispose
    .family<CanonicalClockState<SessionCostsStateView>, String>(
      (ref, sessionId) => _observeCosts(
        ref,
        ref.watch(_sessionCostsDemandProvider(sessionId)).store,
      ),
    );

/// The owner incarnation is observation metadata, not part of the ledger.
final visibleSessionCostOwnerEpochProvider = Provider.autoDispose
    .family<String?, String>((ref, sessionId) {
      if (ref.watch(anyworkClientProvider).isClosed) return null;
      final lease = ref.watch(_sessionCostsDemandProvider(sessionId)).lease;
      return observeClient(
        ref,
        lease.state,
        (_) => ref.invalidateSelf(),
      ).stamp?.ownerEpoch;
    });

CanonicalClockState<SessionCostsStateView> _observeCosts(
  Ref ref,
  SessionCostsStore owner,
) {
  if (owner.isRetired) return owner.state;
  return observeClient(ref, owner.source, (_) => ref.invalidateSelf());
}

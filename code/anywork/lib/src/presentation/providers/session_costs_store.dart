import 'package:anywork_client/studio_client.dart'
    show CanonicalClockState, SessionCostsStore, SessionCostsStateView;
import 'package:flutter_riverpod/flutter_riverpod.dart';

import 'client_provider.dart';
import 'observe_client.dart';
import 'use_client_resource.dart';

export 'package:anywork_client/studio_client.dart' show CanonicalClockState;

final _sessionCostsDemandProvider = Provider.autoDispose
    .family<SessionCostsStore, String>((ref, sessionId) {
      final client = ref.watch(anyworkClientProvider);
      useClientResource(
        ref,
        () => client.channels.acquireSessionCosts(sessionId),
        owner: 'costs:$sessionId',
      );
      // Acquiring the topic installs its mirror before the first read.
      return client.existingSessionCosts(sessionId)!;
    });

/// Mounted details share the demand while their read-only state is refreshed.
final visibleSessionCostsProvider = Provider.autoDispose
    .family<CanonicalClockState<SessionCostsStateView>, String>(
      (ref, sessionId) =>
          _observeCosts(ref, ref.watch(_sessionCostsDemandProvider(sessionId))),
    );

CanonicalClockState<SessionCostsStateView> _observeCosts(
  Ref ref,
  SessionCostsStore owner,
) {
  if (owner.isRetired) return owner.state;
  return observeClient(ref, owner.source, (_) => ref.invalidateSelf());
}

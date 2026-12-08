import 'package:anywork_client/studio_client.dart'
    show CanonicalClockState, RecoveryStateSnapshot;
import 'package:riverpod_annotation/riverpod_annotation.dart';

import 'typed_observation.dart';

export 'package:anywork_client/studio_client.dart' show CanonicalClockState;

part 'recovery_store.g.dart';

/// Read-only projection for shell consumers; the typed Client owns the state.
@riverpod
CanonicalClockState<RecoveryStateSnapshot> recoveryStore(Ref ref) {
  final state = ref.watch(observe<RecoveryStateSnapshot>());
  return CanonicalClockState<RecoveryStateSnapshot>(
    value: state.value,
    revision: state.stamp?.revision ?? 0,
    loaded: state.hasValue,
  );
}

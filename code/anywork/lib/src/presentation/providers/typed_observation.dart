import 'package:flutter_riverpod/misc.dart' show ProviderListenable;
import 'package:anywork_client/observations.dart';
import 'package:anywork_client/studio_client.dart' show AnyworkClient;
import 'package:flutter_riverpod/flutter_riverpod.dart';

import 'client_provider.dart';
import 'use_client_resource.dart';

/// Borrows one display lease from this AppGraph's Client. Equal type/key
/// pairs share a provider; the SDK owns the source and its retirement.
ProviderListenable<ObservationState<T>> observe<T extends Object>([
  Object? key,
]) => _state(_Target<T>(key)).select((state) => state as ObservationState<T>);

final _lease = Provider.autoDispose
    .family<ObservationLease<Object>, _Target<Object>>((ref, target) {
      final client = ref.watch(anyworkClientProvider);
      return useClientResource(
        ref,
        () => target.open(client),
        owner: 'typed-observation',
      );
    });

final _state = Provider.autoDispose
    .family<ObservationState<Object>, _Target<Object>>((ref, target) {
      // The scope revokes observation watches before the last widget unmounts.
      if (ref.watch(anyworkClientProvider).isClosed) {
        return target.closedState();
      }
      final watch = ref.watch(_lease(target)).state.watchLatest((_) {
        if (ref.mounted) ref.invalidateSelf();
      });
      ref.onDispose(watch.observation.cancel);
      return watch.value;
    });

final class _Target<T extends Object> {
  const _Target(this.key);

  final Object? key;
  Type get type => T;

  ObservationState<T> closedState() =>
      ObservationState<T>(phase: ObservationPhase.closed);

  ObservationLease<T> open(AnyworkClient client) => client.observe<T>(key);

  @override
  bool operator ==(Object other) =>
      other is _Target<Object> && other.type == type && other.key == key;

  @override
  int get hashCode => Object.hash(type, key);
}

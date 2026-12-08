import 'observation_errors.dart';
import 'observation_frame.dart';

/// A typed request for the single transport entry point.
abstract interface class ObservationRequest {
  /// The stable export id declared by the owner, never a Dart type name.
  String get exportId;
}

/// One explicit composition-root binding of a nominal SDK type.
final class ObservationBinding<T extends Object> {
  const ObservationBinding._({
    required this.exportId,
    required this.delivery,
    required this.normalizeKey,
    required this.resourceKey,
    required this.request,
    required this.decode,
    this.decodePatch,
    this.reducePatch,
  });

  Type get valueType => T;
  final String exportId;
  final ObservationDelivery delivery;

  /// Returns a canonical key with structural equality, or rejects it.
  final Object? Function(Object?) normalizeKey;
  final String Function(Object?) resourceKey;
  final ObservationRequest Function(Object?) request;
  final T Function(Object?) decode;
  final T Function(Object?)? decodePatch;

  /// The owner's reducer, if provided. It returns a full immutable snapshot
  /// without changing the previous snapshot or the delta.
  final T Function(Object snapshot, Object patch)? reducePatch;

  @override
  String toString() => '$valueType ($exportId)';
}

/// Binds a scoped export. [normalize] can validate required fields or
/// canonicalize a key before it is used for sharing and making requests.
ObservationBinding<T> scopedBinding<K extends Object, T extends Object>({
  required String id,
  required ObservationDelivery delivery,
  required String Function(K) resourceKey,
  required ObservationRequest Function(K) request,
  required T Function(Object?) decode,
  K Function(K)? normalize,
}) => ObservationBinding<T>._(
  exportId: id,
  delivery: delivery,
  normalizeKey: _scopedKey<K, T>(id, normalize),
  resourceKey: (key) => resourceKey(key as K),
  request: (key) => request(key as K),
  decode: decode,
);

/// Binds a global export, rejecting any supplied key.
ObservationBinding<T> globalBinding<T extends Object>({
  required String id,
  required ObservationDelivery delivery,
  required String resourceKey,
  required ObservationRequest Function() request,
  required T Function(Object?) decode,
}) => ObservationBinding<T>._(
  exportId: id,
  delivery: delivery,
  normalizeKey: (key) {
    if (key != null) {
      throw ObservationKeyRejected(
        exportId: id,
        valueType: T,
        reason: 'this export does not take a key',
      );
    }
    return null;
  },
  resourceKey: (_) => resourceKey,
  request: (_) => request(),
  decode: decode,
);

/// Binds a scoped patch export whose public [T] has distinct snapshot and
/// delta variants. Without [reduce], only real source snapshots are replayable.
ObservationBinding<T> scopedPatchBinding<
  K extends Object,
  T extends Object,
  S extends T,
  P extends T
>({
  required String id,
  required String Function(K) resourceKey,
  required ObservationRequest Function(K) request,
  required S Function(Object?) decodeSnapshot,
  required P Function(Object?) decodePatch,
  K Function(K)? normalize,
  S Function(S, P)? reduce,
}) => ObservationBinding<T>._(
  exportId: id,
  delivery: ObservationDelivery.patch,
  normalizeKey: _scopedKey<K, T>(id, normalize),
  resourceKey: (key) => resourceKey(key as K),
  request: (key) => request(key as K),
  decode: decodeSnapshot,
  decodePatch: decodePatch,
  reducePatch: reduce == null
      ? null
      : (snapshot, patch) => reduce(snapshot as S, patch as P),
);

Object Function(Object?) _scopedKey<K extends Object, T extends Object>(
  String id,
  K Function(K)? normalize,
) => (key) {
  if (key is! K) {
    throw ObservationKeyRejected(
      exportId: id,
      valueType: T,
      reason: 'requires a $K key',
    );
  }
  return normalize == null ? key : normalize(key);
};

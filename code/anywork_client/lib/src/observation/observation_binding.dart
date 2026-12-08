import 'observation_errors.dart';
import 'observation_stamp_codec.dart';

/// A canonical request made only after its binding has validated its key.
final class ObservationRequest<K> {
  const ObservationRequest._(this.exportId, this.key, this.resourceKey);

  final String exportId;
  final K key;
  final String resourceKey;
}

/// One immutable binding of a nominal SDK type to a complete-state export.
final class ObservationBinding<T extends Object> {
  const ObservationBinding._(
    this.exportId,
    this._normalizeKey,
    this._requestForNormalizedKey,
    this._validateValue,
  );

  Type get valueType => T;
  final String exportId;
  final Object? Function(Object?) _normalizeKey;
  final ObservationRequest<Object?> Function(Object?) _requestForNormalizedKey;
  final bool Function(Object?, T)? _validateValue;

  Object? normalizeKey(Object? key) {
    try {
      return _normalizeKey(key);
    } on ArgumentError catch (error) {
      throw ObservationKeyRejected(
        exportId: exportId,
        valueType: T,
        reason: '$error',
      );
    }
  }

  ObservationRequest<Object?> requestFor([Object? key]) =>
      _requestForNormalizedKey(normalizeKey(key));

  T decode(ObservationRequest<Object?> request, Object payload) {
    if (payload is! T) {
      throw ObservationProtocolMismatch(
        exportId: exportId,
        reason: 'expected $T, received ${payload.runtimeType}',
      );
    }
    if (_validateValue?.call(request.key, payload) == false) {
      throw ObservationProtocolMismatch(
        exportId: exportId,
        reason: 'payload key does not match ${request.resourceKey}',
      );
    }
    return payload;
  }

  @override
  String toString() => '$valueType ($exportId)';
}

/// Binds a scoped export. [normalize] validates or canonicalizes the typed
/// key before it is used for sharing, requesting and encoding its identity.
ObservationBinding<T> scopedBinding<K extends Object, T extends Object>({
  required String id,
  required List<String> Function(K) keyParts,
  K Function(K)? normalize,
  K Function(T)? valueKey,
}) => ObservationBinding<T>._(
  id,
  (key) {
    if (key is! K) throw ArgumentError('requires a $K key');
    return normalize == null ? key : normalize(key);
  },
  (key) {
    final canonical = key as K;
    return ObservationRequest<K>._(
      id,
      canonical,
      encodeObservationResourceKey(id, keyParts(canonical)),
    );
  },
  valueKey == null ? null : (key, value) => valueKey(value) == key,
);

/// Binds a global export, rejecting any supplied key.
ObservationBinding<T> globalBinding<T extends Object>({required String id}) =>
    ObservationBinding<T>._(
      id,
      (key) {
        if (key != null) throw ArgumentError('this export does not take a key');
        return null;
      },
      (_) => ObservationRequest<Null>._(
        id,
        null,
        encodeObservationResourceKey(id),
      ),
      null,
    );

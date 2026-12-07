import 'observation_frame.dart';

/// A typed request for the single transport entry point.
///
/// Generated request types implement this interface. The SDK hands one request
/// to the transport and never inspects its variant, so adding an export never
/// adds an SDK entry point.
abstract interface class ObservationRequest {
  /// The stable export id declared by the owner.
  ///
  /// It is never a type name and never derived from a Dart `Type`.
  String get exportId;
}

/// One generated export: the only place that knows [T], its key shape, its
/// stable identity and its delivery contract.
///
/// Bindings are generated from owner declarations. Duplicate bindings for one
/// nominal Dart type (including typedef aliases) are rejected by the generator
/// with the official analyzer; the SDK consumes the resulting immutable table
/// and performs no duplicate detection of its own.
abstract interface class ObservationBinding<T extends Object> {
  /// The stable cross-language export id.
  String get exportId;

  /// The declared delivery contract of this export.
  ObservationDelivery get delivery;

  /// Validates [key] and returns its normalized form.
  ///
  /// A global export accepts no key; a scoped export requires its declared
  /// nominal key type and every required field. A wrong type, a missing or
  /// surplus argument is rejected here, before any resource is acquired and
  /// before any native request is issued. The returned value must have
  /// structural equality and hashing, because it identifies the shared
  /// resource.
  Object? normalizeKey(Object? key);

  /// The resource key that every stamp of this observation must carry.
  String resourceKey(Object? normalizedKey);

  /// Builds the typed request for [normalizedKey].
  ObservationRequest request(Object? normalizedKey);

  /// Validates that [payload] belongs to this export and returns it typed.
  ///
  /// A payload of another type is a protocol mismatch; it is never cast away
  /// and never skipped.
  T decode(Object? payload);
}

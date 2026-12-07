import '../contracts/stamps.dart';
import 'observation_frame.dart';

/// No generated binding exists for the requested SDK type.
///
/// The type is never turned into a protocol identifier; an unbound type fails
/// before any native request is issued.
final class ObservationBindingMissing implements Exception {
  const ObservationBindingMissing(this.valueType);

  final Type valueType;

  @override
  String toString() =>
      'ObservationBindingMissing: no observation binding for $valueType';
}

/// The caller key does not satisfy the binding's declared parameter shape.
final class ObservationKeyRejected implements Exception {
  const ObservationKeyRejected({
    required this.exportId,
    required this.valueType,
    required this.reason,
  });

  final String exportId;
  final Type valueType;
  final String reason;

  @override
  String toString() =>
      'ObservationKeyRejected: $exportId rejected its key ($reason)';
}

/// The entry point cannot deliver this export's declared delivery contract.
final class ObservationDeliveryRejected implements Exception {
  const ObservationDeliveryRejected({
    required this.exportId,
    required this.delivery,
    required this.entryPoint,
  });

  final String exportId;
  final ObservationDelivery delivery;
  final String entryPoint;

  @override
  String toString() =>
      'ObservationDeliveryRejected: $entryPoint cannot serve a '
      '${delivery.name} export ($exportId)';
}

/// The source violated the contract of the opened observation.
///
/// A mismatch closes the original handle and is never hidden by skipping the
/// frame or by reopening a replacement.
final class ObservationProtocolMismatch implements Exception {
  const ObservationProtocolMismatch({
    required this.exportId,
    required this.reason,
  });

  final String exportId;
  final String reason;

  @override
  String toString() => 'ObservationProtocolMismatch: $exportId ($reason)';
}

/// An explicit gap of one buffer, delivered as a typed stream error.
final class ObservationLagged implements Exception {
  const ObservationLagged({required this.missed, required this.origin});

  final int missed;
  final ObservationLagOrigin origin;

  @override
  String toString() =>
      'ObservationLagged: $missed frame(s) missed by the '
      '${origin.name} buffer';
}

/// The observed resource was permanently deleted.
final class ObservationDeleted implements Exception {
  const ObservationDeleted({this.stamp});

  final ResourceStamp? stamp;

  @override
  String toString() => 'ObservationDeleted: the observed resource was deleted';
}

/// The source requires a new authoritative baseline before patches apply.
final class ObservationResyncRequired implements Exception {
  const ObservationResyncRequired();

  @override
  String toString() =>
      'ObservationResyncRequired: the source requires a new baseline';
}

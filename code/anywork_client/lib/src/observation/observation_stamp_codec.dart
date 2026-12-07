import 'dart:convert';

import 'observation_errors.dart';

/// Encodes an export id and its ordered, already validated key parts.
///
/// A unit key has no parts. This encodes identity only: it does not trim,
/// normalize or validate a key. A binding supplies its normalized request
/// parts; a transport supplies the parts from the actual source identity,
/// never the expected request identity.
String encodeObservationResourceKey(
  String exportId, [
  List<String> keyParts = const [],
]) => jsonEncode(<String>[exportId, ...keyParts]);

/// Converts a nonnegative wire revision without losing precision.
///
/// Throws [ObservationProtocolMismatch] if the value is negative or cannot be
/// represented exactly as an SDK `int` on the current platform.
int exactObservationRevision(String exportId, BigInt revision) {
  if (revision.isNegative) {
    throw ObservationProtocolMismatch(
      exportId: exportId,
      reason: 'observation revision is negative: $revision',
    );
  }
  final value = revision.toInt();
  if (value < 0 || BigInt.from(value) != revision) {
    throw ObservationProtocolMismatch(
      exportId: exportId,
      reason: 'observation revision cannot be represented exactly: $revision',
    );
  }
  return value;
}

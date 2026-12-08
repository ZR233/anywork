import '../contracts/stamps.dart';
import 'observation_frame.dart';

/// The lifecycle of one observed resource.
///
/// Unknown, empty, deleted, failed and closed are separate phases; none of
/// them is expressed by a null value alone.
enum ObservationPhase {
  /// The first source of this observation is being opened.
  connecting,

  /// An authoritative value has been admitted.
  ready,

  /// A replacement source is being opened after a sealed epoch.
  reconnecting,

  /// The source or its cleanup failed; the last valid value is retained.
  failed,

  /// The resource ended normally.
  closed,

  /// The resource was permanently deleted; it is never reopened.
  deleted,
}

/// The latest admitted state of one observation.
///
/// [value] is the most recent valid value and survives failures, deletion and
/// closure. It is null only while no value has ever been admitted.
final class ObservationState<T extends Object> {
  const ObservationState({
    required this.phase,
    this.value,
    this.stamp,
    this.terminalStamp,
    this.error,
  });

  final ObservationPhase phase;
  final T? value;

  /// The stamp of [value], including when the observation is terminal.
  final ResourceStamp? stamp;

  /// The business terminal stamp, distinct from the stamp of [value].
  final ObservationDeletion? terminalStamp;
  final Object? error;

  bool get hasValue => value != null;
}

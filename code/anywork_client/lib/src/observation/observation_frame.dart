import '../contracts/stamps.dart';

/// The delivery contract an export declares.
///
/// The delivery decides which entry point may be used and which frame kinds a
/// source may deliver. It is never inferred from the payload shape.
enum ObservationDelivery {
  /// An authoritative state baseline followed by newer states.
  latest,

  /// Independently consumable events without a fabricated baseline.
  broadcast,

  /// A baseline plus version-dependent patches.
  patch,
}

/// Which buffer dropped frames.
///
/// A native ring buffer gap and one Dart observer's bounded buffer gap are
/// reported separately; neither is presented as an end-to-end total.
enum ObservationLagOrigin {
  /// The native source dropped frames before delivery.
  native,

  /// One Dart observer's bounded buffer overflowed.
  observer,
}

/// Which side ended an observation.
enum ObservationCloseOrigin {
  /// The source ended normally. While demand persists the observation
  /// reconnects with a bounded backoff after the old handle really joined.
  source,

  /// This client sealed the observation explicitly. It never reconnects.
  local,
}

/// The frame kinds a transport may deliver for one opened observation.
enum ObservationRawFrameKind {
  snapshot,
  event,
  patch,
  lagged,
  resyncRequired,
  deleted,
  closed,
}

/// One erased frame exactly as a transport delivers it.
///
/// The payload stays the source's own concrete type; only the binding knows
/// which type belongs to the opened export and validates it.
final class ObservationRawFrame {
  const ObservationRawFrame._({
    required this.kind,
    this.stamp,
    this.expected,
    this.next,
    this.payload,
    this.missed,
  });

  /// An authoritative value of [stamp] for a state or patch export.
  const ObservationRawFrame.snapshot({
    required ResourceStamp stamp,
    required Object payload,
  }) : this._(
         kind: ObservationRawFrameKind.snapshot,
         stamp: stamp,
         payload: payload,
       );

  /// One independently consumable event; it carries no baseline or revision.
  const ObservationRawFrame.event({required Object payload})
    : this._(kind: ObservationRawFrameKind.event, payload: payload);

  /// A version-dependent patch from [expected] to [next].
  const ObservationRawFrame.patch({
    required ResourceStamp expected,
    required ResourceStamp next,
    required Object payload,
  }) : this._(
         kind: ObservationRawFrameKind.patch,
         expected: expected,
         next: next,
         payload: payload,
       );

  /// An explicit native gap of [missed] frames.
  const ObservationRawFrame.lagged(int missed)
    : this._(kind: ObservationRawFrameKind.lagged, missed: missed);

  /// The source is stale without an exact missed count.
  const ObservationRawFrame.resyncRequired()
    : this._(kind: ObservationRawFrameKind.resyncRequired);

  /// A permanent business terminal state; the observation does not reconnect.
  const ObservationRawFrame.deleted({ResourceStamp? stamp})
    : this._(kind: ObservationRawFrameKind.deleted, stamp: stamp);

  /// The resource ended normally.
  const ObservationRawFrame.closed()
    : this._(kind: ObservationRawFrameKind.closed);

  final ObservationRawFrameKind kind;
  final ResourceStamp? stamp;
  final ResourceStamp? expected;
  final ResourceStamp? next;
  final Object? payload;
  final int? missed;
}

/// One typed frame of an observation of [T].
sealed class ObservationFrame<T extends Object> {
  const ObservationFrame();
}

/// An authoritative value of [stamp].
final class ObservationSnapshotFrame<T extends Object>
    extends ObservationFrame<T> {
  const ObservationSnapshotFrame({required this.stamp, required this.value});

  final ResourceStamp stamp;
  final T value;
}

/// One independently consumable event.
final class ObservationEventFrame<T extends Object>
    extends ObservationFrame<T> {
  const ObservationEventFrame(this.value);

  final T value;
}

/// A version-dependent patch that must apply to [expected].
final class ObservationPatchFrame<T extends Object>
    extends ObservationFrame<T> {
  const ObservationPatchFrame({
    required this.expected,
    required this.next,
    required this.value,
  });

  final ResourceStamp expected;
  final ResourceStamp next;
  final T value;
}

/// An explicit gap reported by [origin]'s buffer.
final class ObservationLaggedFrame<T extends Object>
    extends ObservationFrame<T> {
  const ObservationLaggedFrame({required this.missed, required this.origin});

  final int missed;
  final ObservationLagOrigin origin;
}

/// This observer needs an authoritative baseline before it can apply patches.
/// A source gap causes a reopen; an observer without replayable material can
/// rejoin from a baseline obtained by the domain (using `framesFrom`).
final class ObservationResyncRequiredFrame<T extends Object>
    extends ObservationFrame<T> {
  const ObservationResyncRequiredFrame();
}

/// A permanent business terminal state, distinct from an error and from close.
final class ObservationDeletedFrame<T extends Object>
    extends ObservationFrame<T> {
  const ObservationDeletedFrame({this.stamp});

  final ResourceStamp? stamp;
}

/// The resource ended; [origin] tells whether this client closed it.
final class ObservationClosedFrame<T extends Object>
    extends ObservationFrame<T> {
  const ObservationClosedFrame({this.origin = ObservationCloseOrigin.source});

  final ObservationCloseOrigin origin;
}

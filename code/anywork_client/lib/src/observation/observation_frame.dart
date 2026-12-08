import '../contracts/stamps.dart';

/// Identity from a business deletion, even when the owner has no revision
/// for the deletion itself. Never derive it from the requested identity.
typedef ObservationDeletion = ({
  String resourceKey,
  String ownerEpoch,
  int? revision,
});

/// A complete-state observation's transport frame. Business deletion is
/// permanent; a source close may reconnect while demand remains.
sealed class ObservationRawFrame {
  const ObservationRawFrame._();

  const factory ObservationRawFrame.snapshot({
    required ResourceStamp stamp,
    required Object payload,
  }) = ObservationRawSnapshot;

  const factory ObservationRawFrame.deleted({
    required ObservationDeletion stamp,
  }) = ObservationRawDeleted;

  const factory ObservationRawFrame.closed() = ObservationRawClosed;
}

final class ObservationRawSnapshot extends ObservationRawFrame {
  const ObservationRawSnapshot({required this.stamp, required this.payload})
    : super._();

  final ResourceStamp stamp;
  final Object payload;
}

final class ObservationRawDeleted extends ObservationRawFrame {
  const ObservationRawDeleted({required this.stamp}) : super._();

  final ObservationDeletion stamp;
}

final class ObservationRawClosed extends ObservationRawFrame {
  const ObservationRawClosed() : super._();
}

import '../lifecycle/client_resource.dart';
import 'observation_binding.dart';
import 'observation_frame.dart';

/// The single typed entry point of one transport implementation.
///
/// A production adapter and a demo adapter implement this same port; the SDK
/// never learns which one it talks to. There is no per-type open.
///
/// Across the bridge a normal observation has exactly three operations — open,
/// [ObservationSource.next] and [ObservationSource.close] — all asynchronous
/// and all on a shared borrow of one opaque handle. There is no separate
/// cross-bridge close request: the native side seals its own admission as the
/// first step of `close`.
abstract interface class ObservationTransport {
  /// Opens the observation described by [request].
  ///
  /// The returned source must carry [resourceId]; the owning scope verifies
  /// that identity before the source reaches any consumer.
  Future<ObservationSource> open(
    ObservationRequest<Object?> request, {
    required ClientResourceId resourceId,
  });
}

/// One opened native observation.
///
/// [next] is a pull: the SDK keeps a single in-flight call and only asks again
/// after the delivered frame has been admitted. A real failure is thrown; a
/// normal end is delivered as a closed frame. Errors from a read that finishes
/// after sealing the handle are cleanup diagnostics, not observation failures.
///
/// Closing is never assumed to be immediate and never waits for a pending
/// [next] to be woken:
///
/// * [ClientResource.requestClose] is the SDK-side synchronous step. It seals
///   this observation's local epoch and demand immediately, and it starts and
///   caches the single native close future of this attempt. It must not wait
///   for a pending [next] future.
/// * [ClientResource.close] joins that cached native close future together
///   with the old read and consume task. Only after it succeeds may the
///   original handle be disposed; a failure keeps the original handle for a
///   retry and never opens a parallel replacement.
/// * [ClientResource.retryClose] retries the same handle for management
///   callers only.
abstract interface class ObservationSource implements ClientResource {
  /// Delivers the next frame of this exact source.
  Future<ObservationRawFrame> next();
}

import 'dart:async';

import 'package:anywork_client/observation_composition.dart';
import 'package:anywork_client/observation_requests.dart';
import 'package:anywork_client/studio_client.dart';

/// Drives the real Client reducer at the owner/transport boundary.
final class RecoveryObservationFixture implements ObservationTransport {
  static final _key = encodeObservationResourceKey(RecoveryStateRequest.id);
  final _state = LatestValue(RecoveryStateSnapshot());

  ObservationClient compose(ClientScope scope) => composeObservationClient(
    bindings: [
      globalBinding<RecoveryStateSnapshot>(
        id: RecoveryStateRequest.id,
        delivery: ObservationDelivery.latest,
        resourceKey: _key,
        request: RecoveryStateRequest.new,
        decode: (value) => value as RecoveryStateSnapshot,
      ),
    ],
    transport: this,
    scope: scope,
  );

  Future<void> publish(
    AnyworkClient client,
    RecoveryStateSnapshot snapshot,
  ) async {
    // Ensure the SDK holds the same resident demand as production guards.
    client.recoverySnapshot;
    _state.publish(snapshot);
    await client.subscribe<RecoveryStateSnapshot>().firstWhere(
      (value) => identical(value, snapshot),
    );
  }

  void publishRetry() => _state.publish(
    RecoveryStateSnapshot(revision: _state.value.revision + 1),
  );

  @override
  Future<ObservationSource> open(
    ObservationRequest request, {
    required ClientResourceId resourceId,
  }) async => _Source(resourceId, _state);
}

final class _Source implements ObservationSource {
  _Source(this.resourceId, ValueObservation<RecoveryStateSnapshot> state) {
    _watch = state.watch(_frames.add, fireImmediately: true);
  }

  @override
  final ClientResourceId resourceId;
  final _frames = StreamController<RecoveryStateSnapshot>();
  late final _reads = StreamIterator(_frames.stream);
  late final Observation _watch;

  @override
  Future<ObservationRawFrame> next() async {
    if (!await _reads.moveNext()) return const ObservationRawFrame.closed();
    final current = _reads.current;
    return ObservationRawFrame.snapshot(
      stamp: ResourceStamp(
        resourceKey: RecoveryObservationFixture._key,
        ownerEpoch: 'test-recovery',
        revision: current.revision,
      ),
      payload: current,
    );
  }

  @override
  void requestClose() {
    _watch.cancel();
    unawaited(_frames.close());
  }

  @override
  Future<void> close() async {
    requestClose();
    await _reads.cancel();
  }

  @override
  Future<void> retryClose() => close();
}

import 'dart:async';

import 'package:anywork_client/observation_composition.dart';
import 'package:anywork_client/observation_requests.dart';
import 'package:anywork_client/statistics.dart';

/// Supplies owner frames; provider demand and projection remain production.
final class TokenSpeedObservationFixture implements ObservationTransport {
  TokenSpeedObservationFixture({this.fallback});

  final ObservationTransport? fallback;
  final Map<AgentKey, _TokenSpeedSource> _sources = {};

  bool isOpen(AgentKey agent) => _sources[agent]?._frames.isClosed == false;

  void emit(AgentKey agent, TokenSpeedSnapshot value) =>
      _sources[agent]!.publish(value);

  @override
  Future<ObservationSource> open(
    ObservationRequest<Object?> request, {
    required ClientResourceId resourceId,
  }) async {
    if (StudioObservation.of(request) == StudioObservation.tokenSpeed) {
      final key = request.key as AgentKey;
      return _sources[key] = _TokenSpeedSource(resourceId, key);
    }
    final port = fallback;
    if (port == null) throw ArgumentError.value(request);
    return port.open(request, resourceId: resourceId);
  }
}

final class _TokenSpeedSource implements ObservationSource {
  _TokenSpeedSource(this.resourceId, this.key) {
    publish(
      const TokenSpeedSnapshot(
        tokensPerSecond: null,
        source: TokenSpeedSource.unavailable,
        evidence: null,
      ),
    );
  }

  @override
  final ClientResourceId resourceId;
  final AgentKey key;
  final _frames = StreamController<ObservationRawFrame>();
  late final _reads = StreamIterator(_frames.stream);
  int _revision = 0;

  void publish(TokenSpeedSnapshot value) => _frames.add(
    ObservationRawFrame.snapshot(
      stamp: ResourceStamp(
        ownerEpoch: 'test-agent-statistics',
        resourceKey: encodeObservationResourceKey(
          StudioObservation.tokenSpeed.exportId,
          [key.sessionId, key.agentId],
        ),
        revision: ++_revision,
      ),
      payload: value,
    ),
  );

  @override
  Future<ObservationRawFrame> next() async => await _reads.moveNext()
      ? _reads.current
      : const ObservationRawFrame.closed();

  @override
  void requestClose() => unawaited(_frames.close());

  @override
  Future<void> close() async {
    requestClose();
    await _reads.cancel();
  }

  @override
  Future<void> retryClose() => close();
}

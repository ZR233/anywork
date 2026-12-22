import 'dart:async';
import 'dart:collection';

import 'package:anywork_client/observation_composition.dart';
import 'package:anywork_client/observation_requests.dart';
import 'package:anywork_client/statistics.dart';

/// Supplies owner frames for `tokenSpeed` and `agentStatistics`; provider
/// demand, shared leasing, and projection remain production.
final class TokenSpeedObservationFixture implements ObservationTransport {
  TokenSpeedObservationFixture({this.fallback});

  final ObservationTransport? fallback;
  final Map<AgentKey, _TokenSpeedSource> _sources = {};
  final Map<AgentKey, List<_AgentStatisticsSource>> _statsSources = {};
  final Map<AgentKey, Map<int, Completer<_AgentStatisticsSource>>>
  _statsWaiters = {};

  bool isOpen(AgentKey agent) => _sources[agent]?._frames.isClosed == false;

  void emit(AgentKey agent, TokenSpeedSnapshot value) =>
      _sources[agent]!.publish(value);

  int agentStatisticsOpenCount(AgentKey agent) =>
      _statsSources[agent]?.length ?? 0;

  bool isAgentStatisticsOpen(AgentKey agent) {
    final list = _statsSources[agent];
    return list != null && list.isNotEmpty && !list.last._closed;
  }

  /// Resolves the [ordinal]-th opened `agentStatistics` source for [agent].
  Future<AgentStatisticsObservationHandle> waitForAgentStatistics(
    AgentKey agent, [
    int ordinal = 1,
  ]) {
    final opened = _statsSources[agent];
    if (opened != null && opened.length >= ordinal) {
      return Future.value(
        AgentStatisticsObservationHandle._(opened[ordinal - 1]),
      );
    }
    final waiters = _statsWaiters[agent] ??= {};
    return (waiters[ordinal] ??= Completer<_AgentStatisticsSource>()).future
        .then(AgentStatisticsObservationHandle._);
  }

  @override
  Future<ObservationSource> open(
    ObservationRequest<Object?> request, {
    required ClientResourceId resourceId,
  }) async {
    final topic = StudioObservation.of(request);
    if (topic == StudioObservation.tokenSpeed) {
      final key = request.key as AgentKey;
      return _sources[key] = _TokenSpeedSource(resourceId, key);
    }
    if (topic == StudioObservation.agentStatistics) {
      final key = request.key as AgentKey;
      final source = _AgentStatisticsSource(resourceId, key);
      final opened = _statsSources[key] ??= [];
      opened.add(source);
      final waiters = _statsWaiters[key];
      final ordinal = opened.length;
      final waiter = waiters?.remove(ordinal);
      if (waiters != null && waiters.isEmpty) _statsWaiters.remove(key);
      waiter?.complete(source);
      return source;
    }
    final port = fallback;
    if (port == null) throw ArgumentError.value(request);
    return port.open(request, resourceId: resourceId);
  }
}

final class AgentStatisticsObservationHandle {
  AgentStatisticsObservationHandle._(this._source);

  final _AgentStatisticsSource _source;

  AgentKey get agent => _source.key;
  bool get isClosed => _source._closed;

  void emitSnapshot(AgentStatisticsSnapshot snapshot) =>
      _source.publishSnapshot(snapshot);

  void emitDeleted(AgentKey agent, {int revision = 1}) =>
      _source.publishDeleted(agent, revision: revision);

  void end() => _source.requestClose();
}

/// Pull-based fake source matching `ObservationGate` close semantics without
/// `StreamIterator.cancel()` stalling under Flutter FakeAsync.
final class _AgentStatisticsSource implements ObservationSource {
  _AgentStatisticsSource(this.resourceId, this.key);

  @override
  final ClientResourceId resourceId;
  final AgentKey key;
  final Queue<ObservationRawFrame> _queue = Queue();
  final List<Completer<ObservationRawFrame>> _waiters = [];
  bool _closed = false;

  void _enqueue(ObservationRawFrame frame) {
    if (_closed) return;
    if (_waiters.isNotEmpty) {
      _waiters.removeAt(0).complete(frame);
    } else {
      _queue.add(frame);
    }
  }

  void publishSnapshot(AgentStatisticsSnapshot snapshot) {
    _enqueue(
      ObservationRawFrame.snapshot(
        stamp: ResourceStamp(
          ownerEpoch: snapshot.ownerEpoch,
          resourceKey: encodeObservationResourceKey(
            StudioObservation.agentStatistics.exportId,
            [key.sessionId, key.agentId],
          ),
          revision: snapshot.revision,
        ),
        payload: snapshot,
      ),
    );
  }

  void publishDeleted(AgentKey agent, {int revision = 1}) {
    _enqueue(
      ObservationRawFrame.deleted(
        stamp: (
          ownerEpoch: 'test-agent-statistics',
          resourceKey: encodeObservationResourceKey(
            StudioObservation.agentStatistics.exportId,
            [agent.sessionId, agent.agentId],
          ),
          revision: revision,
        ),
      ),
    );
  }

  @override
  Future<ObservationRawFrame> next() {
    if (_queue.isNotEmpty) return Future.value(_queue.removeFirst());
    if (_closed) return Future.value(const ObservationRawFrame.closed());
    final waiter = Completer<ObservationRawFrame>();
    _waiters.add(waiter);
    return waiter.future;
  }

  @override
  void requestClose() {
    if (_closed) return;
    _closed = true;
    for (final waiter in _waiters) {
      waiter.complete(const ObservationRawFrame.closed());
    }
    _waiters.clear();
  }

  @override
  Future<void> close() async {
    requestClose();
  }

  @override
  Future<void> retryClose() => close();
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

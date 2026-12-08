import 'dart:async';
import 'dart:collection';

import 'package:anywork_client/observation_composition.dart';

typedef Speed = double;

enum Agent { a, b }

ObservationBinding<Speed> speedBinding(String id) =>
    scopedBinding<Agent, Speed>(id: id, keyParts: (key) => [key.name]);

ResourceStamp stamp(
  int revision, {
  String epoch = 'e1',
  Agent agent = Agent.a,
}) => ResourceStamp(
  resourceKey: encodeObservationResourceKey('speed', [agent.name]),
  ownerEpoch: epoch,
  revision: revision,
);

ObservationRawFrame snapshot(
  int revision,
  Object payload, {
  String epoch = 'e1',
  Agent agent = Agent.a,
}) => ObservationRawFrame.snapshot(
  stamp: stamp(revision, epoch: epoch, agent: agent),
  payload: payload,
);

ObservationDeletion deletion({
  int? revision,
  String epoch = 'e1',
  Agent agent = Agent.a,
}) => (
  resourceKey: stamp(0, agent: agent).resourceKey,
  ownerEpoch: epoch,
  revision: revision,
);

StudioFailure failure(StudioFailureCode code, {bool retryable = false}) =>
    StudioFailure(
      code: code,
      message: code.name,
      retryable: retryable,
      correlationId: 'test',
    );

const instantRetry = ReconnectBackoff(baseDelay: Duration.zero, maxAttempts: 2);

ClientCloseBudget budget([Duration wait = const Duration(seconds: 1)]) =>
    ClientCloseBudget(wait);
Future<void> pump() => Future<void>.delayed(Duration.zero);

/// A controllable pull transport. Initial baselines are supplied by open, not
/// injected into a handle that the SDK should already have retired.
final class Transport implements ObservationTransport {
  final opened = <(ObservationRequest<Object?>, Source)>[];
  final pendingOpens = Queue<Completer<Source>>();
  ClientResourceId? wrongIdentity;
  Future<void>? openingGate;

  @override
  Future<Source> open(
    ObservationRequest<Object?> request, {
    required ClientResourceId resourceId,
  }) async {
    final gate = openingGate;
    if (gate != null) await gate;
    final source = Source(wrongIdentity ?? resourceId);
    opened.add((request, source));
    if (pendingOpens.isNotEmpty) pendingOpens.removeFirst().complete(source);
    return source;
  }

  Future<Source> opening(int index) {
    if (index < opened.length) return Future.value(opened[index].$2);
    final waiter = Completer<Source>();
    pendingOpens.add(waiter);
    return waiter.future.timeout(const Duration(seconds: 1));
  }
}

final class Source implements ObservationSource {
  Source(this.resourceId);
  @override
  final ClientResourceId resourceId;

  final _frames = Queue<ObservationRawFrame>();
  Completer<ObservationRawFrame>? _read;
  Completer<void>? closeGate;
  Object? closeFailure;
  bool lateRead = false;
  bool closeRequested = false;
  final _closed = Completer<void>();
  bool get closed => _closed.isCompleted;
  Future<void> get closeAcknowledged =>
      _closed.future.timeout(const Duration(seconds: 1));
  final closes = <ClientResourceId>[];

  @override
  Future<ObservationRawFrame> next() {
    if (_frames.isNotEmpty) return Future.value(_frames.removeFirst());
    return (_read = Completer()).future;
  }

  void send(ObservationRawFrame frame) {
    final read = _read;
    if (read == null) {
      _frames.add(frame);
    } else {
      _read = null;
      read.complete(frame);
    }
  }

  void fail(Object error) {
    final read = _read!;
    _read = null;
    read.completeError(error);
  }

  @override
  void requestClose() {
    closeRequested = true;
    if (!lateRead && _read != null) send(const ObservationRawFrame.closed());
  }

  @override
  Future<void> close() async {
    closes.add(resourceId);
    if (closeFailure case final error?) {
      closeFailure = null;
      throw error;
    }
    await closeGate?.future;
    _closed.complete();
  }

  @override
  Future<void> retryClose() => close();
}

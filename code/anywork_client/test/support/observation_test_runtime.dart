import 'dart:async';
import 'dart:collection';

import 'package:anywork_client/observation_composition.dart';

typedef Speed = double;

enum Agent { a, b }

final class Request implements ObservationRequest {
  const Request(this.exportId, [this.key]);
  @override
  final String exportId;
  final Agent? key;
}

sealed class DirectoryValue {
  const DirectoryValue();
}

final class DirectorySnapshot extends DirectoryValue {
  DirectorySnapshot(Iterable<String> threads)
    : threads = Set.unmodifiable(threads);

  final Set<String> threads;
}

final class DirectoryDelta extends DirectoryValue {
  const DirectoryDelta({this.upsert, this.remove});

  final String? upsert;
  final String? remove;
}

DirectorySnapshot reduceDirectory(
  DirectorySnapshot snapshot,
  DirectoryDelta delta,
) => DirectorySnapshot(
  {...snapshot.threads, ?delta.upsert}..remove(delta.remove),
);

ObservationBinding<Speed> speedBinding(String id) =>
    scopedBinding<Agent, Speed>(
      id: id,
      delivery: ObservationDelivery.latest,
      resourceKey: (key) => 'agent:${key.name}',
      request: (key) => Request(id, key),
      decode: (value) => value as Speed,
    );

ObservationBinding<String> noticeBinding(String id) => globalBinding<String>(
  id: id,
  delivery: ObservationDelivery.broadcast,
  resourceKey: 'notice',
  request: () => Request(id),
  decode: (value) => value as String,
);

ObservationBinding<DirectoryValue> directoryBinding({required bool reducer}) =>
    scopedPatchBinding<
      Agent,
      DirectoryValue,
      DirectorySnapshot,
      DirectoryDelta
    >(
      id: 'directory',
      resourceKey: (key) => 'agent:${key.name}',
      request: (key) => Request('directory', key),
      decodeSnapshot: (value) => value as DirectorySnapshot,
      decodePatch: (value) => value as DirectoryDelta,
      reduce: reducer ? reduceDirectory : null,
    );

ResourceStamp stamp(
  int revision, {
  String epoch = 'e1',
  Agent agent = Agent.a,
}) => ResourceStamp(
  resourceKey: 'agent:${agent.name}',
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

ObservationRawFrame patch(
  int expected,
  int next,
  DirectoryDelta delta, {
  String epoch = 'e1',
}) => ObservationRawFrame.patch(
  expected: stamp(expected, epoch: epoch),
  next: stamp(next, epoch: epoch),
  payload: delta,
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
  final opened = <(Request, Source)>[];
  final pendingOpens = Queue<Completer<Source>>();
  ObservationRawFrame? directoryBaseline;
  Future<void>? openingGate;

  @override
  Future<Source> open(
    ObservationRequest request, {
    required ClientResourceId resourceId,
  }) async {
    request = request as Request;
    final gate = openingGate;
    if (gate != null) await gate;
    final source = Source(resourceId);
    if (directoryBaseline case final frame?
        when request.exportId == 'directory') {
      source.send(frame);
    }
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

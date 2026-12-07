import 'dart:async';

import 'package:anywork_client/observation_composition.dart';
import 'package:anywork_client/observations.dart';

/// One scoped key of the test exports.
final class TestAgentKey {
  const TestAgentKey(this.agentId);

  final String agentId;

  @override
  bool operator ==(Object other) =>
      other is TestAgentKey && other.agentId == agentId;

  @override
  int get hashCode => agentId.hashCode;
}

/// A latest state value.
final class TestSpeed {
  const TestSpeed(this.tokensPerSecond);

  final double tokensPerSecond;
}

/// A global latest state value.
final class TestRecovery {
  const TestRecovery(this.issues);

  final int issues;
}

/// An independently consumable event.
final class TestNotice {
  const TestNotice(this.message);

  final String message;
}

/// A version-dependent patch payload.
final class TestUpdate {
  const TestUpdate(this.upserted);

  final int upserted;
}

final class TestSpeedRequest implements ObservationRequest {
  const TestSpeedRequest(this.key);

  final TestAgentKey key;

  @override
  String get exportId => 'test.token_speed.v1';
}

final class TestRecoveryRequest implements ObservationRequest {
  const TestRecoveryRequest();

  @override
  String get exportId => 'test.recovery.v1';
}

final class TestNoticeRequest implements ObservationRequest {
  const TestNoticeRequest();

  @override
  String get exportId => 'test.notice.v1';
}

final class TestUpdateRequest implements ObservationRequest {
  const TestUpdateRequest(this.key);

  final TestAgentKey key;

  @override
  String get exportId => 'test.update.v1';
}

final class TestSpeedBinding implements ObservationBinding<TestSpeed> {
  const TestSpeedBinding();

  @override
  String get exportId => 'test.token_speed.v1';

  @override
  ObservationDelivery get delivery => ObservationDelivery.latest;

  @override
  Object? normalizeKey(Object? key) {
    if (key is! TestAgentKey) {
      throw ObservationKeyRejected(
        exportId: exportId,
        valueType: TestSpeed,
        reason: 'requires a TestAgentKey',
      );
    }
    if (key.agentId.isEmpty) {
      throw ObservationKeyRejected(
        exportId: exportId,
        valueType: TestSpeed,
        reason: 'requires a non-empty agent id',
      );
    }
    return key;
  }

  @override
  String resourceKey(Object? normalizedKey) =>
      'agent:${(normalizedKey! as TestAgentKey).agentId}';

  @override
  ObservationRequest request(Object? normalizedKey) =>
      TestSpeedRequest(normalizedKey! as TestAgentKey);

  @override
  TestSpeed decode(Object? payload) {
    if (payload is! TestSpeed) {
      throw ObservationProtocolMismatch(
        exportId: exportId,
        reason: 'a payload of ${payload.runtimeType}',
      );
    }
    return payload;
  }
}

final class TestRecoveryBinding implements ObservationBinding<TestRecovery> {
  const TestRecoveryBinding();

  @override
  String get exportId => 'test.recovery.v1';

  @override
  ObservationDelivery get delivery => ObservationDelivery.latest;

  @override
  Object? normalizeKey(Object? key) {
    if (key != null) {
      throw ObservationKeyRejected(
        exportId: exportId,
        valueType: TestRecovery,
        reason: 'is a global export',
      );
    }
    return null;
  }

  @override
  String resourceKey(Object? normalizedKey) => 'recovery';

  @override
  ObservationRequest request(Object? normalizedKey) =>
      const TestRecoveryRequest();

  @override
  TestRecovery decode(Object? payload) {
    if (payload is! TestRecovery) {
      throw ObservationProtocolMismatch(
        exportId: exportId,
        reason: 'a payload of ${payload.runtimeType}',
      );
    }
    return payload;
  }
}

final class TestNoticeBinding implements ObservationBinding<TestNotice> {
  const TestNoticeBinding();

  @override
  String get exportId => 'test.notice.v1';

  @override
  ObservationDelivery get delivery => ObservationDelivery.broadcast;

  @override
  Object? normalizeKey(Object? key) {
    if (key != null) {
      throw ObservationKeyRejected(
        exportId: exportId,
        valueType: TestNotice,
        reason: 'is a global export',
      );
    }
    return null;
  }

  @override
  String resourceKey(Object? normalizedKey) => 'notice';

  @override
  ObservationRequest request(Object? normalizedKey) =>
      const TestNoticeRequest();

  @override
  TestNotice decode(Object? payload) {
    if (payload is! TestNotice) {
      throw ObservationProtocolMismatch(
        exportId: exportId,
        reason: 'a payload of ${payload.runtimeType}',
      );
    }
    return payload;
  }
}

final class TestUpdateBinding implements ObservationBinding<TestUpdate> {
  const TestUpdateBinding();

  @override
  String get exportId => 'test.update.v1';

  @override
  ObservationDelivery get delivery => ObservationDelivery.patch;

  @override
  Object? normalizeKey(Object? key) {
    if (key is! TestAgentKey) {
      throw ObservationKeyRejected(
        exportId: exportId,
        valueType: TestUpdate,
        reason: 'requires a TestAgentKey',
      );
    }
    if (key.agentId.isEmpty) {
      throw ObservationKeyRejected(
        exportId: exportId,
        valueType: TestUpdate,
        reason: 'requires a non-empty agent id',
      );
    }
    return key;
  }

  @override
  String resourceKey(Object? normalizedKey) =>
      'agent:${(normalizedKey! as TestAgentKey).agentId}';

  @override
  ObservationRequest request(Object? normalizedKey) =>
      TestUpdateRequest(normalizedKey! as TestAgentKey);

  @override
  TestUpdate decode(Object? payload) {
    if (payload is! TestUpdate) {
      throw ObservationProtocolMismatch(
        exportId: exportId,
        reason: 'a payload of ${payload.runtimeType}',
      );
    }
    return payload;
  }
}

/// The immutable table a generator would emit for these test exports.
const ObservationBindingTable testObservationBindings =
    <Type, ObservationBinding<Object>>{
      TestSpeed: TestSpeedBinding(),
      TestRecovery: TestRecoveryBinding(),
      TestNotice: TestNoticeBinding(),
      TestUpdate: TestUpdateBinding(),
    };

final class FakeSourceClosed implements Exception {
  const FakeSourceClosed();
}

final class FakeObservationSource implements ObservationSource {
  FakeObservationSource(this.resourceId);

  @override
  final ClientResourceId resourceId;

  final List<ObservationRawFrame> _queued = [];
  Completer<ObservationRawFrame>? _pending;
  Completer<void>? _closeGate;
  Object? _failNext;

  bool closeRequested = false;
  bool closeCompleted = false;
  bool holdClose = false;
  Object? closeFailure;
  int nextCalls = 0;
  int closeCalls = 0;
  int retryCloseCalls = 0;

  void emit(ObservationRawFrame frame) {
    final pending = _pending;
    if (pending != null && !pending.isCompleted) {
      _pending = null;
      pending.complete(frame);
      return;
    }
    _queued.add(frame);
  }

  /// Fails the pending read, or the next read when nothing is pending.
  void fail(Object error) {
    final pending = _pending;
    if (pending != null && !pending.isCompleted) {
      _pending = null;
      pending.completeError(error);
      return;
    }
    _failNext = error;
  }

  void completeHeldClose() {
    final gate = _closeGate;
    if (gate != null && !gate.isCompleted) gate.complete();
  }

  @override
  Future<ObservationRawFrame> next() {
    nextCalls++;
    final failure = _failNext;
    if (failure != null) {
      _failNext = null;
      return Future<ObservationRawFrame>.error(failure);
    }
    if (_queued.isNotEmpty) {
      return Future<ObservationRawFrame>.value(_queued.removeAt(0));
    }
    final completer = Completer<ObservationRawFrame>();
    _pending = completer;
    return completer.future;
  }

  @override
  void requestClose() {
    closeRequested = true;
    final pending = _pending;
    if (pending != null && !pending.isCompleted) {
      _pending = null;
      pending.completeError(const FakeSourceClosed());
    }
  }

  @override
  Future<void> close() {
    closeCalls++;
    final failure = closeFailure;
    if (failure != null) {
      closeFailure = null;
      return Future<void>.error(failure);
    }
    if (holdClose) {
      final gate = _closeGate = Completer<void>();
      return gate.future.then<void>((_) {
        closeCompleted = true;
      });
    }
    closeCompleted = true;
    return Future<void>.value();
  }

  @override
  Future<void> retryClose() {
    retryCloseCalls++;
    return close();
  }
}

final class FakeObservationTransport implements ObservationTransport {
  final List<FakeObservationSource> opened = [];
  final List<ObservationRequest> requests = [];

  Object? openFailure;

  @override
  Future<ObservationSource> open(
    ObservationRequest request, {
    required ClientResourceId resourceId,
  }) async {
    final failure = openFailure;
    if (failure != null) {
      openFailure = null;
      throw failure;
    }
    final source = FakeObservationSource(resourceId);
    opened.add(source);
    requests.add(request);
    return source;
  }

  FakeObservationSource sourceFor(String exportId, {String? agentId}) {
    for (var index = 0; index < opened.length; index++) {
      final request = requests[index];
      if (request.exportId != exportId) continue;
      if (agentId != null) {
        final key = switch (request) {
          TestSpeedRequest(:final key) => key.agentId,
          TestUpdateRequest(:final key) => key.agentId,
          _ => null,
        };
        if (key != agentId) continue;
      }
      return opened[index];
    }
    throw StateError('no source was opened for $exportId/$agentId');
  }
}

final class TestObservationRuntime {
  TestObservationRuntime({
    int frameCapacity = 32,
    ReconnectBackoff backoff = const ReconnectBackoff(),
  }) : scope = ClientScope(owner: 'observation-test'),
       transport = FakeObservationTransport() {
    client = composeObservationClient(
      bindings: testObservationBindings,
      transport: transport,
      scope: scope,
      owner: 'observation-test',
      frameCapacity: frameCapacity,
      backoff: backoff,
    );
  }

  final ClientScope scope;
  final FakeObservationTransport transport;
  late final ObservationClient client;

  Future<void> dispose() async {
    await client.close(budget: ClientCloseBudget(const Duration(seconds: 1)));
  }
}

/// A backoff that reconnects on the next event-loop turn.
const ReconnectBackoff immediateBackoff = ReconnectBackoff(
  baseDelay: Duration.zero,
  maxDelay: Duration.zero,
  stableWindow: Duration.zero,
);

/// Drains pending microtasks and timers without a fixed sleep.
Future<void> settle([int rounds = 24]) async {
  for (var index = 0; index < rounds; index++) {
    await Future<void>.delayed(Duration.zero);
  }
}

/// Drains until [condition] holds; a false condition stays observable.
Future<void> settleUntil(bool Function() condition, {int rounds = 400}) async {
  for (var index = 0; index < rounds; index++) {
    if (condition()) return;
    await Future<void>.delayed(Duration.zero);
  }
}

ObservationRawFrame speedSnapshot({
  required String resourceKey,
  required String ownerEpoch,
  required int revision,
  required double speed,
}) => ObservationRawFrame.snapshot(
  stamp: ResourceStamp(
    resourceKey: resourceKey,
    ownerEpoch: ownerEpoch,
    revision: revision,
  ),
  payload: TestSpeed(speed),
);

ObservationRawFrame recoverySnapshot({
  required String ownerEpoch,
  required int revision,
  required int issues,
}) => ObservationRawFrame.snapshot(
  stamp: ResourceStamp(
    resourceKey: 'recovery',
    ownerEpoch: ownerEpoch,
    revision: revision,
  ),
  payload: TestRecovery(issues),
);

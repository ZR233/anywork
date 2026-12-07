import 'dart:async';

import 'package:anywork_client/observation_composition.dart';
import 'package:anywork_client/observations.dart';
import 'package:test/test.dart';

import 'support/observation_test_runtime.dart';

final class _DuplicateExportIdNoticeBinding
    implements ObservationBinding<TestNotice> {
  const _DuplicateExportIdNoticeBinding();

  @override
  String get exportId => 'test.token_speed.v1';

  @override
  ObservationDelivery get delivery => ObservationDelivery.broadcast;

  @override
  Object? normalizeKey(Object? key) => null;

  @override
  String resourceKey(Object? normalizedKey) => 'notice';

  @override
  ObservationRequest request(Object? normalizedKey) =>
      const TestNoticeRequest();

  @override
  TestNotice decode(Object? payload) => payload! as TestNotice;
}

final class _Unbound {
  const _Unbound();
}

void main() {
  test(
    'an unbound type and a rejected key fail before any native request',
    () async {
      final runtime = TestObservationRuntime();
      addTearDown(runtime.dispose);

      expect(
        () => runtime.client.observe<_Unbound>(),
        throwsA(isA<ObservationBindingMissing>()),
      );
      expect(
        () => runtime.client.observe<TestSpeed>(),
        throwsA(isA<ObservationKeyRejected>()),
      );
      expect(
        () => runtime.client.observe<TestSpeed>('agent-1'),
        throwsA(isA<ObservationKeyRejected>()),
      );
      expect(
        () => runtime.client.observe<TestSpeed>(const TestAgentKey('')),
        throwsA(isA<ObservationKeyRejected>()),
      );
      expect(
        () => runtime.client.observe<TestRecovery>(const TestAgentKey('a')),
        throwsA(isA<ObservationKeyRejected>()),
      );

      await settle();
      expect(runtime.transport.opened, isEmpty);
    },
  );

  test(
    'only an entry point that can serve the delivery contract is accepted',
    () async {
      final runtime = TestObservationRuntime();
      addTearDown(runtime.dispose);

      expect(
        () => runtime.client.observe<TestNotice>(),
        throwsA(isA<ObservationDeliveryRejected>()),
      );
      expect(
        () => runtime.client.subscribe<TestUpdate>(const TestAgentKey('a')),
        throwsA(isA<ObservationDeliveryRejected>()),
      );
      await settle();
      expect(runtime.transport.opened, isEmpty);

      // The typed frame entry point serves every delivery contract.
      final subscription = runtime.client
          .frames<TestSpeed>(const TestAgentKey('a'))
          .listen((_) {});
      await settle();
      expect(runtime.transport.opened, hasLength(1));
      await subscription.cancel();
    },
  );

  test(
    'observers of one key share one source and the last release closes it',
    () async {
      final runtime = TestObservationRuntime();
      addTearDown(runtime.dispose);

      final first = runtime.client.observe<TestSpeed>(const TestAgentKey('a'));
      final second = runtime.client.observe<TestSpeed>(const TestAgentKey('a'));
      final other = runtime.client.observe<TestSpeed>(const TestAgentKey('b'));
      await settle();

      expect(runtime.transport.opened, hasLength(2));
      final source = runtime.transport.sourceFor(
        'test.token_speed.v1',
        agentId: 'a',
      );
      source.emit(
        speedSnapshot(
          resourceKey: 'agent:a',
          ownerEpoch: 'e1',
          revision: 1,
          speed: 12.5,
        ),
      );
      await settle();

      expect(first.current.phase, ObservationPhase.ready);
      expect(first.current.value?.tokensPerSecond, 12.5);
      expect(second.current.value?.tokensPerSecond, 12.5);
      // A different key of the same type stays isolated.
      expect(other.current.phase, ObservationPhase.connecting);

      await first.release();
      expect(source.closeRequested, isFalse);
      expect(runtime.client.openSourceCount, 2);

      final release = second.release();
      // The old epoch is sealed and the close is requested synchronously.
      expect(source.closeRequested, isTrue);
      await release;
      expect(source.closeCalls, 1);
      expect(runtime.client.openSourceCount, 1);

      // Zero demand never keeps reading in the background.
      final readsAfterClose = source.nextCalls;
      await settle();
      expect(source.nextCalls, readsAfterClose);

      await other.release();
    },
  );

  test(
    'a new demand waits for the old resource and never overlaps it',
    () async {
      final runtime = TestObservationRuntime();
      addTearDown(runtime.dispose);

      final first = runtime.client.observe<TestSpeed>(const TestAgentKey('a'));
      await settle();
      final source = runtime.transport.sourceFor(
        'test.token_speed.v1',
        agentId: 'a',
      );
      source.holdClose = true;

      var released = false;
      final release = first.release();
      unawaited(
        release.then<void>((_) {
          released = true;
        }),
      );
      expect(source.closeRequested, isTrue);

      final second = runtime.client.observe<TestSpeed>(const TestAgentKey('a'));
      await settle();
      // No parallel replacement, and closing is never assumed to be finished.
      expect(runtime.transport.opened, hasLength(1));
      expect(released, isFalse);

      source.completeHeldClose();
      await release;
      await settleUntil(() => runtime.transport.opened.length == 2);
      expect(runtime.transport.opened, hasLength(2));
      expect(runtime.client.openSourceCount, 1);

      await second.release();
    },
  );

  test(
    'stamps stay canonical and a sealed epoch refuses late frames',
    () async {
      final runtime = TestObservationRuntime();
      addTearDown(runtime.dispose);

      final lease = runtime.client.observe<TestSpeed>(const TestAgentKey('a'));
      await settle();
      final first = runtime.transport.sourceFor(
        'test.token_speed.v1',
        agentId: 'a',
      );

      first.emit(
        speedSnapshot(
          resourceKey: 'agent:a',
          ownerEpoch: 'e1',
          revision: 1,
          speed: 1,
        ),
      );
      await settle();
      expect(lease.current.value?.tokensPerSecond, 1);

      // A late frame of an older revision of the same owner is refused.
      first.emit(
        speedSnapshot(
          resourceKey: 'agent:a',
          ownerEpoch: 'e1',
          revision: 0,
          speed: 0,
        ),
      );
      await settle();
      expect(lease.current.value?.tokensPerSecond, 1);

      // A new owner epoch is an authoritative baseline.
      first.emit(
        speedSnapshot(
          resourceKey: 'agent:a',
          ownerEpoch: 'e2',
          revision: 1,
          speed: 2,
        ),
      );
      await settle();
      expect(lease.current.value?.tokensPerSecond, 2);
      expect(lease.current.stamp?.ownerEpoch, 'e2');

      await lease.release();
      final reopened = runtime.client.observe<TestSpeed>(
        const TestAgentKey('a'),
      );
      await settleUntil(() => runtime.transport.opened.length == 2);

      // A frame of the sealed source cannot enter the new generation.
      first.emit(
        speedSnapshot(
          resourceKey: 'agent:a',
          ownerEpoch: 'e2',
          revision: 2,
          speed: 99,
        ),
      );
      await settle();
      expect(reopened.current.hasValue, isFalse);

      await reopened.release();
    },
  );

  test(
    'a protocol mismatch closes the original handle and never reopens',
    () async {
      final runtime = TestObservationRuntime(backoff: immediateBackoff);
      addTearDown(runtime.dispose);

      final lease = runtime.client.observe<TestSpeed>(const TestAgentKey('a'));
      await settle();
      final source = runtime.transport.sourceFor(
        'test.token_speed.v1',
        agentId: 'a',
      );
      source.emit(
        const ObservationRawFrame.snapshot(
          stamp: ResourceStamp(
            resourceKey: 'agent:a',
            ownerEpoch: 'e1',
            revision: 1,
          ),
          payload: TestRecovery(1),
        ),
      );
      await settle();

      expect(lease.current.phase, ObservationPhase.failed);
      expect(lease.current.error, isA<ObservationProtocolMismatch>());
      expect(source.closeRequested, isTrue);
      await settle();
      // The mismatch is not masked by reopening a replacement.
      expect(runtime.transport.opened, hasLength(1));

      await lease.release();
    },
  );

  test('a recoverable failure reconnects while demand persists', () async {
    final runtime = TestObservationRuntime(backoff: immediateBackoff);
    addTearDown(runtime.dispose);

    final lease = runtime.client.observe<TestSpeed>(const TestAgentKey('a'));
    await settle();
    final first = runtime.transport.sourceFor(
      'test.token_speed.v1',
      agentId: 'a',
    );
    first.emit(
      speedSnapshot(
        resourceKey: 'agent:a',
        ownerEpoch: 'e1',
        revision: 1,
        speed: 1,
      ),
    );
    await settle();
    expect(lease.current.value?.tokensPerSecond, 1);

    first.fail(StateError('transport lost'));
    await settleUntil(() => runtime.transport.opened.length == 2);

    // The old resource really joined before the replacement was opened.
    expect(first.closeCompleted, isTrue);
    final second = runtime.transport.opened.last;
    expect(lease.current.phase, ObservationPhase.reconnecting);
    expect(lease.current.error, isA<StateError>());
    // The last valid value survives the failure.
    expect(lease.current.value?.tokensPerSecond, 1);

    // A frame of the sealed source cannot enter the new generation.
    first.emit(
      speedSnapshot(
        resourceKey: 'agent:a',
        ownerEpoch: 'e1',
        revision: 2,
        speed: 99,
      ),
    );
    await settle();
    expect(lease.current.value?.tokensPerSecond, 1);

    second.emit(
      speedSnapshot(
        resourceKey: 'agent:a',
        ownerEpoch: 'e2',
        revision: 1,
        speed: 2,
      ),
    );
    await settle();
    expect(lease.current.phase, ObservationPhase.ready);
    expect(lease.current.value?.tokensPerSecond, 2);
    expect(lease.current.stamp?.ownerEpoch, 'e2');
    // The new authoritative baseline clears the retained failure.
    expect(lease.current.error, isNull);

    await lease.release();
  });

  test('a failed cleanup blocks the reconnect instead of opening a parallel source', () async {
    final runtime = TestObservationRuntime(backoff: immediateBackoff);
    addTearDown(runtime.dispose);

    final lease = runtime.client.observe<TestSpeed>(const TestAgentKey('a'));
    await settle();
    final first = runtime.transport.sourceFor(
      'test.token_speed.v1',
      agentId: 'a',
    );
    first.closeFailure = StateError('close failed');
    first.fail(StateError('transport lost'));

    await settleUntil(() => first.closeCalls > 0);
    await settle();
    expect(runtime.transport.opened, hasLength(1));
    expect(runtime.client.openSourceCount, 1);

    await runtime.client.retryCleanup(
      budget: ClientCloseBudget(const Duration(seconds: 1)),
    );
    await settleUntil(() => runtime.transport.opened.length == 2);
    expect(first.retryCloseCalls, 1);
    expect(first.closeCompleted, isTrue);

    await lease.release();
  });

  test(
    'exhausted retries stop at failed and a new demand re-arms them',
    () async {
      final runtime = TestObservationRuntime(
        backoff: const ReconnectBackoff(
          baseDelay: Duration.zero,
          maxDelay: Duration.zero,
          maxAttempts: 1,
          stableWindow: Duration(hours: 1),
        ),
      );
      addTearDown(runtime.dispose);

      final lease = runtime.client.observe<TestSpeed>(const TestAgentKey('a'));
      await settle();
      final first = runtime.transport.sourceFor(
        'test.token_speed.v1',
        agentId: 'a',
      );
      first.fail(StateError('first failure'));
      await settleUntil(() => runtime.transport.opened.length == 2);

      final second = runtime.transport.opened.last;
      second.fail(StateError('second failure'));
      await settleUntil(() => lease.current.phase == ObservationPhase.failed);
      final exhausted = lease.current.error;
      expect(exhausted, isA<ObservationReconnectExhausted>());
      expect(
        (exhausted! as ObservationReconnectExhausted).cause,
        isA<StateError>(),
      );

      final opened = runtime.transport.opened.length;
      await settle();
      expect(runtime.transport.opened, hasLength(opened));

      final again = runtime.client.observe<TestSpeed>(const TestAgentKey('a'));
      await settleUntil(() => runtime.transport.opened.length > opened);

      await again.release();
      await lease.release();
    },
  );

  test(
    'a paused observer reports its own bounded gap without blocking others',
    () async {
      final runtime = TestObservationRuntime(frameCapacity: 2);
      addTearDown(runtime.dispose);

      final paused = <TestNotice>[];
      final pausedErrors = <Object>[];
      final active = <TestNotice>[];
      final first = runtime.client.subscribe<TestNotice>().listen(
        paused.add,
        onError: pausedErrors.add,
      );
      final second = runtime.client.subscribe<TestNotice>().listen(active.add);
      await settle();

      // Both demands share one native source.
      expect(runtime.transport.opened, hasLength(1));
      final source = runtime.transport.sourceFor('test.notice.v1');

      first.pause();
      for (var index = 0; index < 10; index++) {
        source.emit(ObservationRawFrame.event(payload: TestNotice('n$index')));
      }
      await settle();

      expect(active, hasLength(10));
      expect(paused, isEmpty);

      first.resume();
      await settle();

      expect(pausedErrors, hasLength(1));
      final lagged = pausedErrors.single as ObservationLagged;
      expect(lagged.origin, ObservationLagOrigin.observer);
      expect(lagged.missed, 8);
      expect(paused, hasLength(2));

      await first.cancel();
      await second.cancel();
    },
  );

  test('a counted pause keeps the bounded buffer until every resume', () async {
    final runtime = TestObservationRuntime(frameCapacity: 2);
    addTearDown(runtime.dispose);

    final received = <TestNotice>[];
    final errors = <Object>[];
    final subscription = runtime.client.subscribe<TestNotice>().listen(
      received.add,
      onError: errors.add,
    );
    await settle();
    final source = runtime.transport.sourceFor('test.notice.v1');

    subscription.pause();
    subscription.pause();
    subscription.resume();
    // One counted pause is still outstanding.
    expect(subscription.isPaused, isTrue);

    for (var index = 0; index < 50; index++) {
      source.emit(ObservationRawFrame.event(payload: TestNotice('u$index')));
    }
    await settle();
    // Nothing reaches the unbounded default pause buffer.
    expect(received, isEmpty);

    subscription.resume();
    await settle();
    expect(received.map((notice) => notice.message), ['u0', 'u1']);
    expect(errors, hasLength(1));
    final lagged = errors.single as ObservationLagged;
    expect(lagged.origin, ObservationLagOrigin.observer);
    expect(lagged.missed, 48);

    await subscription.cancel();
  });

  test(
    'a failing resume signal resumes delivery like the Dart contract',
    () async {
      final runtime = TestObservationRuntime(frameCapacity: 2);
      addTearDown(runtime.dispose);

      final received = <TestNotice>[];
      final unhandled = <Object>[];
      late StreamSubscription<TestNotice> subscription;
      await runZonedGuarded(() async {
        subscription = runtime.client.subscribe<TestNotice>().listen(
          received.add,
        );
        final signal = Completer<void>();
        subscription.pause(signal.future);
        signal.completeError(StateError('resume signal failed'));
        await settle();
      }, (error, stack) => unhandled.add(error));

      final source = runtime.transport.sourceFor('test.notice.v1');
      source.emit(ObservationRawFrame.event(payload: const TestNotice('a')));
      source.emit(ObservationRawFrame.event(payload: const TestNotice('b')));
      await settle();

      expect(subscription.isPaused, isFalse);
      expect(received.map((notice) => notice.message), ['a', 'b']);
      // The Dart contract itself reports a failing resume signal; the slot must
      // not stay paused because of it.
      expect(unhandled.whereType<StateError>(), hasLength(1));

      await subscription.cancel();
    },
  );

  test(
    'a cancelOnError cancellation releases the demand exactly once',
    () async {
      final runtime = TestObservationRuntime(frameCapacity: 2);
      addTearDown(runtime.dispose);

      final received = <TestNotice>[];
      final errors = <Object>[];
      final subscription = runtime.client.subscribe<TestNotice>().listen(
        received.add,
        onError: errors.add,
        cancelOnError: true,
      );
      await settle();
      final source = runtime.transport.sourceFor('test.notice.v1');
      source.emit(const ObservationRawFrame.lagged(1));
      await settle();

      expect(errors.single, isA<ObservationLagged>());
      // The consumer's subscription is done, so the demand and the native
      // source are released without an explicit cancel.
      expect(runtime.client.entryCount, 0);
      expect(runtime.client.openSourceCount, 0);
      expect(source.closeRequested, isTrue);
      expect(source.closeCalls, 1);

      final reads = source.nextCalls;
      source.emit(
        ObservationRawFrame.event(payload: const TestNotice('after')),
      );
      await settle();
      expect(received, isEmpty);
      // No background read keeps growing.
      expect(source.nextCalls, reads);

      // An explicit cancel afterwards must not release a second time.
      await subscription.cancel();
      expect(source.closeCalls, 1);
    },
  );

  test(
    'a callback that cancels its own subscription releases the demand once',
    () async {
      final runtime = TestObservationRuntime();
      addTearDown(runtime.dispose);

      var seen = 0;
      late StreamSubscription<ObservationFrame<TestSpeed>> subscription;
      subscription = runtime.client
          .frames<TestSpeed>(const TestAgentKey('a'))
          .listen((frame) {
            seen++;
            unawaited(subscription.cancel());
          });
      await settle();
      final source = runtime.transport.sourceFor(
        'test.token_speed.v1',
        agentId: 'a',
      );
      source.emit(
        speedSnapshot(
          resourceKey: 'agent:a',
          ownerEpoch: 'e1',
          revision: 1,
          speed: 1,
        ),
      );
      await settle();

      expect(seen, 1);
      expect(runtime.client.entryCount, 0);
      expect(source.closeCalls, 1);

      await subscription.cancel();
      expect(source.closeCalls, 1);
    },
  );

  test('a joining observer receives the authoritative baseline', () async {
    final runtime = TestObservationRuntime();
    addTearDown(runtime.dispose);

    final first = <double>[];
    final firstSubscription = runtime.client
        .subscribe<TestSpeed>(const TestAgentKey('a'))
        .listen((value) => first.add(value.tokensPerSecond));
    await settle();
    final source = runtime.transport.sourceFor(
      'test.token_speed.v1',
      agentId: 'a',
    );
    source.emit(
      speedSnapshot(
        resourceKey: 'agent:a',
        ownerEpoch: 'e1',
        revision: 1,
        speed: 1,
      ),
    );
    await settle();
    expect(first, [1.0]);

    final second = <double>[];
    final secondSubscription = runtime.client
        .subscribe<TestSpeed>(const TestAgentKey('a'))
        .listen((value) => second.add(value.tokensPerSecond));
    await settle();

    // One shared source, and the joining observer sees the current value.
    expect(runtime.transport.opened, hasLength(1));
    expect(second, [1.0]);

    await secondSubscription.cancel();
    await firstSubscription.cancel();
  });

  test('a joining patch observer receives a baseline or an explicit resync requirement', () async {
    final runtime = TestObservationRuntime();
    addTearDown(runtime.dispose);

    const r1 = ResourceStamp(
      resourceKey: 'agent:a',
      ownerEpoch: 'e1',
      revision: 1,
    );
    const r2 = ResourceStamp(
      resourceKey: 'agent:a',
      ownerEpoch: 'e1',
      revision: 2,
    );

    // Joining before any baseline: an explicit requirement, never a patch.
    final early = <ObservationFrame<TestUpdate>>[];
    final earlySubscription = runtime.client
        .frames<TestUpdate>(const TestAgentKey('a'))
        .listen(early.add);
    await settle();
    expect(
      early.whereType<ObservationResyncRequiredFrame<TestUpdate>>(),
      hasLength(1),
    );
    expect(early.whereType<ObservationPatchFrame<TestUpdate>>(), isEmpty);

    final source = runtime.transport.sourceFor('test.update.v1', agentId: 'a');
    source.emit(
      const ObservationRawFrame.snapshot(stamp: r1, payload: TestUpdate(0)),
    );
    await settle();

    // Joining after a baseline: the admitted snapshot itself.
    final late = <ObservationFrame<TestUpdate>>[];
    final lateSubscription = runtime.client
        .frames<TestUpdate>(const TestAgentKey('a'))
        .listen(late.add);
    await settle();
    expect(
      late.whereType<ObservationSnapshotFrame<TestUpdate>>(),
      hasLength(1),
    );
    expect(late.whereType<ObservationPatchFrame<TestUpdate>>(), isEmpty);

    source.emit(
      const ObservationRawFrame.patch(
        expected: r1,
        next: r2,
        payload: TestUpdate(1),
      ),
    );
    await settle();
    expect(late.whereType<ObservationPatchFrame<TestUpdate>>(), hasLength(1));

    await lateSubscription.cancel();
    await earlySubscription.cancel();
  });

  test(
    'a patch needs the baseline of its epoch and stops applying after a gap',
    () async {
      final runtime = TestObservationRuntime();
      addTearDown(runtime.dispose);

      final frames = <ObservationFrame<TestUpdate>>[];
      final subscription = runtime.client
          .frames<TestUpdate>(const TestAgentKey('a'))
          .listen(frames.add);
      await settle();
      final source = runtime.transport.sourceFor(
        'test.update.v1',
        agentId: 'a',
      );

      const r1 = ResourceStamp(
        resourceKey: 'agent:a',
        ownerEpoch: 'e1',
        revision: 1,
      );
      const r2 = ResourceStamp(
        resourceKey: 'agent:a',
        ownerEpoch: 'e1',
        revision: 2,
      );
      const r3 = ResourceStamp(
        resourceKey: 'agent:a',
        ownerEpoch: 'e1',
        revision: 3,
      );
      const r4 = ResourceStamp(
        resourceKey: 'agent:a',
        ownerEpoch: 'e1',
        revision: 4,
      );

      // Joining without a baseline already required a resync.
      expect(
        frames.whereType<ObservationResyncRequiredFrame<TestUpdate>>(),
        hasLength(1),
      );

      // No authoritative baseline of this epoch yet: the delta is not applied.
      source.emit(
        const ObservationRawFrame.patch(
          expected: r1,
          next: r2,
          payload: TestUpdate(1),
        ),
      );
      await settle();
      expect(frames.whereType<ObservationPatchFrame<TestUpdate>>(), isEmpty);
      expect(
        frames.whereType<ObservationResyncRequiredFrame<TestUpdate>>(),
        hasLength(2),
      );

      source.emit(
        const ObservationRawFrame.snapshot(stamp: r1, payload: TestUpdate(0)),
      );
      source.emit(
        const ObservationRawFrame.patch(
          expected: r1,
          next: r2,
          payload: TestUpdate(1),
        ),
      );
      await settle();
      expect(
        frames.whereType<ObservationSnapshotFrame<TestUpdate>>(),
        hasLength(1),
      );
      expect(
        frames.whereType<ObservationPatchFrame<TestUpdate>>(),
        hasLength(1),
      );

      // This patch no longer continues the accepted stamp.
      source.emit(
        const ObservationRawFrame.patch(
          expected: r1,
          next: r3,
          payload: TestUpdate(2),
        ),
      );
      await settle();
      expect(
        frames.whereType<ObservationPatchFrame<TestUpdate>>(),
        hasLength(1),
      );
      expect(
        frames.whereType<ObservationResyncRequiredFrame<TestUpdate>>(),
        hasLength(3),
      );

      source.emit(
        const ObservationRawFrame.snapshot(stamp: r3, payload: TestUpdate(3)),
      );
      source.emit(
        const ObservationRawFrame.patch(
          expected: r3,
          next: r4,
          payload: TestUpdate(4),
        ),
      );
      await settle();
      expect(
        frames.whereType<ObservationPatchFrame<TestUpdate>>(),
        hasLength(2),
      );

      await subscription.cancel();
    },
  );

  test('a source that closes while demand persists reconnects after the old handle joined', () async {
    final runtime = TestObservationRuntime(backoff: immediateBackoff);
    addTearDown(runtime.dispose);

    final lease = runtime.client.observe<TestSpeed>(const TestAgentKey('a'));
    await settle();
    final first = runtime.transport.sourceFor(
      'test.token_speed.v1',
      agentId: 'a',
    );
    first.emit(
      speedSnapshot(
        resourceKey: 'agent:a',
        ownerEpoch: 'e1',
        revision: 1,
        speed: 1,
      ),
    );
    await settle();
    expect(lease.current.value?.tokensPerSecond, 1);

    first.emit(const ObservationRawFrame.closed());
    await settleUntil(() => runtime.transport.opened.length == 2);

    // The old handle joined its real close before the new epoch opened.
    expect(first.closeCompleted, isTrue);
    expect(lease.current.phase, ObservationPhase.reconnecting);
    expect(lease.current.value?.tokensPerSecond, 1);

    final second = runtime.transport.opened.last;
    second.emit(
      speedSnapshot(
        resourceKey: 'agent:a',
        ownerEpoch: 'e2',
        revision: 1,
        speed: 2,
      ),
    );
    await settle();
    expect(lease.current.phase, ObservationPhase.ready);
    expect(lease.current.value?.tokensPerSecond, 2);

    await lease.release();
  });

  test(
    'an explicit client close ends the streams and never reconnects',
    () async {
      final runtime = TestObservationRuntime(backoff: immediateBackoff);

      final frames = <ObservationFrame<TestSpeed>>[];
      final subscription = runtime.client
          .frames<TestSpeed>(const TestAgentKey('a'))
          .listen(frames.add);
      await settle();
      final opened = runtime.transport.opened.length;

      await runtime.client.close(
        budget: ClientCloseBudget(const Duration(seconds: 1)),
      );
      await settle();

      final closed = frames.whereType<ObservationClosedFrame<TestSpeed>>();
      expect(closed, hasLength(1));
      expect(closed.single.origin, ObservationCloseOrigin.local);
      // An explicit close never reconnects.
      expect(runtime.transport.opened, hasLength(opened));
      // The real handle leaves the counts only after its close joined.
      await settleUntil(() => runtime.client.openSourceCount == 0);
      expect(runtime.client.openSourceCount, 0);
      expect(runtime.client.entryCount, 0);

      await subscription.cancel();
    },
  );

  test('closing the client leaves the injected parent scope usable', () async {
    final runtime = TestObservationRuntime();

    final lease = runtime.client.observe<TestSpeed>(const TestAgentKey('a'));
    await settle();
    await runtime.client.close(
      budget: ClientCloseBudget(const Duration(seconds: 1)),
    );

    // The registry owns a dedicated child scope, so the shared root scope of
    // the composition root is still open.
    final child = runtime.scope.child('after-client-close');
    expect(child, isNotNull);

    await lease.release();
    final report = await runtime.scope.close(
      budget: ClientCloseBudget(const Duration(seconds: 1)),
    );
    expect(report.complete, isTrue);
  });

  test('failure and deletion stay distinct and keep the last value', () async {
    final runtime = TestObservationRuntime();
    addTearDown(runtime.dispose);

    final failed = runtime.client.observe<TestRecovery>();
    await settle();
    final failing = runtime.transport.sourceFor('test.recovery.v1');
    failing.emit(recoverySnapshot(ownerEpoch: 'e1', revision: 1, issues: 2));
    await settle();
    expect(failed.current.value?.issues, 2);

    failing.fail(StateError('transport lost'));
    await settle();
    expect(failed.current.phase, ObservationPhase.reconnecting);
    expect(failed.current.error, isA<StateError>());
    expect(failed.current.value?.issues, 2);
    await failed.release();

    final deleted = runtime.client.observe<TestRecovery>();
    await settle();
    final deleting = runtime.transport.opened.last;
    deleting.emit(recoverySnapshot(ownerEpoch: 'e1', revision: 1, issues: 3));
    deleting.emit(const ObservationRawFrame.deleted());
    await settleUntil(() => deleted.current.phase == ObservationPhase.deleted);
    expect(deleted.current.value?.issues, 3);
    final openedBefore = runtime.transport.opened.length;
    await settle();
    // A permanent deletion never reconnects.
    expect(runtime.transport.opened, hasLength(openedBefore));
    await deleted.release();
  });

  test(
    'a failed cleanup keeps the original identity and opens no replacement',
    () async {
      final runtime = TestObservationRuntime();
      addTearDown(runtime.dispose);

      final lease = runtime.client.observe<TestSpeed>(const TestAgentKey('a'));
      await settle();
      final source = runtime.transport.sourceFor(
        'test.token_speed.v1',
        agentId: 'a',
      );
      source.closeFailure = StateError('close failed');

      await expectLater(lease.release(), throwsA(isA<StateError>()));
      expect(runtime.client.openSourceCount, 1);

      final next = runtime.client.observe<TestSpeed>(const TestAgentKey('a'));
      await settle();
      // The new demand waits; it does not create a parallel source.
      expect(runtime.transport.opened, hasLength(1));

      await runtime.client.retryCleanup(
        budget: ClientCloseBudget(const Duration(seconds: 1)),
      );
      await settleUntil(() => runtime.transport.opened.length == 2);
      expect(source.retryCloseCalls, 1);

      await next.release();
    },
  );

  test(
    'a paused observer reports the gap after the frames it admitted',
    () async {
      final runtime = TestObservationRuntime(frameCapacity: 2);
      addTearDown(runtime.dispose);

      final order = <String>[];
      final subscription = runtime.client.subscribe<TestNotice>().listen(
        (notice) => order.add('data:${notice.message}'),
        onError: (Object error) => order.add('error:${error.runtimeType}'),
      );
      await settle();
      final source = runtime.transport.sourceFor('test.notice.v1');

      subscription.pause();
      for (var index = 0; index < 10; index++) {
        source.emit(ObservationRawFrame.event(payload: TestNotice('n$index')));
      }
      await settle();
      subscription.resume();
      await settle();

      // The admitted frames come first; the gap is reported after them.
      expect(order, ['data:n0', 'data:n1', 'error:ObservationLagged']);

      await subscription.cancel();
    },
  );

  test(
    'a paused patch observer receives its admitted patches before the gap',
    () async {
      final runtime = TestObservationRuntime(frameCapacity: 2);
      addTearDown(runtime.dispose);

      const r1 = ResourceStamp(
        resourceKey: 'agent:a',
        ownerEpoch: 'e1',
        revision: 1,
      );
      const r2 = ResourceStamp(
        resourceKey: 'agent:a',
        ownerEpoch: 'e1',
        revision: 2,
      );
      const r3 = ResourceStamp(
        resourceKey: 'agent:a',
        ownerEpoch: 'e1',
        revision: 3,
      );
      const r4 = ResourceStamp(
        resourceKey: 'agent:a',
        ownerEpoch: 'e1',
        revision: 4,
      );
      const r5 = ResourceStamp(
        resourceKey: 'agent:a',
        ownerEpoch: 'e1',
        revision: 5,
      );

      final frames = <ObservationFrame<TestUpdate>>[];
      final subscription = runtime.client
          .frames<TestUpdate>(const TestAgentKey('a'))
          .listen(frames.add);
      await settle();
      final source = runtime.transport.sourceFor(
        'test.update.v1',
        agentId: 'a',
      );
      source.emit(
        const ObservationRawFrame.snapshot(stamp: r1, payload: TestUpdate(0)),
      );
      await settle();

      subscription.pause();
      source.emit(
        const ObservationRawFrame.patch(
          expected: r1,
          next: r2,
          payload: TestUpdate(1),
        ),
      );
      source.emit(
        const ObservationRawFrame.patch(
          expected: r2,
          next: r3,
          payload: TestUpdate(2),
        ),
      );
      source.emit(
        const ObservationRawFrame.patch(
          expected: r3,
          next: r4,
          payload: TestUpdate(3),
        ),
      );
      await settle();
      subscription.resume();
      await settle();

      final patches = frames
          .whereType<ObservationPatchFrame<TestUpdate>>()
          .toList();
      expect(patches.map((frame) => frame.value.upserted), [1, 2]);
      final gapIndex = frames.indexWhere(
        (frame) => frame is ObservationLaggedFrame<TestUpdate>,
      );
      final lastPatchIndex = frames.lastIndexWhere(
        (frame) => frame is ObservationPatchFrame<TestUpdate>,
      );
      expect(gapIndex, greaterThan(lastPatchIndex));

      // After the gap no delta is applied until a new baseline arrives.
      frames.clear();
      source.emit(
        const ObservationRawFrame.patch(
          expected: r4,
          next: r5,
          payload: TestUpdate(4),
        ),
      );
      await settle();
      expect(frames.whereType<ObservationPatchFrame<TestUpdate>>(), isEmpty);

      await subscription.cancel();
    },
  );

  test('an explicit cancel propagates the cleanup failure and keeps the handle for a retry', () async {
    final runtime = TestObservationRuntime();
    addTearDown(runtime.dispose);

    final subscription = runtime.client.subscribe<TestNotice>().listen((_) {});
    await settle();
    final source = runtime.transport.sourceFor('test.notice.v1');
    source.closeFailure = StateError('close failed');

    // The cancel future reports the real cleanup failure.
    await expectLater(subscription.cancel(), throwsA(isA<StateError>()));
    expect(source.closeCalls, 1);
    // A failed cleanup is never reported as success.
    expect(runtime.client.openSourceCount, 1);

    await runtime.client.retryCleanup(
      budget: ClientCloseBudget(const Duration(seconds: 1)),
    );
    await settleUntil(() => runtime.client.openSourceCount == 0);
    expect(source.retryCloseCalls, 1);
  });

  test('a cancelOnError cancellation records a cleanup failure without an unhandled error', () async {
    final runtime = TestObservationRuntime(frameCapacity: 2);
    addTearDown(runtime.dispose);

    final unhandled = <Object>[];
    await runZonedGuarded(() async {
      runtime.client.subscribe<TestNotice>().listen(
        (_) {},
        onError: (_) {},
        cancelOnError: true,
      );
      await settle();
      final source = runtime.transport.sourceFor('test.notice.v1');
      source.closeFailure = StateError('close failed');
      source.emit(const ObservationRawFrame.lagged(1));
      await settle();
    }, (error, stack) => unhandled.add(error));

    expect(unhandled, isEmpty);
    // The failed cleanup is recorded, never reported as success.
    expect(runtime.client.openSourceCount, 1);
    final source = runtime.transport.sourceFor('test.notice.v1');
    expect(source.closeCalls, 1);
  });

  test('repeated cancels release the demand exactly once', () async {
    final runtime = TestObservationRuntime();
    addTearDown(runtime.dispose);

    final subscription = runtime.client.subscribe<TestNotice>().listen((_) {});
    await settle();
    final source = runtime.transport.sourceFor('test.notice.v1');

    await subscription.cancel();
    await subscription.cancel();
    expect(source.closeCalls, 1);
    expect(runtime.client.entryCount, 0);
    expect(runtime.client.openSourceCount, 0);
  });

  test('an explicit close keeps a failed handle for a retry instead of faking success', () async {
    final runtime = TestObservationRuntime();
    final lease = runtime.client.observe<TestSpeed>(const TestAgentKey('a'));
    await settle();
    final source = runtime.transport.sourceFor(
      'test.token_speed.v1',
      agentId: 'a',
    );
    source.closeFailure = StateError('close failed');

    final report = await runtime.client.close(
      budget: ClientCloseBudget(const Duration(seconds: 1)),
    );
    expect(report.complete, isFalse);
    expect(runtime.client.openSourceCount, 1);

    await runtime.client.retryCleanup(
      budget: ClientCloseBudget(const Duration(seconds: 1)),
    );
    await settleUntil(() => runtime.client.openSourceCount == 0);
    expect(source.retryCloseCalls, 1);
    await lease.release();
  });

  test(
    'exhausted reconnects after a source close report a diagnosable failure',
    () async {
      final runtime = TestObservationRuntime(
        backoff: const ReconnectBackoff(
          baseDelay: Duration.zero,
          maxDelay: Duration.zero,
          maxAttempts: 1,
          stableWindow: Duration(hours: 1),
        ),
      );
      addTearDown(runtime.dispose);

      final lease = runtime.client.observe<TestSpeed>(const TestAgentKey('a'));
      await settle();
      final first = runtime.transport.sourceFor(
        'test.token_speed.v1',
        agentId: 'a',
      );
      first.emit(const ObservationRawFrame.closed());
      await settleUntil(() => runtime.transport.opened.length == 2);

      final second = runtime.transport.opened.last;
      second.emit(const ObservationRawFrame.closed());
      await settleUntil(() => lease.current.phase == ObservationPhase.failed);

      final error = lease.current.error;
      expect(error, isA<ObservationReconnectExhausted>());
      final exhausted = error! as ObservationReconnectExhausted;
      expect(exhausted.exportId, 'test.token_speed.v1');
      expect(exhausted.attempts, 1);

      await lease.release();
    },
  );

  test('two bindings of one table may not declare the same export id', () {
    expect(
      () => ObservationClient(
        bindings: const <Type, ObservationBinding<Object>>{
          TestSpeed: TestSpeedBinding(),
          TestNotice: _DuplicateExportIdNoticeBinding(),
        },
        transport: FakeObservationTransport(),
        scope: ClientScope(owner: 'duplicate-export-id'),
      ),
      throwsA(isA<StateError>()),
    );
  });

  test('a permanent deletion is not overwritten by a later close', () async {
    final runtime = TestObservationRuntime(backoff: immediateBackoff);

    final lease = runtime.client.observe<TestRecovery>();
    await settle();
    final source = runtime.transport.sourceFor('test.recovery.v1');
    source.emit(recoverySnapshot(ownerEpoch: 'e1', revision: 1, issues: 3));
    source.emit(const ObservationRawFrame.deleted());
    await settleUntil(() => lease.current.phase == ObservationPhase.deleted);

    // A late close of the same source neither overwrites the deletion nor
    // reconnects.
    source.emit(const ObservationRawFrame.closed());
    await settle();
    expect(lease.current.phase, ObservationPhase.deleted);
    expect(runtime.transport.opened, hasLength(1));

    // An explicit client close does not overwrite it either.
    await runtime.client.close(
      budget: ClientCloseBudget(const Duration(seconds: 1)),
    );
    expect(lease.current.phase, ObservationPhase.deleted);
  });
}

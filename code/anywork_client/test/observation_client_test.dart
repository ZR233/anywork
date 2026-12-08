import 'dart:async';

import 'package:anywork_client/lifecycle.dart' show ClientResourceClosed;
import 'package:anywork_client/observation_composition.dart';
import 'package:anywork_client/observations.dart';
import 'package:test/test.dart';

import 'support/observation_test_runtime.dart';

typedef SpeedAlias = Speed;

void main() {
  late Transport transport;
  late ClientScope scope;

  setUp(() {
    transport = Transport();
    scope = ClientScope(owner: 'test');
  });

  ObservationClient compose(
    Iterable<ObservationBinding<Object>> bindings, {
    int capacity = 32,
    ReconnectBackoff backoff = instantRetry,
  }) => composeObservationClient(
    bindings: bindings,
    transport: transport,
    scope: scope,
    frameCapacity: capacity,
    backoff: backoff,
  );

  ObservationClient client({
    int capacity = 32,
    bool reducer = true,
    ReconnectBackoff backoff = instantRetry,
  }) {
    final result = compose(
      [
        speedBinding('speed'),
        noticeBinding('notice'),
        directoryBinding(reducer: reducer),
      ],
      capacity: capacity,
      backoff: backoff,
    );
    addTearDown(() async {
      expect((await result.close(budget: budget())).unresolved, isEmpty);
    });
    return result;
  }

  test(
    'explicit bindings reject alias/ID conflicts before building the map',
    () {
      final speed = speedBinding('speed');
      final alias = globalBinding<SpeedAlias>(
        id: 'alias',
        delivery: ObservationDelivery.latest,
        resourceKey: 'alias',
        request: () => const Request('alias'),
        decode: (payload) => payload as SpeedAlias,
      );
      for (final (bindings, conflicts) in [
        ([speed, alias], ['Type', 'speed', 'alias']),
        ([speed, noticeBinding('speed')], ['export id', 'double', 'String']),
      ]) {
        expect(
          () => compose(bindings),
          throwsA(
            isA<ArgumentError>().having(
              (error) => error.toString(),
              'diagnostic',
              allOf(conflicts.map(contains).toList()),
            ),
          ),
        );
      }
    },
  );

  test('wrong, missing and extra keys, unbound types and unsuitable delivery never open', () async {
    final c = client();
    for (final call in [
      () => c.observe<Speed>(),
      () => c.frames<Speed>('a'),
      () => c.subscribe<String>(Agent.a),
    ]) {
      expect(call, throwsA(isA<ObservationKeyRejected>()));
    }
    expect(() => c.observe<int>(), throwsA(isA<ObservationBindingMissing>()));
    expect(
      () => c.observe<String>(),
      throwsA(isA<ObservationDeliveryRejected>()),
    );
    expect(
      () => c.subscribe<DirectoryValue>(Agent.a),
      throwsA(isA<ObservationDeliveryRejected>()),
    );
    expect(counts(c), (0, 0));
  });

  test('released lease revokes both watches and its waiter, without affecting its sibling', () async {
    final c = client();
    final a = c.observe<Speed>(Agent.a);
    final b = c.observe<Speed>(Agent.a);
    final other = c.observe<Speed>(Agent.b);
    final source = await transport.opening(0);
    final otherSource = await transport.opening(1);
    source.send(snapshot(1, 12.0));
    await b.state.waitFor((s) => s.stamp == stamp(1));

    final view = a.state;
    final callbacks = <Speed?>[];
    final watch = view.watch((s) => callbacks.add(s.value));
    final watchLatest = view.watchLatest((s) => callbacks.add(s.value));
    final cancelled = expectLater(
      view.waitFor((s) => s.stamp == stamp(2)),
      throwsA(isA<ClientResourceClosed>()),
    );

    final released = a.release();
    expect(
      (watch.isCancelled, watchLatest.observation.isCancelled),
      (true, true),
    );
    for (final subscribe in [
      () => view.watch((_) {}),
      () => view.watchLatest((_) {}),
    ]) {
      expect(subscribe, throwsA(isA<ClientResourceClosed>()));
    }
    await expectLater(
      view.waitFor((_) => true),
      throwsA(isA<ClientResourceClosed>()),
    );
    source.send(snapshot(2, 15.0));
    expect((await b.state.waitFor((s) => s.stamp == stamp(2))).value, 15.0);
    expect(await c.subscribe<Speed>(Agent.a).first, 15.0);
    await Future.wait([released, cancelled]);
    expect(
      [callbacks, a.current.value, transport.opened.length, source.closed],
      [isEmpty, 12.0, 2, false],
    );
    await b.release();
    expect(
      (source.closed, otherSource.closed, other.current.phase),
      (true, false, ObservationPhase.connecting),
    );
    await other.release();
  });

  test(
    'two distinct deltas produce a full, versioned snapshot for a late join',
    () async {
      transport.directoryBaseline = snapshot(1, DirectorySnapshot(['A', 'B']));
      final c = client();
      final early = Recorder(c.frames<DirectoryValue>(Agent.a));
      final source = await transport.opening(0);
      await pump();
      expect(early.kinds, [
        'snapshot',
      ]); // Waiting for the first cut is not a gap.
      source
        ..send(patch(1, 2, const DirectoryDelta(upsert: 'C')))
        ..send(patch(2, 3, const DirectoryDelta(remove: 'A')));
      await pump();

      final late = await c.frames<DirectoryValue>(Agent.a).first;
      expect(
        late,
        isA<ObservationSnapshotFrame<DirectoryValue>>()
            .having((f) => f.stamp, 'stamp', stamp(3))
            .having((f) => (f.value as DirectorySnapshot).threads, 'threads', {
              'B',
              'C',
            }),
      );
      expect(early.kinds, ['snapshot', 'patch', 'patch']);
      await early.subscription.cancel();
    },
  );

  test('source without reducer never replays a delta as baseline or stalls a healthy observer', () async {
    transport.directoryBaseline = snapshot(1, DirectorySnapshot(['A']));
    final c = client(reducer: false, capacity: 1);
    final healthy = Recorder(c.frames<DirectoryValue>(Agent.a));
    final source = await transport.opening(0);
    await pump();
    source.send(patch(1, 2, const DirectoryDelta(upsert: 'B')));
    await pump();
    final late = Recorder(c.frames<DirectoryValue>(Agent.a));
    source.send(patch(2, 3, const DirectoryDelta(remove: 'A')));
    await pump();
    expect(
      [healthy.kinds, late.kinds, transport.opened.length],
      [
        ['snapshot', 'patch', 'patch'],
        ['resync'],
        1,
      ],
    );
    await late.subscription.cancel();
    // The domain has independently loaded the list at r3.
    final recovered = Recorder(c.framesFrom<DirectoryValue>(stamp(3), Agent.a));
    source.send(patch(3, 4, const DirectoryDelta(upsert: 'C')));
    await pump();
    expect(
      [recovered.kinds, transport.opened.length],
      [
        ['patch'],
        1,
      ],
    );
    await c.close(budget: budget());
    await Future.wait([healthy.done, recovered.done]);
  });

  for (final explicit in [false, true]) {
    test(
      'source ${explicit ? 'resync demand' : 'revision gap'} joins old source before opening a real baseline',
      () async {
        transport.directoryBaseline = snapshot(1, DirectorySnapshot(['A']));
        final c = client(backoff: const ReconnectBackoff(maxAttempts: 0));
        final output = Recorder(c.frames<DirectoryValue>(Agent.a));
        final old = await transport.opening(0);
        await pump();

        transport.directoryBaseline = snapshot(
          4,
          DirectorySnapshot(['D']),
          epoch: 'e2',
        );
        final ack = old.closeGate = Completer<void>();
        old.send(
          explicit
              ? const ObservationRawFrame.resyncRequired()
              : patch(3, 4, const DirectoryDelta(upsert: 'D')),
        );
        await pump();
        expect((old.closeRequested, transport.opened.length), (true, 1));
        ack.complete();
        final replacement = await transport.opening(1);
        expect(old.closed, isTrue);
        replacement.send(
          patch(4, 5, const DirectoryDelta(upsert: 'E'), epoch: 'e2'),
        );
        await pump();
        expect(output.kinds, ['snapshot', 'resync', 'snapshot', 'patch']);
        expect(
          output.frames
              .whereType<ObservationSnapshotFrame<DirectoryValue>>()
              .last
              .stamp,
          stamp(4, epoch: 'e2'),
        );
        await output.subscription.cancel();
      },
    );
  }

  for (final terminal in ['deleted', 'closed', 'error']) {
    test(
      'capacity=1 retains $terminal after patch overflow and admits a fresh baseline',
      () async {
        transport.directoryBaseline = snapshot(1, DirectorySnapshot(['A']));
        final c = client(reducer: false, capacity: 1);
        final slow = Recorder(c.frames<DirectoryValue>(Agent.a));
        final healthy = Recorder(c.frames<DirectoryValue>(Agent.a));
        slow.subscription.pause();
        final source = await transport.opening(0);
        source
          ..send(patch(1, 2, const DirectoryDelta(upsert: 'B')))
          ..send(patch(2, 3, const DirectoryDelta(remove: 'A')))
          ..send(snapshot(4, DirectorySnapshot(['D'])));
        await pump();
        slow.subscription.resume();
        expect(slow.kinds, ['lag:observer:1', 'resync', 'snapshot']);
        slow.subscription.pause();
        source.send(patch(4, 5, const DirectoryDelta(upsert: 'E')));
        await pump();
        switch (terminal) {
          case 'deleted':
            source.send(ObservationRawFrame.deleted(stamp: stamp(6)));
          case 'error':
            source.send(const ObservationRawFrame.event(payload: 'illegal'));
          case 'closed':
            expect((await c.close(budget: budget())).complete, isTrue);
        }
        await healthy.done;
        await source.closeAcknowledged;
        expect(
          source.closed,
          isTrue,
          reason: 'native cleanup does not wait for paused consumers',
        );
        expect(healthy.kinds, [
          'snapshot',
          'patch',
          'patch',
          'snapshot',
          'patch',
          if (terminal != 'error') terminal,
        ]);
        slow.subscription.resume();
        await slow.done;
        expect(slow.kinds, [
          'lag:observer:1',
          'resync',
          'snapshot',
          'patch',
          if (terminal != 'error') terminal,
        ]);
        if (terminal == 'error')
          expect(slow.errors, [isA<ObservationProtocolMismatch>()]);
      },
    );
  }

  test('canonical baseline repairs one paused observer without reopening the shared source', () async {
    transport.directoryBaseline = snapshot(1, DirectorySnapshot(['A']));
    final c = client(capacity: 1);
    final slow = Recorder(c.frames<DirectoryValue>(Agent.a));
    slow.subscription.pause();
    final source = await transport.opening(0);
    source.send(patch(1, 2, const DirectoryDelta(upsert: 'B')));
    await pump();
    slow.subscription.resume();
    expect(
      slow.frames.last,
      isA<ObservationSnapshotFrame<DirectoryValue>>()
          .having((f) => f.stamp, 'stamp', stamp(2))
          .having((f) => (f.value as DirectorySnapshot).threads, 'threads', {
            'A',
            'B',
          }),
    );
    expect(transport.opened, hasLength(1));
    await slow.subscription.cancel();
  });

  test('broadcast resumes in retained order with a local gap and independent native lag', () async {
    final c = client(capacity: 1);
    final output = Recorder(c.frames<String>());
    output.subscription
      ..pause()
      ..pause();
    final source = await transport.opening(0);
    for (final value in ['one', 'two', 'three']) {
      source.send(ObservationRawFrame.event(payload: value));
    }
    await pump();
    output.subscription.resume();
    expect(output.kinds, isEmpty);
    output.subscription.resume();
    source
      ..send(const ObservationRawFrame.lagged(4))
      ..send(const ObservationRawFrame.event(payload: 'four'));
    await pump();
    expect(output.kinds, ['one', 'lag:observer:2', 'lag:native:4', 'four']);
    await output.subscription.cancel();
  });

  test('close immediately forgets a synchronous acquire, cancels waiters, and leaves the parent usable', () async {
    final c = client();
    final lease = c.observe<Speed>(Agent.a);
    final cancelled = expectLater(
      lease.state.waitFor((_) => false),
      throwsA(isA<ClientResourceClosed>()),
    );
    expect((await c.close(budget: budget())).complete, isTrue);
    expect(counts(c), (0, 0));
    expect(transport.opened, isEmpty);
    await cancelled;
    await scope.child('sibling').close(budget: budget());
  });

  test(
    'an already-admitted open that returns late is closed by the same report',
    () async {
      final c = client();
      final gate = Completer<void>();
      transport.openingGate = gate.future;
      c.observe<Speed>(Agent.a);
      await pump();
      final pending = await c.close(budget: budget(Duration.zero));
      expect(
        pending.unresolved.single.stages.map((stage) => stage.phase),
        contains(ClientClosePhase.opening),
      );
      gate.complete();
      final source = await transport.opening(0);
      expect((await c.close(budget: budget())).complete, isTrue);
      expect(counts(c), (0, 0));
      expect(source.closes, [pending.unresolved.single.resourceId]);
    },
  );

  test(
    'close during backoff cancels replacement and forgets its entry',
    () async {
      final c = client(
        backoff: const ReconnectBackoff(
          baseDelay: Duration(hours: 1),
          maxDelay: Duration(hours: 1),
        ),
      );
      final lease = c.observe<Speed>(Agent.a);
      final source = await transport.opening(0);
      await pump();
      source.send(const ObservationRawFrame.closed());
      await pump();
      expect(
        (lease.current.phase, counts(c)),
        (ObservationPhase.reconnecting, (1, 0)),
      );
      expect((await c.close(budget: budget())).complete, isTrue);
      expect(counts(c), (0, 0));
      expect(transport.opened, hasLength(1));
    },
  );

  test('delete keeps the last material stamp, and a late observer gets only the terminal', () async {
    final c = client();
    final lease = c.observe<Speed>(Agent.a);
    final source = await transport.opening(0);
    source
      ..send(snapshot(1, 42.0))
      ..send(ObservationRawFrame.deleted(stamp: stamp(2)));
    await pump();
    final state = lease.current;
    expect(
      (state.phase, state.value, state.stamp, state.terminalStamp),
      (ObservationPhase.deleted, 42.0, stamp(1), stamp(2)),
    );
    expect(await c.frames<Speed>(Agent.a).toList(), [
      isA<ObservationDeletedFrame<Speed>>(),
    ]);
    expect(counts(c), (1, 0));
    expect((await c.close(budget: budget())).complete, isTrue);
    expect(counts(c), (0, 0));
  });

  test('close budget reports real unfinished work and cleanup retries the original identity', () async {
    final c = client();
    c.observe<Speed>(Agent.a);
    final source = await transport.opening(0);
    await pump();
    source.lateRead = true;
    final timedOut = await c.close(budget: budget(Duration.zero));
    expect(timedOut.unresolved.single.resourceId, source.resourceId);
    expect(counts(c), (1, 1));
    source.closeFailure = StateError('native close failed');
    final late = failure(StudioFailureCode.unavailable, retryable: true);
    source.fail(late);
    final failed = await c.close(budget: budget());
    expect(
      failed.unresolved.single,
      isA<UnresolvedResource>()
          .having((r) => r.resourceId, 'identity', source.resourceId)
          .having((r) => r.reason, 'reason', isA<StateError>()),
    );
    expect(
      failed.unresolved.single.stages,
      contains(
        isA<ClientResourceStage>()
            .having((s) => s.phase, 'phase', ClientClosePhase.consumer)
            .having((s) => s.error, 'late read error', same(late)),
      ),
    );
    expect(counts(c), (1, 1));

    expect((await c.retryCleanup(budget: budget())).complete, isTrue);
    expect(counts(c), (0, 0));
    expect(source.closes, [source.resourceId, source.resourceId]);
    expect(transport.opened, hasLength(1));
  });

  test('cancel reports close failure, and a new demand waits for cleanup of the old identity', () async {
    final c = client();
    final output = Recorder(c.frames<Speed>(Agent.a));
    final old = await transport.opening(0);
    final problem = old.closeFailure = StateError('failed close');
    final cancelled = output.subscription.cancel();
    expect(output.subscription.cancel(), same(cancelled));
    await expectLater(cancelled, throwsA(same(problem)));

    final next = c.observe<Speed>(Agent.a);
    await pump();
    expect(transport.opened, hasLength(1));
    expect((await c.retryCleanup(budget: budget())).complete, isTrue);
    final replacement = await transport.opening(1);
    replacement.send(snapshot(1, 14.0));
    expect((await next.state.waitFor((s) => s.hasValue)).value, 14.0);
    expect(old.closes, [old.resourceId, old.resourceId]);
  });

  final protocolFailures = <String, ObservationRawFrame>{
    'owner cut rollback': snapshot(2, 4.0, epoch: 'older'),
    'deletion on a wrong cut': ObservationRawFrame.deleted(
      stamp: stamp(2, epoch: 'wrong'),
    ),
    'revision rollback': snapshot(0, 4.0),
    'lag on latest': const ObservationRawFrame.lagged(1),
    'patch on latest': patch(1, 2, const DirectoryDelta(remove: 'A')),
    'wrong payload': snapshot(2, 'not speed'),
  };
  for (final (name, invalid) in protocolFailures.entries.map(
    (e) => (e.key, e.value),
  )) {
    test('$name is terminal and not replayed as a ready state', () async {
      final c = client();
      final lease = c.observe<Speed>(Agent.a);
      final source = await transport.opening(0);
      source
        ..send(snapshot(1, 1.0))
        ..send(invalid);
      await pump();
      expect(
        (lease.current.phase, lease.current.value, lease.current.stamp),
        (ObservationPhase.failed, 1.0, stamp(1)),
      );
      await expectLater(
        c.frames<Speed>(Agent.a),
        emitsInOrder([
          emitsError(isA<ObservationProtocolMismatch>()),
          emitsDone,
        ]),
      );
      expect((source.closed, transport.opened.length), (true, 1));
    });
  }

  test('patch stamps must advance; broadcast lag must be positive', () async {
    final c = client();
    transport.directoryBaseline = snapshot(1, DirectorySnapshot(['A']));
    final updates = Recorder(c.frames<DirectoryValue>(Agent.a));
    final notices = Recorder(c.frames<String>());
    (await transport.opening(0))
        .send(patch(1, 1, const DirectoryDelta(remove: 'A')));
    (await transport.opening(1)).send(const ObservationRawFrame.lagged(0));
    await Future.wait([updates.done, notices.done]);
    expect(updates.errors, [isA<ObservationProtocolMismatch>()]);
    expect(notices.errors, [isA<ObservationProtocolMismatch>()]);
  });

  for (final error in [
    failure(StudioFailureCode.notFound),
    failure(StudioFailureCode.permissionDenied, retryable: true),
    StateError('program error'),
  ]) {
    test('$error does not consume reconnect attempts', () async {
      final c = client();
      final lease = c.observe<Speed>(Agent.a);
      final source = await transport.opening(0);
      await pump();
      source.fail(error);
      await pump();
      expect(
        (lease.current.phase, lease.current.error, transport.opened.length),
        (ObservationPhase.failed, error, 1),
      );
    });
  }

  test('recoverable failures have one shared bounded budget, even with repeated attach', () async {
    final delays = <Duration>[];
    const base = Duration(milliseconds: 2);
    const max = Duration(milliseconds: 3);
    const stable = Duration(hours: 1);
    await runZoned(
      () async {
        final c = client(
          backoff: const ReconnectBackoff(
            baseDelay: base,
            maxDelay: max,
            maxAttempts: 2,
            stableWindow: stable,
          ),
        );
        final active = c.observe<Speed>(Agent.a);
        for (var index = 0; index < 3; index++) {
          final source = await transport.opening(index);
          await pump();
          await c.observe<Speed>(Agent.a).release();
          source.fail(failure(StudioFailureCode.unavailable, retryable: true));
        }
        await pump();
        await c.observe<Speed>(Agent.a).release();
        expect(
          active.current.error,
          isA<ObservationReconnectExhausted>().having(
            (e) => e.attempts,
            'attempts',
            2,
          ),
        );
        expect(delays, [
          base,
          max,
        ], reason: 'a source with no baseline never arms stability');
        expect(transport.opened, hasLength(3));
      },
      zoneSpecification: ZoneSpecification(
        createTimer: (_, parent, zone, delay, callback) {
          if (delay == base || delay == max || delay == stable)
            delays.add(delay);
          return parent.createTimer(zone, delay, callback);
        },
      ),
    );
  });

  test(
    'a valid baseline starts stability and restores the spent retry budget',
    () async {
      const stable = Duration(hours: 1);
      final window = Completer<void>();
      await runZoned(
        () async {
          final c = client(
            backoff: const ReconnectBackoff(
              baseDelay: Duration.zero,
              maxAttempts: 1,
              stableWindow: stable,
            ),
          );
          final lease = c.observe<Speed>(Agent.a);
          final first = await transport.opening(0);
          await pump();
          first.send(const ObservationRawFrame.closed());
          final second = await transport.opening(1);
          second.send(snapshot(1, 11.0));
          await window.future.timeout(const Duration(seconds: 1));
          second.send(const ObservationRawFrame.closed());
          final third = await transport.opening(2);
          third.send(snapshot(1, 12.0, epoch: 'e2'));
          expect(
            (await lease.state.waitFor((s) => s.stamp == stamp(1, epoch: 'e2')))
                .value,
            12.0,
          );
        },
        zoneSpecification: ZoneSpecification(
          createTimer: (_, parent, zone, delay, callback) {
            if (delay != stable)
              return parent.createTimer(zone, delay, callback);
            return parent.createTimer(zone, Duration.zero, () {
              callback();
              if (!window.isCompleted) window.complete();
            });
          },
        ),
      );
    },
  );

  test('a late read error from a sealed source cannot consume the replacement budget', () async {
    final c = client(backoff: const ReconnectBackoff(maxAttempts: 0));
    final old = Recorder(c.frames<Speed>(Agent.a));
    final source = await transport.opening(0);
    await pump();
    source.lateRead = true;

    final cancelled = old.subscription.cancel();
    final newLease = c.observe<Speed>(Agent.a);
    source.fail(failure(StudioFailureCode.unavailable, retryable: true));
    await cancelled;
    final replacement = await transport.opening(1);
    replacement.send(snapshot(1, 10.0, epoch: 'e2'));
    expect((await newLease.state.waitFor((s) => s.hasValue)).value, 10.0);
    expect(transport.opened, hasLength(2));
    expect(old.errors, isEmpty);
  });
}

(int, int) counts(ObservationClient client) =>
    (client.entryCount, client.openSourceCount);

final class Recorder<T extends Object> {
  Recorder(Stream<ObservationFrame<T>> stream) {
    subscription = stream.listen(
      frames.add,
      onError: errors.add,
      onDone: _done.complete,
    );
  }

  final frames = <ObservationFrame<T>>[];
  final errors = <Object>[];
  final _done = Completer<void>();
  Future<void> get done => _done.future.timeout(const Duration(seconds: 1));
  // Tests either cancel explicitly or observe the terminal via [done].
  // ignore: cancel_subscriptions
  late final StreamSubscription<ObservationFrame<T>> subscription;

  List<String> get kinds => [
    for (final frame in frames)
      switch (frame) {
        ObservationSnapshotFrame<T>() => 'snapshot',
        ObservationPatchFrame<T>() => 'patch',
        ObservationEventFrame<T>(:final value) => '$value',
        ObservationLaggedFrame<T>(:final origin, :final missed) =>
          'lag:${origin.name}:$missed',
        ObservationResyncRequiredFrame<T>() => 'resync',
        ObservationDeletedFrame<T>() => 'deleted',
        ObservationClosedFrame<T>() => 'closed',
      },
  ];
}

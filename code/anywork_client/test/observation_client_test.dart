import 'dart:async';

import 'package:anywork_client/lifecycle.dart' show ClientResourceClosed;
import 'package:anywork_client/models.dart'
    show HostMcpScope, McpCatalogSnapshot, McpScope;
import 'package:anywork_client/observation_requests.dart';
import 'package:anywork_client/observation_composition.dart';
import 'package:anywork_client/observations.dart';
import 'package:anywork_client/src/observation/observation_client.dart'
    show attachObservationProjection;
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
    ReconnectBackoff backoff = instantRetry,
  }) => composeObservationClient(
    bindings: bindings,
    transport: transport,
    scope: scope,
    backoff: backoff,
  );

  ObservationClient client({ReconnectBackoff backoff = instantRetry}) {
    final result = compose([
      speedBinding('speed'),
      globalBinding<String>(id: 'notice'),
    ], backoff: backoff);
    addTearDown(() async {
      expect((await result.close(budget: budget())).unresolved, isEmpty);
    });
    return result;
  }

  test(
    'explicit bindings reject alias/ID conflicts before building the map',
    () {
      final speed = speedBinding('speed');
      final alias = globalBinding<SpeedAlias>(id: 'alias');
      for (final (bindings, conflicts) in [
        ([speed, alias], ['Type', 'speed', 'alias']),
        (
          [speed, globalBinding<String>(id: 'speed')],
          ['export id', 'double', 'String'],
        ),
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

  test('projection installs once per lease and retires independently of raw demand', () async {
    final c = client();
    final raw = c.observe<Speed>(Agent.a);
    final projected = c.observe<Speed>(Agent.a);
    final sibling = c.observe<Speed>(Agent.a);
    final source = await transport.opening(0);
    final seen = <double>[];
    var retires = 0;
    final failure = StateError('prepare failed');

    void attach() => attachObservationProjection<Speed>(projected, () {
      expect(attach, throwsStateError);
      expect(
        () => attachObservationProjection<Speed>(sibling, () => (_) {}, () {}),
        throwsStateError,
      );
      throw failure;
    }, () => retires++);

    expect(attach, throwsA(same(failure)));
    expect(
      retires,
      0,
      reason: 'rollback must not synchronously mutate a mirror',
    );
    await pump();
    expect(retires, 1);
    attachObservationProjection<Speed>(
      projected,
      () => (state) {
        if (state.value case final value?) seen.add(value);
      },
      () => retires++,
    );
    expect(attach, throwsStateError);
    source.send(snapshot(1, 4.0));
    await raw.state.waitFor((s) => s.stamp == stamp(1));
    expect(seen, [4]);
    await projected.release();
    expect(retires, 2, reason: 'failed and duplicate attach added no demand');
    source.send(snapshot(2, 5.0));
    expect((await raw.state.waitFor((s) => s.stamp == stamp(2))).value, 5);
    expect(seen, [4]);
    expect(source.closeRequested, isFalse);
    await sibling.release();
    await raw.release();
    expect(source.closes, [source.resourceId]);
  });

  test(
    'release during create rolls back and preserves original close failure',
    () async {
      final c = client();
      final lease = c.observe<Speed>(Agent.a);
      final source = await transport.opening(0);
      final problem = source.closeFailure = StateError('close failed');
      late Future<void> release;
      var retires = 0;
      expect(
        () => attachObservationProjection<Speed>(lease, () {
          release = lease.release();
          return (_) => fail('reentrantly released projection delivered state');
        }, () => retires++),
        throwsA(isA<ClientResourceClosed>()),
      );
      await expectLater(release, throwsA(same(problem)));
      expect(retires, 1);
      expect(lease.retirementResourceIds, [source.resourceId]);
      expect((await c.close(budget: budget())).complete, isFalse);
      expect((await c.retryCleanup(budget: budget())).complete, isTrue);
      expect(source.closes, [source.resourceId, source.resourceId]);
      expect(counts(c), (0, 0));
    },
  );

  test('equal cuts do not replace payload or redeliver on the same or a replacement source', () async {
    final c = client();
    final lease = c.observe<Speed>(Agent.a);
    final output = Recorder(c.subscribe<Speed>(Agent.a));
    final first = await transport.opening(0);
    first.send(snapshot(1, 10.0));
    await lease.state.waitFor((s) => s.stamp == stamp(1));
    first.send(snapshot(1, 11.0));
    await pump();
    expect(output.values, [10]);
    expect(lease.current.value, 10);

    c.retry<Speed>(Agent.a);
    final second = await transport.opening(1);
    second.send(snapshot(1, 12.0));
    await lease.state.waitFor((s) => s.phase == ObservationPhase.ready);
    expect(lease.current.value, 10);
    expect(output.values, [10]);
    second.send(snapshot(4, 40.0));
    await lease.state.waitFor((s) => s.stamp == stamp(4));
    expect(output.values, [10, 40]);
    await output.subscription.cancel();
    await lease.release();
  });

  test('wrong, missing and extra keys and unbound types never open', () async {
    final c = client();
    for (final call in [
      () => c.observe<Speed>(),
      () => c.subscribe<Speed>('a'),
      () => c.subscribe<String>(Agent.a),
    ]) {
      expect(call, throwsA(isA<ObservationKeyRejected>()));
    }
    expect(() => c.observe<int>(), throwsA(isA<ObservationBindingMissing>()));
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
    'ten leases share one source and joining the last release closes it',
    () async {
      final c = client();
      final leases = List.generate(10, (_) => c.observe<Speed>(Agent.a));
      final source = await transport.opening(0);
      source.send(snapshot(1, 10.0));
      final states = await Future.wait([
        for (final lease in leases) lease.state.waitFor((s) => s.hasValue),
      ]);
      expect(states.map((state) => state.value), everyElement(10.0));
      expect((c.demandCount<Speed>(Agent.a), counts(c)), (10, (1, 1)));
      expect(transport.opened, hasLength(1));
      await Future.wait(leases.take(9).map((lease) => lease.release()));
      expect(source.closeRequested, isFalse);
      await leases.last.release();
      expect(source.closes, [source.resourceId]);
      expect(counts(c), (0, 0));
    },
  );

  for (final deleted in [false, true]) {
    test(
      'paused latest stream coalesces values without losing ${deleted ? 'deletion' : 'close'}',
      () async {
        final c = client();
        final lease = c.observe<Speed>(Agent.a);
        final output = Recorder(c.subscribe<Speed>(Agent.a));
        final signal = Completer<void>();
        output.subscription
          ..pause()
          ..pause(signal.future);
        final states = <ObservationPhase>[];
        final watch = lease.state.watch((state) => states.add(state.phase))
          ..pause();
        final source = await transport.opening(0);
        for (var revision = 1; revision <= 10; revision++) {
          source.send(snapshot(revision, revision.toDouble()));
        }
        await lease.state.waitFor((s) => s.stamp == stamp(10));
        if (deleted) {
          source.send(ObservationRawFrame.deleted(stamp: deletion()));
          await source.closeAcknowledged;
        } else {
          expect((await c.close(budget: budget())).complete, isTrue);
        }
        expect(output.values, isEmpty);
        expect(states, isEmpty);
        output.subscription.resume();
        await pump();
        expect(output.values, isEmpty, reason: 'one pause remains');
        signal.complete();
        await output.done;
        expect(output.values, [10.0]);
        expect(output.errors, deleted ? [isA<ObservationDeleted>()] : isEmpty);
        watch.resume();
        expect(states, [
          deleted ? ObservationPhase.deleted : ObservationPhase.closed,
        ]);
        if (!deleted) {
          expect(watch.isCancelled, isTrue);
          expect(source.closes, [source.resourceId]);
          expect(counts(c), (0, 0));
        }
        await lease.release();
      },
    );
  }

  test(
    'wrong native handle identity is closed without admitting any values',
    () async {
      final c = client();
      transport.wrongIdentity = const ClientResourceId('wrong-scope', 1);
      final lease = c.observe<Speed>(Agent.a);
      final source = await transport.opening(0);
      await source.closeAcknowledged;
      expect(source.closes, [transport.wrongIdentity]);
      expect(lease.current.phase, ObservationPhase.failed);
      expect(lease.current.value, isNull);
      expect(
        lease.current.error,
        isA<StateError>().having(
          (error) => error.message,
          'identity failure',
          contains('different resource identity'),
        ),
      );
      await lease.release();
    },
  );

  test('Studio bindings build typed keys and reject a mismatched snapshot for the request', () async {
    final c = compose(createStudioObservationBindings());
    addTearDown(
      () async => expect((await c.close(budget: budget())).complete, isTrue),
    );
    final kind = StudioObservation.mcpCatalog;
    final expected = kind.requestFor(
      const McpScope.ssh(sshAlias: 'build/host'),
    );
    expect(expected, isA<ObservationRequest<McpScope>>());
    expect(
      expected.resourceKey,
      '["config.mcp_catalog.v1","ssh","build/host"]',
    );
    expect(StudioObservation.of(expected), kind);
    expect(
      () => kind.requestFor(const McpScope.ssh(sshAlias: ' ')),
      throwsA(isA<ObservationKeyRejected>()),
    );

    final lease = c.observe<McpCatalogSnapshot>(
      const McpScope.ssh(sshAlias: 'build/host'),
    );
    final source = await transport.opening(0);
    expect(transport.opened.single.$1.resourceKey, expected.resourceKey);
    source.send(
      ObservationRawFrame.snapshot(
        stamp: ResourceStamp(
          resourceKey: expected.resourceKey,
          ownerEpoch: 'e1',
          revision: 1,
        ),
        payload: const McpCatalogSnapshot(scope: HostMcpScope()),
      ),
    );
    await expectLater(
      lease.state.waitFor((state) => state.hasValue),
      throwsA(isA<ObservationProtocolMismatch>()),
    );
    expect(lease.current.hasValue, isFalse);
    await lease.release();
  });

  for (final withBaseline in [false, true]) {
    test(
      'close seals old lease views ${withBaseline ? 'after baseline' : 'before open'}',
      () async {
        final c = client();
        final lease = c.observe<Speed>(Agent.a);
        final view = lease.state;
        final source = withBaseline ? await transport.opening(0) : null;
        if (source != null) {
          source.send(snapshot(1, 12.0));
          await view.waitFor((state) => state.hasValue);
        }
        final states = <ObservationPhase>[];
        final watch = view.watch((state) => states.add(state.phase));
        final cancelled = expectLater(
          view.waitFor((_) => false),
          throwsA(isA<ClientResourceClosed>()),
        );

        expect((await c.close(budget: budget())).complete, isTrue);
        expect(counts(c), (0, 0));
        expect(states, [ObservationPhase.closed]);
        expect(watch.isCancelled, isTrue);
        if (source == null) {
          expect(transport.opened, isEmpty);
        } else {
          expect(source.closes, [source.resourceId]);
        }
        expect(view.value.phase, ObservationPhase.closed);
        expect(view.value.value, withBaseline ? 12.0 : null);
        expect(
          () => view.watch(
            (state) => states.add(state.phase),
            fireImmediately: true,
          ),
          throwsA(isA<ClientResourceClosed>()),
        );
        expect(
          () => view.watchLatest((state) => states.add(state.phase)),
          throwsA(isA<ClientResourceClosed>()),
        );
        await expectLater(
          view.waitFor((_) => true),
          throwsA(isA<ClientResourceClosed>()),
        );
        expect(states, [ObservationPhase.closed]);
        await cancelled;
        await lease.release();
        await lease.release();
        expect(counts(c), (0, 0));
        await scope.child('sibling').close(budget: budget());
      },
    );
  }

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
      ..send(ObservationRawFrame.deleted(stamp: deletion()));
    await pump();
    final state = lease.current;
    expect(
      (state.phase, state.value, state.stamp, state.terminalStamp),
      (ObservationPhase.deleted, 42.0, stamp(1), deletion()),
    );
    await expectLater(
      c.subscribe<Speed>(Agent.a),
      emitsInOrder([
        emitsError(
          isA<ObservationDeleted>().having(
            (error) => error.stamp,
            'deletion identity',
            deletion(),
          ),
        ),
        emitsDone,
      ]),
    );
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
    final output = Recorder(c.subscribe<Speed>(Agent.a));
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
      stamp: deletion(revision: 2, epoch: 'wrong'),
    ),
    'revision rollback': snapshot(0, 4.0),
    'deletion with wrong resource key': ObservationRawFrame.deleted(
      stamp: deletion(agent: Agent.b),
    ),
    'wrong snapshot key': snapshot(2, 4.0, agent: Agent.b),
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
        c.subscribe<Speed>(Agent.a),
        emitsInOrder([
          emitsError(isA<ObservationProtocolMismatch>()),
          emitsDone,
        ]),
      );
      expect((source.closed, transport.opened.length), (true, 1));
    });
  }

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

  test(
    'retry seals a pending old-epoch snapshot before opening the new source',
    () async {
      final c = client();
      final lease = c.observe<Speed>(Agent.a);
      final old = await transport.opening(0);
      old.send(snapshot(1, 5.0));
      await lease.state.waitFor((s) => s.stamp == stamp(1));
      old.lateRead = true;
      c.retry<Speed>(Agent.a);
      await pump();
      expect(transport.opened, hasLength(1));
      old.send(snapshot(2, 99.0));
      final replacement = await transport.opening(1);
      expect(lease.current.value, 5.0);
      replacement.send(snapshot(1, 7.0, epoch: 'e2'));
      expect(
        (await lease.state.waitFor((s) => s.stamp == stamp(1, epoch: 'e2')))
            .value,
        7.0,
      );
      await lease.release();
    },
  );

  test('a late read error from a sealed source cannot consume the replacement budget', () async {
    final c = client(backoff: const ReconnectBackoff(maxAttempts: 0));
    final old = Recorder(c.subscribe<Speed>(Agent.a));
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
  Recorder(Stream<T> stream) {
    subscription = stream.listen(
      values.add,
      onError: errors.add,
      onDone: _done.complete,
    );
  }

  final values = <T>[];
  final errors = <Object>[];
  final _done = Completer<void>();
  Future<void> get done => _done.future.timeout(const Duration(seconds: 1));
  // Tests either cancel explicitly or observe the terminal via [done].
  // ignore: cancel_subscriptions
  late final StreamSubscription<T> subscription;
}

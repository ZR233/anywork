import 'dart:async';

import 'package:anywork_client/lifecycle.dart';
import 'package:anywork_client/statistics.dart';
import 'package:anywork_client/statistics_ports.dart';
import 'package:test/test.dart';

import 'support/agent_statistics_fake_port.dart';

/// Same agent bytes in another session are a different agent.
final _agentA = AgentKey(sessionId: 'session-1', agentId: 'agent-1');
final _agentB = AgentKey(sessionId: 'session-1', agentId: 'agent-2');
final _agentC = AgentKey(sessionId: 'session-2', agentId: 'agent-1');

/// A snapshot whose content identifies both its owner and its revision, so a
/// test can prove which agent's data an observer actually received.
AgentStatisticsSnapshot _snapshot(
  AgentKey agent, {
  String ownerEpoch = 'owner-1',
  int revision = 1,
  ActiveStatistics? active,
}) => AgentStatisticsSnapshot(
  agent: agent,
  ownerEpoch: ownerEpoch,
  revision: revision,
  updatedAt: 1700000000 + revision,
  active: active,
  totals: AgentUsageTotals(
    measured: TokenCounters(
      outputTokens: KnownCounter(
        known: revision,
        completeness: StatisticsCompleteness.complete,
      ),
    ),
  ),
  cost: AgentCostSummary.empty,
  health: const StatisticsHealth(),
);

AgentStatisticsRepository _repository(FakeAgentStatisticsPort port) =>
    createAgentStatisticsRepository(port: port, owner: 'test');

ClientCloseBudget _budget() => ClientCloseBudget(const Duration(seconds: 5));

/// Lets the microtask chain of a settlement finish; microtasks always run
/// before the timer fires, so this never depends on timing.
Future<void> _settlementTurn() => Future<void>.delayed(Duration.zero);

Future<AgentStatisticsState> _ready(AgentStateProbe probe) =>
    probe.waitForPhase(AgentStatisticsPhase.ready);

void main() {
  late FakeAgentStatisticsPort port;
  late AgentStatisticsRepository repository;

  setUp(() {
    port = FakeAgentStatisticsPort();
    repository = _repository(port);
  });

  group('shared latest-value feed', () {
    test(
      'one feed serves every observer of a key and closes after the last one',
      () async {
        final first = AgentStateProbe(repository, _agentA);
        expect(first.initial.phase, AgentStatisticsPhase.connecting);
        expect(first.initial.hasSnapshot, isFalse);
        final feed = await port.waitForFeed(_agentA);
        feed.emitSnapshot(_snapshot(_agentA, revision: 1));
        final ready = await _ready(first);
        expect(ready.snapshot!.totals.measured.outputTokens.known, 1);
        // The listener was registered before the feed opened: no gap to miss.
        expect(first.states.first.phase, AgentStatisticsPhase.ready);

        final second = AgentStateProbe(repository, _agentA);
        expect(second.initial.phase, AgentStatisticsPhase.ready);
        expect(second.initial.snapshot, same(ready.snapshot));
        expect(port.openCount, 1);

        feed.emitSnapshot(_snapshot(_agentA, revision: 2));
        expect(
          (await first.waitFor((s) => s.snapshot!.revision == 2))
              .snapshot!
              .revision,
          2,
        );
        expect(
          (await second.waitFor((s) => s.snapshot!.revision == 2))
              .snapshot!
              .revision,
          2,
        );

        // Closing one observer leaves the shared feed and the other observer alone.
        first.cancel();
        first.cancel();
        expect(first.observation.isCancelled, isTrue);
        expect(feed.requestCloseCalls, 0);
        feed.emitSnapshot(_snapshot(_agentA, revision: 3));
        expect(
          (await second.waitFor((s) => s.snapshot!.revision == 3))
              .snapshot!
              .revision,
          3,
        );
        expect(first.states.last.snapshot!.revision, 2);

        // The last observer releases the feed exactly once.
        second.cancel();
        expect(feed.requestCloseCalls, 1);
        await feed.closed;
        await _settlementTurn();
        expect(feed.closeCalls, 1);
        expect(repository.stateOf(_agentA), isNull);
        feed.emitSnapshot(_snapshot(_agentA, revision: 4));
        feed.emitDeleted(_agentA);
        await _settlementTurn();
        expect(port.openCount, 1);
        expect((await repository.close(budget: _budget())).complete, isTrue);
      },
    );

    test('two agents never see each other data and misrouted events are dropped', () async {
      final probeA = AgentStateProbe(repository, _agentA);
      final probeC = AgentStateProbe(repository, _agentC);
      final feedA = await port.waitForFeed(_agentA);
      final feedC = await port.waitForFeed(_agentC);
      expect(port.feeds, hasLength(2));

      // Agent bytes alone never route data: session-2/agent-1 is another agent.
      feedC.emitSnapshot(_snapshot(_agentC, revision: 10));
      await _ready(probeC);
      await _settlementTurn();
      expect(
        repository.stateOf(_agentA)!.phase,
        AgentStatisticsPhase.connecting,
      );
      expect(repository.stateOf(_agentA)!.hasSnapshot, isFalse);
      expect(probeA.states, isEmpty);
      expect(port.openCalls, {_agentA: 1, _agentC: 1});

      // An adapter bug that routes another agent's snapshot or deletion through
      // this feed must never reach its observers.
      feedA.emitSnapshot(_snapshot(_agentB, revision: 99));
      feedA.emitSnapshot(_snapshot(_agentC, revision: 98));
      feedA.emitDeleted(_agentB);
      await _settlementTurn();
      expect(
        repository.stateOf(_agentA)!.phase,
        AgentStatisticsPhase.connecting,
      );
      expect(repository.stateOf(_agentA)!.hasSnapshot, isFalse);
      expect(probeA.states, isEmpty);

      feedA.emitSnapshot(_snapshot(_agentA, revision: 1));
      final readyA = await _ready(probeA);
      expect(readyA.snapshot!.agent, _agentA);
      expect(readyA.snapshot!.totals.measured.outputTokens.known, 1);
      expect(probeC.last.snapshot!.agent, _agentC);
      expect(probeC.last.snapshot!.revision, 10);
      expect(port.feedsFor(_agentB), isEmpty);
      expect((await repository.close(budget: _budget())).complete, isTrue);
    });

    test('a new owner epoch re-baselines with a lower revision and old-owner events are dropped', () async {
      final probe = AgentStateProbe(repository, _agentA);
      final first = await port.waitForFeed(_agentA);
      first.emitSnapshot(
        _snapshot(_agentA, ownerEpoch: 'owner-1', revision: 7),
      );
      await _ready(probe);
      first.emitSnapshot(
        _snapshot(_agentA, ownerEpoch: 'owner-1', revision: 8),
      );
      expect(
        (await probe.waitFor((s) => s.snapshot!.revision == 8))
            .snapshot!
            .revision,
        8,
      );

      // The previous owner's stream ends; its last value stays on screen as
      // last-known, marked failed, until a refresh reads a new baseline.
      first.end();
      final failed = await probe.waitForPhase(AgentStatisticsPhase.failed);
      expect(failed.snapshot!.ownerEpoch, 'owner-1');
      expect(failed.snapshot!.revision, 8);
      expect(failed.failure!.category, StatisticsFailureCategory.closed);
      expect(failed.failure!.retryable, isTrue);
      await first.closed;
      await _settlementTurn();

      repository.refresh(_agentA);
      final second = await port.waitForFeed(_agentA, 2);
      expect(second, isNot(same(first)));
      expect(port.openCalls[_agentA], 2);
      expect(probe.last.phase, AgentStatisticsPhase.reconnecting);
      second.emitSnapshot(
        _snapshot(_agentA, ownerEpoch: 'owner-2', revision: 1),
      );
      final rebased = await _ready(probe);
      expect(rebased.snapshot!.ownerEpoch, 'owner-2');
      expect(rebased.snapshot!.revision, 1);
      expect(rebased.snapshot!.totals.measured.outputTokens.known, 1);

      // A late event of the previous owner never replaces the new baseline.
      second.emitSnapshot(
        _snapshot(_agentA, ownerEpoch: 'owner-1', revision: 9),
      );
      await _settlementTurn();
      expect(probe.last.snapshot!.ownerEpoch, 'owner-2');
      expect(probe.last.snapshot!.revision, 1);

      // Inside the new owner the revision domain restarts and stays monotonic.
      second.emitSnapshot(
        _snapshot(_agentA, ownerEpoch: 'owner-2', revision: 0),
      );
      second.emitSnapshot(
        _snapshot(_agentA, ownerEpoch: 'owner-2', revision: 1),
      );
      await _settlementTurn();
      expect(probe.last.snapshot!.revision, 1);
      second.emitSnapshot(
        _snapshot(_agentA, ownerEpoch: 'owner-2', revision: 2),
      );
      expect(
        (await probe.waitFor((s) => s.snapshot!.revision == 2))
            .snapshot!
            .revision,
        2,
      );
      expect((await repository.close(budget: _budget())).complete, isTrue);
    });

    test('duplicate and regressing revisions inside one owner are ignored', () async {
      final probe = AgentStateProbe(repository, _agentA);
      final feed = await port.waitForFeed(_agentA);
      feed.emitSnapshot(_snapshot(_agentA, revision: 5));
      await _ready(probe);
      feed.emitSnapshot(_snapshot(_agentA, revision: 3));
      feed.emitSnapshot(_snapshot(_agentA, revision: 4));
      // Equal revisions carry equal material: a different payload is stale too.
      feed.emitSnapshot(_snapshot(_agentA, revision: 5, active: _active()));
      await _settlementTurn();
      expect(probe.last.snapshot!.revision, 5);
      expect(probe.last.snapshot!.active, isNull);
      expect(probe.states, hasLength(1));
      feed.emitSnapshot(_snapshot(_agentA, revision: 6));
      expect(
        (await probe.waitFor((s) => s.snapshot!.revision == 6))
            .snapshot!
            .revision,
        6,
      );
      expect((await repository.close(budget: _budget())).complete, isTrue);
    });

    test('rapid updates coalesce for a paused observer and the final state is exact', () async {
      final probe = AgentStateProbe(repository, _agentA);
      final feed = await port.waitForFeed(_agentA);
      feed.emitSnapshot(_snapshot(_agentA, revision: 1));
      await _ready(probe);

      probe.observation.pause();
      for (var revision = 2; revision <= 6; revision++) {
        feed.emitSnapshot(_snapshot(_agentA, revision: revision));
      }
      await _settlementTurn();
      // The paused observer queued nothing; the mirror holds only the latest.
      expect(probe.states, hasLength(1));
      expect(repository.stateOf(_agentA)!.snapshot!.revision, 6);
      expect(probe.observation.isPaused, isTrue);
      probe.observation.resume();
      expect(probe.states, hasLength(2));
      expect(probe.last.snapshot!.revision, 6);
      expect(probe.last.snapshot!.totals.measured.outputTokens.known, 6);

      // An active observation receives every update in order.
      feed.emitSnapshot(_snapshot(_agentA, revision: 7));
      feed.emitSnapshot(_snapshot(_agentA, revision: 8));
      await probe.waitFor((s) => s.snapshot!.revision == 8);
      expect(probe.states.map((s) => s.snapshot!.revision), [1, 6, 7, 8]);
      expect((await repository.close(budget: _budget())).complete, isTrue);
    });

    test(
      'the baseline alone is a complete state without further updates',
      () async {
        final probe = AgentStateProbe(repository, _agentA);
        final feed = await port.waitForFeed(_agentA);
        feed.emitSnapshot(_snapshot(_agentA, revision: 3, active: _active()));
        final ready = await _ready(probe);
        await _settlementTurn();
        await _settlementTurn();
        expect(probe.states, hasLength(1));
        expect(probe.last, same(ready));
        expect(probe.last.snapshot!.active!.runId, 'run-1');
        expect(probe.last.snapshot!.active!.liveRate!.tokensPerSecond, 24.5);
        expect(repository.stateOf(_agentA), same(probe.last));
        expect(port.snapshotReads, 0);
        expect((await repository.close(budget: _budget())).complete, isTrue);
      },
    );
  });

  group('unknown identity, failures and refresh', () {
    test('an unknown agent answers notFound while an existing agent without data answers an empty snapshot', () async {
      port.unknownAgents.add(_agentB);
      port.snapshots[_agentA] = emptySnapshot(_agentA);
      final probe = AgentStateProbe(repository, _agentB);
      final notFound = await probe.waitForPhase(AgentStatisticsPhase.notFound);
      expect(notFound.hasSnapshot, isFalse);
      expect(notFound.failure, isNull);
      expect(repository.stateOf(_agentB)!.phase, AgentStatisticsPhase.notFound);
      expect(port.feeds, isEmpty);

      final queried = await repository.query(_agentB);
      expect(
        queried,
        isA<AgentStatisticsNotFound<AgentStatisticsSnapshot>>().having(
          (r) => r.agent,
          'agent',
          _agentB,
        ),
      );
      expect(
        await repository.queryCost(_agentB),
        isA<AgentStatisticsNotFound<AgentCostSummary>>(),
      );
      expect(
        await repository.queryHistory(_agentB, HistoryQuery()),
        isA<AgentStatisticsNotFound<AgentStatisticsPage>>(),
      );

      // "Exists but has no data" is a found, empty snapshot: unknown, not zero.
      final existing = await repository.query(_agentA);
      expect(existing, isA<AgentStatisticsFound<AgentStatisticsSnapshot>>());
      final empty =
          (existing as AgentStatisticsFound<AgentStatisticsSnapshot>).value;
      expect(empty.totals.measured.outputTokens.knownOrNull, isNull);
      expect(empty.cost.currencies, isEmpty);
      expect(port.snapshots[_agentA], same(empty));
      probe.cancel();
      await _settlementTurn();
      expect(repository.stateOf(_agentB), isNull);
      expect((await repository.close(budget: _budget())).complete, isTrue);
    });

    test('a failing open or stream keeps the last snapshot and reports the failure', () async {
      port.planOpen(
        _agentA,
        () async => throw StateError('injected open failure'),
      );
      final probe = AgentStateProbe(repository, _agentA);
      final openFailed = await probe.waitForPhase(AgentStatisticsPhase.failed);
      expect(
        openFailed.failure!.category,
        StatisticsFailureCategory.connection,
      );
      expect(openFailed.hasSnapshot, isFalse);

      // A refresh opens a fresh feed and reads a baseline.
      repository.refresh(_agentA);
      final feed = await port.waitForFeed(_agentA);
      feed.emitSnapshot(_snapshot(_agentA, revision: 1));
      final ready = await _ready(probe);

      feed.fail(StateError('injected stream failure'));
      final streamFailed = await probe.waitForPhase(
        AgentStatisticsPhase.failed,
      );
      expect(streamFailed.failure!.category, StatisticsFailureCategory.stream);
      expect(streamFailed.snapshot, same(ready.snapshot));
      await feed.closed;
      await _settlementTurn();
      expect(feed.requestCloseCalls, 1);

      repository.refresh(_agentA);
      final second = await port.waitForFeed(_agentA, 2);
      second.emitSnapshot(_snapshot(_agentA, revision: 2));
      expect((await _ready(probe)).snapshot!.revision, 2);

      // A stream that simply ends is a retryable close, not a protocol error.
      second.end();
      final ended = await probe.waitForPhase(AgentStatisticsPhase.failed);
      expect(ended.failure!.category, StatisticsFailureCategory.closed);
      expect(ended.failure!.retryable, isTrue);
      expect(ended.snapshot!.revision, 2);
      expect((await repository.close(budget: _budget())).complete, isTrue);
    });

    test(
      'a new observer after a failure reopens the feed once for everyone',
      () async {
        port.planOpen(
          _agentA,
          () async => throw StateError('injected open failure'),
        );
        final first = AgentStateProbe(repository, _agentA);
        await first.waitForPhase(AgentStatisticsPhase.failed);
        expect(port.openCalls[_agentA], 1);

        final second = AgentStateProbe(repository, _agentA);
        expect(second.initial.phase, AgentStatisticsPhase.failed);
        await port.waitForOpenCall(_agentA, 2);
        expect(port.openCalls[_agentA], 2);
        final feed = port.feedsFor(_agentA).single;
        feed.emitSnapshot(_snapshot(_agentA, revision: 1));
        await _ready(first);
        await _ready(second);
        expect(first.last.snapshot, same(second.last.snapshot));
        expect((await repository.close(budget: _budget())).complete, isTrue);
      },
    );

    test(
      'queries map transport failures and reject a snapshot of another agent',
      () async {
        port.readFailure = StateError('injected read failure');
        await expectLater(
          repository.query(_agentA),
          throwsA(
            isA<StatisticsFailure>().having(
              (failure) => failure.category,
              'category',
              StatisticsFailureCategory.connection,
            ),
          ),
        );
        await expectLater(
          repository.queryCost(_agentA),
          throwsA(isA<StatisticsFailure>()),
        );
        await expectLater(
          repository.queryHistory(_agentA, HistoryQuery()),
          throwsA(isA<StatisticsFailure>()),
        );

        port.readFailure = null;
        port.snapshots[_agentA] = _snapshot(_agentB, revision: 1);
        await expectLater(
          repository.query(_agentA),
          throwsA(
            isA<StatisticsFailure>().having(
              (failure) => failure.category,
              'category',
              StatisticsFailureCategory.protocol,
            ),
          ),
        );
        expect((await repository.close(budget: _budget())).complete, isTrue);
      },
    );

    test('a deleted agent loses its snapshot, ends its feed and later reads answer notFound', () async {
      final probe = AgentStateProbe(repository, _agentA);
      final feed = await port.waitForFeed(_agentA);
      feed.emitSnapshot(_snapshot(_agentA, revision: 4));
      await _ready(probe);
      feed.emitDeleted(_agentB);
      await _settlementTurn();
      expect(probe.last.phase, AgentStatisticsPhase.ready);
      expect(feed.requestCloseCalls, 0);

      feed.emitDeleted(_agentA, revision: 5);
      final deleted = await probe.waitForPhase(AgentStatisticsPhase.deleted);
      expect(deleted.hasSnapshot, isFalse);
      expect(feed.requestCloseCalls, 1);
      await feed.closed;
      await _settlementTurn();
      expect(repository.stateOf(_agentA)!.phase, AgentStatisticsPhase.deleted);

      port.unknownAgents.add(_agentA);
      repository.refresh(_agentA);
      await probe.waitForPhase(AgentStatisticsPhase.notFound);
      expect(port.openCalls[_agentA], 2);
      expect((await repository.close(budget: _budget())).complete, isTrue);
    });
  });

  group('lifecycle', () {
    test('refresh coalesces while a rebuild is in flight', () async {
      final probe = AgentStateProbe(repository, _agentA);
      final first = await port.waitForFeed(_agentA);
      first.closeGate = Completer<void>();
      first.emitSnapshot(_snapshot(_agentA, revision: 1));
      await _ready(probe);

      repository.refresh(_agentA);
      expect(probe.last.phase, AgentStatisticsPhase.reconnecting);
      expect(probe.last.snapshot!.revision, 1);
      repository.refresh(_agentA);
      repository.refresh(_agentA);
      await first.closeStarted.future;
      expect(first.requestCloseCalls, 1);
      expect(port.openCalls[_agentA], 1);

      first.closeGate!.complete();
      await first.closed;
      final second = await port.waitForFeed(_agentA, 2);
      expect(port.openCalls[_agentA], 2);
      second.emitSnapshot(_snapshot(_agentA, revision: 2));
      expect((await _ready(probe)).snapshot!.revision, 2);
      expect((await repository.close(budget: _budget())).complete, isTrue);
    });

    test(
      'a last observer leaving during a rebuild cancels the rebuild',
      () async {
        final probe = AgentStateProbe(repository, _agentA);
        final first = await port.waitForFeed(_agentA);
        first.closeGate = Completer<void>();
        first.emitSnapshot(_snapshot(_agentA, revision: 1));
        await _ready(probe);
        repository.refresh(_agentA);
        await first.closeStarted.future;
        probe.cancel();
        // The leaving observer is detached first; the feed itself is closing.
        expect(probe.observation.isCancelled, isTrue);
        expect(
          repository.stateOf(_agentA)!.phase,
          AgentStatisticsPhase.closing,
        );
        first.closeGate!.complete();
        await first.closed;
        await _settlementTurn();
        expect(port.openCalls[_agentA], 1);
        expect(repository.stateOf(_agentA), isNull);
        expect((await repository.close(budget: _budget())).complete, isTrue);
      },
    );

    test('a new observer during a rebuild waits for the old close and then gets a baseline', () async {
      final first = AgentStateProbe(repository, _agentA);
      final feed = await port.waitForFeed(_agentA);
      feed.closeGate = Completer<void>();
      feed.emitSnapshot(_snapshot(_agentA, revision: 1));
      await _ready(first);
      first.cancel();
      await feed.closeStarted.future;

      final second = AgentStateProbe(repository, _agentA);
      expect(second.initial.phase, AgentStatisticsPhase.closing);
      expect(second.initial.snapshot!.revision, 1);
      expect(port.openCalls[_agentA], 1);
      feed.closeGate!.complete();
      await feed.closed;
      final next = await port.waitForFeed(_agentA, 2);
      next.emitSnapshot(_snapshot(_agentA, revision: 2));
      expect((await _ready(second)).snapshot!.revision, 2);
      expect(port.openCalls[_agentA], 2);
      expect((await repository.close(budget: _budget())).complete, isTrue);
    });

    test(
      'close joins every feed, publishes closed and keeps the last snapshots',
      () async {
        final probeA = AgentStateProbe(repository, _agentA);
        final probeB = AgentStateProbe(repository, _agentB);
        final feedA = await port.waitForFeed(_agentA);
        final feedB = await port.waitForFeed(_agentB);
        feedA.emitSnapshot(_snapshot(_agentA, revision: 1));
        feedB.emitSnapshot(_snapshot(_agentB, revision: 1));
        await _ready(probeA);
        await _ready(probeB);

        final report = await repository.close(budget: _budget());
        expect(report.complete, isTrue);
        for (final feed in port.feeds) {
          expect(feed.closeCalls, 1);
          expect(feed.requestCloseCalls, 1);
        }
        expect(probeA.last.phase, AgentStatisticsPhase.closed);
        expect(probeA.last.snapshot!.agent, _agentA);
        expect(probeB.last.phase, AgentStatisticsPhase.closed);
        expect(repository.stateOf(_agentA)!.phase, AgentStatisticsPhase.closed);
        expect(
          () => repository.observe(_agentA, (_) {}),
          throwsA(
            isA<StatisticsFailure>().having(
              (f) => f.category,
              'category',
              StatisticsFailureCategory.closed,
            ),
          ),
        );
        await expectLater(
          repository.query(_agentA),
          throwsA(isA<StatisticsFailure>()),
        );
        // Cancelling after close is harmless and never reopens anything.
        probeA.cancel();
        repository.refresh(_agentA);
        await _settlementTurn();
        expect(port.openCount, 2);
        expect(await repository.close(budget: _budget()), same(report));
      },
    );

    test('a failed feed close keeps its owner, blocks a replacement and is retried', () async {
      final probe = AgentStateProbe(repository, _agentA);
      final feed = await port.waitForFeed(_agentA);
      feed.closeFailures = 1;
      feed.emitSnapshot(_snapshot(_agentA, revision: 1));
      await _ready(probe);
      probe.cancel();
      await _settlementTurn();
      expect(feed.closeCalls, 1);
      expect(repository.stateOf(_agentA)!.phase, AgentStatisticsPhase.failed);
      expect(
        repository.stateOf(_agentA)!.failure!.category,
        StatisticsFailureCategory.cleanup,
      );
      expect(repository.stateOf(_agentA)!.snapshot!.revision, 1);

      // A new observer must not bypass the unclosed owner: the retry runs first.
      final next = AgentStateProbe(repository, _agentA);
      expect(next.initial.phase, AgentStatisticsPhase.failed);
      await feed.closed;
      final replacement = await port.waitForFeed(_agentA, 2);
      expect(port.openCalls[_agentA], 2);
      replacement.emitSnapshot(_snapshot(_agentA, revision: 2));
      expect((await _ready(next)).snapshot!.revision, 2);

      final report = await repository.close(budget: _budget());
      expect(report.complete, isTrue);
    });

    test('a close that outlives the budget stays unresolved until retryCleanup joins it', () async {
      final probe = AgentStateProbe(repository, _agentA);
      final feed = await port.waitForFeed(_agentA);
      feed.closeGate = Completer<void>();
      feed.emitSnapshot(_snapshot(_agentA, revision: 1));
      await _ready(probe);

      final report = await repository.close(
        budget: ClientCloseBudget(const Duration(milliseconds: 50)),
      );
      expect(report.complete, isFalse);
      expect(report.unresolved, hasLength(1));
      expect(report.unresolved.single.reason, isA<StatisticsFailure>());
      expect(probe.last.phase, AgentStatisticsPhase.closing);

      feed.closeGate!.complete();
      final retried = await repository.retryCleanup(budget: _budget());
      expect(retried.complete, isTrue);
      await _settlementTurn();
      expect(probe.last.phase, AgentStatisticsPhase.closed);
      expect(probe.last.snapshot!.revision, 1);
      expect(feed.closeCalls, 1);
    });
  });
}

ActiveStatistics _active() => ActiveStatistics(
  instanceId: 'instance-1',
  runId: 'run-1',
  transportAttempt: 1,
  phase: StatisticsPhase.running,
  liveRate: LiveRate(
    tokensPerSecond: 24.5,
    intervalTokens: 49,
    intervalMillis: 2000,
    evidence: StatisticsEvidence.measured,
  ),
  evidence: StatisticsEvidence.measured,
  sourceSequence: 12,
  elapsedMs: 1500,
);

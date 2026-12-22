import 'dart:async';

import 'package:anywork_client/observation_composition.dart';
import 'package:anywork_client/observation_requests.dart';
import 'package:anywork_client/statistics.dart';
import 'package:anywork_client/statistics_ports.dart';
import 'package:test/test.dart';

import 'support/agent_statistics_fake_port.dart';

final _agentA = AgentKey(sessionId: 'session-1', agentId: 'agent-1');
final _agentB = AgentKey(sessionId: 'session-1', agentId: 'agent-2');
final _agentC = AgentKey(sessionId: 'session-2', agentId: 'agent-1');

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
        covered: 1,
        applicable: 1,
      ),
    ),
  ),
  costs: CostSummary.empty,
  health: const StatisticsHealth(),
);

final class _FakeObsTransport implements ObservationTransport {
  final Map<AgentKey, List<_FakeObsSource>> sourcesByAgent = {};
  final Map<AgentKey, int> openCalls = {};
  final Set<AgentKey> unknownAgents = {};

  int get openCount => openCalls.values.fold(0, (a, b) => a + b);

  Future<_FakeObsSource> waitForOpen(AgentKey agent, [int ordinal = 1]) async {
    while ((sourcesByAgent[agent]?.length ?? 0) < ordinal) {
      await Future<void>.delayed(Duration.zero);
    }
    return sourcesByAgent[agent]![ordinal - 1];
  }

  @override
  Future<ObservationSource> open(
    ObservationRequest<Object?> request, {
    required ClientResourceId resourceId,
  }) async {
    expect(StudioObservation.of(request), StudioObservation.agentStatistics);
    final agent = request.key as AgentKey;
    openCalls[agent] = (openCalls[agent] ?? 0) + 1;
    if (unknownAgents.contains(agent)) {
      throw const StudioFailure(
        code: StudioFailureCode.notFound,
        message: 'not found',
        retryable: false,
        correlationId: 'test',
      );
    }
    final source = _FakeObsSource(resourceId, agent);
    (sourcesByAgent[agent] ??= []).add(source);
    return source;
  }
}

final class _FakeObsSource implements ObservationSource {
  _FakeObsSource(this.resourceId, this.agent);

  @override
  final ClientResourceId resourceId;
  final AgentKey agent;
  final _frames = StreamController<ObservationRawFrame>();
  late final _reads = StreamIterator(_frames.stream);
  int closeCalls = 0;

  void emitSnapshot(AgentStatisticsSnapshot snapshot) {
    _frames.add(
      ObservationRawFrame.snapshot(
        stamp: ResourceStamp(
          ownerEpoch: snapshot.ownerEpoch,
          resourceKey: encodeObservationResourceKey(
            StudioObservation.agentStatistics.exportId,
            [agent.sessionId, agent.agentId],
          ),
          revision: snapshot.revision,
        ),
        payload: snapshot,
      ),
    );
  }

  void emitDeleted(
    AgentKey target, {
    String ownerEpoch = 'owner-1',
    int revision = 1,
  }) {
    _frames.add(
      ObservationRawFrame.deleted(
        stamp: (
          ownerEpoch: ownerEpoch,
          resourceKey: encodeObservationResourceKey(
            StudioObservation.agentStatistics.exportId,
            [target.sessionId, target.agentId],
          ),
          revision: revision,
        ),
      ),
    );
  }

  void end() {
    if (!_frames.isClosed) unawaited(_frames.close());
  }

  @override
  Future<ObservationRawFrame> next() async => await _reads.moveNext()
      ? _reads.current
      : const ObservationRawFrame.closed();

  @override
  void requestClose() => end();

  @override
  Future<void> close() async {
    closeCalls++;
    requestClose();
    await _reads.cancel();
  }

  @override
  Future<void> retryClose() => close();
}

ClientCloseBudget _budget() => ClientCloseBudget(const Duration(seconds: 5));

void main() {
  late ClientScope scope;
  late _FakeObsTransport transport;
  late ObservationClient observations;
  late FakeAgentStatisticsPort port;
  late AgentStatisticsRepository repository;

  setUp(() {
    scope = ClientScope(owner: 'test');
    transport = _FakeObsTransport();
    observations = composeObservationClient(
      bindings: createStudioObservationBindings(),
      transport: transport,
      scope: scope.child('obs'),
      owner: 'test',
    );
    port = FakeAgentStatisticsPort();
    repository = createAgentStatisticsRepository(
      port: port,
      owner: 'test',
      observations: observations,
    );
  });

  tearDown(() async {
    await repository.close(budget: _budget());
    await observations.close(budget: _budget());
    await scope.close(budget: _budget());
  });

  group('ObservationClient-backed agent statistics', () {
    test('one shared lease serves all observers of a key and closes after the last', () async {
      final first = AgentStateProbe(repository, _agentA);
      expect(first.initial.phase, AgentStatisticsPhase.connecting);

      final source = await transport.waitForOpen(_agentA);
      source.emitSnapshot(_snapshot(_agentA, revision: 1));
      final ready = await first.waitForPhase(AgentStatisticsPhase.ready);
      expect(ready.snapshot!.totals.measured.outputTokens.known, 1);

      final second = AgentStateProbe(repository, _agentA);
      expect(second.initial.phase, AgentStatisticsPhase.ready);
      expect(second.initial.snapshot, same(ready.snapshot));
      expect(transport.openCount, 1);

      source.emitSnapshot(_snapshot(_agentA, revision: 2));
      final updated = await second.waitFor((s) => s.snapshot?.revision == 2);
      expect(updated.snapshot!.revision, 2);

      first.cancel();
      expect(source.closeCalls, 0);
      second.cancel();
      await Future<void>.delayed(Duration.zero);
      expect(source.closeCalls, 1);
    });

    test(
      'isolates agents with identical agentId bytes across sessions',
      () async {
        final probeA = AgentStateProbe(repository, _agentA);
        final probeB = AgentStateProbe(repository, _agentB);
        final probeC = AgentStateProbe(repository, _agentC);
        final sourceA = await transport.waitForOpen(_agentA);
        final sourceB = await transport.waitForOpen(_agentB);
        final sourceC = await transport.waitForOpen(_agentC);
        sourceA.emitSnapshot(_snapshot(_agentA, revision: 10));
        sourceB.emitSnapshot(_snapshot(_agentB, revision: 20));
        sourceC.emitSnapshot(_snapshot(_agentC, revision: 30));
        expect(
          (await probeA.waitForPhase(AgentStatisticsPhase.ready))
              .snapshot!
              .revision,
          10,
        );
        expect(
          (await probeB.waitForPhase(AgentStatisticsPhase.ready))
              .snapshot!
              .revision,
          20,
        );
        expect(
          (await probeC.waitForPhase(AgentStatisticsPhase.ready))
              .snapshot!
              .revision,
          30,
        );
        expect(transport.openCount, 3);
        probeA.cancel();
        probeB.cancel();
        probeC.cancel();
      },
    );

    test('distinguishes Deleted from transport Closed', () async {
      final probe = AgentStateProbe(repository, _agentA);
      final source = await transport.waitForOpen(_agentA);
      source.emitSnapshot(_snapshot(_agentA, revision: 1));
      await probe.waitForPhase(AgentStatisticsPhase.ready);
      source.emitDeleted(_agentA, revision: 2);
      final deleted = await probe.waitForPhase(AgentStatisticsPhase.deleted);
      expect(deleted.hasSnapshot, isFalse);
      probe.cancel();
    });

    test('one-shot queries work and preserve NotFound', () async {
      port.snapshots[_agentA] = _snapshot(_agentA, revision: 3);
      final found = await repository.query(_agentA);
      expect(found, isA<AgentStatisticsFound<AgentStatisticsSnapshot>>());
      final missing = await repository.query(_agentB);
      expect(missing, isA<AgentStatisticsNotFound<AgentStatisticsSnapshot>>());
    });
  });

  group('Issue #965 coverage, gap, and hitRate contracts', () {
    test(
      'NativeCacheUsage.hitRate guards zero denominator, >100%, and overflow',
      () {
        expect(const NativeCacheUsage().hitRate, isNull);
        expect(
          const NativeCacheUsage(inputTokens: 100, readTokens: 80).hitRate,
          0.8,
        );
        expect(
          const NativeCacheUsage(inputTokens: 100, readTokens: 120).hitRate,
          isNull,
        );
        expect(
          const NativeCacheUsage(
            inputTokens: 100,
            readTokens: 80,
            overflow: true,
          ).hitRate,
          isNull,
        );
      },
    );

    test(
      'KnownCounter overflow clears knownOrNull and notApplicable is distinct',
      () {
        const overflowed = KnownCounter(
          known: 0,
          completeness: StatisticsCompleteness.partial,
          covered: 1,
          applicable: 2,
          reasons: [CoverageReason.overflow],
          overflow: true,
        );
        expect(overflowed.knownOrNull, isNull);
        expect(KnownCounter.fromJson(overflowed.toJson()), overflowed);

        const na = KnownCounter(reasons: [CoverageReason.notApplicable]);
        expect(na.isNotApplicable, isTrue);
        expect(na.isKnown, isFalse);
        expect(KnownCounter.fromJson(na.toJson()), na);
      },
    );

    test(
      'StatisticsHealth.admissionGaps and HistoryQuery filters round-trip JSON',
      () {
        const health = StatisticsHealth(
          liveGap: true,
          statisticsGap: true,
          gapsStale: true,
          admissionGaps: [
            AdmissionGapSummary(
              scope: AdmissionGapScope.session,
              reason: AdmissionGapReason.queueFull,
              count: 3,
              firstAt: 100,
              lastAt: 200,
              recentRecordIds: ['inf-1', 'inf-2'],
            ),
            AdmissionGapSummary(
              scope: AdmissionGapScope.global,
              reason: AdmissionGapReason.overflow,
              count: 1,
              firstAt: 150,
              lastAt: 150,
            ),
          ],
        );
        expect(StatisticsHealth.fromJson(health.toJson()), health);
        expect(health.hasAdmissionGap, isTrue);

        final query = HistoryQuery(
          limit: 16,
          missingOnly: true,
          field: UsageField.reasoning,
        );
        expect(HistoryQuery.fromJson(query.toJson()), query);
      },
    );
  });
}

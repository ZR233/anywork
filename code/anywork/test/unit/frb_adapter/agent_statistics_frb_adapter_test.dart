import 'package:anywork/src/rust/api/studio/types/cost.dart' as frb;
import 'package:anywork/src/infrastructure/frb/statistics/frb_billing_converters.dart';

import 'bridge_cost_fixtures.dart';

import 'dart:async';

import 'package:anywork/src/infrastructure/frb/statistics/frb_agent_statistics_converters.dart';
import 'package:anywork/src/infrastructure/frb/statistics/frb_agent_statistics_port.dart';
import 'package:anywork/src/rust/api/studio/statistics/agent.dart'
    as frb_statistics;
import 'package:anywork/src/rust/api/studio/statistics/types/agent.dart' as frb;
import 'package:anywork/src/rust/api/studio/types/error.dart' as frb_error;
import 'package:anywork/src/rust/api/studio/types/thread_stream.dart' as frb;
import 'package:anywork_client/statistics.dart';
import 'package:anywork_client/statistics_ports.dart';
import 'package:flutter_rust_bridge/flutter_rust_bridge_for_generated.dart'
    show PlatformInt64Util;
import 'package:flutter_test/flutter_test.dart';

const _agent = AgentKey(sessionId: 'session', agentId: 'agent');
const _bridgeAgent = frb.BridgeAgentKey(sessionId: 'session', agentId: 'agent');

const _complete = frb.BridgeStatisticsCompleteness.complete;
const _unknown = frb.BridgeStatisticsCompleteness.unknown;

frb.BridgeKnownCounter _counter(
  int known, [
  frb.BridgeStatisticsCompleteness? c,
]) => frb.BridgeKnownCounter(
  known: BigInt.from(known),
  completeness: c ?? _complete,
);

const _terminalCosts = frb.BridgeUsageCosts(
  standard: frb.BridgeCostAssessment(
    value: frb.BridgeCostValue.known(
      amount: frb.BridgeMoney(currency: 'USD', amount: '0.000000000000000025'),
      evidence: frb.BridgeCostEvidence.officialTariff,
    ),
  ),
  actual: frb.BridgeCostAssessment(
    value: frb.BridgeCostValue.zero(
      reason: frb.BridgeZeroCostReason.subscriptionIncluded,
      evidence: frb.BridgeCostEvidence.billingPolicy,
    ),
  ),
);

/// One measured ACP prompt with a complete terminal report.
final _bridgeTerminal = frb.BridgeTerminalObservation(
  recordId: 'record-1',
  unit: frb.BridgeStatisticsUnit.acpPrompt,
  source: frb.BridgeStatisticsSource.acpProtocol,
  outcome: frb.BridgeStatisticsOutcome.succeeded,
  completedAt: PlatformInt64Util.from(1700000000),
  purpose: 'primary',
  accountId: 'account',
  accountName: 'Account',
  configuredModel: 'model',
  sentModel: 'model',
  reportedModel: 'model',
  effort: 'high',
  requestedServiceTier: 'standard',
  correlation: const frb.BridgeRunCorrelation(turnId: 'turn', runId: 'run'),
  callCount: BigInt.one,
  usage: frb.BridgeUsageCounters(
    inputTokens: BigInt.from(100),
    outputTokens: BigInt.from(320),
    totalTokens: BigInt.from(420),
  ),
  timing: frb.BridgeTimingObservation(
    ttftMillis: BigInt.from(300),
    decodeMillis: BigInt.from(3700),
    responseMillis: BigInt.from(4000),
    firstOutputSource: frb.BridgeFirstOutputSource.incremental,
  ),
  usageStatus: frb.BridgeUsageReportStatus.reported,
  evidence: frb.BridgeStatisticsEvidence.measured,
  costs: _terminalCosts,
  acpCostScope: frb.BridgeAcpPromptCostScope(
    session: const frb.BridgeAcpCostRemoteSession(
      accountId: 'account',
      externalSessionId: 'external',
    ),
    interval: frb.BridgeAcpCostInterval(start: BigInt.one, end: BigInt.from(2)),
  ),
);

/// A running attempt with a measured live rate above the last completed
/// prompt; the agent has one currency with partial cost coverage.
final _bridgeSnapshot = frb.BridgeAgentStatisticsSnapshot(
  agent: _bridgeAgent,
  ownerEpoch: 'owner-1',
  revision: BigInt.from(7),
  committedRevision: BigInt.from(5),
  updatedAt: PlatformInt64Util.from(1700000000),
  active: frb.BridgeActiveStatistics(
    instanceId: 'instance',
    runId: 'run',
    transportAttempt: 2,
    phase: frb.BridgeStatisticsPhase.running,
    liveRate: frb.BridgeLiveRate(
      tokensPerSecond: 150,
      intervalTokens: BigInt.from(90),
      intervalMillis: BigInt.from(600),
      evidence: frb.BridgeStatisticsEvidence.measured,
    ),
    contextUsedTokens: BigInt.from(1200),
    contextSizeTokens: BigInt.from(200000),
    evidence: frb.BridgeStatisticsEvidence.measured,
    sourceSequence: BigInt.from(4),
    elapsedMs: BigInt.from(900),
  ),
  context: frb.BridgeContextStatistics(
    usedTokens: '18446744073709551615',
    sizeTokens: '200000',
    previousUsedTokens: '1200',
    observedAt: PlatformInt64Util.from(1700000000),
  ),
  lastCompleted: frb.BridgeCompletedStatistics(
    recordId: 'record-1',
    source: frb.BridgeStatisticsSource.acpProtocol,
    unit: frb.BridgeStatisticsUnit.acpPrompt,
    outcome: frb.BridgeStatisticsOutcome.succeeded,
    completedAt: PlatformInt64Util.from(1700000000),
    tokensPerSecond: 80,
    ttftMillis: BigInt.from(300),
    responseMillis: BigInt.from(4000),
    usage: frb.BridgeUsageCounters(outputTokens: BigInt.from(320)),
    usageStatus: frb.BridgeUsageReportStatus.reported,
    evidence: frb.BridgeStatisticsEvidence.measured,
    costs: _terminalCosts,
  ),
  totals: frb.BridgeAgentUsageTotals(
    nativeInferenceCalls: _counter(1),
    nativeCacheUsage: frb.BridgeNativeCacheUsage(
      sampleCount: BigInt.one,
      inputTokens: BigInt.from(100),
      readTokens: BigInt.from(25),
      incomplete: false,
    ),
    measured: frb.BridgeTokenCounters(
      inputTokens: _counter(100),
      outputTokens: _counter(320),
      cacheReadTokens: _counter(0, _unknown),
      cacheWriteTokens: _counter(0, _unknown),
      reasoningTokens: _counter(0, _unknown),
    ),
    estimated: frb.BridgeTokenCounters(
      inputTokens: _counter(12),
      outputTokens: _counter(34),
      cacheReadTokens: _counter(0, _unknown),
      cacheWriteTokens: _counter(0, _unknown),
      reasoningTokens: _counter(0, _unknown),
    ),
    nativeApiAttempts: frb.BridgeOutcomeCounts(
      succeeded: BigInt.one,
      failed: BigInt.zero,
      cancelled: BigInt.zero,
      unknown: BigInt.zero,
    ),
    acpPrompts: frb.BridgeOutcomeCounts(
      succeeded: BigInt.zero,
      failed: BigInt.zero,
      cancelled: BigInt.zero,
      unknown: BigInt.zero,
    ),
    knownInternalApiCalls: _counter(0, _unknown),
  ),
  costs: frb.BridgeCostSummary(
    standard: bridgeTotals(
      frb.BridgeCostCompleteness.partial,
      known: 1,
      unknown: 1,
      amounts: [
        const frb.BridgeCurrencyTotal(
          currency: 'USD',
          knownAmount: '0.25',
          estimatedAmount: '0.25',
        ),
      ],
    ),
    actual: bridgeTotals(frb.BridgeCostCompleteness.completeZero),
  ),
  health: const frb.BridgeStatisticsHealth(
    liveGap: false,
    statisticsPending: false,
    statisticsGap: true,
    readFailed: false,
    measurementUnavailable: false,
  ),
);

/// One bridge feed whose pull frames remain available until the test closes it.
final class _FakeBridgeFeed
    implements frb_statistics.BridgeAgentStatisticsFeed {
  final _events = StreamController<frb.BridgeAgentStatisticsFeedEvent>();
  late final _frames = StreamIterator(_events.stream);
  final secondPullStarted = Completer<void>();
  Completer<frb.BridgeAgentStatisticsFeedEvent?>? secondPullResponse;
  int _pulls = 0;
  int requestCloseCalls = 0;
  int closeCalls = 0;
  int closeFailures = 0;
  bool _disposed = false;
  Object? nextError;

  void emit(frb.BridgeAgentStatisticsFeedEvent event) => _events.add(event);

  void fail(Object error) => nextError = error;

  @override
  Future<frb.BridgeAgentKey> agent() async => _bridgeAgent;

  @override
  Future<frb.BridgeAgentStatisticsFeedEvent?> next() async {
    if (_events.isClosed) return null;
    final error = nextError;
    nextError = null;
    if (error != null) throw error;
    if (++_pulls == 2) {
      secondPullStarted.complete();
      final response = secondPullResponse;
      if (response != null) return response.future;
    }
    return await _frames.moveNext() ? _frames.current : null;
  }

  @override
  void requestClose() {
    requestCloseCalls++;
    unawaited(_frames.cancel());
    unawaited(_events.close());
  }

  @override
  Future<void> close() async {
    closeCalls++;
    if (closeFailures > 0) {
      closeFailures--;
      throw const frb_error.BridgeError(
        code: frb_error.BridgeErrorCode.runtimeStopped,
        message: 'close failed',
        retryable: true,
        correlationId: 'correlation-2',
      );
    }
  }

  @override
  void dispose() {
    _disposed = true;
  }

  @override
  bool get isDisposed => _disposed;
}

Matcher _failureWithCategory(StatisticsFailureCategory category) => throwsA(
  isA<StatisticsFailure>().having(
    (failure) => failure.category,
    'category',
    category,
  ),
);

void main() {
  group('converters', () {
    test('snapshot keeps identity, live rate, terminal facts and unknowns', () {
      final snapshot = agentSnapshotFromFrb(_bridgeSnapshot);
      expect(snapshot.agent, _agent);
      expect(snapshot.ownerEpoch, 'owner-1');
      expect(snapshot.revision, 7);
      expect(snapshot.updatedAt, 1700000000);

      final active = snapshot.active!;
      expect(active.liveRate!.tokensPerSecond, 150);
      expect(active.liveRate!.intervalTokens, 90);
      expect(active.liveRate!.intervalMillis, 600);
      expect(active.liveRate!.evidence, StatisticsEvidence.measured);
      expect(active.phase, StatisticsPhase.running);
      expect(active.transportAttempt, 2);
      expect(active.contextUsedTokens, 1200);
      expect(active.contextSizeTokens, 200000);
      expect(active.sourceSequence, 4);
      expect(active.elapsedMs, 900);

      expect(snapshot.context!.usedTokens, (BigInt.one << 64) - BigInt.one);
      expect(snapshot.context!.sizeTokens, BigInt.from(200000));
      expect(snapshot.context!.previousUsedTokens, BigInt.from(1200));
      expect(snapshot.context!.observedAt, 1700000000);
      final completed = snapshot.lastCompleted!;
      expect(completed.source, StatisticsSource.acpProtocol);
      expect(completed.unit, ObservationUnit.acpPrompt);
      expect(completed.outcome, ObservationOutcome.succeeded);
      expect(completed.tokensPerSecond, 80);
      expect(completed.ttftMillis, 300);
      expect(completed.responseMillis, 4000);
      expect(completed.usage.outputTokens, 320);
      expect(completed.usageStatus, UsageReportStatus.reported);
      expect(completed.evidence, StatisticsEvidence.measured);

      expect(snapshot.totals.measured.inputTokens.known, 100);
      expect(
        snapshot.totals.measured.inputTokens.completeness,
        StatisticsCompleteness.complete,
      );
      expect(snapshot.totals.measured.cacheReadTokens.isKnown, isFalse);
      expect(snapshot.totals.estimated.outputTokens.known, 34);
      expect(snapshot.totals.nativeApiAttempts.succeeded, 1);
      expect(snapshot.totals.knownInternalApiCalls.isKnown, isFalse);
      expect(snapshot.costs.standard.amounts.single.knownAmount, '0.25');
      expect(snapshot.costs.standard.completeness, CostCompleteness.partial);
      expect(snapshot.costs.standard.coverage.unknownRecords, 1);
      expect(snapshot.costs.actual.completeness, CostCompleteness.completeZero);
      expect(snapshot.health.statisticsGap, isTrue);
      expect(snapshot.health.liveGap, isFalse);
    });

    test('history cursors and record kinds round-trip through the bridge', () {
      expect(historyCursorToFrb(null), isNull);
      for (final kind in StatisticsRecordKind.values) {
        final cursor = HistoryCursor(
          recordedAt: 1700000000,
          recordId: 'record-1',
          kind: kind,
        );
        final bridge = historyCursorToFrb(cursor)!;
        expect(bridge.recordId, 'record-1');
        expect(bridge.recordedAt, 1700000000);
        expect(historyCursorFromFrb(bridge), cursor);
      }
    });

    test('page keeps ledger order, terminal facts and the next cursor', () {
      final page = agentPageFromFrb(
        frb.BridgeAgentStatisticsPage(
          items: [
            frb.BridgeAgentStatisticsRecord(
              recordedAt: PlatformInt64Util.from(1700000001),
              kind: frb.BridgeStatisticsRecordKind.acp,
              observation: _bridgeTerminal,
            ),
            frb.BridgeAgentStatisticsRecord(
              recordedAt: PlatformInt64Util.from(1700000000),
              kind: frb.BridgeStatisticsRecordKind.native,
              observation: _bridgeTerminal,
            ),
          ],
          nextCursor: frb.BridgeHistoryCursor(
            recordedAt: PlatformInt64Util.from(1700000000),
            kind: frb.BridgeStatisticsRecordKind.native,
            recordId: 'record-1',
          ),
        ),
      );
      expect(page.items.map((item) => item.kind), [
        StatisticsRecordKind.acp,
        StatisticsRecordKind.native,
      ]);
      expect(page.items.first.recordedAt, 1700000001);
      expect(page.items.first.cursor, isA<HistoryCursor>());
      final observation = page.items.first.observation;
      expect(observation.accountId, 'account');
      expect(observation.configuredModel, 'model');
      expect(observation.effort, 'high');
      expect(observation.requestedServiceTier, 'standard');
      expect(
        observation.correlation,
        const RunCorrelation(turnId: 'turn', runId: 'run'),
      );
      expect(observation.callCount, 1);
      expect(observation.usage.totalTokens, 420);
      expect(observation.timing.decodeMillis, 3700);
      expect(
        observation.timing.firstOutputSource,
        FirstOutputSource.incremental,
      );
      expect(observation.usageStatus, UsageReportStatus.reported);
      expect(observation.evidence, StatisticsEvidence.measured);
      expect(
        observation.costs.standard.value.amount!.amount,
        '0.000000000000000025',
      );
      expect(
        observation.costs.standard.value.evidence,
        CostEvidence.officialTariff,
      );
      expect(observation.acpCostScope!.session.externalSessionId, 'external');
      expect(observation.acpCostScope!.interval!.end, 2);
      expect(page.nextCursor!.recordId, 'record-1');
    });

    test('a known zero Actual never fills unknown Standard', () {
      final summary = costSummaryFromFrb(
        frb.BridgeCostSummary(
          standard: bridgeTotals(
            frb.BridgeCostCompleteness.unknown,
            unknown: 3,
          ),
          actual: bridgeTotals(frb.BridgeCostCompleteness.completeZero),
        ),
      );
      expect(summary.standard.amounts, isEmpty);
      expect(summary.standard.completeness, CostCompleteness.unknown);
      expect(summary.standard.coverage.unknownRecords, 3);
      expect(summary.actual.completeness, CostCompleteness.completeZero);
    });
  });

  group('FrbAgentStatisticsFeed', () {
    late _FakeBridgeFeed bridge;
    late FrbAgentStatisticsFeed feed;

    setUp(() {
      bridge = _FakeBridgeFeed();
      feed = FrbAgentStatisticsFeed(bridge);
    });

    test('maps snapshots and deletions and ends after close', () async {
      final received = <AgentStatisticsEvent>[];
      final deletion = Completer<void>();
      final done = feed.events().forEach((event) {
        received.add(event);
        if (event is AgentStatisticsDeletedEvent) deletion.complete();
      });
      bridge.emit(
        frb.BridgeAgentStatisticsFeedEvent.snapshot(snapshot: _bridgeSnapshot),
      );
      bridge.emit(
        frb.BridgeAgentStatisticsFeedEvent.deleted(
          agent: _bridgeAgent,
          revision: BigInt.from(9),
        ),
      );
      await deletion.future;
      feed.requestClose();
      await done;
      expect(received, hasLength(2));
      expect(
        received[0],
        isA<AgentStatisticsSnapshotEvent>()
            .having((event) => event.snapshot.agent, 'agent', _agent)
            .having((event) => event.snapshot.revision, 'revision', 7),
      );
      expect(
        received[1],
        isA<AgentStatisticsDeletedEvent>()
            .having((event) => event.agent, 'agent', _agent)
            .having((event) => event.revision, 'revision', 9),
      );
      expect(bridge.requestCloseCalls, 1);
    });

    test('a pull failure surfaces as the mapped StatisticsFailure', () async {
      bridge.fail(
        const frb_error.BridgeError(
          code: frb_error.BridgeErrorCode.protocol,
          message: 'bad frame',
          retryable: false,
          correlationId: 'correlation-1',
        ),
      );
      await expectLater(
        feed.events().toList(),
        throwsA(
          isA<StatisticsFailure>()
              .having(
                (failure) => failure.category,
                'category',
                StatisticsFailureCategory.protocol,
              )
              .having((failure) => failure.message, 'message', 'bad frame')
              .having(
                (failure) => failure.correlationId,
                'correlationId',
                'correlation-1',
              ),
        ),
      );
    });

    test(
      'a second listen fails without restarting the pull baseline',
      () async {
        final first = feed.events().listen((_) {});
        await expectLater(
          feed.events().toList(),
          throwsA(
            isA<StatisticsFailure>()
                .having(
                  (failure) => failure.code,
                  'code',
                  StudioFailureCode.invalidArgument,
                )
                .having(
                  (failure) => failure.category,
                  'category',
                  StatisticsFailureCategory.protocol,
                ),
          ),
        );
        feed.requestClose();
        await first.cancel();
      },
    );

    test(
      'requestClose seals admission: a late event is not delivered',
      () async {
        final received = <AgentStatisticsEvent>[];
        final inFlight = Completer<frb.BridgeAgentStatisticsFeedEvent?>();
        bridge.secondPullResponse = inFlight;
        final done = feed.events().forEach(received.add);
        bridge.emit(
          frb.BridgeAgentStatisticsFeedEvent.snapshot(
            snapshot: _bridgeSnapshot,
          ),
        );
        await bridge.secondPullStarted.future;
        expect(received, hasLength(1));

        feed.requestClose();
        feed.requestClose();
        inFlight.complete(
          frb.BridgeAgentStatisticsFeedEvent.snapshot(
            snapshot: frb.BridgeAgentStatisticsSnapshot(
              agent: _bridgeAgent,
              ownerEpoch: 'owner-1',
              revision: BigInt.from(8),
              committedRevision: BigInt.from(6),
              updatedAt: PlatformInt64Util.from(1700000001),
              totals: _bridgeSnapshot.totals,
              costs: _bridgeSnapshot.costs,
              health: _bridgeSnapshot.health,
            ),
          ),
        );
        await done;
        expect(received, hasLength(1));
        expect(bridge.requestCloseCalls, 1);
        expect(bridge.closeCalls, 0);
      },
    );

    test('close joins the sealed handle once and disposes it', () async {
      final closing = feed.close();
      expect(identical(feed.close(), closing), isTrue);
      await closing;
      expect(bridge.requestCloseCalls, 1);
      expect(bridge.closeCalls, 1);
      expect(bridge.isDisposed, isTrue);
      await expectLater(
        feed.events().toList(),
        _failureWithCategory(StatisticsFailureCategory.closed),
      );
    });

    test('a failed close keeps the same handle for the retry', () async {
      bridge.closeFailures = 1;
      await expectLater(
        feed.close(),
        _failureWithCategory(StatisticsFailureCategory.closed),
      );
      expect(bridge.isDisposed, isFalse);
      await expectLater(
        feed.events().toList(),
        _failureWithCategory(StatisticsFailureCategory.closed),
      );
      await feed.close();
      expect(bridge.requestCloseCalls, 1, reason: 'the handle stays sealed');
      expect(bridge.closeCalls, 2);
      expect(bridge.isDisposed, isTrue);
    });
  });
}

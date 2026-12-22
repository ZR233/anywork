import 'package:anywork/src/infrastructure/frb/statistics/frb_agent_statistics_converters.dart';
import 'package:anywork/src/infrastructure/frb/statistics/frb_billing_converters.dart';
import 'package:anywork/src/infrastructure/frb/studio_api.dart'
    show decodeFrbObservationValue;
import 'package:anywork/src/rust/api/studio/observation/types.dart' as frb_obs;
import 'package:anywork/src/rust/api/studio/statistics/types/agent.dart' as frb;
import 'package:anywork/src/rust/api/studio/types/cost.dart' as frb;
import 'package:anywork/src/rust/api/studio/types/thread_stream.dart' as frb;
import 'package:anywork_client/observation_requests.dart';
import 'package:anywork_client/statistics.dart';
import 'package:flutter_rust_bridge/flutter_rust_bridge_for_generated.dart'
    show PlatformInt64Util;
import 'package:flutter_test/flutter_test.dart';

import 'bridge_cost_fixtures.dart';

const _agent = AgentKey(sessionId: 'session', agentId: 'agent');
const _bridgeAgent = frb.BridgeAgentKey(sessionId: 'session', agentId: 'agent');

const _complete = frb.BridgeStatisticsCompleteness.complete;
const _unknown = frb.BridgeStatisticsCompleteness.unknown;

frb.BridgeKnownCounter _counter(
  int known, [
  frb.BridgeStatisticsCompleteness? c,
  int covered = 0,
  int applicable = 0,
  List<frb.BridgeCoverageReason> reasons = const [],
  bool overflow = false,
]) => frb.BridgeKnownCounter(
  known: BigInt.from(known),
  completeness: c ?? _complete,
  covered: BigInt.from(covered),
  applicable: BigInt.from(applicable),
  reasons: reasons,
  overflow: overflow,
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

/// One measured ACP prompt with field-level diagnostic evidence.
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
  fieldIssues: const [
    frb.BridgeFieldDiagnostic(
      field: frb.BridgeUsageField.reasoning,
      reason: frb.BridgeCoverageReason.providerUnreported,
    ),
  ],
);

/// A running attempt with field coverage, admission gap, and dual cost summary.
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
    nativeInferenceCalls: _counter(1, _complete, 1, 1),
    nativeCacheUsage: frb.BridgeNativeCacheUsage(
      sampleCount: BigInt.one,
      inputTokens: BigInt.from(100),
      readTokens: BigInt.from(25),
      incomplete: false,
      applicableCount: BigInt.one,
      nonTerminalCount: BigInt.zero,
      invalidCount: BigInt.zero,
      unreportedCount: BigInt.zero,
      legacyUnknownCount: BigInt.zero,
      overflow: false,
      reasons: const [],
    ),
    measured: frb.BridgeTokenCounters(
      inputTokens: _counter(100, _complete, 1, 1),
      outputTokens: _counter(320, _complete, 1, 1),
      cacheReadTokens: _counter(0, _unknown, 0, 1, [
        frb.BridgeCoverageReason.providerUnreported,
      ]),
      cacheWriteTokens: _counter(0, _unknown),
      reasoningTokens: _counter(0, _unknown),
      totalTokens: _counter(420, _complete, 1, 1),
    ),
    estimated: frb.BridgeTokenCounters(
      inputTokens: _counter(12, _complete, 1, 1),
      outputTokens: _counter(34, _complete, 1, 1),
      cacheReadTokens: _counter(0, _unknown),
      cacheWriteTokens: _counter(0, _unknown),
      reasoningTokens: _counter(0, _unknown),
      totalTokens: _counter(46, _complete, 1, 1),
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
  health: frb.BridgeStatisticsHealth(
    liveGap: false,
    statisticsPending: false,
    statisticsGap: true,
    readFailed: false,
    measurementUnavailable: false,
    gapsStale: true,
    admissionGaps: [
      frb.BridgeAdmissionGapSummary(
        scope: frb.BridgeAdmissionGapScope.session,
        reason: frb.BridgeAdmissionGapReason.queueFull,
        count: BigInt.from(2),
        firstAt: PlatformInt64Util.from(1700000000),
        lastAt: PlatformInt64Util.from(1700000010),
        recentRecordIds: const ['inf-1', 'inf-2'],
      ),
    ],
  ),
);

void main() {
  test('subscription without a verified charge keeps unknown Actual and Standard reference', () {
    final costs = usageCostsFromFrb(
      const frb.BridgeUsageCosts(
        standard: frb.BridgeCostAssessment(
          value: frb.BridgeCostValue.known(
            amount: frb.BridgeMoney(currency: 'USD', amount: '0.25'),
            evidence: frb.BridgeCostEvidence.officialTariff,
          ),
        ),
        actual: frb.BridgeCostAssessment(
          value: frb.BridgeCostValue.unknown(
            reason: frb.BridgeCostUnknownReason.unknownQuotaConsumption,
          ),
        ),
      ),
    );
    expect(costs.standard.value.amount!.amount, '0.25');
    expect(costs.standard.value.evidence, CostEvidence.officialTariff);
    expect(costs.actual.value.kind, CostValueKind.unknown);
    expect(
      costs.actual.value.unknownReason,
      CostUnknownReason.unknownQuotaConsumption,
    );
    expect(costs.actual.value.amount, isNull);
  });

  group('converters', () {
    test(
      'snapshot keeps identity, field coverage, admission gaps, and dual costs',
      () {
        final snapshot = agentSnapshotFromFrb(_bridgeSnapshot);
        expect(snapshot.agent, _agent);
        expect(snapshot.ownerEpoch, 'owner-1');
        expect(snapshot.revision, 7);
        expect(snapshot.updatedAt, 1700000000);

        final active = snapshot.active!;
        expect(active.liveRate!.tokensPerSecond, 150);
        expect(active.contextUsedTokens, 1200);
        expect(active.contextSizeTokens, 200000);

        expect(snapshot.context!.usedTokens, (BigInt.one << 64) - BigInt.one);
        expect(snapshot.totals.measured.inputTokens.known, 100);
        expect(snapshot.totals.measured.inputTokens.covered, 1);
        expect(snapshot.totals.measured.inputTokens.applicable, 1);
        expect(snapshot.totals.measured.totalTokens.known, 420);
        expect(snapshot.totals.measured.cacheReadTokens.reasons, [
          CoverageReason.providerUnreported,
        ]);
        expect(snapshot.totals.nativeCacheUsage.applicableCount, 1);
        expect(snapshot.totals.nativeCacheUsage.hitRate, 0.25);

        expect(snapshot.health.statisticsGap, isTrue);
        expect(snapshot.health.liveGap, isFalse);
        expect(snapshot.health.gapsStale, isTrue);
        expect(snapshot.health.hasAdmissionGap, isTrue);
        expect(
          snapshot.health.admissionGaps.single.scope,
          AdmissionGapScope.session,
        );
        expect(
          snapshot.health.admissionGaps.single.reason,
          AdmissionGapReason.queueFull,
        );
        expect(snapshot.health.admissionGaps.single.count, 2);
        expect(snapshot.health.admissionGaps.single.recentRecordIds, [
          'inf-1',
          'inf-2',
        ]);
      },
    );

    test(
      'decodeFrbObservationValue maps StudioObservation.agentStatistics',
      () {
        final decoded = decodeFrbObservationValue(
          StudioObservation.agentStatistics.requestFor(_agent),
          frb_obs.BridgeObservationValue.agentStatistics(_bridgeSnapshot),
        );
        expect(decoded, isA<AgentStatisticsSnapshot>());
        final snapshot = decoded as AgentStatisticsSnapshot;
        expect(snapshot.agent, _agent);
        expect(snapshot.revision, 7);
      },
    );

    test('history cursors and usage fields round-trip through the bridge', () {
      expect(historyCursorToFrb(null), isNull);
      for (final kind in StatisticsRecordKind.values) {
        final cursor = HistoryCursor(
          recordedAt: 1700000000,
          recordId: 'record-1',
          kind: kind,
        );
        final bridge = historyCursorToFrb(cursor)!;
        expect(historyCursorFromFrb(bridge), cursor);
      }
      for (final field in UsageField.values) {
        expect(usageFieldFromFrb(usageFieldToFrb(field)!), field);
      }
    });

    test('page keeps ledger order, fieldIssues, and the next cursor', () {
      final page = agentPageFromFrb(
        frb.BridgeAgentStatisticsPage(
          items: [
            frb.BridgeAgentStatisticsRecord(
              recordedAt: PlatformInt64Util.from(1700000001),
              kind: frb.BridgeStatisticsRecordKind.acp,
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
      final observation = page.items.first.observation;
      expect(observation.fieldIssues, const [
        FieldDiagnostic(
          field: UsageField.reasoning,
          reason: CoverageReason.providerUnreported,
        ),
      ]);
      expect(
        observation.costs.standard.value.amount!.amount,
        '0.000000000000000025',
      );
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
      expect(summary.actual.completeness, CostCompleteness.completeZero);
    });
  });
}

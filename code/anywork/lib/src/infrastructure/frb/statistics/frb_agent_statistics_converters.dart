import 'frb_billing_converters.dart';

import 'package:anywork_client/statistics.dart';

import 'package:flutter_rust_bridge/flutter_rust_bridge_for_generated.dart'
    show PlatformInt64Util;

import '../../../rust/api/studio/statistics/types/agent.dart' as frb;
import '../usage_diagnostics.dart'
    show firstOutputSourceFromFrb, usageReportStatusFromFrb;

// Structural translation of the generated per-agent statistics DTOs into the
// SDK-only read model. No selection, aggregation or inference happens here.

AgentKey agentKeyFromFrb(frb.BridgeAgentKey value) =>
    AgentKey(sessionId: value.sessionId, agentId: value.agentId);

frb.BridgeAgentKey agentKeyToFrb(AgentKey value) =>
    frb.BridgeAgentKey(sessionId: value.sessionId, agentId: value.agentId);

/// Converts a history query; the SDK already validated [HistoryQuery.limit].
frb.BridgeHistoryCursor? historyCursorToFrb(HistoryCursor? cursor) {
  if (cursor == null) return null;
  return frb.BridgeHistoryCursor(
    recordedAt: PlatformInt64Util.from(cursor.recordedAt),
    kind: recordKindToFrb(cursor.kind),
    recordId: cursor.recordId,
  );
}

frb.BridgeStatisticsRecordKind recordKindToFrb(StatisticsRecordKind value) =>
    switch (value) {
      StatisticsRecordKind.acp => frb.BridgeStatisticsRecordKind.acp,
      StatisticsRecordKind.legacyEstimate =>
        frb.BridgeStatisticsRecordKind.legacyEstimate,
      StatisticsRecordKind.native => frb.BridgeStatisticsRecordKind.native,
    };

AgentStatisticsSnapshot agentSnapshotFromFrb(
  frb.BridgeAgentStatisticsSnapshot value,
) => AgentStatisticsSnapshot(
  agent: agentKeyFromFrb(value.agent),
  ownerEpoch: value.ownerEpoch,
  revision: value.revision.toInt(),
  committedRevision: value.committedRevision.toInt(),
  updatedAt: value.updatedAt.toInt(),
  active: value.active == null ? null : activeStatisticsFromFrb(value.active!),
  context: switch (value.context) {
    final context? => (
      usedTokens: BigInt.parse(context.usedTokens),
      sizeTokens: BigInt.parse(context.sizeTokens),
      previousUsedTokens: context.previousUsedTokens == null
          ? null
          : BigInt.parse(context.previousUsedTokens!),
      observedAt: context.observedAt.toInt(),
    ),
    null => null,
  },
  lastCompleted: value.lastCompleted == null
      ? null
      : completedStatisticsFromFrb(value.lastCompleted!),
  latestAcpGeneration: value.latestAcpGeneration == null
      ? null
      : completedStatisticsFromFrb(value.latestAcpGeneration!),
  totals: usageTotalsFromFrb(value.totals),
  costs: costSummaryFromFrb(value.costs),
  health: healthFromFrb(value.health),
);

AgentStatisticsPage agentPageFromFrb(frb.BridgeAgentStatisticsPage value) =>
    AgentStatisticsPage(
      items: [
        for (final item in value.items)
          AgentStatisticsRecord(
            recordedAt: item.recordedAt.toInt(),
            kind: recordKindFromFrb(item.kind),
            observation: terminalObservationFromFrb(item.observation),
          ),
      ],
      nextCursor: value.nextCursor == null
          ? null
          : historyCursorFromFrb(value.nextCursor!),
    );

StatisticsRecordKind recordKindFromFrb(frb.BridgeStatisticsRecordKind value) =>
    switch (value) {
      frb.BridgeStatisticsRecordKind.acp => StatisticsRecordKind.acp,
      frb.BridgeStatisticsRecordKind.legacyEstimate =>
        StatisticsRecordKind.legacyEstimate,
      frb.BridgeStatisticsRecordKind.native => StatisticsRecordKind.native,
    };

HistoryCursor historyCursorFromFrb(frb.BridgeHistoryCursor value) =>
    HistoryCursor(
      recordedAt: value.recordedAt.toInt(),
      kind: recordKindFromFrb(value.kind),
      recordId: value.recordId,
    );

ActiveStatistics activeStatisticsFromFrb(frb.BridgeActiveStatistics value) =>
    ActiveStatistics(
      instanceId: value.instanceId,
      runId: value.runId,
      transportAttempt: value.transportAttempt,
      phase: switch (value.phase) {
        frb.BridgeStatisticsPhase.preparing => StatisticsPhase.preparing,
        frb.BridgeStatisticsPhase.awaitingStorage =>
          StatisticsPhase.awaitingStorage,
        frb.BridgeStatisticsPhase.running => StatisticsPhase.running,
        frb.BridgeStatisticsPhase.stopping => StatisticsPhase.stopping,
      },
      liveRate: value.liveRate == null
          ? null
          : LiveRate(
              tokensPerSecond: value.liveRate!.tokensPerSecond,
              intervalTokens: value.liveRate!.intervalTokens.toInt(),
              intervalMillis: value.liveRate!.intervalMillis.toInt(),
              evidence: evidenceFromFrb(value.liveRate!.evidence),
            ),
      contextUsedTokens: value.contextUsedTokens?.toInt(),
      contextSizeTokens: value.contextSizeTokens?.toInt(),
      evidence: evidenceFromFrb(value.evidence),
      sourceSequence: value.sourceSequence.toInt(),
      elapsedMs: value.elapsedMs.toInt(),
    );

CompletedStatistics completedStatisticsFromFrb(
  frb.BridgeCompletedStatistics value,
) => CompletedStatistics(
  recordId: value.recordId,
  source: sourceFromFrb(value.source),
  unit: unitFromFrb(value.unit),
  outcome: outcomeFromFrb(value.outcome),
  completedAt: value.completedAt.toInt(),
  tokensPerSecond: value.tokensPerSecond,
  ttftMillis: value.ttftMillis?.toInt(),
  responseMillis: value.responseMillis?.toInt(),
  usage: usageCountersFromFrb(value.usage),
  usageStatus: usageReportStatusFromFrb(value.usageStatus),
  evidence: evidenceFromFrb(value.evidence),
);

AgentUsageTotals usageTotalsFromFrb(frb.BridgeAgentUsageTotals value) =>
    AgentUsageTotals(
      measured: tokenCountersFromFrb(value.measured),
      estimated: tokenCountersFromFrb(value.estimated),
      nativeApiAttempts: outcomeCountsFromFrb(value.nativeApiAttempts),
      nativeInferenceCalls: knownCounterFromFrb(value.nativeInferenceCalls),
      nativeCacheUsage: NativeCacheUsage(
        sampleCount: value.nativeCacheUsage.sampleCount.toInt(),
        inputTokens: value.nativeCacheUsage.inputTokens.toInt(),
        readTokens: value.nativeCacheUsage.readTokens.toInt(),
        incomplete: value.nativeCacheUsage.incomplete,
        applicableCount: value.nativeCacheUsage.applicableCount.toInt(),
        nonTerminalCount: value.nativeCacheUsage.nonTerminalCount.toInt(),
        invalidCount: value.nativeCacheUsage.invalidCount.toInt(),
        unreportedCount: value.nativeCacheUsage.unreportedCount.toInt(),
        legacyUnknownCount: value.nativeCacheUsage.legacyUnknownCount.toInt(),
        overflow: value.nativeCacheUsage.overflow,
        reasons: [
          for (final reason in value.nativeCacheUsage.reasons)
            coverageReasonFromFrb(reason),
        ],
      ),
      acpPrompts: outcomeCountsFromFrb(value.acpPrompts),
      knownInternalApiCalls: knownCounterFromFrb(value.knownInternalApiCalls),
    );

StatisticsHealth healthFromFrb(frb.BridgeStatisticsHealth value) =>
    StatisticsHealth(
      liveGap: value.liveGap,
      statisticsPending: value.statisticsPending,
      statisticsGap: value.statisticsGap,
      readFailed: value.readFailed,
      measurementUnavailable: value.measurementUnavailable,
      gapsStale: value.gapsStale,
      admissionGaps: [
        for (final gap in value.admissionGaps) admissionGapSummaryFromFrb(gap),
      ],
    );

TerminalObservation terminalObservationFromFrb(
  frb.BridgeTerminalObservation value,
) => TerminalObservation(
  recordId: value.recordId,
  unit: unitFromFrb(value.unit),
  source: sourceFromFrb(value.source),
  outcome: outcomeFromFrb(value.outcome),
  completedAt: value.completedAt.toInt(),
  purpose: value.purpose,
  accountId: value.accountId,
  accountName: value.accountName,
  configuredModel: value.configuredModel,
  sentModel: value.sentModel,
  reportedModel: value.reportedModel,
  effort: value.effort,
  requestedServiceTier: value.requestedServiceTier,
  correlation: RunCorrelation(
    turnId: value.correlation.turnId,
    runId: value.correlation.runId,
  ),
  callCount: value.callCount?.toInt(),
  usage: usageCountersFromFrb(value.usage),
  timing: TimingObservation(
    ttftMillis: value.timing.ttftMillis?.toInt(),
    decodeMillis: value.timing.decodeMillis?.toInt(),
    responseMillis: value.timing.responseMillis?.toInt(),
    firstOutputSource: firstOutputSourceFromFrb(value.timing.firstOutputSource),
  ),
  usageStatus: usageReportStatusFromFrb(value.usageStatus),
  evidence: evidenceFromFrb(value.evidence),
  costs: usageCostsFromFrb(value.costs),
  acpCostScope: acpPromptCostScopeFromFrb(value.acpCostScope),
  fieldIssues: [
    for (final issue in value.fieldIssues)
      FieldDiagnostic(
        field: usageFieldFromFrb(issue.field),
        reason: coverageReasonFromFrb(issue.reason),
      ),
  ],
);

TokenCounters tokenCountersFromFrb(frb.BridgeTokenCounters value) =>
    TokenCounters(
      inputTokens: knownCounterFromFrb(value.inputTokens),
      outputTokens: knownCounterFromFrb(value.outputTokens),
      cacheReadTokens: knownCounterFromFrb(value.cacheReadTokens),
      cacheWriteTokens: knownCounterFromFrb(value.cacheWriteTokens),
      reasoningTokens: knownCounterFromFrb(value.reasoningTokens),
      totalTokens: knownCounterFromFrb(value.totalTokens),
    );

KnownCounter knownCounterFromFrb(frb.BridgeKnownCounter value) => KnownCounter(
  known: value.known.toInt(),
  completeness: completenessFromFrb(value.completeness),
  covered: value.covered.toInt(),
  applicable: value.applicable.toInt(),
  reasons: [for (final reason in value.reasons) coverageReasonFromFrb(reason)],
  overflow: value.overflow,
);

CoverageReason coverageReasonFromFrb(frb.BridgeCoverageReason value) =>
    switch (value) {
      frb.BridgeCoverageReason.providerUnreported =>
        CoverageReason.providerUnreported,
      frb.BridgeCoverageReason.notApplicable => CoverageReason.notApplicable,
      frb.BridgeCoverageReason.nonTerminal => CoverageReason.nonTerminal,
      frb.BridgeCoverageReason.cancelledBeforeUsage =>
        CoverageReason.cancelledBeforeUsage,
      frb.BridgeCoverageReason.invalid => CoverageReason.invalid,
      frb.BridgeCoverageReason.legacyUnknown => CoverageReason.legacyUnknown,
      frb.BridgeCoverageReason.ledgerAdmissionGap =>
        CoverageReason.ledgerAdmissionGap,
      frb.BridgeCoverageReason.overflow => CoverageReason.overflow,
    };

UsageField usageFieldFromFrb(frb.BridgeUsageField value) => switch (value) {
  frb.BridgeUsageField.input => UsageField.input,
  frb.BridgeUsageField.output => UsageField.output,
  frb.BridgeUsageField.cacheRead => UsageField.cacheRead,
  frb.BridgeUsageField.cacheWrite => UsageField.cacheWrite,
  frb.BridgeUsageField.reasoning => UsageField.reasoning,
  frb.BridgeUsageField.total => UsageField.total,
  frb.BridgeUsageField.inferenceCount => UsageField.inferenceCount,
  frb.BridgeUsageField.cachePair => UsageField.cachePair,
  frb.BridgeUsageField.throughputPair => UsageField.throughputPair,
};

frb.BridgeUsageField? usageFieldToFrb(UsageField? value) => switch (value) {
  null => null,
  UsageField.input => frb.BridgeUsageField.input,
  UsageField.output => frb.BridgeUsageField.output,
  UsageField.cacheRead => frb.BridgeUsageField.cacheRead,
  UsageField.cacheWrite => frb.BridgeUsageField.cacheWrite,
  UsageField.reasoning => frb.BridgeUsageField.reasoning,
  UsageField.total => frb.BridgeUsageField.total,
  UsageField.inferenceCount => frb.BridgeUsageField.inferenceCount,
  UsageField.cachePair => frb.BridgeUsageField.cachePair,
  UsageField.throughputPair => frb.BridgeUsageField.throughputPair,
};

AdmissionGapReason admissionGapReasonFromFrb(
  frb.BridgeAdmissionGapReason value,
) => switch (value) {
  frb.BridgeAdmissionGapReason.queueFull => AdmissionGapReason.queueFull,
  frb.BridgeAdmissionGapReason.queueBytes => AdmissionGapReason.queueBytes,
  frb.BridgeAdmissionGapReason.writerClosed => AdmissionGapReason.writerClosed,
  frb.BridgeAdmissionGapReason.unattributed => AdmissionGapReason.unattributed,
  frb.BridgeAdmissionGapReason.invalid => AdmissionGapReason.invalid,
  frb.BridgeAdmissionGapReason.conflict => AdmissionGapReason.conflict,
  frb.BridgeAdmissionGapReason.overflow => AdmissionGapReason.overflow,
  frb.BridgeAdmissionGapReason.writerPanic => AdmissionGapReason.writerPanic,
  frb.BridgeAdmissionGapReason.postLeaseRejected =>
    AdmissionGapReason.postLeaseRejected,
};

AdmissionGapScope admissionGapScopeFromFrb(frb.BridgeAdmissionGapScope value) =>
    switch (value) {
      frb.BridgeAdmissionGapScope.agent => AdmissionGapScope.agent,
      frb.BridgeAdmissionGapScope.session => AdmissionGapScope.session,
      frb.BridgeAdmissionGapScope.global => AdmissionGapScope.global,
    };

AdmissionGapSummary admissionGapSummaryFromFrb(
  frb.BridgeAdmissionGapSummary value,
) => AdmissionGapSummary(
  scope: admissionGapScopeFromFrb(value.scope),
  reason: admissionGapReasonFromFrb(value.reason),
  count: value.count.toInt(),
  firstAt: value.firstAt.toInt(),
  lastAt: value.lastAt.toInt(),
  recentRecordIds: List.unmodifiable(value.recentRecordIds),
);

OutcomeCounts outcomeCountsFromFrb(frb.BridgeOutcomeCounts value) =>
    OutcomeCounts(
      succeeded: value.succeeded.toInt(),
      failed: value.failed.toInt(),
      cancelled: value.cancelled.toInt(),
      unknown: value.unknown.toInt(),
    );

UsageCounters usageCountersFromFrb(frb.BridgeUsageCounters value) =>
    UsageCounters(
      inputTokens: value.inputTokens?.toInt(),
      outputTokens: value.outputTokens?.toInt(),
      cacheReadTokens: value.cacheReadTokens?.toInt(),
      cacheWriteTokens: value.cacheWriteTokens?.toInt(),
      reasoningTokens: value.reasoningTokens?.toInt(),
      totalTokens: value.totalTokens?.toInt(),
    );

StatisticsEvidence evidenceFromFrb(frb.BridgeStatisticsEvidence value) =>
    switch (value) {
      frb.BridgeStatisticsEvidence.measured => StatisticsEvidence.measured,
      frb.BridgeStatisticsEvidence.estimated => StatisticsEvidence.estimated,
      frb.BridgeStatisticsEvidence.unknown => StatisticsEvidence.unknown,
    };

StatisticsSource sourceFromFrb(frb.BridgeStatisticsSource value) =>
    switch (value) {
      frb.BridgeStatisticsSource.nativeApi => StatisticsSource.nativeApi,
      frb.BridgeStatisticsSource.acpProtocol => StatisticsSource.acpProtocol,
      frb.BridgeStatisticsSource.acpTextEstimate =>
        StatisticsSource.acpTextEstimate,
      frb.BridgeStatisticsSource.agYLog => StatisticsSource.agYLog,
      frb.BridgeStatisticsSource.legacyUnknown =>
        StatisticsSource.legacyUnknown,
    };

ObservationUnit unitFromFrb(frb.BridgeStatisticsUnit value) => switch (value) {
  frb.BridgeStatisticsUnit.apiAttempt => ObservationUnit.apiAttempt,
  frb.BridgeStatisticsUnit.acpPrompt => ObservationUnit.acpPrompt,
  frb.BridgeStatisticsUnit.acpGeneration => ObservationUnit.acpGeneration,
};

ObservationOutcome outcomeFromFrb(frb.BridgeStatisticsOutcome value) =>
    switch (value) {
      frb.BridgeStatisticsOutcome.succeeded => ObservationOutcome.succeeded,
      frb.BridgeStatisticsOutcome.failed => ObservationOutcome.failed,
      frb.BridgeStatisticsOutcome.cancelled => ObservationOutcome.cancelled,
      frb.BridgeStatisticsOutcome.unknown => ObservationOutcome.unknown,
    };

StatisticsCompleteness completenessFromFrb(
  frb.BridgeStatisticsCompleteness value,
) => switch (value) {
  frb.BridgeStatisticsCompleteness.complete => StatisticsCompleteness.complete,
  frb.BridgeStatisticsCompleteness.partial => StatisticsCompleteness.partial,
  frb.BridgeStatisticsCompleteness.unknown => StatisticsCompleteness.unknown,
};

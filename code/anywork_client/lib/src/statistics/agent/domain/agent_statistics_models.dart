import 'dart:convert';

import '../../../models/collection_equality.dart';
import '../../../models/usage_diagnostics.dart'
    show FirstOutputSource, UsageReportStatus;

part 'agent_statistics_json.dart';
part 'agent_statistics_snapshot.dart';
part 'billing_models.dart';

/// Stable identity of one session member, resolved by the directory owner.
///
/// [sessionId] and [agentId] are different identity types: equal bytes never
/// mean the same identity, and no ownership may be inferred from
/// `sessionId == agentId`. The key survives reconnects, model changes and cold
/// recovery; a child agent always uses its own key. JSON decoding rejects blank
/// ids and unknown fields.
final class AgentKey {
  const AgentKey({required this.sessionId, required this.agentId});

  factory AgentKey.fromJson(Object? json) {
    final reader = _JsonReader(json);
    final value = _read(reader);
    reader.finish();
    return value;
  }

  static AgentKey _read(_JsonReader reader) => AgentKey(
    sessionId: reader.nonBlankString('sessionId'),
    agentId: reader.nonBlankString('agentId'),
  );

  final String sessionId;
  final String agentId;

  /// Stable tuple encoding for string-keyed presentation state.
  String get encoded => jsonEncode(<Object?>[sessionId, agentId]);

  Map<String, Object?> toJson() => {'sessionId': sessionId, 'agentId': agentId};

  @override
  bool operator ==(Object other) =>
      identical(this, other) ||
      other is AgentKey &&
          sessionId == other.sessionId &&
          agentId == other.agentId;

  @override
  int get hashCode => Object.hash(sessionId, agentId);

  @override
  String toString() => 'AgentKey($sessionId/$agentId)';
}

/// One materialized execution of an agent: the unit a statistics sink binds to.
///
/// [instanceId] is unique for every materialized execution, never a small
/// reusable sequence number. Live observations, ACP cost streams and late
/// reports are separated by it, so two executions never share live state.
/// [threadId] is an internal correlation for run export and storage deletion
/// only; it never identifies the agent.
final class AgentExecutionKey {
  const AgentExecutionKey({
    required this.agent,
    required this.threadId,
    required this.instanceId,
  });

  factory AgentExecutionKey.fromJson(Object? json) {
    final reader = _JsonReader(json);
    final value = _read(reader);
    reader.finish();
    return value;
  }

  static AgentExecutionKey _read(_JsonReader reader) => AgentExecutionKey(
    agent: reader.object('agent', AgentKey._read),
    threadId: reader.nonBlankString('threadId'),
    instanceId: reader.nonBlankString('instanceId'),
  );

  final AgentKey agent;
  final String threadId;
  final String instanceId;

  Map<String, Object?> toJson() => {
    'agent': agent.toJson(),
    'threadId': threadId,
    'instanceId': instanceId,
  };

  @override
  bool operator ==(Object other) =>
      identical(this, other) ||
      other is AgentExecutionKey &&
          agent == other.agent &&
          threadId == other.threadId &&
          instanceId == other.instanceId;

  @override
  int get hashCode => Object.hash(agent, threadId, instanceId);

  @override
  String toString() =>
      'AgentExecutionKey($agent, thread: $threadId, instance: $instanceId)';
}

/// Nature of the evidence behind a fact.
///
/// This is the sample's quality and never substitutes [UsageReportStatus],
/// which only says how complete the original usage report was.
enum StatisticsEvidence { measured, estimated, unknown }

/// Producer that observed a fact.
enum StatisticsSource {
  nativeApi,
  acpProtocol,

  /// ACP prompt text progress converted to tokens; never a measured model call.
  acpTextEstimate,

  /// Verified generation log of an ACP agent.
  agYLog,
  legacyUnknown,
}

/// What one terminal counts as.
enum ObservationUnit {
  /// One physical Native API transport attempt; a domain request retry has
  /// its own record.
  apiAttempt,

  /// One ACP prompt whatever happened internally; never an API request count.
  acpPrompt,

  /// One verified generation of an ACP conversation archive; the counted unit
  /// of ACP measurement. It belongs to exactly one prompt and is never a
  /// prompt itself.
  acpGeneration,
}

/// Final result of one terminal.
enum ObservationOutcome { succeeded, failed, cancelled, unknown }

/// Execution phase carried by a live observation.
enum StatisticsPhase { preparing, awaitingStorage, running, stopping }

/// Kind of ledger record a history item comes from.
///
/// Declaration order is the storage order (`kind ASC` over the stable labels).
enum StatisticsRecordKind {
  acp,

  /// Pre-ledger ACP text estimate without a terminal row; shown as legacy and
  /// never counted as a real call.
  legacyEstimate,
  native;

  /// Stable label stored in the ledger and used for cursor ordering.
  String get label => switch (this) {
    acp => 'acp',
    legacyEstimate => 'legacy',
    native => 'native',
  };
}

/// How much of a value is actually known; [partial] always means "a known part".
enum StatisticsCompleteness { complete, partial, unknown }

/// Finite reason explaining why a usage field or cache pair is not [StatisticsCompleteness.complete].
enum CoverageReason {
  providerUnreported,
  notApplicable,
  nonTerminal,
  cancelledBeforeUsage,
  invalid,
  legacyUnknown,
  ledgerAdmissionGap,
  overflow,
}

/// Identifies a usage field in diagnostics and filtered history queries.
enum UsageField {
  input,
  output,
  cacheRead,
  cacheWrite,
  reasoning,
  total,
  inferenceCount,
  cachePair,
  throughputPair,
}

/// One per-field diagnostic entry explaining why a field is missing, invalid, non-terminal, or legacy.
final class FieldDiagnostic {
  const FieldDiagnostic({required this.field, required this.reason});

  static FieldDiagnostic _read(_JsonReader reader) => FieldDiagnostic(
    field: reader.enumeration('field', UsageField.values),
    reason: reader.enumeration('reason', CoverageReason.values),
  );

  final UsageField field;
  final CoverageReason reason;

  Map<String, Object?> toJson() => {'field': field.name, 'reason': reason.name};

  @override
  bool operator ==(Object other) =>
      identical(this, other) ||
      other is FieldDiagnostic &&
          field == other.field &&
          reason == other.reason;

  @override
  int get hashCode => Object.hash(field, reason);
}

/// Durable admission-gap reason persisted in `statistics_admission_gaps` (never `liveGap`).
enum AdmissionGapReason {
  queueFull,
  queueBytes,
  writerClosed,
  unattributed,
  invalid,
  conflict,
  overflow,
  writerPanic,
  postLeaseRejected,
}

/// Scope at which a durable admission-gap summary was aggregated.
enum AdmissionGapScope { agent, session, global }

/// Bounded durable admission-gap summary for one `(scope, reason)` bucket.
final class AdmissionGapSummary {
  const AdmissionGapSummary({
    this.scope = AdmissionGapScope.agent,
    required this.reason,
    required this.count,
    required this.firstAt,
    required this.lastAt,
    this.recentRecordIds = const [],
  });

  static AdmissionGapSummary _read(_JsonReader reader) => AdmissionGapSummary(
    scope:
        reader.optionalEnumeration('scope', AdmissionGapScope.values) ??
        AdmissionGapScope.agent,
    reason: reader.enumeration('reason', AdmissionGapReason.values),
    count: reader.unsigned('count'),
    firstAt: reader.integer('firstAt'),
    lastAt: reader.integer('lastAt'),
    recentRecordIds:
        reader.optionalArray(
          'recentRecordIds',
          (value, path) => _JsonReader._text(value, path),
        ) ??
        const [],
  );

  final AdmissionGapScope scope;
  final AdmissionGapReason reason;
  final int count;
  final int firstAt;
  final int lastAt;
  final List<String> recentRecordIds;

  Map<String, Object?> toJson() => {
    if (scope != AdmissionGapScope.agent) 'scope': scope.name,
    'reason': reason.name,
    'count': count,
    'firstAt': firstAt,
    'lastAt': lastAt,
    if (recentRecordIds.isNotEmpty) 'recentRecordIds': recentRecordIds,
  };

  @override
  bool operator ==(Object other) =>
      identical(this, other) ||
      other is AdmissionGapSummary &&
          scope == other.scope &&
          reason == other.reason &&
          count == other.count &&
          firstAt == other.firstAt &&
          lastAt == other.lastAt &&
          listEquals(recentRecordIds, other.recentRecordIds);

  @override
  int get hashCode => Object.hash(
    scope,
    reason,
    count,
    firstAt,
    lastAt,
    Object.hashAll(recentRecordIds),
  );
}

/// A counter that distinguishes "known to be zero" from "never reported" with per-field coverage.
final class KnownCounter {
  const KnownCounter({
    this.known = 0,
    this.completeness = StatisticsCompleteness.unknown,
    this.covered = 0,
    this.applicable = 0,
    this.reasons = const [],
    this.overflow = false,
  });

  factory KnownCounter.fromJson(Object? json) {
    final reader = _JsonReader(json);
    final value = _read(reader);
    reader.finish();
    return value;
  }

  static KnownCounter _read(_JsonReader reader) => KnownCounter(
    known: reader.unsigned('known'),
    completeness: reader.enumeration(
      'completeness',
      StatisticsCompleteness.values,
    ),
    covered: reader.optionalUnsigned('covered') ?? 0,
    applicable: reader.optionalUnsigned('applicable') ?? 0,
    reasons:
        reader.optionalArray(
          'reasons',
          (value, path) =>
              _JsonReader._enumeration(value, path, CoverageReason.values),
        ) ??
        const [],
    overflow: reader.optionalBoolean('overflow') ?? false,
  );

  /// Sum of the reported values; meaningful only when [isKnown] and ![overflow].
  final int known;

  final StatisticsCompleteness completeness;
  final int covered;
  final int applicable;
  final List<CoverageReason> reasons;
  final bool overflow;

  bool get isKnown => completeness != StatisticsCompleteness.unknown;

  bool get isNotApplicable =>
      completeness == StatisticsCompleteness.unknown &&
      applicable == 0 &&
      reasons.contains(CoverageReason.notApplicable);

  /// The reported sum, or `null` when nothing was ever reported or overflowed.
  int? get knownOrNull => isKnown && !overflow ? known : null;

  Map<String, Object?> toJson() => {
    'known': known,
    'completeness': completeness.name,
    'covered': covered,
    'applicable': applicable,
    if (reasons.isNotEmpty) 'reasons': [for (final r in reasons) r.name],
    'overflow': overflow,
  };

  @override
  bool operator ==(Object other) =>
      identical(this, other) ||
      other is KnownCounter &&
          known == other.known &&
          completeness == other.completeness &&
          covered == other.covered &&
          applicable == other.applicable &&
          listEquals(reasons, other.reasons) &&
          overflow == other.overflow;

  @override
  int get hashCode => Object.hash(
    known,
    completeness,
    covered,
    applicable,
    Object.hashAll(reasons),
    overflow,
  );
}

/// Known token counters of one evidence population.
final class TokenCounters {
  const TokenCounters({
    this.inputTokens = const KnownCounter(),
    this.outputTokens = const KnownCounter(),
    this.cacheReadTokens = const KnownCounter(),
    this.cacheWriteTokens = const KnownCounter(),
    this.reasoningTokens = const KnownCounter(),
    this.totalTokens = const KnownCounter(),
  });

  factory TokenCounters.fromJson(Object? json) {
    final reader = _JsonReader(json);
    final value = _read(reader);
    reader.finish();
    return value;
  }

  static TokenCounters _read(_JsonReader reader) => TokenCounters(
    inputTokens: reader.object('inputTokens', KnownCounter._read),
    outputTokens: reader.object('outputTokens', KnownCounter._read),
    cacheReadTokens: reader.object('cacheReadTokens', KnownCounter._read),
    cacheWriteTokens: reader.object('cacheWriteTokens', KnownCounter._read),
    reasoningTokens: reader.object('reasoningTokens', KnownCounter._read),
    totalTokens:
        reader.optionalObject('totalTokens', KnownCounter._read) ??
        const KnownCounter(),
  );

  final KnownCounter inputTokens;
  final KnownCounter outputTokens;
  final KnownCounter cacheReadTokens;
  final KnownCounter cacheWriteTokens;
  final KnownCounter reasoningTokens;
  final KnownCounter totalTokens;

  Map<String, Object?> toJson() => {
    'inputTokens': inputTokens.toJson(),
    'outputTokens': outputTokens.toJson(),
    'cacheReadTokens': cacheReadTokens.toJson(),
    'cacheWriteTokens': cacheWriteTokens.toJson(),
    'reasoningTokens': reasoningTokens.toJson(),
    'totalTokens': totalTokens.toJson(),
  };

  @override
  bool operator ==(Object other) =>
      identical(this, other) ||
      other is TokenCounters &&
          inputTokens == other.inputTokens &&
          outputTokens == other.outputTokens &&
          cacheReadTokens == other.cacheReadTokens &&
          cacheWriteTokens == other.cacheWriteTokens &&
          reasoningTokens == other.reasoningTokens &&
          totalTokens == other.totalTokens;

  @override
  int get hashCode => Object.hash(
    inputTokens,
    outputTokens,
    cacheReadTokens,
    cacheWriteTokens,
    reasoningTokens,
    totalTokens,
  );
}

/// Observation counts of one unit, classified by outcome.
final class OutcomeCounts {
  const OutcomeCounts({
    this.succeeded = 0,
    this.failed = 0,
    this.cancelled = 0,
    this.unknown = 0,
  });

  factory OutcomeCounts.fromJson(Object? json) {
    final reader = _JsonReader(json);
    final value = _read(reader);
    reader.finish();
    return value;
  }

  static OutcomeCounts _read(_JsonReader reader) => OutcomeCounts(
    succeeded: reader.unsigned('succeeded'),
    failed: reader.unsigned('failed'),
    cancelled: reader.unsigned('cancelled'),
    unknown: reader.unsigned('unknown'),
  );

  final int succeeded;
  final int failed;
  final int cancelled;
  final int unknown;

  Map<String, Object?> toJson() => {
    'succeeded': succeeded,
    'failed': failed,
    'cancelled': cancelled,
    'unknown': unknown,
  };

  @override
  bool operator ==(Object other) =>
      identical(this, other) ||
      other is OutcomeCounts &&
          succeeded == other.succeeded &&
          failed == other.failed &&
          cancelled == other.cancelled &&
          unknown == other.unknown;

  @override
  int get hashCode => Object.hash(succeeded, failed, cancelled, unknown);
}

/// Cache samples whose valid final input and read counters were reported together.
final class NativeCacheUsage {
  const NativeCacheUsage({
    this.sampleCount = 0,
    this.inputTokens = 0,
    this.readTokens = 0,
    this.incomplete = false,
    this.applicableCount = 0,
    this.nonTerminalCount = 0,
    this.invalidCount = 0,
    this.unreportedCount = 0,
    this.legacyUnknownCount = 0,
    this.overflow = false,
    this.reasons = const [],
  });

  static NativeCacheUsage _read(_JsonReader reader) => NativeCacheUsage(
    sampleCount: reader.unsigned('sampleCount'),
    inputTokens: reader.unsigned('inputTokens'),
    readTokens: reader.unsigned('readTokens'),
    incomplete: reader.boolean('incomplete'),
    applicableCount: reader.optionalUnsigned('applicableCount') ?? 0,
    nonTerminalCount: reader.optionalUnsigned('nonTerminalCount') ?? 0,
    invalidCount: reader.optionalUnsigned('invalidCount') ?? 0,
    unreportedCount: reader.optionalUnsigned('unreportedCount') ?? 0,
    legacyUnknownCount: reader.optionalUnsigned('legacyUnknownCount') ?? 0,
    overflow: reader.optionalBoolean('overflow') ?? false,
    reasons:
        reader.optionalArray(
          'reasons',
          (value, path) =>
              _JsonReader._enumeration(value, path, CoverageReason.values),
        ) ??
        const [],
  );

  final int sampleCount;
  final int inputTokens;
  final int readTokens;
  final bool incomplete;
  final int applicableCount;
  final int nonTerminalCount;
  final int invalidCount;
  final int unreportedCount;
  final int legacyUnknownCount;
  final bool overflow;
  final List<CoverageReason> reasons;

  /// Trusted hit ratio, never exceeding `1.0` and `null` when unavailable or invalid.
  double? get hitRate =>
      overflow || inputTokens == 0 || readTokens > inputTokens
      ? null
      : readTokens / inputTokens;

  Map<String, Object?> toJson() => {
    'sampleCount': sampleCount,
    'inputTokens': inputTokens,
    'readTokens': readTokens,
    'incomplete': incomplete,
    'applicableCount': applicableCount,
    'nonTerminalCount': nonTerminalCount,
    'invalidCount': invalidCount,
    'unreportedCount': unreportedCount,
    'legacyUnknownCount': legacyUnknownCount,
    'overflow': overflow,
    if (reasons.isNotEmpty) 'reasons': [for (final r in reasons) r.name],
  };

  @override
  bool operator ==(Object other) =>
      identical(this, other) ||
      other is NativeCacheUsage &&
          sampleCount == other.sampleCount &&
          inputTokens == other.inputTokens &&
          readTokens == other.readTokens &&
          incomplete == other.incomplete &&
          applicableCount == other.applicableCount &&
          nonTerminalCount == other.nonTerminalCount &&
          invalidCount == other.invalidCount &&
          unreportedCount == other.unreportedCount &&
          legacyUnknownCount == other.legacyUnknownCount &&
          overflow == other.overflow &&
          listEquals(reasons, other.reasons);

  @override
  int get hashCode => Object.hash(
    sampleCount,
    inputTokens,
    readTokens,
    incomplete,
    applicableCount,
    nonTerminalCount,
    invalidCount,
    unreportedCount,
    legacyUnknownCount,
    overflow,
    Object.hashAll(reasons),
  );
}

/// Known usage of one agent.
///
/// Measured and estimated tokens are accumulated separately and an ACP prompt
/// is never counted as an API request. Every count is zero only when the
/// runtime reported it; a count that was never reported stays [KnownCounter]
/// with [StatisticsCompleteness.unknown].
final class AgentUsageTotals {
  const AgentUsageTotals({
    this.measured = const TokenCounters(),
    this.estimated = const TokenCounters(),
    this.nativeApiAttempts = const OutcomeCounts(),
    this.nativeInferenceCalls = const KnownCounter(),
    this.nativeCacheUsage = const NativeCacheUsage(),
    this.acpPrompts = const OutcomeCounts(),
    this.knownInternalApiCalls = const KnownCounter(),
  });

  factory AgentUsageTotals.fromJson(Object? json) {
    final reader = _JsonReader(json);
    final value = _read(reader);
    reader.finish();
    return value;
  }

  static AgentUsageTotals _read(_JsonReader reader) => AgentUsageTotals(
    measured: reader.object('measured', TokenCounters._read),
    estimated: reader.object('estimated', TokenCounters._read),
    nativeApiAttempts: reader.object('nativeApiAttempts', OutcomeCounts._read),
    nativeInferenceCalls:
        reader.optionalObject('nativeInferenceCalls', KnownCounter._read) ??
        const KnownCounter(),
    nativeCacheUsage:
        reader.optionalObject('nativeCacheUsage', NativeCacheUsage._read) ??
        const NativeCacheUsage(),
    acpPrompts: reader.object('acpPrompts', OutcomeCounts._read),
    knownInternalApiCalls: reader.object(
      'knownInternalApiCalls',
      KnownCounter._read,
    ),
  );

  /// Tokens of measured terminals (Native API reports, AGY-verified ACP prompts).
  final TokenCounters measured;

  /// Tokens of estimated terminals (ACP text estimates); never mixed into
  /// [measured].
  final TokenCounters estimated;

  /// Native API transport attempts by outcome; one domain request may span
  /// several.
  final OutcomeCounts nativeApiAttempts;

  final KnownCounter nativeInferenceCalls;
  final NativeCacheUsage nativeCacheUsage;

  /// ACP prompts by outcome.
  final OutcomeCounts acpPrompts;

  /// Verified internal API calls behind ACP prompts; unknown until a
  /// measurement reports them.
  final KnownCounter knownInternalApiCalls;

  Map<String, Object?> toJson() => {
    'measured': measured.toJson(),
    'estimated': estimated.toJson(),
    'nativeApiAttempts': nativeApiAttempts.toJson(),
    'nativeInferenceCalls': nativeInferenceCalls.toJson(),
    'nativeCacheUsage': nativeCacheUsage.toJson(),
    'acpPrompts': acpPrompts.toJson(),
    'knownInternalApiCalls': knownInternalApiCalls.toJson(),
  };

  @override
  bool operator ==(Object other) =>
      identical(this, other) ||
      other is AgentUsageTotals &&
          measured == other.measured &&
          estimated == other.estimated &&
          nativeApiAttempts == other.nativeApiAttempts &&
          nativeInferenceCalls == other.nativeInferenceCalls &&
          nativeCacheUsage == other.nativeCacheUsage &&
          acpPrompts == other.acpPrompts &&
          knownInternalApiCalls == other.knownInternalApiCalls;

  @override
  int get hashCode => Object.hash(
    measured,
    estimated,
    nativeApiAttempts,
    nativeInferenceCalls,
    nativeCacheUsage,
    acpPrompts,
    knownInternalApiCalls,
  );
}

/// Raw usage counters of one report; every counter is independently unknown.
final class UsageCounters {
  const UsageCounters({
    this.inputTokens,
    this.outputTokens,
    this.cacheReadTokens,
    this.cacheWriteTokens,
    this.reasoningTokens,
    this.totalTokens,
  });

  factory UsageCounters.fromJson(Object? json) {
    final reader = _JsonReader(json);
    final value = _read(reader);
    reader.finish();
    return value;
  }

  static UsageCounters _read(_JsonReader reader) => UsageCounters(
    inputTokens: reader.optionalUnsigned('inputTokens'),
    outputTokens: reader.optionalUnsigned('outputTokens'),
    cacheReadTokens: reader.optionalUnsigned('cacheReadTokens'),
    cacheWriteTokens: reader.optionalUnsigned('cacheWriteTokens'),
    reasoningTokens: reader.optionalUnsigned('reasoningTokens'),
    totalTokens: reader.optionalUnsigned('totalTokens'),
  );

  final int? inputTokens;
  final int? outputTokens;
  final int? cacheReadTokens;
  final int? cacheWriteTokens;
  final int? reasoningTokens;
  final int? totalTokens;

  Map<String, Object?> toJson() => {
    'inputTokens': inputTokens,
    'outputTokens': outputTokens,
    'cacheReadTokens': cacheReadTokens,
    'cacheWriteTokens': cacheWriteTokens,
    'reasoningTokens': reasoningTokens,
    'totalTokens': totalTokens,
  };

  @override
  bool operator ==(Object other) =>
      identical(this, other) ||
      other is UsageCounters &&
          inputTokens == other.inputTokens &&
          outputTokens == other.outputTokens &&
          cacheReadTokens == other.cacheReadTokens &&
          cacheWriteTokens == other.cacheWriteTokens &&
          reasoningTokens == other.reasoningTokens &&
          totalTokens == other.totalTokens;

  @override
  int get hashCode => Object.hash(
    inputTokens,
    outputTokens,
    cacheReadTokens,
    cacheWriteTokens,
    reasoningTokens,
    totalTokens,
  );
}

/// Latencies of one terminal in milliseconds; a missing value was never
/// measured and must not be displayed as zero.
final class TimingObservation {
  const TimingObservation({
    this.ttftMillis,
    this.decodeMillis,
    this.responseMillis,
    this.firstOutputSource = FirstOutputSource.unobserved,
  });

  factory TimingObservation.fromJson(Object? json) {
    final reader = _JsonReader(json);
    final value = _read(reader);
    reader.finish();
    return value;
  }

  static TimingObservation _read(_JsonReader reader) => TimingObservation(
    ttftMillis: reader.optionalUnsigned('ttftMillis'),
    decodeMillis: reader.optionalUnsigned('decodeMillis'),
    responseMillis: reader.optionalUnsigned('responseMillis'),
    firstOutputSource: reader.enumeration(
      'firstOutputSource',
      FirstOutputSource.values,
    ),
  );

  final int? ttftMillis;

  /// Post-first-token generation time; a diagnostic, never a throughput
  /// denominator.
  final int? decodeMillis;

  /// Total response time including the wait for the first token.
  final int? responseMillis;
  final FirstOutputSource firstOutputSource;

  Map<String, Object?> toJson() => {
    'ttftMillis': ttftMillis,
    'decodeMillis': decodeMillis,
    'responseMillis': responseMillis,
    'firstOutputSource': firstOutputSource.name,
  };

  @override
  bool operator ==(Object other) =>
      identical(this, other) ||
      other is TimingObservation &&
          ttftMillis == other.ttftMillis &&
          decodeMillis == other.decodeMillis &&
          responseMillis == other.responseMillis &&
          firstOutputSource == other.firstOutputSource;

  @override
  int get hashCode =>
      Object.hash(ttftMillis, decodeMillis, responseMillis, firstOutputSource);
}

/// Turn and run a terminal belongs to; either part may be unknown.
final class RunCorrelation {
  const RunCorrelation({this.turnId, this.runId});

  factory RunCorrelation.fromJson(Object? json) {
    final reader = _JsonReader(json);
    final value = _read(reader);
    reader.finish();
    return value;
  }

  static RunCorrelation _read(_JsonReader reader) => RunCorrelation(
    turnId: reader.optionalNonBlankString('turnId'),
    runId: reader.optionalNonBlankString('runId'),
  );

  final String? turnId;
  final String? runId;

  Map<String, Object?> toJson() => {'turnId': turnId, 'runId': runId};

  @override
  bool operator ==(Object other) =>
      identical(this, other) ||
      other is RunCorrelation && turnId == other.turnId && runId == other.runId;

  @override
  int get hashCode => Object.hash(turnId, runId);
}

/// Final state of one API attempt or ACP prompt, normalized from any source.
///
/// [recordId] is the physical record identity (Native `inference_id`, ACP
/// `acp:{generation}:{sequence}`). [completedAt] is the original observation
/// time in UTC seconds, not the storage time. Every optional field is unknown
/// rather than defaulted, so a reported zero stays a real zero.
final class TerminalObservation {
  const TerminalObservation({
    required this.recordId,
    required this.unit,
    required this.source,
    required this.outcome,
    required this.completedAt,
    required this.usage,
    required this.timing,
    required this.usageStatus,
    required this.evidence,
    this.purpose,
    this.accountId,
    this.accountName,
    this.configuredModel,
    this.sentModel,
    this.reportedModel,
    this.effort,
    this.requestedServiceTier,
    this.correlation = const RunCorrelation(),
    this.callCount,
    required this.costs,
    this.acpCostScope,
    this.fieldIssues = const [],
  });

  factory TerminalObservation.fromJson(Object? json) {
    final reader = _JsonReader(json);
    final value = _read(reader);
    reader.finish();
    return value;
  }

  static TerminalObservation _read(_JsonReader reader) => TerminalObservation(
    recordId: reader.nonBlankString('recordId'),
    unit: reader.enumeration('unit', ObservationUnit.values),
    source: reader.enumeration('source', StatisticsSource.values),
    outcome: reader.enumeration('outcome', ObservationOutcome.values),
    completedAt: reader.integer('completedAt'),
    purpose: reader.optionalNonBlankString('purpose'),
    accountId: reader.optionalNonBlankString('accountId'),
    accountName: reader.optionalNonBlankString('accountName'),
    configuredModel: reader.optionalNonBlankString('configuredModel'),
    sentModel: reader.optionalNonBlankString('sentModel'),
    reportedModel: reader.optionalNonBlankString('reportedModel'),
    effort: reader.optionalNonBlankString('effort'),
    requestedServiceTier: reader.optionalNonBlankString('requestedServiceTier'),
    correlation: reader.object('correlation', RunCorrelation._read),
    callCount: reader.optionalUnsigned('callCount'),
    usage: reader.object('usage', UsageCounters._read),
    timing: reader.object('timing', TimingObservation._read),
    usageStatus: reader.enumeration('usageStatus', UsageReportStatus.values),
    evidence: reader.enumeration('evidence', StatisticsEvidence.values),
    costs: reader.object('costs', UsageCosts._read),
    acpCostScope: reader.optionalObject(
      'acpCostScope',
      AcpPromptCostScope._read,
    ),
    fieldIssues: reader.optionalObjectList(
      'fieldIssues',
      FieldDiagnostic._read,
    ),
  );

  final String recordId;
  final ObservationUnit unit;
  final StatisticsSource source;
  final ObservationOutcome outcome;

  /// Original observation time in UTC seconds.
  final int completedAt;
  final String? purpose;
  final String? accountId;
  final String? accountName;
  final String? configuredModel;
  final String? sentModel;
  final String? reportedModel;
  final String? effort;
  final String? requestedServiceTier;
  final RunCorrelation correlation;

  /// Verified internal API calls behind an ACP prompt; unknown without a
  /// measurement.
  final int? callCount;
  final UsageCounters usage;
  final TimingObservation timing;
  final UsageReportStatus usageStatus;
  final StatisticsEvidence evidence;

  final UsageCosts costs;
  final AcpPromptCostScope? acpCostScope;
  final List<FieldDiagnostic> fieldIssues;

  Map<String, Object?> toJson() => {
    'recordId': recordId,
    'unit': unit.name,
    'source': source.name,
    'outcome': outcome.name,
    'completedAt': completedAt,
    'purpose': purpose,
    'accountId': accountId,
    'accountName': accountName,
    'configuredModel': configuredModel,
    'sentModel': sentModel,
    'reportedModel': reportedModel,
    'effort': effort,
    'requestedServiceTier': requestedServiceTier,
    'correlation': correlation.toJson(),
    'callCount': callCount,
    'usage': usage.toJson(),
    'timing': timing.toJson(),
    'usageStatus': usageStatus.name,
    'evidence': evidence.name,
    'costs': costs.toJson(),
    'acpCostScope': acpCostScope?.toJson(),
    if (fieldIssues.isNotEmpty)
      'fieldIssues': [for (final issue in fieldIssues) issue.toJson()],
  };

  @override
  bool operator ==(Object other) =>
      identical(this, other) ||
      other is TerminalObservation &&
          recordId == other.recordId &&
          unit == other.unit &&
          source == other.source &&
          outcome == other.outcome &&
          completedAt == other.completedAt &&
          purpose == other.purpose &&
          accountId == other.accountId &&
          accountName == other.accountName &&
          configuredModel == other.configuredModel &&
          sentModel == other.sentModel &&
          reportedModel == other.reportedModel &&
          effort == other.effort &&
          requestedServiceTier == other.requestedServiceTier &&
          correlation == other.correlation &&
          callCount == other.callCount &&
          usage == other.usage &&
          timing == other.timing &&
          usageStatus == other.usageStatus &&
          evidence == other.evidence &&
          costs == other.costs &&
          acpCostScope == other.acpCostScope &&
          listEquals(fieldIssues, other.fieldIssues);

  @override
  int get hashCode => Object.hashAll([
    recordId,
    unit,
    source,
    outcome,
    completedAt,
    purpose,
    accountId,
    accountName,
    configuredModel,
    sentModel,
    reportedModel,
    effort,
    requestedServiceTier,
    correlation,
    callCount,
    usage,
    timing,
    usageStatus,
    evidence,
    costs,
    acpCostScope,
    Object.hashAll(fieldIssues),
  ]);
}

/// Differential rate between two valid cumulative live samples.
final class LiveRate {
  const LiveRate({
    required this.tokensPerSecond,
    required this.intervalTokens,
    required this.intervalMillis,
    required this.evidence,
  });

  factory LiveRate.fromJson(Object? json) {
    final reader = _JsonReader(json);
    final value = _read(reader);
    reader.finish();
    return value;
  }

  static LiveRate _read(_JsonReader reader) => LiveRate(
    tokensPerSecond: reader.real('tokensPerSecond'),
    intervalTokens: reader.unsigned('intervalTokens'),
    intervalMillis: reader.unsigned('intervalMillis'),
    evidence: reader.enumeration('evidence', StatisticsEvidence.values),
  );

  final double tokensPerSecond;
  final int intervalTokens;
  final int intervalMillis;
  final StatisticsEvidence evidence;

  Map<String, Object?> toJson() => {
    'tokensPerSecond': tokensPerSecond,
    'intervalTokens': intervalTokens,
    'intervalMillis': intervalMillis,
    'evidence': evidence.name,
  };

  @override
  bool operator ==(Object other) =>
      identical(this, other) ||
      other is LiveRate &&
          tokensPerSecond == other.tokensPerSecond &&
          intervalTokens == other.intervalTokens &&
          intervalMillis == other.intervalMillis &&
          evidence == other.evidence;

  @override
  int get hashCode =>
      Object.hash(tokensPerSecond, intervalTokens, intervalMillis, evidence);
}

/// Foreground execution currently observed for the agent; auxiliary calls
/// never replace it.
final class ActiveStatistics {
  const ActiveStatistics({
    required this.instanceId,
    required this.runId,
    required this.transportAttempt,
    required this.phase,
    required this.evidence,
    required this.sourceSequence,
    required this.elapsedMs,
    this.liveRate,
    this.contextUsedTokens,
    this.contextSizeTokens,
  });

  factory ActiveStatistics.fromJson(Object? json) {
    final reader = _JsonReader(json);
    final value = _read(reader);
    reader.finish();
    return value;
  }

  static ActiveStatistics _read(_JsonReader reader) => ActiveStatistics(
    instanceId: reader.nonBlankString('instanceId'),
    runId: reader.nonBlankString('runId'),
    transportAttempt: reader.unsigned32('transportAttempt'),
    phase: reader.enumeration('phase', StatisticsPhase.values),
    liveRate: reader.optionalObject('liveRate', LiveRate._read),
    contextUsedTokens: reader.optionalUnsigned('contextUsedTokens'),
    contextSizeTokens: reader.optionalUnsigned('contextSizeTokens'),
    evidence: reader.enumeration('evidence', StatisticsEvidence.values),
    sourceSequence: reader.unsigned('sourceSequence'),
    elapsedMs: reader.unsigned('elapsedMs'),
  );

  final String instanceId;

  /// Request or prompt the live sample belongs to.
  final String runId;
  final int transportAttempt;
  final StatisticsPhase phase;

  /// Rate of the last two valid cumulative samples; `null` until two exist.
  final LiveRate? liveRate;

  /// Current context occupancy; this is not a cumulative token count.
  final int? contextUsedTokens;
  final int? contextSizeTokens;
  final StatisticsEvidence evidence;

  /// Sequence of the source that produced the latest accepted sample.
  final int sourceSequence;

  /// Time since the attempt started, as reported by the source.
  final int elapsedMs;

  Map<String, Object?> toJson() => {
    'instanceId': instanceId,
    'runId': runId,
    'transportAttempt': transportAttempt,
    'phase': phase.name,
    'liveRate': liveRate?.toJson(),
    'contextUsedTokens': contextUsedTokens,
    'contextSizeTokens': contextSizeTokens,
    'evidence': evidence.name,
    'sourceSequence': sourceSequence,
    'elapsedMs': elapsedMs,
  };

  @override
  bool operator ==(Object other) =>
      identical(this, other) ||
      other is ActiveStatistics &&
          instanceId == other.instanceId &&
          runId == other.runId &&
          transportAttempt == other.transportAttempt &&
          phase == other.phase &&
          liveRate == other.liveRate &&
          contextUsedTokens == other.contextUsedTokens &&
          contextSizeTokens == other.contextSizeTokens &&
          evidence == other.evidence &&
          sourceSequence == other.sourceSequence &&
          elapsedMs == other.elapsedMs;

  @override
  int get hashCode => Object.hash(
    instanceId,
    runId,
    transportAttempt,
    phase,
    liveRate,
    contextUsedTokens,
    contextSizeTokens,
    evidence,
    sourceSequence,
    elapsedMs,
  );
}

/// Most recent terminal of the agent; a late measurement may upgrade the same
/// record in place.
final class CompletedStatistics {
  const CompletedStatistics({
    required this.recordId,
    required this.source,
    required this.unit,
    required this.outcome,
    required this.completedAt,
    required this.usage,
    required this.usageStatus,
    required this.evidence,
    this.tokensPerSecond,
    this.ttftMillis,
    this.responseMillis,
  });

  factory CompletedStatistics.fromJson(Object? json) {
    final reader = _JsonReader(json);
    final value = _read(reader);
    reader.finish();
    return value;
  }

  static CompletedStatistics _read(_JsonReader reader) => CompletedStatistics(
    recordId: reader.nonBlankString('recordId'),
    source: reader.enumeration('source', StatisticsSource.values),
    unit: reader.enumeration('unit', ObservationUnit.values),
    outcome: reader.enumeration('outcome', ObservationOutcome.values),
    completedAt: reader.integer('completedAt'),
    tokensPerSecond: reader.optionalReal('tokensPerSecond'),
    ttftMillis: reader.optionalUnsigned('ttftMillis'),
    responseMillis: reader.optionalUnsigned('responseMillis'),
    usage: reader.object('usage', UsageCounters._read),
    usageStatus: reader.enumeration('usageStatus', UsageReportStatus.values),
    evidence: reader.enumeration('evidence', StatisticsEvidence.values),
  );

  final String recordId;
  final StatisticsSource source;
  final ObservationUnit unit;
  final ObservationOutcome outcome;

  /// Original observation time in UTC seconds.
  final int completedAt;

  /// Output throughput over the total response time; `null` when it is not a
  /// valid sample.
  final double? tokensPerSecond;

  /// `null` when the first-token latency was not measured.
  final int? ttftMillis;

  /// `null` when the total response time was not measured.
  final int? responseMillis;
  final UsageCounters usage;
  final UsageReportStatus usageStatus;
  final StatisticsEvidence evidence;

  Map<String, Object?> toJson() => {
    'recordId': recordId,
    'source': source.name,
    'unit': unit.name,
    'outcome': outcome.name,
    'completedAt': completedAt,
    'tokensPerSecond': tokensPerSecond,
    'ttftMillis': ttftMillis,
    'responseMillis': responseMillis,
    'usage': usage.toJson(),
    'usageStatus': usageStatus.name,
    'evidence': evidence.name,
  };

  @override
  bool operator ==(Object other) =>
      identical(this, other) ||
      other is CompletedStatistics &&
          recordId == other.recordId &&
          source == other.source &&
          unit == other.unit &&
          outcome == other.outcome &&
          completedAt == other.completedAt &&
          tokensPerSecond == other.tokensPerSecond &&
          ttftMillis == other.ttftMillis &&
          responseMillis == other.responseMillis &&
          usage == other.usage &&
          usageStatus == other.usageStatus &&
          evidence == other.evidence;

  @override
  int get hashCode => Object.hash(
    recordId,
    source,
    unit,
    outcome,
    completedAt,
    tokensPerSecond,
    ttftMillis,
    responseMillis,
    usage,
    usageStatus,
    evidence,
  );
}

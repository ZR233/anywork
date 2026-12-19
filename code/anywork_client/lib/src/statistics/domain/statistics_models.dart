import 'dart:convert';
import 'dart:collection';

import '../../models/collection_equality.dart';
import '../../models/usage_diagnostics.dart';
import '../agent/domain/agent_statistics_models.dart'
    show
        AgentKey,
        ObservationUnit,
        StatisticsEvidence,
        StatisticsSource,
        UsageCounters;

export '../../models/usage_diagnostics.dart'
    show FirstOutputSource, UsageReportStatus, MetricAvailability;

/// Grouping dimensions for a cost ledger query.
enum UsageCostGroupBy { agent, account, model, purpose, utcDay }

/// Owns its backing storage. Reusing this value never exposes a caller-owned mutable list.
final class StatisticsMaterial<T> extends UnmodifiableListView<T> {
  StatisticsMaterial(Iterable<T> source) : super(List<T>.unmodifiable(source));

  static StatisticsMaterial<T> freeze<T>(Iterable<T> source) =>
      source is StatisticsMaterial<T> ? source : StatisticsMaterial<T>(source);
}

/// Account-scoped model identity for statistics summaries and matching history rows.
/// Display names and sent aliases are not keys.
final class AccountModelKey {
  const AccountModelKey({required this.accountId, required this.modelId});

  final String accountId;
  final String? modelId;

  /// Stable tuple encoding; a missing historical model remains distinct from any known model.
  String get encoded => jsonEncode(<Object?>[accountId, modelId]);

  @override
  bool operator ==(Object other) =>
      identical(this, other) ||
      other is AccountModelKey &&
          accountId == other.accountId &&
          modelId == other.modelId;

  @override
  int get hashCode => Object.hash(accountId, modelId);
}

/// Effort subgroup within one account/model aggregate.
///
/// A null effort is not the explicit string `none`; output throughput is the existing weighted
/// `sum(output tokens) * 1000 / sum(total response milliseconds)` measure.
final class StatisticsEffortSummary {
  const StatisticsEffortSummary({
    required this.effort,
    this.requestedServiceTier,
    required this.sampleCount,
    required this.completionTokens,
    required this.totalTtftMillis,
    required this.ttftSampleCount,
    required this.totalResponseMillis,
    required this.tokensPerSecond,
    required this.averageTtftMillis,
    required this.averageResponseMillis,
  });

  final String? effort;
  final String? requestedServiceTier;
  final int sampleCount;
  final int completionTokens;
  final int totalTtftMillis;
  final int ttftSampleCount;
  final int totalResponseMillis;
  final double tokensPerSecond;
  final double? averageTtftMillis;
  final double averageResponseMillis;

  String get effortKey => jsonEncode(<Object?>[effort]);

  @override
  bool operator ==(Object other) =>
      identical(this, other) ||
      other is StatisticsEffortSummary &&
          effort == other.effort &&
          requestedServiceTier == other.requestedServiceTier &&
          sampleCount == other.sampleCount &&
          completionTokens == other.completionTokens &&
          totalTtftMillis == other.totalTtftMillis &&
          ttftSampleCount == other.ttftSampleCount &&
          totalResponseMillis == other.totalResponseMillis &&
          tokensPerSecond == other.tokensPerSecond &&
          averageTtftMillis == other.averageTtftMillis &&
          averageResponseMillis == other.averageResponseMillis;

  @override
  int get hashCode => Object.hash(
    effort,
    requestedServiceTier,
    sampleCount,
    completionTokens,
    totalTtftMillis,
    ttftSampleCount,
    totalResponseMillis,
    tokensPerSecond,
    averageTtftMillis,
    averageResponseMillis,
  );
}

/// One top-level aggregate keyed by account ID and model ID. Native samples use the
/// configured model; verified AGY measurements use the model reported in the archive.
final class StatisticsSummary {
  StatisticsSummary({
    required this.accountId,
    required this.accountDisplayName,
    required this.modelId,
    required this.sampleCount,
    required this.completionTokens,
    required this.totalTtftMillis,
    required this.ttftSampleCount,
    required this.totalResponseMillis,
    required this.tokensPerSecond,
    required this.averageTtftMillis,
    required this.averageResponseMillis,
    Iterable<StatisticsEffortSummary> effortBreakdowns = const [],
  }) : effortBreakdowns = List.unmodifiable(effortBreakdowns);

  final String accountId;
  final String accountDisplayName;
  final String modelId;
  final int sampleCount;
  final int completionTokens;
  final int totalTtftMillis;
  final int ttftSampleCount;
  final int totalResponseMillis;
  final double tokensPerSecond;
  final double? averageTtftMillis;
  final double averageResponseMillis;
  final List<StatisticsEffortSummary> effortBreakdowns;

  late final AccountModelKey identity = AccountModelKey(
    accountId: accountId,
    modelId: modelId,
  );
  late final String filterKey = identity.encoded;

  @override
  bool operator ==(Object other) =>
      identical(this, other) ||
      other is StatisticsSummary &&
          accountId == other.accountId &&
          accountDisplayName == other.accountDisplayName &&
          modelId == other.modelId &&
          sampleCount == other.sampleCount &&
          completionTokens == other.completionTokens &&
          totalTtftMillis == other.totalTtftMillis &&
          ttftSampleCount == other.ttftSampleCount &&
          totalResponseMillis == other.totalResponseMillis &&
          tokensPerSecond == other.tokensPerSecond &&
          averageTtftMillis == other.averageTtftMillis &&
          averageResponseMillis == other.averageResponseMillis &&
          listEquals(effortBreakdowns, other.effortBreakdowns);

  @override
  int get hashCode => Object.hash(
    accountId,
    accountDisplayName,
    modelId,
    sampleCount,
    completionTokens,
    totalTtftMillis,
    ttftSampleCount,
    totalResponseMillis,
    tokensPerSecond,
    averageTtftMillis,
    averageResponseMillis,
    Object.hashAll(effortBreakdowns),
  );
}

enum StatisticsModelMatchState {
  matched,
  mismatched,
  unreported,
  legacyUnknown,
}

/// Frozen history diagnostics. Unknown configured model IDs remain null and are never repaired
/// from current catalog contents or sent/reported aliases.
final class StatisticsSample {
  StatisticsSample({
    required this.threadId,
    required this.callId,
    this.agent,
    required this.purpose,
    this.source = StatisticsSource.legacyUnknown,
    this.evidence = StatisticsEvidence.unknown,
    this.unit,
    this.callCount,
    this.usage,
    required this.firstOutputSource,
    required this.usageStatus,
    required this.ttftAvailability,
    required this.throughputAvailability,
    required this.completedAt,
    required this.accountId,
    required this.accountDisplayName,
    required this.modelId,
    required this.sentModel,
    required this.reportedModel,
    required this.modelMatchState,
    required this.effort,
    this.requestedServiceTier,
    required this.completionTokens,
    required this.ttftMillis,
    required this.decodeMillis,
    required this.totalResponseMillis,
    required this.tokensPerSecond,
  });

  /// Decodes one row of the HTTP model-performance history.
  factory StatisticsSample.fromJson(
    Map<String, Object?> json,
  ) => StatisticsSample(
    threadId: json['threadId'] as String,
    callId: json['callId'] as String,
    agent: json['agent'] == null ? null : AgentKey.fromJson(json['agent']),
    purpose: json['purpose'] as String?,
    source: StatisticsSource.values.byName(
      json['source'] as String? ?? 'legacyUnknown',
    ),
    evidence: StatisticsEvidence.values.byName(
      json['evidence'] as String? ?? 'unknown',
    ),
    unit: switch (json['unit']) {
      null => null,
      final label => ObservationUnit.values.byName(label as String),
    },
    callCount: json['callCount'] as int?,
    usage: json['usage'] == null ? null : UsageCounters.fromJson(json['usage']),
    firstOutputSource: FirstOutputSource.values.byName(
      json['firstOutputSource'] as String,
    ),
    usageStatus: UsageReportStatus.values.byName(json['usageStatus'] as String),
    ttftAvailability: MetricAvailability.values.byName(
      json['ttftAvailability'] as String,
    ),
    throughputAvailability: MetricAvailability.values.byName(
      json['throughputAvailability'] as String,
    ),
    completedAt: DateTime.fromMillisecondsSinceEpoch(
      (json['completedAt'] as int) * 1000,
    ),
    accountId: json['accountId'] as String,
    accountDisplayName: json['accountDisplayName'] as String,
    modelId: json['modelId'] as String?,
    sentModel: json['sentModel'] as String?,
    reportedModel: json['reportedModel'] as String?,
    modelMatchState: StatisticsModelMatchState.values.byName(
      json['modelMatchState'] as String? ?? 'legacyUnknown',
    ),
    effort: json['effort'] as String?,
    requestedServiceTier: json['requestedServiceTier'] as String?,
    completionTokens: json['completionTokens'] as int?,
    ttftMillis: json['ttftMillis'] as int?,
    decodeMillis: json['decodeMillis'] as int?,
    totalResponseMillis: json['totalResponseMillis'] as int?,
    tokensPerSecond: (json['tokensPerSecond'] as num?)?.toDouble(),
  );

  Map<String, Object?> toJson() => {
    'threadId': threadId,
    'callId': callId,
    if (agent != null) 'agent': agent!.toJson(),
    'purpose': purpose,
    'source': source.name,
    'evidence': evidence.name,
    'unit': unit?.name,
    'callCount': callCount,
    if (usage != null) 'usage': usage!.toJson(),
    'firstOutputSource': firstOutputSource.name,
    'usageStatus': usageStatus.name,
    'ttftAvailability': ttftAvailability.name,
    'throughputAvailability': throughputAvailability.name,
    'completedAt': completedAt.millisecondsSinceEpoch ~/ 1000,
    'accountId': accountId,
    'accountDisplayName': accountDisplayName,
    if (modelId != null) 'modelId': modelId,
    if (sentModel != null) 'sentModel': sentModel,
    if (reportedModel != null) 'reportedModel': reportedModel,
    'modelMatchState': modelMatchState.name,
    if (effort != null) 'effort': effort,
    if (requestedServiceTier != null)
      'requestedServiceTier': requestedServiceTier,
    'completionTokens': completionTokens,
    'ttftMillis': ttftMillis,
    'decodeMillis': decodeMillis,
    'totalResponseMillis': totalResponseMillis,
    'tokensPerSecond': tokensPerSecond,
  };

  final String threadId;
  final String callId;
  final AgentKey? agent;
  final String? purpose;
  final StatisticsSource source;
  final StatisticsEvidence evidence;
  final ObservationUnit? unit;
  final int? callCount;

  /// Verified AGY usage from the call ledger, when detailed counters are available.
  final UsageCounters? usage;

  bool get isAcpTextEstimate => source == StatisticsSource.acpTextEstimate;

  final FirstOutputSource firstOutputSource;
  final UsageReportStatus usageStatus;
  final MetricAvailability ttftAvailability;
  final MetricAvailability throughputAvailability;
  (String, String) get callIdentity => (threadId, callId);
  late final String callKey = jsonEncode(<Object>[threadId, callId]);

  final DateTime completedAt;
  final String accountId;
  final String accountDisplayName;
  final String? modelId;
  final String? sentModel;
  final String? reportedModel;
  final StatisticsModelMatchState modelMatchState;
  final String? effort;
  final String? requestedServiceTier;
  final int? completionTokens;
  final int? ttftMillis;
  final int? decodeMillis;
  final int? totalResponseMillis;
  final double? tokensPerSecond;

  late final AccountModelKey identity = AccountModelKey(
    accountId: accountId,
    modelId:
        modelId ?? (source == StatisticsSource.agYLog ? reportedModel : null),
  );
  late final String filterKey = identity.encoded;
  String get displayModel => modelId ?? sentModel ?? reportedModel ?? '';
  late final String effortKey = jsonEncode(<Object?>[effort]);
  late final String serviceTierKey = jsonEncode(<Object?>[
    requestedServiceTier,
  ]);

  @override
  bool operator ==(Object other) =>
      identical(this, other) ||
      other is StatisticsSample &&
          threadId == other.threadId &&
          callId == other.callId &&
          agent == other.agent &&
          purpose == other.purpose &&
          source == other.source &&
          evidence == other.evidence &&
          unit == other.unit &&
          callCount == other.callCount &&
          usage == other.usage &&
          firstOutputSource == other.firstOutputSource &&
          usageStatus == other.usageStatus &&
          ttftAvailability == other.ttftAvailability &&
          throughputAvailability == other.throughputAvailability &&
          completedAt == other.completedAt &&
          accountId == other.accountId &&
          accountDisplayName == other.accountDisplayName &&
          modelId == other.modelId &&
          sentModel == other.sentModel &&
          reportedModel == other.reportedModel &&
          modelMatchState == other.modelMatchState &&
          effort == other.effort &&
          requestedServiceTier == other.requestedServiceTier &&
          completionTokens == other.completionTokens &&
          ttftMillis == other.ttftMillis &&
          decodeMillis == other.decodeMillis &&
          totalResponseMillis == other.totalResponseMillis &&
          tokensPerSecond == other.tokensPerSecond;

  @override
  int get hashCode => Object.hashAll([
    threadId,
    callId,
    agent,
    purpose,
    source,
    evidence,
    unit,
    callCount,
    usage,
    firstOutputSource,
    usageStatus,
    ttftAvailability,
    throughputAvailability,
    completedAt,
    accountId,
    accountDisplayName,
    modelId,
    sentModel,
    reportedModel,
    modelMatchState,
    effort,
    requestedServiceTier,
    completionTokens,
    ttftMillis,
    decodeMillis,
    totalResponseMillis,
    tokensPerSecond,
  ]);
}

/// Complete, immutable materialized window from one owner publication.
final class StatisticsSnapshot {
  StatisticsSnapshot({
    required this.ownerEpoch,
    required this.feedId,
    required this.publicationRevision,
    required this.summariesRevision,
    required this.historyRevision,
    required Iterable<StatisticsSummary> summaries,
    required Iterable<StatisticsSample> history,
    required this.statisticsPending,
    required this.statisticsGap,
    required this.readFailed,
  }) : summaries = StatisticsMaterial.freeze(summaries),
       history = StatisticsMaterial.freeze(history);

  final String ownerEpoch;
  final String feedId;
  final int publicationRevision;
  final int summariesRevision;
  final int historyRevision;
  final List<StatisticsSummary> summaries;
  final List<StatisticsSample> history;
  final bool statisticsPending;
  final bool statisticsGap;
  final bool readFailed;

  StatisticsSnapshot withPublication(StatisticsFeedIdentity identity) {
    if (identity.ownerEpoch != ownerEpoch ||
        identity.feedId != feedId ||
        identity.summariesRevision != summariesRevision ||
        identity.historyRevision != historyRevision ||
        identity.summaryCount != summaries.length ||
        identity.historyCount != history.length) {
      throw ArgumentError('Publication does not identify the same materials');
    }
    return StatisticsSnapshot(
      ownerEpoch: identity.ownerEpoch,
      feedId: identity.feedId,
      publicationRevision: identity.publicationRevision,
      summariesRevision: identity.summariesRevision,
      historyRevision: identity.historyRevision,
      summaries: summaries,
      history: history,
      statisticsPending: identity.statisticsPending,
      statisticsGap: identity.statisticsGap,
      readFailed: identity.readFailed,
    );
  }

  @override
  bool operator ==(Object other) =>
      identical(this, other) ||
      other is StatisticsSnapshot &&
          ownerEpoch == other.ownerEpoch &&
          feedId == other.feedId &&
          publicationRevision == other.publicationRevision &&
          summariesRevision == other.summariesRevision &&
          historyRevision == other.historyRevision &&
          listEquals(summaries, other.summaries) &&
          listEquals(history, other.history) &&
          statisticsPending == other.statisticsPending &&
          statisticsGap == other.statisticsGap &&
          readFailed == other.readFailed;

  @override
  int get hashCode => Object.hash(
    ownerEpoch,
    feedId,
    publicationRevision,
    summariesRevision,
    historyRevision,
    Object.hashAll(summaries),
    Object.hashAll(history),
    statisticsPending,
    statisticsGap,
    readFailed,
  );
}

/// How one delivered publication may be consumed.
enum StatisticsDelivery {
  /// No predecessor exists in this owner: read the complete bounded material.
  baseline,

  /// Stable-identity updates and removals relative to the base material revisions.
  changes,
}

/// Feed identity and material watermarks are independent version domains.
final class StatisticsFeedIdentity {
  const StatisticsFeedIdentity({
    required this.ownerEpoch,
    required this.feedId,
    required this.deliverySequence,
    required this.publicationRevision,
    required this.summariesRevision,
    required this.historyRevision,
    required this.summaryCount,
    required this.historyCount,
    required this.statisticsPending,
    required this.statisticsGap,
    required this.readFailed,
    this.delivery = StatisticsDelivery.baseline,
    this.baseSummariesRevision = 0,
    this.baseHistoryRevision = 0,
    this.summaryChangeCount = 0,
    this.historyChangeCount = 0,
  });

  final String ownerEpoch;
  final String feedId;
  final int deliverySequence;
  final int publicationRevision;
  final int summariesRevision;
  final int historyRevision;
  final int summaryCount;
  final int historyCount;
  final bool statisticsPending;
  final bool statisticsGap;
  final bool readFailed;

  /// Complete baseline or stable-identity changes relative to the base revisions.
  final StatisticsDelivery delivery;
  final int baseSummariesRevision;
  final int baseHistoryRevision;
  final int summaryChangeCount;
  final int historyChangeCount;
}

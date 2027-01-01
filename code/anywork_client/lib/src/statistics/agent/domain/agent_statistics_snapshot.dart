part of 'agent_statistics_models.dart';

/// Last context occupancy reported by the current agent, including between prompts.
typedef AgentContextStatistics = ({
  BigInt usedTokens,
  BigInt sizeTokens,
  BigInt? previousUsedTokens,
  int observedAt,
});

/// Absolute, latest-value snapshot of one agent's statistics.
///
/// A new subscriber always receives a complete snapshot. Real-time values
/// never take part in the committed totals; admitted-but-uncommitted facts are
/// not included. [revision] is monotonic only inside one [ownerEpoch] of one
/// feed; a cold query may carry revision 0 and is never merged into an
/// observed state.
final class AgentStatisticsSnapshot {
  AgentStatisticsSnapshot({
    required this.agent,
    required this.ownerEpoch,
    required this.revision,
    this.committedRevision = 0,
    required this.updatedAt,
    required this.totals,
    required this.costs,
    required this.health,
    this.active,
    this.context,
    this.lastCompleted,
    this.latestAcpGeneration,
  });

  /// The snapshot of an agent that exists but has no statistics: everything is
  /// unknown and nothing is reported as zero consumption.
  factory AgentStatisticsSnapshot.empty({
    required AgentKey agent,
    required String ownerEpoch,
    required int updatedAt,
  }) => AgentStatisticsSnapshot(
    agent: agent,
    ownerEpoch: ownerEpoch,
    revision: 0,
    updatedAt: updatedAt,
    totals: const AgentUsageTotals(),
    costs: CostSummary.empty,
    health: const StatisticsHealth(),
  );

  factory AgentStatisticsSnapshot.fromJson(Object? json) {
    final reader = _JsonReader(json);
    final value = _read(reader);
    reader.finish();
    return value;
  }

  static AgentStatisticsSnapshot _read(_JsonReader reader) =>
      AgentStatisticsSnapshot(
        agent: reader.object('agent', AgentKey._read),
        ownerEpoch: reader.nonBlankString('ownerEpoch'),
        revision: reader.unsigned('revision'),
        committedRevision: reader.optionalUnsigned('committedRevision') ?? 0,
        updatedAt: reader.integer('updatedAt'),
        active: reader.optionalObject('active', ActiveStatistics._read),
        context: reader.optionalObject(
          'context',
          (context) => (
            usedTokens: context.unsignedDecimal('usedTokens'),
            sizeTokens: context.unsignedDecimal('sizeTokens'),
            previousUsedTokens: context.optionalUnsignedDecimal(
              'previousUsedTokens',
            ),
            observedAt: context.integer('observedAt'),
          ),
        ),
        lastCompleted: reader.optionalObject(
          'lastCompleted',
          CompletedStatistics._read,
        ),
        latestAcpGeneration: reader.optionalObject(
          'latestAcpGeneration',
          CompletedStatistics._read,
        ),
        totals: reader.object('totals', AgentUsageTotals._read),
        costs: reader.object('costs', CostSummary._read),
        health: reader.object('health', StatisticsHealth._read),
      );

  final AgentKey agent;

  /// Identity of the publishing owner; [revision] is only comparable within
  /// one epoch.
  final String ownerEpoch;

  /// Monotonic within [ownerEpoch]; equal revisions carry equal material.
  final int revision;

  /// Durable material revision for this agent.
  final int committedRevision;

  /// Publication time in UTC seconds.
  final int updatedAt;

  final ActiveStatistics? active;
  final AgentContextStatistics? context;
  final CompletedStatistics? lastCompleted;
  final CompletedStatistics? latestAcpGeneration;
  final AgentUsageTotals totals;
  final CostSummary costs;
  final StatisticsHealth health;

  Map<String, Object?> toJson() => {
    'agent': agent.toJson(),
    'ownerEpoch': ownerEpoch,
    'revision': revision,
    'committedRevision': committedRevision,
    'updatedAt': updatedAt,
    'active': active?.toJson(),
    'context': switch (context) {
      final value? => {
        'usedTokens': value.usedTokens.toString(),
        'sizeTokens': value.sizeTokens.toString(),
        'previousUsedTokens': value.previousUsedTokens?.toString(),
        'observedAt': value.observedAt,
      },
      null => null,
    },
    'lastCompleted': lastCompleted?.toJson(),
    'latestAcpGeneration': latestAcpGeneration?.toJson(),
    'totals': totals.toJson(),
    'costs': costs.toJson(),
    'health': health.toJson(),
  };

  @override
  bool operator ==(Object other) =>
      identical(this, other) ||
      other is AgentStatisticsSnapshot &&
          agent == other.agent &&
          ownerEpoch == other.ownerEpoch &&
          revision == other.revision &&
          committedRevision == other.committedRevision &&
          updatedAt == other.updatedAt &&
          active == other.active &&
          context == other.context &&
          lastCompleted == other.lastCompleted &&
          latestAcpGeneration == other.latestAcpGeneration &&
          totals == other.totals &&
          costs == other.costs &&
          health == other.health;

  @override
  int get hashCode => Object.hash(
    agent,
    ownerEpoch,
    revision,
    committedRevision,
    updatedAt,
    active,
    context,
    lastCompleted,
    latestAcpGeneration,
    totals,
    costs,
    health,
  );
}

/// Independent health flags of one agent.
///
/// A lost live sample is not a lost usage source, a pending commit is not a
/// read failure, and a permanent loss is never cleared by a later successful
/// read.
final class StatisticsHealth {
  const StatisticsHealth({
    this.liveGap = false,
    this.statisticsPending = false,
    this.statisticsGap = false,
    this.readFailed = false,
    this.measurementUnavailable = false,
    this.gapsStale = false,
    this.admissionGaps = const [],
  });

  factory StatisticsHealth.fromJson(Object? json) {
    final reader = _JsonReader(json);
    final value = _read(reader);
    reader.finish();
    return value;
  }

  static StatisticsHealth _read(_JsonReader reader) => StatisticsHealth(
    liveGap: reader.boolean('liveGap'),
    statisticsPending: reader.boolean('statisticsPending'),
    statisticsGap: reader.boolean('statisticsGap'),
    readFailed: reader.boolean('readFailed'),
    measurementUnavailable: reader.boolean('measurementUnavailable'),
    gapsStale: reader.optionalBoolean('gapsStale') ?? false,
    admissionGaps: reader.optionalObjectList(
      'admissionGaps',
      AdmissionGapSummary._read,
    ),
  );

  /// Live samples were dropped or lagged; only the live rate baseline was lost.
  final bool liveGap;

  /// Admitted facts are not committed yet, or persisted material is still
  /// being loaded.
  final bool statisticsPending;

  /// Permanent once set: committed totals are known to be incomplete.
  final bool statisticsGap;

  /// Persisted statistics could not be read.
  final bool readFailed;

  /// An optional AGY measurement was unavailable; the text estimate remains.
  final bool measurementUnavailable;

  /// Watermark-synchronized gap read exhausted bounded retries and is refreshing.
  final bool gapsStale;

  /// Bounded persisted admission/writer gap summaries (never includes [liveGap]).
  final List<AdmissionGapSummary> admissionGaps;

  bool get hasAdmissionGap => admissionGaps.isNotEmpty;

  Map<String, Object?> toJson() => {
    'liveGap': liveGap,
    'statisticsPending': statisticsPending,
    'statisticsGap': statisticsGap,
    'readFailed': readFailed,
    'measurementUnavailable': measurementUnavailable,
    if (gapsStale) 'gapsStale': gapsStale,
    if (admissionGaps.isNotEmpty)
      'admissionGaps': [for (final gap in admissionGaps) gap.toJson()],
  };

  @override
  bool operator ==(Object other) =>
      identical(this, other) ||
      other is StatisticsHealth &&
          liveGap == other.liveGap &&
          statisticsPending == other.statisticsPending &&
          statisticsGap == other.statisticsGap &&
          readFailed == other.readFailed &&
          measurementUnavailable == other.measurementUnavailable &&
          gapsStale == other.gapsStale &&
          listEquals(admissionGaps, other.admissionGaps);

  @override
  int get hashCode => Object.hash(
    liveGap,
    statisticsPending,
    statisticsGap,
    readFailed,
    measurementUnavailable,
    gapsStale,
    Object.hashAll(admissionGaps),
  );
}

/// Stable keyset position of one history record.
///
/// History is ordered by [recordedAt] DESC, then [kind] ASC, then [recordId]
/// DESC; the cursor names the last record a caller has seen.
final class HistoryCursor {
  const HistoryCursor({
    required this.recordedAt,
    required this.kind,
    required this.recordId,
  });

  factory HistoryCursor.fromJson(Object? json) {
    final reader = _JsonReader(json);
    final value = _read(reader);
    reader.finish();
    return value;
  }

  static HistoryCursor _read(_JsonReader reader) => HistoryCursor(
    recordedAt: reader.integer('recordedAt'),
    kind: reader.enumeration('kind', StatisticsRecordKind.values),
    recordId: reader.nonBlankString('recordId'),
  );

  /// Storage time in UTC seconds; history is ordered by this, not by
  /// completion time.
  final int recordedAt;
  final StatisticsRecordKind kind;
  final String recordId;

  Map<String, Object?> toJson() => {
    'recordedAt': recordedAt,
    'kind': kind.name,
    'recordId': recordId,
  };

  @override
  bool operator ==(Object other) =>
      identical(this, other) ||
      other is HistoryCursor &&
          recordedAt == other.recordedAt &&
          kind == other.kind &&
          recordId == other.recordId;

  @override
  int get hashCode => Object.hash(recordedAt, kind, recordId);

  @override
  String toString() => 'HistoryCursor($recordedAt, ${kind.label}, $recordId)';
}

/// Keyset-paged history request; no offset is accepted.
final class HistoryQuery {
  /// Page size unless the caller asks for another one.
  static const int defaultLimit = 64;

  /// Largest accepted page size.
  static const int maxLimit = 128;

  /// [limit] must be between 1 and [maxLimit]; an invalid value is a caller
  /// bug and throws an [ArgumentError] before any read starts.
  HistoryQuery({
    this.cursor,
    this.limit = defaultLimit,
    this.missingOnly = false,
    this.field,
  }) {
    if (limit < 1 || limit > maxLimit) {
      throw RangeError.range(limit, 1, maxLimit, 'limit');
    }
  }

  factory HistoryQuery.fromJson(Object? json) {
    final reader = _JsonReader(json);
    final query = _read(reader);
    reader.finish();
    return query;
  }

  static HistoryQuery _read(_JsonReader reader) {
    final limit = reader.unsigned32('limit');
    if (limit < 1 || limit > maxLimit) {
      throw StatisticsFormatException(
        'must be between 1 and $maxLimit',
        path: reader.at('limit'),
      );
    }
    return HistoryQuery(
      cursor: reader.optionalObject('cursor', HistoryCursor._read),
      limit: limit,
      missingOnly: reader.optionalBoolean('missingOnly') ?? false,
      field: reader.optionalEnumeration('field', UsageField.values),
    );
  }

  /// Position after the last returned record; `null` starts at the newest
  /// record.
  final HistoryCursor? cursor;
  final int limit;
  final bool missingOnly;
  final UsageField? field;

  Map<String, Object?> toJson() => {
    'cursor': cursor?.toJson(),
    'limit': limit,
    if (missingOnly) 'missingOnly': missingOnly,
    if (field != null) 'field': field!.name,
  };

  @override
  bool operator ==(Object other) =>
      identical(this, other) ||
      other is HistoryQuery &&
          cursor == other.cursor &&
          limit == other.limit &&
          missingOnly == other.missingOnly &&
          field == other.field;

  @override
  int get hashCode => Object.hash(cursor, limit, missingOnly, field);
}

/// One persisted history record of an agent.
final class AgentStatisticsRecord {
  const AgentStatisticsRecord({
    required this.recordedAt,
    required this.kind,
    required this.observation,
  });

  factory AgentStatisticsRecord.fromJson(Object? json) {
    final reader = _JsonReader(json);
    final value = _read(reader);
    reader.finish();
    return value;
  }

  static AgentStatisticsRecord _read(_JsonReader reader) =>
      AgentStatisticsRecord(
        recordedAt: reader.integer('recordedAt'),
        kind: reader.enumeration('kind', StatisticsRecordKind.values),
        observation: reader.object('observation', TerminalObservation._read),
      );

  /// Storage time in UTC seconds.
  final int recordedAt;
  final StatisticsRecordKind kind;

  /// Normalized terminal; a legacy estimate carries its estimate and
  /// `legacyUnknown` usage.
  final TerminalObservation observation;

  /// The keyset position that follows this record.
  HistoryCursor get cursor => HistoryCursor(
    recordedAt: recordedAt,
    kind: kind,
    recordId: observation.recordId,
  );

  Map<String, Object?> toJson() => {
    'recordedAt': recordedAt,
    'kind': kind.name,
    'observation': observation.toJson(),
  };

  @override
  bool operator ==(Object other) =>
      identical(this, other) ||
      other is AgentStatisticsRecord &&
          recordedAt == other.recordedAt &&
          kind == other.kind &&
          observation == other.observation;

  @override
  int get hashCode => Object.hash(recordedAt, kind, observation);
}

/// One page of agent history, newest first.
///
/// [nextCursor] is the position of the last item; `null` when the history is
/// exhausted. Passing it back to [HistoryQuery] yields the following page
/// without repeating or skipping records.
final class AgentStatisticsPage {
  AgentStatisticsPage({
    required Iterable<AgentStatisticsRecord> items,
    this.nextCursor,
  }) : items = List.unmodifiable(items);

  factory AgentStatisticsPage.fromJson(Object? json) {
    final reader = _JsonReader(json);
    final page = _read(reader);
    reader.finish();
    return page;
  }

  static AgentStatisticsPage _read(_JsonReader reader) {
    final page = AgentStatisticsPage(
      items: reader.objectList('items', AgentStatisticsRecord._read),
      nextCursor: reader.optionalObject('nextCursor', HistoryCursor._read),
    );
    if (page.items.isEmpty) {
      if (page.nextCursor != null) {
        throw StatisticsFormatException(
          'must be null when the page is empty',
          path: reader.at('nextCursor'),
        );
      }
    } else if (page.nextCursor != null &&
        page.nextCursor != page.items.last.cursor) {
      throw StatisticsFormatException(
        'must be the position of the last item or null',
        path: reader.at('nextCursor'),
      );
    }
    return page;
  }

  final List<AgentStatisticsRecord> items;
  final HistoryCursor? nextCursor;

  Map<String, Object?> toJson() => {
    'items': [for (final item in items) item.toJson()],
    'nextCursor': nextCursor?.toJson(),
  };

  @override
  bool operator ==(Object other) =>
      identical(this, other) ||
      other is AgentStatisticsPage &&
          listEquals(items, other.items) &&
          nextCursor == other.nextCursor;

  @override
  int get hashCode => Object.hash(Object.hashAll(items), nextCursor);
}

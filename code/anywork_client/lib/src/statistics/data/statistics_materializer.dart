import '../../models/failure_models.dart' show StudioFailureCode;
import '../domain/statistics_failure.dart';
import '../domain/statistics_models.dart';
import '../statistics_ports.dart';

const _pageSize = 128;
const _maximumSourcePageBytes = 256 * 1024;

/// Complete materialized materials from one immutable owner publication.
final class StatisticsMaterializedMaterials {
  const StatisticsMaterializedMaterials({
    required this.summaries,
    required this.history,
  });

  final List<StatisticsSummary> summaries;
  final List<StatisticsSample> history;
}

/// Reads and validates all changed bounded materials before the repository ACKs a delivery.
final class StatisticsMaterializer {
  static Future<StatisticsMaterializedMaterials> read({
    required StatisticsReadScope scope,
    required StatisticsFeedIdentity publication,
    required StatisticsSnapshot? previous,
    required bool readSummaries,
    required bool readHistory,
  }) async {
    _validateScope(scope, publication);
    final summaries = readSummaries
        ? await _readSummaries(scope, publication)
        : previous?.summaries ?? const <StatisticsSummary>[];
    final history = readHistory
        ? await _readHistory(scope, publication)
        : previous?.history ?? const <StatisticsSample>[];
    return StatisticsMaterializedMaterials(
      summaries: summaries,
      history: history,
    );
  }

  /// Reduces one change publication onto the material the consumer already holds.
  ///
  /// Unchanged groups and rows are never retransmitted: they stay the exact objects of
  /// [previous]. Updates replace an identity in place, removals delete it, and identities that
  /// appear for the first time are appended in delivery order.
  static Future<StatisticsMaterializedMaterials> readChanges({
    required StatisticsReadScope scope,
    required StatisticsFeedIdentity publication,
    required StatisticsSnapshot previous,
  }) async {
    _validateScope(scope, publication);
    final summaries = await _readSummaryChanges(
      scope,
      publication,
      previous.summaries,
    );
    final history = await _readHistoryChanges(
      scope,
      publication,
      previous.history,
    );
    if (summaries.length != publication.summaryCount ||
        history.length != publication.historyCount) {
      throw _protocolFailure(
        'statistics changes did not reduce to the published counts',
      );
    }
    return StatisticsMaterializedMaterials(
      summaries: summaries,
      history: history,
    );
  }

  static Future<List<StatisticsSummary>> _readSummaryChanges(
    StatisticsReadScope scope,
    StatisticsFeedIdentity publication,
    List<StatisticsSummary> previous,
  ) async {
    final updates = <int, StatisticsSummary>{};
    final changed = <String>{};
    final retained = <String, StatisticsSummary>{
      for (final summary in previous) summary.filterKey: summary,
    };
    var offset = 0;
    var lastPosition = -1;
    while (true) {
      final page = await scope.readSummaryChanges(offset, _pageSize);
      _validatePage(
        page,
        publication,
        scope: scope,
        materialRevision: publication.summariesRevision,
        baseMaterialRevision: publication.baseSummariesRevision,
        expectedOffset: offset,
        expectedCount: publication.summaryChangeCount,
      );
      for (final change in page.items) {
        final key = change.identity.encoded;
        if (changed.contains(key)) {
          throw _protocolFailure('statistics summary identity changed twice');
        }
        changed.add(key);
        final summary = change.summary;
        if (summary == null) {
          retained.remove(key);
          continue;
        }
        final position = change.position;
        if (position == null ||
            position <= lastPosition ||
            position >= publication.summaryCount) {
          throw _protocolFailure(
            'statistics summary change position is not an ordered index',
          );
        }
        lastPosition = position;
        updates[position] = summary;
      }
      final next = page.nextOffset;
      if (next == null) break;
      offset = next;
    }
    // The projected order is rebuilt from the delivered positions; rows this projection does
    // not mention keep their relative order without being read again.
    final unchanged = <StatisticsSummary>[
      for (final summary in previous)
        if (!changed.contains(summary.filterKey) &&
            retained.containsKey(summary.filterKey))
          summary,
    ];
    final reduced = <StatisticsSummary>[];
    var cursor = 0;
    for (var index = 0; index < publication.summaryCount; index++) {
      final update = updates[index];
      if (update != null) {
        reduced.add(update);
        continue;
      }
      if (cursor >= unchanged.length) {
        throw _protocolFailure(
          'statistics summary changes did not cover the projected material',
        );
      }
      reduced.add(unchanged[cursor++]);
    }
    if (cursor != unchanged.length) {
      throw _protocolFailure(
        'statistics summary changes left rows outside the projected material',
      );
    }
    return StatisticsMaterial.freeze(reduced);
  }

  static Future<List<StatisticsSample>> _readHistoryChanges(
    StatisticsReadScope scope,
    StatisticsFeedIdentity publication,
    List<StatisticsSample> previous,
  ) async {
    final updates = <int, StatisticsSample>{};
    final changed = <String>{};
    final retained = <String, StatisticsSample>{
      for (final sample in previous) sample.callKey: sample,
    };
    var offset = 0;
    var lastPosition = -1;
    while (true) {
      final page = await scope.readHistoryChanges(offset, _pageSize);
      _validatePage(
        page,
        publication,
        scope: scope,
        materialRevision: publication.historyRevision,
        baseMaterialRevision: publication.baseHistoryRevision,
        expectedOffset: offset,
        expectedCount: publication.historyChangeCount,
      );
      for (final change in page.items) {
        final key = change.callKey;
        if (changed.contains(key)) {
          throw _protocolFailure('statistics history identity changed twice');
        }
        changed.add(key);
        final sample = change.sample;
        if (sample == null) {
          retained.remove(key);
          continue;
        }
        final position = change.position;
        if (position == null ||
            position <= lastPosition ||
            position >= publication.historyCount) {
          throw _protocolFailure(
            'statistics history change position is not an ordered index',
          );
        }
        lastPosition = position;
        updates[position] = sample;
      }
      final next = page.nextOffset;
      if (next == null) break;
      offset = next;
    }
    final unchanged = <StatisticsSample>[
      for (final sample in previous)
        if (!changed.contains(sample.callKey) &&
            retained.containsKey(sample.callKey))
          sample,
    ];
    final reduced = <StatisticsSample>[];
    var cursor = 0;
    for (var index = 0; index < publication.historyCount; index++) {
      final update = updates[index];
      if (update != null) {
        reduced.add(update);
        continue;
      }
      if (cursor >= unchanged.length) {
        throw _protocolFailure(
          'statistics history changes did not cover the projected material',
        );
      }
      reduced.add(unchanged[cursor++]);
    }
    if (cursor != unchanged.length) {
      throw _protocolFailure(
        'statistics history changes left rows outside the projected material',
      );
    }
    return StatisticsMaterial.freeze(reduced);
  }

  static Future<List<StatisticsSummary>> _readSummaries(
    StatisticsReadScope scope,
    StatisticsFeedIdentity publication,
  ) async {
    final summaries = <StatisticsSummary>[];
    var offset = 0;
    while (true) {
      final page = await scope.readSummaries(offset, _pageSize);
      _validatePage(
        page,
        publication,
        scope: scope,
        materialRevision: publication.summariesRevision,
        expectedOffset: offset,
        expectedCount: publication.summaryCount,
      );
      for (var index = 0; index < page.items.length; index++) {
        final item = page.items[index];
        final summaryIndex = offset + index;
        final efforts = await _readEfforts(
          scope,
          publication,
          summaryIndex: summaryIndex,
          expectedCount: item.effortCount,
        );
        summaries.add(
          StatisticsSummary(
            accountId: item.accountId,
            accountDisplayName: item.accountDisplayName,
            modelId: item.modelId,
            sampleCount: item.sampleCount,
            completionTokens: item.completionTokens,
            totalTtftMillis: item.totalTtftMillis,
            ttftSampleCount: item.ttftSampleCount,
            totalResponseMillis: item.totalResponseMillis,
            tokensPerSecond: item.tokensPerSecond,
            averageTtftMillis: item.averageTtftMillis,
            averageResponseMillis: item.averageResponseMillis,
            effortBreakdowns: efforts,
          ),
        );
      }
      final next = page.nextOffset;
      if (next == null) break;
      offset = next;
    }
    return StatisticsMaterial.freeze(summaries);
  }

  static Future<List<StatisticsEffortSummary>> _readEfforts(
    StatisticsReadScope scope,
    StatisticsFeedIdentity publication, {
    required int summaryIndex,
    required int expectedCount,
  }) async {
    final efforts = <StatisticsEffortSummary>[];
    var offset = 0;
    while (true) {
      final page = await scope.readEfforts(summaryIndex, offset, _pageSize);
      _validatePage(
        page,
        publication,
        scope: scope,
        materialRevision: publication.summariesRevision,
        expectedOffset: offset,
        expectedCount: expectedCount,
        expectedSummaryIndex: summaryIndex,
      );
      efforts.addAll(
        page.items.map(
          (item) => StatisticsEffortSummary(
            effort: item.effort,
            requestedServiceTier: item.requestedServiceTier,
            sampleCount: item.sampleCount,
            completionTokens: item.completionTokens,
            totalTtftMillis: item.totalTtftMillis,
            ttftSampleCount: item.ttftSampleCount,
            totalResponseMillis: item.totalResponseMillis,
            tokensPerSecond: item.tokensPerSecond,
            averageTtftMillis: item.averageTtftMillis,
            averageResponseMillis: item.averageResponseMillis,
          ),
        ),
      );
      final next = page.nextOffset;
      if (next == null) break;
      offset = next;
    }
    return List.unmodifiable(efforts);
  }

  static Future<List<StatisticsSample>> _readHistory(
    StatisticsReadScope scope,
    StatisticsFeedIdentity publication,
  ) async {
    final history = <StatisticsSample>[];
    var offset = 0;
    while (true) {
      final page = await scope.readHistory(offset, _pageSize);
      _validatePage(
        page,
        publication,
        scope: scope,
        materialRevision: publication.historyRevision,
        expectedOffset: offset,
        expectedCount: publication.historyCount,
      );
      history.addAll(page.items);
      final next = page.nextOffset;
      if (next == null) break;
      offset = next;
    }
    return StatisticsMaterial.freeze(history);
  }

  static void _validatePage<T>(
    StatisticsPage<T> page,
    StatisticsFeedIdentity publication, {
    required StatisticsReadScope scope,
    required int materialRevision,
    required int expectedOffset,
    required int expectedCount,
    int? expectedSummaryIndex,
    int? baseMaterialRevision,
  }) {
    if (page.items.length > _pageSize ||
        page.sourceBytes < 0 ||
        page.sourceBytes > _maximumSourcePageBytes) {
      throw StatisticsFailure.local(
        category: StatisticsFailureCategory.capacity,
        code: StudioFailureCode.overloaded,
        message: 'Statistics page exceeds its supported capacity',
        retryable: true,
      );
    }
    if (page.ownerEpoch != scope.ownerEpoch ||
        page.ownerEpoch != publication.ownerEpoch ||
        page.feedId != scope.feedId ||
        page.feedId != publication.feedId ||
        page.scopeId != scope.scopeId ||
        page.publicationRevision != scope.publicationRevision ||
        page.publicationRevision != publication.publicationRevision ||
        page.materialRevision != materialRevision ||
        (baseMaterialRevision != null &&
            page.baseMaterialRevision != baseMaterialRevision) ||
        page.summaryIndex != expectedSummaryIndex ||
        page.offset != expectedOffset ||
        page.totalCount != expectedCount) {
      throw _protocolFailure(
        'statistics page identity did not match its scope',
      );
    }
    final pageEnd = expectedOffset + page.items.length;
    final next = page.nextOffset;
    if (pageEnd < expectedCount) {
      if (next == null || next != pageEnd || next <= expectedOffset) {
        throw _protocolFailure(
          'statistics continuation disagreed with total count',
        );
      }
    } else if (pageEnd != expectedCount || next != null) {
      throw _protocolFailure('statistics page end disagreed with total count');
    }
  }

  static void _validateScope(
    StatisticsReadScope scope,
    StatisticsFeedIdentity publication,
  ) {
    if (scope.ownerEpoch != publication.ownerEpoch ||
        scope.feedId != publication.feedId ||
        scope.publicationRevision != publication.publicationRevision ||
        scope.scopeId.isEmpty) {
      throw _protocolFailure(
        'statistics scope identity did not match its publication',
      );
    }
  }

  static StatisticsFailure _protocolFailure(String diagnostic) =>
      StatisticsFailure.local(
        category: StatisticsFailureCategory.protocol,
        code: StudioFailureCode.protocol,
        message: 'Statistics source returned invalid data',
        retryable: false,
        details: {'diagnostic': diagnostic},
      );
}

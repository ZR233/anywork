import 'package:anywork_client/statistics.dart';

import 'statistics_filter_options.dart';

enum StatisticsSection { costs, summaries, history }

typedef StatisticsObservationFilters = ({
  StatisticsSource? source,
  StatisticsEvidence? evidence,
  String? account,
  AgentKey? agent,
});

const emptyObservationFilters = (
  source: null,
  evidence: null,
  account: null,
  agent: null,
);

/// Connection and material health of the current publication.
///
/// Reading it never touches history or summaries, so a status header update
/// cannot rescan performance material.
final class StatisticsStatusProjection {
  const StatisticsStatusProjection({
    required this.connection,
    required this.hasSnapshot,
    required this.statisticsPending,
    required this.statisticsGap,
    required this.readFailed,
  });

  factory StatisticsStatusProjection.from(StatisticsRepositoryState source) {
    final snapshot = source.snapshot;
    return StatisticsStatusProjection(
      connection: source.connection,
      hasSnapshot: snapshot != null,
      statisticsPending: snapshot?.statisticsPending ?? false,
      statisticsGap: snapshot?.statisticsGap ?? false,
      readFailed: snapshot?.readFailed ?? false,
    );
  }

  final StatisticsConnectionState connection;
  final bool hasSnapshot;
  final bool statisticsPending;
  final bool statisticsGap;
  final bool readFailed;

  bool get isRefreshing => switch (connection.phase) {
    StatisticsConnectionPhase.connecting ||
    StatisticsConnectionPhase.reconnecting ||
    StatisticsConnectionPhase.closing => true,
    _ => false,
  };

  bool get showsMaterialStatus => statisticsGap || readFailed;

  @override
  bool operator ==(Object other) =>
      identical(this, other) ||
      other is StatisticsStatusProjection &&
          connection == other.connection &&
          hasSnapshot == other.hasSnapshot &&
          statisticsPending == other.statisticsPending &&
          statisticsGap == other.statisticsGap &&
          readFailed == other.readFailed;

  @override
  int get hashCode => Object.hash(
    connection,
    hasSnapshot,
    statisticsPending,
    statisticsGap,
    readFailed,
  );
}

/// Filter choices of the history partition and the options that back them.
final class StatisticsFiltersProjection {
  const StatisticsFiltersProjection({
    required this.options,
    required this.modelFilter,
    required this.effortFilter,
    required this.serviceTierFilter,
    required this.observationFilters,
    required this.mismatchesOnly,
  });

  final StatisticsFilterOptions options;
  final String? modelFilter;
  final String? effortFilter;
  final String? serviceTierFilter;
  final StatisticsObservationFilters observationFilters;
  final bool mismatchesOnly;

  @override
  bool operator ==(Object other) =>
      identical(this, other) ||
      other is StatisticsFiltersProjection &&
          options == other.options &&
          modelFilter == other.modelFilter &&
          effortFilter == other.effortFilter &&
          serviceTierFilter == other.serviceTierFilter &&
          observationFilters == other.observationFilters &&
          mismatchesOnly == other.mismatchesOnly;

  @override
  int get hashCode => Object.hash(
    options,
    modelFilter,
    effortFilter,
    serviceTierFilter,
    observationFilters,
    mismatchesOnly,
  );
}

/// Performance aggregates of the current page plus the whole material that
/// backs the global metrics. Rows keep the identity of their source summary.
final class StatisticsSummariesProjection {
  const StatisticsSummariesProjection({
    required this.page,
    required this.total,
    required this.showEmptyState,
  });

  static const empty = StatisticsSummariesProjection(
    page: <StatisticsSummary>[],
    total: <StatisticsSummary>[],
    showEmptyState: false,
  );

  final List<StatisticsSummary> page;
  final List<StatisticsSummary> total;
  final bool showEmptyState;

  @override
  bool operator ==(Object other) =>
      identical(this, other) ||
      other is StatisticsSummariesProjection &&
          identical(page, other.page) &&
          identical(total, other.total) &&
          showEmptyState == other.showEmptyState;

  @override
  int get hashCode => Object.hash(
    identityHashCode(page),
    identityHashCode(total),
    showEmptyState,
  );
}

/// Call history of the current page plus the filtered material it came from.
/// Every row keeps the call identity of its source sample.
final class StatisticsHistoryProjection {
  const StatisticsHistoryProjection({
    required this.page,
    required this.filtered,
    required this.sourceCount,
    required this.showEmptyState,
  });

  static const empty = StatisticsHistoryProjection(
    page: <StatisticsSample>[],
    filtered: <StatisticsSample>[],
    sourceCount: 0,
    showEmptyState: false,
  );

  final List<StatisticsSample> page;
  final List<StatisticsSample> filtered;
  final int sourceCount;
  final bool showEmptyState;

  @override
  bool operator ==(Object other) =>
      identical(this, other) ||
      other is StatisticsHistoryProjection &&
          identical(page, other.page) &&
          identical(filtered, other.filtered) &&
          sourceCount == other.sourceCount &&
          showEmptyState == other.showEmptyState;

  @override
  int get hashCode => Object.hash(
    identityHashCode(page),
    identityHashCode(filtered),
    sourceCount,
    showEmptyState,
  );
}

/// Page window of the visible partition.
final class StatisticsPaginationProjection {
  const StatisticsPaginationProjection({
    required this.section,
    required this.itemCount,
    required this.pageIndex,
    required this.pageCount,
  });

  static const pageSize = 50;

  static int pagesFor(int count) =>
      count == 0 ? 1 : (count + pageSize - 1) ~/ pageSize;

  /// Immutable slice of [material] for [pageIndex]; empty beyond the end.
  static List<T> pageOf<T>(List<T> material, int pageIndex) {
    final start = pageIndex * pageSize;
    if (material.isEmpty || start >= material.length) {
      return List<T>.unmodifiable(<T>[]);
    }
    final end = (start + pageSize).clamp(0, material.length);
    return List<T>.unmodifiable(material.sublist(start, end));
  }

  final StatisticsSection section;
  final int itemCount;
  final int pageIndex;
  final int pageCount;

  int get firstItem => itemCount == 0 ? 0 : pageIndex * pageSize + 1;
  int get lastItem => ((pageIndex + 1) * pageSize).clamp(0, itemCount);

  @override
  bool operator ==(Object other) =>
      identical(this, other) ||
      other is StatisticsPaginationProjection &&
          section == other.section &&
          itemCount == other.itemCount &&
          pageIndex == other.pageIndex &&
          pageCount == other.pageCount;

  @override
  int get hashCode => Object.hash(section, itemCount, pageIndex, pageCount);
}

/// Immutable presentation projection. It contains no provider, transport, or
/// mutable domain state; every part is a narrow projection the owner reuses
/// while its source material is unchanged.
final class StatisticsViewState {
  /// Derives every projection from one complete material set. Fixture and
  /// preview hosts use this entry; the owner derives the same projections
  /// incrementally through [StatisticsViewState.projected].
  factory StatisticsViewState({
    required StatisticsRepositoryState repository,
    required String? modelFilter,
    required String? effortFilter,
    String? serviceTierFilter,
    StatisticsObservationFilters observationFilters = emptyObservationFilters,
    required bool mismatchesOnly,
    required Iterable<StatisticsSample> filteredHistory,
    StatisticsSection section = StatisticsSection.costs,
    int summaryPageIndex = 0,
    int historyPageIndex = 0,
  }) {
    final snapshot = repository.snapshot;
    final status = StatisticsStatusProjection.from(repository);
    final filtered = StatisticsMaterial.freeze(filteredHistory);
    final summaries = snapshot?.summaries ?? const <StatisticsSummary>[];
    final summaryIndex = summaryPageIndex.clamp(
      0,
      StatisticsPaginationProjection.pagesFor(summaries.length) - 1,
    );
    final historyIndex = historyPageIndex.clamp(
      0,
      StatisticsPaginationProjection.pagesFor(filtered.length) - 1,
    );
    final isCosts = section == StatisticsSection.costs;
    return StatisticsViewState.projected(
      repository: repository,
      section: section,
      status: status,
      filters: StatisticsFiltersProjection(
        options: isCosts
            ? StatisticsFilterOptions.empty()
            : StatisticsFilterOptions.fromMaterials(
                snapshot?.history ?? const <StatisticsSample>[],
                summaries,
              ),
        modelFilter: modelFilter,
        effortFilter: effortFilter,
        serviceTierFilter: serviceTierFilter,
        observationFilters: observationFilters,
        mismatchesOnly: mismatchesOnly,
      ),
      summaries: isCosts
          ? StatisticsSummariesProjection.empty
          : StatisticsSummariesProjection(
              page: StatisticsPaginationProjection.pageOf(
                summaries,
                summaryIndex,
              ),
              total: summaries,
              showEmptyState: status.hasSnapshot && !status.isRefreshing,
            ),
      history: isCosts
          ? StatisticsHistoryProjection.empty
          : StatisticsHistoryProjection(
              page: StatisticsPaginationProjection.pageOf(
                filtered,
                historyIndex,
              ),
              filtered: filtered,
              sourceCount: snapshot?.history.length ?? 0,
              showEmptyState:
                  status.hasSnapshot &&
                  !((snapshot?.history.isEmpty ?? true) &&
                      (status.statisticsPending ||
                          status.readFailed ||
                          status.statisticsGap ||
                          status.isRefreshing)),
            ),
      pagination: StatisticsPaginationProjection(
        section: section,
        itemCount: switch (section) {
          StatisticsSection.costs => 0,
          StatisticsSection.summaries => summaries.length,
          StatisticsSection.history => filtered.length,
        },
        pageIndex: switch (section) {
          StatisticsSection.costs => 0,
          StatisticsSection.summaries => summaryIndex,
          StatisticsSection.history => historyIndex,
        },
        pageCount: StatisticsPaginationProjection.pagesFor(switch (section) {
          StatisticsSection.costs => 0,
          StatisticsSection.summaries => summaries.length,
          StatisticsSection.history => filtered.length,
        }),
      ),
      summaryPageIndex: summaryIndex,
      historyPageIndex: historyIndex,
    );
  }

  const StatisticsViewState.projected({
    required this.repository,
    required this.section,
    required this.status,
    required this.filters,
    required this.summaries,
    required this.history,
    required this.pagination,
    required this.summaryPageIndex,
    required this.historyPageIndex,
  });

  final StatisticsRepositoryState repository;
  final StatisticsSection section;
  final StatisticsStatusProjection status;
  final StatisticsFiltersProjection filters;
  final StatisticsSummariesProjection summaries;
  final StatisticsHistoryProjection history;
  final StatisticsPaginationProjection pagination;
  final int summaryPageIndex;
  final int historyPageIndex;

  static const pageSize = StatisticsPaginationProjection.pageSize;

  static int pagesFor(int count) =>
      StatisticsPaginationProjection.pagesFor(count);

  StatisticsSnapshot? get snapshot => repository.snapshot;
  StatisticsConnectionState get connection => repository.connection;
  bool get isRefreshing => status.isRefreshing;

  /// What the reader is looking at; a change resets the scroll position.
  /// Every part is compared by identity or by a constant-size value.
  StatisticsWindow get window =>
      (section: section, pageIndex: pagination.pageIndex, filters: filters);

  String? get modelFilter => filters.modelFilter;
  String? get effortFilter => filters.effortFilter;
  String? get serviceTierFilter => filters.serviceTierFilter;
  StatisticsObservationFilters get observationFilters =>
      filters.observationFilters;
  bool get mismatchesOnly => filters.mismatchesOnly;
  List<StatisticsSample> get filteredHistory => history.filtered;
  List<StatisticsSummary> get pageSummaries => summaries.page;
  List<StatisticsSample> get pageHistory => history.page;
  int get itemCount => pagination.itemCount;
  int get pageCount => pagination.pageCount;
  int get pageIndex => pagination.pageIndex;
  int get firstItem => pagination.firstItem;
  int get lastItem => pagination.lastItem;

  @override
  bool operator ==(Object other) =>
      identical(this, other) ||
      other is StatisticsViewState &&
          section == other.section &&
          status == other.status &&
          identical(filters, other.filters) &&
          identical(summaries, other.summaries) &&
          identical(history, other.history) &&
          identical(pagination, other.pagination) &&
          summaryPageIndex == other.summaryPageIndex &&
          historyPageIndex == other.historyPageIndex;

  @override
  int get hashCode => Object.hash(
    section,
    status,
    identityHashCode(filters),
    identityHashCode(summaries),
    identityHashCode(history),
    identityHashCode(pagination),
    summaryPageIndex,
    historyPageIndex,
  );
}

/// The window the reader is looking at; a change resets the scroll position.
typedef StatisticsWindow = ({
  StatisticsSection section,
  int pageIndex,
  StatisticsFiltersProjection filters,
});

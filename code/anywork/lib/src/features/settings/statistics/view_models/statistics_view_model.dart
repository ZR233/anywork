import 'package:anywork_client/statistics.dart';
import 'package:riverpod_annotation/riverpod_annotation.dart';

import '../state/statistics_filter_options.dart';
import '../state/statistics_view_state.dart';
import 'statistics_repository_provider.dart';

part 'statistics_view_model.g.dart';

/// Owns statistics filters and their immutable presentation projection.
@riverpod
class StatisticsViewModel extends _$StatisticsViewModel {
  late StatisticsRepository _repository;
  StatisticsVisibilityLease? _visibleDemand;
  bool _visible = false;
  String? _modelFilter;
  String? _effortFilter;
  String? _serviceTierFilter;
  StatisticsObservationFilters _observationFilters = emptyObservationFilters;
  bool _mismatchesOnly = false;
  StatisticsSection _section = StatisticsSection.costs;
  int _summaryPageIndex = 0;
  int _historyPageIndex = 0;

  // Materials and filters the current projections were derived from. Identity
  // is the reuse key: unchanged material keeps its rows, groups and options,
  // and a status-only publication reuses every performance projection.
  String? _ownerEpoch;
  String? _feedId;
  List<StatisticsSample>? _reconciledHistory;
  List<StatisticsSummary>? _reconciledSummaries;
  List<StatisticsSample>? _filteredMaterial;
  List<StatisticsSample>? _filteredHistory;
  String? _filteredModel;
  String? _filteredEffort;
  String? _filteredServiceTier;
  StatisticsObservationFilters _filteredObservations = emptyObservationFilters;
  bool _filteredMismatches = false;
  List<StatisticsSample>? _optionsHistory;
  List<StatisticsSummary>? _optionsSummaries;
  StatisticsFilterOptions? _options;
  StatisticsStatusProjection? _statusProjection;
  StatisticsPaginationProjection? _paginationProjection;
  StatisticsFiltersProjection? _filtersProjection;
  StatisticsSummariesProjection? _summariesProjection;
  StatisticsHistoryProjection? _historyProjection;
  StatisticsViewState? _previousState;

  @override
  StatisticsViewState build() {
    _repository = ref.watch(statisticsRepositoryProvider);
    final observation = _repository.observe(_repositoryChanged);
    ref.onDispose(() {
      _visibleDemand?.release();
      _visibleDemand = null;
      observation.cancel();
    });
    _reconcileFilters(observation.initialState);
    return _derive(observation.initialState);
  }

  void setVisible(bool visible) {
    if (_visible == visible) return;
    _visible = visible;
    _syncVisibleDemand();
  }

  void selectModel(String? filter) {
    if (_modelFilter == filter) return;
    _modelFilter = filter;
    _historyPageIndex = 0;
    state = _derive(_repository.state);
  }

  void selectEffort(String? filter) {
    if (_effortFilter == filter) return;
    _effortFilter = filter;
    _historyPageIndex = 0;
    state = _derive(_repository.state);
  }

  void setMismatchesOnly(bool value) {
    if (_mismatchesOnly == value) return;
    _mismatchesOnly = value;
    _historyPageIndex = 0;
    state = _derive(_repository.state);
  }

  void selectServiceTier(String? filter) {
    if (_serviceTierFilter == filter) return;
    _serviceTierFilter = filter;
    _historyPageIndex = 0;
    state = _derive(_repository.state);
  }

  void selectObservations(StatisticsObservationFilters filters) {
    if (_observationFilters == filters) return;
    _observationFilters = filters;
    _historyPageIndex = 0;
    state = _derive(_repository.state);
  }

  void refresh() => _repository.refresh();

  void selectSection(StatisticsSection section) {
    if (_section == section) return;
    _section = section;
    _syncVisibleDemand();
    state = _derive(_repository.state);
  }

  void openHistoryForModel(String filterKey) {
    _modelFilter = filterKey;
    _effortFilter = null;
    _serviceTierFilter = null;
    _observationFilters = emptyObservationFilters;
    _mismatchesOnly = false;
    _section = StatisticsSection.history;
    _syncVisibleDemand();
    _historyPageIndex = 0;
    state = _derive(_repository.state);
  }

  void selectPage(int pageIndex) {
    if (_section == StatisticsSection.costs) return;
    final next = pageIndex.clamp(0, state.pageCount - 1);
    if (next == state.pageIndex) return;
    if (_section == StatisticsSection.summaries) {
      _summaryPageIndex = next;
    } else {
      _historyPageIndex = next;
    }
    state = _derive(_repository.state);
  }

  void _repositoryChanged(StatisticsRepositoryState next) {
    if (!ref.mounted) return;
    _reconcileFilters(next);
    state = _derive(next);
  }

  /// The performance repository is demand-driven by its own visible sections.
  /// Costs use the independent ledger port and must not keep the statistics
  /// feed open or scan performance history.
  void _syncVisibleDemand() {
    final shouldObserve = _visible && _section != StatisticsSection.costs;
    if (shouldObserve) {
      _visibleDemand ??= _repository.acquireVisibleDemand();
    } else {
      _visibleDemand?.release();
      _visibleDemand = null;
    }
  }

  void _reconcileFilters(StatisticsRepositoryState source) {
    if (_section == StatisticsSection.costs) return;
    final snapshot = source.snapshot;
    // A filter is removed only after the current owner has published a complete authoritative
    // materialization. Last-good data during opening/partial failure is not proof of deletion.
    if (snapshot == null ||
        source.connection.phase != StatisticsConnectionPhase.ready) {
      return;
    }
    // Only a new material scans history; a status header update never does.
    if (_sameEntries(_reconciledHistory, snapshot.history) &&
        _sameEntries(_reconciledSummaries, snapshot.summaries)) {
      return;
    }
    _reconciledHistory = snapshot.history;
    _reconciledSummaries = snapshot.summaries;
    final modelFilter = _modelFilter;
    if (modelFilter != null &&
        !snapshot.history.any((item) => item.filterKey == modelFilter) &&
        !snapshot.summaries.any((item) => item.filterKey == modelFilter)) {
      _modelFilter = null;
    }
    final effortFilter = _effortFilter;
    if (effortFilter != null &&
        !snapshot.history.any((item) => item.effortKey == effortFilter)) {
      _effortFilter = null;
    }
    final filters = _observationFilters;
    final history = snapshot.history;
    _observationFilters = (
      source: history.any((item) => item.source == filters.source)
          ? filters.source
          : null,
      evidence: history.any((item) => item.evidence == filters.evidence)
          ? filters.evidence
          : null,
      account: history.any((item) => item.accountId == filters.account)
          ? filters.account
          : null,
      agent: history.any((item) => item.agent == filters.agent)
          ? filters.agent
          : null,
    );
    final serviceTierFilter = _serviceTierFilter;
    if (serviceTierFilter != null &&
        !snapshot.history.any(
          (item) => item.serviceTierKey == serviceTierFilter,
        )) {
      _serviceTierFilter = null;
    }
  }

  StatisticsViewState _derive(StatisticsRepositoryState repository) {
    final snapshot = repository.snapshot;
    final status = _resolveStatus(repository);
    if (_section == StatisticsSection.costs) {
      // The costs partition reads its own ledger. Performance material is not
      // scanned, so no row, group or option is derived for it.
      return _reuseState(
        StatisticsViewState.projected(
          repository: repository,
          section: _section,
          status: status,
          filters:
              _filtersProjection ??
              StatisticsFiltersProjection(
                options: StatisticsFilterOptions.empty(),
                modelFilter: _modelFilter,
                effortFilter: _effortFilter,
                serviceTierFilter: _serviceTierFilter,
                observationFilters: _observationFilters,
                mismatchesOnly: _mismatchesOnly,
              ),
          summaries: StatisticsSummariesProjection.empty,
          history: StatisticsHistoryProjection.empty,
          pagination: const StatisticsPaginationProjection(
            section: StatisticsSection.costs,
            itemCount: 0,
            pageIndex: 0,
            pageCount: 1,
          ),
          summaryPageIndex: _summaryPageIndex,
          historyPageIndex: _historyPageIndex,
        ),
      );
    }

    final history = snapshot?.history ?? const <StatisticsSample>[];
    final summaries = snapshot?.summaries ?? const <StatisticsSummary>[];
    final ownerEpoch = snapshot?.ownerEpoch;
    final feedId = snapshot?.feedId;
    final sameOwner = _ownerEpoch == ownerEpoch && _feedId == feedId;
    _ownerEpoch = ownerEpoch;
    _feedId = feedId;

    final filtered = _resolveFilteredHistory(history, sameOwner);
    final options = _resolveOptions(history, summaries);
    final filters = _resolveFiltersProjection(options);

    _summaryPageIndex = _summaryPageIndex.clamp(
      0,
      StatisticsViewState.pagesFor(summaries.length) - 1,
    );
    _historyPageIndex = _historyPageIndex.clamp(
      0,
      StatisticsViewState.pagesFor(filtered.length) - 1,
    );

    final summariesProjection = _resolveSummariesProjection(
      summaries,
      status,
      sameOwner,
    );
    final historyProjection = _resolveHistoryProjection(
      history,
      filtered,
      status,
      sameOwner,
    );
    final itemCount = switch (_section) {
      StatisticsSection.costs => 0,
      StatisticsSection.summaries => summaries.length,
      StatisticsSection.history => filtered.length,
    };
    return _reuseState(
      StatisticsViewState.projected(
        repository: repository,
        section: _section,
        status: status,
        filters: filters,
        summaries: summariesProjection,
        history: historyProjection,
        pagination: _resolvePagination(itemCount),
        summaryPageIndex: _summaryPageIndex,
        historyPageIndex: _historyPageIndex,
      ),
    );
  }

  StatisticsStatusProjection _resolveStatus(StatisticsRepositoryState source) {
    final previous = _statusProjection;
    final next = StatisticsStatusProjection.from(source);
    _statusProjection = previous != null && previous == next ? previous : next;
    return _statusProjection!;
  }

  StatisticsPaginationProjection _resolvePagination(int itemCount) {
    final previous = _paginationProjection;
    final next = StatisticsPaginationProjection(
      section: _section,
      itemCount: itemCount,
      pageIndex: _section == StatisticsSection.summaries
          ? _summaryPageIndex
          : _historyPageIndex,
      pageCount: StatisticsViewState.pagesFor(itemCount),
    );
    _paginationProjection = previous != null && previous == next
        ? previous
        : next;
    return _paginationProjection!;
  }

  List<StatisticsSample> _resolveFilteredHistory(
    List<StatisticsSample> history,
    bool sameOwner,
  ) {
    final previous = _filteredHistory;
    final reuse =
        previous != null &&
        sameOwner &&
        _sameEntries(_filteredMaterial, history) &&
        _filteredModel == _modelFilter &&
        _filteredEffort == _effortFilter &&
        _filteredServiceTier == _serviceTierFilter &&
        _filteredObservations == _observationFilters &&
        _filteredMismatches == _mismatchesOnly;
    if (reuse) return previous;
    final unfiltered =
        _modelFilter == null &&
        _effortFilter == null &&
        _serviceTierFilter == null &&
        _observationFilters == emptyObservationFilters &&
        !_mismatchesOnly;
    final next = unfiltered
        ? StatisticsMaterial.freeze(history)
        : StatisticsMaterial.freeze(
            history.where(
              (item) =>
                  (_modelFilter == null || item.filterKey == _modelFilter) &&
                  (_effortFilter == null || item.effortKey == _effortFilter) &&
                  (_serviceTierFilter == null ||
                      item.serviceTierKey == _serviceTierFilter) &&
                  (_observationFilters.source == null ||
                      item.source == _observationFilters.source) &&
                  (_observationFilters.evidence == null ||
                      item.evidence == _observationFilters.evidence) &&
                  (_observationFilters.account == null ||
                      item.accountId == _observationFilters.account) &&
                  (_observationFilters.agent == null ||
                      item.agent == _observationFilters.agent) &&
                  (!_mismatchesOnly ||
                      item.modelMatchState ==
                          StatisticsModelMatchState.mismatched),
            ),
          );
    // A new owner never inherits the previous owner's derived material.
    _filteredHistory = sameOwner ? _reuseList(previous, next) : next;
    _filteredMaterial = history;
    _filteredModel = _modelFilter;
    _filteredEffort = _effortFilter;
    _filteredServiceTier = _serviceTierFilter;
    _filteredObservations = _observationFilters;
    _filteredMismatches = _mismatchesOnly;
    return _filteredHistory!;
  }

  StatisticsFilterOptions _resolveOptions(
    List<StatisticsSample> history,
    List<StatisticsSummary> summaries,
  ) {
    final previous = _options;
    if (previous != null &&
        _sameEntries(_optionsHistory, history) &&
        _sameEntries(_optionsSummaries, summaries)) {
      return previous;
    }
    final next = StatisticsFilterOptions.fromMaterials(history, summaries);
    _options = previous != null && previous == next ? previous : next;
    _optionsHistory = history;
    _optionsSummaries = summaries;
    return _options!;
  }

  StatisticsFiltersProjection _resolveFiltersProjection(
    StatisticsFilterOptions options,
  ) {
    final previous = _filtersProjection;
    final next = StatisticsFiltersProjection(
      options: options,
      modelFilter: _modelFilter,
      effortFilter: _effortFilter,
      serviceTierFilter: _serviceTierFilter,
      observationFilters: _observationFilters,
      mismatchesOnly: _mismatchesOnly,
    );
    _filtersProjection = previous != null && previous == next ? previous : next;
    return _filtersProjection!;
  }

  StatisticsSummariesProjection _resolveSummariesProjection(
    List<StatisticsSummary> summaries,
    StatisticsStatusProjection status,
    bool sameOwner,
  ) {
    final previous = _summariesProjection;
    final page = StatisticsPaginationProjection.pageOf(
      summaries,
      _summaryPageIndex,
    );
    final next = StatisticsSummariesProjection(
      page: sameOwner ? _reuseList(previous?.page, page) : page,
      total: sameOwner ? _reuseList(previous?.total, summaries) : summaries,
      showEmptyState: status.hasSnapshot && !status.isRefreshing,
    );
    _summariesProjection = previous != null && previous == next
        ? previous
        : next;
    return _summariesProjection!;
  }

  StatisticsHistoryProjection _resolveHistoryProjection(
    List<StatisticsSample> history,
    List<StatisticsSample> filtered,
    StatisticsStatusProjection status,
    bool sameOwner,
  ) {
    final previous = _historyProjection;
    final page = StatisticsPaginationProjection.pageOf(
      filtered,
      _historyPageIndex,
    );
    final next = StatisticsHistoryProjection(
      page: sameOwner ? _reuseList(previous?.page, page) : page,
      filtered: filtered,
      sourceCount: history.length,
      showEmptyState:
          status.hasSnapshot &&
          !(history.isEmpty &&
              (status.statisticsPending ||
                  status.readFailed ||
                  status.statisticsGap ||
                  status.isRefreshing)),
    );
    _historyProjection = previous != null && previous == next ? previous : next;
    return _historyProjection!;
  }

  StatisticsViewState _reuseState(StatisticsViewState next) {
    final previous = _previousState;
    if (previous != null && previous == next) return previous;
    _previousState = next;
    return next;
  }
}

/// Keeps the previous immutable list while both describe the same entries, so
/// one changed row does not replace the lists of unrelated rows or groups.
List<T> _reuseList<T>(List<T>? previous, List<T> next) {
  if (previous == null) return next;
  return _sameEntries(previous, next) ? previous : next;
}

/// Whether both lists hold the same entries in the same order. A publisher
/// that reduces changes onto the previous material hands back a new list of
/// the very same objects; that is not a change and must not be re-derived.
bool _sameEntries<T>(List<T>? left, List<T>? right) {
  if (identical(left, right)) return true;
  if (left == null || right == null) return false;
  if (left.length != right.length) return false;
  for (var index = 0; index < left.length; index++) {
    if (!identical(left[index], right[index]) && left[index] != right[index]) {
      return false;
    }
  }
  return true;
}

import 'dart:async';

import 'package:anywork_client/statistics.dart';
import 'package:anywork_client/statistics_ports.dart';

/// Deterministic in-memory query port for per-agent statistics tests.
/// Live observation tests drive the shared `ObservationClient` directly.
final class FakeAgentStatisticsPort implements AgentStatisticsPort {
  /// Identities the runtime does not know; every read answers NotFound.
  final Set<AgentKey> unknownAgents = {};

  /// Thrown by every one-shot read while set.
  Object? readFailure;

  final Map<AgentKey, AgentStatisticsSnapshot> snapshots = {};
  final Map<AgentKey, CostSummary> costs = {};

  /// Full history per agent in any order; the fake sorts it like the ledger
  /// and slices it strictly after the keyset cursor.
  final Map<AgentKey, List<AgentStatisticsRecord>> history = {};
  final List<({AgentKey agent, HistoryQuery query})> historyQueries = [];
  int snapshotReads = 0;
  int costReads = 0;

  @override
  Future<AgentStatisticsQueryResult<AgentStatisticsSnapshot>> readSnapshot(
    AgentKey agent,
  ) async {
    snapshotReads++;
    final failure = readFailure;
    if (failure != null) throw failure;
    final snapshot = snapshots[agent];
    if (snapshot == null || unknownAgents.contains(agent)) {
      return AgentStatisticsNotFound(agent);
    }
    return AgentStatisticsFound(snapshot);
  }

  @override
  Future<AgentStatisticsQueryResult<CostSummary>> readCost(
    AgentKey agent,
  ) async {
    costReads++;
    final failure = readFailure;
    if (failure != null) throw failure;
    final cost = costs[agent];
    if (cost == null || unknownAgents.contains(agent)) {
      return AgentStatisticsNotFound(agent);
    }
    return AgentStatisticsFound(cost);
  }

  @override
  Future<AgentStatisticsQueryResult<AgentStatisticsPage>> readHistory(
    AgentKey agent,
    HistoryQuery query,
  ) async {
    historyQueries.add((agent: agent, query: query));
    final failure = readFailure;
    if (failure != null) throw failure;
    if (unknownAgents.contains(agent)) return AgentStatisticsNotFound(agent);
    final records = List.of(history[agent] ?? const <AgentStatisticsRecord>[])
      ..sort(compareHistoryRecords);
    final filtered = records.where((record) {
      if (query.field case final field?) {
        return record.observation.fieldIssues.any((i) => i.field == field);
      }
      if (query.missingOnly) {
        return record.observation.fieldIssues.isNotEmpty;
      }
      return true;
    }).toList();
    var start = 0;
    final cursor = query.cursor;
    if (cursor != null) {
      start = filtered.indexWhere((record) => isAfterCursor(record, cursor));
      if (start < 0) start = filtered.length;
    }
    final page = filtered.skip(start).take(query.limit).toList();
    return AgentStatisticsFound(
      AgentStatisticsPage(
        items: page,
        nextCursor: page.length == query.limit ? page.last.cursor : null,
      ),
    );
  }
}

/// Ledger order: `recorded_at` DESC, `kind` ASC, `record_id` DESC.
int compareHistoryRecords(
  AgentStatisticsRecord left,
  AgentStatisticsRecord right,
) {
  var order = right.recordedAt.compareTo(left.recordedAt);
  if (order != 0) return order;
  order = left.kind.index.compareTo(right.kind.index);
  if (order != 0) return order;
  return right.observation.recordId.compareTo(left.observation.recordId);
}

/// Whether [record] sorts strictly after [cursor].
bool isAfterCursor(AgentStatisticsRecord record, HistoryCursor cursor) {
  if (record.recordedAt != cursor.recordedAt) {
    return record.recordedAt < cursor.recordedAt;
  }
  if (record.kind != cursor.kind) return record.kind.index > cursor.kind.index;
  return record.observation.recordId.compareTo(cursor.recordId) < 0;
}

/// Captures every state published to one observer in synchronous order.
final class AgentStateProbe {
  AgentStateProbe(AgentStatisticsRepository repository, this.agent) {
    observation = repository.observe(agent, _onState);
    initial = observation.initialState;
  }

  final AgentKey agent;
  late final AgentStatisticsObservation observation;
  late final AgentStatisticsState initial;
  final List<AgentStatisticsState> states = [];
  final List<
    ({
      bool Function(AgentStatisticsState) match,
      Completer<AgentStatisticsState> done,
    })
  >
  _waiters = [];

  void _onState(AgentStatisticsState state) {
    states.add(state);
    for (final waiter in List.of(_waiters)) {
      if (waiter.match(state)) {
        _waiters.remove(waiter);
        waiter.done.complete(state);
      }
    }
  }

  Future<AgentStatisticsState> waitForPhase(AgentStatisticsPhase phase) =>
      waitFor((state) => state.phase == phase);

  Future<AgentStatisticsState> waitFor(
    bool Function(AgentStatisticsState) match,
  ) {
    for (final state in [initial, ...states]) {
      if (match(state)) return Future.value(state);
    }
    final done = Completer<AgentStatisticsState>();
    _waiters.add((match: match, done: done));
    return done.future;
  }

  void cancel() => observation.cancel();
}

/// A snapshot with every value unknown, except for its identity and revision.
AgentStatisticsSnapshot emptySnapshot(
  AgentKey agent, {
  String ownerEpoch = 'owner-1',
  int revision = 0,
  int updatedAt = 1700000000,
}) => AgentStatisticsSnapshot(
  agent: agent,
  ownerEpoch: ownerEpoch,
  revision: revision,
  updatedAt: updatedAt,
  totals: const AgentUsageTotals(),
  costs: CostSummary.empty,
  health: const StatisticsHealth(),
);

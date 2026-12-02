import 'dart:async';
import 'dart:collection';

import 'package:anywork_client/statistics.dart';
import 'package:anywork_client/statistics_ports.dart';

/// Records every opened feed so a test can push events, script failures and
/// observe close behaviour without a transport.
final class FakeAgentStatisticsPort implements AgentStatisticsPort {
  /// Scripted open answers per agent, consumed in order. An agent without a
  /// plan opens a normal [FakeAgentStatisticsFeed].
  final Map<
    AgentKey,
    Queue<Future<AgentStatisticsQueryResult<AgentStatisticsFeed>> Function()>
  >
  openPlans = {};

  final Map<AgentKey, int> openCalls = {};
  final List<FakeAgentStatisticsFeed> feeds = [];
  final Map<AgentKey, Map<int, Completer<void>>> _openWaiters = {};
  final Map<AgentKey, Map<int, Completer<FakeAgentStatisticsFeed>>>
  _feedWaiters = {};

  /// Identities the runtime does not know; every read answers NotFound.
  final Set<AgentKey> unknownAgents = {};

  /// Thrown by every one-shot read while set.
  Object? readFailure;

  final Map<AgentKey, AgentStatisticsSnapshot> snapshots = {};
  final Map<AgentKey, AgentCostSummary> costs = {};

  /// Full history per agent in any order; the fake sorts it like the ledger
  /// and slices it strictly after the keyset cursor.
  final Map<AgentKey, List<AgentStatisticsRecord>> history = {};
  final List<({AgentKey agent, HistoryQuery query})> historyQueries = [];
  int snapshotReads = 0;
  int costReads = 0;

  int get openCount => openCalls.values.fold(0, (sum, count) => sum + count);

  List<FakeAgentStatisticsFeed> feedsFor(AgentKey agent) => [
    for (final feed in feeds)
      if (feed.agent == agent) feed,
  ];

  /// Resolves once [openFeed] has been called the [ordinal]-th time for
  /// [agent]. The repository starts an attempt in a microtask, so a test
  /// waits here instead of reading [openCalls] right after `observe`.
  Future<void> waitForOpenCall(AgentKey agent, [int ordinal = 1]) {
    if ((openCalls[agent] ?? 0) >= ordinal) return Future<void>.value();
    final waiters = _openWaiters[agent] ??= {};
    return (waiters[ordinal] ??= Completer<void>()).future;
  }

  /// Resolves the [ordinal]-th feed opened for [agent]; see [waitForOpenCall].
  Future<FakeAgentStatisticsFeed> waitForFeed(
    AgentKey agent, [
    int ordinal = 1,
  ]) {
    final opened = feedsFor(agent);
    if (opened.length >= ordinal) return Future.value(opened[ordinal - 1]);
    final waiters = _feedWaiters[agent] ??= {};
    return (waiters[ordinal] ??= Completer<FakeAgentStatisticsFeed>()).future;
  }

  void planNotFound(AgentKey agent) =>
      planOpen(agent, () async => AgentStatisticsNotFound(agent));

  void planOpen(
    AgentKey agent,
    Future<AgentStatisticsQueryResult<AgentStatisticsFeed>> Function() plan,
  ) {
    (openPlans[agent] ??= Queue()).add(plan);
  }

  @override
  Future<AgentStatisticsQueryResult<AgentStatisticsFeed>> openFeed(
    AgentKey agent,
  ) async {
    openCalls[agent] = (openCalls[agent] ?? 0) + 1;
    _releaseOpenWaiters(agent);
    final plan = openPlans[agent];
    if (plan != null && plan.isNotEmpty) return plan.removeFirst()();
    if (unknownAgents.contains(agent)) return AgentStatisticsNotFound(agent);
    final feed = FakeAgentStatisticsFeed(agent);
    feeds.add(feed);
    _releaseFeedWaiters(agent);
    return AgentStatisticsFound(feed);
  }

  void _releaseOpenWaiters(AgentKey agent) {
    final waiters = _openWaiters.remove(agent);
    if (waiters == null) return;
    final reached = openCalls[agent]!;
    for (final ordinal in waiters.keys.toList()) {
      if (ordinal > reached) continue;
      waiters.remove(ordinal)!.complete();
    }
    if (waiters.isNotEmpty) _openWaiters[agent] = waiters;
  }

  void _releaseFeedWaiters(AgentKey agent) {
    final waiters = _feedWaiters.remove(agent);
    if (waiters == null) return;
    final opened = feedsFor(agent);
    for (final ordinal in waiters.keys.toList()) {
      if (ordinal > opened.length) continue;
      waiters.remove(ordinal)!.complete(opened[ordinal - 1]);
    }
    if (waiters.isNotEmpty) _feedWaiters[agent] = waiters;
  }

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
  Future<AgentStatisticsQueryResult<AgentCostSummary>> readCost(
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
    var start = 0;
    final cursor = query.cursor;
    if (cursor != null) {
      start = records.indexWhere((record) => isAfterCursor(record, cursor));
      if (start < 0) start = records.length;
    }
    final page = records.skip(start).take(query.limit).toList();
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

/// One opened feed with manual event injection and close controls.
final class FakeAgentStatisticsFeed implements AgentStatisticsFeed {
  FakeAgentStatisticsFeed(this.agent);

  final AgentKey agent;
  final StreamController<AgentStatisticsEvent> _events =
      StreamController<AgentStatisticsEvent>();

  int requestCloseCalls = 0;
  int closeCalls = 0;

  /// Failures to throw from [close] before the close succeeds.
  int closeFailures = 0;

  /// Holds [close] until released.
  Completer<void>? closeGate;

  /// Completes as soon as [close] is invoked, before any gate or failure.
  final Completer<void> closeStarted = Completer<void>();

  /// Completes once the close succeeded.
  final Completer<void> _closed = Completer<void>();

  bool _closeCompleted = false;

  bool get isClosed => _closeCompleted;

  /// The successful close of this feed.
  Future<void> get closed => _closed.future;

  void emit(AgentStatisticsEvent event) {
    if (_events.isClosed) return;
    _events.add(event);
  }

  void emitSnapshot(AgentStatisticsSnapshot snapshot) =>
      emit(AgentStatisticsSnapshotEvent(snapshot));

  void emitDeleted(AgentKey agent, {int revision = 1}) =>
      emit(AgentStatisticsDeletedEvent(agent: agent, revision: revision));

  void fail(Object error) {
    if (!_events.isClosed) _events.addError(error);
  }

  /// Ends the stream without a deletion notice, like a lost owner.
  void end() {
    if (_events.isClosed) return;
    unawaited(_events.close());
  }

  @override
  Stream<AgentStatisticsEvent> events() => _events.stream;

  @override
  void requestClose() {
    requestCloseCalls++;
    // Mirrors the port contract: the sealed stream ends promptly, the join
    // of close() is what a test gates.
    if (!_events.isClosed) unawaited(_events.close());
  }

  @override
  Future<void> close() async {
    closeCalls++;
    if (!closeStarted.isCompleted) closeStarted.complete();
    final gate = closeGate;
    if (gate != null) await gate.future;
    if (closeFailures > 0) {
      closeFailures--;
      throw StateError('Injected agent feed close failure');
    }
    _closeCompleted = true;
    // Like the bridge handle, closing never depends on a listener: a handle
    // retired before its stream was listened to has nothing to drain, and a
    // controller's done future would otherwise wait forever.
    if (!_events.isClosed) {
      if (_events.hasListener) {
        await _events.close();
      } else {
        unawaited(_events.close());
      }
    }
    if (!_closed.isCompleted) _closed.complete();
  }
}

/// One observer per probe. [waitFor] resolves on the first state that
/// satisfies the predicate, without polling.
final class AgentStateProbe {
  AgentStateProbe(this.repository, AgentKey agent) {
    observation = repository.observe(agent, _onState);
  }

  final AgentStatisticsRepository repository;
  late final AgentStatisticsObservation observation;
  final List<AgentStatisticsState> states = [];
  Completer<AgentStatisticsState>? _waiter;
  bool Function(AgentStatisticsState state)? _predicate;

  AgentKey get agent => observation.agent;

  AgentStatisticsState get initial => observation.initialState;

  AgentStatisticsState get last => states.last;

  void _onState(AgentStatisticsState state) {
    states.add(state);
    final waiter = _waiter;
    if (waiter != null && !waiter.isCompleted && _predicate!(state)) {
      _waiter = null;
      _predicate = null;
      waiter.complete(state);
    }
  }

  /// The newest already-seen matching state, or the next matching one.
  Future<AgentStatisticsState> waitFor(
    bool Function(AgentStatisticsState state) predicate, {
    Duration timeout = const Duration(seconds: 5),
  }) {
    if (states.isNotEmpty && predicate(states.last)) {
      return Future.value(states.last);
    }
    final waiter = Completer<AgentStatisticsState>();
    _waiter = waiter;
    _predicate = predicate;
    return waiter.future.timeout(timeout);
  }

  Future<AgentStatisticsState> waitForPhase(
    AgentStatisticsPhase phase, {
    Duration timeout = const Duration(seconds: 5),
  }) => waitFor((state) => state.phase == phase, timeout: timeout);

  void cancel() => observation.cancel();
}

/// A snapshot with every value unknown, except for its identity and revision.
AgentStatisticsSnapshot emptySnapshot(
  AgentKey agent, {
  String ownerEpoch = 'owner-1',
  int revision = 0,
  int updatedAt = 1700000000,
}) => AgentStatisticsSnapshot.empty(
  agent: agent,
  ownerEpoch: ownerEpoch,
  updatedAt: updatedAt,
).withRevision(revision);

extension on AgentStatisticsSnapshot {
  AgentStatisticsSnapshot withRevision(int value) => AgentStatisticsSnapshot(
    agent: agent,
    ownerEpoch: ownerEpoch,
    revision: value,
    updatedAt: updatedAt,
    active: active,
    lastCompleted: lastCompleted,
    totals: totals,
    cost: cost,
    health: health,
  );
}

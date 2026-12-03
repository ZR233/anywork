import 'dart:async';
import 'dart:math';

import '../../../../lifecycle.dart'
    show AttemptId, ClientCloseBudget, ClientResourceId;
import '../../../lifecycle/close_report.dart';
import '../../../models/failure_models.dart' show StudioFailureCode;
import '../../../observation/latest_value.dart';
import '../../domain/statistics_failure.dart';
import '../agent_statistics_ports.dart';
import '../domain/agent_statistics_models.dart';
import '../domain/agent_statistics_repository.dart';

/// The per-agent statistics read model of one application instance.
///
/// One [_AgentFeed] exists per observed [AgentKey]. All observers of that key
/// borrow its [LatestValue]; the first observer opens the port feed and the
/// last one closes it. A feed attempt binds its resources before its first
/// `await`, so a late open, event or close can only ever settle that attempt.
final class AgentStatisticsRepositoryImpl implements AgentStatisticsRepository {
  AgentStatisticsRepositoryImpl({
    required AgentStatisticsPort port,
    required String owner,
  }) : _port = port,
       _owner = owner;

  final AgentStatisticsPort _port;
  final String _owner;
  final Map<AgentKey, _AgentFeed> _feeds = {};
  final Map<ClientResourceId, UnresolvedResource> _unresolved = {};
  final String _resourceScopeId = _newResourceScopeId();

  int _nextAttemptId = 0;
  bool _closed = false;
  Future<CloseReport>? _closing;

  @override
  AgentStatisticsState? stateOf(AgentKey agent) => _feeds[agent]?.state.value;

  @override
  Future<AgentStatisticsQueryResult<AgentStatisticsSnapshot>> query(
    AgentKey agent,
  ) async {
    _ensureOpen();
    try {
      final result = await _port.readSnapshot(agent);
      return switch (result) {
        AgentStatisticsFound<AgentStatisticsSnapshot>(:final value) =>
          AgentStatisticsFound(_snapshotOf(value, agent)),
        AgentStatisticsNotFound<AgentStatisticsSnapshot>() =>
          AgentStatisticsNotFound(agent),
      };
    } on Object catch (error) {
      throw StatisticsFailure.fromObject(
        error,
        category: StatisticsFailureCategory.connection,
      );
    }
  }

  @override
  Future<AgentStatisticsQueryResult<AgentCostSummary>> queryCost(
    AgentKey agent,
  ) async {
    _ensureOpen();
    try {
      final result = await _port.readCost(agent);
      return switch (result) {
        AgentStatisticsFound<AgentCostSummary>(:final value) =>
          AgentStatisticsFound(value),
        AgentStatisticsNotFound<AgentCostSummary>() => AgentStatisticsNotFound(
          agent,
        ),
      };
    } on Object catch (error) {
      throw StatisticsFailure.fromObject(
        error,
        category: StatisticsFailureCategory.connection,
      );
    }
  }

  @override
  Future<AgentStatisticsQueryResult<AgentStatisticsPage>> queryHistory(
    AgentKey agent,
    HistoryQuery query,
  ) async {
    _ensureOpen();
    try {
      final result = await _port.readHistory(agent, query);
      return switch (result) {
        AgentStatisticsFound<AgentStatisticsPage>(:final value) =>
          AgentStatisticsFound(value),
        AgentStatisticsNotFound<AgentStatisticsPage>() =>
          AgentStatisticsNotFound(agent),
      };
    } on Object catch (error) {
      throw StatisticsFailure.fromObject(
        error,
        category: StatisticsFailureCategory.connection,
      );
    }
  }

  @override
  AgentStatisticsObservation observe(
    AgentKey agent,
    void Function(AgentStatisticsState state) listener,
  ) {
    if (_closed) throw _closedFailure();
    var feed = _feeds[agent];
    if (feed == null) {
      feed = _AgentFeed(this, agent);
      _feeds[agent] = feed;
    }
    // The listener joins before this demand can open a feed or publish a state.
    final watch = feed.state.watchLatest(listener);
    feed.acquire();
    return _Observation(feed, watch.value, watch.observation);
  }

  @override
  void refresh(AgentKey agent) {
    if (_closed) return;
    _feeds[agent]?.refresh();
  }

  @override
  Future<CloseReport> close({ClientCloseBudget? budget}) =>
      _closing ??= _close(budget);

  Future<CloseReport> _close(ClientCloseBudget? budget) async {
    _closed = true;
    final joins = <_CleanupJoin>[];
    for (final feed in List.of(_feeds.values)) {
      joins.addAll(feed.shutdown());
    }
    await _joinBounded(joins, budget);
    return CloseReport(unresolved: _unresolved.values);
  }

  @override
  Future<CloseReport> retryCleanup({ClientCloseBudget? budget}) async {
    final joins = <_CleanupJoin>[];
    for (final feed in List.of(_feeds.values)) {
      final pending = feed.pendingClose;
      if (pending != null) joins.add(_retryClose(feed, pending));
      // A settlement that the close budget stopped waiting for still owns
      // its feed; join it again instead of requesting a second close.
      final current = feed.attempt;
      if (current != null && current.retireRequested) {
        joins.add(
          _CleanupJoin(
            attempt: current,
            future: current.settled.future,
            isDone: () => current.settled.isCompleted,
          ),
        );
      }
    }
    await _joinBounded(joins, budget);
    return CloseReport(unresolved: _unresolved.values);
  }

  void _ensureOpen() {
    if (_closed) throw _closedFailure();
  }

  StatisticsFailure _closedFailure() => StatisticsFailure.local(
    category: StatisticsFailureCategory.closed,
    code: StudioFailureCode.runtimeStopped,
    message: 'Agent statistics repository is closed',
    retryable: false,
  );

  /// A one-shot read must answer the agent it was asked for; a misrouted
  /// snapshot would show another agent's data to this caller.
  AgentStatisticsSnapshot _snapshotOf(
    AgentStatisticsSnapshot snapshot,
    AgentKey agent,
  ) {
    if (snapshot.agent != agent) {
      throw _protocolFailure('snapshot belongs to another agent');
    }
    return snapshot;
  }

  StatisticsFailure _protocolFailure(String diagnostic) =>
      StatisticsFailure.local(
        category: StatisticsFailureCategory.protocol,
        code: StudioFailureCode.protocol,
        message: 'Agent statistics source returned invalid data',
        retryable: false,
        details: {'diagnostic': diagnostic},
      );

  _FeedAttempt _startAttempt(_AgentFeed feed) {
    final attempt = _FeedAttempt(
      id: ++_nextAttemptId,
      resourceId: ClientResourceId(_resourceScopeId, _nextAttemptId),
      feed: feed,
    );
    feed.attempt = attempt;
    unawaited(Future<void>.microtask(() => _runAttempt(feed, attempt)));
    return attempt;
  }

  bool _mustRetire(_AgentFeed feed, _FeedAttempt attempt) =>
      _closed ||
      attempt.retireRequested ||
      feed.observers == 0 ||
      !identical(feed.attempt, attempt);

  Future<void> _runAttempt(_AgentFeed feed, _FeedAttempt attempt) async {
    try {
      if (_mustRetire(feed, attempt)) return;
      final opened = await _port.openFeed(feed.agent);
      switch (opened) {
        case AgentStatisticsFound<AgentStatisticsFeed>(:final value):
          attempt.portFeed = value;
        case AgentStatisticsNotFound<AgentStatisticsFeed>():
          attempt.notFound = true;
          return;
      }
      // A handle that arrived after retirement is closed by the settlement.
      if (_mustRetire(feed, attempt)) return;
      await for (final event in attempt.portFeed!.events()) {
        if (_mustRetire(feed, attempt)) return;
        switch (event) {
          case AgentStatisticsSnapshotEvent(:final snapshot):
            _onSnapshot(feed, attempt, snapshot);
          case AgentStatisticsDeletedEvent(:final agent):
            // Another agent's deletion is a misrouted event and never ends
            // this feed.
            if (agent == feed.agent) {
              attempt.deleted = true;
              // Seal before publishing: leaving the loop cancels the
              // subscription asynchronously, and the terminal state must not
              // be visible while the port stream is still open. The joined
              // close follows in the settlement.
              _requestClose(attempt);
              feed.publish(
                AgentStatisticsState(
                  agent: feed.agent,
                  phase: AgentStatisticsPhase.deleted,
                ),
              );
              return;
            }
        }
      }
      if (!_mustRetire(feed, attempt)) {
        attempt.failure = StatisticsFailure.local(
          category: StatisticsFailureCategory.closed,
          code: StudioFailureCode.runtimeStopped,
          message: 'Agent statistics feed ended without a deletion notice',
          retryable: true,
        );
      }
    } on Object catch (error) {
      attempt.failure = StatisticsFailure.fromObject(
        error,
        category: attempt.portFeed == null
            ? StatisticsFailureCategory.connection
            : StatisticsFailureCategory.stream,
      );
    } finally {
      await _settle(feed, attempt);
    }
  }

  /// Latest-value admission inside one feed.
  ///
  /// The first snapshot is the complete baseline and replaces any value kept
  /// from a previous feed, even when its revision is lower: a new owner epoch
  /// (or a re-created slot) starts a new revision domain. After the baseline
  /// the owner is fixed, so an event of another epoch is a late event of the
  /// previous owner, and a repeated or lower revision is stale inside the
  /// current domain. Neither is ever published.
  void _onSnapshot(
    _AgentFeed feed,
    _FeedAttempt attempt,
    AgentStatisticsSnapshot snapshot,
  ) {
    if (snapshot.agent != feed.agent) return;
    final current = feed.state.value.snapshot;
    if (!attempt.baselineSeen) {
      attempt.baselineSeen = true;
      attempt.ownerEpoch = snapshot.ownerEpoch;
    } else {
      if (snapshot.ownerEpoch != attempt.ownerEpoch) return;
      if (current != null && snapshot.revision <= current.revision) return;
    }
    feed.publish(
      AgentStatisticsState(
        agent: feed.agent,
        phase: AgentStatisticsPhase.ready,
        snapshot: snapshot,
      ),
    );
  }

  /// Closes the port feed of [attempt] exactly once, then publishes the
  /// terminal state that the requesters have not already published.
  Future<void> _settle(_AgentFeed feed, _FeedAttempt attempt) async {
    try {
      StatisticsFailure? closeFailure;
      final portFeed = attempt.portFeed;
      if (portFeed != null) {
        _requestClose(attempt);
        try {
          await portFeed.close();
          attempt.portFeed = null;
        } on Object catch (error) {
          closeFailure = StatisticsFailure.fromObject(
            error,
            category: StatisticsFailureCategory.cleanup,
          );
        }
      }
      attempt.closeFailure = closeFailure;
      if (closeFailure != null) {
        // The owner stays registered; no replacement may open before this
        // exact feed has closed.
        feed.pendingClose = attempt;
        _retainUnresolved(feed, attempt, closeFailure);
      }
      if (!identical(feed.attempt, attempt)) return;
      feed.attempt = null;
      if (closeFailure == null) _unresolved.remove(attempt.resourceId);
      _publishTerminal(feed, attempt, closeFailure);
      if (closeFailure != null) return;
      if (feed.observers > 0 && feed.rebuildRequested) {
        feed.rebuildRequested = false;
        feed.start();
      } else if (feed.observers == 0 && !_closed) {
        _forget(feed);
      }
    } on Object catch (error) {
      // A settlement bug must not leave a join hanging until the close budget.
      final failure = StatisticsFailure.fromObject(
        error,
        category: StatisticsFailureCategory.cleanup,
      );
      attempt.closeFailure = failure;
      feed.pendingClose = attempt;
      _retainUnresolved(feed, attempt, failure);
      feed.publish(
        AgentStatisticsState(
          agent: feed.agent,
          phase: AgentStatisticsPhase.failed,
          snapshot: feed.state.value.snapshot,
          failure: failure,
        ),
      );
    } finally {
      attempt.settled.complete();
    }
  }

  void _publishTerminal(
    _AgentFeed feed,
    _FeedAttempt attempt,
    StatisticsFailure? closeFailure,
  ) {
    final snapshot = feed.state.value.snapshot;
    if (closeFailure != null) {
      feed.publish(
        AgentStatisticsState(
          agent: feed.agent,
          phase: AgentStatisticsPhase.failed,
          snapshot: snapshot,
          failure: closeFailure,
        ),
      );
    } else if (_closed) {
      feed.publish(
        AgentStatisticsState(
          agent: feed.agent,
          phase: AgentStatisticsPhase.closed,
          snapshot: snapshot,
        ),
      );
    } else if (attempt.retireRequested) {
      // The observer that requested the retirement already published
      // closing/reconnecting and keeps the last snapshot on screen.
      return;
    } else if (attempt.notFound) {
      feed.publish(
        AgentStatisticsState(
          agent: feed.agent,
          phase: AgentStatisticsPhase.notFound,
        ),
      );
    } else if (attempt.deleted) {
      feed.publish(
        AgentStatisticsState(
          agent: feed.agent,
          phase: AgentStatisticsPhase.deleted,
        ),
      );
    } else {
      feed.publish(
        AgentStatisticsState(
          agent: feed.agent,
          phase: AgentStatisticsPhase.failed,
          snapshot: snapshot,
          failure:
              attempt.failure ??
              StatisticsFailure.local(
                category: StatisticsFailureCategory.unexpected,
                code: StudioFailureCode.internal,
                message: 'Agent statistics feed attempt failed',
                retryable: true,
              ),
        ),
      );
    }
  }

  void _retire(_AgentFeed feed, _FeedAttempt attempt) {
    attempt.retireRequested = true;
    _requestClose(attempt);
  }

  void _requestClose(_FeedAttempt attempt) {
    if (attempt.closeRequested) return;
    attempt.closeRequested = true;
    try {
      attempt.portFeed?.requestClose();
    } on Object {
      // The joined close below reports the real failure. A seal that throws
      // must not break the observer's synchronous cancel().
    }
  }

  /// Retries the close of [attempt] itself. Concurrent callers join one retry.
  _CleanupJoin _retryClose(_AgentFeed feed, _FeedAttempt attempt) {
    final existing = attempt.retryJoin;
    if (existing != null) return existing;
    final completer = Completer<void>();
    final join = attempt.retryJoin = _CleanupJoin(
      attempt: attempt,
      future: completer.future,
      isDone: () => completer.isCompleted,
    );
    unawaited(() async {
      try {
        await attempt.portFeed!.close();
        attempt.portFeed = null;
        attempt.closeFailure = null;
        if (identical(feed.pendingClose, attempt)) feed.pendingClose = null;
        _unresolved.remove(attempt.resourceId);
        if (_closed) {
          feed.publish(
            AgentStatisticsState(
              agent: feed.agent,
              phase: AgentStatisticsPhase.closed,
              snapshot: feed.state.value.snapshot,
            ),
          );
        } else if (feed.observers == 0) {
          _forget(feed);
        } else {
          feed.ensureOpen();
        }
      } on Object catch (error) {
        final failure = StatisticsFailure.fromObject(
          error,
          category: StatisticsFailureCategory.cleanup,
        );
        attempt.closeFailure = failure;
        _retainUnresolved(feed, attempt, failure);
        feed.publish(
          AgentStatisticsState(
            agent: feed.agent,
            phase: AgentStatisticsPhase.failed,
            snapshot: feed.state.value.snapshot,
            failure: failure,
          ),
        );
      } finally {
        attempt.retryJoin = null;
        completer.complete();
      }
    }());
    return join;
  }

  void _retainUnresolved(
    _AgentFeed feed,
    _FeedAttempt attempt,
    StatisticsFailure failure,
  ) {
    _unresolved[attempt.resourceId] = UnresolvedResource(
      resourceId: attempt.resourceId,
      owner: _ownerLabel(attempt),
      attemptId: AttemptId(attempt.id),
      reason: failure,
    );
  }

  String _ownerLabel(_FeedAttempt attempt) =>
      'agent-statistics-feed:$_owner:${attempt.feed.agent.encoded}:${attempt.id}';

  void _forget(_AgentFeed feed) {
    if (identical(_feeds[feed.agent], feed)) _feeds.remove(feed.agent);
  }

  Future<void> _joinBounded(
    List<_CleanupJoin> joins,
    ClientCloseBudget? budget,
  ) async {
    if (joins.isEmpty) return;
    final joined = Future.wait<void>([for (final join in joins) join.future]);
    StatisticsFailure? expired;
    try {
      if (budget == null) {
        await joined;
      } else {
        await joined.timeout(budget.remaining);
      }
    } on TimeoutException {
      expired = StatisticsFailure.local(
        category: StatisticsFailureCategory.cleanup,
        code: StudioFailureCode.unavailable,
        message: 'Agent statistics feed cleanup timed out',
        retryable: true,
      );
    } on Object {
      // Each attempt retains its own failure; nothing else is pending here.
    }
    if (expired == null) return;
    for (final join in joins.where((join) => !join.isDone())) {
      final attempt = join.attempt;
      _unresolved[attempt.resourceId] = UnresolvedResource(
        resourceId: attempt.resourceId,
        owner: _ownerLabel(attempt),
        attemptId: AttemptId(attempt.id),
        reason: expired,
      );
    }
  }
}

/// One shared feed per [AgentKey]: the observers' reference count, the current
/// attempt and the owner of a close that has not succeeded yet.
final class _AgentFeed {
  _AgentFeed(this._repository, this.agent)
    : state = LatestValue<AgentStatisticsState>(
        AgentStatisticsState(
          agent: agent,
          phase: AgentStatisticsPhase.connecting,
        ),
      );

  final AgentStatisticsRepositoryImpl _repository;
  final AgentKey agent;
  final LatestValue<AgentStatisticsState> state;

  int _observers = 0;
  _FeedAttempt? attempt;

  /// An attempt whose port close failed; it keeps the key until the retry
  /// succeeds so that no replacement feed can bypass it.
  _FeedAttempt? pendingClose;
  bool rebuildRequested = false;

  int get observers => _observers;

  void acquire() {
    _observers++;
    ensureOpen();
  }

  void release() {
    if (_observers == 0) return;
    _observers--;
    if (_observers > 0) return;
    rebuildRequested = false;
    final current = attempt;
    if (current != null) {
      publish(
        AgentStatisticsState(
          agent: agent,
          phase: AgentStatisticsPhase.closing,
          snapshot: state.value.snapshot,
        ),
      );
      _repository._retire(this, current);
    } else if (pendingClose == null) {
      _repository._forget(this);
    }
  }

  /// Opens a feed for the current demand, waiting for a failed close of the
  /// previous feed or the settlement of a retiring attempt when necessary.
  void ensureOpen() {
    if (_repository._closed || _observers == 0) return;
    final pending = pendingClose;
    if (pending != null) {
      _repository._retryClose(this, pending);
      return;
    }
    final current = attempt;
    if (current != null) {
      if (current.retireRequested) rebuildRequested = true;
      return;
    }
    start();
  }

  void refresh() {
    if (_repository._closed || _observers == 0) return;
    final current = attempt;
    if (current == null) {
      ensureOpen();
      return;
    }
    if (current.retireRequested) return;
    rebuildRequested = true;
    publish(
      AgentStatisticsState(
        agent: agent,
        phase: state.value.snapshot == null
            ? AgentStatisticsPhase.connecting
            : AgentStatisticsPhase.reconnecting,
        snapshot: state.value.snapshot,
      ),
    );
    _repository._retire(this, current);
  }

  void start() {
    _repository._startAttempt(this);
    publish(
      AgentStatisticsState(
        agent: agent,
        phase: state.value.snapshot == null
            ? AgentStatisticsPhase.connecting
            : AgentStatisticsPhase.reconnecting,
        snapshot: state.value.snapshot,
      ),
    );
  }

  /// Seals every demand for repository shutdown and returns the joins.
  List<_CleanupJoin> shutdown() {
    rebuildRequested = false;
    final joins = <_CleanupJoin>[];
    final current = attempt;
    if (current != null) {
      publish(
        AgentStatisticsState(
          agent: agent,
          phase: AgentStatisticsPhase.closing,
          snapshot: state.value.snapshot,
        ),
      );
      _repository._retire(this, current);
      joins.add(
        _CleanupJoin(
          attempt: current,
          future: current.settled.future,
          isDone: () => current.settled.isCompleted,
        ),
      );
    }
    final pending = pendingClose;
    if (pending != null) joins.add(_repository._retryClose(this, pending));
    return joins;
  }

  void publish(AgentStatisticsState next) {
    if (next != state.value) state.publish(next);
  }
}

final class _FeedAttempt {
  _FeedAttempt({
    required this.id,
    required this.resourceId,
    required this.feed,
  });

  final int id;
  final ClientResourceId resourceId;
  final _AgentFeed feed;
  final Completer<void> settled = Completer<void>();

  AgentStatisticsFeed? portFeed;
  _CleanupJoin? retryJoin;
  String? ownerEpoch;
  StatisticsFailure? failure;
  StatisticsFailure? closeFailure;
  bool closeRequested = false;
  bool retireRequested = false;
  bool baselineSeen = false;
  bool notFound = false;
  bool deleted = false;
}

final class _CleanupJoin {
  const _CleanupJoin({
    required this.attempt,
    required this.future,
    required bool Function() isDone,
  }) : _isDone = isDone;

  final _FeedAttempt attempt;
  final Future<void> future;
  final bool Function() _isDone;

  bool isDone() => _isDone();
}

final class _Observation implements AgentStatisticsObservation {
  _Observation(this._feed, this.initialState, this._observation);

  final _AgentFeed _feed;
  final Observation _observation;
  bool _cancelled = false;

  @override
  AgentKey get agent => _feed.agent;

  @override
  final AgentStatisticsState initialState;

  @override
  bool get isCancelled => _cancelled;

  @override
  bool get isPaused => _observation.isPaused;

  @override
  void pause() => _observation.pause();

  @override
  void resume() => _observation.resume();

  @override
  void cancel() {
    if (_cancelled) return;
    _cancelled = true;
    _observation.cancel();
    _feed.release();
  }
}

String _newResourceScopeId() {
  final random = Random.secure();
  final nonce = List.generate(
    16,
    (_) => random.nextInt(256).toRadixString(16).padLeft(2, '0'),
  ).join();
  return 'agent-statistics-feed-$nonce';
}

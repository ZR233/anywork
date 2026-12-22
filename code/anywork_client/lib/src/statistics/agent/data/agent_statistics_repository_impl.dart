import 'dart:async';

import '../../../../lifecycle.dart' show ClientCloseBudget, Observation;
import '../../../lifecycle/close_report.dart';
import '../../../models/failure_models.dart'
    show StudioFailure, StudioFailureCode;
import '../../../observation/observation_client.dart';
import '../../../observation/observation_state.dart';
import '../../domain/statistics_failure.dart';
import '../agent_statistics_ports.dart';
import '../domain/agent_statistics_models.dart';
import '../domain/agent_statistics_repository.dart';

/// Maps an [ObservationState] from the shared [ObservationClient] to the
/// per-agent statistics presentation state without maintaining a second feed
/// lifecycle or mutating source values.
AgentStatisticsState agentStatisticsStateFromObservation(
  AgentKey agent,
  ObservationState<AgentStatisticsSnapshot> state,
) {
  final snapshot = state.value?.agent == agent ? state.value : null;
  final error = state.error;
  final isNotFound =
      error is StudioFailure && error.code == StudioFailureCode.notFound;
  return switch (state.phase) {
    ObservationPhase.connecting => AgentStatisticsState(
      agent: agent,
      phase: AgentStatisticsPhase.connecting,
      snapshot: snapshot,
    ),
    ObservationPhase.reconnecting => AgentStatisticsState(
      agent: agent,
      phase: AgentStatisticsPhase.reconnecting,
      snapshot: snapshot,
    ),
    ObservationPhase.ready => AgentStatisticsState(
      agent: agent,
      phase: AgentStatisticsPhase.ready,
      snapshot: snapshot,
    ),
    ObservationPhase.deleted => AgentStatisticsState(
      agent: agent,
      phase: AgentStatisticsPhase.deleted,
    ),
    ObservationPhase.closed => AgentStatisticsState(
      agent: agent,
      phase: AgentStatisticsPhase.closed,
      snapshot: snapshot,
    ),
    ObservationPhase.failed when isNotFound => AgentStatisticsState(
      agent: agent,
      phase: AgentStatisticsPhase.notFound,
    ),
    ObservationPhase.failed => AgentStatisticsState(
      agent: agent,
      phase: AgentStatisticsPhase.failed,
      snapshot: snapshot,
      failure: error == null
          ? null
          : StatisticsFailure.fromObject(
              error,
              category: StatisticsFailureCategory.stream,
            ),
    ),
  };
}

/// Per-agent statistics read model of one application instance.
///
/// Queries delegate directly to [AgentStatisticsPort]. Live observations
/// delegate to the single shared [ObservationClient] / [ObservationRegistry]
/// (zero private feed lifecycle or duplicate native handles).
final class AgentStatisticsRepositoryImpl implements AgentStatisticsRepository {
  AgentStatisticsRepositoryImpl({
    required AgentStatisticsPort port,
    required String owner,
    ObservationClient? observations,
  }) : _port = port,
       _observations = observations;

  final AgentStatisticsPort _port;
  final ObservationClient? _observations;
  final Map<AgentKey, AgentStatisticsState> _lastStates = {};
  final Map<AgentKey, int> _activeCounts = {};
  bool _closed = false;

  @override
  AgentStatisticsState? stateOf(AgentKey agent) =>
      (_activeCounts[agent] ?? 0) > 0 ? _lastStates[agent] : null;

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
  Future<AgentStatisticsQueryResult<CostSummary>> queryCost(
    AgentKey agent,
  ) async {
    _ensureOpen();
    try {
      final result = await _port.readCost(agent);
      return switch (result) {
        AgentStatisticsFound<CostSummary>(:final value) => AgentStatisticsFound(
          value,
        ),
        AgentStatisticsNotFound<CostSummary>() => AgentStatisticsNotFound(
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
    _ensureOpen();
    final observations = _observations;
    if (observations == null) {
      throw StatisticsFailure.local(
        category: StatisticsFailureCategory.closed,
        code: StudioFailureCode.unavailable,
        message: 'ObservationClient is not configured for agent statistics',
        retryable: false,
      );
    }
    final lease = observations.observe<AgentStatisticsSnapshot>(agent);
    _activeCounts[agent] = (_activeCounts[agent] ?? 0) + 1;
    final watch = lease.state.watchLatest((next) {
      final mapped = agentStatisticsStateFromObservation(agent, next);
      _lastStates[agent] = mapped;
      listener(mapped);
    });
    final initial = agentStatisticsStateFromObservation(agent, watch.value);
    _lastStates[agent] = initial;
    return _DelegatedObservation(
      agent: agent,
      initialState: initial,
      observation: watch.observation,
      lease: lease,
      onCancel: () {
        final remaining = (_activeCounts[agent] ?? 1) - 1;
        if (remaining <= 0) {
          _activeCounts.remove(agent);
          _lastStates.remove(agent);
        } else {
          _activeCounts[agent] = remaining;
        }
      },
    );
  }

  @override
  void refresh(AgentKey agent) {
    if (_closed) return;
    _observations?.retry<AgentStatisticsSnapshot>(agent);
  }

  @override
  Future<CloseReport> close({ClientCloseBudget? budget}) async {
    _closed = true;
    _activeCounts.clear();
    _lastStates.clear();
    return CloseReport();
  }

  @override
  Future<CloseReport> retryCleanup({ClientCloseBudget? budget}) async =>
      CloseReport();

  void _ensureOpen() {
    if (_closed) {
      throw StatisticsFailure.local(
        category: StatisticsFailureCategory.closed,
        code: StudioFailureCode.runtimeStopped,
        message: 'Agent statistics repository is closed',
        retryable: false,
      );
    }
  }

  AgentStatisticsSnapshot _snapshotOf(
    AgentStatisticsSnapshot snapshot,
    AgentKey agent,
  ) {
    if (snapshot.agent != agent) {
      throw StatisticsFailure.local(
        category: StatisticsFailureCategory.protocol,
        code: StudioFailureCode.protocol,
        message: 'Agent statistics source returned invalid data',
        retryable: false,
        details: {'diagnostic': 'snapshot belongs to another agent'},
      );
    }
    return snapshot;
  }
}

final class _DelegatedObservation implements AgentStatisticsObservation {
  _DelegatedObservation({
    required this.agent,
    required this.initialState,
    required Observation observation,
    required ObservationLease<AgentStatisticsSnapshot> lease,
    required void Function() onCancel,
  }) : _observation = observation,
       _lease = lease,
       _onCancel = onCancel;

  @override
  final AgentKey agent;

  @override
  final AgentStatisticsState initialState;

  final Observation _observation;
  final ObservationLease<AgentStatisticsSnapshot> _lease;
  final void Function() _onCancel;
  bool _cancelled = false;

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
    _onCancel();
    unawaited(_lease.release());
  }
}

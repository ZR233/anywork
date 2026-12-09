import 'dart:async';
import 'dart:developer' show log;

import '../contracts/stamps.dart';
import '../lifecycle/client_close_budget.dart';
import '../lifecycle/client_resource.dart';
import '../lifecycle/client_scope.dart';
import '../lifecycle/close_report.dart';
import '../lifecycle/reconnect_backoff.dart';
import 'latest_value.dart';
import 'observation_binding.dart';
import 'observation_errors.dart';
import 'observation_frame.dart';
import 'observation_state.dart';
import 'observation_transport.dart';
import '../models/failure_models.dart';

/// One registered demand for the shared latest mirror of an observation.
abstract interface class ObservationStateDemand implements ClientLease {
  /// The mirror every observer of this observation borrows.
  ValueObservation<ObservationState<Object>> get state;
  bool get isTerminal;
  StackTrace? get errorStack;

  void attachProjection(
    void Function(ObservationState<Object>) Function() create,
    void Function() retire,
  );
}

final class _Source {
  late final ClientAcquisition<ObservationSource> acquisition;
  Future<void>? retirement;
  Future<void>? closeAttempt;
  ResourceStamp? position;
}

/// The single shared registry of native observations of one client instance.
///
/// One logical observation is `(Type, normalized typed key)` of this
/// client. Every demand of that observation shares one native source; a
/// different export, key or client instance is isolated. The registry owns
/// opening, epoch sealing, retirement, reconnect and failed cleanup, so no
/// consumer can create a parallel replacement.
///
/// The registry owns a dedicated [ClientScope] child of the injected scope.
/// Closing this registry therefore closes only its own observations and never
/// the shared root scope of its composition root.
final class ObservationRegistry {
  ObservationRegistry({
    required Iterable<ObservationBinding<Object>> bindings,
    required ClientScope scope,
    required ObservationTransport transport,
    required String owner,
    this.backoff = const ReconnectBackoff(),
  }) : _bindings = _indexBindings(bindings),
       _scope = scope.child('$owner:observations'),
       _transport = transport,
       _owner = owner;

  static Map<Type, ObservationBinding<Object>> _indexBindings(
    Iterable<ObservationBinding<Object>> bindings,
  ) {
    final types = <Type, ObservationBinding<Object>>{};
    final ids = <String, ObservationBinding<Object>>{};
    for (final binding in bindings) {
      final type = binding.valueType;
      final id = binding.exportId;
      if (types[type] case final previous?) {
        throw ArgumentError(
          'Duplicate observation Type: $previous and $binding',
        );
      }
      if (ids[id] case final previous?) {
        throw ArgumentError(
          'Duplicate observation export id: $previous and $binding',
        );
      }
      types[type] = binding;
      ids[id] = binding;
    }
    return Map.unmodifiable(types);
  }

  final Map<Type, ObservationBinding<Object>> _bindings;

  ObservationBinding<Object> bindingFor(Type valueType) =>
      _bindings[valueType] ?? (throw ObservationBindingMissing(valueType));

  final ClientScope _scope;
  final ObservationTransport _transport;
  final String _owner;

  /// The bounded reconnect policy of every observation of this registry.
  final ReconnectBackoff backoff;

  final Map<_LogicalKey, _ObservationEntry> _entries = {};
  bool _disposed = false;

  /// The number of logical observations that currently exist.
  ///
  /// An observation leaves this count only after its last demand released and
  /// its real close joined.
  int get entryCount => _entries.length;

  /// The number of logical observations that currently hold a real native
  /// handle.
  ///
  /// A handle leaves this count only after its real close joined; a failed
  /// cleanup keeps the original identity for [retryCleanup].
  int get openSourceCount {
    var count = 0;
    for (final entry in _entries.values) {
      if (entry._source != null) count++;
    }
    return count;
  }

  /// Registers one state demand synchronously and returns the shared mirror.
  ObservationStateDemand acquireState(
    ObservationBinding<Object> binding,
    ObservationRequest<Object?> request,
  ) {
    final entry = _entryFor(binding, request);
    return entry._acquireState();
  }

  int demandCount(ObservationBinding<Object> binding, Object? key) =>
      _entries[(binding.valueType, key)]?._demand ?? 0;

  void retry(ObservationBinding<Object> binding, Object? key) {
    _entries[(binding.valueType, key)]?._retry();
  }

  /// Seals every observation and reports what did not settle within [budget].
  Future<CloseReport> close({required ClientCloseBudget budget}) async {
    if (!_disposed) {
      _disposed = true;
      for (final entry in List.of(_entries.values)) {
        entry._sealForShutdown();
      }
    }
    final report = await _scope.close(budget: budget);
    _collectClosedSources();
    return report;
  }

  /// Retries cleanup on the original resources, without rearming reconnects.
  Future<CloseReport> retryCleanup({required ClientCloseBudget budget}) async {
    final pending = _scope.retryCleanup(budget: budget);
    for (final entry in List.of(_entries.values)) {
      if (entry._source case final source? when source.retirement != null) {
        _observeBackground(
          entry._trackCleanup(source, source.acquisition.close()),
        );
      }
    }
    final report = await pending;
    _collectClosedSources();
    return report;
  }

  // Scope owns the deadline and the close acknowledgements. Collection is
  // synchronous after its report, even if an entry's continuation is queued.
  void _collectClosedSources() {
    for (final entry in List.of(_entries.values)) {
      if (entry._source case final source? when source.acquisition.isClosed) {
        entry._finishRetirement(source);
      }
    }
  }

  _ObservationEntry _entryFor(
    ObservationBinding<Object> binding,
    ObservationRequest<Object?> request,
  ) {
    if (_disposed) throw StateError('ObservationRegistry is disposed');
    final logical = (binding.valueType, request.key);
    var entry = _entries[logical];
    if (entry == null) {
      entry = _ObservationEntry(this, binding, request, logical);
      _entries[logical] = entry;
    }
    return entry;
  }

  void _forget(_ObservationEntry entry) {
    // Keep the entry addressable until any deferred Store detachment, so a
    // same-turn reacquisition cannot create a competing projection.
    if (entry._projection != null) return;
    if (identical(_entries[entry._logical], entry)) {
      _entries.remove(entry._logical);
    }
  }

  void _observeBackground(Future<void> operation) {
    unawaited(
      operation.then<void>(
        (_) {},
        onError: (Object error, StackTrace stack) {
          log('observation_background_failed error=$error', stackTrace: stack);
        },
      ),
    );
  }
}

typedef _LogicalKey = (Type, Object?);

final class _ObservationEntry {
  _ObservationEntry(
    this._registry,
    this._binding,
    this._request,
    this._logical,
  );

  final ObservationRegistry _registry;
  final ObservationBinding<Object> _binding;
  final ObservationRequest<Object?> _request;
  final _LogicalKey _logical;

  final LatestValue<ObservationState<Object>> _state =
      LatestValue<ObservationState<Object>>(
        const ObservationState<Object>(phase: ObservationPhase.connecting),
      );
  final Set<_StateDemand> _states = {};

  int _demand = 0;
  _Projection? _projection;
  _Source? _source;
  bool _failed = false;
  StackTrace? _errorStack;
  bool _openQueued = false;
  bool _reconnectPending = false;
  int _reconnectAttempts = 0;
  Object? _lastError;
  Timer? _retryTimer;
  Timer? _stabilityTimer;

  ObservationStateDemand _acquireState() {
    _registerDemand();
    final demand = _StateDemand(this);
    _states.add(demand);
    return demand;
  }

  bool get _deleted => _state.value.phase == ObservationPhase.deleted;
  bool get _terminal =>
      _deleted || _failed || _state.value.phase == ObservationPhase.closed;

  void _registerDemand() {
    if (_demand++ == 0) {
      _failed = false;
      _reconnectAttempts = 0;
      _reconnectPending = false;
      _lastError = null;
      // An entry kept only for deferred Store detachment must not lend
      // a retired native epoch to a new raw or projected demand.
      if (_source == null && _projection != null) {
        _errorStack = null;
        _state.publish(
          const ObservationState<Object>(phase: ObservationPhase.connecting),
        );
      }
      _ensureSource();
    }
  }

  void _retry() {
    if (_registry._disposed ||
        _demand == 0 ||
        _state.value.phase == ObservationPhase.deleted)
      return;
    _stopTimers();
    _failed = false;
    _reconnectPending = false;
    _reconnectAttempts = 0;
    _lastError = null;
    if (_source case final source?) {
      // Business retry does not retry failed native cleanup.
      _retireInBackground(source);
    } else {
      _ensureSource();
    }
  }

  bool get _canOpen =>
      !_registry._disposed && _demand > 0 && !_terminal && _source == null;

  void _ensureSource() {
    if (_openQueued || !_canOpen) return;
    _openQueued = true;
    scheduleMicrotask(() {
      _openQueued = false;
      if (_canOpen) _open();
    });
  }

  void _open() {
    final source = _Source();
    try {
      source.acquisition = _registry._scope.open<ObservationSource>(
        '${_registry._owner}:${_binding.exportId}:${_request.resourceKey}',
        (operation) async {
          // The acquisition is installed before calling the external adapter.
          await Future<void>.value();
          if (operation.closeRequested) throw const ClientResourceClosed();
          return _registry._transport.open(
            _request,
            resourceId: operation.resourceId,
          );
        },
        consume: (handle, operation) => _consume(source, handle, operation),
        onFailure: (error, stack) => _onFailure(source, error, stack),
      );
    } catch (error, stack) {
      _finishFailure(error, stack);
      return;
    }
    _source = source;
    if (_state.value.phase
        case ObservationPhase.ready || ObservationPhase.failed) {
      _publish(ObservationPhase.reconnecting, error: _lastError);
    }
  }

  Future<void> _consume(
    _Source source,
    ObservationSource handle,
    ClientOperation operation,
  ) async {
    while (!operation.closeRequested) {
      final frame = await handle.next();
      if (operation.closeRequested) return;
      _admit(source, frame);
    }
  }

  void _admit(_Source source, ObservationRawFrame raw) {
    switch (raw) {
      case ObservationRawSnapshot(:final stamp, :final payload):
        _validateStamp(
          source,
          stamp.resourceKey,
          stamp.ownerEpoch,
          stamp.revision,
        );
        if (stamp == source.position) return;
        if (stamp == _state.value.stamp) {
          // A replacement source may confirm the last accepted cut. Restore
          // readiness without publishing another material snapshot.
          source.position = stamp;
          _startStabilityWindow();
          _publish(ObservationPhase.ready);
          return;
        }
        final value = _binding.decode(_request, payload);
        if (source.position == null) _startStabilityWindow();
        source.position = stamp;
        _publish(
          ObservationPhase.ready,
          material: (value: value, stamp: stamp),
        );

      case ObservationRawDeleted(:final stamp):
        _validateStamp(
          source,
          stamp.resourceKey,
          stamp.ownerEpoch,
          stamp.revision,
        );
        _retireInBackground(source);
        _publish(ObservationPhase.deleted, terminalStamp: stamp);
        _failWaiters(ObservationDeleted(stamp: stamp), StackTrace.current);

      case ObservationRawClosed():
        _reconnectPending = true;
        _lastError = null;
        _retireInBackground(source);
        _publish(ObservationPhase.reconnecting);
    }
  }

  void _validateStamp(
    _Source source,
    String resourceKey,
    String ownerEpoch,
    int? revision,
  ) {
    final cut = source.position;
    final previous = cut ?? _state.value.stamp;
    if (resourceKey != _request.resourceKey ||
        ownerEpoch.isEmpty ||
        (cut != null && ownerEpoch != cut.ownerEpoch) ||
        (revision != null &&
            (revision < 0 ||
                (previous != null &&
                    previous.ownerEpoch == ownerEpoch &&
                    revision < previous.revision)))) {
      throw ObservationProtocolMismatch(
        exportId: _binding.exportId,
        reason:
            'invalid stamp for ${_request.resourceKey}: $resourceKey/$ownerEpoch/$revision',
      );
    }
  }

  void _startStabilityWindow() {
    _stabilityTimer = Timer(_registry.backoff.stableWindow, () {
      _stabilityTimer = null;
      _reconnectAttempts = 0;
    });
  }

  void _failWaiters(Object error, StackTrace stack) {
    for (final demand in _states) {
      demand.failWaiters(error, stack);
    }
  }

  void _publish(
    ObservationPhase phase, {
    ({Object value, ResourceStamp stamp})? material,
    ObservationDeletion? terminalStamp,
    Object? error,
    StackTrace? stack,
  }) {
    _errorStack = stack;
    final previous = _state.value;
    _state.publish(
      ObservationState<Object>(
        phase: phase,
        value: material?.value ?? previous.value,
        stamp: material?.stamp ?? previous.stamp,
        terminalStamp: terminalStamp,
        error: error,
      ),
    );
  }

  void _onFailure(_Source source, Object error, StackTrace stack) {
    if (!identical(_source, source) ||
        source.retirement != null ||
        _registry._disposed) {
      // Failures of a sealed source belong to the scope's cleanup report.
      return;
    }
    final recoverable =
        error is StudioFailure &&
        error.retryable &&
        switch (error.code) {
          StudioFailureCode.notFound ||
          StudioFailureCode.permissionDenied ||
          StudioFailureCode.invalidArgument ||
          StudioFailureCode.protocol => false,
          _ => true,
        };
    _reconnectPending = recoverable;
    _lastError = error;
    _retireInBackground(source);
    if (recoverable) {
      _publish(ObservationPhase.reconnecting, error: error, stack: stack);
    } else {
      _finishFailure(error, stack);
    }
  }

  void _finishFailure(Object error, StackTrace stack) {
    _failed = true;
    _publish(ObservationPhase.failed, error: error, stack: stack);
    if (_failed) _failWaiters(error, stack);
  }

  void _retireInBackground(_Source source) {
    _registry._observeBackground(_retire(source));
  }

  Future<void> _retire(_Source source) {
    if (source.retirement case final pending?) return pending;
    _stopTimers();
    final completion = Completer<void>();
    source.retirement = completion.future;
    completion.complete(_trackCleanup(source, source.acquisition.close()));
    return completion.future;
  }

  Future<void> _trackCleanup(_Source source, Future<void> attempt) {
    if (identical(attempt, source.closeAttempt)) return source.retirement!;
    source.closeAttempt = attempt;
    return source.retirement = _join(source, attempt);
  }

  Future<void> _join(_Source source, Future<void> close) async {
    try {
      await close;
    } catch (error, stack) {
      if (identical(_source, source) &&
          identical(source.closeAttempt, close) &&
          !_registry._disposed &&
          !_terminal) {
        _publish(ObservationPhase.failed, error: error, stack: stack);
      }
      rethrow;
    }
    _finishRetirement(source);
  }

  void _finishRetirement(_Source source) {
    if (!identical(_source, source)) return;
    _source = null;
    if (_demand == 0 || _registry._disposed) {
      _registry._forget(this);
    } else if (!_terminal) {
      if (_reconnectPending) {
        _scheduleReconnect();
      } else {
        _ensureSource();
      }
    }
  }

  void _scheduleReconnect() {
    final backoff = _registry.backoff;
    if (_reconnectAttempts >= backoff.maxAttempts) {
      _finishFailure(
        ObservationReconnectExhausted(
          exportId: _binding.exportId,
          attempts: _reconnectAttempts,
          cause: _lastError,
        ),
        StackTrace.current,
      );
      return;
    }
    _retryTimer = Timer(backoff.delayFor(_reconnectAttempts++), () {
      _retryTimer = null;
      _reconnectPending = false;
      _ensureSource();
    });
  }

  void _stopTimers() {
    _retryTimer?.cancel();
    _retryTimer = null;
    _stabilityTimer?.cancel();
    _stabilityTimer = null;
  }

  _Source? _retireDemand() {
    if (_registry._disposed || --_demand > 0) return null;
    _stopTimers();
    final source = _source;
    if (source == null) _registry._forget(this);
    return source;
  }

  void _attachProjection(
    void Function(ObservationState<Object>) Function() create,
    void Function() retire,
    void Function() checkOpen,
  ) {
    final existing = _projection;
    if (existing != null) {
      if (!existing.installed) {
        throw StateError('Observation projection installation is in progress');
      }
      if (existing.demands++ == 0) {
        if (existing.refresh case final refresh?) scheduleMicrotask(refresh);
      }
      return;
    }

    final projection = _projection = _Projection(retire);
    try {
      final update = create();
      checkOpen();
      void deliver(ObservationState<Object> state) {
        if (projection.demands != 0) update(state);
      }

      projection.refresh = () => deliver(_state.value);
      projection.watch = _state.watch(deliver);
      projection.installed = true;
      projection.demands = 1;
      scheduleMicrotask(projection.refresh!);
    } catch (_) {
      // prepare may already have created a mirror. Keep the slot reserved
      // through deferred retirement so the rollback cannot retire a successor.
      _scheduleProjectionRetirement(projection);
      rethrow;
    }
  }

  void _releaseProjection() {
    final projection = _projection!;
    if (--projection.demands == 0) _scheduleProjectionRetirement(projection);
  }

  void _scheduleProjectionRetirement(_Projection projection) {
    // Riverpod can release page leases during provider disposal. Defer only
    // the Store mutation; zero projection demand stops delivery immediately.
    scheduleMicrotask(() {
      if (projection.demands != 0 || !identical(_projection, projection))
        return;
      _projection = null;
      projection.watch?.cancel();
      if (_demand == 0 && _source == null) _registry._forget(this);
      projection.retire();
    });
  }

  void _sealForShutdown() {
    _demand = 0;
    _stopTimers();
    if (_source case final source?) {
      _retireInBackground(source);
    } else {
      _registry._forget(this);
    }
    if (!_deleted) _publish(ObservationPhase.closed);
    _failWaiters(const ClientResourceClosed(), StackTrace.current);
    for (final demand in _states) {
      demand._seal();
    }
    _states.clear();
    if (_projection case final projection? when projection.demands != 0) {
      projection.demands = 0;
      _scheduleProjectionRetirement(projection);
    }
  }
}

final class _Projection {
  _Projection(this.retire);

  final void Function() retire;
  bool installed = false;
  int demands = 0;
  Observation? watch;
  void Function()? refresh;
}

final class _StateDemand
    implements
        ObservationStateDemand,
        ValueObservation<ObservationState<Object>> {
  _StateDemand(this._entry);

  final _ObservationEntry _entry;
  Future<void>? _releasing;
  bool _released = false;
  bool _projects = false;
  bool _attachingProjection = false;
  _Source? _retired;
  List<ClientResourceId> _retirementResourceIds = const [];

  @override
  List<ClientResourceId> get retirementResourceIds => _retirementResourceIds;

  @override
  Future<void> release() {
    final pending = _releasing;
    if (pending != null) return pending;
    final completion = Completer<void>();
    final result = _releasing = completion.future;
    if (!_released) {
      _released = true;
      _withdraw();
      if (_projects && !_entry._registry._disposed) {
        _entry._releaseProjection();
      }
      final source = _retired = _entry._retireDemand();
      if (source != null && !source.acquisition.isClosed) {
        _retirementResourceIds = List.unmodifiable([
          source.acquisition.resourceId,
        ]);
      }
      completion.complete(
        _settle(
          source == null ? Future<void>.value() : _entry._retire(source),
          result,
        ),
      );
    } else if (_retired case final source?) {
      // A retry rejoins the captured old resource; it never opens another.
      completion.complete(
        _settle(
          _entry._trackCleanup(source, source.acquisition.retryClose()),
          result,
        ),
      );
    }
    return result;
  }

  Future<void> _settle(Future<void> work, Future<void> result) {
    return work.then<void>(
      (_) {},
      onError: (Object error, StackTrace stack) {
        if (identical(_releasing, result)) _releasing = null;
        Error.throwWithStackTrace(error, stack);
      },
    );
  }

  final _watches = <_LeaseWatch>{};
  final _waiters = <Completer<ObservationState<Object>>>{};
  ObservationState<Object>? _last;

  @override
  ValueObservation<ObservationState<Object>> get state => this;

  @override
  ObservationState<Object> get value => _last ?? _entry._state.value;

  @override
  bool get isTerminal => _entry._terminal;

  @override
  StackTrace? get errorStack => _entry._errorStack;

  @override
  Observation watch(
    void Function(ObservationState<Object>) listener, {
    bool fireImmediately = false,
  }) {
    _checkOpen();
    late final _LeaseWatch watch;
    watch = _LeaseWatch(
      _watches,
      _entry._state.watch((state) {
        try {
          listener(state);
        } finally {
          if (state.phase == ObservationPhase.closed) watch.cancel();
        }
      }),
    );
    _watches.add(watch);
    if (fireImmediately) Zone.current.runUnaryGuarded(listener, value);
    return watch;
  }

  @override
  LatestWatch<ObservationState<Object>> watchLatest(
    void Function(ObservationState<Object>) listener,
  ) => LatestWatch(observation: watch(listener), value: value);

  @override
  Future<ObservationState<Object>> waitFor(
    bool Function(ObservationState<Object>) predicate,
  ) async {
    _checkOpen();
    if (isTerminal) {
      final current = value;
      if (predicate(current)) return current;
      Error.throwWithStackTrace(
        _terminalError(current),
        errorStack ?? StackTrace.current,
      );
    }
    final completer = Completer<ObservationState<Object>>();
    _waiters.add(completer);
    late final Observation observation;
    void check(ObservationState<Object> current) {
      if (completer.isCompleted) return;
      try {
        if (predicate(current) && !completer.isCompleted) {
          completer.complete(current);
        }
      } catch (error, stack) {
        if (!completer.isCompleted) completer.completeError(error, stack);
      }
    }

    observation = watch(check);
    check(value);

    try {
      return await completer.future;
    } finally {
      observation.cancel();
      _waiters.remove(completer);
    }
  }

  void _checkOpen() {
    if (_released || _entry._registry._disposed) {
      throw const ClientResourceClosed();
    }
  }

  @override
  void attachProjection(
    void Function(ObservationState<Object>) Function() create,
    void Function() retire,
  ) {
    _checkOpen();
    if (_projects || _attachingProjection) {
      throw StateError('Lease already attached or attaching a projection');
    }
    _attachingProjection = true;
    try {
      _entry._attachProjection(create, retire, _checkOpen);
      _projects = true;
    } finally {
      _attachingProjection = false;
    }
  }

  void _seal() {
    _last = _entry._state.value;
    for (final watch in List.of(_watches)) {
      watch.seal();
    }
  }

  Object _terminalError(ObservationState<Object> current) =>
      switch (current.terminalStamp) {
        final stamp? => ObservationDeleted(stamp: stamp),
        null => current.error ?? const ClientResourceClosed(),
      };

  void failWaiters(Object error, StackTrace stack) {
    for (final waiter in _waiters) {
      if (!waiter.isCompleted) waiter.completeError(error, stack);
    }
  }

  void _withdraw() {
    _last ??= _entry._state.value;
    _entry._states.remove(this);
    for (final watch in List.of(_watches)) {
      watch.cancel();
    }
    failWaiters(const ClientResourceClosed(), StackTrace.current);
    _waiters.clear();
  }
}

final class _LeaseWatch implements Observation {
  _LeaseWatch(this._owner, this._inner);

  final Set<_LeaseWatch> _owner;
  final Observation _inner;
  bool _sealed = false;

  void seal() {
    _sealed = true;
    if (!isPaused) cancel();
  }

  @override
  bool get isCancelled => _inner.isCancelled;

  @override
  bool get isPaused => _inner.isPaused;

  @override
  void pause() => _inner.pause();

  @override
  void resume() {
    try {
      _inner.resume();
    } finally {
      if (_sealed) cancel();
    }
  }

  @override
  void cancel() {
    _owner.remove(this);
    _inner.cancel();
  }
}

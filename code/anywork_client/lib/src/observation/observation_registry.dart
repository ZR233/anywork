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
import 'observation_frame_slot.dart';
import 'observation_state.dart';
import 'observation_transport.dart';
import '../models/failure_models.dart';

/// One registered demand for the shared latest mirror of an observation.
abstract interface class ObservationStateDemand implements ClientLease {
  /// The mirror every observer of this observation borrows.
  ValueObservation<ObservationState<Object>> get state;
}

/// One registered demand with its own bounded frame buffer.
abstract interface class ObservationFrameDemand implements ClientLease {
  ObservationFrameSlot<Object> get slot;
}

final class _Source {
  late final ClientAcquisition<ObservationSource> acquisition;
  Future<void>? retirement;
  Future<void>? closeAttempt;
  ResourceStamp? position;
  bool delivered = false;
}

typedef _Failure = ({Object error, StackTrace stack});
typedef _End = ({ObservationFrame<Object>? frame, _Failure? failure});

/// The single shared registry of native observations of one client instance.
///
/// One logical observation is `(export id, normalized typed key)` of this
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
    required ClientScope scope,
    required ObservationTransport transport,
    required String owner,
    this.backoff = const ReconnectBackoff(),
  }) : _scope = scope.child('$owner:observations'),
       _transport = transport,
       _owner = owner;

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
    Object? normalizedKey,
  ) {
    final entry = _entryFor(binding, normalizedKey);
    return entry._acquireState();
  }

  /// Registers one frame demand synchronously with its own bounded buffer.
  ObservationFrameDemand acquireFrames(
    ObservationBinding<Object> binding,
    Object? normalizedKey, {
    required int capacity,
    ResourceStamp? resumeFrom,
  }) {
    final entry = _entryFor(binding, normalizedKey);
    return entry._acquireFrames(capacity: capacity, resumeFrom: resumeFrom);
  }

  int demandCount(ObservationBinding<Object> binding, Object? key) =>
      _entries[_LogicalKey(binding.exportId, key)]?._demand ?? 0;

  void retry(ObservationBinding<Object> binding, Object? key) {
    _entries[_LogicalKey(binding.exportId, key)]?._retry();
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
    Object? normalizedKey,
  ) {
    if (_disposed) throw StateError('ObservationRegistry is disposed');
    final logical = _LogicalKey(binding.exportId, normalizedKey);
    var entry = _entries[logical];
    if (entry == null) {
      entry = _ObservationEntry(
        this,
        binding,
        normalizedKey,
        binding.resourceKey(normalizedKey),
        logical,
      );
      _entries[logical] = entry;
    }
    return entry;
  }

  void _forget(_ObservationEntry entry) {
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

final class _LogicalKey {
  const _LogicalKey(this.exportId, this.key);

  final String exportId;
  final Object? key;

  @override
  bool operator ==(Object other) =>
      other is _LogicalKey && exportId == other.exportId && other.key == key;

  @override
  int get hashCode => Object.hash(exportId, key);
}

final class _ObservationEntry {
  _ObservationEntry(
    this._registry,
    this._binding,
    this._key,
    this._resourceKey,
    this._logical,
  );

  final ObservationRegistry _registry;
  final ObservationBinding<Object> _binding;
  final Object? _key;
  final String _resourceKey;
  final _LogicalKey _logical;

  final LatestValue<ObservationState<Object>> _state =
      LatestValue<ObservationState<Object>>(
        const ObservationState<Object>(phase: ObservationPhase.connecting),
      );
  final Set<_StateDemand> _states = {};
  final Set<ObservationFrameSlot<Object>> _slots = {};

  int _demand = 0;
  _Source? _source;
  _End? _end;
  _Failure? _cleanupFailure;
  ResourceStamp? _lastPosition;
  bool _openQueued = false;
  bool _reconnectPending = false;
  bool _recoveringBaseline = false;
  int _reconnectAttempts = 0;
  Object? _lastError;
  Timer? _retryTimer;
  Timer? _stabilityTimer;

  ObservationStateDemand _acquireState() {
    _registerDemand();
    final demand = _StateDemand(this);
    if (_end?.frame is ObservationDeletedFrame<Object>) {
      demand.withdraw();
    } else {
      _states.add(demand);
    }
    return demand;
  }

  ObservationFrameDemand _acquireFrames({
    required int capacity,
    required ResourceStamp? resumeFrom,
  }) {
    final slot = ObservationFrameSlot<Object>(
      capacity: capacity,
      delivery: _binding.delivery,
    );
    _registerDemand();
    _slots.add(slot);
    if (_end case final end?) {
      _offerEnd(slot, end);
    } else if (_cleanupFailure case (:final error, :final stack)) {
      slot.fail(error, stack);
    } else if (resumeFrom == null ||
        _source?.retirement != null ||
        _source?.position != resumeFrom) {
      if (_baseline case final snapshot?) {
        slot.offer(snapshot);
      } else if (_source?.position != null &&
          _binding.delivery == ObservationDelivery.patch) {
        // This source is past its first snapshot, and has no current material.
        slot.requireBaseline();
      }
    }
    return _FrameDemand(this, slot);
  }

  ObservationSnapshotFrame<Object>? get _baseline {
    final state = _state.value;
    final stamp = state.stamp;
    final value = state.value;
    if (stamp == null || value == null) return null;
    if (_binding.delivery == ObservationDelivery.patch &&
        (_source?.retirement != null || _source?.position != stamp)) {
      return null;
    }
    return ObservationSnapshotFrame(stamp: stamp, value: value);
  }

  void _registerDemand() {
    if (_demand++ == 0) {
      _end = null;
      _reconnectAttempts = 0;
      _reconnectPending = false;
      _recoveringBaseline = false;
      _lastError = null;
      _ensureSource();
    }
  }

  void _retry() {
    if (_registry._disposed ||
        _demand == 0 ||
        _state.value.phase == ObservationPhase.deleted)
      return;
    _stopTimers();
    _end = null;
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
      !_registry._disposed && _demand > 0 && _end == null && _source == null;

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
        '${_registry._owner}:${_binding.exportId}:$_resourceKey',
        (operation) async {
          // The acquisition is installed before calling the external adapter.
          await Future<void>.value();
          if (operation.closeRequested) throw const ClientResourceClosed();
          return _registry._transport.open(
            _binding.request(_key),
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
        case ObservationPhase.ready ||
            ObservationPhase.failed ||
            ObservationPhase.deleted ||
            ObservationPhase.closed) {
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
    final delivery = _binding.delivery;
    switch (raw.kind) {
      case ObservationRawFrameKind.snapshot:
        if (delivery == ObservationDelivery.broadcast) {
          throw _mismatch('broadcast delivered a snapshot');
        }
        final stamp = raw.stamp!;
        _validateStamp(source, stamp);
        final previous = source.position ?? _lastPosition;
        if (previous != null &&
            previous.ownerEpoch == stamp.ownerEpoch &&
            stamp.revision < previous.revision) {
          throw _mismatch('snapshot revision regressed');
        }
        final value = _decode(raw.payload);
        _advance(source, stamp);
        _recoveringBaseline = false;
        _publish(
          ObservationPhase.ready,
          material: (value: value, stamp: stamp),
        );
        _deliver(ObservationSnapshotFrame(stamp: stamp, value: value));

      case ObservationRawFrameKind.event:
        if (delivery != ObservationDelivery.broadcast) {
          throw _mismatch('$delivery delivered an event');
        }
        final value = _decode(raw.payload);
        _markDelivered(source);
        if (_state.value.phase != ObservationPhase.ready) {
          _publish(ObservationPhase.ready);
        }
        _deliver(ObservationEventFrame(value));

      case ObservationRawFrameKind.patch:
        if (delivery != ObservationDelivery.patch) {
          throw _mismatch('$delivery delivered a patch');
        }
        _applyPatch(source, raw);

      case ObservationRawFrameKind.lagged:
        final missed = raw.missed!;
        if (delivery == ObservationDelivery.latest || missed <= 0) {
          throw _mismatch('$delivery delivered invalid lag ($missed)');
        }
        if (delivery == ObservationDelivery.patch) {
          _resync(source, nativeMissed: missed);
        } else {
          _deliver(
            ObservationLaggedFrame(
              missed: missed,
              origin: ObservationLagOrigin.native,
            ),
          );
        }

      case ObservationRawFrameKind.resyncRequired:
        if (delivery != ObservationDelivery.patch) {
          throw _mismatch('$delivery requested patch resynchronization');
        }
        _resync(source);

      case ObservationRawFrameKind.deleted:
        final stamp = raw.stamp;
        if (stamp != null) {
          _validateStamp(source, stamp);
          final previous = source.position;
          if (previous != null && stamp.revision < previous.revision) {
            throw _mismatch('deletion revision regressed');
          }
        }
        _end = (frame: ObservationDeletedFrame(stamp: stamp), failure: null);
        _retireInBackground(source);
        _publish(ObservationPhase.deleted, terminalStamp: stamp);
        _endSlots();

      case ObservationRawFrameKind.closed:
        _reconnectPending = true;
        _lastError = null;
        _retireInBackground(source);
        _publish(ObservationPhase.reconnecting);
        _deliver(const ObservationClosedFrame());
    }
  }

  void _applyPatch(_Source source, ObservationRawFrame raw) {
    final expected = raw.expected!;
    final next = raw.next!;
    _validateStamp(source, expected);
    _validateStamp(source, next);
    if (next.ownerEpoch != expected.ownerEpoch ||
        next.revision <= expected.revision) {
      throw _mismatch('patch must advance the same owner cut');
    }
    if (source.position == null) {
      throw _mismatch('patch delivered before its initial snapshot');
    }
    final delta = _decode(raw.payload, patch: true);
    if (source.position != expected) {
      _resync(source);
      return;
    }

    final reduce = _binding.reducePatch;
    final value = reduce?.call(_state.value.value!, delta);
    _advance(source, next);
    if (value != null) {
      _publish(ObservationPhase.ready, material: (value: value, stamp: next));
    }
    _deliver(
      ObservationPatchFrame(expected: expected, next: next, value: delta),
    );
  }

  void _validateStamp(_Source source, ResourceStamp stamp) {
    final cut = source.position;
    if (stamp.resourceKey != _resourceKey ||
        stamp.ownerEpoch.isEmpty ||
        stamp.revision < 0 ||
        (cut != null && stamp.ownerEpoch != cut.ownerEpoch)) {
      throw _mismatch(
        'invalid stamp for $_resourceKey: '
        '${stamp.resourceKey}/${stamp.ownerEpoch}/${stamp.revision}',
      );
    }
  }

  Object _decode(Object? payload, {bool patch = false}) {
    final decode = patch
        ? _binding.decodePatch ?? _binding.decode
        : _binding.decode;
    try {
      return decode(payload);
    } on ObservationProtocolMismatch {
      rethrow;
    } catch (error) {
      throw _mismatch('invalid ${patch ? 'patch' : 'payload'}: $error');
    }
  }

  void _advance(_Source source, ResourceStamp stamp) {
    source.position = _lastPosition = stamp;
    _markDelivered(source);
  }

  void _markDelivered(_Source source) {
    if (source.delivered) return;
    source.delivered = true;
    _stabilityTimer = Timer(_registry.backoff.stableWindow, () {
      _stabilityTimer = null;
      _reconnectAttempts = 0;
    });
  }

  void _resync(_Source source, {int nativeMissed = 0}) {
    if (_recoveringBaseline && source.position == null) {
      throw _mismatch('replacement source did not supply a baseline');
    }
    _recoveringBaseline = true;
    _retireInBackground(source);
    _publish(ObservationPhase.reconnecting);
    for (final slot in List.of(_slots)) {
      slot.requireBaseline(nativeMissed: nativeMissed);
    }
  }

  void _deliver(ObservationFrame<Object> frame) {
    for (final slot in List.of(_slots)) {
      slot.offer(frame, recover: () => _baseline);
    }
  }

  void _offerEnd(ObservationFrameSlot<Object> slot, _End end) {
    if (end.frame case final frame?) {
      slot.end(frame);
    } else if (end.failure case (:final error, :final stack)) {
      slot.fail(error, stack);
    }
  }

  void _endSlots() {
    final end = _end;
    if (end == null) return; // A synchronous callback began a new demand epoch.
    for (final slot in List.of(_slots)) {
      _offerEnd(slot, end);
    }
    for (final demand in List.of(_states)) {
      if (end.failure case final failure? when !_registry._disposed) {
        demand.failWaiters(failure.error, failure.stack);
      } else {
        demand.withdraw();
      }
    }
  }

  void _publish(
    ObservationPhase phase, {
    ({Object value, ResourceStamp stamp})? material,
    ResourceStamp? terminalStamp,
    Object? error,
  }) {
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
      _publish(ObservationPhase.reconnecting, error: error);
      for (final slot in List.of(_slots)) {
        slot.offerError(error, stack);
      }
    } else {
      _finishFailure(error, stack);
    }
  }

  void _finishFailure(Object error, StackTrace stack) {
    _end = (frame: null, failure: (error: error, stack: stack));
    _publish(ObservationPhase.failed, error: error);
    // Frame streams terminate on failure; state leases stay subscribed so a
    // user-initiated retry can publish a new snapshot to the existing display.
    _endSlots();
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
          _end == null) {
        _cleanupFailure = (error: error, stack: stack);
        _publish(ObservationPhase.failed, error: error);
        for (final slot in List.of(_slots)) {
          slot.offerError(error, stack);
        }
      }
      rethrow;
    }
    _finishRetirement(source);
  }

  void _finishRetirement(_Source source) {
    if (!identical(_source, source)) return;
    _source = null;
    _cleanupFailure = null;
    if (_demand == 0 || _registry._disposed) {
      _registry._forget(this);
    } else if (_end == null) {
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

  void _sealForShutdown() {
    _demand = 0;
    _stopTimers();
    if (_source case final source?) {
      _retireInBackground(source);
    } else {
      _registry._forget(this);
    }
    if (_end == null) {
      _end = (
        frame: const ObservationClosedFrame(
          origin: ObservationCloseOrigin.local,
        ),
        failure: null,
      );
      _publish(ObservationPhase.closed);
    }
    _endSlots();
  }

  ObservationProtocolMismatch _mismatch(String reason) =>
      ObservationProtocolMismatch(exportId: _binding.exportId, reason: reason);
}

abstract class _Demand implements ClientLease {
  _Demand(this._entry);

  final _ObservationEntry _entry;
  Future<void>? _releasing;
  bool _released = false;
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
      withdraw();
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

  /// Withdraws this demand's own synchronous state before any close is joined.
  void withdraw();

  Future<void> _settle(Future<void> work, Future<void> result) {
    return work.then<void>(
      (_) {},
      onError: (Object error, StackTrace stack) {
        if (identical(_releasing, result)) _releasing = null;
        Error.throwWithStackTrace(error, stack);
      },
    );
  }
}

final class _StateDemand extends _Demand
    implements
        ObservationStateDemand,
        ValueObservation<ObservationState<Object>> {
  _StateDemand(super.entry);

  final _watches = <_LeaseWatch>{};
  final _waiters = <Completer<ObservationState<Object>>>{};
  ObservationState<Object>? _last;

  @override
  ValueObservation<ObservationState<Object>> get state => this;

  @override
  ObservationState<Object> get value => _last ?? _entry._state.value;

  @override
  Observation watch(
    void Function(ObservationState<Object>) listener, {
    bool fireImmediately = false,
  }) {
    _checkOpen();
    final watch = _LeaseWatch(_watches, _entry._state.watch(listener));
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
    if (_entry._end?.failure case final failure? when !completer.isCompleted) {
      completer.completeError(failure.error, failure.stack);
    }
    try {
      return await completer.future;
    } finally {
      observation.cancel();
      _waiters.remove(completer);
    }
  }

  void _checkOpen() {
    if (_last case final last?) {
      throw _released
          ? const ClientResourceClosed()
          : last.error ?? const ClientResourceClosed();
    }
  }

  void failWaiters(Object error, StackTrace stack) {
    for (final waiter in _waiters) {
      if (!waiter.isCompleted) waiter.completeError(error, stack);
    }
  }

  @override
  void withdraw() {
    if (_last != null) return;
    _last = _entry._state.value;
    _entry._states.remove(this);
    for (final watch in List.of(_watches)) {
      watch.cancel();
    }
    for (final waiter in _waiters) {
      if (!waiter.isCompleted) {
        waiter.completeError(
          _released
              ? const ClientResourceClosed()
              : _last!.error ?? const ClientResourceClosed(),
        );
      }
    }
    _waiters.clear();
  }
}

final class _LeaseWatch implements Observation {
  _LeaseWatch(this._owner, this._inner);

  final Set<_LeaseWatch> _owner;
  final Observation _inner;

  @override
  bool get isCancelled => _inner.isCancelled;

  @override
  bool get isPaused => _inner.isPaused;

  @override
  void pause() => _inner.pause();

  @override
  void resume() => _inner.resume();

  @override
  void cancel() {
    _owner.remove(this);
    _inner.cancel();
  }
}

final class _FrameDemand extends _Demand implements ObservationFrameDemand {
  _FrameDemand(super.entry, this._slot);

  final ObservationFrameSlot<Object> _slot;

  @override
  ObservationFrameSlot<Object> get slot => _slot;

  @override
  void withdraw() {
    _slot.cancel();
    _entry._slots.remove(_slot);
  }
}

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
import 'read_model.dart';

/// One registered demand for the shared latest mirror of an observation.
abstract interface class ObservationStateDemand implements ClientLease {
  /// The mirror every observer of this observation borrows.
  ValueObservation<ObservationState<Object>> get state;
}

/// One registered demand with its own bounded frame buffer.
abstract interface class ObservationFrameDemand implements ClientLease {
  ObservationFrameSlot<Object> get slot;
}

typedef _Source = ({
  ClientAcquisition<ObservationSource> acquisition,
  int epoch,
});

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
  }) {
    final entry = _entryFor(binding, normalizedKey);
    return entry._acquireFrames(capacity: capacity);
  }

  /// Seals every observation and reports what did not settle within [budget].
  Future<CloseReport> close({required ClientCloseBudget budget}) {
    _disposed = true;
    for (final entry in List.of(_entries.values)) {
      entry._sealForShutdown();
    }
    return _scope.close(budget: budget);
  }

  /// Retries failed cleanup on the original resources and resumes demand.
  Future<CloseReport> retryCleanup({required ClientCloseBudget budget}) async {
    final report = await _scope.retryCleanup(budget: budget);
    for (final entry in List.of(_entries.values)) {
      entry._reconcile();
    }
    return report;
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
  final CanonicalReadModel<Object> _canonical = CanonicalReadModel<Object>();
  final Set<ObservationFrameSlot<Object>> _slots = {};

  int _demand = 0;
  int _epoch = 0;
  _Source? _source;
  bool _retiring = false;
  bool _cleanupFailed = false;
  bool _reopenBlocked = false;
  bool _reconnectPending = false;
  bool _exhausted = false;
  bool _terminal = false;
  bool _resyncRequired = false;
  bool _baselineAdmitted = false;
  int _reconnectAttempts = 0;
  Object? _lastError;
  Timer? _retryTimer;
  Timer? _stabilityTimer;
  Future<void> _ops = Future.value();

  ObservationStateDemand _acquireState() {
    _registerDemand();
    return _StateDemand(this);
  }

  ObservationFrameDemand _acquireFrames({required int capacity}) {
    if (capacity <= 0) {
      throw ArgumentError.value(capacity, 'capacity', 'must be positive');
    }
    final slot = ObservationFrameSlot<Object>(
      capacity: capacity,
      coalesce: _binding.delivery == ObservationDelivery.latest,
      patchDependent: _binding.delivery == ObservationDelivery.patch,
    );
    _registerDemand();
    _slots.add(slot);
    // A joining observer receives the authoritative baseline of the same
    // synchronous registration transaction.
    _seedSlot(slot);
    return _FrameDemand(this, slot);
  }

  /// Gives a joining observer the current authoritative baseline.
  ///
  /// A latest or patch observer that joins an existing observation receives the
  /// admitted snapshot. A patch observer without an admitted baseline receives
  /// an explicit resync requirement; a baseline is never fabricated. A
  /// broadcast export has no baseline and receives nothing.
  void _seedSlot(ObservationFrameSlot<Object> slot) {
    switch (_binding.delivery) {
      case ObservationDelivery.broadcast:
        return;
      case ObservationDelivery.latest:
        final state = _state.value;
        final stamp = state.stamp;
        final value = state.value;
        if (stamp == null || value == null) return;
        slot.offer(
          ObservationSnapshotFrame<Object>(stamp: stamp, value: value),
        );
        return;
      case ObservationDelivery.patch:
        final canonical = _canonical.state.value;
        if (_baselineAdmitted && !_resyncRequired && canonical != null) {
          slot.offer(
            ObservationSnapshotFrame<Object>(
              stamp: canonical.stamp,
              value: canonical.value,
            ),
          );
          return;
        }
        slot.offer(const ObservationResyncRequiredFrame<Object>());
        return;
    }
  }

  void _registerDemand() {
    _demand++;
    // A new demand re-arms a source that stopped after exhausting its
    // retries, but it still waits until the old resource has really joined.
    _reopenBlocked = false;
    _exhausted = false;
    _reconnectAttempts = 0;
    _ensureSource();
  }

  bool get _canEstablish =>
      !_registry._disposed &&
      _demand > 0 &&
      !_terminal &&
      !_reopenBlocked &&
      !_cleanupFailed &&
      !_retiring &&
      !_reconnectPending &&
      _source == null;

  void _ensureSource() {
    if (!_canEstablish) return;
    _registry._observeBackground(_enqueue(_establish));
  }

  Future<void> _enqueue(FutureOr<void> Function() operation) {
    final chained = _ops.then((_) => operation());
    _ops = chained.then<void>(
      (_) {},
      onError: (Object error, StackTrace stack) {
        log(
          'observation_entry_failed export=${_binding.exportId} '
          'resource=$_resourceKey error=$error',
          stackTrace: stack,
        );
      },
    );
    return chained;
  }

  void _establish() {
    if (!_canEstablish) return;
    final epoch = ++_epoch;
    // A new generation only accepts its own authoritative baseline.
    _baselineAdmitted = false;
    // A replacement source keeps an already admitted value visible.
    final reconnecting = _state.value.hasValue;
    final ClientAcquisition<ObservationSource> acquisition;
    try {
      acquisition = _registry._scope.open<ObservationSource>(
        '${_registry._owner}:${_binding.exportId}:$_resourceKey',
        (operation) => _registry._transport.open(
          _binding.request(_key),
          resourceId: operation.resourceId,
        ),
        consume: (source, operation) => _consume(source, operation, epoch),
        onFailure: (error, stack) => _onFailure(epoch, error, stack),
      );
    } catch (error, stack) {
      _onOpenFailure(error, stack);
      return;
    }
    _source = (acquisition: acquisition, epoch: epoch);
    _publish(
      reconnecting
          ? ObservationPhase.reconnecting
          : ObservationPhase.connecting,
    );
  }

  /// One in-flight pull per handle; the next read starts after admission.
  Future<void> _consume(
    ObservationSource source,
    ClientOperation operation,
    int epoch,
  ) async {
    _armStabilityWindow(epoch);
    while (!operation.closeRequested) {
      final ObservationRawFrame raw;
      try {
        raw = await source.next();
      } catch (error, stack) {
        // A close request may wake a pending read; that is not a failure.
        if (operation.closeRequested) return;
        Error.throwWithStackTrace(error, stack);
      }
      if (operation.closeRequested) return;
      _admit(raw, epoch);
    }
  }

  void _admit(ObservationRawFrame raw, int epoch) {
    // A frame of a sealed epoch can never enter a newer generation, and a
    // terminal observation admits nothing further.
    if (epoch != _epoch || _registry._disposed || _terminal) return;
    switch (raw.kind) {
      case ObservationRawFrameKind.snapshot:
        {
          if (_binding.delivery == ObservationDelivery.broadcast) {
            throw _mismatch('a broadcast export delivered a baseline');
          }
          final stamp = raw.stamp;
          if (stamp == null) {
            throw _mismatch('a snapshot frame without a stamp');
          }
          if (stamp.resourceKey != _resourceKey) {
            throw _mismatch('a snapshot stamp of ${stamp.resourceKey}');
          }
          _acceptSnapshot(stamp, _binding.decode(raw.payload));
        }
        break;
      case ObservationRawFrameKind.event:
        if (_binding.delivery != ObservationDelivery.broadcast) {
          throw _mismatch(
            'a ${_binding.delivery.name} export delivered an event',
          );
        }
        final value = _binding.decode(raw.payload);
        _publish(ObservationPhase.ready, clearError: true);
        _deliver(ObservationEventFrame<Object>(value));
        break;
      case ObservationRawFrameKind.patch:
        if (_binding.delivery != ObservationDelivery.patch) {
          throw _mismatch(
            'a ${_binding.delivery.name} export delivered a patch',
          );
        }
        _applyPatch(raw);
        break;
      case ObservationRawFrameKind.lagged:
        final missed = raw.missed;
        if (missed == null) throw _mismatch('a lagged frame without a count');
        if (_binding.delivery == ObservationDelivery.patch) _requireResync();
        _deliver(
          ObservationLaggedFrame<Object>(
            missed: missed,
            origin: ObservationLagOrigin.native,
          ),
        );
        break;
      case ObservationRawFrameKind.resyncRequired:
        _requireResync();
        break;
      case ObservationRawFrameKind.deleted:
        {
          final stamp = raw.stamp;
          if (stamp != null && stamp.resourceKey != _resourceKey) {
            throw _mismatch('a deletion stamp of ${stamp.resourceKey}');
          }
          // A permanent deletion is terminal and never reconnects.
          _terminal = true;
          _publish(ObservationPhase.deleted, stamp: stamp, clearError: true);
          _deliver(ObservationDeletedFrame<Object>(stamp: stamp));
          _retireAfterTerminal();
        }
        break;
      case ObservationRawFrameKind.closed:
        {
          final source = _source;
          final reconnect = source != null && _demand > 0;
          if (reconnect) {
            // A source that ends while demand persists is a recoverable end:
            // the old handle still joins its real close before a new epoch
            // opens, and an explicit local close never reaches this path.
            _reconnectPending = true;
            _seal(source);
            _publish(ObservationPhase.reconnecting);
          } else {
            _terminal = true;
            _publish(ObservationPhase.closed, clearError: true);
          }
          _deliver(const ObservationClosedFrame<Object>());
          if (reconnect) {
            _registry._observeBackground(
              _enqueue(() => _joinRetirement(source)),
            );
          } else {
            _retireAfterTerminal();
          }
        }
        break;
    }
  }

  void _acceptSnapshot(ResourceStamp stamp, Object value) {
    final current = _canonical.state.value;
    final reset =
        current != null && current.stamp.ownerEpoch != stamp.ownerEpoch;
    final bool accepted;
    try {
      accepted = _canonical.replace(stamp, value, reset: reset);
    } on ArgumentError catch (error) {
      throw _mismatch('a stamp the read model rejected ($error)');
    }
    // A late frame of an older revision is refused; a new owner epoch is an
    // authoritative baseline and resets the canonical mirror.
    if (!accepted) return;
    _baselineAdmitted = true;
    _resyncRequired = false;
    _publish(
      ObservationPhase.ready,
      value: value,
      replaceValue: true,
      stamp: stamp,
      clearError: true,
    );
    _deliver(ObservationSnapshotFrame<Object>(stamp: stamp, value: value));
  }

  void _applyPatch(ObservationRawFrame raw) {
    final expected = raw.expected;
    final next = raw.next;
    if (expected == null || next == null) {
      throw _mismatch('a patch frame without stamps');
    }
    if (expected.resourceKey != _resourceKey ||
        next.resourceKey != _resourceKey) {
      throw _mismatch('a patch stamp of ${next.resourceKey}');
    }
    final value = _binding.decode(raw.payload);
    // A delta cannot apply before the authoritative baseline of this epoch,
    // and it stops applying after a reported gap until a new baseline arrives.
    if (!_baselineAdmitted || _resyncRequired) {
      _requireResync();
      return;
    }
    final bool applied;
    try {
      applied = _canonical.patch(
        expected: expected,
        next: next,
        reduce: (_) => value,
      );
    } on ArgumentError catch (error) {
      throw _mismatch('a patch that does not advance its owner ($error)');
    }
    if (!applied) {
      _requireResync();
      return;
    }
    _publish(ObservationPhase.ready, stamp: next, clearError: true);
    _deliver(
      ObservationPatchFrame<Object>(
        expected: expected,
        next: next,
        value: value,
      ),
    );
  }

  void _requireResync() {
    if (_resyncRequired) return;
    _resyncRequired = true;
    _deliver(const ObservationResyncRequiredFrame<Object>());
  }

  void _deliver(ObservationFrame<Object> frame) {
    for (final slot in List.of(_slots)) {
      slot.offer(frame);
    }
  }

  void _failSlots(Object error, StackTrace stack) {
    for (final slot in List.of(_slots)) {
      slot.offerError(error, stack);
    }
  }

  void _publish(
    ObservationPhase phase, {
    Object? value,
    bool replaceValue = false,
    ResourceStamp? stamp,
    Object? error,
    bool clearError = false,
  }) {
    final current = _state.value;
    _state.publish(
      ObservationState<Object>(
        phase: phase,
        value: replaceValue ? value : current.value,
        stamp: stamp ?? current.stamp,
        // The last failure stays visible until a new authoritative value or
        // a terminal fact replaces it.
        error: clearError ? null : (error ?? current.error),
      ),
    );
  }

  void _onOpenFailure(Object error, StackTrace stack) {
    _lastError = error;
    if (_isRecoverable(error)) {
      _reconnectPending = true;
      _publish(ObservationPhase.reconnecting, error: error);
      _failSlots(error, stack);
      _scheduleReconnect();
      return;
    }
    _reopenBlocked = true;
    _publish(ObservationPhase.failed, error: error);
    _failSlots(error, stack);
  }

  void _onFailure(int epoch, Object error, StackTrace stack) {
    final source = _source;
    // A sealed source reports its own late failure; its retirement is already
    // in flight and it cannot change a newer generation.
    if (source == null || source.epoch != epoch) return;
    _lastError = error;
    final recoverable = _isRecoverable(error);
    if (recoverable) {
      _reconnectPending = true;
    } else {
      // A contract violation or a closed scope is never masked by reopening.
      if (error is ObservationProtocolMismatch) _terminal = true;
      _reopenBlocked = true;
    }
    _seal(source);
    _publish(
      recoverable ? ObservationPhase.reconnecting : ObservationPhase.failed,
      error: error,
    );
    _failSlots(error, stack);
    _registry._observeBackground(_enqueue(() => _joinRetirement(source)));
  }

  bool _isRecoverable(Object error) =>
      error is! ObservationProtocolMismatch && error is! ClientResourceClosed;

  void _retireAfterTerminal() {
    final source = _source;
    if (source == null) return;
    _seal(source);
    _registry._observeBackground(_enqueue(() => _joinRetirement(source)));
  }

  /// Seals this generation and issues the native close request synchronously.
  void _seal(_Source source) {
    if (source.epoch == _epoch) ++_epoch;
    _retiring = true;
    _stopTimers();
    source.acquisition.requestClose();
  }

  void _stopTimers() {
    _retryTimer?.cancel();
    _retryTimer = null;
    _stabilityTimer?.cancel();
    _stabilityTimer = null;
  }

  void _armStabilityWindow(int epoch) {
    _stabilityTimer?.cancel();
    _stabilityTimer = Timer(_registry.backoff.stableWindow, () {
      _stabilityTimer = null;
      if (epoch != _epoch || _registry._disposed || _source == null) return;
      _reconnectAttempts = 0;
      _exhausted = false;
    });
  }

  /// Schedules the next attempt of a recoverable failure.
  ///
  /// It never runs while the old resource is still retiring or its cleanup
  /// failed, so a replacement can never overlap the old resource.
  void _scheduleReconnect() {
    if (_registry._disposed ||
        _demand == 0 ||
        _terminal ||
        _cleanupFailed ||
        _retiring ||
        _source != null ||
        _retryTimer != null) {
      return;
    }
    final backoff = _registry.backoff;
    if (_exhausted || _reconnectAttempts >= backoff.maxAttempts) {
      _exhausted = true;
      _reconnectPending = false;
      _reopenBlocked = true;
      // A stopped observation reports a diagnosable failure; a normal local
      // close and a business deletion never reach this path.
      final exhausted = ObservationReconnectExhausted(
        exportId: _binding.exportId,
        attempts: _reconnectAttempts,
        cause: _lastError,
      );
      _publish(ObservationPhase.failed, error: exhausted);
      _failSlots(exhausted, StackTrace.current);
      return;
    }
    final delay = backoff.delayFor(_reconnectAttempts);
    _reconnectAttempts++;
    _retryTimer = Timer(delay, () {
      _retryTimer = null;
      if (_registry._disposed || _demand == 0 || _terminal || _cleanupFailed) {
        return;
      }
      _reconnectPending = false;
      _ensureSource();
    });
  }

  ({Future<void> future, List<ClientResourceId> resourceIds, _Source? source})
  _retireDemand() {
    if (_demand > 0) _demand--;
    if (_demand > 0) {
      return (
        future: Future<void>.value(),
        resourceIds: const <ClientResourceId>[],
        source: null,
      );
    }
    final source = _source;
    if (source == null) {
      _stopTimers();
      _registry._forget(this);
      return (
        future: Future<void>.value(),
        resourceIds: const <ClientResourceId>[],
        source: null,
      );
    }
    _seal(source);
    final resourceIds = source.acquisition.isClosed
        ? const <ClientResourceId>[]
        : List<ClientResourceId>.unmodifiable([source.acquisition.resourceId]);
    return (
      future: _enqueue(() => _joinRetirement(source)),
      resourceIds: resourceIds,
      source: source,
    );
  }

  Future<void> _retryRetirement(_Source? source) {
    if (source == null) return Future<void>.value();
    return _enqueue(() => _joinRetirement(source, retry: true));
  }

  Future<void> _joinRetirement(_Source source, {bool retry = false}) async {
    try {
      await (retry
          ? source.acquisition.retryClose()
          : source.acquisition.close());
    } catch (error, stack) {
      // The resource keeps its identity; no replacement is opened for it.
      _cleanupFailed = true;
      _publish(ObservationPhase.failed, error: error);
      _failSlots(error, stack);
      Error.throwWithStackTrace(error, stack);
    }
    _cleanupFailed = false;
    _finishRetirement(source);
  }

  void _finishRetirement(_Source source) {
    if (!identical(_source, source)) return;
    _source = null;
    _retiring = false;
    if (_demand == 0) {
      _stopTimers();
      _registry._forget(this);
      return;
    }
    if (_terminal || _cleanupFailed) return;
    // A new demand or a reconnect only opens after the old resource joined.
    if (_reconnectPending) {
      _scheduleReconnect();
      return;
    }
    _ensureSource();
  }

  void _reconcile() {
    final source = _source;
    if (source != null) {
      if (!_retiring) return;
      _registry._observeBackground(_enqueue(() => _joinRetirement(source)));
      return;
    }
    if (_demand == 0 || _terminal) return;
    _cleanupFailed = false;
    _reopenBlocked = false;
    if (_reconnectPending) {
      _scheduleReconnect();
      return;
    }
    _ensureSource();
  }

  void _sealForShutdown() {
    _demand = 0;
    _terminal = true;
    _reconnectPending = false;
    _stopTimers();
    final source = _source;
    if (source != null) {
      _seal(source);
      // The real handle leaves the counts only after its close really joined;
      // a failed cleanup keeps the original identity for retryCleanup.
      _registry._observeBackground(_enqueue(() => _joinRetirement(source)));
    }
    if (_state.value.phase != ObservationPhase.deleted) {
      // A permanent deletion is never overwritten by an explicit close.
      _publish(ObservationPhase.closed, clearError: true);
      _deliver(
        const ObservationClosedFrame<Object>(
          origin: ObservationCloseOrigin.local,
        ),
      );
    }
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
      final retirement = _entry._retireDemand();
      _retired = retirement.source;
      _retirementResourceIds = retirement.resourceIds;
      completion.complete(_settle(retirement.future, result));
    } else {
      // A retry rejoins the captured old resource; it never opens another.
      completion.complete(_settle(_entry._retryRetirement(_retired), result));
    }
    return result;
  }

  /// Withdraws this demand's own synchronous state before any close is joined.
  void withdraw() {}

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

final class _StateDemand extends _Demand implements ObservationStateDemand {
  _StateDemand(super.entry);

  @override
  ValueObservation<ObservationState<Object>> get state => _entry._state;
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

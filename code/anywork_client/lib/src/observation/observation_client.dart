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
import 'observation_registry.dart';
import 'observation_state.dart';
import 'observation_transport.dart';

/// Typed observation of owner-backed product data.
///
/// The client exposes data-type generics only. It never exposes a channel, a
/// descriptor, a per-type factory or a native handle: [T] selects an explicit
/// binding, and the binding validates the key and builds the single typed
/// request handed to the transport.
final class ObservationClient {
  /// Creates one client instance with its own shared registry.
  ///
  /// The explicit [bindings] are checked and frozen before the scope is created.
  ObservationClient({
    required Iterable<ObservationBinding<Object>> bindings,
    required ObservationTransport transport,
    required ClientScope scope,
    String owner = 'observation',
    int frameCapacity = 32,
    ReconnectBackoff backoff = const ReconnectBackoff(),
  }) : _bindings = _indexBindings(bindings),
       _frameCapacity = _positiveCapacity(frameCapacity),
       _registry = ObservationRegistry(
         scope: scope,
         transport: transport,
         owner: owner,
         backoff: backoff,
       );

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

  static int _positiveCapacity(int capacity) {
    if (capacity <= 0) throw ArgumentError.value(capacity, 'frameCapacity');
    return capacity;
  }

  final Map<Type, ObservationBinding<Object>> _bindings;
  final int _frameCapacity;
  final ObservationRegistry _registry;

  /// The number of logical observations that currently hold a native source.
  int get openSourceCount => _registry.openSourceCount;

  /// The number of logical observations that currently exist.
  int get entryCount => _registry.entryCount;

  /// Observes an export with an authoritative state baseline.
  ///
  /// The demand is registered synchronously, so the returned lease already
  /// carries the state of the same registration transaction. Only a latest
  /// export can be observed this way.
  ObservationLease<T> observe<T extends Object>([Object? key]) {
    final binding = _bindingFor(T);
    if (binding.delivery != ObservationDelivery.latest) {
      throw ObservationDeliveryRejected(
        exportId: binding.exportId,
        delivery: binding.delivery,
        entryPoint: 'observe',
      );
    }
    final normalized = _normalizeKey<T>(binding, key);
    return ObservationLease<T>._(_registry.acquireState(binding, normalized));
  }

  /// Streams the values of a latest or broadcast export.
  ///
  /// A baseline-dependent patch export is rejected: its version contract can
  /// only be honoured by [frames].
  Stream<T> subscribe<T extends Object>([Object? key]) {
    final binding = _bindingFor(T);
    if (binding.delivery == ObservationDelivery.patch) {
      throw ObservationDeliveryRejected(
        exportId: binding.exportId,
        delivery: binding.delivery,
        entryPoint: 'subscribe',
      );
    }
    final normalized = _normalizeKey<T>(binding, key);
    return _ObservationStream<T>(
      registry: _registry,
      binding: binding,
      key: normalized,
      capacity: _frameCapacity,
      project: _valueFrame<T>,
    );
  }

  /// Streams the typed frames of an export, including its version contract.
  Stream<ObservationFrame<T>> frames<T extends Object>([Object? key]) =>
      _frames<T>(_bindingFor(T), key);

  /// Continues a patch observation from a baseline obtained by its consumer.
  ///
  /// The cursor must match the open source at registration; otherwise the
  /// stream follows normal snapshot/resync admission. No other observer or
  /// source is restarted by this subscription.
  Stream<ObservationFrame<T>> framesFrom<T extends Object>(
    ResourceStamp baseline, [
    Object? key,
  ]) {
    final binding = _bindingFor(T);
    if (binding.delivery != ObservationDelivery.patch) {
      throw ObservationDeliveryRejected(
        exportId: binding.exportId,
        delivery: binding.delivery,
        entryPoint: 'framesFrom',
      );
    }
    return _frames<T>(binding, key, resumeFrom: baseline);
  }

  Stream<ObservationFrame<T>> _frames<T extends Object>(
    ObservationBinding<Object> binding,
    Object? key, {
    ResourceStamp? resumeFrom,
  }) => _ObservationStream<ObservationFrame<T>>(
    registry: _registry,
    binding: binding,
    key: _normalizeKey<T>(binding, key),
    capacity: _frameCapacity,
    project: _typedFrame<T>,
    resumeFrom: resumeFrom,
  );

  /// Number of live demands for this exact export and scope.
  int demandCount<T extends Object>([Object? key]) {
    final binding = _bindingFor(T);
    return _registry.demandCount(binding, _normalizeKey<T>(binding, key));
  }

  /// Restarts a demanded non-deleted source after joining its old handle.
  void retry<T extends Object>([Object? key]) {
    final binding = _bindingFor(T);
    _registry.retry(binding, _normalizeKey<T>(binding, key));
  }

  /// Seals every observation of this client and reports unsettled cleanup.
  ///
  /// Only the dedicated child scope of this client is closed; the injected
  /// parent scope and its other resources stay untouched.
  Future<CloseReport> close({required ClientCloseBudget budget}) =>
      _registry.close(budget: budget);

  /// Retries failed cleanup on the original resources and resumes demand.
  Future<CloseReport> retryCleanup({required ClientCloseBudget budget}) =>
      _registry.retryCleanup(budget: budget);

  ObservationBinding<Object> _bindingFor(Type valueType) {
    final binding = _bindings[valueType];
    if (binding == null) throw ObservationBindingMissing(valueType);
    return binding;
  }

  Object? _normalizeKey<T extends Object>(
    ObservationBinding<Object> binding,
    Object? key,
  ) {
    try {
      return binding.normalizeKey(key);
    } on ObservationKeyRejected {
      rethrow;
    } on ArgumentError catch (error) {
      throw ObservationKeyRejected(
        exportId: binding.exportId,
        valueType: T,
        reason: '$error',
      );
    }
  }
}

/// One observer's demand for the shared latest state of an observation.
///
/// The lease exposes the shared mirror, not a private copy; releasing it
/// withdraws only this demand.
final class ObservationLease<T extends Object> implements ClientLease {
  ObservationLease._(this._demand);

  final ObservationStateDemand _demand;
  void Function()? _onRelease;

  /// The state of the same synchronous registration transaction.
  ObservationState<T> get current => _typedState<T>(_demand.state.value);

  /// A revocable view of the shared mirror, scoped to this lease.
  ValueObservation<ObservationState<T>> get state =>
      _TypedState<T>(_demand.state);

  @override
  List<ClientResourceId> get retirementResourceIds =>
      _demand.retirementResourceIds;

  /// Withdraws this demand and joins any retirement it caused.
  ///
  /// The old epoch is sealed and the native close is requested synchronously;
  /// the returned future joins the real close acknowledgement and never
  /// assumes that closing has already completed.
  @override
  Future<void> release() {
    final release = _demand.release();
    final detached = _onRelease;
    _onRelease = null;
    detached?.call();
    return release;
  }
}

/// Attaches an SDK read-model projection to the lifetime of its demand.
void onObservationRelease(
  ObservationLease<Object> lease,
  void Function() detach,
) {
  lease._onRelease = detach;
}

final class _TypedState<T extends Object>
    implements ValueObservation<ObservationState<T>> {
  _TypedState(this._source);

  final ValueObservation<ObservationState<Object>> _source;

  @override
  ObservationState<T> get value => _typedState<T>(_source.value);

  @override
  Observation watch(
    void Function(ObservationState<T>) listener, {
    bool fireImmediately = false,
  }) => _source.watch(
    (state) => listener(_typedState<T>(state)),
    fireImmediately: fireImmediately,
  );

  @override
  LatestWatch<ObservationState<T>> watchLatest(
    void Function(ObservationState<T>) listener,
  ) {
    final watch = _source.watchLatest(
      (state) => listener(_typedState<T>(state)),
    );
    return LatestWatch<ObservationState<T>>(
      value: _typedState<T>(watch.value),
      observation: watch.observation,
    );
  }

  @override
  Future<ObservationState<T>> waitFor(
    bool Function(ObservationState<T>) predicate,
  ) => _source
      .waitFor((state) => predicate(_typedState<T>(state)))
      .then((state) => _typedState<T>(state));
}

/// One bounded subscription path, independent of its public projection.
final class _ObservationStream<S extends Object> extends Stream<S> {
  const _ObservationStream({
    required this.registry,
    required this.binding,
    required this.key,
    required this.capacity,
    required this.project,
    this.resumeFrom,
  });

  final ObservationRegistry registry;
  final ObservationBinding<Object> binding;
  final Object? key;
  final int capacity;
  final ResourceStamp? resumeFrom;
  final S? Function(ObservationFrame<Object>) project;

  @override
  StreamSubscription<S> listen(
    void Function(S)? onData, {
    Function? onError,
    void Function()? onDone,
    bool? cancelOnError,
  }) {
    final demand = registry.acquireFrames(
      binding,
      key,
      capacity: capacity,
      resumeFrom: resumeFrom,
    );
    final slot = demand.slot;
    final controller = StreamController<S>(sync: true);
    Future<void>? retirement;

    Future<void> release() => retirement ??= demand.release();

    controller.onCancel = () {
      // Implicit cancel must not leave an unhandled close failure. The scope
      // retains the failed identity; explicit cancel joins the same Future.
      unawaited(
        release().then<void>(
          (_) {},
          onError: (Object error, StackTrace stack) {
            log(
              'observation_stream_release_failed error=$error',
              stackTrace: stack,
            );
          },
        ),
      );
    };

    final inner = controller.stream.listen(
      onData,
      onError: onError,
      onDone: onDone,
      cancelOnError: cancelOnError,
    );
    scheduleMicrotask(() {
      slot.attach(
        onFrame: (frame) {
          final S? value;
          try {
            value = project(frame);
          } catch (error, stack) {
            controller.addError(error, stack);
            return;
          }
          if (value != null) controller.add(value);
        },
        onError: controller.addError,
        onDone: () => unawaited(controller.close()),
      );
    });
    return _SlotSubscription(
      inner: inner,
      slot: slot,
      onCancel: () {
        unawaited(inner.cancel());
        return release();
      },
    );
  }
}

T? _valueFrame<T extends Object>(ObservationFrame<Object> frame) =>
    switch (frame) {
      ObservationSnapshotFrame<Object>(:final value) ||
      ObservationEventFrame<Object>(:final value) => value as T,
      ObservationLaggedFrame<Object>(:final missed, :final origin) =>
        throw ObservationLagged(missed: missed, origin: origin),
      ObservationResyncRequiredFrame<Object>() =>
        throw const ObservationResyncRequired(),
      ObservationDeletedFrame<Object>(:final stamp) => throw ObservationDeleted(
        stamp: stamp,
      ),
      ObservationClosedFrame<Object>() => null,
      ObservationPatchFrame<Object>() => throw StateError(
        'Patch on value stream',
      ),
    };

/// A subscription whose pause state drives the bounded slot.
///
/// The inner subscription's own counted pause is the authority: the slot only
/// delivers while the inner subscription is not paused, so a nested pause can
/// never fall back to the unbounded default pause buffer.
final class _SlotSubscription<S> implements StreamSubscription<S> {
  _SlotSubscription({
    required StreamSubscription<S> inner,
    required ObservationFrameSlot<Object> slot,
    required Future<void> Function() onCancel,
  }) : _inner = inner,
       _slot = slot,
       _onCancel = onCancel;

  final StreamSubscription<S> _inner;
  final ObservationFrameSlot<Object> _slot;
  final Future<void> Function() _onCancel;
  bool _cancelled = false;

  @override
  Future<void> cancel() {
    _cancelled = true;
    return _onCancel();
  }

  @override
  void onData(void Function(S)? handleData) => _inner.onData(handleData);

  @override
  void onError(Function? handleError) => _inner.onError(handleError);

  @override
  void onDone(void Function()? handleDone) => _inner.onDone(handleDone);

  @override
  void pause([Future<void>? resumeSignal]) {
    // Stop admitting into the controller before the inner subscription can
    // start buffering.
    _slot.pause();
    _inner.pause(resumeSignal);
    if (resumeSignal != null) {
      // A signal that completes with an error resumes the subscription too.
      unawaited(
        resumeSignal.then<void>(
          (_) => _syncSlot(),
          onError: (Object _, StackTrace _) => _syncSlot(),
        ),
      );
    }
  }

  @override
  void resume() {
    _inner.resume();
    _syncSlot();
  }

  @override
  bool get isPaused => _inner.isPaused;

  @override
  Future<E> asFuture<E>([E? futureValue]) => _inner.asFuture(futureValue);

  void _syncSlot() {
    if (_cancelled) return;
    if (_inner.isPaused) {
      _slot.pause();
    } else {
      _slot.resume();
    }
  }
}

ObservationState<T> _typedState<T extends Object>(
  ObservationState<Object> state,
) => ObservationState<T>(
  phase: state.phase,
  value: state.value as T?,
  stamp: state.stamp,
  terminalStamp: state.terminalStamp,
  error: state.error,
);

ObservationFrame<T> _typedFrame<T extends Object>(
  ObservationFrame<Object> frame,
) {
  return switch (frame) {
    ObservationSnapshotFrame<Object>(:final stamp, :final value) =>
      ObservationSnapshotFrame<T>(stamp: stamp, value: value as T),
    ObservationEventFrame<Object>(:final value) => ObservationEventFrame<T>(
      value as T,
    ),
    ObservationPatchFrame<Object>(:final expected, :final next, :final value) =>
      ObservationPatchFrame<T>(
        expected: expected,
        next: next,
        value: value as T,
      ),
    ObservationLaggedFrame<Object>(:final missed, :final origin) =>
      ObservationLaggedFrame<T>(missed: missed, origin: origin),
    ObservationResyncRequiredFrame<Object>() =>
      ObservationResyncRequiredFrame<T>(),
    ObservationDeletedFrame<Object>(:final stamp) => ObservationDeletedFrame<T>(
      stamp: stamp,
    ),
    ObservationClosedFrame<Object>(:final origin) => ObservationClosedFrame<T>(
      origin: origin,
    ),
  };
}

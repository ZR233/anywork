import 'dart:async';
import 'dart:developer' show log;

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
/// descriptor, a per-type factory or a native handle: [T] selects the generated
/// binding, and the binding validates the key and builds the single typed
/// request handed to the transport.
final class ObservationClient {
  /// Creates one client instance with its own shared registry.
  ///
  /// [bindings] is the generated immutable `Type` → binding table of this SDK
  /// build. Duplicate bindings for one nominal type are rejected by the
  /// generator; the client performs no duplicate detection of its own.
  ObservationClient({
    required Map<Type, ObservationBinding<Object>> bindings,
    required ObservationTransport transport,
    required ClientScope scope,
    String owner = 'observation',
    int frameCapacity = 32,
    ReconnectBackoff backoff = const ReconnectBackoff(),
  }) : _bindings = bindings,
       _frameCapacity = frameCapacity,
       _registry = ObservationRegistry(
         scope: scope,
         transport: transport,
         owner: owner,
         backoff: backoff,
       ) {
    if (frameCapacity <= 0) {
      throw ArgumentError.value(
        frameCapacity,
        'frameCapacity',
        'must be positive',
      );
    }
    // The registry identifies a shared observation by its export id, so two
    // bindings of one table may never declare the same id.
    final exportIds = <String>{};
    for (final binding in bindings.values) {
      if (!exportIds.add(binding.exportId)) {
        throw StateError(
          'Duplicate observation export id: ${binding.exportId}',
        );
      }
    }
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
    return ObservationLease<T>._(
      _registry.acquireState(binding, normalized),
      binding.exportId,
    );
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
    return _ValueStream<T>(
      registry: _registry,
      binding: binding,
      key: normalized,
      capacity: _frameCapacity,
    );
  }

  /// Streams the typed frames of an export, including its version contract.
  Stream<ObservationFrame<T>> frames<T extends Object>([Object? key]) {
    final binding = _bindingFor(T);
    final normalized = _normalizeKey<T>(binding, key);
    return _FrameStream<T>(
      registry: _registry,
      binding: binding,
      key: normalized,
      capacity: _frameCapacity,
    );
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
    } catch (error) {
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
  ObservationLease._(this._demand, this._exportId);

  final ObservationStateDemand _demand;
  final String _exportId;

  /// The state of the same synchronous registration transaction.
  ObservationState<T> get current =>
      _typedState<T>(_demand.state.value, _exportId);

  /// The shared latest mirror of this observation.
  ValueObservation<ObservationState<T>> get state =>
      _TypedState<T>(_demand.state, _exportId);

  @override
  List<ClientResourceId> get retirementResourceIds =>
      _demand.retirementResourceIds;

  /// Withdraws this demand and joins any retirement it caused.
  ///
  /// The old epoch is sealed and the native close is requested synchronously;
  /// the returned future joins the real close acknowledgement and never
  /// assumes that closing has already completed.
  @override
  Future<void> release() => _demand.release();
}

final class _TypedState<T extends Object>
    implements ValueObservation<ObservationState<T>> {
  _TypedState(this._source, this._exportId);

  final ValueObservation<ObservationState<Object>> _source;
  final String _exportId;

  @override
  ObservationState<T> get value => _typedState<T>(_source.value, _exportId);

  @override
  Observation watch(
    void Function(ObservationState<T>) listener, {
    bool fireImmediately = false,
  }) => _source.watch(
    (state) => listener(_typedState<T>(state, _exportId)),
    fireImmediately: fireImmediately,
  );

  @override
  LatestWatch<ObservationState<T>> watchLatest(
    void Function(ObservationState<T>) listener,
  ) {
    final watch = _source.watchLatest(
      (state) => listener(_typedState<T>(state, _exportId)),
    );
    return LatestWatch<ObservationState<T>>(
      value: _typedState<T>(watch.value, _exportId),
      observation: watch.observation,
    );
  }

  @override
  Future<ObservationState<T>> waitFor(
    bool Function(ObservationState<T>) predicate,
  ) => _source
      .waitFor((state) => predicate(_typedState<T>(state, _exportId)))
      .then((state) => _typedState<T>(state, _exportId));
}

/// One demand's release, guarded so that every ending path releases once.
final class _DemandRelease {
  _DemandRelease(this._slot, this._demand);

  final ObservationFrameSlot<Object> _slot;
  final ObservationFrameDemand _demand;
  Future<void>? _releasing;

  /// Releases this demand exactly once, whatever ends the subscription.
  ///
  /// The returned future completes with the real cleanup failure of this
  /// release and is never swallowed here.
  Future<void> releaseOnce() {
    final pending = _releasing;
    if (pending != null) return pending;
    final future = _release();
    _releasing = future;
    return future;
  }

  Future<void> _release() async {
    _slot.cancel();
    await _demand.release();
  }
}

/// Records an automatic release failure without creating an unhandled error.
///
/// The owning scope keeps the original handle and failure for `retryCleanup`.
Future<void> _recordReleaseFailure(Future<void> release) => release.then<void>(
  (_) {},
  onError: (Object error, StackTrace stack) {
    log('observation_stream_release_failed error=$error', stackTrace: stack);
  },
);

final class _FrameStream<T extends Object> extends Stream<ObservationFrame<T>> {
  _FrameStream({
    required ObservationRegistry registry,
    required ObservationBinding<Object> binding,
    required Object? key,
    required int capacity,
  }) : _registry = registry,
       _binding = binding,
       _key = key,
       _capacity = capacity;

  final ObservationRegistry _registry;
  final ObservationBinding<Object> _binding;
  final Object? _key;
  final int _capacity;

  @override
  StreamSubscription<ObservationFrame<T>> listen(
    void Function(ObservationFrame<T>)? onData, {
    Function? onError,
    void Function()? onDone,
    bool? cancelOnError,
  }) {
    // The demand is registered synchronously, before any native read.
    final demand = _registry.acquireFrames(_binding, _key, capacity: _capacity);
    final slot = demand.slot;
    final release = _DemandRelease(slot, demand);
    final controller = StreamController<ObservationFrame<T>>(sync: true);

    void finish() {
      unawaited(controller.close());
      unawaited(_recordReleaseFailure(release.releaseOnce()));
    }

    // A cancelled inner subscription, including the cancellation that
    // `cancelOnError` performs, releases this demand exactly once.
    // A cancelled inner subscription, including the cancellation that
    // `cancelOnError` performs, releases this demand exactly once. The
    // controller never waits for that release, so a cleanup failure cannot
    // leave an automatic cancellation pending or unhandled; an explicit
    // `cancel()` propagates the real result through its own future.
    controller.onCancel = () {
      unawaited(_recordReleaseFailure(release.releaseOnce()));
      return Future<void>.value();
    };

    slot.attach(
      onFrame: (frame) {
        try {
          controller.add(_typedFrame<T>(frame, _binding.exportId));
        } catch (error, stack) {
          controller.addError(error, stack);
          finish();
          return;
        }
        if (frame is ObservationDeletedFrame<Object> ||
            (frame is ObservationClosedFrame<Object> &&
                frame.origin == ObservationCloseOrigin.local)) {
          finish();
        }
      },
      onError: (error, stack) {
        controller.addError(error, stack);
        // `cancelOnError` ends the subscription at this error.
        if (cancelOnError ?? false) {
          unawaited(_recordReleaseFailure(release.releaseOnce()));
        }
      },
    );

    late final StreamSubscription<ObservationFrame<T>> inner;
    inner = controller.stream.listen(
      onData,
      onError: onError,
      onDone: onDone,
      cancelOnError: cancelOnError,
    );

    return _SlotSubscription<ObservationFrame<T>>(
      inner: inner,
      slot: slot,
      onCancel: () {
        // The inner cancellation only stops delivery; its own future never
        // decides this result and is handled here so it cannot surface as an
        // unhandled error.
        unawaited(
          inner.cancel().then<void>(
            (_) {},
            onError: (Object _, StackTrace _) {},
          ),
        );
        // An explicit cancel reports the real cleanup failure of this release.
        return release.releaseOnce();
      },
    );
  }
}

final class _ValueStream<T extends Object> extends Stream<T> {
  _ValueStream({
    required ObservationRegistry registry,
    required ObservationBinding<Object> binding,
    required Object? key,
    required int capacity,
  }) : _registry = registry,
       _binding = binding,
       _key = key,
       _capacity = capacity;

  final ObservationRegistry _registry;
  final ObservationBinding<Object> _binding;
  final Object? _key;
  final int _capacity;

  @override
  StreamSubscription<T> listen(
    void Function(T)? onData, {
    Function? onError,
    void Function()? onDone,
    bool? cancelOnError,
  }) {
    final demand = _registry.acquireFrames(_binding, _key, capacity: _capacity);
    final slot = demand.slot;
    final release = _DemandRelease(slot, demand);
    final controller = StreamController<T>(sync: true);

    void finish() {
      unawaited(controller.close());
      unawaited(_recordReleaseFailure(release.releaseOnce()));
    }

    // A cancelled inner subscription, including the cancellation that
    // `cancelOnError` performs, releases this demand exactly once. The
    // controller never waits for that release, so a cleanup failure cannot
    // leave an automatic cancellation pending or unhandled; an explicit
    // `cancel()` propagates the real result through its own future.
    controller.onCancel = () {
      unawaited(_recordReleaseFailure(release.releaseOnce()));
      return Future<void>.value();
    };

    slot.attach(
      onFrame: (frame) {
        try {
          switch (frame) {
            case ObservationSnapshotFrame<Object>(:final value):
              controller.add(_typedValue<T>(value, _binding.exportId));
              break;
            case ObservationEventFrame<Object>(:final value):
              controller.add(_typedValue<T>(value, _binding.exportId));
              break;
            case ObservationLaggedFrame<Object>(:final missed, :final origin):
              controller.addError(
                ObservationLagged(missed: missed, origin: origin),
              );
              if (cancelOnError ?? false) {
                unawaited(_recordReleaseFailure(release.releaseOnce()));
              }
              break;
            case ObservationResyncRequiredFrame<Object>():
              controller.addError(const ObservationResyncRequired());
              break;
            case ObservationDeletedFrame<Object>(:final stamp):
              controller.addError(ObservationDeleted(stamp: stamp));
              finish();
              break;
            case ObservationClosedFrame<Object>(:final origin):
              // A source that ends while demand persists reconnects; only an
              // explicit local close ends this value stream.
              if (origin == ObservationCloseOrigin.local) finish();
              break;
            case ObservationPatchFrame<Object>():
              controller.addError(
                ObservationProtocolMismatch(
                  exportId: _binding.exportId,
                  reason: 'a patch frame on a value stream',
                ),
              );
              finish();
              break;
          }
        } catch (error, stack) {
          controller.addError(error, stack);
          finish();
        }
      },
      onError: (error, stack) {
        controller.addError(error, stack);
        if (cancelOnError ?? false) {
          unawaited(_recordReleaseFailure(release.releaseOnce()));
        }
      },
    );

    late final StreamSubscription<T> inner;
    inner = controller.stream.listen(
      onData,
      onError: onError,
      onDone: onDone,
      cancelOnError: cancelOnError,
    );

    return _SlotSubscription<T>(
      inner: inner,
      slot: slot,
      onCancel: () {
        // The inner cancellation only stops delivery; its own future never
        // decides this result and is handled here so it cannot surface as an
        // unhandled error.
        unawaited(
          inner.cancel().then<void>(
            (_) {},
            onError: (Object _, StackTrace _) {},
          ),
        );
        // An explicit cancel reports the real cleanup failure of this release.
        return release.releaseOnce();
      },
    );
  }
}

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
  String exportId,
) {
  final value = state.value;
  if (value != null && value is! T) {
    throw ObservationProtocolMismatch(
      exportId: exportId,
      reason: 'a state value of ${value.runtimeType}',
    );
  }
  return ObservationState<T>(
    phase: state.phase,
    value: value as T?,
    stamp: state.stamp,
    error: state.error,
  );
}

T _typedValue<T extends Object>(Object value, String exportId) {
  if (value is! T) {
    throw ObservationProtocolMismatch(
      exportId: exportId,
      reason: 'a frame value of ${value.runtimeType}',
    );
  }
  return value;
}

ObservationFrame<T> _typedFrame<T extends Object>(
  ObservationFrame<Object> frame,
  String exportId,
) {
  return switch (frame) {
    ObservationSnapshotFrame<Object>(:final stamp, :final value) =>
      ObservationSnapshotFrame<T>(
        stamp: stamp,
        value: _typedValue<T>(value, exportId),
      ),
    ObservationEventFrame<Object>(:final value) => ObservationEventFrame<T>(
      _typedValue<T>(value, exportId),
    ),
    ObservationPatchFrame<Object>(:final expected, :final next, :final value) =>
      ObservationPatchFrame<T>(
        expected: expected,
        next: next,
        value: _typedValue<T>(value, exportId),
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

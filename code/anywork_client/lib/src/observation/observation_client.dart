import 'dart:async';
import 'dart:developer' show log;

import '../contracts/stamps.dart';
import '../lifecycle/client_close_budget.dart';
import '../lifecycle/client_resource.dart';
import '../lifecycle/client_scope.dart';
import '../lifecycle/close_report.dart';
import '../lifecycle/reconnect_backoff.dart';
import 'latest_value.dart';
import 'observation_binding.dart' show ObservationBinding;
import 'observation_errors.dart';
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
    ReconnectBackoff backoff = const ReconnectBackoff(),
  }) : _registry = ObservationRegistry(
         bindings: bindings,
         scope: scope,
         transport: transport,
         owner: owner,
         backoff: backoff,
       );

  final ObservationRegistry _registry;

  /// The number of logical observations that currently hold a native source.
  int get openSourceCount => _registry.openSourceCount;

  /// The number of logical observations that currently exist.
  int get entryCount => _registry.entryCount;

  /// Registers demand synchronously and borrows the latest state.
  ObservationLease<T> observe<T extends Object>([Object? key]) {
    final binding = _registry.bindingFor(T);
    return ObservationLease<T>._(
      _registry.acquireState(binding, binding.requestFor(key)),
    );
  }

  /// Each subscription owns a lease and retains at most one pending value
  /// or recoverable error while paused, plus any terminal.
  Stream<T> subscribe<T extends Object>([Object? key]) {
    final binding = _registry.bindingFor(T);
    final request = binding.requestFor(key);
    return _LatestStream<T>(
      () => ObservationLease<T>._(_registry.acquireState(binding, request)),
    );
  }

  /// Number of live demands for this exact export and scope.
  int demandCount<T extends Object>([Object? key]) {
    final binding = _registry.bindingFor(T);
    return _registry.demandCount(binding, binding.normalizeKey(key));
  }

  /// Restarts a demanded non-deleted source after joining its old handle.
  void retry<T extends Object>([Object? key]) {
    final binding = _registry.bindingFor(T);
    _registry.retry(binding, binding.normalizeKey(key));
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
}

/// One observer's demand for the shared latest state of an observation.
///
/// The lease exposes the shared mirror, not a private copy; releasing it
/// withdraws only this demand.
final class ObservationLease<T extends Object> implements ClientLease {
  ObservationLease._(this._demand);

  final ObservationStateDemand _demand;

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
  Future<void> release() => _demand.release();
}

/// Attaches a shared SDK read-model projection to this lease. Only leases
/// that explicitly attach it keep it alive, not other borrows of the source.
void attachObservationProjection<T extends Object>(
  ObservationLease<T> lease,
  void Function(ObservationState<T>) Function() create,
  void Function() retire,
) {
  lease._demand.attachProjection(() {
    final update = create();
    return (state) => update(_typedState<T>(state));
  }, retire);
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

ObservationState<T> _typedState<T extends Object>(
  ObservationState<Object> state,
) => ObservationState<T>(
  phase: state.phase,
  value: state.value as T?,
  stamp: state.stamp,
  terminalStamp: state.terminalStamp,
  error: state.error,
);

/// Adapts the lease's synchronous mirror without feeding Dart's pause buffer.
/// A separate terminal cannot be overwritten by a newer publication.
final class _LatestStream<T extends Object> extends Stream<T> {
  const _LatestStream(this.acquire);

  final ObservationLease<T> Function() acquire;

  @override
  StreamSubscription<T> listen(
    void Function(T)? onData, {
    Function? onError,
    void Function()? onDone,
    bool? cancelOnError,
  }) {
    final lease = acquire();
    final controller = StreamController<T>(sync: true);
    ({T? value, Object? error, StackTrace? stack})? pending;
    ({Object? error, StackTrace? stack})? terminal;
    var draining = false;
    ResourceStamp? seen;

    void drain() {
      if (draining || controller.isPaused || !controller.hasListener) return;
      draining = true;
      try {
        while (!controller.isPaused && controller.hasListener) {
          if (pending case final item?) {
            pending = null;
            if (item.error case final error?) {
              controller.addError(error, item.stack);
            } else {
              controller.add(item.value!);
            }
          } else if (terminal case final end?) {
            terminal = null;
            // A handler may pause the subscription while receiving this error.
            // The controller then retains only the one done notification.
            if (end.error case final error?)
              controller.addError(error, end.stack);
            unawaited(controller.close());
            return;
          } else {
            return;
          }
        }
      } finally {
        draining = false;
      }
    }

    void update(ObservationState<T> state, {bool initial = false}) {
      if (terminal != null || controller.isClosed) return;
      final stack = lease._demand.errorStack;
      if (lease._demand.isTerminal) {
        terminal = (
          error: switch (state.phase) {
            ObservationPhase.deleted => ObservationDeleted(
              stamp: state.terminalStamp!,
            ),
            ObservationPhase.failed => state.error,
            _ => null,
          },
          stack: stack,
        );
      } else if (state.error case final error?) {
        pending = (value: null, error: error, stack: stack);
      } else if ((state.value, state.stamp) case (final value?, final stamp?)
          when stamp != seen &&
              (initial || state.phase == ObservationPhase.ready)) {
        seen = stamp;
        pending = (value: value, error: null, stack: null);
      }
      if (!initial) drain();
    }

    final watch = lease.state.watch(update);
    update(lease.current, initial: true);
    controller.onResume = drain;
    controller.onCancel = () {
      watch.cancel();
      final retirement = lease.release();
      // Implicit cancels have no caller to join; the scope still retains the
      // original failed identity. Explicit cancel receives the same failure.
      unawaited(
        retirement.then<void>(
          (_) {},
          onError: (Object error, StackTrace stack) {
            log(
              'observation_stream_release_failed error=$error',
              stackTrace: stack,
            );
          },
        ),
      );
      return retirement;
    };
    final subscription = controller.stream.listen(
      onData,
      onError: onError,
      onDone: onDone,
      cancelOnError: cancelOnError,
    );
    scheduleMicrotask(drain);
    return subscription;
  }
}

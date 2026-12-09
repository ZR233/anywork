import 'dart:async';
import 'dart:io';

import 'package:anywork/src/app/app_composition.dart';
import 'package:anywork/src/app/studio_shutdown.dart';
import 'package:anywork/src/rust/api/studio/observation.dart'
    show BridgeObservationHandle;
import 'package:anywork/src/rust/api/studio/observation/types.dart';
import 'package:anywork_client/observations.dart';
import 'package:anywork_client/studio_client.dart';
import 'package:flutter_rust_bridge/flutter_rust_bridge_for_generated.dart'
    show BaseHandler, NormalTask;
import 'package:flutter_test/flutter_test.dart';
import 'package:integration_test/integration_test.dart';
import 'package:path/path.dart' as p;

const _modeId = 'mode.native-observation-probe';
const _modeName = 'Native observation probe';

void main() {
  IntegrationTestWidgetsFlutterBinding.ensureInitialized();

  testWidgets('Native mode catalog shares demand, joins close and reopens', (
    _,
  ) async {
    await _requireIsolatedHome();
    final bridge = _CatalogBridgeProbe();
    final graph = createProductionAppGraph(bridgeHandler: bridge);
    final client = graph.client;
    final observations = client.observations;
    Future<StudioExitReport>? shutdown;
    Future<StudioExitReport> close() => shutdown ??= runStudioShutdown(
      client.transport,
      (_) {},
      remainingMs: 30000,
      closeClient: (budget) => graph.close(budget: budget),
      closeRoot: graph.closeLifecycleRoot,
    );
    // On assertion failure, still join the real product shutdown.
    addTearDown(() async {
      final report = (await close()).shutdown;
      expect(report.issues, isEmpty);
      expect(report.isClean, isTrue);
      expect(report.persistence, isA<DrainedStudioPendingPersistence>());
    });

    // Do not mount the shell or bootstrap the SDK's permanent app demands.
    // The first observation starts the native runtime through production FRB.
    final raw = client.observe<ThreadModeCatalogView>();
    final projected = client.channels.observeThreadModeCatalog();
    expect(observations.demandCount<ThreadModeCatalogView>(), 2);
    final initial = await _ready(raw);
    final initialProjection = await _within(
      client.modeCatalog.source.waitFor((state) => state.loaded),
      'initial catalog projection',
    );
    expect(initialProjection.revision, initial.value!.revision);
    expect(_modeNameIn(initial.value), isNull);
    expect(_modeNameIn(initialProjection.value), isNull);
    expect(bridge.catalogs, hasLength(1));
    final first = bridge.catalogs.single;
    final readingBeforeUpdate = await first.pendingNext();
    expect(readingBeforeUpdate.completed, isFalse);

    await raw.release();
    expect(observations.demandCount<ThreadModeCatalogView>(), 1);
    expect(first.closeRequests, 0);
    expect(readingBeforeUpdate.completed, isFalse);

    // The command goes straight to the real config owner; its reply is not
    // applied to the SDK store. Only observation can advance the projection.
    final saved = await _within(
      client.transport.saveThreadModeDefinition(
        const ModeDocument(
          definition: ModeDefinition(
            id: _modeId,
            displayName: _modeName,
            description: 'Isolated integration test mode.',
            order: 100,
            prompt: 'Observe the native mode catalog.',
          ),
        ),
        expectedRevision: 0, // No previous document in this isolated home.
        operationId: const OperationId('native-observation-probe-save'),
      ),
      'save mode through FRB',
    );
    final updated = await _within(
      client.modeCatalog.source.waitFor(
        (state) => state.revision > initialProjection.revision,
      ),
      'owner update on the surviving projected demand',
    );
    expect(readingBeforeUpdate.frame, isA<BridgeObservationFrame_Snapshot>());
    expect(updated.revision, saved.catalog.revision);
    expect(_modeNameIn(updated.value), _modeName);
    expect(_modeNameIn(projected.current.value), _modeName);
    expect(projected.current.stamp!.ownerEpoch, initial.stamp!.ownerEpoch);
    expect(
      projected.current.stamp!.revision,
      greaterThan(initial.stamp!.revision),
    );
    expect(bridge.catalogs.single, same(first));

    final updatedStamp = projected.current.stamp;
    final pendingAtRelease = await first.pendingNext();
    expect(pendingAtRelease, isNot(same(readingBeforeUpdate)));
    expect(pendingAtRelease.completed, isFalse);
    await _within(projected.release(), 'last demand joins native close');

    // Reacquire in the very next continuation; no delay, retry or frame pump.
    final reopened = client.observe<ThreadModeCatalogView>();
    first.expectJoined(pendingAtRelease);
    final fresh = await _ready(reopened);
    expect(bridge.catalogs, hasLength(2));
    expect(fresh.stamp, updatedStamp);
    expect(fresh.value!.revision, updated.revision);
    expect(_modeNameIn(fresh.value), _modeName);
    expect(observations.demandCount<ThreadModeCatalogView>(), 1);

    // Leave the renewed lease live and a genuine next outstanding when the
    // production shutdown coordinator seals admission and joins its owners.
    final second = bridge.catalogs.last;
    final pendingAtShutdown = await second.pendingNext();
    expect(pendingAtShutdown.completed, isFalse);
    final exit = await close();
    expect(exit.shutdown.isClean, isTrue);
    second.expectJoined(pendingAtShutdown);
    expect(bridge.catalogs, hasLength(2));
  });
}

Future<ObservationState<ThreadModeCatalogView>> _ready(
  ObservationLease<ThreadModeCatalogView> lease,
) async {
  final state = await _within(
    lease.state.waitFor((state) => state.phase != ObservationPhase.connecting),
    'initial mode catalog snapshot',
  );
  expect(state.phase, ObservationPhase.ready, reason: '${state.error}');
  expect(state.value, isNotNull);
  expect(state.stamp, isNotNull);
  return state;
}

String? _modeNameIn(ThreadModeCatalogView? catalog) => catalog?.modes
    .where((mode) => mode.id == _modeId)
    .singleOrNull
    ?.displayName;

Future<T> _within<T>(Future<T> future, String stage) => future.timeout(
  const Duration(seconds: 30),
  onTimeout: () => throw TimeoutException(stage),
);

Future<void> _requireIsolatedHome() async {
  final sandbox = Platform.environment['ANYWORK_OBSERVATION_SANDBOX'];
  final home = Platform.environment['ANYWORK_HOME'];
  if (sandbox == null || !p.isAbsolute(sandbox) || home == null) {
    throw StateError(
      'Supply a fresh ANYWORK_OBSERVATION_SANDBOX and ANYWORK_HOME',
    );
  }
  final root = await Directory(sandbox).resolveSymbolicLinks();
  final expected = p.join(root, 'studio-home');
  expect(p.equals(home, expected), isTrue, reason: 'Isolated Studio home');
  // The desktop runner claims the home before Dart starts; it may already
  // have created studio/runtime.lock and startup diagnostics, but no user data.
  expect(
    await FileSystemEntity.type(expected, followLinks: false),
    FileSystemEntityType.directory,
  );
  await for (final entry in Directory(expected).list(followLinks: false)) {
    expect(entry, isA<Directory>());
    expect(p.basename(entry.path), 'studio', reason: 'Use a fresh sandbox');
  }
}

/// Watches the official handler's real requests/results. No calls or return
/// values are substituted, and no synthetic frame wakes a pending read.
final class _CatalogBridgeProbe extends BaseHandler {
  final catalogs = <_CatalogHandleCalls>[];
  final _byHandle =
      Map<BridgeObservationHandle, _CatalogHandleCalls>.identity();

  @override
  Future<S> executeNormal<S, E extends Object>(NormalTask<S, E> task) {
    final response = super.executeNormal(task);
    final argument = task.argValues.firstOrNull;
    switch ((task.constMeta.debugName, argument)) {
      case ('open_observation', BridgeObservationRequest_ThreadModeCatalog()):
        final calls = _CatalogHandleCalls();
        catalogs.add(calls);
        return response.then((handle) {
          _byHandle[handle as BridgeObservationHandle] = calls;
          return handle;
        });
      case (
            'BridgeObservationHandle_next',
            final BridgeObservationHandle handle,
          )
          when _byHandle.containsKey(handle):
        final next = _byHandle[handle]!.startedNext();
        return response
            .then((frame) {
              next.frame = frame as BridgeObservationFrame;
              return frame;
            })
            .whenComplete(() => next.completed = true);
      case (
            'BridgeObservationHandle_close',
            final BridgeObservationHandle handle,
          )
          when _byHandle.containsKey(handle):
        final calls = _byHandle[handle]!;
        calls.closeRequests++;
        return response.then((result) {
          calls.closeAcknowledged = true;
          return result;
        });
      default:
        return response;
    }
  }
}

final class _CatalogHandleCalls {
  _NextCall? _lastNext;
  Completer<_NextCall> _nextStarted = Completer<_NextCall>();
  int closeRequests = 0;
  bool closeAcknowledged = false;

  _NextCall startedNext() {
    final next = _NextCall();
    _lastNext = next;
    _nextStarted.complete(next);
    _nextStarted = Completer<_NextCall>();
    return next;
  }

  Future<_NextCall> pendingNext() async {
    if (_lastNext case final next? when !next.completed) return next;
    return _within(
      _nextStarted.future,
      'dispatch the next native catalog pull',
    );
  }

  void expectJoined(_NextCall pending) {
    expect(closeRequests, 1);
    expect(closeAcknowledged, isTrue, reason: 'FRB close ACK must be joined');
    expect(
      pending.completed,
      isTrue,
      reason: 'Pending FRB next must be joined',
    );
    expect(pending.frame, isA<BridgeObservationFrame_Closed>());
  }
}

final class _NextCall {
  bool completed = false;
  BridgeObservationFrame? frame;
}

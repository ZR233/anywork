import 'dart:async';
import 'dart:convert';

import 'package:anywork/src/app/studio_host_lifecycle.dart';
import 'package:anywork/src/app/studio_shutdown.dart';
import 'package:anywork/src/l10n/app_localizations.dart';
import 'package:anywork/src/rust/api/studio/types/runtime.dart' as frb_runtime;
import 'package:anywork/src/rust/api/studio/types/shutdown.dart' as native;
import 'package:anywork/src/rust/frb_generated.dart';
import 'package:anywork/src/shared/studio_driver_state.dart';
import 'package:anywork_client/studio_client.dart';
import 'package:anywork_client/lifecycle.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:flutter_riverpod/flutter_riverpod.dart';
import 'package:material_ui/material_ui.dart';

import '../support/frb_test_lifecycle.dart';
import '../support/recording_demo_transport.dart';

final class _ExitTransport extends RecordingDemoTransport {
  _ExitTransport({this.updateResult = _launched});

  final StudioUpdateHandoff updateResult;
  final entered = Completer<void>();
  final result = Completer<StudioExitReport>();
  StudioExitIntent? earlyIntent;
  String? earlyVersion;
  int beginCalls = 0;
  int shutdownCalls = 0;

  @override
  StudioUpdateHandoff observedUpdateHandoff = const NoStudioUpdateHandoff();

  @override
  Future<StudioUpdateHandoff> beginRuntimeExit({
    required int remainingMs,
    StudioExitIntent intent = StudioExitIntent.exit,
    String? updateVersion,
  }) async {
    await super.beginRuntimeExit(remainingMs: remainingMs);
    earlyIntent = intent;
    earlyVersion = updateVersion;
    beginCalls++;
    if (intent == StudioExitIntent.updateRestart) {
      observedUpdateHandoff = updateResult;
    }
    return observedUpdateHandoff;
  }

  @override
  Future<StudioExitReport> shutdownRuntime({
    required int remainingMs,
    List<StudioShutdownIssue> externalIssues = const [],
    bool externalDartResourcesReported = false,
  }) {
    shutdownCalls++;
    expect(externalIssues, isEmpty);
    entered.complete();
    return result.future;
  }
}

const _launched = LaunchedStudioUpdateHandoff(version: '2.0.0');
const _launchFailed = FailedStudioUpdateHandoff(
  code: 'installerLaunchFailed',
  message: 'Launch denied',
);

const _clean = StudioShutdownReport(
  outcome: StudioShutdownOutcome.clean,
  issues: [],
  persistence: DrainedStudioPendingPersistence(),
);

final class _EarlyExitBridge implements RustLibApi {
  _EarlyExitBridge({this.admission, this.finalReply, this.diagnosticsReply});

  final Completer<void>? admission;
  final Completer<native.BridgeExitReport>? finalReply;
  final Completer<void>? diagnosticsReply;
  final finalEntered = Completer<void>();
  final diagnosticsStarted = Completer<void>();
  final entered = <native.BridgeExitIntent>[];
  final finalized = <native.BridgeExitIntent>[];
  final receipt = Completer<native.BridgeUpdateHandoff>();
  native.BridgeExitIntent? accepted;
  native.BridgeUpdateHandoff? handoff;
  int attempts = 0;

  @override
  Future<native.BridgeUpdateHandoff>
  crateApiStudioHandlersLifecycleBeginRuntimeExit({
    required int remainingMs,
    required native.BridgeExitIntent intent,
  }) {
    entered.add(intent);
    if (admission case final gate?) {
      return gate.future.then((_) => _accept(intent));
    }
    accepted = intent;
    return receipt.future;
  }

  @override
  Future<native.BridgeExitReport>
  crateApiStudioHandlersLifecycleShutdownRuntime({
    required int remainingMs,
    required List<native.BridgeShutdownIssue> externalIssues,
    required native.BridgeExitIntent intent,
  }) async {
    finalized.add(intent);
    finalEntered.complete();
    if (finalReply case final reply?) return reply.future;
    return native.BridgeExitReport(
      shutdown: native.BridgeShutdownReport(
        outcome: native.BridgeShutdownOutcome.degraded,
        issues: externalIssues,
        resources: const [],
        persistence: const native.BridgePendingPersistence.unknown(),
      ),
      updateHandoff: _accept(intent),
    );
  }

  @override
  Future<void>
  crateApiStudioHandlersLifecycleFinishShutdownDiagnostics() async {
    diagnosticsStarted.complete();
    await diagnosticsReply?.future;
  }

  native.BridgeUpdateHandoff _accept(native.BridgeExitIntent intent) {
    return handoff ??= switch (accepted ??= intent) {
      native.BridgeExitIntent_Exit() =>
        const native.BridgeUpdateHandoff.notRequested(),
      native.BridgeExitIntent_UpdateRestart(:final version) => _launch(version),
    };
  }

  native.BridgeUpdateHandoff _launch(String version) {
    attempts++;
    return native.BridgeUpdateHandoff.launched(version: version);
  }

  @override
  dynamic noSuchMethod(Invocation invocation) => super.noSuchMethod(invocation);
}

Future<StudioShutdownProgressState> _mountShutdownOverlay(
  WidgetTester tester,
) async {
  final container = ProviderContainer();
  addTearDown(container.dispose);
  await tester.pumpWidget(
    UncontrolledProviderScope(
      container: container,
      child: const MaterialApp(
        locale: Locale('en'),
        supportedLocales: AppLocalizations.supportedLocales,
        localizationsDelegates: AppLocalizations.localizationsDelegates,
        home: StudioShutdownOverlay(child: SizedBox.shrink()),
      ),
    ),
  );
  return container.read(studioShutdownProgressStateProvider.notifier);
}

void main() {
  TestWidgetsFlutterBinding.ensureInitialized();

  testWidgets('ordinary exit shows the observed database close phase', (
    tester,
  ) async {
    final overlay = await _mountShutdownOverlay(tester);
    overlay.beginExit(null, false);
    await tester.pump();
    expect(find.text('Stopping subscriptions'), findsOneWidget);
    expect(find.text('Closing databases'), findsNothing);

    overlay.update(const ClosingStoresProgress());
    await tester.pump();
    expect(find.text('Stopping subscriptions'), findsNothing);
    expect(find.text('Closing databases'), findsOneWidget);
  });

  testWidgets(
    'update failure shows the version, a safe reason and how to retry',
    (tester) async {
      final overlay = await _mountShutdownOverlay(tester);
      overlay.beginExit('2.0.0', true);
      overlay.fail(
        const StudioExitReport(shutdown: _clean, updateHandoff: _launchFailed),
      );
      await tester.pump();
      expect(find.textContaining('version 2.0.0'), findsOneWidget);
      expect(
        find.textContaining('the system could not start it'),
        findsOneWidget,
      );
      expect(
        find.textContaining('Reopen the app and use Update'),
        findsOneWidget,
      );
      expect(find.textContaining(_launchFailed.message), findsNothing);
      overlay.update(const CancellingTurnsProgress());
      await tester.pump();
      expect(
        find.textContaining('Reopen the app and use Update'),
        findsOneWidget,
      );
      overlay.fail(
        const StudioExitReport(
          shutdown: _clean,
          updateHandoff: FailedStudioUpdateHandoff(
            code: 'installerOutcomeUnknown',
            message: 'raw diagnostic',
          ),
        ),
      );
      await tester.pump();
      expect(
        find.textContaining(
          'installation outcome for version 2.0.0 is unknown',
        ),
        findsOneWidget,
      );
      expect(
        find.textContaining('check the installed version'),
        findsOneWidget,
      );
      expect(
        find.textContaining('Reopen the app and use Update'),
        findsNothing,
      );
      expect(find.textContaining('Couldn’t start'), findsNothing);
      expect(find.textContaining('raw diagnostic'), findsNothing);
    },
  );

  for (final firstIntent in StudioExitIntent.values) {
    test(
      'exit competition keeps the first intent: ${firstIntent.name}',
      () async {
        final messenger =
            TestDefaultBinaryMessengerBinding.instance.defaultBinaryMessenger;
        var arms = 0;
        var shown = 0;
        int? exitCode;
        messenger.setMockMethodCallHandler(StudioHostLifecycle.channel, (
          call,
        ) async {
          if (call.method == 'beginExit') {
            arms++;
            return 30000;
          }
          if (call.method == 'showMainWindow') shown++;
          if (call.method == 'finishExit') {
            exitCode = (call.arguments as Map)['exitCode'] as int;
          }
          return null;
        });
        addTearDown(
          () => messenger.setMockMethodCallHandler(
            StudioHostLifecycle.channel,
            null,
          ),
        );
        final transport = _ExitTransport();
        final notices = <(String?, bool)>[];
        final phases = <StudioShutdownPhase>[];
        var closes = 0;
        var before = 0;
        StudioExitCoordinator.beforeExit = () async {
          before++;
        };
        addTearDown(() => StudioExitCoordinator.beforeExit = null);
        StudioExitCoordinator.install(
          StudioExitCoordinator(
            transport,
            (progress) => phases.add(progress.phase),
            onBeginExit: (version, restart) => notices.add((version, restart)),
            closeClient: (_) async {
              expect(transport.earlyIntent, firstIntent);
              expect(
                transport.earlyVersion,
                firstIntent == StudioExitIntent.updateRestart ? '2.0.0' : null,
              );
              expect(
                transport.observedUpdateHandoff,
                firstIntent == StudioExitIntent.updateRestart
                    ? same(_launched)
                    : isA<NoStudioUpdateHandoff>(),
                reason: 'Windows handoff must finish before Dart owner cleanup',
              );
              closes++;
              return CloseReport();
            },
          ),
        );
        final first = StudioExitCoordinator.requestExit(
          intent: firstIntent,
          updateVersion: '2.0.0',
        );
        expect(notices, [
          (
            firstIntent == StudioExitIntent.updateRestart ? '2.0.0' : null,
            firstIntent == StudioExitIntent.updateRestart,
          ),
        ]);
        final competing = StudioExitCoordinator.requestExit(
          intent: firstIntent == StudioExitIntent.exit
              ? StudioExitIntent.updateRestart
              : StudioExitIntent.exit,
          updateVersion: '3.0.0',
        );
        expect(competing, same(first));
        await transport.entered.future;
        expect(
          shown,
          firstIntent == StudioExitIntent.updateRestart ? 1 : 0,
          reason: 'An update exit must reveal its notice even from the tray',
        );
        transport.result.complete(const StudioExitReport(shutdown: _clean));
        await first;
        expect(arms, 1);
        expect(before, 1);
        expect(closes, 1);
        expect(transport.beginCalls, 1);
        expect(transport.shutdownCalls, 1);
        expect(phases, isNot(contains(StudioShutdownPhase.stopped)));
        expect(exitCode, 0);
      },
    );
  }

  final failuresList = [
    _clean,
    for (final persistence in const [
      DrainedStudioPendingPersistence(),
      PendingStudioPendingPersistence(count: 1),
      UnknownStudioPendingPersistence(),
    ])
      StudioShutdownReport(
        outcome: StudioShutdownOutcome.degraded,
        issues: const [
          StudioShutdownIssue(
            stage: 'persistence',
            code: 'shutdownTimeout',
            message: 'Saving did not finish',
            retryable: false,
            correlationId: 'exit-save-timeout',
          ),
        ],
        persistence: persistence,
      ),
  ];
  for (var index = 0; index < failuresList.length; index++) {
    final failure = failuresList[index];
    final checkVisibleInterval = index == 0;
    final displayBudget = checkVisibleInterval
        ? const Duration(milliseconds: 50)
        : Duration.zero;
    test(
      '${failure.outcome.name} (${failure.persistence.runtimeType}) update exit failure remains readable',
      () async {
        final messenger =
            TestDefaultBinaryMessengerBinding.instance.defaultBinaryMessenger;
        final methods = <String>[];
        int? exitCode;
        messenger.setMockMethodCallHandler(StudioHostLifecycle.channel, (
          call,
        ) async {
          methods.add(call.method);
          if (call.method == 'beginExit') return 30000;
          if (call.method == 'finishExit') {
            exitCode = (call.arguments as Map)['exitCode'] as int;
          }
          return null;
        });
        addTearDown(
          () => messenger.setMockMethodCallHandler(
            StudioHostLifecycle.channel,
            null,
          ),
        );
        final transport = _ExitTransport(
          updateResult: failure.isClean ? _launchFailed : _launched,
        );
        final failures = <StudioExitReport>[];
        DateTime? failedAt;
        final coordinator = StudioExitCoordinator(
          transport,
          (_) {},
          onFailure: (error) {
            failedAt = DateTime.now();
            failures.add(error);
          },
          failureDisplayDuration: displayBudget,
        );
        if (checkVisibleInterval) {
          expect(
            StudioExitCoordinator(transport, (_) {}).failureDisplayDuration,
            const Duration(milliseconds: 1200),
          );
        }
        StudioExitCoordinator.install(coordinator);
        final exit = StudioExitCoordinator.requestExit(
          intent: StudioExitIntent.updateRestart,
          updateVersion: '2.0.0',
        );
        await transport.entered.future;
        expect(transport.observedUpdateHandoff, same(transport.updateResult));
        transport.result.complete(StudioExitReport(shutdown: failure));
        await exit.timeout(const Duration(seconds: 4));
        expect(failures, hasLength(1));
        expect(failures.single.shutdown, same(failure));
        expect(failures.single.updateHandoff, same(transport.updateResult));
        if (checkVisibleInterval) {
          expect(
            DateTime.now().difference(failedAt!),
            greaterThanOrEqualTo(const Duration(milliseconds: 40)),
            reason:
                'The error needs a visible interval before the process exits',
          );
        }
        expect(exitCode, 1);
        expect(methods.where((method) => method == 'beginExit'), hasLength(1));
        expect(methods.last, 'finishExit');
      },
    );
  }

  for (final handoff in [_launched, _launchFailed]) {
    test(
      'cleanup timeout retains ${handoff.runtimeType} and reports unknown saves',
      () async {
        final messenger =
            TestDefaultBinaryMessengerBinding.instance.defaultBinaryMessenger;
        int? exitCode;
        messenger.setMockMethodCallHandler(StudioHostLifecycle.channel, (
          call,
        ) async {
          if (call.method == 'beginExit') return 2500;
          if (call.method == 'finishExit') {
            exitCode = (call.arguments as Map)['exitCode'] as int;
          }
          return null;
        });
        addTearDown(
          () => messenger.setMockMethodCallHandler(
            StudioHostLifecycle.channel,
            null,
          ),
        );
        final transport = _ExitTransport(updateResult: handoff);
        final failures = <StudioExitReport>[];
        StudioExitCoordinator.install(
          StudioExitCoordinator(
            transport,
            (_) {},
            onFailure: failures.add,
            failureDisplayDuration: Duration.zero,
          ),
        );
        final exit = StudioExitCoordinator.requestExit(
          intent: StudioExitIntent.updateRestart,
          updateVersion: '2.0.0',
        );
        await transport.entered.future;
        expect(transport.observedUpdateHandoff, same(handoff));
        await exit;
        transport.result.complete(const StudioExitReport(shutdown: _clean));
        expect(exitCode, 1);
        expect(transport.beginCalls, 1);
        expect(failures.single.updateHandoff, same(handoff));
        expect(
          failures.single.shutdown.persistence,
          isA<UnknownStudioPendingPersistence>(),
        );
        final report =
            (jsonDecode(StudioDriverState.snapshotJson())
                    as Map)['shutdownReport']
                as Map;
        expect(report['outcome'], 'degraded');
        expect(report['persistence'], 'unknown');
        expect((report['issues'] as List).single['code'], 'shutdownTimeout');
      },
    );
  }

  test('a late native receipt survives the early wait timeout without a second request', () async {
    final bridge = _EarlyExitBridge();
    final transport = TestFrbStudioTransport(mockApi: bridge);
    transport.runtime.debugOverrideInitialization(
      () async {},
      rustInitialized: true,
    );
    await expectLater(
      transport.beginRuntimeExit(
        remainingMs: 0,
        intent: StudioExitIntent.updateRestart,
        updateVersion: '2.0.0',
      ),
      throwsA(isA<TimeoutException>()),
    );
    expect(transport.observedUpdateHandoff, isA<NoStudioUpdateHandoff>());
    bridge.receipt.complete(
      const native.BridgeUpdateHandoff.launched(version: '2.0.0'),
    );
    await expectLater(
      transport.beginRuntimeExit(remainingMs: 1000),
      throwsA(isA<TimeoutException>()),
    );
    expect(
      transport.observedUpdateHandoff,
      isA<LaunchedStudioUpdateHandoff>().having(
        (handoff) => handoff.version,
        'version',
        '2.0.0',
      ),
    );
    expect(bridge.entered, const [
      native.BridgeExitIntent.updateRestart(version: '2.0.0'),
    ]);
  });

  for (final directExit in [false, true]) {
    test(
      'final RPC arrives before Rust accepts early RPC (direct exit: $directExit)',
      () async {
        final admission = Completer<void>();
        final bridge = _EarlyExitBridge(admission: admission);
        final transport = TestFrbStudioTransport(mockApi: bridge);
        transport.runtime.debugOverrideInitialization(
          () async {},
          rustInitialized: true,
        );
        transport.runtime.recordLifecycleCloseReport(CloseReport());

        if (!directExit) {
          await expectLater(
            transport.beginRuntimeExit(
              remainingMs: 0,
              intent: StudioExitIntent.updateRestart,
              updateVersion: '2.0.0',
            ),
            throwsA(isA<TimeoutException>()),
          );
        }
        final shutdown = transport.shutdownRuntime(
          remainingMs: directExit ? 0 : 1000,
        );
        final competing = transport.beginRuntimeExit(
          remainingMs: 1000,
          intent: StudioExitIntent.updateRestart,
          updateVersion: '3.0.0',
        );
        expect(
          bridge.accepted,
          isNull,
          reason: 'The early RPC has yet to reach the native latch',
        );
        await expectLater(competing, throwsA(isA<TimeoutException>()));
        final result = await shutdown;
        final first = directExit
            ? const native.BridgeExitIntent.exit()
            : const native.BridgeExitIntent.updateRestart(version: '2.0.0');
        expect(bridge.finalized, [first]);
        expect(bridge.accepted, first);
        expect(bridge.entered, [first]);
        expect(
          result.shutdown.persistence,
          isA<UnknownStudioPendingPersistence>(),
        );
        expect(result.shutdown.issues.single.code, 'timeout');
        expect(
          result.updateHandoff,
          directExit
              ? isA<NoStudioUpdateHandoff>()
              : isA<LaunchedStudioUpdateHandoff>().having(
                  (handoff) => handoff.version,
                  'version',
                  '2.0.0',
                ),
        );
        admission.complete();
        await Future<void>.delayed(Duration.zero);
        expect(bridge.attempts, directExit ? 0 : 1);
      },
    );
  }

  test('final handoff arriving in diagnostics reaches onFailure after cleanup timeout', () async {
    final messenger =
        TestDefaultBinaryMessengerBinding.instance.defaultBinaryMessenger;
    int? exitCode;
    messenger.setMockMethodCallHandler(StudioHostLifecycle.channel, (
      call,
    ) async {
      if (call.method == 'beginExit') return 3000;
      if (call.method == 'finishExit') {
        exitCode = (call.arguments as Map)['exitCode'] as int;
      }
      return null;
    });
    addTearDown(
      () =>
          messenger.setMockMethodCallHandler(StudioHostLifecycle.channel, null),
    );
    final finalReply = Completer<native.BridgeExitReport>();
    final diagnosticsReply = Completer<void>();
    final bridge = _EarlyExitBridge(
      finalReply: finalReply,
      diagnosticsReply: diagnosticsReply,
    );
    bridge.receipt.complete(const native.BridgeUpdateHandoff.notRequested());
    final transport = TestFrbStudioTransport(mockApi: bridge);
    transport.runtime.debugOverrideInitialization(
      () async {},
      rustInitialized: true,
    );
    transport.runtime.recordLifecycleCloseReport(CloseReport());
    final failures = <StudioExitReport>[];
    StudioExitCoordinator.install(
      StudioExitCoordinator(
        transport,
        (_) {},
        onFailure: failures.add,
        failureDisplayDuration: Duration.zero,
      ),
    );

    final exit = StudioExitCoordinator.requestExit(
      intent: StudioExitIntent.updateRestart,
      updateVersion: '2.0.0',
    );
    await bridge.finalEntered.future;
    await bridge.diagnosticsStarted.future;
    final timedOut = failures.single;
    expect(timedOut.updateHandoff, isA<NoStudioUpdateHandoff>());
    expect(timedOut.shutdown.outcome, StudioShutdownOutcome.degraded);
    expect(
      timedOut.shutdown.persistence,
      isA<UnknownStudioPendingPersistence>(),
    );
    expect(timedOut.shutdown.issues.single.code, 'shutdownTimeout');

    finalReply.complete(
      const native.BridgeExitReport(
        shutdown: native.BridgeShutdownReport(
          outcome: native.BridgeShutdownOutcome.clean,
          issues: [],
          resources: [],
          persistence: native.BridgePendingPersistence.drained(),
        ),
        updateHandoff: native.BridgeUpdateHandoff.failed(
          error: frb_runtime.BridgeStateError(
            code: 'installerOutcomeUnknown',
            message: 'No commit acknowledgement',
            retryable: false,
          ),
        ),
      ),
    );
    await Future<void>.delayed(Duration.zero);
    diagnosticsReply.complete();
    await exit;

    expect(failures, hasLength(2));
    expect(failures.last.shutdown, same(timedOut.shutdown));
    expect(
      failures.last.updateHandoff,
      isA<FailedStudioUpdateHandoff>().having(
        (handoff) => handoff.code,
        'code',
        'installerOutcomeUnknown',
      ),
    );
    expect(exitCode, 1);
    expect(bridge.entered, hasLength(1));
    expect(bridge.finalized, hasLength(1));
  });

  test('final NotRequested preserves the early native handoff', () async {
    final finalReply = Completer<native.BridgeExitReport>();
    final bridge = _EarlyExitBridge(finalReply: finalReply);
    bridge.receipt.complete(
      const native.BridgeUpdateHandoff.launched(version: '2.0.0'),
    );
    final transport = TestFrbStudioTransport(mockApi: bridge);
    transport.runtime.debugOverrideInitialization(
      () async {},
      rustInitialized: true,
    );
    transport.runtime.recordLifecycleCloseReport(CloseReport());

    final early = await transport.beginRuntimeExit(
      remainingMs: 1000,
      intent: StudioExitIntent.updateRestart,
      updateVersion: '2.0.0',
    );
    expect(early, isA<LaunchedStudioUpdateHandoff>());
    finalReply.complete(
      const native.BridgeExitReport(
        shutdown: native.BridgeShutdownReport(
          outcome: native.BridgeShutdownOutcome.degraded,
          issues: [],
          resources: [],
          persistence: native.BridgePendingPersistence.unknown(),
        ),
        updateHandoff: native.BridgeUpdateHandoff.notRequested(),
      ),
    );
    final report = await transport.shutdownRuntime(remainingMs: 1000);

    expect(transport.observedUpdateHandoff, same(early));
    expect(report.updateHandoff, same(early));
  });

  test(
    'shutdown report preserves resource failure and release independently',
    () async {
      final finalReply = Completer<native.BridgeExitReport>();
      final bridge = _EarlyExitBridge(finalReply: finalReply);
      bridge.receipt.complete(const native.BridgeUpdateHandoff.notRequested());
      final transport = TestFrbStudioTransport(mockApi: bridge);
      transport.runtime.debugOverrideInitialization(
        () async {},
        rustInitialized: true,
      );
      transport.runtime.recordLifecycleCloseReport(CloseReport());
      const writer = native.BridgeShutdownResourceId(
        domain: native.BridgeShutdownResourceDomain.history,
        ownerId: 'history-writer',
        agentId: 'agent-1',
        epoch: 'epoch-1',
        resourceId: 'history-1',
      );
      finalReply.complete(
        native.BridgeExitReport(
          shutdown: native.BridgeShutdownReport(
            outcome: native.BridgeShutdownOutcome.degraded,
            persistence: const native.BridgePendingPersistence.drained(),
            issues: const [
              native.BridgeShutdownIssue(
                stage: 'history',
                code: 'closeFailed',
                message: 'history close failed',
                retryable: false,
                correlationId: 'correlation-1',
              ),
            ],
            resources: [
              native.BridgeResourceCloseReport(
                resource: writer,
                operation: native.BridgeShutdownOperation.close,
                status: native.BridgeCloseStatus.failed,
                release: native.BridgeReleaseState.released,
                blockedBy: const [],
                issues: const [
                  native.BridgeResourceShutdownIssue(
                    code: native.BridgeShutdownIssueCode.storage,
                    sourceCode: 'closeFailed',
                    correlationId: 'correlation-1',
                    retryable: false,
                    message: 'history close failed',
                  ),
                ],
                elapsedMs: BigInt.from(10),
                remainingMs: BigInt.from(20),
              ),
              native.BridgeResourceCloseReport(
                resource: writer,
                operation: native.BridgeShutdownOperation.flushThrough,
                status: native.BridgeCloseStatus.timedOut,
                release: native.BridgeReleaseState.unknown,
                blockedBy: const [],
                issues: const [],
                elapsedMs: BigInt.from(30),
              ),
              native.BridgeResourceCloseReport(
                resource: const native.BridgeShutdownResourceId(
                  domain: native.BridgeShutdownResourceDomain.productDatabase,
                  ownerId: 'product',
                ),
                operation: native.BridgeShutdownOperation.close,
                status: native.BridgeCloseStatus.blocked,
                release: native.BridgeReleaseState.retained,
                blockedBy: const [writer],
                issues: const [],
                elapsedMs: BigInt.zero,
              ),
            ],
          ),
          updateHandoff: const native.BridgeUpdateHandoff.notRequested(),
        ),
      );

      final report = (await transport.shutdownRuntime(remainingMs: 1000))
          .shutdown;
      expect(report.outcome, StudioShutdownOutcome.degraded);
      expect(report.allowsCleanExit, isFalse);
      expect(report.persistence, isA<DrainedStudioPendingPersistence>());
      expect(report.issues.single.correlationId, 'correlation-1');

      final [failed, timedOut, blocked] = report.resources;
      expect(failed.operation, StudioShutdownOperation.close);
      expect(failed.status, StudioCloseStatus.failed);
      expect(failed.release, StudioReleaseState.released);
      expect(failed.blockedBy, isEmpty);
      expect((failed.elapsedMs, failed.remainingMs), (10, 20));
      final issue = failed.issues.single;
      expect(issue.code, StudioShutdownIssueCode.storage);
      expect(issue.sourceCode, 'closeFailed');
      expect(issue.correlationId, 'correlation-1');
      expect(issue.retryable, isFalse);
      expect(issue.message, 'history close failed');
      expect(timedOut.operation, StudioShutdownOperation.flushThrough);
      expect(timedOut.status, StudioCloseStatus.timedOut);
      expect(timedOut.release, StudioReleaseState.unknown);
      expect(blocked.status, StudioCloseStatus.blocked);
      expect(blocked.release, StudioReleaseState.retained);
      expect(blocked.issues, isEmpty);
      expect(blocked.remainingMs, isNull);
      final blocker = blocked.blockedBy.single;
      expect(blocker.domain, StudioShutdownResourceDomain.history);
      expect(blocker.ownerId, failed.resource.ownerId);
      expect(blocker.ownerId, 'history-writer');
      expect(blocker.agentId, 'agent-1');
      expect(blocker.epoch, 'epoch-1');
      expect(blocker.resourceId, 'history-1');
    },
  );

  test('repeated exit joins the first native deadline and all custom cleanup owners', () async {
    final messenger =
        TestDefaultBinaryMessengerBinding.instance.defaultBinaryMessenger;
    final arming = Completer<void>();
    final armed = Completer<int>();
    var beginCalls = 0;
    messenger.setMockMethodCallHandler(StudioHostLifecycle.channel, (
      call,
    ) async {
      if (call.method == 'beginExit') {
        beginCalls++;
        arming.complete();
        return armed.future;
      }
      return null;
    });
    addTearDown(
      () =>
          messenger.setMockMethodCallHandler(StudioHostLifecycle.channel, null),
    );
    final custom = Completer<void>();
    final client = Completer<CloseReport>();
    final clientEntered = Completer<ClientCloseBudget>();
    var closes = 0;
    final coordinator = StudioExitCoordinator(
      RecordingDemoTransport(),
      (_) {},
      shutdownOverride: () => custom.future,
      closeClient: (budget) {
        closes++;
        clientEntered.complete(budget);
        return client.future;
      },
    );
    final first = coordinator.cleanupOnly();
    await arming.future;
    expect(coordinator.cleanupOnly(), same(first));
    armed.complete(30000);
    final budget = await clientEntered.future;
    expect(budget.expired, isFalse);
    expect(budget.remaining <= const Duration(seconds: 28), isTrue);
    var finished = false;
    unawaited(
      first.then((_) {
        finished = true;
      }),
    );
    custom.complete();
    await Future<void>.value();
    expect(
      finished,
      isFalse,
      reason: 'Custom cleanup cannot bypass the Client owner',
    );
    client.complete(CloseReport());
    expect((await first).isClean, isTrue);
    expect(coordinator.cleanupOnly(), same(first));
    expect(beginCalls, 1);
    expect(closes, 1);
  });

  test(
    'beforeExit runs before cleanup and its failure does not block exit',
    () async {
      final messenger =
          TestDefaultBinaryMessengerBinding.instance.defaultBinaryMessenger;
      messenger.setMockMethodCallHandler(StudioHostLifecycle.channel, (
        call,
      ) async {
        if (call.method == 'beginExit') return 30000;
        return null;
      });
      var hookCalls = 0;
      StudioExitCoordinator.beforeExit = () async {
        hookCalls++;
        throw StateError('tray dispose failed');
      };
      addTearDown(() {
        StudioExitCoordinator.beforeExit = null;
        return messenger.setMockMethodCallHandler(
          StudioHostLifecycle.channel,
          null,
        );
      });

      final coordinator = StudioExitCoordinator(
        RecordingDemoTransport(),
        (_) {},
        shutdownOverride: () async {},
        closeClient: (_) async => CloseReport(),
      );
      StudioExitCoordinator.install(coordinator);
      await StudioExitCoordinator.requestExit().timeout(
        const Duration(seconds: 5),
      );

      expect(hookCalls, 1);
    },
  );
}

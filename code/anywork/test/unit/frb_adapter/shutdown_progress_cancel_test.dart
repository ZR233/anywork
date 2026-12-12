import 'dart:async';

import 'package:anywork/src/infrastructure/frb/studio_api.dart';
import 'package:anywork/src/rust/api/studio/subscription.dart' as native;
import 'package:anywork/src/rust/api/studio/types/shutdown.dart' as shutdown;
import 'package:anywork/src/rust/frb_generated.dart' show RustLib, RustLibApi;
import 'package:anywork_client/lifecycle.dart';
import 'package:anywork_client/studio_client.dart';
import 'package:flutter_test/flutter_test.dart';

final class _ProgressApi implements RustLibApi {
  late _NativeProgress progress;
  @override
  Future<native.BridgeEventSubscription>
  crateApiStudioSubscriptionShutdownSubscribeShutdownProgress() async =>
      progress;

  @override
  dynamic noSuchMethod(Invocation invocation) =>
      throw UnsupportedError('Unexpected ${invocation.memberName}');
}

final class _NativeProgress extends Fake
    implements native.BridgeEventSubscription {
  final subscribed = Completer<void>();
  final events = StreamController<shutdown.BridgeShutdownProgress>();
  final failure = const StudioFailure(
    code: StudioFailureCode.internal,
    message: 'progress native cancellation failed',
    retryable: true,
    correlationId: 'progress-cancel-failure',
  );
  bool failCancel = false;
  int cancels = 0;
  int disposals = 0;
  @override
  Stream<shutdown.BridgeShutdownProgress> shutdownStream() {
    subscribed.complete();
    return events.stream;
  }

  @override
  Future<void> cancel() async {
    cancels++;
    if (failCancel) throw failure;
  }

  @override
  void dispose() => disposals++;
}

void main() {
  late ClientScope root;
  late FrbStudioTransport transport;
  late _ProgressApi api;
  _NativeProgress? progressHandle;
  ClientCloseBudget budget() => ClientCloseBudget(const Duration(seconds: 2));

  setUp(() {
    root = ClientScope(owner: 'test');
    final runtime = FrbRuntimeOwner(startupScope: root.child('startup'));
    runtime.debugOverrideInitialization(() async {}, runtimeOwnerPresent: true);
    transport = FrbStudioTransport(
      runtime: runtime,
      contentScope: root.child('content'),
      progressScope: root.child('progress'),
    );
    progressHandle = null;
    api = _ProgressApi();
    RustLib.initMock(api: api);
  });

  tearDown(() async {
    progressHandle?.failCancel = false;
    await root.close(budget: budget());
    expect((await root.retryCleanup(budget: budget())).complete, isTrue);
    RustLib.dispose();
  });

  test(
    'shutdown stream forwards database close and runtime stop as progress',
    () async {
      final progress = api.progress = progressHandle = _NativeProgress();
      final phases = transport
          .subscribeShutdownProgress()
          .take(2)
          .map((progress) => progress.phase)
          .toList();
      await progress.subscribed.future;
      progress.events
        ..add(const shutdown.BridgeShutdownProgress.closingStores())
        ..add(const shutdown.BridgeShutdownProgress.stopped());
      expect(await phases, [
        StudioShutdownPhase.closingStores,
        StudioShutdownPhase.stopped,
      ]);
      await progress.events.close();
    },
  );

  test(
    'content closure and listener cancellation leave progress to its scope',
    () async {
      final progress = api.progress = progressHandle = _NativeProgress();
      final listener = transport.subscribeShutdownProgress().listen((_) {});
      await progress.subscribed.future;
      final sharedBudget = budget();
      final content = await transport.cancelDartSubscriptions(
        budget: sharedBudget,
      );
      expect(content.resources.complete, isTrue);
      expect(content.issues, isEmpty);
      expect(progress.cancels, 0);
      await listener.cancel();
      expect(progress.cancels, 0);
      final result = await transport.closeShutdownProgress(
        budget: sharedBudget,
      );
      expect(result.resources.complete, isTrue);
      expect(result.issues, isEmpty);
      expect(progress.cancels, 1);
      expect(progress.disposals, 1);
    },
  );

  test(
    'progress retains typed native error and identity until root reports merge',
    () async {
      final progress = api.progress = progressHandle = _NativeProgress();
      progress.failCancel = true;
      final listener = transport.subscribeShutdownProgress().listen((_) {});
      await progress.subscribed.future;
      final sharedBudget = budget();
      final content = await transport.cancelDartSubscriptions(
        budget: sharedBudget,
      );
      expect(content.resources.complete, isTrue);
      expect(content.issues, isEmpty);
      expect(progress.cancels, 0);
      await listener.cancel();
      expect(progress.cancels, 0);
      final result = await transport.closeShutdownProgress(
        budget: sharedBudget,
      );
      expect(result.issues, isEmpty);
      expect(result.resources.unresolved, hasLength(1));
      final original = result.resources.unresolved.single;
      expect(original.resourceId, isNotNull);
      expect(original.reason, same(progress.failure));
      expect(
        original.stages,
        contains(
          isA<ClientResourceStage>()
              .having(
                (stage) => stage.ownership,
                'actual ownership',
                ClientOwnership.owned,
              )
              .having(
                (stage) => stage.error,
                'original typed failure',
                same(progress.failure),
              )
              .having((stage) => stage.stackTrace, 'original stack', isNotNull),
        ),
      );
      final rootReport = await root.close(budget: sharedBudget);
      final merged = CloseReport(
        unresolved: [
          ...content.resources.unresolved,
          ...result.resources.unresolved,
          ...rootReport.unresolved,
        ],
      );
      expect(merged.unresolved, hasLength(1));
      expect(merged.unresolved.single.resourceId, original.resourceId);
      expect(merged.unresolved.single.reason, same(progress.failure));
      expect(merged.unresolved.single.stages, containsAll(original.stages));
      expect(progress.cancels, 1);
      expect(progress.disposals, 0);
      progress.failCancel = false;
      expect((await root.retryCleanup(budget: budget())).complete, isTrue);
      expect(progress.cancels, 2);
      expect(progress.disposals, 1);
    },
  );
}

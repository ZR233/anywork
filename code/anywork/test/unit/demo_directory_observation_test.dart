import 'package:anywork_client/observation_requests.dart';
import 'package:anywork_client/observation_composition.dart';

import 'dart:async';

import 'package:anywork/src/infrastructure/demo/studio_demo_api.dart';
import 'package:anywork_client/accounts_ports.dart';
import 'package:anywork_client/lifecycle.dart'
    show ClientAcquisition, ClientOwnership;
import 'package:anywork_client/models.dart';
import 'package:anywork_client/studio_ports.dart';
import 'package:flutter_test/flutter_test.dart';

void main() {
  testWidgets(
    'Demo session costs keep the ledger cut across archive and end on deletion',
    (tester) async {
      final scope = ClientScope(owner: 'demo-session-costs');
      final transport = DemoStudioTransport(
        contentScope: scope.child('transport'),
      );
      try {
        final bootstrap = await transport.readBootstrap();
        final row = bootstrap.threadDirectory.rows.firstWhere(
          (row) => row.isRootRow && !row.archived,
        );
        final request = StudioObservation.sessionCosts.requestFor(
          row.sessionId,
        );
        final acquisition = scope.open<ObservationSource>(
          'session-costs',
          (op) => transport.open(request, resourceId: op.resourceId),
        );
        final source = await acquisition.ready;
        final initial = await source.next() as ObservationRawSnapshot;
        final costs = initial.payload as SessionCostsStateView;
        expect(
          (costs.sessionId, costs.rootThreadId, costs.rootAgentId),
          (row.sessionId, row.threadId, row.agentId),
        );

        await transport.archiveThread(
          row.threadId,
          operationId: const OperationId('archive-demo-costs'),
        );
        final archived = await source.next() as ObservationRawSnapshot;
        final archivedCosts = archived.payload as SessionCostsStateView;
        expect(archived.stamp.revision, greaterThan(initial.stamp.revision));
        expect(
          (archivedCosts.archived, archivedCosts.ledgerRevision),
          (true, costs.ledgerRevision),
        );

        final pending = source.next();
        await transport.deleteThread(
          row.threadId,
          operationId: const OperationId('delete-demo-costs'),
        );
        expect((await pending as ObservationRawDeleted).stamp, (
          resourceKey: request.resourceKey,
          ownerEpoch: initial.stamp.ownerEpoch,
          revision: null,
        ));
        expect(await source.next(), isA<ObservationRawClosed>());
      } finally {
        expect(
          (await scope.close(
            budget: ClientCloseBudget(const Duration(seconds: 3)),
          )).complete,
          isTrue,
        );
      }
    },
  );

  testWidgets('Demo routes metadata by ID and publishes only changed structure', (
    tester,
  ) async {
    // The test clock keeps Demo's background prompt/title timers from racing
    // the explicit directory commands. No UI or replacement reducer is used.
    final root = ClientScope(owner: 'demo-directory-test');
    final sdkScope = root.child('sdk');
    final transport = DemoStudioTransport(
      contentScope: root.child('transport'),
    );
    final metadata = <ThreadObservationHandle>[];
    final directories = <ThreadsObservationHandle>[];

    try {
      final bootstrap = await transport.readBootstrap();
      await tester.pump(const Duration(seconds: 1));
      final b = bootstrap.threadDirectory.rows.firstWhere(
        (row) => row.isRootRow && !row.archived,
      );
      final events = await transport
          .startNewThread(
            b.workspaceId,
            const StudioPromptInput(
              inputId: 'demo-directory-input',
              text: 'Directory observation contract',
              attachments: [],
            ),
            ThreadModeId.auto,
            route: bootstrap.settingsState.modeModelRoutes.firstWhere(
              (route) => route.modeId == ThreadModeId.auto,
            ),
            delegationMode: DelegationMode.automatic,
            delegationPreference: DelegationPreference.balanced,
          )
          .toList();
      expect(events.whereType<NewThreadStartFailed>(), isEmpty);
      final a = events
          .whereType<NewThreadStartSucceeded>()
          .single
          .result
          .thread;
      final listEntry = sdkScope.open<ThreadsObservationHandle>(
        'directory',
        (op) => transport.openThreadsObservation(
          DirectoryQuery.withThreadIds(
            workspaceId: b.workspaceId,
            threadIds: [a.id, b.threadId],
          ),
          DirectoryWindow(limit: 1),
          resourceId: op.resourceId,
        ),
        ownership: ClientOwnership.proxy,
      );
      final list = await listEntry.ready;
      directories.add(list);
      final aEntry = sdkScope.open<ThreadObservationHandle>(
        'metadata-a',
        (op) =>
            transport.openThreadObservation(a.id, resourceId: op.resourceId),
        ownership: ClientOwnership.proxy,
      );
      final aMetadata = await aEntry.ready;
      metadata.add(aMetadata);
      final bEntry = sdkScope.open<ThreadObservationHandle>(
        'metadata-b',
        (op) => transport.openThreadObservation(
          b.threadId,
          resourceId: op.resourceId,
        ),
        ownership: ClientOwnership.proxy,
      );
      final bMetadata = await bEntry.ready;
      metadata.add(bMetadata);
      final initial = (await list.next())!;
      expect(initial.threadIds, [a.id]);
      expect(initial.nextCursor, isNotNull);
      expect((await aMetadata.next())!.row!.threadId, a.id);
      expect((await bMetadata.next())!.row!.threadId, b.threadId);

      var listCompleted = false;
      var bCompleted = false;
      final listPending = list.next().then((frame) {
        listCompleted = true;
        return frame;
      });
      final bPending = bMetadata.next().then((frame) {
        bCompleted = true;
        return frame;
      });
      final renamedPending = aMetadata.next();
      await transport.renameThread(
        a.id,
        'Renamed A',
        operationId: const OperationId('demo-directory-rename-a'),
      );
      final renamed = (await renamedPending)!;
      expect(renamed.threadId, a.id);
      expect(renamed.row!.title, 'Renamed A');
      expect(renamed.stamp.revision, greaterThan(initial.stamp.revision));
      await tester.pump();
      expect(bCompleted, isFalse, reason: 'A must not wake B metadata');
      expect(
        listCompleted,
        isFalse,
        reason: 'a revision/title change is not changed IDs or cursor',
      );

      // Removing the off-window B changes only pagination, not the visible IDs.
      // This catches a deduplicator that compares IDs but forgets nextCursor.
      var aCompleted = false;
      final aPending = aMetadata.next().then((frame) {
        aCompleted = true;
        return frame;
      });
      await transport.archiveThread(
        b.threadId,
        operationId: const OperationId('demo-directory-archive-b'),
      );
      final cursorChanged = (await listPending)!;
      expect(cursorChanged.threadIds, initial.threadIds);
      expect(cursorChanged.nextCursor, isNull);
      expect((await bPending)!.row!.archived, isTrue);
      await tester.pump();
      expect(aCompleted, isFalse, reason: 'B removal must not wake A metadata');

      // A real membership change completes the next structural demand as well.
      var bAfterArchiveCompleted = false;
      final bAfterArchive = bMetadata.next().then((frame) {
        bAfterArchiveCompleted = true;
        return frame;
      });
      final removedPending = list.next();
      await transport.archiveThread(
        a.id,
        operationId: const OperationId('demo-directory-archive-a'),
      );
      expect((await removedPending)!.threadIds, isEmpty);
      expect((await aPending)!.row!.archived, isTrue);
      await tester.pump();
      expect(bAfterArchiveCompleted, isFalse);

      final aClosing = aMetadata.next();
      final listClosing = list.next();
      for (final handle in metadata) {
        handle.requestClose();
      }
      list.requestClose();
      expect(await aClosing, isNull);
      expect(await bAfterArchive, isNull);
      expect(await listClosing, isNull);
      await Future.wait([
        for (final handle in metadata) handle.close(),
        list.close(),
      ]);
      expect(await aMetadata.next(), isNull);
      expect(await bMetadata.next(), isNull);
      expect(await list.next(), isNull);
    } finally {
      for (final handle in metadata) {
        handle.requestClose();
      }
      for (final handle in directories) {
        handle.requestClose();
      }
      await Future.wait([
        for (final handle in metadata) handle.close(),
        for (final handle in directories) handle.close(),
      ]);
      _expectCompleteDartClose(
        await transport.cancelDartSubscriptions(
          budget: ClientCloseBudget(const Duration(seconds: 5)),
        ),
      );
      expect(
        (await root.close(
          budget: ClientCloseBudget(const Duration(seconds: 5)),
        )).complete,
        isTrue,
      );
      // The automatic title's one-shot delay is not a directory demand.
      await tester.pump(const Duration(seconds: 1));
    }
  });

  testWidgets(
    'Demo scope closes account, directory and typed observation consumers',
    (tester) async {
      final root = ClientScope(owner: 'demo-owned-resources');
      final sdk = root.child('sdk');
      final content = root.child('transport');
      final transport = DemoStudioTransport(contentScope: content);
      try {
        final bootstrap = await transport.readBootstrap();
        final threadId = bootstrap.threadDirectory.rows.first.threadId;
        final account = sdk.open<AccountDomainObservation>(
          'account',
          (op) => transport.openAccountObservation(
            const AccountSummariesTarget(),
            resourceId: op.resourceId,
          ),
          ownership: ClientOwnership.proxy,
        );
        final metadata = sdk.open<ThreadObservationHandle>(
          'metadata',
          (op) => transport.openThreadObservation(
            threadId,
            resourceId: op.resourceId,
          ),
          ownership: ClientOwnership.proxy,
        );
        final topic = sdk.open<ObservationSource>(
          'topic',
          (op) => transport.open(
            StudioObservation.lsp.requestFor(),
            resourceId: op.resourceId,
          ),
        );
        final accountPort = await account.ready;
        final metadataPort = await metadata.ready;
        final topicPort = await topic.ready;
        expect(accountPort.resourceId, account.resourceId);
        expect(metadataPort.resourceId, metadata.resourceId);
        expect(topicPort.resourceId, topic.resourceId);
        expect(await accountPort.next(), isNotNull);
        expect(await metadataPort.next(), isNotNull);
        expect(await topicPort.next(), isA<ObservationRawSnapshot>());
        final pendingAccount = accountPort.next();
        final pendingMetadata = metadataPort.next();
        final pendingObservation = topicPort.next();

        content.requestClose();
        await topic.close();
        expect(await pendingAccount, isNull);
        expect(await pendingMetadata, isNull);
        expect(await pendingObservation, isA<ObservationRawClosed>());
        expect(await accountPort.next(), isNull);
        expect(await metadataPort.next(), isNull);
        expect(
          (await root.close(
            budget: ClientCloseBudget(const Duration(seconds: 5)),
          )).complete,
          isTrue,
        );
      } finally {
        _expectCompleteDartClose(
          await transport.cancelDartSubscriptions(
            budget: ClientCloseBudget(const Duration(seconds: 5)),
          ),
        );
        expect(
          (await root.close(
            budget: ClientCloseBudget(const Duration(seconds: 5)),
          )).complete,
          isTrue,
        );
        await tester.pump(const Duration(seconds: 1));
      }
    },
  );

  testWidgets('Demo coordinated shutdown reuses expired budget and issues', (
    tester,
  ) async {
    final root = ClientScope(owner: 'demo-coordinated-shutdown');
    final sdk = root.child('sdk');
    final transport = _ControlledTopicTransport(
      contentScope: root.child('transport'),
    );
    final (entry, raw) = await _openControlledTopic(transport, sdk);
    try {
      final budget = ClientCloseBudget(Duration.zero);
      final closing = transport.cancelDartSubscriptions(budget: budget);
      final own = await closing;
      expect(own.resources.unresolved, hasLength(1));
      expect(own.resources.unresolved.single.resourceId, entry.resourceId);
      expect(own.issues, isEmpty);
      expect(
        identical(
          closing,
          transport.cancelDartSubscriptions(
            budget: ClientCloseBudget(const Duration(seconds: 5)),
          ),
        ),
        isTrue,
      );
      await raw.closeStarted.future;
      const external = StudioShutdownIssue(
        stage: 'test-external',
        code: 'unrelatedFailure',
        message: 'Independent external problem',
        retryable: false,
        correlationId: 'independent-external-problem',
      );
      // This is the explicit coordinator boundary: one final diagnostic for
      // the merged identity, regardless of how many scopes reference it.
      final resourceIssue = StudioShutdownIssue(
        stage: 'coordinator-resource',
        code: 'unresolvedResource',
        message: own.resources.unresolved.single.reason.toString(),
        retryable: true,
        correlationId: 'merged-${entry.resourceId}',
      );
      const nonResourceIssue = StudioShutdownIssue(
        stage: 'demo-business',
        code: 'taskFailed',
        message: 'Coordinator has also reported non-resource cleanup',
        retryable: false,
        correlationId: 'coordinator-business',
      );
      final externalIssues = [external, resourceIssue, nonResourceIssue];
      final shutdown = transport.shutdownRuntime(
        remainingMs: 5000,
        externalIssues: externalIssues,
        externalDartResourcesReported: true,
      );
      expect(
        identical(shutdown, transport.shutdownRuntime(remainingMs: 5000)),
        isTrue,
      );
      var finished = false;
      final result = shutdown.then((report) {
        finished = true;
        return report;
      });
      await tester.pump();
      expect(
        finished,
        isTrue,
        reason: 'Expired original budget must not restart phase delay timers',
      );
      final report = (await result).shutdown;
      expect(report.outcome, StudioShutdownOutcome.degraded);
      expect(report.issues, externalIssues);
      expect(
        report.issues.where((issue) => identical(issue, resourceIssue)),
        hasLength(1),
      );
      expect(raw.closeCalls, 1);
      expect(raw.retryCalls, 0);

      // Returning unresolved must not discard the still-running original ACK.
      raw.closeAck.complete();
      await entry.close();
      expect(await closing, same(own));
      expect(own.resources.unresolved, hasLength(1));
    } finally {
      if (!raw.closeAck.isCompleted) raw.closeAck.complete();
      if (!raw.retryAck.isCompleted) raw.retryAck.complete();
      expect(
        (await root.close(
          budget: ClientCloseBudget(const Duration(seconds: 5)),
        )).complete,
        isTrue,
      );
      await tester.pump(const Duration(seconds: 1));
    }
  });

  for (final cancelFirst in [false, true]) {
    testWidgets(
      'Demo direct shutdown reports failed ACK${cancelFirst ? ' after standalone cancel' : ''}',
      (tester) async {
        final root = ClientScope(owner: 'demo-direct-shutdown');
        final sdk = root.child('sdk');
        final transport = _ControlledTopicTransport(
          contentScope: root.child('transport'),
          shutdownDelay: Duration.zero,
        );
        final (entry, raw) = await _openControlledTopic(transport, sdk);
        try {
          final precedingCancel = cancelFirst
              ? transport.cancelDartSubscriptions(
                  budget: ClientCloseBudget(const Duration(seconds: 5)),
                )
              : null;
          final shutdown = cancelFirst
              ? null
              : transport.shutdownRuntime(remainingMs: 5000);
          await raw.closeStarted.future;
          const sensitiveCause =
              'synthetic-private-body token=fake-test-secret';
          final failure = StateError(sensitiveCause);
          raw.closeAck.completeError(failure);
          if (precedingCancel != null) await precedingCancel;
          final report =
              (await (shutdown ?? transport.shutdownRuntime(remainingMs: 5000)))
                  .shutdown;
          expect(report.outcome, StudioShutdownOutcome.degraded);
          expect(report.issues, hasLength(1));
          expect(
            report.issues.single.message,
            'a Dart-owned resource has not confirmed cleanup',
          );
          expect(report.issues.single.message, isNot(contains(sensitiveCause)));
          final cached = await transport.cancelDartSubscriptions(
            budget: ClientCloseBudget(Duration.zero),
          );
          expect(cached.issues, isEmpty);
          expect(cached.resources.unresolved, hasLength(1));
          expect(
            cached.resources.unresolved.single.resourceId,
            entry.resourceId,
          );
          expect(cached.resources.unresolved.single.reason, same(failure));
          if (precedingCancel != null) {
            expect(await precedingCancel, same(cached));
          }
          expect(
            report.issues.single.correlationId,
            'demo-resource-${entry.resourceId}',
          );
          expect(raw.closeCalls, 1);
          await expectLater(entry.close(), throwsA(same(failure)));
        } finally {
          if (!raw.closeAck.isCompleted) raw.closeAck.complete();
          if (!raw.retryAck.isCompleted) raw.retryAck.complete();
          root.requestClose();
          // Join the cached ordinary failure before starting management cleanup.
          await entry.close().then<void>(
            (_) {},
            onError: (Object _, StackTrace _) {},
          );
          expect(
            (await root.retryCleanup(
              budget: ClientCloseBudget(const Duration(seconds: 5)),
            )).complete,
            isTrue,
          );
          expect(raw.retryCalls, 1);
          await tester.pump(const Duration(seconds: 1));
        }
      },
    );
  }
}

void _expectCompleteDartClose(DartResourceCloseResult result) {
  expect(result.resources.complete, isTrue);
  expect(result.issues, isEmpty);
}

Future<(ClientAcquisition<ObservationSource>, _ControlledTopicResource)>
_openControlledTopic(
  _ControlledTopicTransport transport,
  ClientScope sdk,
) async {
  final entry = sdk.open<ObservationSource>(
    'controlled-observation-proxy',
    (op) => transport.open(
      StudioObservation.lsp.requestFor(),
      resourceId: op.resourceId,
    ),
    ownership: ClientOwnership.proxy,
  );
  final port = await entry.ready;
  return (entry, (port as _ControlledObservationProxy).raw);
}

final class _ControlledTopicTransport extends DemoStudioTransport {
  _ControlledTopicTransport({
    required super.contentScope,
    this.shutdownDelay = const Duration(milliseconds: 120),
  });
  final Duration shutdownDelay;
  @override
  Duration get shutdownPhaseDelay => shutdownDelay;
  @override
  Future<ObservationSource> open(
    ObservationRequest<Object?> request, {
    required ClientResourceId resourceId,
  }) async {
    final entry = contentScope.open<_ControlledTopicResource>(
      'controlled-observation-owner',
      (operation) async => _ControlledTopicResource(operation.resourceId),
      identity: resourceId,
    );
    return _ControlledObservationProxy(entry, await entry.ready);
  }
}

final class _ControlledObservationProxy implements ObservationSource {
  _ControlledObservationProxy(this.entry, this.raw);
  final ClientAcquisition<_ControlledTopicResource> entry;
  final _ControlledTopicResource raw;
  @override
  ClientResourceId get resourceId => entry.resourceId;
  @override
  Future<ObservationRawFrame> next() => raw.next();
  @override
  void requestClose() => entry.requestClose();
  @override
  Future<void> close() => entry.close();
  @override
  Future<void> retryClose() => entry.retryClose();
}

final class _ControlledTopicResource implements ObservationSource {
  _ControlledTopicResource(this.resourceId);
  @override
  Future<ObservationRawFrame> next() async =>
      const ObservationRawFrame.closed();
  @override
  final ClientResourceId resourceId;
  final closeStarted = Completer<void>();
  final closeAck = Completer<void>();
  final retryStarted = Completer<void>();
  final retryAck = Completer<void>();
  int closeCalls = 0;
  int retryCalls = 0;

  @override
  void requestClose() {}

  @override
  Future<void> close() async {
    closeCalls++;
    if (!closeStarted.isCompleted) closeStarted.complete();
    requestClose();
    await closeAck.future;
  }

  @override
  Future<void> retryClose() async {
    retryCalls++;
    if (!retryStarted.isCompleted) retryStarted.complete();
    await retryAck.future;
  }
}

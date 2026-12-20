import '../support/test_app_lifecycle.dart';

import 'dart:async';

import 'package:anywork_client/studio_client.dart';
import 'package:flutter_test/flutter_test.dart';

import '../support/test_statistics_feed.dart';

import '../support/chat_fixtures.dart';
import '../support/recording_demo_transport.dart';

class _CatalogFailureTransport extends RecordingDemoTransport {
  int catalogCalls = 0;
  @override
  Future<AccountCatalogView> loadAccountCatalog() {
    if (++catalogCalls == 1) {
      return Future.error(StateError('catalog unavailable'));
    }
    return super.loadAccountCatalog();
  }
}

class _LateBootstrapTransport extends RecordingDemoTransport {
  _LateBootstrapTransport({this.failure});

  final Object? failure;
  final entered = Completer<void>();
  final release = Completer<void>();
  @override
  Future<StudioBootstrap> readBootstrap() async {
    entered.complete();
    await release.future;
    if (failure case final error?) throw error;
    return super.readBootstrap();
  }
}

void main() {
  test('close joins failed bootstrap across error zones without losing the caller error', () async {
    final failure = StateError('startup failed before baseline');
    final transport = _LateBootstrapTransport(failure: failure);
    final client = testAnyworkClient(
      transport: transport,
      clientId: 'cross-zone-bootstrap',
    );
    final callerError = Completer<Object>();
    final uncaught = <Object>[];
    runZonedGuarded(() {
      unawaited(
        client.bootstrap().then<void>(
          (_) => fail('The controlled bootstrap must fail'),
          onError: (Object error, StackTrace _) => callerError.complete(error),
        ),
      );
    }, (error, _) => uncaught.add(error));
    await transport.entered.future;
    final closing = client.close(
      budget: ClientCloseBudget(const Duration(seconds: 1)),
    );
    transport.release.complete();
    expect(await callerError.future, same(failure));
    final report = await closing;
    expect(
      report.complete,
      isTrue,
      reason: report.unresolved.map((resource) => resource.owner).join(', '),
    );
    expect(uncaught, isEmpty);
    expect(client.observations.demandCount<ProjectDirectoryState>(), 0);
    expect(client.settings.state.configLoaded, isFalse);
    expect(transport.bootstrapCalls, 0);
    expect(
      (await client.retryCleanup(budget: testCloseBudget())).complete,
      isTrue,
    );
  });

  test('closing a project discards only its logical drafts and releases their permits', () async {
    final transport = RecordingDemoTransport();
    final graph = testAppGraph(
      statisticsFeed: const TestStatisticsFeedPort(),
      transport: transport,
      clientId: 'project-close',
    );
    final client = graph.client;
    addTearDown(
      () => graph.close(budget: ClientCloseBudget(const Duration(seconds: 5))),
    );
    await client.bootstrap();
    final workspaceId = client.selection.state.selectedProjectId!;
    final rootMetadata = client.threadDirectory.observeThread('thread-main');
    final rootFrame = await rootMetadata.state
        .waitFor((state) => state.frame?.row != null)
        .timeout(const Duration(seconds: 5));
    expect(rootFrame.frame!.row!.workspaceId, workspaceId);
    addTearDown(rootMetadata.release);
    graph.timeline.updateReadDemand(chatDemand);
    graph.setConversationPageVisible(true);
    await client.directoryCommands.selectThread('thread-main');
    final session = client.conversations.session('thread-main');
    await session.source
        .waitFor((state) => state.workspace?.thread.workspaceId == workspaceId)
        .timeout(const Duration(seconds: 5));
    await client.drafts.startDraft.open('other-workspace');
    client.drafts.startDraft.updateDraft(
      'other-workspace',
      'other project draft',
    );
    await client.drafts.startDraft.open(workspaceId);
    client.drafts.startDraft.updateDraft(workspaceId, 'closed project draft');
    final composer = client.drafts.composer('thread-main')
      ..updateDraft('closed Thread draft');
    await client.directoryCommands.archiveProject(workspaceId);
    expect(client.drafts.startDraft.state.project.text, isEmpty);
    expect(client.drafts.existingComposer('thread-main')?.state, isNull);
    expect(composer.state.draft, isEmpty);
    await client.drafts.startDraft.open('other-workspace');
    expect(client.drafts.startDraft.state.project.text, 'other project draft');
    await client.drafts.startDraft.open(workspaceId);
    expect(client.drafts.startDraft.state.project.text, 'closed project draft');
    expect((await client.close(budget: testCloseBudget())).complete, isTrue);
  });

  test(
    'template failure retries its own resource without re-running bootstrap',
    () async {
      final transport = _CatalogFailureTransport();
      final graph = testAppGraph(
        transport: transport,
        statisticsFeed: const TestStatisticsFeedPort(),
        clientId: 'bootstrap-retry',
      );
      final client = graph.client;
      addTearDown(
        () =>
            graph.close(budget: ClientCloseBudget(const Duration(seconds: 3))),
      );
      await client.bootstrap();
      await expectLater(graph.accounts.loadTemplates(), throwsStateError);
      expect(graph.accounts.state.value.templates.revision, isEmpty);
      await graph.accounts.loadTemplates();
      expect(graph.accounts.state.value.templates.revision, isNotEmpty);
      expect(transport.bootstrapCalls, 1);
      expect(transport.catalogCalls, 2);
      expect(client.observations.demandCount<ProjectDirectoryState>(), 1);
      expect((await client.close(budget: testCloseBudget())).complete, isTrue);
    },
  );

  test(
    'late bootstrap stays owned at deadline and cannot reopen a closed client',
    () async {
      final transport = _LateBootstrapTransport();
      final client = testAnyworkClient(
        transport: transport,
        clientId: 'late-bootstrap',
      );
      final boot = client.bootstrap();
      await transport.entered.future;
      final deadline = DateTime.utc(2000);
      final closing = client.close(budget: testBudgetUntil(deadline));
      expect(
        identical(
          closing,
          client.close(budget: testBudgetUntil(DateTime.utc(2100))),
        ),
        isTrue,
      );
      final report = await closing;
      expect(
        report.unresolved.any((item) => item.owner == 'bootstrap'),
        isTrue,
      );
      expect(() => client.drafts.composer('late'), throwsStateError);
      transport.release.complete();
      await boot;
      expect(client.observations.demandCount<ProjectDirectoryState>(), 0);
      expect(client.settings.state.configLoaded, isFalse);
      expect(
        (await client.retryCleanup(budget: testCloseBudget())).complete,
        isTrue,
      );
    },
  );
}

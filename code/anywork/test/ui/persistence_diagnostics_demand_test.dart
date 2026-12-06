import 'dart:async';

import 'package:anywork/src/app/app_graph.dart';
import 'package:anywork/src/app/theme/material3_theme.dart';
import 'package:anywork/src/features/shell/studio_shell.dart';
import 'package:anywork/src/features/shell/shell_view.dart';
import 'package:anywork/src/features/settings/settings_mcp_tab.dart';
import 'package:anywork/src/features/settings/settings_scope.dart';
import 'package:anywork/src/l10n/app_localizations.dart';
import 'package:anywork/src/presentation/providers/project_store.dart';
import 'package:anywork/src/shared/studio_driver_keys.dart';
import 'package:anywork_client/studio_client.dart';
import 'package:flutter_riverpod/flutter_riverpod.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:material_ui/material_ui.dart';

import '../support/pump_client_future.dart';
import '../support/recording_demo_transport.dart';
import '../support/test_app_lifecycle.dart';
import '../support/test_statistics_feed.dart';

void main() {
  testWidgets('restored child and next session only read their own members', (
    tester,
  ) async {
    final transport = _SuspendedGlobalDirectoryTransport();
    final graph = testAppGraph(
      transport: transport,
      clientId: 'session-member-demand-test',
      statisticsFeed: const TestStatisticsFeedPort(),
    );
    final container = ProviderContainer(
      overrides: [appGraphProvider.overrideWithValue(graph)],
    );
    final root = container.listen(
      sidebarSelectedRootThreadIdProvider,
      (_, _) {},
    );
    final originalMembers = container.listen(
      sessionAgentsProvider('thread-main'),
      (_, _) {},
    );
    final alternateMembers = container.listen(
      sessionAgentsProvider('thread-alt'),
      (_, _) {},
    );
    addTearDown(() async {
      root.close();
      originalMembers.close();
      alternateMembers.close();
      container.dispose();
      final report = await pumpClientFuture(
        tester,
        graph.close(budget: testCloseBudget()),
        'close session membership test graph',
      );
      expect(report.complete, isTrue);
    });
    // Install the selected child before bootstrapping and use the ordinary
    // visible desktop conversation entry for its initial members.
    graph.client.selection.restoreStartup(
      workspaceId: 'project-local',
      threadId: 'thread-reviewer',
      needsOpen: false,
    );
    await pumpClientFuture(tester, graph.client.bootstrap(), 'child bootstrap');
    graph.setConversationPageVisible(true);
    await pumpClientUntil(
      tester,
      () => root.read() == 'thread-main',
      'resolve root',
    );
    await pumpClientUntil(
      tester,
      () => originalMembers.read()?.sync.phase == DomainSyncPhase.reconnecting,
      'first member baseline failed',
    );
    expect(originalMembers.read()?.loaded, isFalse);
    expect(originalMembers.read()?.value, isNull);
    await tester.pump(const Duration(milliseconds: 260));

    await pumpClientUntil(
      tester,
      () =>
          graph.client.existingSessionAgents('thread-main')?.values.length == 2,
      'read child session members',
    );
    expect(
      transport.openedTopics,
      isNot(contains(const AgentDirectoryTopic())),
    );
    expect(
      graph.client
          .existingSessionAgents('thread-main')!
          .values
          .map((agent) => agent.threadId),
      unorderedEquals(['thread-main', 'thread-reviewer']),
    );

    await pumpClientFuture(
      tester,
      graph.client.directoryCommands.selectThread('thread-main'),
      'select the root of the same session',
    );
    expect(
      transport.openedTopics.where(
        (topic) => topic == const SessionAgentsTopic(sessionId: 'thread-main'),
      ),
      hasLength(2),
    );

    await pumpClientFuture(
      tester,
      graph.client.directoryCommands.selectThread('thread-alt'),
      'switch to different session',
    );
    await pumpClientUntil(
      tester,
      () =>
          graph.client.existingSessionAgents('thread-alt')?.values.length ==
              1 &&
          graph.client.channels
                  .activeTopicRefCountViews()['sessionAgents:thread-main'] ==
              null,
      'replace the session member demand',
    );
    final alternate = graph.client.existingSessionAgents('thread-alt');
    expect(graph.client.existingSessionAgents('thread-main'), isNull);
    graph.client.applySessionAgents(
      'thread-main',
      AgentDirectoryState(revision: 900),
    );
    expect(graph.client.existingSessionAgents('thread-alt'), same(alternate));
    expect(
      transport.openedTopics,
      isNot(contains(const AgentDirectoryTopic())),
    );
    expect(alternateMembers.read()?.loaded, isTrue);
    graph.setHostVisible(false);
    await pumpClientUntil(
      tester,
      () =>
          alternateMembers.read() == null &&
          graph.client.channels
                  .activeTopicRefCountViews()['sessionAgents:thread-alt'] ==
              null,
      'hidden mounted member view does not recreate a mirror',
    );
    expect(graph.client.sessionAgentSource('thread-alt'), isNull);
  });

  testWidgets('MCP settings only acquires its catalog while visible', (
    tester,
  ) async {
    await tester.binding.setSurfaceSize(const Size(1280, 860));
    addTearDown(() => tester.binding.setSurfaceSize(null));
    final graph = testAppGraph(
      transport: _PersistenceTransport(),
      clientId: 'settings-topic-demand-test',
      statisticsFeed: const TestStatisticsFeedPort(),
    );
    addTearDown(() async {
      await tester.pumpWidget(const SizedBox.shrink());
      final report = await pumpClientFuture(
        tester,
        graph.close(budget: testCloseBudget()),
        'close settings test graph',
      );
      expect(report.complete, isTrue);
    });
    await pumpClientFuture(
      tester,
      graph.client.bootstrap(),
      'settings bootstrap',
    );
    final container = ProviderContainer(
      overrides: [appGraphProvider.overrideWithValue(graph)],
    );
    addTearDown(container.dispose);
    await tester.pumpWidget(
      UncontrolledProviderScope(
        container: container,
        child: MaterialApp(
          theme: pureStudioTheme(),
          locale: const Locale('zh'),
          localizationsDelegates: [
            AppLocalizations.delegate,
            ...GlobalMaterialLocalizations.delegates,
          ],
          supportedLocales: AppLocalizations.supportedLocales,
          home: const Scaffold(body: McpTab(tabIndex: 1)),
        ),
      ),
    );
    int demand() =>
        graph.client.channels.activeTopicRefCountViews()['mcpCatalog:host'] ??
        0;
    await tester.pumpAndSettle();
    expect(demand(), 0);
    container.read(settingsVisibleTabProvider.notifier).select(1);
    await tester.pumpAndSettle();
    expect(demand(), 1);
    container.read(settingsVisibleTabProvider.notifier).select(0);
    await tester.pumpAndSettle();
    expect(demand(), 0);
    await tester.pumpWidget(const SizedBox.shrink());
  });

  testWidgets('StudioShell only observes the detailed queue while expanded', (
    tester,
  ) async {
    await tester.binding.setSurfaceSize(const Size(1280, 860));
    addTearDown(() => tester.binding.setSurfaceSize(null));
    final transport = _PersistenceTransport();
    final graph = testAppGraph(
      transport: transport,
      clientId: 'persistence-diagnostics-test',
      statisticsFeed: const TestStatisticsFeedPort(),
    );
    addTearDown(() async {
      await tester.pumpWidget(const SizedBox.shrink());
      final report = await pumpClientFuture(
        tester,
        graph.close(budget: testCloseBudget()),
        'close persistence test graph',
      );
      expect(report.complete, isTrue);
    });

    await pumpClientFuture(tester, graph.client.bootstrap(), 'shell bootstrap');
    await tester.pumpWidget(
      ProviderScope(
        overrides: [appGraphProvider.overrideWithValue(graph)],
        child: MaterialApp(
          theme: pureStudioTheme(),
          locale: const Locale('zh'),
          localizationsDelegates: [
            AppLocalizations.delegate,
            ...GlobalMaterialLocalizations.delegates,
          ],
          supportedLocales: AppLocalizations.supportedLocales,
          home: const StudioShell(),
        ),
      ),
    );
    await tester.pumpAndSettle();
    final banner = find.byKey(const ValueKey('persistence-state-banner'));
    final toggle = find.byKey(const ValueKey('persistence-diagnostics-toggle'));

    transport.commitQueue(2);
    await tester.pumpAndSettle();
    expect(banner, findsNothing);
    expect(transport.queueReads, 0);

    transport.commitHealth(historyFault: true);
    transport.commitQueue(3);
    await tester.pumpAndSettle();
    expect(banner, findsOneWidget);
    expect(transport.queueReads, 0);

    await tester.tap(toggle);
    await tester.pumpAndSettle();
    expect(
      find.byKey(StudioDriverKeys.persistenceQueueDiagnostics),
      findsOneWidget,
    );
    expect(transport.queueReads, 1);
    expect(graph.client.persistence.state.queue?.queue.pendingOperations, 3);

    transport.commitQueue(4);
    await tester.pumpAndSettle();
    expect(transport.queueReads, 2);
    expect(graph.client.persistence.state.queue?.queue.pendingOperations, 4);

    await tester.tap(toggle);
    await tester.pumpAndSettle();
    expect(
      find.byKey(StudioDriverKeys.persistenceQueueDiagnostics),
      findsNothing,
    );
    expect(
      graph.client.channels.activeTopicRefCountViews()['persistenceQueue'] ?? 0,
      0,
    );
    transport.commitQueue(5);
    await tester.pumpAndSettle();
    expect(transport.queueReads, 2);
    expect(banner, findsOneWidget);

    transport.commitHealth(historyFault: false, pressurePaused: true);
    await tester.pumpAndSettle();
    expect(banner, findsOneWidget);
    expect(transport.queueReads, 2);
    transport.commitHealth(historyFault: false);
    await tester.pumpAndSettle();
    expect(banner, findsNothing);
  });
}

final class _PersistenceTransport extends RecordingDemoTransport {
  StreamController<ProductTopicFrame>? _health;
  StreamController<ProductTopicFrame>? _queue;
  int _healthRevision = 1;
  int _queueRevision = 1;
  int _pending = 0;
  int queueReads = 0;

  @override
  TestTopicFrames testProductTopicFrames(
    ProductTopic topic,
    TestTopicFrames upstream,
  ) {
    if (topic == const PersistenceTopic()) {
      final stream = _health = StreamController<ProductTopicFrame>();
      stream.add(
        const ProductTopicBaselineFrame(
          topic: PersistenceTopic(),
          revision: 1,
          state: PersistenceBaseline(
            PersistenceStateSnapshot(
              revision: 1,
              state: ReadyPersistenceState(pendingCommits: 0),
            ),
          ),
        ),
      );
      return TestTopicFrames.controller(stream);
    }
    if (topic == const PersistenceQueueTopic()) {
      final stream = _queue = StreamController<ProductTopicFrame>();
      stream.add(
        ProductTopicBaselineFrame(
          topic: topic,
          revision: _queueRevision,
          state: PersistenceQueueBaseline(_readQueue()),
        ),
      );
      return TestTopicFrames.controller(stream);
    }
    return upstream;
  }

  void commitHealth({required bool historyFault, bool pressurePaused = false}) {
    _health!.add(
      _frame(
        ++_healthRevision,
        PersistenceStateChangedPayload(
          PersistenceStateSnapshot(
            revision: _healthRevision,
            state: const ReadyPersistenceState(pendingCommits: 0),
            historyFault: historyFault,
            pressurePaused: pressurePaused,
          ),
        ),
      ),
    );
  }

  void commitQueue(int pending) {
    _pending = pending;
    _queueRevision++;
    final stream = _queue;
    if (stream == null || stream.isClosed) return;
    stream.add(
      _frame(_queueRevision, PersistenceQueueStateChangedPayload(_readQueue())),
    );
  }

  PersistenceQueueStateView _readQueue() {
    queueReads++;
    return PersistenceQueueStateView(
      revision: _queueRevision,
      queue: PersistenceQueueSnapshot(
        statisticsGap: false,
        pendingOperations: _pending,
        pendingBytes: _pending * 16,
        inFlightBytes: 0,
        pressurePaused: false,
        threads: const [],
      ),
    );
  }

  ProductTopicDataFrame _frame(
    int revision,
    ProductTopicEventPayload payload,
  ) => ProductTopicDataFrame(
    topic: payload.topic,
    event: ProductTopicEventEnvelope(
      eventId: 'persistence-test-${payload.topic}-$revision',
      sequence: BigInt.from(revision),
      createdAt: DateTime.utc(2026),
      payload: payload,
    ),
  );
}

final class _SuspendedGlobalDirectoryTransport extends RecordingDemoTransport {
  final globalDirectory = Completer<ProductTopicObservation>();
  final openedTopics = <ProductTopic>[];
  var failFirstMembers = true;

  @override
  Future<ProductTopicObservation> openProductTopic(
    ProductTopic topic, {
    required ClientResourceId resourceId,
  }) {
    openedTopics.add(topic);
    if (topic is AgentDirectoryTopic) return globalDirectory.future;
    if (topic == const SessionAgentsTopic(sessionId: 'thread-main') &&
        failFirstMembers) {
      failFirstMembers = false;
      return Future.error(StateError('fixture member baseline unavailable'));
    }
    return super.openProductTopic(topic, resourceId: resourceId);
  }
}

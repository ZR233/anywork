import 'package:anywork_client/observation_requests.dart';
import 'package:anywork_client/observation_composition.dart';

import '../../../anywork_client/test/support/studio_observation_fixture.dart';

import 'dart:async';

import 'package:anywork/src/app/app_graph.dart';
import 'package:anywork/src/app/theme/material3_theme.dart';
import 'package:anywork/src/features/shell/studio_shell.dart';
import 'package:anywork/src/features/shell/shell_view.dart';
import 'package:anywork/src/features/settings/settings_mcp_tab.dart';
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
      isNot(
        contains(
          predicate<ObservationRequest<Object?>>(
            (request) =>
                StudioObservation.of(request) ==
                StudioObservation.agentDirectory,
          ),
        ),
      ),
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
        (topic) =>
            StudioObservation.of(topic) == StudioObservation.sessionAgents &&
            topic.key == 'thread-main',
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
          graph.client.observations.demandCount<SessionAgentsState>(
                'thread-main',
              ) ==
              0,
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
      isNot(
        contains(
          predicate<ObservationRequest<Object?>>(
            (request) =>
                StudioObservation.of(request) ==
                StudioObservation.agentDirectory,
          ),
        ),
      ),
    );
    expect(alternateMembers.read()?.loaded, isTrue);
    graph.setHostVisible(false);
    await pumpClientUntil(
      tester,
      () =>
          alternateMembers.read() == null &&
          graph.client.observations.demandCount<SessionAgentsState>(
                'thread-alt',
              ) ==
              0,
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
    final visible = ValueNotifier(false);
    addTearDown(visible.dispose);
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
          home: Scaffold(
            body: ValueListenableBuilder(
              valueListenable: visible,
              builder: (context, visible, _) =>
                  McpTab(visible: visible, onScope: (_) {}),
            ),
          ),
        ),
      ),
    );
    int demand() => graph.client.observations.demandCount<McpCatalogSnapshot>(
      const HostMcpScope(),
    );
    await tester.pumpAndSettle();
    expect(demand(), 0);
    visible.value = true;
    await tester.pumpAndSettle();
    expect(demand(), 1);
    visible.value = false;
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
    expect(find.textContaining('排队：3 项操作'), findsOneWidget);

    transport.commitQueue(4);
    await tester.pumpAndSettle();
    expect(transport.queueReads, 2);
    expect(find.textContaining('排队：4 项操作'), findsOneWidget);

    await tester.tap(toggle);
    await tester.pumpAndSettle();
    expect(
      find.byKey(StudioDriverKeys.persistenceQueueDiagnostics),
      findsNothing,
    );
    expect(
      graph.client.observations.demandCount<PersistenceQueueStateView>(),
      0,
    );
    transport.commitQueue(5);
    await tester.pumpAndSettle();
    expect(transport.queueReads, 2);
    expect(banner, findsOneWidget);

    transport.commitHealth(historyFault: false);
    await tester.pumpAndSettle();
    expect(banner, findsNothing);
  });

  testWidgets('persistence banner expands diagnostics from its message text', (
    tester,
  ) async {
    await tester.binding.setSurfaceSize(const Size(1280, 860));
    addTearDown(() => tester.binding.setSurfaceSize(null));
    final transport = _PersistenceTransport();
    final graph = testAppGraph(
      transport: transport,
      clientId: 'persistence-banner-text-test',
      statisticsFeed: const TestStatisticsFeedPort(),
    );
    addTearDown(() async {
      await tester.pumpWidget(const SizedBox.shrink());
      final report = await pumpClientFuture(
        tester,
        graph.close(budget: testCloseBudget()),
        'close persistence banner test graph',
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

    transport.commitHealth(historyFault: true);
    await tester.pumpAndSettle();
    final banner = find.byKey(const ValueKey('persistence-state-banner'));
    final diagnostics = find.byKey(
      StudioDriverKeys.persistenceQueueDiagnostics,
    );
    final message = find
        .descendant(of: banner, matching: find.byType(Text))
        .first;
    expect(banner, findsOneWidget);
    expect(diagnostics, findsNothing);

    await tester.tap(message);
    await tester.pumpAndSettle();
    expect(diagnostics, findsOneWidget, reason: '点击单行原因文本即可展开诊断');

    await tester.tap(message);
    await tester.pumpAndSettle();
    expect(diagnostics, findsNothing, reason: '再次点击原因文本收起诊断');
    expect(tester.takeException(), isNull);
  });
}

final class _PersistenceTransport extends RecordingDemoTransport {
  StreamController<ObservationRawFrame>? _health;
  StreamController<ObservationRawFrame>? _queue;
  int _healthRevision = 1;
  int _queueRevision = 1;
  int _pending = 0;
  int queueReads = 0;

  @override
  TestObservationFrames testObservationFrames(
    ObservationRequest<Object?> topic,
    TestObservationFrames upstream,
  ) {
    if (StudioObservation.of(topic) == StudioObservation.persistence) {
      final stream = _health = StreamController<ObservationRawFrame>();
      stream.add(
        observationSnapshot(
          StudioObservation.persistence.requestFor(),
          PersistenceStateSnapshot(
            revision: 1,
            state: ReadyPersistenceState(pendingCommits: 0),
          ),
          1,
        ),
      );
      return TestObservationFrames.controller(stream);
    }
    if (StudioObservation.of(topic) == StudioObservation.persistenceQueue) {
      final stream = _queue = StreamController<ObservationRawFrame>();
      stream.add(observationSnapshot(topic, _readQueue(), _queueRevision));
      return TestObservationFrames.controller(stream);
    }
    return upstream;
  }

  void commitHealth({required bool historyFault}) {
    _health!.add(
      _frame(
        ++_healthRevision,
        PersistenceStateSnapshot(
          revision: _healthRevision,
          state: const ReadyPersistenceState(pendingCommits: 0),
          historyFault: historyFault,
        ),
      ),
    );
  }

  void commitQueue(int pending) {
    _pending = pending;
    _queueRevision++;
    final stream = _queue;
    if (stream == null || stream.isClosed) return;
    stream.add(_frame(_queueRevision, _readQueue()));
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
        threads: const [],
      ),
    );
  }

  ObservationRawFrame _frame(int revision, Object payload) =>
      observationSnapshot(
        payload is PersistenceStateSnapshot
            ? StudioObservation.persistence.requestFor()
            : StudioObservation.persistenceQueue.requestFor(),
        payload,
        revision,
      );
}

final class _SuspendedGlobalDirectoryTransport extends RecordingDemoTransport {
  final globalDirectory = Completer<ObservationSource>();
  final openedTopics = <ObservationRequest>[];
  var failFirstMembers = true;

  @override
  Future<ObservationSource> open(
    ObservationRequest<Object?> topic, {
    required ClientResourceId resourceId,
  }) {
    openedTopics.add(topic);
    if (StudioObservation.of(topic) == StudioObservation.agentDirectory) {
      return globalDirectory.future;
    }
    if (StudioObservation.of(topic) == StudioObservation.sessionAgents &&
        topic.key == 'thread-main' &&
        failFirstMembers) {
      failFirstMembers = false;
      return Future.error(
        const StudioFailure(
          code: StudioFailureCode.unavailable,
          message: 'fixture member baseline unavailable',
          retryable: true,
          correlationId: 'session-agents-test',
        ),
      );
    }
    return super.open(topic, resourceId: resourceId);
  }
}

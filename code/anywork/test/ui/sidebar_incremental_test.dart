import '../support/test_app_lifecycle.dart';

import 'package:anywork/src/app/app_graph.dart';
import 'package:anywork/src/app/theme/material3_theme.dart';
import 'package:anywork/src/features/shell/sidebar/sidebar_connectors.dart';
import 'package:anywork/src/features/shell/sidebar/sidebar_views.dart';
import 'package:anywork/src/l10n/app_localizations.dart';
import 'package:anywork/src/presentation/providers/thread_directory_store.dart';
import 'package:anywork/src/shared/studio_driver_keys.dart';
import 'package:anywork_client/studio_client.dart';
import 'package:flutter/gestures.dart';
import 'package:flutter_riverpod/flutter_riverpod.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:material_ui/material_ui.dart';

import '../../../anywork_client/test/support/directory_feed.dart';
import '../support/pump_client_future.dart';
import '../support/recording_demo_transport.dart';
import '../support/test_statistics_feed.dart';

const _project = StudioProject(id: 'p', name: 'Project', path: '/project');
const _apps = SidebarHostApps(terminalUnavailableReason: 'Unavailable');

SessionDirectoryRow _row(String id) => SessionDirectoryRow(
  backend: const NativeAgentBackendView(
    config: NativeAgentConfigView(),
    status: ThreadStatusView.idle,
  ),
  sessionId: 'session-$id',
  agentId: 'agent-$id',
  threadId: id,
  workspaceId: _project.id,
  title: 'Row $id',
  mode: ThreadModeId.auto,
  delegationMode: DelegationMode.automatic,
  delegationPreference: DelegationPreference.balanced,
  updatedAt: DateTime.utc(2026),
  workspacePath: '/project',
);

Widget _host(Widget child, {double scale = 1, double width = 300}) =>
    MaterialApp(
      theme: pureStudioTheme(),
      localizationsDelegates: [
        AppLocalizations.delegate,
        ...GlobalMaterialLocalizations.delegates,
      ],
      supportedLocales: AppLocalizations.supportedLocales,
      home: Scaffold(
        body: Builder(
          builder: (context) => MediaQuery(
            data: MediaQuery.of(context)
                .copyWith(textScaler: TextScaler.linear(scale)),
            child: SizedBox(width: width, height: 420, child: child),
          ),
        ),
      ),
    );

Widget _sidebar({
  List<String> projectIds = const ['p'],
  String? selectedProjectId = 'p',
  String? standaloneProjectId,
  Set<String> pinnedProjectIds = const {},
}) => StudioSidebar(
  workspaceGroupsBuilder: (selection, builder, onPageChanged) =>
      SidebarWorkspaceGroups(
        selection: selection,
        pinnedWorkspaceIds: pinnedProjectIds,
        projectOrder: projectIds,
        builder: builder,
        onPageChanged: onPageChanged,
      ),
  data: SidebarData(
    projectIds: projectIds,
    selectedProjectId: selectedProjectId,
    standaloneProjectId: standaloneProjectId,
    pinnedProjectIds: pinnedProjectIds,
  ),
  projectStructureBuilder: (context, projectId, selection, empty, builder) =>
      SidebarProjectConnector(
        key: ValueKey(projectId),
        projectId: projectId,
        selection: selection,
        empty: empty,
        builder: builder,
      ),
  threadBuilder:
      (context, project, threadId, touch, archived, select, action) =>
          SidebarThreadConnector(
            threadId: threadId,
            project: project,
            hostApps: _apps,
            touchMode: touch,
            archived: archived,
            onSelect: select,
            onAction: action,
          ),
  onNewSession: () {},
  onAddProject: () {},
  onNewProjectSession: (_) {},
  onSelectThread: (_) {},
  onProjectAction: (_, _) {},
  onThreadAction: (_, _, _, _) {},
  onSettings: () {},
);

void main() {
  testWidgets(
    'sidebar header keeps button and search actions without key hints',
    (tester) async {
      final controller = TextEditingController();
      addTearDown(controller.dispose);
      var created = 0;
      final searches = <String>[];
      await tester.pumpWidget(
        _host(
          StatefulBuilder(
            builder: (context, setState) => SidebarHeader(
              searchController: controller,
              filter: DirectoryFilter.all,
              onSearchChanged: (value) => setState(() => searches.add(value)),
              onClearSearch: () => setState(controller.clear),
              onFilterChanged: (_) {},
              onNewSession: () => created++,
            ),
          ),
        ),
      );
      for (final hint in ['Ctrl+N', 'Ctrl+K', '⌘N', '⌘K']) {
        expect(find.text(hint), findsNothing);
      }
      await tester.tap(find.byKey(StudioDriverKeys.newSession));
      expect(created, 1);
      await tester.enterText(
        find.byKey(const ValueKey('sidebar-search')),
        'query',
      );
      await tester.pump();
      expect(searches, ['query']);
      await tester.tap(find.byKey(const ValueKey('sidebar-search-clear')));
      await tester.pump();
      expect(controller.text, isEmpty);
      expect(find.byKey(const ValueKey('sidebar-search-clear')), findsNothing);
    },
  );

  testWidgets(
    'production per-ID content update leaves B, project, shell and local UI intact',
    (tester) async {
      final transport = _Transport();
      final acp = _row('A').copyWith(
        backend: const AcpAgentBackendView(
          reference: AcpSessionReferenceView(
            accountId: 'peer',
            acpSessionId: 'external-A',
            cwd: '/project',
          ),
        ),
      );
      for (final id in ['A', 'B', for (var i = 0; i < 18; i++) 'extra-$i']) {
        transport.seedThread(id == 'A' ? acp : _row(id));
      }
      final graph = testAppGraph(
        transport: transport,
        statisticsFeed: const TestStatisticsFeedPort(),
      );
      graph.client.project.applyProjectDirectory(
        ProjectDirectoryState(revision: 1, values: const [_project]),
      );
      addTearDown(() async {
        final report = await pumpClientFuture(
          tester,
          graph.close(budget: ClientCloseBudget(const Duration(seconds: 5))),
          'close the sidebar graph',
        );
        expect(
          report.complete,
          isTrue,
          reason: report.unresolved
              .map((value) => '${value.owner}: ${value.reason}')
              .join('; '),
        );
      });
      await tester.pumpWidget(
        ProviderScope(
          overrides: [appGraphProvider.overrideWithValue(graph)],
          child: _host(_sidebar()),
        ),
      );
      await pumpClientUntil(
        tester,
        () => find.text('Row A').evaluate().isNotEmpty,
        'initial rows',
      );
      final channels = graph.client.channels;
      final observations = graph.client.observations;
      expect(observations.demandCount<SessionCostsStateView>('session-A'), 0);
      expect(transport.openedMetadataThreadIds.length, lessThan(20));
      final mouse = await tester.createGesture(kind: PointerDeviceKind.mouse);
      addTearDown(mouse.removePointer);
      await mouse.addPointer(location: tester.getCenter(find.text('Row A')));
      await tester.pump(const Duration(seconds: 1));
      await pumpClientUntil(
        tester,
        () => observations.demandCount<SessionCostsStateView>('session-A') == 1,
        'hover mounts exactly one cost demand',
      );
      final sharedCosts = channels.observeSessionCosts('session-A');
      addTearDown(
        () => pumpClientFuture(
          tester,
          sharedCosts.release(),
          'release shared cost demand on failure',
        ),
      );
      expect(observations.demandCount<SessionCostsStateView>('session-A'), 2);
      await mouse.moveTo(const Offset(700, 500));
      await tester.pumpAndSettle();
      await pumpClientUntil(
        tester,
        () => observations.demandCount<SessionCostsStateView>('session-A') == 1,
        'hover closes while the other consumer retains the topic',
      );
      await pumpClientFuture(
        tester,
        sharedCosts.release(),
        'release shared cost demand',
      );
      expect(observations.demandCount<SessionCostsStateView>('session-A'), 0);
      final search = find.byKey(const ValueKey('sidebar-search'));
      final openedBefore = transport.openedDirectoryQueries.length;
      await tester.enterText(search, 'Row');
      await tester.pump(const Duration(milliseconds: 199));
      expect(transport.openedDirectoryQueries, hasLength(openedBefore));
      await tester.pump(const Duration(milliseconds: 1));
      await pumpClientUntil(
        tester,
        () => transport.openedDirectoryQueries.length > openedBefore,
        'debounced search',
      );
      await pumpClientUntil(
        tester,
        () => find.text('Row B').evaluate().isNotEmpty,
        'new query rows',
      );
      final field = tester.widget<TextField>(search);
      final editor = field.controller;
      final editable = tester.widget<EditableText>(find.byType(EditableText));
      final focus = editable.focusNode;
      expect(focus.hasFocus, isTrue);
      final scroll = tester
          .widget<CustomScrollView>(
            find.byKey(const ValueKey('sidebar-project-tree')),
          )
          .controller!;
      scroll.jumpTo(100);
      await tester.pump();
      final status = find.byKey(const ValueKey('thread-status-slot-A'));
      Finder badge(Finder matching) =>
          find.descendant(of: status, matching: matching);
      expect(badge(find.byType(Tooltip)), findsNothing);
      final builds = <String, int>{};
      final previous = debugOnRebuildDirtyWidget;
      debugOnRebuildDirtyWidget = (element, builtOnce) {
        previous?.call(element, builtOnce);
        final widget = element.widget;
        final key = switch (widget) {
          SidebarThreadConnector() => widget.threadId,
          StudioSidebar() => 'shell',
          SidebarProjectConnector() => 'structure',
          SidebarProjectRow() => 'project',
          _ => null,
        };
        if (key != null) {
          builds.update(key, (value) => value + 1, ifAbsent: () => 1);
        }
      };
      addTearDown(() => debugOnRebuildDirtyWidget = previous);
      transport.emitThread(
        acp.copyWith(
          title: 'Renamed A',
          acpActivity: AcpDirectoryActivity.running,
        ),
        'A',
        revision: 2,
      );
      await pumpClientUntil(
        tester,
        () => find.text('Renamed A').evaluate().isNotEmpty,
        'A metadata update',
      );
      expect(badge(find.byType(CircularProgressIndicator)), findsOneWidget);
      expect(badge(find.bySemanticsLabel('Running')), findsOneWidget);
      for (final (activity, label, revision) in [
        (AcpDirectoryActivity.waitingInteraction, 'Waiting for input', 3),
        (AcpDirectoryActivity.parked, 'Waiting to resume', 4),
        (AcpDirectoryActivity.cancelling, 'Stopping current execution', 5),
      ]) {
        transport.emitThread(
          acp.copyWith(title: 'Renamed A', acpActivity: activity),
          'A',
          revision: revision,
        );
        await pumpClientUntil(
          tester,
          () => badge(find.bySemanticsLabel(label)).evaluate().isNotEmpty,
          'A status is $label',
        );
        final circles = badge(find.byType(CircularProgressIndicator));
        if (activity == AcpDirectoryActivity.waitingInteraction) {
          expect(badge(find.byIcon(Icons.help_outline)), findsOneWidget);
          expect(circles, findsNothing);
        } else if (activity == AcpDirectoryActivity.parked) {
          expect(badge(find.byIcon(Icons.hourglass_empty)), findsOneWidget);
          expect(circles, findsNothing);
        } else {
          expect(circles, findsOneWidget);
        }
      }
      transport.emitThread(acp.copyWith(title: 'Renamed A'), 'A', revision: 6);
      await pumpClientUntil(
        tester,
        () => badge(find.byType(Tooltip)).evaluate().isEmpty,
        'A activity cleared',
      );
      expect(builds['A'], greaterThan(0));
      for (final key in ['B', 'shell', 'project', 'structure']) {
        expect(
          builds[key] ?? 0,
          0,
          reason: '$key must not rebuild for A metadata',
        );
      }
      expect(tester.widget<TextField>(search).controller, same(editor));
      expect(editor!.text, 'Row');
      expect(focus.hasFocus, isTrue);
      expect(scroll.offset, 100);
      expect(
        transport.feeds,
        isEmpty,
        reason: 'directory rendering must not open history',
      );

      // Another consumer's borrow survives removal of the sidebar.
      final shared = graph.client.threadDirectory.observeThread('A');
      addTearDown(
        () => pumpClientFuture(
          tester,
          shared.release(),
          'release shared metadata on failure',
        ),
      );
      final beforeScrollClose = transport.directoryCloseCalls;
      scroll.jumpTo(scroll.position.maxScrollExtent);
      await pumpClientUntil(
        tester,
        () => transport.directoryCloseCalls > beforeScrollClose,
        'offscreen row metadata close completes',
      );
      await tester.pumpWidget(const SizedBox.shrink());
      await tester.pump();
      transport.emitThread(acp.copyWith(title: 'Shared A'), 'A', revision: 6);
      await pumpClientUntil(
        tester,
        () => shared.state.value.frame?.row?.title == 'Shared A',
        'the other metadata subscriber still receives updates',
      );
      expect(shared.state.value.closed, isFalse);
      await pumpClientFuture(
        tester,
        shared.release(),
        'release shared metadata',
      );
      expect(tester.takeException(), isNull);
    },
  );

  testWidgets(
    'collapsed and filtered projects demand only their visible page',
    (tester) async {
      final projects = [
        for (var index = 0; index < 80; index++)
          StudioProject(
            id: 'p-$index',
            name: 'Project $index',
            path: '/projects/$index',
          ),
      ];
      const standalone = StudioProject(
        id: 'standalone',
        kind: WorkspaceKind.standalone,
        name: 'Standalone',
        path: '/standalone',
      );
      const empty = StudioProject(
        id: 'empty',
        name: 'Label only',
        path: '/empty',
      );
      final transport = _Transport()
        ..directoryProjects = [...projects.reversed, empty, standalone]
        ..seedThread(
          _row('independent').copyWith(
            workspaceId: standalone.id,
            title: 'Specific conversation',
          ),
        );
      for (var index = 0; index < projects.length; index++) {
        transport.seedThread(
          _row('project-session-$index').copyWith(
            workspaceId: projects[index].id,
            title: index == 79
                ? 'Specific conversation'
                : 'Conversation $index',
            archived: index < 30,
          ),
        );
      }
      final graph = testAppGraph(
        transport: transport,
        statisticsFeed: const TestStatisticsFeedPort(),
      );
      graph.client.project.applyProjectDirectory(
        ProjectDirectoryState(
          revision: 1,
          values: [...projects, empty, standalone],
        ),
      );
      addTearDown(() async {
        await tester.pumpWidget(const SizedBox.shrink());
        final report = await pumpClientFuture(
          tester,
          graph.close(budget: testCloseBudget()),
          'close collapsed sidebar',
        );
        expect(report.complete, isTrue);
      });
      await tester.pumpWidget(
        ProviderScope(
          overrides: [appGraphProvider.overrideWithValue(graph)],
          child: _host(
            _sidebar(
              projectIds: projects.map((project) => project.id).toList(),
              selectedProjectId: null,
              standaloneProjectId: standalone.id,
              pinnedProjectIds: const {'p-0'},
            ),
          ),
        ),
      );
      final mounted = find.byWidgetPredicate(
        (widget) =>
            widget is SidebarProjectConnector &&
            widget.projectId != standalone.id,
      );
      expect(mounted.evaluate().length, lessThan(25));
      expect(find.text('Project 0'), findsOneWidget);
      expect(find.text('Project 79'), findsNothing);
      expect(
        transport.openedDirectoryQueries.every(
          (query) => query.workspaceId == standalone.id,
        ),
        isTrue,
      );

      final search = find.byKey(const ValueKey('sidebar-search'));
      final client = graph.client.threadDirectory;
      ThreadDirectoryFrame? groups() => client.observedWindows
          .where((frame) => frame.query.groupByWorkspace)
          .singleOrNull;
      Future<void> searchFor(String value) async {
        await tester.enterText(search, value);
        await tester.pump(const Duration(milliseconds: 220));
        await pumpClientUntil(
          tester,
          () => groups()?.query.search == value,
          'matching workspace page',
        );
      }

      await searchFor('no matching conversation');
      expect(groups()!.workspaceIds, isEmpty);
      expect(mounted, findsNothing);
      expect(
        client.observedWindows.where(
          (frame) => frame.query.workspaceId != standalone.id,
        ),
        hasLength(1),
      );

      await searchFor('Specific conversation');
      expect(groups()!.workspaceIds, ['p-79']);
      await pumpClientUntil(
        tester,
        () => find
            .byKey(StudioDriverKeys.threadRow('project-session-79'))
            .evaluate()
            .isNotEmpty,
        'offscreen project search result',
      );
      expect(mounted, findsOneWidget);
      await searchFor('Label only');
      expect(groups()!.workspaceIds, ['empty']);
      await pumpClientUntil(
        tester,
        () => find.text('Label only').evaluate().isNotEmpty,
        'matching project header without a session',
      );

      await tester.tap(find.byKey(const ValueKey('sidebar-search-clear')));
      await tester.tap(find.byKey(const ValueKey('sidebar-archived')));
      await pumpClientUntil(
        tester,
        () => groups()?.query.archived == true,
        'archive workspace page',
      );
      final expected = [
        'p-0',
        for (var index = 29; index > 0; index--) 'p-$index',
      ];
      final next = find.byKey(const ValueKey('sidebar-workspaces-next'));
      final previous = find.byKey(
        const ValueKey('sidebar-workspaces-previous'),
      );
      for (var page = 0; page < 3; page++) {
        final ids = expected.skip(page * 12).take(12).toList();
        await pumpClientUntil(
          tester,
          () => groups()?.workspaceIds.firstOrNull == ids.first,
          'archive workspace page ${page + 1}',
        );
        expect(groups()!.workspaceIds, ids);
        final firstProject = projects.firstWhere(
          (project) => project.id == ids.first,
        );
        await pumpClientUntil(
          tester,
          () => find.text(firstProject.name).evaluate().isNotEmpty,
          'first visible project on archive page ${page + 1}',
        );
        expect(
          mounted
              .evaluate()
              .map((element) {
                return (element.widget as SidebarProjectConnector).projectId;
              })
              .every(ids.contains),
          isTrue,
        );
        if (page < 2) {
          await tester.ensureVisible(next);
          await tester.tap(next);
        }
      }
      expect(tester.widget<IconButton>(next).onPressed, isNull);
      await tester.tap(previous);
      await pumpClientUntil(
        tester,
        () => groups()?.workspaceIds.firstOrNull == expected[12],
        'previous archive page',
      );
      expect(groups()!.workspaceIds, expected.skip(12).take(12));
    },
  );

  testWidgets(
    'narrow archived session hover shows all currencies and releases its root topic',
    (tester) async {
      tester.view
        ..devicePixelRatio = 1
        ..physicalSize = const Size(440, 280);
      addTearDown(tester.view.reset);
      final row = _row('thread-main').copyWith(
        sessionId: 'thread-main',
        agentId: 'thread-main',
        archived: true,
        title: '中文长标题用于验证悬浮详情在高倍率字号和矮窗口中仍可滚动',
        workspacePath: '/${List.filled(48, '长工作目录').join('/')}',
      );
      final phases = <String, List<ClientResourcePhase>>{};
      String? sourceOwner;
      final transport = _Transport(
        lifecycleRoot: ClientScope(
          owner: 'hover-test',
          resourceTrace: (id, _, owner, ownership, phase) {
            phases.putIfAbsent(owner, () => []).add(phase);
            if (ownership == ClientOwnership.owned &&
                owner.contains('studio.session_costs.v1')) {
              sourceOwner = owner;
            }
          },
        ),
      )..seedThread(row);
      await transport.archiveThread(
        row.threadId,
        operationId: const OperationId('archive-hover-fixture'),
      );
      final graph = testAppGraph(
        transport: transport,
        statisticsFeed: const TestStatisticsFeedPort(),
      );
      void publish(int revision, String dollars) {
        graph.client
            .sessionCosts(row.sessionId)
            .apply(
              SessionCostsStateView(
                sessionId: row.sessionId,
                rootAgentId: row.agentId,
                rootThreadId: row.threadId,
                archived: row.archived,
                ledgerRevision: revision,
                statisticsPending: false,
                statisticsGap: false,
                cost: SessionCostView(
                  sessionId: row.sessionId,
                  costs: CostSummary(
                    standard: CostTotals(
                      amounts: [
                        CurrencyTotal(currency: 'USD', knownAmount: dollars),
                        const CurrencyTotal(
                          currency: 'CNY',
                          knownAmount: '3.15',
                        ),
                        const CurrencyTotal(currency: 'JPY', knownAmount: '51'),
                      ],
                      coverage: CostCoverage.empty,
                      completeness: CostCompleteness.partial,
                    ),
                    actual: CostTotals.empty,
                  ),
                ),
              ),
              revision: revision,
            );
      }

      var selected = false;
      addTearDown(() async {
        await tester.pumpWidget(const SizedBox.shrink());
        final report = await pumpClientFuture(
          tester,
          graph.close(budget: testCloseBudget()),
          'close hover scope',
        );
        expect(report.complete, isTrue);
      });
      await tester.pumpWidget(
        ProviderScope(
          overrides: [appGraphProvider.overrideWithValue(graph)],
          child: _host(
            Align(
              alignment: Alignment.topLeft,
              child: SidebarThreadConnector(
                threadId: row.threadId,
                project: const StudioProject(
                  id: 'p',
                  name: 'Project',
                  path: '/project',
                  sshAlias: '长名称远程主机.example',
                ),
                hostApps: _apps,
                onSelect: (_) => selected = true,
                onAction: (_, _) {},
                archived: true,
              ),
            ),
            width: 220,
            scale: 1.6,
          ),
        ),
      );
      final rowFinder = find.byKey(StudioDriverKeys.threadRow(row.threadId));
      await pumpClientUntil(
        tester,
        () => rowFinder.evaluate().isNotEmpty,
        'narrow row ready',
      );
      final rowPosition = tester.getCenter(rowFinder);
      final mouse = await tester.createGesture(kind: PointerDeviceKind.mouse);
      addTearDown(mouse.removePointer);
      await mouse.addPointer(location: rowPosition);
      await tester.pump(const Duration(milliseconds: 200));
      await tester.pumpAndSettle();
      final sessionId = row.sessionId;
      final costOwners = ['costs:$sessionId', sourceOwner!];
      expect(graph.client.selection.state.selectedThreadId, isNull);
      expect(
        graph.client.observations.demandCount<SessionCostsStateView>(sessionId),
        1,
      );
      publish(20, '1.235');
      await tester.pump();
      expect(find.text(r'$1.24'), findsOneWidget);
      for (var step = 1; step <= 100; step++) {
        publish(20 + step, '${step + 1}.235');
        await tester.pump();
        expect(find.text('\$${step + 1}.24'), findsOneWidget);
      }
      for (final owner in costOwners) {
        expect(phases[owner], [
          ClientResourcePhase.registered,
          ClientResourcePhase.acquired,
        ]);
      }
      final tooltipScroll = find.ancestor(
        of: find.text(r'$101.24'),
        matching: find.byType(Scrollable),
      );
      final scroll = tester.state<ScrollableState>(tooltipScroll);
      expect(scroll.position.maxScrollExtent, greaterThan(0));
      final inside = tester.getCenter(tooltipScroll);
      await mouse.moveTo(inside);
      await tester.pumpAndSettle();
      await tester.sendEventToBinding(
        PointerScrollEvent(
          kind: PointerDeviceKind.mouse,
          device: 1,
          position: inside,
          scrollDelta: const Offset(0, 280),
        ),
      );
      await tester.pumpAndSettle();
      expect(scroll.position.pixels, greaterThan(0));
      expect(selected, isFalse);
      await mouse.moveTo(const Offset(2, 270));
      await tester.pump(const Duration(milliseconds: 200));
      await tester.pumpAndSettle();
      await pumpClientUntil(
        tester,
        () =>
            graph.client.observations.demandCount<SessionCostsStateView>(
                  sessionId,
                ) ==
                0 &&
            costOwners.every(
              (owner) =>
                  phases[owner]?.last == ClientResourcePhase.releaseCompleted,
            ),
        'hover lease retired',
      );
      for (final owner in costOwners) {
        expect(phases[owner], [
          ClientResourcePhase.registered,
          ClientResourcePhase.acquired,
          ClientResourcePhase.releaseRequested,
          ClientResourcePhase.releaseCompleted,
        ]);
      }
      await tester.tapAt(rowPosition);
      expect(selected, isFalse);
      expect(tester.takeException(), isNull);
    },
  );

  testWidgets('long SSH Host stays bounded at narrow width and large text', (
    tester,
  ) async {
    const alias =
        'production-cluster-with-an-extremely-long-host-name.example.org';
    var created = false;
    var toggles = 0;
    await tester.pumpWidget(
      _host(
        SidebarProjectRow(
          project: const StudioProject(
            id: 'p',
            name: 'Project',
            path: '/project',
            sshAlias: alias,
          ),
          selected: false,
          expanded: true,
          pinned: false,
          touchMode: true,
          onToggle: () => toggles++,
          onNewSession: () => created = true,
          onAction: (_) {},
        ),
        scale: 1.7,
      ),
    );
    expect(find.text(alias), findsOneWidget);
    expect(find.byTooltip(alias), findsOneWidget);
    final nameRect = tester.getRect(find.text(_project.name));
    final aliasRect = tester.getRect(find.text(alias));
    final newSession = find.byKey(StudioDriverKeys.projectNewSession('p'));
    final newSessionRect = tester.getRect(newSession);
    final rowRect = tester.getRect(find.byType(SidebarProjectRow));
    expect(nameRect.width, greaterThan(0));
    expect(aliasRect.width, greaterThan(0));
    expect(nameRect.right, lessThanOrEqualTo(aliasRect.left));
    expect(aliasRect.right, lessThanOrEqualTo(newSessionRect.left));
    expect(nameRect.left, greaterThanOrEqualTo(rowRect.left));
    expect(newSessionRect.right, lessThanOrEqualTo(rowRect.right));
    await tester.tap(find.text(_project.name));
    expect(toggles, 1, reason: '项目名整行折叠，不需要命中小箭头');
    await tester.tap(newSession);
    expect(created, isTrue);
    expect(toggles, 1, reason: '行内新建会话按钮不折叠项目');
    await tester.tap(find.byKey(StudioDriverKeys.projectExpand('p')));
    expect(toggles, 2, reason: '展开指示槽位仍然落在整行折叠热区内');
    await tester.longPress(find.text(alias));
    await tester.pumpAndSettle();
    expect(
      find.text(alias),
      findsNWidgets(2),
      reason: 'the tooltip exposes the full, untruncated SSH host',
    );
    expect(tester.takeException(), isNull);
  });

  testWidgets('blocked project row still toggles and always keeps its menu', (
    tester,
  ) async {
    var toggles = 0;
    var created = 0;
    await tester.pumpWidget(
      _host(
        SidebarProjectRow(
          project: _project,
          selected: false,
          expanded: false,
          pinned: false,
          recoveryIssue: const StudioRecoveryIssue(
            id: 'blocked-project',
            scope: RecoveryIssueScope.project,
            category: RecoveryIssueCategory.repository,
            impact: RecoveryIssueImpact.accessBlocked,
            availableActions: [RecoveryIssueAction.retry],
            workspaceId: 'p',
            detail: 'Project storage is unavailable',
          ),
          onToggle: () => toggles++,
          onNewSession: () => created++,
          onAction: (_) {},
        ),
      ),
    );
    final row = find.byKey(StudioDriverKeys.projectRow('p'));
    final menu = find.byKey(StudioDriverKeys.projectMenu('p'));
    expect(
      tester
          .widget<Visibility>(
            find.ancestor(of: menu, matching: find.byType(Visibility)).first,
          )
          .visible,
      isTrue,
      reason: '阻塞恢复问题的项目行不靠悬停就保留更多菜单（含重试恢复）',
    );
    expect(
      tester
          .widget<IconButton>(
            find.byKey(StudioDriverKeys.projectNewSession('p')),
          )
          .onPressed,
      isNull,
      reason: '访问受阻的项目不能新建会话',
    );
    expect(
      tester
          .widget<Semantics>(
            find.descendant(of: row, matching: find.byType(Semantics)).first,
          )
          .properties
          .expanded,
      isFalse,
    );

    final rowRect = tester.getRect(row);
    await tester.tapAt(Offset(rowRect.center.dx, rowRect.center.dy));
    expect(toggles, 1, reason: '行内标题与操作之间的留白同样折叠项目');
    expect(created, 0);
    expect(tester.takeException(), isNull);
  });

  testWidgets(
    'hovered row actions follow the pointer without toggling the project',
    (tester) async {
      final first = _project;
      const second = StudioProject(
        id: 'second',
        name: 'Second project',
        path: '/second',
      );
      final toggled = <String>[];
      Widget projectRow(StudioProject project) => SidebarProjectRow(
        project: project,
        selected: false,
        expanded: false,
        pinned: false,
        onToggle: () => toggled.add(project.id),
        onNewSession: () {},
        onAction: (_) {},
      );
      await tester.pumpWidget(
        _host(Column(children: [projectRow(first), projectRow(second)])),
      );
      final firstMenu = find.byKey(StudioDriverKeys.projectMenu(first.id));
      final secondMenu = find.byKey(StudioDriverKeys.projectMenu(second.id));
      final mouse = await tester.createGesture(kind: PointerDeviceKind.mouse);
      addTearDown(mouse.removePointer);
      await mouse.addPointer();
      expect(firstMenu, findsOneWidget);
      expect(secondMenu, findsOneWidget);
      expect(
        tester
            .widget<Visibility>(
              find
                  .ancestor(of: firstMenu, matching: find.byType(Visibility))
                  .first,
            )
            .visible,
        isFalse,
      );

      await mouse.moveTo(
        tester.getCenter(find.byKey(StudioDriverKeys.projectRow(first.id))),
      );
      await tester.pump(const Duration(milliseconds: 350));
      await tester.pumpAndSettle();
      expect(find.text('/project'), findsOneWidget);
      expect(find.text('/second'), findsNothing);
      expect(
        tester
            .widget<Visibility>(
              find
                  .ancestor(of: firstMenu, matching: find.byType(Visibility))
                  .first,
            )
            .visible,
        isTrue,
      );
      await mouse.moveTo(
        tester.getCenter(find.byKey(StudioDriverKeys.projectRow(second.id))),
      );
      await tester.pump(const Duration(milliseconds: 350));
      await tester.pumpAndSettle();
      expect(find.text('/project'), findsNothing);
      expect(find.text('/second'), findsOneWidget);
      expect(
        tester
            .widget<Visibility>(
              find
                  .ancestor(of: firstMenu, matching: find.byType(Visibility))
                  .first,
            )
            .visible,
        isFalse,
      );
      expect(
        tester
            .widget<Visibility>(
              find
                  .ancestor(of: secondMenu, matching: find.byType(Visibility))
                  .first,
            )
            .visible,
        isTrue,
      );
      expect(toggled, isEmpty, reason: '悬停只显示行内操作，不折叠项目');
      await mouse.moveTo(const Offset(290, 400));
      await tester.pump(const Duration(milliseconds: 350));
      await tester.pumpAndSettle();
      expect(find.text('/project'), findsNothing);
      expect(find.text('/second'), findsNothing);
      expect(
        tester
            .widget<Visibility>(
              find
                  .ancestor(of: secondMenu, matching: find.byType(Visibility))
                  .first,
            )
            .visible,
        isFalse,
      );
    },
  );

  testWidgets('non-selectable archived row keeps its restore action visible', (
    tester,
  ) async {
    final actions = <SidebarThreadAction>[];
    await tester.pumpWidget(
      _host(
        SidebarThreadRow(
          row: _row('archived'),
          project: _project,
          selected: false,
          pinned: false,
          hostApps: _apps,
          archived: true,
          onSelect: () => fail('archived row must not select'),
          onAction: actions.add,
        ),
      ),
    );
    final row = find.byKey(StudioDriverKeys.threadRow('archived'));
    final restore = find.byKey(const ValueKey('thread-restore-archived'));
    final mouse = await tester.createGesture(kind: PointerDeviceKind.mouse);
    addTearDown(mouse.removePointer);
    await mouse.addPointer();
    expect(restore, findsOneWidget);
    expect(
      tester
          .widget<Visibility>(
            find.ancestor(of: restore, matching: find.byType(Visibility)).first,
          )
          .visible,
      isTrue,
    );
    await tester.tap(row);
    expect(actions, isEmpty, reason: 'the archived row must not activate');
    await mouse.moveTo(tester.getCenter(row));
    await tester.pump(const Duration(milliseconds: 1));
    expect(
      tester
          .widget<Visibility>(
            find.ancestor(of: restore, matching: find.byType(Visibility)).first,
          )
          .visible,
      isTrue,
    );
    await tester.tap(restore);
    expect(actions, [SidebarThreadAction.restore]);
    expect(tester.takeException(), isNull);

    await mouse.moveTo(const Offset(290, 400));
    await tester.pumpAndSettle();
    actions.clear();
    await tester.pumpWidget(const SizedBox.shrink());
    await tester.pumpWidget(
      _host(
        SidebarThreadRow(
          row: _row('archived'),
          project: _project,
          selected: false,
          pinned: false,
          hostApps: _apps,
          archived: true,
          touchMode: true,
          onSelect: () => fail('archived row must not select'),
          onAction: actions.add,
        ),
      ),
    );
    expect(
      tester
          .widget<Visibility>(
            find.ancestor(of: restore, matching: find.byType(Visibility)).first,
          )
          .visible,
      isTrue,
    );
    await tester.tap(restore);
    expect(actions, [SidebarThreadAction.restore]);
  });

  testWidgets(
    'production metadata retry retains only its identity and rebinds Client',
    (tester) async {
      final transport = _Transport()..seedThread(_row('A'));
      transport.failMetadataOpen = StateError('metadata offline');
      final first = testAppGraph(
        transport: transport,
        statisticsFeed: const TestStatisticsFeedPort(),
      );
      final replacementTransport = _Transport();
      final replacement = testAppGraph(
        transport: replacementTransport,
        statisticsFeed: const TestStatisticsFeedPort(),
      );
      final container = ProviderContainer(
        overrides: [appGraphProvider.overrideWithValue(first)],
      );
      addTearDown(() async {
        container.dispose();
        final firstReport = await pumpClientFuture(
          tester,
          first.close(budget: ClientCloseBudget(const Duration(seconds: 5))),
          'close the retired Client graph',
        );
        final replacementReport = await pumpClientFuture(
          tester,
          replacement.close(
            budget: ClientCloseBudget(const Duration(seconds: 5)),
          ),
          'close the replacement Client graph',
        );
        expect(
          firstReport.complete,
          isTrue,
          reason: firstReport.unresolved
              .map((value) => '${value.owner}: ${value.reason}')
              .join('; '),
        );
        expect(
          replacementReport.complete,
          isTrue,
          reason: replacementReport.unresolved
              .map((value) => '${value.owner}: ${value.reason}')
              .join('; '),
        );
      });
      Widget row() => SidebarThreadConnector(
        threadId: 'A',
        project: _project,
        hostApps: _apps,
        onSelect: (_) {},
        onAction: (_, _) {},
      );
      await tester.pumpWidget(
        UncontrolledProviderScope(container: container, child: _host(row())),
      );
      await pumpClientUntil(
        tester,
        () => find
            .byKey(const ValueKey('sidebar-thread-error-A'))
            .evaluate()
            .isNotEmpty,
        'initial metadata failure',
      );
      expect(find.text('Row A'), findsNothing);
      await tester.tap(find.byType(TextButton));
      await pumpClientUntil(
        tester,
        () => find.text('Row A').evaluate().isNotEmpty,
        'metadata retry',
      );
      transport.failMetadataOpen = StateError('refresh offline');
      await pumpClientFuture(
        tester,
        container.read(threadMetadataDemandProvider('A')).refresh(),
        'failed metadata refresh',
      );
      await pumpClientUntil(
        tester,
        () => find
            .byKey(const ValueKey('sidebar-thread-error-A'))
            .evaluate()
            .isNotEmpty,
        'retained metadata failure',
      );
      expect(find.text('Row A'), findsOneWidget);
      expect(
        find.byKey(const ValueKey('sidebar-thread-error-A')),
        findsOneWidget,
      );

      // Same thread ID on a new Client must not read the retired Client's row.
      container.updateOverrides([
        appGraphProvider.overrideWithValue(replacement),
      ]);
      await tester.pump();
      await pumpClientUntil(
        tester,
        () => find
            .byKey(const ValueKey('sidebar-thread-missing-A'))
            .evaluate()
            .isNotEmpty,
        'replacement Client absence',
      );
      expect(find.text('Row A'), findsNothing);
      expect(
        find.byKey(const ValueKey('sidebar-thread-error-A')),
        findsNothing,
      );
      // The external container outlives the row. Keep its scheduling scope
      // mounted while autoDispose processes the last row listener.
      await tester.pumpWidget(
        UncontrolledProviderScope(
          container: container,
          child: const SizedBox.shrink(),
        ),
      );
      await pumpClientUntil(
        tester,
        () => replacementTransport.directoryCloseCalls == 1,
        'last replacement borrow released',
      );
      expect(transport.directoryCloseCalls, greaterThan(0));
      expect(replacementTransport.directoryCloseCalls, 1);
    },
  );

  testWidgets(
    'content distinguishes initial loading, absence and retained failure',
    (tester) async {
      var retries = 0;
      Widget content({
        SessionDirectoryRow? row,
        bool loading = false,
        bool loaded = false,
        String? error,
      }) => _host(
        SidebarThreadContent(
          threadId: 'A',
          row: row,
          loading: loading,
          loaded: loaded,
          error: error,
          onRetry: () => retries++,
          rowBuilder: (row) => Text(row.title),
        ),
      );
      await tester.pumpWidget(content(loading: true));
      expect(
        find.byKey(const ValueKey('sidebar-thread-loading-A')),
        findsOneWidget,
      );
      await tester.pumpWidget(content(loaded: true));
      expect(
        find.byKey(const ValueKey('sidebar-thread-missing-A')),
        findsOneWidget,
      );
      await tester.pumpWidget(
        content(row: _row('A'), loaded: true, error: 'metadata unavailable'),
      );
      expect(find.text('Row A'), findsOneWidget);
      expect(find.text('metadata unavailable'), findsOneWidget);
      await tester.tap(find.byType(TextButton));
      expect(retries, 1);
      expect(
        find.byKey(const ValueKey('sidebar-thread-missing-A')),
        findsNothing,
      );
    },
  );
}

final class _Transport extends RecordingDemoTransport
    with DirectoryFeedFixture {
  _Transport({super.lifecycleRoot}) {
    directoryProjects = const [_project];
  }

  @override
  ClientScope get lifecycleScope => contentScope;

  Object? failMetadataOpen;

  @override
  Future<ThreadObservationHandle> openThreadObservation(
    String threadId, {
    required ClientResourceId resourceId,
  }) {
    final failure = failMetadataOpen;
    failMetadataOpen = null;
    if (failure != null) return Future.error(failure);
    return super.openThreadObservation(threadId, resourceId: resourceId);
  }
}

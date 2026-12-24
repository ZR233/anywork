import 'package:anywork/src/presentation/providers/typed_observation.dart';
import 'package:anywork_client/observation_requests.dart';
import 'package:anywork_client/observation_composition.dart';

import '../../../anywork_client/test/support/studio_observation_fixture.dart';
import '../support/test_app_lifecycle.dart';

import 'dart:async';

import 'package:anywork/src/app/app_graph.dart';
import 'package:anywork/src/app/theme/material3_theme.dart';
import 'package:anywork/src/features/settings/mcp_catalog_view.dart';
import 'package:anywork/src/features/settings/settings_mcp_tab.dart';
import 'package:anywork/src/features/settings/settings_skills_tab.dart';
import 'package:anywork/src/features/status/thread_status_bar.dart';
import 'package:anywork/src/features/status/status_view.dart';
import 'package:anywork/src/features/status/started_items_panel.dart';

import '../support/fake_studio/statistics/demo_agent_statistics_port.dart';

import 'package:anywork_client/studio_client.dart';
import 'package:anywork/src/l10n/app_localizations.dart';
import 'package:anywork/src/shared/studio_driver_keys.dart';
import 'package:anywork/src/shared/studio_copy_button.dart';
import 'package:material_ui/material_ui.dart';
import 'package:flutter_riverpod/flutter_riverpod.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:flutter/services.dart';

import '../support/pump_client_future.dart';
import '../support/test_statistics_feed.dart';

void main() {
  TestWidgetsFlutterBinding.ensureInitialized();

  testWidgets('skill sources stay attached to their rows after search', (
    tester,
  ) async {
    final graph = testAppGraph(
      statisticsFeed: const TestStatisticsFeedPort(),
      transport: TestDemoStudioTransport(),
    );
    final container = ProviderContainer(
      overrides: [appGraphProvider.overrideWithValue(graph)],
    );
    await pumpClientFuture(
      tester,
      graph.client.bootstrap(),
      'skills bootstrap',
    );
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
          home: const Scaffold(
            body: SkillsTab(visible: true, workspaceId: 'project-local'),
          ),
        ),
      ),
    );
    await tester.pumpAndSettle();
    Finder label(String name, String text) => find.descendant(
      of: find.byKey(PageStorageKey('skill-details-$name')),
      matching: find.text(text),
    );
    expect(label('flutter-ui-polish', '用户'), findsOneWidget);
    expect(label('studio-settings', '内置'), findsOneWidget);
    expect(label('runtime-review', '项目'), findsOneWidget);
    const description = 'Review runtime behavior, lifecycle, and concurrency.';
    expect(find.text(description), findsNothing);
    await tester.enterText(find.byType(TextField), 'lifecycle');
    await tester.pump(const Duration(milliseconds: 160));
    await tester.pumpAndSettle();
    expect(label('runtime-review', '项目'), findsOneWidget);
    expect(find.text('studio-settings'), findsNothing);
    expect(find.text(description), findsNothing);
    await tester.tap(find.text('runtime-review'));
    await tester.pumpAndSettle();
    expect(find.text(description), findsOneWidget);
    await tester.tap(find.text('runtime-review'));
    await tester.pumpAndSettle();
    expect(find.text(description), findsNothing);
    await tester.pumpWidget(const SizedBox.shrink());
    container.dispose();
    final report = await pumpClientFuture(
      tester,
      graph.close(budget: ClientCloseBudget(const Duration(seconds: 5))),
      'skills teardown',
    );
    expect(report.complete, isTrue);
  });

  testWidgets(
    'McpTab detects desktop, filters entries and toggles Host and SSH services',
    (tester) async {
      final transport = TestDemoStudioTransport(lspActivityLoop: false);
      await transport.saveSshServer(
        const SaveSshServerCommand(
          alias: 'gpu-box',
          hostName: '10.0.0.12',
          port: 22,
          username: 'ubuntu',
        ),
      );
      final graph = testAppGraph(
        statisticsFeed: const TestStatisticsFeedPort(),
        transport: transport,
        clientId: 'mcp-settings-ui',
      );
      final container = ProviderContainer(
        overrides: [appGraphProvider.overrideWithValue(graph)],
      );
      await pumpClientFuture(
        tester,
        graph.client.bootstrap(),
        'mcp settings bootstrap',
      );
      String? sshAlias;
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
              body: SizedBox(
                width: 1100,
                height: 800,
                child: StatefulBuilder(
                  builder: (context, setState) => McpTab(
                    visible: true,
                    sshAlias: sshAlias,
                    onScope: (scope) => setState(() {
                      sshAlias = switch (scope) {
                        SshMcpScope(:final sshAlias) => sshAlias,
                        _ => null,
                      };
                    }),
                  ),
                ),
              ),
            ),
          ),
        ),
      );
      await tester.pumpAndSettle();

      // Settings MCP tab shows static desired config without runtime reconnect buttons.
      expect(find.byKey(StudioDriverKeys.mcpResetAll), findsNothing);
      expect(find.byKey(StudioDriverKeys.mcpServerRow('dart')), findsOneWidget);
      expect(find.byKey(StudioDriverKeys.mcpResetServer('dart')), findsNothing);
      expect(
        find.descendant(
          of: find.byKey(StudioDriverKeys.mcpServerRow('dart')),
          matching: find.text('主机'),
        ),
        findsNothing,
      );

      final desktop = find.byKey(StudioDriverKeys.mcpServerRow('dsh_cua'));
      expect(desktop, findsOneWidget);
      expect(find.byKey(const ValueKey('mcp-toggle-dsh_cua')), findsNothing);
      await tester.tap(find.text('电脑操作'));
      await tester.pumpAndSettle();
      await tester.tap(find.byKey(const ValueKey('mcp-detect')));
      await tester.pumpAndSettle();
      expect(find.text('未找到 DeepSeek Harness'), findsOneWidget);
      await tester.tap(find.text('电脑操作'));
      await tester.pumpAndSettle();

      // Create a new Host MCP single-file TOML document.
      await tester.tap(
        find.byKey(const ValueKey<String>('mcp-create-document')),
      );
      await tester.pumpAndSettle();
      await tester.enterText(
        find.byKey(const ValueKey<String>('mcp-create-id-input')),
        'git_tools',
      );
      await tester.enterText(
        find.byKey(const ValueKey('mcp-input-command')),
        'uvx',
      );
      await tester.enterText(
        find.byKey(const ValueKey('mcp-input-args')),
        'mcp-server-git',
      );
      await tester.tap(
        find.byKey(const ValueKey<String>('mcp-create-confirm')),
      );
      await tester.pumpAndSettle();

      expect(
        find.byKey(StudioDriverKeys.mcpServerRow('git_tools')),
        findsOneWidget,
      );

      await tester.enterText(find.byKey(const ValueKey('mcp-search')), 'git');
      await tester.pumpAndSettle();
      expect(find.byKey(StudioDriverKeys.mcpServerRow('dart')), findsNothing);
      await tester.tap(find.byKey(const ValueKey('mcp-toggle-git_tools')));
      await tester.pumpAndSettle();
      expect(
        tester
            .widget<Switch>(find.byKey(const ValueKey('mcp-toggle-git_tools')))
            .value,
        isFalse,
      );
      await tester.enterText(find.byKey(const ValueKey('mcp-search')), '');
      await tester.pumpAndSettle();
      // Switch to SSH · gpu-box and create a server owned by that scope.
      await tester.tap(
        find.byKey(const ValueKey<String>('mcp-scope-selector')),
      );
      await tester.pumpAndSettle();
      await tester.tap(find.text('SSH · gpu-box').last);
      await tester.pumpAndSettle();
      expect(desktop, findsNothing);

      await tester.tap(
        find.byKey(const ValueKey<String>('mcp-create-document')),
      );
      await tester.pumpAndSettle();
      await tester.enterText(
        find.byKey(const ValueKey<String>('mcp-create-id-input')),
        'remote_pg',
      );
      await tester.enterText(
        find.byKey(const ValueKey('mcp-input-command')),
        'uvx',
      );
      await tester.enterText(
        find.byKey(const ValueKey('mcp-input-args')),
        'mcp-server-postgres',
      );
      await tester.tap(
        find.byKey(const ValueKey<String>('mcp-create-confirm')),
      );
      await tester.pumpAndSettle();

      expect(
        find.byKey(StudioDriverKeys.mcpServerRow('remote_pg')),
        findsOneWidget,
      );

      // Disabling a scope-owned document must keep its command and arguments.
      await tester.tap(find.byKey(const ValueKey('mcp-toggle-remote_pg')));
      await tester.pumpAndSettle();
      final sshSnapshot = container
          .read(
            observe<McpCatalogSnapshot>(const SshMcpScope(sshAlias: 'gpu-box')),
          )
          .value!;
      final disabledEntry = sshSnapshot.entries.firstWhere(
        (entry) => entry.id == 'remote_pg',
      );
      expect(
        disabledEntry.effectiveSource,
        McpEffectiveSource.sshOverrideServer,
      );

      expect(disabledEntry.configStatus, McpConfigStatusKind.disabled);
      await tester.tap(find.byKey(const ValueKey('mcp-more-remote_pg')));
      await tester.pumpAndSettle();
      expect(find.byKey(const ValueKey('mcp-disable-remote_pg')), findsNothing);
      await tester.tap(
        find.byKey(const ValueKey<String>('mcp-delete-remote_pg')),
      );
      await tester.pumpAndSettle();
      await tester.tap(find.byKey(const ValueKey('mcp-delete-confirm')));
      await tester.pumpAndSettle();
      final afterDelete = container
          .read(
            observe<McpCatalogSnapshot>(const SshMcpScope(sshAlias: 'gpu-box')),
          )
          .value!;
      expect(
        afterDelete.entries.any((entry) => entry.id == 'remote_pg'),
        isFalse,
      );

      await tester.pumpWidget(const SizedBox.shrink());
      container.dispose();
      final report = await pumpClientFuture(
        tester,
        graph.close(budget: ClientCloseBudget(const Duration(seconds: 5))),
        'mcp settings teardown',
      );
      expect(report.complete, isTrue);
    },
  );

  testWidgets(
    'McpCatalogView grays out unavailable built-in Zhipu cards without switches while preserving custom diagnostics',
    (tester) async {
      const hostScope = HostMcpScope();
      const sshScope = SshMcpScope(sshAlias: 'gpu-box');
      const readerEndpoint = 'https://open.bigmodel.cn/api/mcp/web_reader/mcp';
      final edited = <String>[];
      final deleted = <String>[];
      final clipboard = <String>[];
      final messenger = tester.binding.defaultBinaryMessenger;
      messenger.setMockMethodCallHandler(SystemChannels.platform, (call) async {
        if (call.method == 'Clipboard.setData') {
          clipboard.add((call.arguments as Map)['text'] as String);
        }
        return null;
      });
      addTearDown(
        () => messenger.setMockMethodCallHandler(SystemChannels.platform, null),
      );

      Widget buildCatalog({
        required McpScope scope,
        required List<McpCatalogEntry> entries,
      }) => MaterialApp(
        theme: pureStudioTheme(),
        locale: const Locale('zh'),
        localizationsDelegates: [
          AppLocalizations.delegate,
          ...GlobalMaterialLocalizations.delegates,
        ],
        supportedLocales: AppLocalizations.supportedLocales,
        home: Scaffold(
          body: SizedBox(
            width: 960,
            height: 680,
            child: McpCatalogView(
              scope: scope,
              aliases: const ['gpu-box'],
              ready: true,
              onScope: (_) {},
              onAdd: () {},
              onRefresh: () {},
              onRepair: (_) {},
              onDelete: (_, id, _) => deleted.add(id),
              onDetect: () {},
              onChoose: () {},
              onToggle: (_, _) {},
              onEdit: (entry, _) => edited.add(entry.id),
              onDisable: (_) {},
              diagnostics: const [],
              entries: entries,
            ),
          ),
        ),
      );

      await tester.pumpWidget(
        buildCatalog(
          scope: hostScope,
          entries: const [
            McpCatalogEntry(
              id: 'zhipu_search',
              builtIn: true,
              transport: 'streamableHttp',
              endpointSummary:
                  'https://open.bigmodel.cn/api/mcp/web_search_prime/mcp',
              effectiveSource: McpEffectiveSource.hostBuiltin,
              configStatus: McpConfigStatusKind.missingPrereq,
              message: 'Enable a Zhipu Coding Plan account with a valid token to use this server',
              document: McpDocumentRef(
                scope: hostScope,
                relativePath: 'mcp/host/zhipu_search.toml',
              ),
            ),
            McpCatalogEntry(
              id: 'zhipu_reader',
              builtIn: true,
              transport: 'streamableHttp',
              endpointSummary: readerEndpoint,
              effectiveSource: McpEffectiveSource.hostBuiltin,
              configStatus: McpConfigStatusKind.enabled,
              document: McpDocumentRef(
                scope: hostScope,
                relativePath: 'mcp/host/zhipu_reader.toml',
              ),
            ),
            McpCatalogEntry(
              id: 'custom_missing',
              transport: 'streamableHttp',
              endpointSummary: 'https://example.com/mcp',
              effectiveSource: McpEffectiveSource.hostServer,
              configStatus: McpConfigStatusKind.missingPrereq,
              message: 'Missing env CUSTOM_TOKEN',
              document: McpDocumentRef(
                scope: hostScope,
                relativePath: 'mcp/host/custom_missing.toml',
              ),
            ),
          ],
        ),
      );
      await tester.pumpAndSettle();

      // Unavailable built-in Zhipu card: localized requirement and read-only details.
      final searchRow = find.byKey(
        StudioDriverKeys.mcpServerRow('zhipu_search'),
      );
      expect(searchRow, findsOneWidget);
      expect(
        find.descendant(
          of: searchRow,
          matching: find.text('需要已启用的智谱 Coding Plan 账号'),
        ),
        findsOneWidget,
      );
      expect(
        find.byKey(const ValueKey('mcp-toggle-zhipu_search')),
        findsNothing,
      );
      expect(find.byKey(const ValueKey('mcp-more-zhipu_search')), findsNothing);
      expect(
        find.byKey(StudioDriverKeys.mcpServerError('zhipu_search')),
        findsNothing,
      );
      await tester.tap(searchRow);
      await tester.pumpAndSettle();
      expect(edited, isNot(contains('zhipu_search')));

      // The built-in endpoint is hidden until the user opens its read-only details.
      final readerRow = find.byKey(
        StudioDriverKeys.mcpServerRow('zhipu_reader'),
      );
      expect(readerRow, findsOneWidget);
      expect(find.text(readerEndpoint), findsNothing);
      expect(
        find.byKey(const ValueKey('mcp-toggle-zhipu_reader')),
        findsOneWidget,
      );
      expect(
        tester
            .widget<Switch>(
              find.byKey(const ValueKey('mcp-toggle-zhipu_reader')),
            )
            .value,
        isTrue,
      );
      final more = find.byKey(const ValueKey('mcp-more-zhipu_reader'));
      expect(more, findsOneWidget);
      await tester.ensureVisible(more);
      await tester.tap(more);
      await tester.pumpAndSettle();
      await tester.tap(find.text('打开详情'));
      await tester.pumpAndSettle();
      final details = find.byType(AlertDialog);
      expect(
        find.descendant(of: details, matching: find.text(readerEndpoint)),
        findsOneWidget,
      );
      expect(
        find.descendant(of: details, matching: find.byType(TextField)),
        findsNothing,
      );
      await tester.tap(
        find.descendant(
          of: details,
          matching: find.byType(StudioCopyIconButton),
        ),
      );
      await tester.pump();
      expect(clipboard, [readerEndpoint]);
      expect(edited, isEmpty);
      await tester.tap(
        find.descendant(of: details, matching: find.byType(TextButton)),
      );
      await tester.pumpAndSettle();
      expect(find.text(readerEndpoint), findsNothing);

      await tester.tap(find.text('zhipu_reader'));
      await tester.pumpAndSettle();
      expect(edited, contains('zhipu_reader'));

      // Custom missingPrereq server still shows diagnostic error, switch, and menu.
      expect(
        find.byKey(StudioDriverKeys.mcpServerError('custom_missing')),
        findsOneWidget,
      );
      expect(
        find.byKey(const ValueKey('mcp-toggle-custom_missing')),
        findsOneWidget,
      );
      expect(
        find.byKey(const ValueKey('mcp-more-custom_missing')),
        findsOneWidget,
      );

      // SSH override of an unavailable built-in still exposes Restore inheritance without a toggle switch.
      await tester.pumpWidget(
        buildCatalog(
          scope: sshScope,
          entries: const [
            McpCatalogEntry(
              id: 'inherited',
              builtIn: true,
              inheritedFromHost: true,
              effectiveSource: McpEffectiveSource.inheritedHostBuiltin,
              executionLocation: HostLocalMcpExecutionLocation(),
              configStatus: McpConfigStatusKind.enabled,
            ),
            McpCatalogEntry(
              id: 'zhipu_vision',
              builtIn: true,
              transport: 'stdio',
              endpointSummary: 'npx -y @z_ai/mcp-server',
              effectiveSource: McpEffectiveSource.sshOverrideBuiltin,
              configStatus: McpConfigStatusKind.missingPrereq,
              canRestoreInheritance: true,
              document: McpDocumentRef(
                scope: sshScope,
                relativePath: 'mcp/ssh/gpu-box/zhipu_vision.toml',
              ),
            ),
          ],
        ),
      );
      await tester.pumpAndSettle();
      expect(
        find.byKey(const ValueKey('mcp-toggle-zhipu_vision')),
        findsNothing,
      );
      expect(find.byKey(const ValueKey('mcp-more-zhipu_vision')), findsNothing);
      expect(
        find.byKey(const ValueKey('mcp-delete-zhipu_vision')),
        findsOneWidget,
      );
      final inherited = find.byKey(StudioDriverKeys.mcpServerRow('inherited'));
      expect(
        find.descendant(of: inherited, matching: find.text('继承自本机')),
        findsOneWidget,
      );
      expect(
        find.descendant(of: inherited, matching: find.text('主机')),
        findsNothing,
      );
      expect(
        find.descendant(of: inherited, matching: find.text('远程')),
        findsNothing,
      );
      await tester.tap(find.byKey(const ValueKey('mcp-delete-zhipu_vision')));
      await tester.pumpAndSettle();
      expect(deleted, ['zhipu_vision']);
    },
  );

  testWidgets(
    'started items follow product baselines and events while open without rebuilding chrome',
    (tester) async {
      tester.view.physicalSize = const Size(320, 600);
      tester.view.devicePixelRatio = 1.0;
      addTearDown(tester.view.reset);
      final transport = _RecordingMcpReconnectTransport();
      final graph = testAppGraph(
        statisticsFeed: const TestStatisticsFeedPort(),
        // The demo runtime's saved Turn pair reaches the readout through the
        // demo agent statistics, as in the Demo composition root.
        agentStatistics: DemoAgentStatisticsPort(
          readRuntime: transport.statisticsRuntime,
        ),
        transport: transport,
        clientId: 'thread-mcp-status-ui',
      );
      final container = ProviderContainer(
        overrides: [appGraphProvider.overrideWithValue(graph)],
      );
      addTearDown(() async {
        // Release controlled external work even when a behavior assertion fails.
        final reconnect = transport.reconnectGate;
        if (reconnect != null && !reconnect.isCompleted) {
          reconnect.complete(transport.mcpSnapshot);
        }
        final lspReset = transport.lspResetGate;
        if (lspReset != null && !lspReset.isCompleted) {
          lspReset.complete(transport.threadLspSnapshot);
        }
        await tester.pumpWidget(const SizedBox.shrink());
        container.dispose();
        final report = await pumpClientFuture(
          tester,
          graph.close(budget: ClientCloseBudget(const Duration(seconds: 5))),
          'thread mcp teardown',
        );
        expect(report.complete, isTrue);
      });
      transport.mcpSnapshot = const ThreadMcpStateSnapshot(
        threadId: 'thread-main',
        scope: SshMcpScope(sshAlias: 'gpu-box'),
        generation: 3,
        servers: [
          ThreadMcpServerState(
            id: 'postgres_prod',
            effectiveSource: McpEffectiveSource.sshOverrideServer,
            executionLocation: SshRemoteMcpExecutionLocation(
              sshAlias: 'gpu-box',
            ),
            transport: 'stdio',
            endpointSummary: 'uvx mcp-server-postgres',
            lifecycle: ThreadMcpLifecycleKind.available,
            toolCount: 4,
          ),
          ThreadMcpServerState(
            id: 'dcgm_metrics',
            effectiveSource: McpEffectiveSource.sshOverrideServer,
            executionLocation: SshRemoteStreamableHttpMcpExecutionLocation(
              sshAlias: 'gpu-box',
            ),
            transport: 'streamableHttp',
            endpointSummary: 'http://127.0.0.1:9400/mcp',
            lifecycle: ThreadMcpLifecycleKind.unavailable,
            message: 'connection refused on 127.0.0.1:9400',
          ),
        ],
      );
      await pumpClientFuture(
        tester,
        graph.client.bootstrap(),
        'thread mcp bootstrap',
      );
      transport.setThreadLspSnapshot(
        ThreadLspStateSnapshot(
          threadId: 'thread-other',
          revision: 1,
          bindingId: 'binding-other',
          servers: [
            _lspServer(
              'dart',
              const LspUnavailableState(
                checkedAt: 1,
                code: 'other-thread',
                message: 'other thread only',
                retryable: true,
              ),
            ),
          ],
        ),
      );
      final otherLspLease = graph.client.observe<ThreadLspStateSnapshot>(
        'thread-other',
      );
      addTearDown(
        () => pumpClientFuture(
          tester,
          otherLspLease.release(),
          'other thread LSP observation released',
        ),
      );
      await tester.pumpAndSettle();
      expect(
        otherLspLease.current.value?.servers.single.state,
        isA<LspUnavailableState>(),
      );
      expect(
        (await graph.client.directoryCommands.readThreadLspState(
          'thread-unknown',
        )).servers,
        isEmpty,
        reason: 'unknown demo threads must not borrow the global LSP list',
      );
      await pumpClientFuture(
        tester,
        (graph
              ..timeline.updateReadDemand(20)
              ..setConversationPageVisible(true))
            .client
            .directoryCommands
            .selectThread('thread-main'),
        'select thread and attach original MCP owner',
      );
      await pumpClientUntil(
        tester,
        () =>
            graph.client.conversations
                .existingSession('thread-main')
                ?.state
                .hasSnapshot ==
            true,
        'status session baseline',
      );
      transport.seedConversationState(
        'thread-main',
        (current) => current.copyWith(
          runtime: current.runtime.copyWith(
            activeSkills: const [('skill-a', 'project')],
            activeMcpServers: const ['stale-active-id'],
            activeLspServers: const [],
          ),
          todo: null,
          modelRoute: null,
        ),
      );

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
              body: Center(
                child: SizedBox(
                  width: 320,
                  child: ThreadStatusConnector(threadId: 'thread-main'),
                ),
              ),
            ),
          ),
        ),
      );
      await tester.pumpAndSettle();

      final chrome = tester.widget<ThreadStatusBar>(
        find.byType(ThreadStatusBar),
      );
      // The speed is readable without hovering; service names stay in the panel.
      expect(
        tester
            .widgetList<Text>(
              find.descendant(
                of: find.byType(ThreadStatusBar),
                matching: find.byType(Text),
              ),
            )
            .map((widget) => widget.data),
        ['150 词元/秒'],
      );
      await tester.tap(find.byKey(StudioDriverKeys.statusStartedItems));
      await tester.pumpAndSettle();
      await tester.sendKeyEvent(LogicalKeyboardKey.escape);
      await tester.pumpAndSettle();
      final mainBaselinesBeforeReopen = transport.threadLspMainBaselineCount;
      transport.setThreadLspSnapshot(
        ThreadLspStateSnapshot(
          threadId: 'thread-main',
          revision: 2,
          bindingId: 'binding-main',
          servers: transport.threadLspSnapshot.servers,
        ),
      );
      expect(
        find.byKey(StudioDriverKeys.mcpServerRow('postgres_prod')),
        findsNothing,
      );
      await tester.tap(find.byKey(StudioDriverKeys.statusStartedItems));
      await tester.pumpAndSettle();
      await pumpClientUntil(
        tester,
        () =>
            transport.threadLspMainBaselineCount > mainBaselinesBeforeReopen &&
            find
                .byKey(StudioDriverKeys.statusLspServer('dart'))
                .evaluate()
                .isNotEmpty,
        'new thread LSP baseline accepted after popover reopen',
      );

      expect(
        find.byKey(StudioDriverKeys.mcpServerRow('postgres_prod')),
        findsOneWidget,
      );
      expect(
        find.byKey(StudioDriverKeys.mcpServerRow('dcgm_metrics')),
        findsOneWidget,
      );
      expect(find.text('skill-a'), findsOneWidget);
      expect(find.text('项目'), findsOneWidget);
      for (final id in ['postgres_prod', 'dcgm_metrics']) {
        expect(
          find.descendant(
            of: find.byKey(StudioDriverKeys.mcpServerRow(id)),
            matching: find.text('远程'),
          ),
          findsOneWidget,
        );
      }
      expect(find.textContaining('4 tools'), findsNothing);
      expect(
        find.textContaining('connection refused on 127.0.0.1:9400'),
        findsNothing,
      );
      expect(
        find.byTooltip('connection refused on 127.0.0.1:9400'),
        findsOneWidget,
      );
      expect(find.byTooltip('other thread only'), findsNothing);
      expect(
        find.byKey(StudioDriverKeys.statusLspServer('dart')),
        findsOneWidget,
      );
      expect(
        find.byKey(StudioDriverKeys.statusLspServer('rust')),
        findsOneWidget,
      );
      expect(
        find.descendant(
          of: find.byKey(StudioDriverKeys.statusLspServer('dart')),
          matching: find.text('索引中 12%'),
        ),
        findsOneWidget,
      );
      expect(
        find.descendant(
          of: find.byKey(StudioDriverKeys.statusLspServer('rust')),
          matching: find.text('就绪'),
        ),
        findsOneWidget,
      );
      expect(find.text('/secret/dart.toml'), findsNothing);

      transport.emitThreadLsp(
        ThreadLspStateSnapshot(
          threadId: 'thread-main',
          revision: 3,
          bindingId: 'binding-main',
          servers: [
            _lspServer(
              'dart',
              const LspAvailableState(
                checkedAt: 1,
                diagnosticCount: 0,
                activity: LspIndexingActivity(percentage: 78),
              ),
            ),
            _lspServer(
              'python',
              const LspCheckingState(message: 'initialize handshake'),
            ),
            _lspServer(
              'off',
              const LspDisabledState(message: 'disabled by config'),
            ),
            _lspServer(
              'busy',
              const LspAvailableState(
                checkedAt: 1,
                diagnosticCount: 0,
                activity: LspBusyActivity(title: 'analyzing files'),
              ),
            ),
            _lspServer(
              'bad',
              const LspUnavailableState(
                checkedAt: 1,
                code: 'launch',
                message: 'compiler executable not found',
                retryable: true,
              ),
            ),
          ],
        ),
      );
      await tester.pumpAndSettle();
      expect(find.text('索引中 78%'), findsOneWidget);
      expect(
        find.byKey(StudioDriverKeys.statusLspServer('rust')),
        findsNothing,
      );
      expect(
        find.byKey(StudioDriverKeys.statusLspServer('python')),
        findsOneWidget,
      );
      expect(find.text('初始化中'), findsOneWidget);
      expect(find.text('已禁用'), findsOneWidget);
      expect(find.byTooltip('analyzing files'), findsOneWidget);
      expect(find.byTooltip('compiler executable not found'), findsOneWidget);
      for (final id in ['dart', 'python', 'off', 'busy', 'bad']) {
        final row = find.byKey(StudioDriverKeys.statusLspServer(id));
        expect(tester.getSize(row).height, 36);
        for (final text in tester.widgetList<Text>(
          find.descendant(of: row, matching: find.byType(Text)),
        )) {
          expect(
            text.maxLines,
            1,
            reason: 'service rows must remain single-line',
          );
        }
      }
      expect(find.byKey(StudioDriverKeys.lspResetServer('off')), findsNothing);
      expect(
        tester.widget<ThreadStatusBar>(find.byType(ThreadStatusBar)),
        same(chrome),
      );
      expect(
        tester.takeException(),
        isNull,
        reason: 'narrow menu and footer must not overflow',
      );

      // A failed command remains visible and never erases canonical members.
      transport.reconnectGate = Completer<ThreadMcpStateSnapshot>();
      await tester.tap(
        find.byKey(StudioDriverKeys.mcpResetServer('dcgm_metrics')),
      );
      await tester.pump();
      expect(
        find.descendant(
          of: find.byKey(StudioDriverKeys.mcpResetServer('dcgm_metrics')),
          matching: find.byType(CircularProgressIndicator),
        ),
        findsOneWidget,
      );
      expect(
        tester
            .widget<IconButton>(
              find.descendant(
                of: find.byKey(StudioDriverKeys.mcpResetServer('dcgm_metrics')),
                matching: find.byType(IconButton),
              ),
            )
            .onPressed,
        isNull,
      );
      // Dismissal and a new product frame must not cancel or duplicate an
      // admitted reconnect; reopening still reflects the same pending command.
      await tester.sendKeyEvent(LogicalKeyboardKey.escape);
      await tester.pumpAndSettle();
      final mainBaselinesBeforePendingReopen =
          transport.threadLspMainBaselineCount;
      transport.emitMcp(transport.mcpSnapshot);
      await tester.pumpAndSettle();
      await tester.tap(find.byKey(StudioDriverKeys.statusStartedItems));
      await tester.pump();
      await pumpClientUntil(
        tester,
        () =>
            transport.threadLspMainBaselineCount >
            mainBaselinesBeforePendingReopen,
        'thread LSP observation re-established after pending MCP reopen',
      );
      expect(
        tester
            .widget<IconButton>(
              find.descendant(
                of: find.byKey(StudioDriverKeys.mcpResetServer('dcgm_metrics')),
                matching: find.byType(IconButton),
              ),
            )
            .onPressed,
        isNull,
      );
      expect(transport.reconnectCalls, hasLength(1));
      transport.reconnectGate!.completeError(StateError('reconnect rejected'));
      await tester.pumpAndSettle();
      expect(
        container
            .read(startedItemsViewModelProvider('thread-main'))
            .requireValue
            .errors['mcp:dcgm_metrics'],
        contains('reconnect rejected'),
      );
      expect(
        find.byTooltip('失败: Bad state: reconnect rejected'),
        findsOneWidget,
      );
      expect(find.textContaining('reconnect rejected'), findsNothing);
      expect(
        find.byKey(StudioDriverKeys.mcpServerRow('dcgm_metrics')),
        findsOneWidget,
      );
      transport.reconnectGate = null;

      // Reconnect a single MCP server on this Thread.
      await tester.tap(
        find.byKey(StudioDriverKeys.mcpResetServer('dcgm_metrics')),
      );
      await tester.pumpAndSettle();
      expect(transport.reconnectCalls, [
        (threadId: 'thread-main', serverId: 'dcgm_metrics'),
        (threadId: 'thread-main', serverId: 'dcgm_metrics'),
      ]);

      // Reconnect all MCP servers on this Thread.
      await tester.tap(find.byKey(StudioDriverKeys.mcpResetAll));
      await tester.pumpAndSettle();
      expect(transport.reconnectCalls, [
        (threadId: 'thread-main', serverId: 'dcgm_metrics'),
        (threadId: 'thread-main', serverId: 'dcgm_metrics'),
        (threadId: 'thread-main', serverId: null),
      ]);
      expect(
        container
            .read(startedItemsViewModelProvider('thread-main'))
            .requireValue
            .errors,
        isEmpty,
      );

      transport.lspResetGate = Completer<ThreadLspStateSnapshot>();
      await tester.tap(find.byKey(StudioDriverKeys.lspResetServer('dart')));
      await tester.pump();
      transport.emitThreadLsp(
        ThreadLspStateSnapshot(
          threadId: 'thread-main',
          revision: transport.threadLspSnapshot.revision + 1,
          bindingId: 'binding-replaced',
          servers: transport.threadLspSnapshot.servers,
        ),
      );
      await tester.pumpAndSettle();
      transport.lspResetGate!.completeError(
        StateError('late result from retired binding'),
      );
      await tester.pumpAndSettle();
      expect(
        tester
            .widget<StartedItemsPanel>(find.byType(StartedItemsPanel))
            .state
            .errors['lsp:dart'],
        isNull,
      );
      expect(
        find.byTooltip('失败: Bad state: late result from retired binding'),
        findsNothing,
      );
      transport.lspResetGate = null;

      transport.lspResetGate = Completer<ThreadLspStateSnapshot>();
      await tester.tap(find.byKey(StudioDriverKeys.lspResetServer('dart')));
      await tester.pump();
      expect(
        tester
            .widget<StartedItemsPanel>(find.byType(StartedItemsPanel))
            .state
            .pending,
        contains('lsp:dart'),
      );
      expect(
        find.descendant(
          of: find.byKey(StudioDriverKeys.statusLspServer('dart')),
          matching: find.byType(CircularProgressIndicator),
        ),
        findsOneWidget,
      );
      expect(
        tester
            .widget<IconButton>(
              find.descendant(
                of: find.byKey(StudioDriverKeys.lspResetServer('dart')),
                matching: find.byType(IconButton),
              ),
            )
            .onPressed,
        isNull,
      );
      transport.lspResetGate!.completeError(
        StateError('LSP reconnect rejected'),
      );
      await tester.pumpAndSettle();
      expect(
        tester
            .widget<StartedItemsPanel>(find.byType(StartedItemsPanel))
            .state
            .errors['lsp:dart'],
        contains('LSP reconnect rejected'),
      );
      expect(
        tester
            .widget<IconButton>(
              find.descendant(
                of: find.byKey(StudioDriverKeys.lspResetServer('dart')),
                matching: find.byType(IconButton),
              ),
            )
            .tooltip,
        contains('LSP reconnect rejected'),
      );
      expect(
        find.byKey(StudioDriverKeys.statusLspServer('dart')),
        findsOneWidget,
      );
      transport.lspResetGate = null;
      await tester.tap(find.byKey(StudioDriverKeys.lspResetServer('dart')));
      await tester.pumpAndSettle();
      expect(transport.lspResetCalls, ['dart', 'dart', 'dart']);
      expect(transport.lspResetRequests, [
        (threadId: 'thread-main', bindingId: 'binding-main', serverId: 'dart'),
        (
          threadId: 'thread-main',
          bindingId: 'binding-replaced',
          serverId: 'dart',
        ),
        (
          threadId: 'thread-main',
          bindingId: 'binding-replaced',
          serverId: 'dart',
        ),
      ]);
      expect(
        tester
            .widget<StartedItemsPanel>(find.byType(StartedItemsPanel))
            .state
            .errors,
        isEmpty,
      );

      // A real, empty canonical MCP update must not revive old active IDs.
      transport.emitMcp(
        const ThreadMcpStateSnapshot(
          threadId: 'thread-main',
          scope: SshMcpScope(sshAlias: 'gpu-box'),
          generation: 99,
          servers: [],
        ),
      );
      await tester.pumpAndSettle();
      expect(
        find.byKey(StudioDriverKeys.mcpServerRow('postgres_prod')),
        findsNothing,
      );
      expect(find.text('stale-active-id'), findsNothing);
      expect(find.text('没有 MCP 服务器'), findsOneWidget);

      transport.emitThreadLsp(
        ThreadLspStateSnapshot(
          threadId: 'thread-main',
          revision: 99,
          bindingId: 'binding-main',
          servers: [
            _lspServer(
              'broken',
              const LspUnavailableState(
                checkedAt: 1,
                code: 'config',
                message: 'invalid server configuration',
                retryable: true,
              ),
            ),
          ],
        ),
      );
      await tester.pumpAndSettle();
      expect(find.byTooltip('invalid server configuration'), findsOneWidget);
      expect(
        find.text('没有语言服务器'),
        findsNothing,
        reason: 'failure is not a healthy empty list',
      );
      expect(
        tester.widget<ThreadStatusBar>(find.byType(ThreadStatusBar)),
        same(chrome),
      );
      expect(tester.takeException(), isNull);
    },
  );
}

final class _RecordingMcpReconnectTransport extends TestDemoStudioTransport {
  _RecordingMcpReconnectTransport() : super(lspActivityLoop: false);

  final List<({String threadId, String? serverId})> reconnectCalls = [];
  Completer<ThreadMcpStateSnapshot>? reconnectGate;
  final lspResetCalls = <String>[];
  final lspResetRequests =
      <({String threadId, String bindingId, String serverId})>[];
  Completer<ThreadLspStateSnapshot>? lspResetGate;
  ThreadMcpStateSnapshot mcpSnapshot = const ThreadMcpStateSnapshot(
    threadId: 'thread-main',
    scope: HostMcpScope(),
  );
  ThreadLspStateSnapshot threadLspSnapshot = ThreadLspStateSnapshot(
    threadId: 'thread-main',
    revision: 1,
    bindingId: 'binding-main',
    servers: [
      _lspServer(
        'dart',
        const LspAvailableState(
          checkedAt: 1,
          diagnosticCount: 0,
          activity: LspIndexingActivity(percentage: 12),
        ),
      ),
      _lspServer(
        'rust',
        const LspAvailableState(
          checkedAt: 1,
          diagnosticCount: 0,
          activity: LspIdleActivity(),
        ),
      ),
    ],
  );
  final Map<String, ThreadLspStateSnapshot> _threadLspSnapshots = {};
  final _topics = <String, StreamController<ObservationRawFrame>>{};

  int threadLspMainBaselineCount = 0;

  @override
  TestObservationFrames testObservationFrames(
    ObservationRequest<Object?> topic,
    TestObservationFrames upstream,
  ) {
    if (StudioObservation.of(topic) != StudioObservation.threadLsp &&
        StudioObservation.of(topic) != StudioObservation.threadMcp) {
      return upstream;
    }
    late final StreamController<ObservationRawFrame> controller;
    controller = StreamController<ObservationRawFrame>(
      onListen: () {
        if (StudioObservation.of(topic) == StudioObservation.threadLsp &&
            topic.key == 'thread-main') {
          threadLspMainBaselineCount++;
        }
        final baseline = observationSnapshot(
          topic,
          StudioObservation.of(topic) == StudioObservation.threadLsp
              ? _threadLspSnapshot(topic.key as String)
              : mcpSnapshot,
          StudioObservation.of(topic) == StudioObservation.threadLsp
              ? _threadLspSnapshot(topic.key as String).revision
              : mcpSnapshot.generation,
        );
        controller.add(baseline);
      },
      onCancel: () {
        if (identical(_topics[observationKey(topic)], controller)) {
          _topics.remove(observationKey(topic));
        }
      },
    );
    _topics[observationKey(topic)] = controller;
    return TestObservationFrames.controller(controller);
  }

  void emitThreadLsp(ThreadLspStateSnapshot snapshot) {
    setThreadLspSnapshot(snapshot);
    _emit(StudioObservation.threadLsp.requestFor(snapshot.threadId), snapshot);
  }

  void setThreadLspSnapshot(ThreadLspStateSnapshot snapshot) {
    _threadLspSnapshots[snapshot.threadId] = snapshot;
    if (snapshot.threadId == 'thread-main') threadLspSnapshot = snapshot;
  }

  ThreadLspStateSnapshot _threadLspSnapshot(String threadId) =>
      _threadLspSnapshots[threadId] ??
      (threadId == 'thread-main'
          ? threadLspSnapshot
          : ThreadLspStateSnapshot(
              threadId: threadId,
              revision: 1,
              bindingId: null,
            ));

  void emitMcp(ThreadMcpStateSnapshot snapshot) {
    mcpSnapshot = snapshot;
    _emit(StudioObservation.threadMcp.requestFor(snapshot.threadId), snapshot);
  }

  void _emit(ObservationRequest<Object?> topic, Object payload) {
    _topics[observationKey(topic)]!.add(observationSnapshot(topic, payload));
  }

  @override
  Future<ThreadMcpStateSnapshot> reconnectThreadMcp({
    required String threadId,
    String? serverId,
  }) async {
    reconnectCalls.add((threadId: threadId, serverId: serverId));
    return reconnectGate == null ? mcpSnapshot : reconnectGate!.future;
  }

  @override
  Future<ThreadLspStateSnapshot> readThreadLspState(String threadId) async =>
      _threadLspSnapshot(threadId);

  @override
  Future<ThreadLspStateSnapshot> resetThreadLspServer({
    required String threadId,
    required String bindingId,
    required String serverId,
  }) async {
    lspResetCalls.add(serverId);
    lspResetRequests.add((
      threadId: threadId,
      bindingId: bindingId,
      serverId: serverId,
    ));
    final gate = lspResetGate;
    if (gate != null) return gate.future;
    final snapshot = ThreadLspStateSnapshot(
      threadId: threadId,
      revision: _threadLspSnapshot(threadId).revision + 1,
      bindingId: bindingId,
      servers: _threadLspSnapshot(threadId).servers,
    );
    setThreadLspSnapshot(snapshot);
    return snapshot;
  }
}

LspServerStateView _lspServer(String id, LspServerState state) =>
    LspServerStateView(
      id: id,
      displayName: id,
      configurationPath: '/secret/$id.toml',
      phase: state is LspCheckingState ? 'initializing' : 'ready',
      state: state,
    );

import 'dart:async';

import 'package:anywork/src/app/app_graph.dart';
import 'package:anywork/src/app/theme/material3_theme.dart';
import 'package:anywork/src/features/agent_info/connectors/agent_info_panel_connector.dart';
import 'package:anywork/src/features/agent_info/models/agent_info_view_data.dart';
import 'package:anywork/src/features/agent_info/view_models/agent_info_view_model.dart';
import 'package:anywork/src/features/agent_info/models/subagent_list_data.dart';
import 'package:anywork/src/features/agent_info/views/subagent_list.dart';
import 'package:anywork/src/features/agent_info/views/agent_info_panel_view.dart';
import 'package:anywork/src/features/conversation/acp/connectors/acp_workspace_connector.dart';
import 'package:anywork/src/features/shell/studio_shell.dart';
import 'package:anywork/src/features/shell/shell_view.dart';
import 'package:anywork/src/features/conversation/workspace/conversation_workspace.dart';
import 'package:anywork/src/features/status/status_bar_item.dart';
import 'package:anywork/src/l10n/app_localizations.dart';
import 'package:anywork/src/shared/studio_driver_keys.dart';
import 'package:anywork/src/shared/studio_markdown.dart';
import 'package:anywork/src/shared/studio_code_block.dart';
import 'package:anywork_client/acp_sessions.dart';
import 'package:anywork_client/studio_client.dart';
import 'package:anywork_previews/src/features/agent_info/previews/agent_info_previews.dart';
import 'package:flutter/rendering.dart' show RenderParagraph;
import 'package:flutter/services.dart';
import 'package:flutter_riverpod/flutter_riverpod.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:material_ui/material_ui.dart';

import '../../../anywork_client/test/support/acp_business_port.dart';
import '../../../anywork_client/test/support/timeline_transport.dart';
import '../support/chat_fixtures.dart';
import '../support/pump_client_future.dart';
import '../support/recording_demo_transport.dart';
import '../support/test_app_lifecycle.dart';
import '../support/test_statistics_feed.dart';
import '../support/unused_account_ports.dart';
import 'acp_components_support.dart';

final _entry = find.byKey(StudioDriverKeys.statusAgentInfoButton);
final _panel = find.byKey(StudioDriverKeys.agentInfoPanel);
final _refresh = find.byKey(StudioDriverKeys.agentInfoRefreshButton);
final _panelScroll = find.descendant(
  of: _panel,
  matching: find.byType(CustomScrollView),
);
final _rawToggle = find.byKey(StudioDriverKeys.agentInfoRawPromptToggle);
final _searchField = find.byKey(StudioDriverKeys.agentInfoSearchField);
final _searchToggle = find.byKey(StudioDriverKeys.agentInfoSearchToggle);
final _copyPrompt = find.byKey(StudioDriverKeys.agentInfoCopyPromptButton);
final _promptViewToggle = find.byKey(
  StudioDriverKeys.agentInfoPromptViewToggle,
);
const _base = '## Base instructions\n\n- Keep the `original`.';
const _developer =
    '## Developer instructions\n\n- Developer: keep the source visible.';
const _merged = '$_base\n\n$_developer';
const _userContext = '## Repository context\n\n- User context kept separate.';
const _hostInstructions = '## Studio project\n\n- Run `workspace.read_file`.';
const _hostState =
    '[Studio Host State]\n\n## Workflow state\n\n- Mode is `review`.';

void main() {
  test('Agent Info resolves account names without exposing account IDs', () {
    final l10n = lookupAppLocalizations(const Locale('en'));
    expect(
      nativeAgentInfoViewData(
        _native(),
        l10n,
        currentAccountName: 'Renamed account',
      ).account,
      'Renamed account',
    );
    expect(nativeAgentInfoViewData(_native(), l10n).account, isNull);
    expect(acpAgentInfoViewData(_acp(), l10n).account, 'ACP fixture');
    expect(
      acpAgentInfoViewData(
        _acp(),
        l10n,
        currentAccountName: 'Renamed ACP account',
      ).account,
      'Renamed ACP account',
    );
    expect(
      nativeAgentInfoViewData(
        _native(accountId: 'shared-id'),
        l10n,
        currentAccountName: 'Native name',
      ).account,
      'Native name',
    );
    expect(
      acpAgentInfoViewData(
        _acp(accountId: 'shared-id'),
        l10n,
        currentAccountName: 'ACP name',
      ).account,
      'ACP name',
    );
  });

  test('live process projection separates purpose from original command', () {
    const command = 'printf "订单校验\\n"\nchromium --version';
    final tasks = nativeAgentBackgroundTasks(
      ThreadActivityView(
        threadId: 'thread-main',
        turnId: null,
        identity: 'process-projection',
        revision: 1,
        kind: ThreadActivityKind.idle,
        summary: '',
        tools: ThreadActivityTools(
          count: 3,
          active: const [
            ThreadActivityToolEntry(
              callId: 'modern-process',
              name: 'exec',
              kind: ThreadActivityTaskKind.process,
              summary: command,
              purpose: '确认订单截图环境',
              cwd: '/work/星河工作台',
              arguments: ThreadActivityArgumentsKind.commandLine,
              state: ThreadActivityToolState.running,
            ),
            ThreadActivityToolEntry(
              callId: 'legacy-process',
              name: 'exec',
              kind: ThreadActivityTaskKind.process,
              summary: 'chromium --version',
              arguments: ThreadActivityArgumentsKind.commandLine,
              state: ThreadActivityToolState.running,
              backgroundExecution: ToolExecutionMetadata(
                domain: 'host',
                cwd: '/host/截图环境',
              ),
            ),
            ThreadActivityToolEntry(
              callId: 'unavailable-process',
              name: 'exec',
              kind: ThreadActivityTaskKind.process,
              summary: 'exec',
              arguments: ThreadActivityArgumentsKind.unavailable,
              state: ThreadActivityToolState.running,
            ),
          ],
        ),
      ),
    );
    expect(
      [
        for (final task in tasks)
          (task.summary, task.arguments, task.workingDirectory),
      ],
      [
        ('确认订单截图环境', command, '/work/星河工作台'),
        ('chromium --version', 'chromium --version', '/host/截图环境'),
        ('exec', null, null),
      ],
    );
  });

  testWidgets(
    'background exec keeps purpose and state visible; command, cwd and output expand before diagnostics',
    (tester) async {
      _window(tester);
      const command =
          'cargo flutter test --no-pub test/ui/agent_info_panel_test.dart';
      for (final domain in ['workspace', 'host', null]) {
        tester.view.physicalSize = Size(domain == 'host' ? 1440 : 380, 1000);
        await tester.pumpWidget(const SizedBox.shrink());
        await tester.pumpWidget(
          acpTestApp(
            Builder(
              builder: (context) => AgentInfoPanelView(
                data: nativeAgentInfoViewData(
                  _native(),
                  AppLocalizations.of(context),
                ),
                backgroundTasks: [
                  AgentBackgroundTaskViewData(
                    identity: 'purpose-process',
                    callId: 'exec-purpose',
                    kind: AgentBackgroundTaskKind.process,
                    name: 'exec',
                    summary: '验证智能体右栏展开后能查看完整命令',
                    state: AgentBackgroundTaskState.running,
                    domain: domain,
                    arguments: command,
                    workingDirectory: '/workspace/星河工作台',
                    outputPreview: '正在执行 8 个界面用例',
                    originProgramId: 'program-purpose',
                  ),
                ],
              ),
            ),
          ),
        );
        await tester.pump();
        final row = find.byKey(
          const ValueKey('agent-info-background-task:purpose-process'),
        );
        expect(find.text('验证智能体右栏展开后能查看完整命令'), findsOneWidget);
        expect(find.text('workspace'), findsNothing);
        expect(
          find.descendant(
            of: row,
            matching: find.textContaining(_l10n(tester).resourceHost),
          ),
          domain == 'host' ? findsOneWidget : findsNothing,
        );
        expect(
          find.descendant(
            of: row,
            matching: find.textContaining(
              _l10n(tester).timelineToolStateRunning,
            ),
          ),
          findsOneWidget,
        );
        final code = find.byWidgetPredicate(
          (widget) => widget is StudioCodeBlock && widget.text == command,
        );
        expect(code, findsNothing);
        await tester.tap(row);
        await tester.pump();
        await tester.pump(const Duration(milliseconds: 300));
        expect(code, findsOneWidget);
        final cwd = _selectable('${_l10n(tester).mcpCwd} · /workspace/星河工作台');
        expect(cwd, findsOneWidget);
        final output = find.byWidgetPredicate(
          (widget) =>
              widget is StudioCodeBlock && widget.text == '正在执行 8 个界面用例',
        );
        final diagnostic = _selectable(
          '${_l10n(tester).conversationTaskProcess} · purpose-process',
        );
        expect(tester.getTopLeft(code).dy, lessThan(tester.getTopLeft(cwd).dy));
        expect(
          tester.getTopLeft(output).dy,
          lessThan(tester.getTopLeft(diagnostic).dy),
        );
        expect(tester.takeException(), isNull);
      }
    },
  );

  test(
    'ACP Agent Info Stop requires the parked snapshot and exact run identity',
    () async {
      final target = AcpSessionTargetView(
        sessionId: 'session',
        agentId: 'agent',
        threadId: 'thread',
        instance: BigInt.from(11),
      );
      final run = AcpRunIdView(instance: BigInt.from(77), sequence: BigInt.two);
      final parked = (
        kind: AcpSessionActivityKind.parked,
        promptRun: null,
        parkedRun: run,
        detail: null,
      );
      final oldGenerationTarget = AcpSessionTargetView(
        sessionId: 'session',
        agentId: 'agent',
        threadId: 'thread',
        instance: BigInt.from(10),
      );
      AcpInterruptRequestView? request;
      Future<void> interrupt(AcpInterruptRequestView value) async {
        request = value;
      }

      expect(
        acpAgentInfoStopOperation(
          snapshot: _acp(activity: parked),
          target: oldGenerationTarget,
          observedTarget: target,
          interrupt: interrupt,
        ),
        isNull,
      );
      expect(
        acpAgentInfoStopOperation(
          snapshot: _acp(),
          target: target,
          observedTarget: target,
          interrupt: interrupt,
        ),
        isNull,
      );
      final stop = acpAgentInfoStopOperation(
        snapshot: _acp(activity: parked),
        target: target,
        observedTarget: target,
        interrupt: interrupt,
      );
      expect(stop, isNotNull);
      await stop!();
      expect(request?.target, target);
      expect(request?.run, run);
    },
  );

  testWidgets('parked Agent Info Stop keeps loading and invokes interrupt', (
    tester,
  ) async {
    _window(tester);
    final l10n = lookupAppLocalizations(const Locale('en'));
    final snapshot = _acp(
      activity: (
        kind: AcpSessionActivityKind.parked,
        promptRun: null,
        parkedRun: AcpRunIdView(instance: BigInt.one, sequence: BigInt.one),
        detail: null,
      ),
    );
    var calls = 0;
    final reply = Completer<void>();
    var stopping = false;
    await tester.pumpWidget(
      acpTestApp(
        StatefulBuilder(
          builder: (context, setState) => AgentInfoPanelView(
            data: acpAgentInfoViewData(snapshot, l10n),
            stopInProgress: stopping,
            onStop: () async {
              if (stopping) return;
              setState(() => stopping = true);
              calls++;
              await reply.future;
              setState(() => stopping = false);
            },
          ),
        ),
      ),
    );
    await tester.pump();
    final stop = find.byKey(StudioDriverKeys.agentInfoStopButton);
    expect(stop, findsOneWidget);
    expect(find.byIcon(Icons.stop), findsOneWidget);

    await tester.tap(stop);
    await tester.pump();
    await tester.tap(stop);
    await tester.pump();
    expect(calls, 1);
    expect(find.byType(CircularProgressIndicator), findsOneWidget);
    expect(tester.widget<IconButton>(stop).onPressed, isNull);

    reply.complete();
    await tester.pumpAndSettle();
    expect(find.byIcon(Icons.stop), findsOneWidget);
  });

  testWidgets('Native workspace demand, refresh and retired responses', (
    tester,
  ) async {
    _window(tester);
    final transport = _NativeTransport();
    final graph = testAppGraph(
      transport: transport,
      statisticsFeed: const TestStatisticsFeedPort(),
      clientId: 'native-agent-info',
    );
    addTearDown(() => _close(tester, graph));
    await pumpClientFuture(tester, graph.client.bootstrap(), 'bootstrap');
    graph.timeline.updateReadDemand(chatDemand);
    graph.setConversationPageVisible(true);
    await pumpClientFuture(
      tester,
      graph.client.directoryCommands.selectThread('thread-main'),
      'select Native thread',
    );
    await pumpClientUntil(
      tester,
      () =>
          graph.client.conversations
              .existingSession('thread-main')
              ?.state
              .hasSnapshot ==
          true,
      'initial Native metadata',
    );
    final workspace = GlobalKey<ConversationWorkspaceState>();
    await tester.pumpWidget(
      _scope(
        graph,
        Column(
          children: [
            Consumer(
              builder: (_, ref, _) => SessionHeader(
                state: ref.watch(headerViewProvider),
                onOpenAgents: () => workspace.currentState!.toggleAgentList(),
              ),
            ),
            Expanded(
              child: AgentWorkspacePane(
                threadId: 'thread-main',
                workspaceKey: workspace,
              ),
            ),
          ],
        ),
      ),
    );
    await tester.pumpAndSettle();
    expect(transport.reads, isEmpty);
    expect(tester.widget<StatusBarButton>(_entry).selected, isFalse);
    final header = find.byKey(StudioDriverKeys.agentSwitcher);
    await tester.tap(header);
    await tester.pump();
    expect(find.byType(SubagentList), findsOneWidget);
    expect(
      find.byKey(StudioDriverKeys.agentRow('thread-reviewer')),
      findsOneWidget,
    );
    expect(
      find.byKey(StudioDriverKeys.agentRow('thread-main')),
      findsOneWidget,
    );
    expect(tester.widget<StatusBarButton>(_entry).selected, isFalse);
    expect(transport.reads, isEmpty);

    // 列表可见时再点顶栏收起右栏，再点重新显示列表。
    await tester.tap(header);
    await tester.pump();
    expect(find.byType(SubagentList), findsNothing);
    await tester.tap(header);
    await tester.pump();
    expect(find.byType(SubagentList), findsOneWidget);

    await tester.tap(_entry);
    await tester.pump();
    expect(_panel, findsOneWidget);
    expect(tester.widget<StatusBarButton>(_entry).selected, isTrue);
    expect(find.byType(SubagentList), findsNothing);
    expect(
      find.descendant(
        of: _panel,
        matching: find.byType(LinearProgressIndicator),
      ),
      findsOneWidget,
    );
    expect(transport.reads.map((read) => read.threadId), ['thread-main']);

    // A general metadata revision is not one of the panel's refresh triggers.
    transport.seedConversationState(
      'thread-main',
      (current) => current.copyWith(),
    );
    await tester.pump();
    expect(transport.reads, hasLength(1));
    transport.seedConversationState(
      'thread-main',
      (current) => current.copyWith(modelRoute: _route(700)),
    );
    await pumpClientUntil(
      tester,
      () => transport.reads.length == 2,
      'route revision refresh',
    );
    transport.reads[1].reply.complete(
      _native(name: 'Current snapshot', origin: NativePromptOrigin.resident),
    );
    await tester.pumpAndSettle();
    final l10n = _l10n(tester);
    expect(find.text('Current snapshot'), findsOneWidget);
    expect(find.text(l10n.acpSnapshotLiveBadge), findsOneWidget);
    transport.reads[0].reply.complete(_native(name: 'Retired snapshot'));
    await tester.pumpAndSettle();
    expect(find.text('Retired snapshot'), findsNothing);
    expect(find.text('Current snapshot'), findsOneWidget);

    await tester.tap(_refresh);
    await tester.pump();
    expect(transport.reads, hasLength(3));
    await tester.tap(_entry);
    await tester.pumpAndSettle();
    expect(_panel, findsNothing);
    expect(tester.widget<StatusBarButton>(_entry).selected, isFalse);
    transport.reads[2].reply.complete(_native(name: 'Closed snapshot'));
    await tester.pumpAndSettle();
    expect(transport.reads, hasLength(3));

    await tester.tap(_entry);
    await tester.pump();
    expect(find.byType(SubagentList), findsNothing);
    expect(transport.reads, hasLength(4));
    transport.reads[3].reply.complete(_native(name: 'Reopened snapshot'));
    await tester.pumpAndSettle();
    expect(find.text('Reopened snapshot'), findsOneWidget);
    expect(find.text('Closed snapshot'), findsNothing);
  });

  testWidgets('Switching Native threads discards the previous thread reply', (
    tester,
  ) async {
    _window(tester);
    final transport = _NativeTransport();
    final graph = testAppGraph(
      transport: transport,
      statisticsFeed: const TestStatisticsFeedPort(),
    );
    addTearDown(() => _close(tester, graph));

    await tester.pumpWidget(
      _scope(graph, const NativeAgentInfoPanelConnector(threadId: 'thread-a')),
    );
    await tester.pump();
    expect(transport.reads.map((read) => read.threadId), ['thread-a']);

    await tester.pumpWidget(
      _scope(graph, const NativeAgentInfoPanelConnector(threadId: 'thread-b')),
    );
    await tester.pump();
    expect(transport.reads.map((read) => read.threadId), [
      'thread-a',
      'thread-b',
    ]);
    transport.reads[1].reply.complete(
      _native(threadId: 'thread-b', name: 'Thread B snapshot'),
    );
    await tester.pumpAndSettle();
    expect(find.text('Thread B snapshot'), findsOneWidget);

    transport.reads[0].reply.complete(
      _native(threadId: 'thread-a', name: 'Thread A snapshot'),
    );
    await tester.pumpAndSettle();
    expect(find.text('Thread B snapshot'), findsOneWidget);
    expect(find.text('Thread A snapshot'), findsNothing);
  });

  testWidgets('Native prompt sources, search, copy and user context', (
    tester,
  ) async {
    _window(tester);
    final transport = _NativeTransport();
    final graph = testAppGraph(
      transport: transport,
      statisticsFeed: const TestStatisticsFeedPort(),
    );
    addTearDown(() => _close(tester, graph));
    String? clipboard;
    final messenger = tester.binding.defaultBinaryMessenger;
    messenger.setMockMethodCallHandler(SystemChannels.platform, (call) async {
      if (call.method == 'Clipboard.setData') {
        clipboard = (call.arguments as Map)['text'] as String;
      }
      return null;
    });
    addTearDown(
      () => messenger.setMockMethodCallHandler(SystemChannels.platform, null),
    );
    await tester.pumpWidget(
      _scope(
        graph,
        const SizedBox(
          width: 400,
          child: NativeAgentInfoPanelConnector(threadId: 'cold-native'),
        ),
      ),
    );
    await tester.pump();
    expect(transport.feeds, isEmpty);
    transport.reads.single.reply.complete(_native());
    await tester.pumpAndSettle();
    final l10n = _l10n(tester);
    expect(find.text('route-model'), findsOneWidget);
    expect(find.text(l10n.acpSnapshotRetainedBadge), findsOneWidget);
    expect(find.text(l10n.agentInfoLatestRun), findsOneWidget);
    expect(find.text('actual-model'), findsOneWidget);
    expect(_markdown(_merged), findsOneWidget);
    expect(_selectable(_merged), findsNothing);
    expect(_markdown(_userContext), findsNothing);

    await tester.ensureVisible(_copyPrompt);
    await tester.tap(_copyPrompt);
    await tester.pump();
    expect(clipboard, _merged);
    expect(
      tester.widget<IconButton>(_copyPrompt).tooltip,
      l10n.agentInfoCopied,
    );

    expect(
      tester.widget<IconButton>(_rawToggle).tooltip,
      l10n.agentInfoShowRaw,
    );
    await tester.tap(_rawToggle);
    await tester.pump();
    expect(_selectable(_merged), findsOneWidget);
    expect(_markdown(_merged), findsNothing);
    expect(
      tester.widget<IconButton>(_rawToggle).tooltip,
      l10n.agentInfoShowMarkdown,
    );
    await tester.tap(_rawToggle);
    await tester.pump();
    expect(_markdown(_merged), findsOneWidget);

    await tester.tap(_searchToggle);
    await tester.pump();
    await tester.enterText(_searchField, 'KEEP');
    await tester.pumpAndSettle();
    expect(find.text(l10n.agentInfoMatches(2)), findsOneWidget);
    expect(_markdown(_merged), findsNothing);
    _expectHighlights(tester, _merged, ['Keep', 'keep']);
    await tester.enterText(_searchField, '');
    await tester.pumpAndSettle();
    expect(_markdown(_merged), findsOneWidget);

    await tester.tap(_rawToggle);
    await tester.pump();
    await tester.enterText(_searchField, 'KEEP');
    await tester.pumpAndSettle();
    _expectHighlights(tester, _merged, ['Keep', 'keep']);
    await tester.enterText(_searchField, '');
    await tester.pumpAndSettle();
    expect(_selectable(_merged), findsOneWidget);
    expect(_markdown(_merged), findsNothing);
    await tester.tap(_rawToggle);
    await tester.pump();

    await tester.tap(find.text(l10n.agentInfoSources(2)));
    await tester.pumpAndSettle();
    expect(_markdown(_merged), findsNothing);
    expect(find.text('base'), findsNothing);
    expect(
      tester.getTopLeft(find.text('Base')).dy,
      lessThan(tester.getTopLeft(find.text('Developer')).dy),
    );
    await tester.tap(find.text('Developer'));
    await tester.pumpAndSettle();
    expect(_markdown(_developer), findsOneWidget);
    await tester.enterText(_searchField, 'KEEP');
    await tester.pumpAndSettle();
    expect(_markdown(_developer), findsNothing);
    _expectHighlights(tester, _developer, ['keep']);
    final user = find.byKey(StudioDriverKeys.agentInfoUserContextSection);
    await tester.ensureVisible(user);
    expect(find.text('AGENTS.md'), findsNothing);
    await tester.tap(find.text(l10n.agentInfoUserContext));
    await tester.pumpAndSettle();
    await tester.tap(find.text('AGENTS.md'));
    await tester.pumpAndSettle();
    expect(find.text('/work/AGENTS.md'), findsOneWidget);
    expect(_markdown(_userContext), findsOneWidget);
    await tester.drag(_panelScroll, const Offset(0, -330));
    await tester.pumpAndSettle();
    for (final label in ['fixture-skill', 'fixture-mcp', 'fixture-lsp']) {
      expect(find.text(label), findsOneWidget);
    }
    expect(
      transport.feeds,
      isEmpty,
      reason: 'a cold read cannot open a conversation feed',
    );
  });

  testWidgets(
    'Native child preserves the three writable path states and frozen route',
    (tester) async {
      _window(tester);
      final transport = _NativeTransport();
      final graph = testAppGraph(
        transport: transport,
        statisticsFeed: const TestStatisticsFeedPort(),
      );
      addTearDown(() => _close(tester, graph));
      await tester.pumpWidget(
        _scope(graph, const NativeAgentInfoPanelConnector(threadId: 'child')),
      );
      await tester.pump();
      for (final (index, paths) in [
        <String>['/work/lib'],
        <String>[],
        null,
      ].indexed) {
        transport.reads.last.reply.complete(_native(child: true, paths: paths));
        await tester.pumpAndSettle();
        final l10n = _l10n(tester);
        expect(find.text(l10n.agentInfoRouteFrozen), findsOneWidget);
        final label = switch (index) {
          0 => '/work/lib',
          1 => l10n.agentInfoProjectReadOnly,
          _ => l10n.agentInfoWritableScopeUnnarrowed,
        };
        for (final candidate in [
          '/work/lib',
          l10n.agentInfoProjectReadOnly,
          l10n.agentInfoWritableScopeUnnarrowed,
        ]) {
          expect(
            _selectable(candidate),
            candidate == label ? findsOneWidget : findsNothing,
          );
        }
        if (index < 2) {
          await tester.tap(_refresh);
          await tester.pump();
        }
      }
    },
  );

  testWidgets(
    'ACP workspace loads on demand, follows config reports and retries errors',
    (tester) async {
      _window(tester);
      final harness = await AcpComponentHarness.create();
      addTearDown(() => harness.close(tester));
      final reads = <Completer<AcpAgentInfoSnapshot>>[];
      harness.port.onReadAgentInfo = (_) {
        final reply = Completer<AcpAgentInfoSnapshot>();
        reads.add(reply);
        return reply.future;
      };
      await tester.pumpWidget(
        harness.scope(const AcpWorkspaceConnector(threadId: 'thread')),
      );
      await tester.pumpAndSettle();
      expect(reads, isEmpty);
      expect(tester.widget<StatusBarButton>(_entry).selected, isFalse);
      expect(find.byKey(StudioDriverKeys.rightSidebarToggle), findsNothing);

      await tester.tap(_entry);
      await tester.pump();
      expect(reads, hasLength(1));
      expect(tester.widget<StatusBarButton>(_entry).selected, isTrue);
      expect(find.byKey(StudioDriverKeys.rightSidebarToggle), findsOneWidget);
      expect(harness.port.calls.last, (
        'readAgentInfo',
        harness.owner.state.target,
      ));
      harness.update(
        AcpConfigOptionsUpdateView(configOptions: [acpBooleanFixture]),
      );
      await pumpClientUntil(
        tester,
        () => reads.length == 2,
        'ACP config refresh',
      );
      reads[1].complete(
        _acp(
          options: _options,
          hostMode: const AgentModeSummary(
            modeId: 'mode.review',
            displayName: 'Review',
          ),
          lastStopReason: 'endTurn',
        ),
      );
      await tester.pumpAndSettle();
      final l10n = _l10n(tester);
      expect(find.text(l10n.agentInfoHostMode), findsOneWidget);
      expect(find.text('Review'), findsOneWidget);
      expect(find.text(l10n.agentInfoPeerMode), findsOneWidget);
      expect(find.text(l10n.agentInfoNotReported), findsNWidgets(4));
      expect(find.text('systemPrompt.append'), findsOneWidget);
      expect(find.text(l10n.agentInfoInstructionsSent), findsOneWidget);
      expect(_markdown(_hostInstructions), findsOneWidget);
      reads[0].complete(_acp(options: const [], cold: true));
      await tester.pumpAndSettle();
      expect(find.text(_l10n(tester).agentInfoColdUnreadable), findsNothing);

      final host = find.byKey(StudioDriverKeys.agentInfoHostStateSection);
      await tester.ensureVisible(host);
      expect(_markdown(_hostState), findsNothing);
      await tester.tap(find.text(_l10n(tester).agentInfoHostState));
      await tester.pumpAndSettle();
      expect(_markdown(_hostState), findsOneWidget);
      await tester.scrollUntilVisible(
        find.text('Peer option 26'),
        460,
        scrollable: find
            .descendant(of: _panelScroll, matching: find.byType(Scrollable))
            .first,
      );
      expect(find.text('Peer option 26'), findsOneWidget);
      expect(find.text('Value 26'), findsOneWidget);
      expect(find.text('model'), findsNothing);
      expect(find.text('Fixture option description'), findsNothing);
      expect(
        tester.getTopLeft(find.text('Peer option 26')).dx,
        lessThan(tester.getTopLeft(find.text('Value 26')).dx),
      );
      expect(find.textContaining('ACP 协议不提供读取接口'), findsNothing);
      await tester.ensureVisible(_selectable('/remote/project'));
      expect(_selectable('/remote/project'), findsOneWidget);
      expect(_selectable('/host/acp/cwd'), findsOneWidget);
      expect(_selectable('build-node'), findsOneWidget);
      expect(_selectable(l10n.acpStopReasonEndTurn), findsOneWidget);
      expect(
        find.textContaining(_l10n(tester).agentInfoObservedCalls(4)),
        findsOneWidget,
      );

      await tester.scrollUntilVisible(
        _refresh,
        -460,
        scrollable: find
            .descendant(of: _panelScroll, matching: find.byType(Scrollable))
            .first,
      );
      await tester.tap(_refresh);
      await tester.pump();
      reads.last.completeError(
        StateError('Agent information temporarily unavailable'),
      );
      await tester.pumpAndSettle();
      expect(
        find.textContaining('Agent information temporarily unavailable'),
        findsOneWidget,
      );
      await tester.tap(find.text(_l10n(tester).agentInfoRetry));
      await tester.pump();
      expect(reads, hasLength(4));
      reads.last.complete(
        _acp(
          delivery: AcpHostInstructionsDelivery.promptAssistantContext,
          options: const [],
          lastStopReason: 'max_tokens',
        ),
      );
      await tester.pumpAndSettle();
      expect(find.text('PromptAssistantContext'), findsOneWidget);
      expect(find.text(l10n.agentInfoInstructionsSent), findsOneWidget);
      expect(_selectable(l10n.acpStopReasonMaxTokens), findsOneWidget);
      expect(find.text(l10n.agentInfoNoOptions), findsOneWidget);
      expect(find.text(l10n.agentInfoNotReported), findsNWidgets(5));

      await tester.tap(_entry);
      await tester.pumpAndSettle();
      expect(_panel, findsNothing);
      expect(tester.widget<StatusBarButton>(_entry).selected, isFalse);
      expect(find.byKey(StudioDriverKeys.rightSidebarToggle), findsNothing);
      expect(
        harness.port.calls.where((call) => call.$1 == 'open'),
        hasLength(1),
      );
    },
  );

  for (final privateChannel in [false, true]) {
    testWidgets(
      'an open ACP panel refreshes on completed compaction (private=$privateChannel)',
      (tester) async {
        _window(tester);
        final harness = await AcpComponentHarness.create();
        addTearDown(() => harness.close(tester));
        var reads = 0;
        var pending = false;
        harness.port.onReadAgentInfo = (_) async {
          reads++;
          return _acp(
            delivery: pending
                ? AcpHostInstructionsDelivery.promptAssistantContext
                : privateChannel
                ? AcpHostInstructionsDelivery.antigravitySystemPromptAppend
                : AcpHostInstructionsDelivery.systemPromptAppend,
            instructionsState: pending
                ? AcpHostInstructionsState.pendingFirstPrompt
                : null,
          );
        };
        await tester.pumpWidget(
          harness.scope(const AcpWorkspaceConnector(threadId: 'thread')),
        );
        await tester.pumpAndSettle();
        await tester.tap(_entry);
        await tester.pumpAndSettle();
        expect(reads, 1);
        expect(
          find.text(
            privateChannel
                ? _l10n(tester).agentInfoInstructionsPrivateChannel
                : 'systemPrompt.append',
          ),
          findsOneWidget,
        );
        expect(
          find.text(_l10n(tester).agentInfoInstructionsSent),
          findsOneWidget,
        );

        Future<void> compaction(
          String id,
          AcpCompactionStatusKindView status,
        ) async {
          final index = harness.owner.state.content.length;
          harness.entry(
            AcpOtherEntryChangeView(
              index: index,
              update: AcpCompactionUpdateView(
                compactionId: AcpCompactionId(id),
                status: AcpCompactionStatusView.known(status),
              ),
            ),
          );
          await pumpClientUntil(
            tester,
            () => harness.owner.state.content.length == index + 1,
            'standard compaction notification',
          );
          // In-progress compaction intentionally keeps its timeline spinner alive.
          await tester.pump();
        }

        for (final status in [
          AcpCompactionStatusKindView.inProgress,
          AcpCompactionStatusKindView.failed,
          AcpCompactionStatusKindView.cancelled,
        ]) {
          await compaction('compact', status);
          expect(reads, 1);
          expect(
            find.text(
              privateChannel
                  ? _l10n(tester).agentInfoInstructionsPrivateChannel
                  : 'systemPrompt.append',
            ),
            findsOneWidget,
          );
        }
        pending = true;
        await compaction('compact', AcpCompactionStatusKindView.completed);
        await pumpClientUntil(
          tester,
          () =>
              reads == 2 &&
              find.text('PromptAssistantContext').evaluate().length == 1,
          'open panel reflects completed compaction without another prompt',
        );
        expect(reads, 2);
        expect(find.text('PromptAssistantContext'), findsOneWidget);
        expect(
          find.text(_l10n(tester).agentInfoInstructionsPending),
          findsOneWidget,
        );
        expect(
          find.text(_l10n(tester).agentInfoInstructionsSent),
          findsNothing,
        );
        expect(_l10n(tester).agentInfoInstructionsPending, '待发送');
        expect(
          (await AppLocalizations.delegate.load(const Locale('en')))
              .agentInfoInstructionsPending,
          'Pending delivery',
        );
        await compaction('compact', AcpCompactionStatusKindView.completed);
        await compaction('another', AcpCompactionStatusKindView.failed);
        expect(reads, 2);
        expect(
          find.text(_l10n(tester).agentInfoInstructionsPending),
          findsOneWidget,
        );
      },
    );
  }

  testWidgets('Cold ACP panel only reads directory identity', (tester) async {
    _window(tester);
    final transport = TestConversationTransport();
    transport.seedThread(
      SessionDirectoryRow(
        sessionId: 'cold-session',
        agentId: 'cold-agent',
        threadId: 'cold-thread',
        workspaceId: 'workspace',
        title: 'Cold thread',
        mode: null,
        delegationMode: DelegationMode.profile,
        delegationPreference: DelegationPreference.balanced,
        workspacePath: '/remote/project',
        role: 'root',
        backend: const AcpAgentBackendView(
          reference: AcpSessionReferenceView(
            accountId: 'account',
            acpSessionId: 'peer-id',
            cwd: '/host/acp/cwd',
          ),
        ),
        updatedAt: DateTime.utc(2025),
      ),
    );
    final port = ControlledAcpBusinessPort()
      ..onReadAgentInfo = (_) async => _acp(cold: true);
    final accounts = _UnusedAccountPorts();
    final graph = testAppGraph(
      transport: transport,
      acpBusinessPort: port,
      statisticsFeed: const TestStatisticsFeedPort(),
      accountFeed: accounts,
      accountConfiguration: accounts,
      accountModels: accounts,
      accountUsage: accounts,
      acpPort: accounts,
    );
    addTearDown(() => _close(tester, graph));
    await tester.pumpWidget(
      _scope(
        graph,
        AcpAgentInfoPanelConnector(
          threadId: 'cold-thread',
          metadata: acpAgentInfoMetadata(null),
        ),
      ),
    );
    await tester.pumpAndSettle();
    final l10n = _l10n(tester);
    expect(find.text(l10n.agentInfoColdUnreadable), findsOneWidget);
    expect(find.text(l10n.agentInfoNotReported), findsNWidgets(6));
    expect(find.text(l10n.agentInfoNoOptions), findsNothing);
    expect(_searchField, findsNothing);
    expect(_searchToggle, findsNothing);
    expect(_rawToggle, findsNothing);
    expect(_copyPrompt, findsNothing);
    expect(find.byType(StudioMarkdown), findsNothing);
    expect(graph.client.hasAcpConversation('cold-thread'), isFalse);
    expect(port.calls, [
      (
        'readAgentInfo',
        AcpSessionTargetView(
          sessionId: 'cold-session',
          agentId: 'cold-agent',
          threadId: 'cold-thread',
          instance: BigInt.zero,
        ),
      ),
    ]);
  });

  testWidgets(
    'Chinese prompt segments fit beside compact actions at 420 and 500 pixels',
    (tester) async {
      _window(tester);
      const locale = Locale('zh');
      const prompt = '## Reader heading\n\nReader body.';
      final heading = find.descendant(
        of: _markdown(prompt),
        matching: find.byWidgetPredicate(
          (widget) =>
              widget is RichText &&
              widget.text.toPlainText() == 'Reader heading',
        ),
      );
      for (final width in [420.0, 500.0]) {
        for (final count in [2, 3]) {
          await tester.pumpWidget(
            MaterialApp(
              locale: locale,
              theme: pureStudioTheme(locale: locale),
              localizationsDelegates: [
                AppLocalizations.delegate,
                ...GlobalMaterialLocalizations.delegates,
              ],
              supportedLocales: AppLocalizations.supportedLocales,
              home: Scaffold(
                body: Center(
                  child: SizedBox(
                    width: width,
                    child: AgentInfoPanelView(
                      data: NativeAgentInfoViewData(
                        name: 'Coding agent',
                        role: 'root',
                        isChild: false,
                        status: '运行中',
                        isLive: true,
                        isLoading: false,
                        errorMessage: null,
                        prompt: AgentPromptBlockViewData(
                          label: 'Prompt',
                          content: prompt,
                          trustedBlocks: List.generate(
                            count,
                            (index) => AgentPromptBlockViewData(
                              label: 'Block $index',
                              content: prompt,
                            ),
                          ),
                        ),
                      ),
                    ),
                  ),
                ),
              ),
            ),
          );
          await tester.pumpAndSettle();
          final l10n = _l10n(tester);
          final toggle = tester.getRect(_promptViewToggle);
          expect(toggle.width, greaterThanOrEqualTo(165));
          for (final text in [
            l10n.agentInfoMerged,
            l10n.agentInfoSources(count),
          ]) {
            final label = find.descendant(
              of: find.text(text),
              matching: find.byType(RichText),
            );
            final paragraph = tester.renderObject<RenderParagraph>(label);
            final bounds = tester.getRect(label);
            expect(
              bounds.width,
              greaterThanOrEqualTo(
                paragraph.getMaxIntrinsicWidth(double.infinity),
              ),
            );
            expect(bounds.intersect(toggle), bounds);
            expect(bounds.center.dy, closeTo(toggle.center.dy, 1));
          }
          for (final action in [_searchToggle, _rawToggle, _copyPrompt]) {
            expect(tester.getSize(action), const Size.square(32));
            expect(tester.getCenter(action).dy, closeTo(toggle.center.dy, 1));
          }
          final headingSizes = <double?>[];
          tester.widget<RichText>(heading).text.visitChildren((span) {
            if (span is TextSpan && span.text == 'Reader heading') {
              headingSizes.add(span.style?.fontSize);
            }
            return true;
          });
          expect(headingSizes, [15]);
          expect(tester.takeException(), isNull);
        }
      }
    },
  );

  testWidgets(
    'all six Agent Info previews mount at desktop and narrow widths',
    (tester) async {
      _window(tester);
      for (final width in [1440.0, 380.0]) {
        tester.view.physicalSize = Size(width, 900);
        for (final preview in [
          agentInfoNativeRootMerged,
          agentInfoNativeRootSources,
          agentInfoNativeChild,
          agentInfoAcpFull,
          agentInfoAcpSsh,
          agentInfoColdDark,
        ]) {
          await tester.pumpWidget(preview());
          await tester.pumpAndSettle();
          expect(_panel, findsOneWidget);
          if (preview == agentInfoNativeRootMerged) {
            final l10n = _l10n(tester);
            final model = tester.getTopLeft(find.text(l10n.agentInfoModel));
            final effort = tester.getTopLeft(find.text(l10n.agentInfoEffort));
            final band = tester.getTopLeft(
              find.text(l10n.agentInfoModeAndContext),
            );
            expect(band.dx, model.dx);
            expect(band.dy, greaterThan(effort.dy));
            if (width >= 420) {
              expect(effort.dx, greaterThan(model.dx));
              expect(effort.dy, model.dy);
              final source = tester.getTopLeft(find.text(l10n.agentInfoSource));
              final sourceValue = tester.getTopLeft(_selectable('Built-in'));
              expect(sourceValue.dx - source.dx, 104);
            } else {
              expect(effort.dx, model.dx);
              expect(effort.dy, greaterThan(model.dy));
            }
          }
          if (preview == agentInfoNativeChild || preview == agentInfoAcpFull) {
            final l10n = _l10n(tester);
            final title = find.text(
              preview == agentInfoNativeChild
                  ? l10n.agentInfoPrompt
                  : l10n.agentInfoHostInstructions,
            );
            expect(_promptViewToggle, findsNothing);
            if (width >= 420) {
              final heading = find
                  .ancestor(of: title, matching: find.byType(Wrap))
                  .first;
              expect(
                tester.getCenter(_searchToggle).dy,
                closeTo(tester.getCenter(heading).dy, 2),
              );
            }
          }
          if (preview == agentInfoColdDark) {
            expect(_searchToggle, findsNothing);
            expect(_rawToggle, findsNothing);
            expect(_copyPrompt, findsNothing);
            expect(_promptViewToggle, findsNothing);
            final empty = find
                .ancestor(
                  of: find.text(_l10n(tester).agentInfoColdUnreadable),
                  matching: find.byType(Container),
                )
                .first;
            expect(tester.getSize(empty).height, 52);
          }
          final tiles = find.descendant(
            of: _panel,
            matching: find.byType(ExpansionTile),
          );
          for (final tile in tester.widgetList<ExpansionTile>(tiles)) {
            expect(tile.shape, const Border());
            expect(tile.collapsedShape, const Border());
          }
          expect(tester.takeException(), isNull);
          await tester.pumpWidget(const SizedBox.shrink());
        }
      }
    },
  );

  testWidgets(
    'Native panel observes background tasks and members without extra reads and opens a child on request',
    (tester) async {
      _window(tester);
      final transport = _NativeTransport();
      final graph = testAppGraph(
        transport: transport,
        statisticsFeed: const TestStatisticsFeedPort(),
        clientId: 'native-agent-info-background',
      );
      addTearDown(() => _close(tester, graph));
      await pumpClientFuture(tester, graph.client.bootstrap(), 'bootstrap');
      graph.timeline.updateReadDemand(chatDemand);
      graph.setConversationPageVisible(true);
      await pumpClientFuture(
        tester,
        graph.client.directoryCommands.selectThread('thread-main'),
        'select Native thread',
      );
      await pumpClientUntil(
        tester,
        () =>
            graph.client.conversations
                .existingSession('thread-main')
                ?.state
                .hasSnapshot ==
            true,
        'initial Native metadata',
      );

      await tester.pumpWidget(
        _scope(
          graph,
          const AgentListPanelConnector(
            threadId: 'thread-main',
            currentDetails: NativeAgentInfoPanelConnector(
              threadId: 'thread-main',
            ),
          ),
        ),
      );
      await tester.pump();
      expect(transport.reads, isEmpty);
      final member = graph.client.observedAgent('thread-reviewer')!;
      final initial = tester
          .widget<SubagentList>(find.byType(SubagentList))
          .data
          .members
          .singleWhere((row) => !row.current);
      expect(initial.status, SubagentStatus.idle);
      expect(initial.threadId, member.threadId);
      expect(find.text(member.task), findsOneWidget);

      // 当前成员行不进入会话；行尾信息按钮单独打开详情。
      await tester.tap(find.byKey(const ValueKey('agent-details-thread-main')));
      await tester.pump();
      expect(find.text(member.task), findsNothing);
      expect(transport.reads, hasLength(1));
      transport.reads.single.reply.complete(_native(name: 'Root agent'));
      await tester.pumpAndSettle();

      expect(
        find.byKey(const ValueKey('agent-info-background-tasks')),
        findsNothing,
      );
      final session = graph.client.conversations.existingSession(
        'thread-main',
      )!;
      await pumpClientFuture(
        tester,
        transport.publishWorkspace(
          session.state.workspace!.copyWith(
            activity: ThreadActivityView(
              threadId: 'thread-main',
              identity: 'act-bg',
              revision: 2,
              turnId: null,
              kind: ThreadActivityKind.idle,
              summary: '',
              tools: ThreadActivityTools(
                count: 1,
                active: const [
                  ThreadActivityToolEntry(
                    callId: 'exec-bg',
                    taskId: 'pid-bg',
                    name: 'exec',
                    summary: 'chromium --version',
                    purpose: '确认截图浏览器版本',
                    cwd: '/work/截图环境',
                    arguments: ThreadActivityArgumentsKind.commandLine,
                    state: ThreadActivityToolState.running,
                    kind: ThreadActivityTaskKind.process,
                    originProgramId: 'prog-1',
                    domain: 'host',
                    outputPreview: 'Chromium 135.0',
                  ),
                ],
              ),
            ),
          ),
        ),
        'publish detached background process',
      );
      await tester.pump();

      // Updating live activity does NOT trigger another readThreadAgentInfo RPC.
      expect(transport.reads, hasLength(1));
      expect(
        find.byKey(const ValueKey('agent-info-background-tasks')),
        findsOneWidget,
      );
      final taskRow = find.byKey(
        const ValueKey('agent-info-background-task:pid-bg'),
      );
      expect(taskRow, findsOneWidget);
      expect(find.text('确认截图浏览器版本'), findsOneWidget);
      final command = find.byWidgetPredicate(
        (widget) =>
            widget is StudioCodeBlock && widget.text == 'chromium --version',
      );
      expect(command, findsNothing);
      await tester.tap(taskRow);
      await tester.pump();
      await tester.pump(const Duration(milliseconds: 300));
      expect(find.textContaining('Chromium 135.0'), findsOneWidget);
      expect(command, findsOneWidget);
      expect(
        _selectable('${_l10n(tester).mcpCwd} · /work/截图环境'),
        findsOneWidget,
      );

      await tester.tap(find.text(_l10n(tester).agentInfoBackToList));
      await tester.pumpAndSettle();
      expect(find.text('Root agent'), findsNothing);
      final client = graph.client;
      final before = client.existingSessionAgents(member.sessionId)!;
      const summary = '正在核对回归用例';
      client.applySessionAgents(
        member.sessionId,
        AgentDirectoryState(
          revision: before.revision + 1,
          values: [
            ...before.values.where((a) => a.isRootAgent),
            StudioAgentView(
              agentId: member.agentId,
              parentAgentId: member.parentAgentId,
              sessionId: member.sessionId,
              threadId: member.threadId,
              role: member.role,
              delegationMode: member.delegationMode,
              delegationPreference: member.delegationPreference,
              task: member.task,
              summary: summary,
              frozenModel: const NewThreadModelRoute(
                accountId: 'acc-1',
                modelId: 'gpt-6.2-sol',
              ),
              activity: const NativeStudioAgentActivity(
                state: RunningStudioAgent('turn'),
              ),
              updatedAt: DateTime.utc(2026),
            ),
          ],
        ),
      );
      await tester.pump();
      final current = tester
          .widget<SubagentList>(find.byType(SubagentList))
          .data
          .members
          .singleWhere((row) => !row.current);
      expect(current.appearance, initial.appearance);
      expect(current.model, 'gpt-6.2-sol');
      expect(current.action, CatAction.read);
      expect(find.text(summary), findsNothing);
      await tester.tap(
        find.byKey(ValueKey('agent-details-${member.threadId}')),
      );
      await tester.pump();
      expect(find.text(summary), findsOneWidget);
      expect(client.selection.state.selectedThreadId, 'thread-main');
      expect(transport.reads.map((read) => read.threadId), [
        'thread-main',
        member.threadId,
      ]);
      await tester.tap(find.text(_l10n(tester).agentInfoBackToList));
      await tester.pump();
      transport.reads.last.reply.complete(
        _native(threadId: member.threadId, name: 'Late child', child: true),
      );
      await tester.pumpAndSettle();
      expect(find.text('Late child'), findsNothing);
      expect(find.text(summary), findsNothing);
      await tester.tap(
        find.byKey(ValueKey('agent-details-${member.threadId}')),
      );
      await tester.pump();
      transport.reads.last.reply.complete(
        _native(threadId: member.threadId, name: 'Focused child', child: true),
      );
      await tester.pumpAndSettle();
      expect(find.text('Focused child'), findsOneWidget);
      expect(find.text('Root agent'), findsNothing);
      expect(
        transport.feeds.where((f) => f.threadId == member.threadId),
        isEmpty,
      );
      await tester.tap(find.text(_l10n(tester).threadOpenAction));
      await pumpClientUntil(
        tester,
        () => client.selection.state.selectedThreadId == member.threadId,
        'opening the child from the sidebar switches conversation',
      );
    },
  );

  testWidgets(
    'ACP Agent Info renders active MCP servers with shared tag group and refreshes on threadMcp updates',
    (tester) async {
      _window(tester);
      final harness = await AcpComponentHarness.create();
      addTearDown(() => harness.close(tester));

      var reads = 0;
      harness.port.onReadAgentInfo = (_) async {
        reads += 1;
        return _acp(
          activeMcpServers: reads == 1 ? const [] : const ['dart', 'github'],
        );
      };

      harness.showThreadMcpPage();
      await tester.pumpWidget(
        harness.scope(const AcpWorkspaceConnector(threadId: 'thread')),
      );
      await pumpClientFuture(
        tester,
        harness.emitThreadMcp(
          const ThreadMcpStateSnapshot(
            threadId: 'thread',
            scope: McpScope.host(),
            generation: 1,
            active: true,
            servers: [],
          ),
        ),
        'emit initial thread MCP snapshot',
      );
      await tester.pumpAndSettle();

      await tester.tap(_entry);
      await tester.pumpAndSettle();
      expect(reads, 1);
      expect(find.text('dart'), findsNothing);

      // Background MCP server becomes ready -> generation increments -> panel refreshes.
      await pumpClientFuture(
        tester,
        harness.emitThreadMcp(
          const ThreadMcpStateSnapshot(
            threadId: 'thread',
            scope: McpScope.host(),
            generation: 2,
            active: true,
            servers: [
              ThreadMcpServerState(
                id: 'dart',
                effectiveSource: McpEffectiveSource.hostServer,
                executionLocation: McpExecutionLocation.hostLocal(),
                transport: 'stdio',
                endpointSummary: 'dart mcp-server',
                lifecycle: ThreadMcpLifecycleKind.available,
                toolCount: 14,
              ),
            ],
          ),
        ),
        'emit ready thread MCP snapshot',
      );
      await tester.pumpAndSettle();
      expect(reads, 2);

      await tester.scrollUntilVisible(
        find.text('dart'),
        200,
        scrollable: find
            .descendant(of: _panelScroll, matching: find.byType(Scrollable))
            .first,
      );
      expect(find.text('dart'), findsOneWidget);
      expect(find.text('github'), findsOneWidget);
      expect(find.text('主机'), findsOneWidget);
      expect(find.text('MCP'), findsOneWidget);
      // Host MCP bridge summary remains visible alongside upstream MCP servers.
      await tester.scrollUntilVisible(
        find.text(_l10n(tester).agentInfoHostMcp),
        200,
        scrollable: find
            .descendant(of: _panelScroll, matching: find.byType(Scrollable))
            .first,
      );
      expect(find.text(_l10n(tester).agentInfoHostMcp), findsOneWidget);
    },
  );
}

void _window(WidgetTester tester) {
  tester.view.physicalSize = const Size(1440, 1000);
  tester.view.devicePixelRatio = 1;
  addTearDown(tester.view.resetPhysicalSize);
  addTearDown(tester.view.resetDevicePixelRatio);
}

Widget _scope(AppGraph graph, Widget child) => ProviderScope(
  overrides: [appGraphProvider.overrideWithValue(graph)],
  child: acpTestApp(child),
);

Future<void> _close(WidgetTester tester, AppGraph graph) async {
  await tester.pumpWidget(const SizedBox.shrink());
  final budget = testCloseBudget();
  final app = await pumpClientFuture(
    tester,
    graph.close(budget: budget),
    'close app graph',
  );
  expect(app.complete, isTrue, reason: describeTestCloseReport(app));
  final root = await pumpClientFuture(
    tester,
    graph.closeLifecycleRoot(budget),
    'close lifecycle root',
  );
  expect(root.complete, isTrue, reason: describeTestCloseReport(root));
}

AppLocalizations _l10n(WidgetTester tester) =>
    AppLocalizations.of(tester.element(_panel));

Finder _markdown(String text) => find.byWidgetPredicate(
  (widget) => widget is StudioMarkdown && widget.text == text,
);

Finder _selectable(String text) => find.byWidgetPredicate(
  (widget) =>
      widget is SelectableText &&
      (widget.data ?? widget.textSpan?.toPlainText()) == text,
);

void _expectHighlights(
  WidgetTester tester,
  String text,
  List<String> highlights,
) {
  final rich = tester.widget<SelectableText>(_selectable(text)).textSpan!;
  expect(
    rich.children!
        .whereType<TextSpan>()
        .where((span) => span.style?.backgroundColor != null)
        .map((span) => span.text),
    highlights,
  );
}

ThreadModelRouteView _route(
  int revision, {
  String accountId = 'native-account',
}) => ThreadModelRouteView(
  accountId: accountId,
  modelId: 'route-model',
  effort: 'medium',
  revision: revision,
  available: true,
);

NativeAgentInfoSnapshot _native({
  String? threadId,
  String accountId = 'native-account',
  String name = 'Native fixture',
  bool child = false,
  List<String>? paths,
  NativePromptOrigin origin = NativePromptOrigin.savedCurrent,
}) => NativeAgentInfoSnapshot(
  threadId: threadId ?? (child ? 'child' : 'thread-main'),
  role: child ? 'executor' : 'root',
  isChild: child,
  modelRouteFrozen: child,
  agent: AgentIdentitySummary(
    definitionId: 'native',
    source: 'builtin',
    displayName: name,
  ),
  modelRoute: _route(1, accountId: accountId),
  latestRuntimeModel: const AgentRuntimeModelSummary(
    modelId: 'actual-model',
    contextWindow: 16000,
  ),
  workspace: AgentWorkspaceSummary(
    mode: child ? 'directory' : 'local',
    workspaceRoot: '/work/checkout',
    projectRoot: '/work',
    writablePaths: paths,
    readOnlyWithinProject: paths?.isEmpty == true,
  ),
  prompt: NativePromptInfo(
    status: NativePromptStatus.available,
    origin: origin,
    mergedSystemPrompt: _merged,
    contentHash: '0123456789abcd',
    charCount: _merged.length,
    byteCount: _merged.length,
    trustedBlocks: const [
      PromptSourceBlock(
        kind: 'base',
        label: 'Base',
        content: _base,
        charCount: 46,
      ),
      PromptSourceBlock(
        kind: 'developer',
        label: 'Developer',
        content: _developer,
        charCount: 63,
      ),
    ],
    userContextBlocks: child
        ? const []
        : const [
            PromptSourceBlock(
              kind: 'user',
              label: 'AGENTS.md',
              path: '/work/AGENTS.md',
              content: _userContext,
              charCount: 53,
            ),
          ],
  ),
  activeSkills: const [('fixture-skill', 'project')],
  activeMcpServers: const ['fixture-mcp'],
  activeLspServers: const ['fixture-lsp'],
  snapshotAt: 100,
);

final _options = List.generate(
  27,
  (index) => AcpConfigOptionDetail(
    id: 'option-$index',
    name: index == 0 ? 'Model' : 'Peer option $index',
    category: index == 0 ? 'model' : null,
    description: index == 0 ? 'Fixture option description' : null,
    kind: 'select',
    currentValueId: 'value-$index',
    currentValueLabel: 'Value $index',
    optionCount: 3,
  ),
);

AcpAgentInfoSnapshot _acp({
  String accountId = 'acp-account',
  bool cold = false,
  String? connectionStatus,
  AcpSessionActivityView activity = acpIdleActivity,
  AcpHostInstructionsDelivery delivery =
      AcpHostInstructionsDelivery.systemPromptAppend,
  List<AcpConfigOptionDetail>? options,
  AgentModeSummary? hostMode,
  String? lastStopReason,
  AcpHostInstructionsState? instructionsState,
  List<String> activeMcpServers = const [],
}) => AcpAgentInfoSnapshot(
  threadId: cold ? 'cold-thread' : 'thread',
  role: 'root',
  isChild: false,
  accountId: accountId,
  accountDisplayName: 'ACP fixture',
  connectionStatus: connectionStatus ?? (cold ? 'cold' : 'ready'),
  activity: lastStopReason == null
      ? activity
      : (
          kind: AcpSessionActivityKind.completed,
          promptRun: null,
          parkedRun: null,
          detail: lastStopReason,
        ),
  isLive: !cold,
  configOptions: options,
  hostMode: hostMode,
  lastStopReason: lastStopReason,
  hostInstructions: AcpHostInstructionsInfo(
    delivery: cold ? null : delivery,
    state:
        instructionsState ??
        (cold
            ? AcpHostInstructionsState.unavailableCold
            : delivery != AcpHostInstructionsDelivery.promptAssistantContext
            ? AcpHostInstructionsState.deliveredOnOpen
            : AcpHostInstructionsState.deliveredWithPrompt),
    mergedText: cold ? null : _hostInstructions,
    charCount: cold ? 0 : _hostInstructions.length,
    byteCount: cold ? 0 : _hostInstructions.length,
  ),
  latestTurnHostState: cold
      ? null
      : const AcpLatestTurnHostState(
          content: _hostState,
          workflowRevision: 8,
          runSequence: 2,
        ),
  workspace: const AcpWorkspaceBindingSummary(
    businessWorkspaceRoot: '/remote/project',
    isSshRemote: true,
    executionTargetLabel: 'build-node',
    protocolCwd: '/host/acp/cwd',
  ),
  hostMcp: cold
      ? null
      : const AcpHostMcpSummary(
          injected: true,
          transport: 'stdio',
          toolCount: 8,
          observedToolCalls: 4,
        ),
  activeMcpServers: activeMcpServers,
  snapshotAt: 100,
);

final class _NativeTransport extends RecordingDemoTransport {
  final reads =
      <({String threadId, Completer<NativeAgentInfoSnapshot> reply})>[];

  @override
  Future<NativeAgentInfoSnapshot> readThreadAgentInfo(String threadId) {
    final reply = Completer<NativeAgentInfoSnapshot>();
    reads.add((threadId: threadId, reply: reply));
    return reply.future;
  }
}

final class _UnusedAccountPorts extends UnusedAccountPorts {}

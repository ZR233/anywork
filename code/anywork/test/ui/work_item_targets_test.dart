import 'dart:convert';

import 'package:anywork/src/app/theme/material3_theme.dart';
import 'package:anywork/src/features/conversation/acp/view_models/acp_content_view_model.dart';
import 'package:anywork/src/features/conversation/timeline/state/tool_presentation.dart';
import 'package:anywork/src/features/conversation/timeline/tools/tool_item_view.dart';
import 'package:anywork/src/features/conversation/timeline/widgets/timeline_activity_row.dart';
import 'package:anywork/src/features/conversation/timeline/widgets/work_group_member_view.dart';
import 'package:anywork/src/features/conversation/timeline/work_group/historical_work_member_view.dart';
import 'package:anywork/src/l10n/app_localizations.dart';
import 'package:anywork/src/shared/studio_code_block.dart';
import 'package:anywork_client/acp_sessions.dart';
import 'package:anywork_client/models.dart';
import 'package:anywork_previews/src/features/conversation/timeline/previews/exec_purpose_previews.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:gpt_markdown/custom_widgets/code_field.dart';
import 'package:material_ui/material_ui.dart';

Widget _host(Widget child) => MaterialApp(
  theme: pureStudioTheme(),
  locale: const Locale('zh'),
  supportedLocales: AppLocalizations.supportedLocales,
  localizationsDelegates: [
    AppLocalizations.delegate,
    ...GlobalMaterialLocalizations.delegates,
  ],
  home: Scaffold(body: SingleChildScrollView(child: child)),
);

TimelineToolPresentation _exec({
  Map<String, Object?> payload = const {},
  Map<String, Object?> arguments = const {},
  String status = 'succeeded',
  int? exitCode,
  String? domain,
}) => TimelineToolPresentation(
  id: 'exec',
  toolCallId: 'exec',
  name: 'exec',
  presentationContract: 'builtin.exec@3',
  statusString: status,
  arguments: jsonEncode(arguments),
  output: 'actual output',
  payload: payload,
  exitCode: exitCode,
  execution: domain == null
      ? null
      : ToolExecutionMetadata(domain: domain, cwd: '/project'),
);

TimelineActivityRow _row(WidgetTester tester) => tester
    .widgetList<TimelineActivityRow>(find.byType(TimelineActivityRow))
    .first;

void main() {
  for (final (width, preview) in [
    (820.0, execPurposeAcpPreview),
    (360.0, execPurposeAcpNarrowPreview),
  ]) {
    testWidgets('ACP purpose preview uses real typed MCP input at $width', (
      tester,
    ) async {
      tester.view.devicePixelRatio = 1;
      tester.view.physicalSize = Size(width, 900);
      addTearDown(tester.view.resetDevicePixelRatio);
      addTearDown(tester.view.resetPhysicalSize);
      await tester.pumpWidget(preview());
      const purpose = '验证订单汇总在窄窗口下的显示';
      const command =
          'cargo flutter test --no-pub test/ui/order_summary_test.dart --plain-name "订单汇总保留金额与状态"';
      final calls = tester
          .widgetList<TimelineToolItemView>(find.byType(TimelineToolItemView))
          .map((card) => card.item)
          .where((tool) => tool.acpHostToolName == 'anywork_exec')
          .toList();
      expect(calls, hasLength(2));
      for (final tool in calls) {
        expect(tool.payload['acpInputIsObject'], isTrue);
        expect(tool.execution, isNull);
        expect(jsonDecode(tool.arguments)['domain'], 'workspace');
      }
      expect(find.text(purpose), findsOneWidget);
      expect(find.text('执行命令'), findsNothing);
      expect(
        tester
            .widgetList<TimelineActivityRow>(find.byType(TimelineActivityRow))
            .any((row) => row.label.startsWith('host · ')),
        isFalse,
      );
      expect(find.byType(StudioCodeBlock), findsNothing);
      await tester.tap(find.text(purpose));
      await tester.pump(const Duration(milliseconds: 300));
      expect(
        tester
            .widgetList<StudioCodeBlock>(find.byType(StudioCodeBlock))
            .map((field) => field.text),
        contains(command),
      );
      expect(find.text('/workspace/星河工作台'), findsOneWidget);
      expect(tester.takeException(), isNull);
      await tester.pumpWidget(const SizedBox.shrink());
    });
  }

  testWidgets('exec purpose owns the title; legacy commands remain readable', (
    tester,
  ) async {
    for (final (payload, arguments, title) in [
      (
        <String, Object?>{'purpose': '核对文件', 'command': 'cat original.txt'},
        <String, Object?>{},
        '核对文件',
      ),
      (
        <String, Object?>{},
        <String, Object?>{
          'args': {'purpose': '核对文件', 'command': 'cat original.txt'},
        },
        '核对文件',
      ),
      (
        <String, Object?>{'command': 'cat original.txt'},
        <String, Object?>{},
        'cat original.txt',
      ),
    ]) {
      await tester.pumpWidget(
        _host(
          TimelineToolItemView(
            key: UniqueKey(),
            item: _exec(payload: payload, arguments: arguments),
          ),
        ),
      );
      expect(_row(tester).label, title);
      expect(_row(tester).essentialMeta, isNull);
      expect(find.text('actual output'), findsNothing);
      await tester.tap(find.byType(TimelineActivityRow).first);
      await tester.pumpAndSettle();
      expect(find.text('cat original.txt'), findsWidgets);
      expect(find.text('actual output'), findsWidgets);
    }
  });

  testWidgets(
    'historical exec uses the delivered head without loading details',
    (tester) async {
      await tester.pumpWidget(
        _host(
          HistoricalWorkMemberView(
            head: const WorkMemberHead(
              id: 'history',
              reference: 'history-ref',
              firstSeq: 1,
              kind: ToolMemberHead(
                callId: 'history-call',
                toolName: 'exec',
                presentationContract: 'builtin.exec@3',
                status: 'failed',
                preview: {
                  'purpose': '检查历史目标',
                  'command': 'cat original.txt',
                  'exitCode': 7,
                },
              ),
            ),
            read: (_, _, _) => fail('collapsed history must not fetch details'),
            isDisplayActive: () => true,
          ),
        ),
      );
      expect(_row(tester).label, '检查历史目标');
      expect(_row(tester).essentialMeta, contains('7'));
      expect(find.byIcon(Icons.error_outline), findsOneWidget);
      expect(find.textContaining('cat original.txt'), findsNothing);
    },
  );

  testWidgets(
    'historical targets survive success and failure without body reads',
    (tester) async {
      final cases = <(String, String?, Map<String, Object?>, String)>[
        (
          'exec',
          'builtin.exec@2',
          {'command': 'cat legacy-file', 'domain': 'host'},
          'host · cat legacy-file',
        ),
        (
          'exec',
          null,
          {'command': 'cat legacy-file', 'domain': 'host'},
          'host · cat legacy-file',
        ),
        (
          'exec_command',
          null,
          {'command': 'cat legacy-file', 'domain': 'host'},
          'host · cat legacy-file',
        ),
        (
          'deepseek_web_search',
          'builtin.deepseek_web_search@1',
          {'query': 'Flutter layout', 'queryCount': 3},
          'Flutter layout · +2',
        ),
        (
          'lsp_query',
          'builtin.lsp_query@1',
          {
            'operation': 'workspaceSymbol',
            'query': 'ConversationFeed',
            'languageId': 'rust',
          },
          'ConversationFeed',
        ),
        (
          'lsp_query',
          'builtin.lsp_query@1',
          {
            'operation': 'hover',
            'filePath': '/project/src/feed.rs',
            'line': 27,
            'languageId': 'rust',
          },
          'feed.rs:27',
        ),
        (
          'lsp_query',
          'builtin.lsp_query@1',
          {'operation': 'diagnostics', 'languageId': 'rust'},
          'rust',
        ),
        (
          'lsp_capabilities',
          'builtin.lsp_capabilities@1',
          {'languageId': 'rust'},
          'rust',
        ),
      ];
      for (final status in ['succeeded', 'failed']) {
        for (final (name, contract, preview, label) in cases) {
          await tester.pumpWidget(
            _host(
              HistoricalWorkMemberView(
                key: UniqueKey(),
                head: WorkMemberHead(
                  id: 'history',
                  reference: 'history-ref',
                  firstSeq: 1,
                  kind: ToolMemberHead(
                    callId: 'history-call',
                    toolName: name,
                    presentationContract: contract,
                    status: status,
                    preview: preview,
                  ),
                ),
                read: (_, _, _) =>
                    fail('collapsed $name must use its delivered head'),
                isDisplayActive: () => true,
              ),
            ),
          );
          expect(_row(tester).label, label, reason: '$name $contract $status');
          expect(_row(tester).isIssue, status == 'failed');
          expect(find.byType(CodeField), findsNothing);
        }
      }
    },
  );

  testWidgets(
    'stored status-only heads remain identifiable without rehydration',
    (tester) async {
      for (final (name, contract, label) in [
        ('exec', 'builtin.exec@2', '执行命令'),
        (
          'deepseek_web_search',
          'builtin.deepseek_web_search@1',
          'DeepSeek 网页搜索',
        ),
        ('lsp_query', 'builtin.lsp_query@1', 'LSP 查询'),
      ]) {
        await tester.pumpWidget(
          _host(
            HistoricalWorkMemberView(
              key: UniqueKey(),
              head: WorkMemberHead(
                id: 'old-head',
                reference: 'old-ref',
                firstSeq: 1,
                kind: ToolMemberHead(
                  callId: 'old-call',
                  toolName: name,
                  presentationContract: contract,
                  status: 'succeeded',
                ),
              ),
              read: (_, _, _) => fail('old heads must not trigger a body read'),
              isDisplayActive: () => true,
            ),
          ),
        );
        expect(_row(tester).label, label);
        expect(find.byType(CodeField), findsNothing);
      }
    },
  );

  testWidgets('live lightweight exec preserves its nested purpose', (
    tester,
  ) async {
    await tester.pumpWidget(
      _host(
        WorkGroupMemberView(
          isLive: true,
          member: WorkGroupToolCall(
            id: 'live',
            seq: 1,
            callId: 'live',
            toolName: 'exec',
            presentationContract: 'builtin.exec@3',
            status: 'running',
            summary: 'exec',
            arguments:
                '{"args":{"purpose":"检查实时目标","command":"cat original.txt"}}',
            payloadJson: '{}',
          ),
        ),
      ),
    );
    expect(_row(tester).label, '检查实时目标');
    expect(_row(tester).active, isTrue);
    expect(find.text('cat original.txt'), findsNothing);
    await tester.tap(find.byType(TimelineActivityRow).first);
    await tester.pump(const Duration(milliseconds: 300));
    expect(find.text('cat original.txt'), findsOneWidget);
    await tester.pumpWidget(const SizedBox.shrink());
  });

  testWidgets('only explicit host has a location marker, never workspace', (
    tester,
  ) async {
    for (final domain in ['workspace', 'host', null]) {
      await tester.pumpWidget(
        _host(
          TimelineToolItemView(
            item: _exec(
              payload: {'purpose': '检查目标', 'command': 'pwd'},
              domain: domain,
            ),
          ),
        ),
      );
      expect(_row(tester).label, domain == 'host' ? 'host · 检查目标' : '检查目标');
      expect(find.textContaining('workspace'), findsNothing);
      expect(find.text('/project'), findsNothing);
    }
  });

  testWidgets('narrow failure retains target and status on the same row', (
    tester,
  ) async {
    tester.view.physicalSize = const Size(280, 900);
    tester.view.devicePixelRatio = 1;
    addTearDown(tester.view.resetPhysicalSize);
    addTearDown(tester.view.resetDevicePixelRatio);
    await tester.pumpWidget(
      _host(
        TimelineToolItemView(
          item: _exec(
            payload: {'purpose': '核对非常长的文件路径目标', 'command': 'cat original.txt'},
            status: 'failed',
            exitCode: 7,
          ),
        ),
      ),
    );
    final target = find.text('核对非常长的文件路径目标');
    final state = find.textContaining('退出码 7');
    expect(target, findsOneWidget);
    expect(state, findsOneWidget);
    expect(tester.getCenter(target).dy, closeTo(tester.getCenter(state).dy, 1));
    expect(find.byIcon(Icons.error_outline), findsOneWidget);
    expect(tester.takeException(), isNull);
  });

  testWidgets('ACP Host MCP exec consumes direct and args-wrapped purpose', (
    tester,
  ) async {
    for (final nested in [false, true]) {
      final input = AcpJsonObject({
        'purpose': const AcpJsonString('检查 ACP 目标'),
        'command': const AcpJsonString('cat original.txt'),
        'cwd': const AcpJsonString('/project'),
        'domain': const AcpJsonString('workspace'),
      });
      final tool = mapAcpToolPresentation(
        const AcpToolCallId('peer'),
        AcpToolCallUpdateFieldsView(
          name: 'mcp__anywork__anywork_exec',
          title: 'Run mcp__anywork__anywork_exec',
          kind: AcpToolKindView.execute,
          status: AcpToolCallStatusView.completed,
          rawInput: nested ? AcpJsonObject({'args': input}) : input,
          rawOutput: const AcpJsonString('actual output'),
        ),
      );
      await tester.pumpWidget(
        _host(TimelineToolItemView(key: ValueKey(nested), item: tool)),
      );
      expect(_row(tester).label, '检查 ACP 目标');
      expect(_row(tester).essentialMeta, isNull);
      expect(find.text('cat original.txt'), findsNothing);
      await tester.tap(find.byType(TimelineActivityRow).first);
      await tester.pumpAndSettle();
      expect(find.text('cat original.txt'), findsOneWidget);
      expect(find.text('/project'), findsOneWidget);
    }
  });

  testWidgets('ACP does not parse a peer string as structured intent', (
    tester,
  ) async {
    final tool = mapAcpToolPresentation(
      const AcpToolCallId('external'),
      AcpToolCallUpdateFieldsView(
        name: 'third_party_tool',
        title: '真实外部标题',
        kind: AcpToolKindView.execute,
        status: AcpToolCallStatusView.completed,
        rawInput: AcpJsonString('{"purpose":"不能推测为目的"}'),
      ),
    );
    await tester.pumpWidget(_host(TimelineToolItemView(item: tool)));
    expect(_row(tester).label, '真实外部标题');
    expect(_row(tester).essentialMeta, isNull);
  });

  testWidgets('known tools emphasize files, queries and symbols, not verbs', (
    tester,
  ) async {
    for (final (contract, arguments, payload, expected) in [
      (
        'builtin.deepseek_web_search@1',
        {
          'queries': ['Flutter layout', 'Dart semantics'],
        },
        <String, Object?>{},
        'Flutter layout · +1',
      ),
      (
        'builtin.lsp_query@1',
        {'query': 'ConversationFeed', 'filePath': '/project/lib/feed.dart'},
        <String, Object?>{},
        'ConversationFeed',
      ),
      (
        'builtin.apply_patch@1',
        <String, Object?>{},
        <String, Object?>{
          'files': [
            {'path': 'lib/first/view.dart'},
            {'path': 'lib/second/view.dart'},
          ],
        },
        'first/view.dart · +1',
      ),
      (
        'third-party@1',
        <String, Object?>{},
        <String, Object?>{},
        'Recognizable external tool',
      ),
    ]) {
      await tester.pumpWidget(
        _host(
          TimelineToolItemView(
            item: TimelineToolPresentation(
              id: contract,
              toolCallId: contract,
              name: 'Recognizable external tool',
              presentationContract: contract,
              statusString: 'succeeded',
              arguments: jsonEncode(arguments),
              output: '',
              payload: payload,
            ),
          ),
        ),
      );
      expect(_row(tester).label, expected);
      expect(_row(tester).essentialMeta, isNull);
    }
  });
}

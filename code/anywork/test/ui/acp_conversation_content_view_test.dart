import 'package:anywork/src/features/conversation/acp/state/acp_view_state.dart';
import 'package:anywork/src/features/conversation/acp/view_models/acp_content_view_model.dart';
import 'package:anywork/src/features/conversation/acp/views/acp_conversation_content_view.dart';
import 'package:anywork/src/features/conversation/timeline/widgets/timeline_expandable_item.dart';
import 'package:anywork/src/features/conversation/timeline/widgets/timeline_activity_row.dart';
import 'package:anywork/src/features/conversation/timeline/tools/support/tool_detail_panel.dart';
import 'package:anywork_client/acp_sessions.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:anywork/src/shared/studio_code_block.dart';
import 'package:material_ui/material_ui.dart';

import '../support/pump_client_future.dart';
import 'acp_components_support.dart';

void main() {
  testWidgets(
    'Peer MCP fields, locations and rich content reach the conversation unchanged',
    (tester) async {
      const lua =
          'local pid = tools["exec"]({command="pwd"})\nreturn proc.wait(pid)\n';
      const result = '  {"stdout":"/workspace","code":0}\n';
      final harness = await AcpComponentHarness.create(
        entries: [
          AcpToolEntryChangeView(
            index: 0,
            call: AcpToolCallView(
              toolCallId: const AcpToolCallId('actual-host'),
              title: 'anywork_run_code',
              name: 'mcp_anywork_anywork_run_code',
              kind: AcpToolKindView.execute,
              status: AcpToolCallStatusView.completed,
              rawInput: AcpJsonObject({'input': const AcpJsonString(lua)}),
              rawOutput: const AcpJsonString(result),
              content: const [
                AcpToolContentView(
                  content: AcpTextContentView(text: 'ACP note'),
                ),
              ],
              locations: const [
                AcpToolCallLocationView(path: '/workspace/main.dart', line: 4),
              ],
            ),
          ),
        ],
      );
      addTearDown(() => harness.close(tester));
      await pumpClientUntil(
        tester,
        () => harness.owner.state.content.isNotEmpty,
        'Host tool projection',
      );
      final source =
          harness.owner.state.content.single as AcpConversationToolItem;
      expect(source.fields.name, 'mcp_anywork_anywork_run_code');
      final item = mapAcpTimelineItem(
        threadId: 'thread',
        index: 0,
        item: source,
        isLastAndRunning: false,
      ) as AcpTimelineToolCallItem;
      expect(item.tool.acpHostToolName, 'anywork_run_code');
      await tester.pumpWidget(
        acpTestApp(
          SingleChildScrollView(child: AcpTimelineEntryView(item: item)),
        ),
      );
      final luaBlock = find.byWidgetPredicate(
        (widget) =>
            widget is StudioCodeBlock &&
            widget.language == 'lua' &&
            widget.text == lua,
      );
      final toolHeader = find.descendant(
        of: find.byKey(ValueKey('timeline-tool-details:${item.tool.id}')),
        matching: find.text('运行代码'),
      );
      expect(find.text('运行代码'), findsOneWidget);
      expect(find.textContaining('已完成'), findsNothing);
      expect(luaBlock, findsNothing);
      expect(find.text(result), findsNothing);
      expect(toolHeader.hitTestable(), findsOneWidget);
      await tester.tap(toolHeader.hitTestable());
      await tester.pumpAndSettle();
      expect(find.byType(TimelineExpandableItem), findsNWidgets(2));
      expect(find.byType(TimelineToolDetailPanel), findsOneWidget);
      expect(luaBlock, findsNothing);
      expect(find.text(result), findsNothing);
      final location = find.text('/workspace/main.dart:4');
      final primary = find.textContaining('ACP note', findRichText: true);
      final raw = find.descendant(
        of: find.byKey(ValueKey('acp-tool-raw-payload:${item.tool.id}')),
        matching: find.text('原始参数与输出'),
      );
      expect(
        tester.getTopLeft(location).dy,
        lessThan(tester.getTopLeft(primary).dy),
      );
      expect(
        tester.getTopLeft(primary).dy,
        lessThan(tester.getTopLeft(raw).dy),
      );
      expect(raw.hitTestable(), findsOneWidget);
      await tester.tap(raw.hitTestable());
      await tester.pumpAndSettle();
      expect(luaBlock, findsOneWidget);
      expect(find.text('结果'), findsOneWidget);
      expect(find.text(result), findsOneWidget);
      expect(find.text('/workspace/main.dart:4'), findsOneWidget);
      expect(
        find.textContaining('ACP note', findRichText: true),
        findsOneWidget,
      );
      expect(find.textContaining('退出码'), findsNothing);
      await tester.ensureVisible(toolHeader);
      await tester.pumpAndSettle();
      expect(toolHeader.hitTestable(), findsOneWidget);
      await tester.tap(toolHeader.hitTestable());
      await tester.pumpAndSettle();
      expect(luaBlock, findsNothing);
      expect(find.text(result), findsNothing);
      expect(tester.takeException(), isNull);
    },
  );

  testWidgets('compaction errors use the shared expandable detail panel', (
    tester,
  ) async {
    final item = AcpTimelineItemPresentation.sessionUpdate(
      id: 'compaction-error',
      update: const AcpCompactionUpdatePresentation(
        status: AcpCompactionStatusKind.failed,
        errorMessage: 'context limit exceeded',
      ),
    );
    await tester.pumpWidget(acpTestApp(AcpTimelineEntryView(item: item)));
    expect(find.text('上下文压缩 · 失败'), findsOneWidget);
    expect(find.text('context limit exceeded'), findsNothing);
    await tester.tap(find.byType(TimelineActivityRow));
    await tester.pumpAndSettle();
    expect(find.byType(TimelineExpandableItem), findsOneWidget);
    expect(find.byType(TimelineToolDetailPanel), findsOneWidget);
    expect(find.text('context limit exceeded'), findsOneWidget);
  });

  testWidgets(
    'compaction summaries and notice severities render honestly without generic fallback',
    (tester) async {
      final compactionItem = AcpTimelineItemPresentation.sessionUpdate(
        id: 'compaction-summary',
        update: const AcpCompactionUpdatePresentation(
          status: AcpCompactionStatusKind.completed,
          summaryBlocks: [AcpTextBlockPresentation(text: '保留关键接口边界与重构决策。')],
        ),
      );
      await tester.pumpWidget(
        acpTestApp(AcpTimelineEntryView(item: compactionItem)),
      );
      expect(find.text('上下文压缩 · 已完成'), findsOneWidget);
      expect(find.text('保留关键接口边界与重构决策。'), findsNothing);
      await tester.tap(find.byType(TimelineActivityRow));
      await tester.pumpAndSettle();
      expect(find.text('保留关键接口边界与重构决策。'), findsOneWidget);

      final warningNotice = AcpTimelineItemPresentation.sessionUpdate(
        id: 'warn-notice',
        update: const AcpNoticeUpdatePresentation(
          severity: AcpNoticeSeverityKind.warning,
          title: '连接波动',
          description: '已自动恢复订阅',
        ),
      );
      await tester.pumpWidget(
        acpTestApp(AcpTimelineEntryView(item: warningNotice)),
      );
      expect(find.byIcon(Icons.warning_amber_rounded), findsOneWidget);
      expect(find.text('连接波动'), findsOneWidget);
      expect(find.text('已自动恢复订阅'), findsOneWidget);
    },
  );
}

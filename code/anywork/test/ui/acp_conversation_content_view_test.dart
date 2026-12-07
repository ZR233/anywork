import 'package:anywork/src/features/conversation/acp/state/acp_view_state.dart';
import 'package:anywork/src/features/conversation/acp/view_models/acp_content_view_model.dart';
import 'package:anywork/src/features/conversation/acp/views/acp_conversation_content_view.dart';
import 'package:anywork/src/features/conversation/timeline/tools/support/run_code_detail_body.dart';
import 'package:anywork/src/features/conversation/timeline/widgets/timeline_expandable_item.dart';
import 'package:anywork/src/features/conversation/timeline/widgets/timeline_activity_row.dart';
import 'package:anywork/src/features/conversation/timeline/tools/support/tool_detail_panel.dart';
import 'package:anywork_client/acp_sessions.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:gpt_markdown/custom_widgets/code_field.dart';
import 'package:material_ui/material_ui.dart';

import '../support/pump_client_future.dart';
import 'acp_components_support.dart';

void main() {
  testWidgets(
    'Client HostToolsUpdated identity reaches the actual conversation entry',
    (tester) async {
      final harness = await AcpComponentHarness.create();
      addTearDown(() => harness.close(tester));
      const lua =
          'local pid = tools["exec"]({command="pwd"})\nreturn proc.wait(pid)\n';
      harness.emit(
        AcpHostToolsUpdatedEventView([
          AcpToolCallView(
            toolCallId: const AcpToolCallId('actual-host'),
            title: 'anywork_run_code',
            name: 'anywork_run_code',
            kind: AcpToolKindView.execute,
            status: AcpToolCallStatusView.completed,
            rawInput: const AcpJsonString(lua),
            rawOutput: const AcpJsonString(
              '{"stdout":"/workspace\\n","code":0}',
            ),
            locations: const [
              AcpToolCallLocationView(path: '/workspace/main.dart', line: 4),
            ],
          ),
        ]),
      );
      await pumpClientUntil(
        tester,
        () => harness.owner.state.content.isNotEmpty,
        'Host tool projection',
      );
      final source =
          harness.owner.state.content.single as AcpConversationToolItem;
      expect(source.isHostExecution, isTrue);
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
      expect(find.byType(CodeField), findsNothing);
      await tester.tap(find.byType(TimelineActivityRow));
      await tester.pumpAndSettle();
      expect(find.byType(TimelineExpandableItem), findsOneWidget);
      expect(find.byType(TimelineToolDetailPanel), findsOneWidget);
      expect(find.byType(RunCodeDetailBody), findsOneWidget);
      expect(find.text('/workspace/main.dart:4'), findsOneWidget);
      final blocks = tester
          .widgetList<CodeField>(find.byType(CodeField))
          .toList();
      expect(blocks.map((b) => b.name), ['lua', 'json']);
      expect(blocks.first.codes, lua);
      expect(
        blocks.last.codes,
        '{\n  "stdout": "/workspace\\n",\n  "code": 0\n}',
      );
      await tester.tap(find.byType(TimelineActivityRow));
      await tester.pumpAndSettle();
      expect(find.byType(CodeField), findsNothing);
      expect(tester.takeException(), isNull);
    },
  );

  testWidgets('compaction errors use the shared expandable detail panel', (
    tester,
  ) async {
    final item = AcpTimelineItemPresentation.sessionUpdate(
      id: 'compaction-error',
      update: const AcpCompactionUpdatePresentation(
        statusLabel: 'failed',
        errorMessage: 'context limit exceeded',
        inProgress: false,
      ),
    );
    await tester.pumpWidget(acpTestApp(AcpTimelineEntryView(item: item)));
    expect(find.text('context limit exceeded'), findsNothing);
    await tester.tap(find.byType(TimelineActivityRow));
    await tester.pumpAndSettle();
    expect(find.byType(TimelineExpandableItem), findsOneWidget);
    expect(find.byType(TimelineToolDetailPanel), findsOneWidget);
    expect(find.text('context limit exceeded'), findsOneWidget);
  });
}

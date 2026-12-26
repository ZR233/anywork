import 'package:anywork/src/app/theme/material3_theme.dart';
import 'package:anywork/src/features/conversation/acp/state/acp_timeline_row.dart';
import 'package:anywork/src/features/conversation/acp/state/acp_view_state.dart';
import 'package:anywork/src/features/conversation/acp/views/acp_conversation_content_view.dart';
import 'package:anywork/src/features/conversation/acp/widgets/acp_timeline_process_group_view.dart';
import 'package:anywork/src/features/conversation/timeline/state/tool_presentation.dart';
import 'package:anywork/src/features/conversation/timeline/widgets/timeline_activity_row.dart';
import 'package:anywork/src/l10n/app_localizations.dart';
import 'package:flutter/widget_previews.dart';
import 'package:material_ui/material_ui.dart';

@Preview(name: 'ACP 工作活动 · 四阶段对照', group: 'ACP 过程', size: Size(760, 520))
Widget acpWorkActivityComparisonPreview() => _shell(
  LiveStatusMotionHost(
    child: AcpConversationContentView(
      threadId: 'preview:upload-retry',
      header: const AcpTimelineHeaderViewState(
        ready: true,
        hasConversationalContent: true,
        serviceName: '上传重试',
      ),
      showEmptySessionPrompt: false,
      rows: [
        AcpTimelineMessageRow(_thought('thinking', active: true)),
        _stage('running', [
          _tool(
            id: 'running:run-code',
            name: 'anywork_run_code',
            hostToolName: 'anywork_run_code',
            status: AcpToolStatusKind.inProgress,
            statusString: 'running',
            kind: 'execute',
            arguments: _source,
            program: (ownerObservation: true, source: _source),
          ),
        ]),
        _stage('waiting', [
          _tool(
            id: 'waiting:run-code',
            name: 'anywork_run_code',
            hostToolName: 'anywork_run_code',
            kind: 'execute',
            arguments: _source,
            program: (ownerObservation: true, source: _source),
            output: '重试请求已发出。',
          ),
          _tool(
            id: 'waiting:wait',
            name: 'anywork_wait',
            hostToolName: 'anywork_wait',
            status: AcpToolStatusKind.inProgress,
            statusString: 'running',
            arguments: '{"timeoutMs":30000}',
          ),
        ]),
        _stage('completed', [
          _tool(
            id: 'completed:mcp-title',
            name: 'MCP Tool anywork_run_code',
            titleToolName: 'anywork_run_code',
            kind: 'execute',
          ),
          _tool(
            id: 'completed:run-code',
            name: 'anywork_run_code',
            hostToolName: 'anywork_run_code',
            status: AcpToolStatusKind.failed,
            statusString: 'failed',
            kind: 'execute',
            arguments: _source,
            program: (ownerObservation: true, source: _source),
            output: '重试请求返回 503。',
          ),
          _tool(
            id: 'completed:task',
            name: 'anywork_task',
            hostToolName: 'anywork_task',
            arguments: '{"op":"list"}',
          ),
          _tool(
            id: 'completed:wait',
            name: 'anywork_wait',
            hostToolName: 'anywork_wait',
            arguments: '{"timeoutMs":30000}',
            output: '等待结束。',
          ),
        ]),
      ],
      itemBuilder: (context, row) => switch (row) {
        AcpTimelineMessageRow(:final item) => AcpTimelineEntryView(item: item),
        final AcpTimelineProcessRow process => AcpTimelineProcessGroupView(
          row: process,
          initiallyExpanded: process.id == 'preview:upload-retry:completed',
        ),
      },
    ),
  ),
);

const _source = 'return upload.retry()';

Widget _shell(Widget child) => MaterialApp(
  debugShowCheckedModeBanner: false,
  theme: pureStudioTheme(),
  locale: const Locale('zh'),
  localizationsDelegates: [
    AppLocalizations.delegate,
    ...GlobalMaterialLocalizations.delegates,
  ],
  supportedLocales: AppLocalizations.supportedLocales,
  home: Scaffold(body: child),
);

AcpTimelineProcessRow _stage(
  String stage,
  List<AcpTimelineToolCallItem> tools,
) => AcpTimelineProcessRow(
  id: 'preview:upload-retry:$stage',
  items: [_thought(stage), ...tools],
);

AcpTimelineThoughtItem _thought(String stage, {bool active = false}) =>
    AcpTimelineThoughtItem(
      id: 'preview:upload-retry:$stage:thought',
      summary: '我会先检查上传失败的请求，再验证重试流程。',
      active: active,
      blocks: const [AcpTextBlockPresentation(text: '检查请求记录，确认失败原因后再验证重试结果。')],
    );

AcpTimelineToolCallItem _tool({
  required String id,
  required String name,
  String? hostToolName,
  String? titleToolName,
  AcpToolStatusKind status = AcpToolStatusKind.completed,
  String statusString = 'succeeded',
  String kind = 'other',
  String arguments = '',
  String output = '',
  ({bool ownerObservation, String? source})? program,
}) => AcpTimelineToolCallItem(
  id: id,
  toolCallId: id,
  status: status,
  kindLabel: kind,
  tool: TimelineToolPresentation(
    id: id,
    toolCallId: id,
    name: name,
    statusString: statusString,
    presentationContract: 'acp.tool.$kind',
    acpHostToolName: hostToolName,
    acpTitleToolName: titleToolName,
    acpProgram: program,
    arguments: arguments,
    output: output,
  ),
);

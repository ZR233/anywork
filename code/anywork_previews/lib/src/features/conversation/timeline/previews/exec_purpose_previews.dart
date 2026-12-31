import 'package:anywork/src/app/theme/material3_theme.dart';
import 'package:anywork/src/features/conversation/acp/acp_views.dart';
import 'package:anywork/src/features/conversation/acp/view_models/acp_content_view_model.dart';
import 'package:anywork/src/features/conversation/timeline/state/tool_presentation.dart';
import 'package:anywork/src/features/conversation/timeline/widgets/completion_run_view.dart'
    show WorkDisplayLocation;
import 'package:anywork/src/features/conversation/timeline/widgets/timeline_activity_row.dart';
import 'package:anywork/src/l10n/app_localizations.dart';
import 'package:anywork_client/models.dart';
import 'package:anywork_client/acp_sessions.dart';
import 'package:flutter/widget_previews.dart';
import 'package:material_ui/material_ui.dart';

import 'timeline_preview_fixtures.dart';
import 'tool_detail_previews.dart';

// Synthetic Chinese product data rendered exclusively by production widgets.
// Search "EXEC-purpose" in the official Widget Previewer to find these scenes.
const _command =
    'cargo flutter test --no-pub test/ui/order_summary_test.dart --plain-name "订单汇总保留金额与状态"';
const _purpose = '验证订单汇总在窄窗口下的显示';

Widget _host(Widget child) => MaterialApp(
  debugShowCheckedModeBanner: false,
  theme: pureStudioTheme(locale: const Locale('zh')),
  locale: const Locale('zh'),
  localizationsDelegates: [
    AppLocalizations.delegate,
    ...GlobalMaterialLocalizations.delegates,
  ],
  supportedLocales: AppLocalizations.supportedLocales,
  builder: (context, child) =>
      ListTileTheme(data: Theme.of(context).listTileTheme, child: child!),
  home: Scaffold(
    body: LiveStatusMotionHost(
      child: SingleChildScrollView(
        padding: const EdgeInsets.all(20),
        child: child,
      ),
    ),
  ),
);

TimelineToolPresentation _nativeExec({
  String id = 'order-summary-check',
  String? purpose = _purpose,
  String domain = 'workspace',
  String status = 'succeeded',
}) => TimelineToolPresentation(
  id: id,
  toolCallId: 'call-$id',
  name: 'exec',
  presentationContract: purpose == null ? 'builtin.exec@2' : 'builtin.exec@3',
  statusString: status,
  arguments: '',
  output: '',
  exitCode: status == 'running'
      ? null
      : status == 'failed'
      ? 1
      : 0,
  execution: ToolExecutionMetadata(domain: domain),
  payload: {
    'command': _command,
    'purpose': ?purpose,
    'cwd': '/workspace/星河工作台',
    'domain': domain,
    if (status != 'running') 'exitCode': status == 'failed' ? 1 : 0,
    if (status != 'running') 'durationMs': 2480,
    'captureStatus': 'complete',
    'archiveStatus': 'retained',
    'stdoutRef': TimelinePreviewFixtures.resource(
      '$id-stdout',
      status == 'running'
          ? '正在检查订单汇总布局…'
          : status == 'failed'
          ? '00:02 +7 -1: 订单汇总保留金额与状态\n预期金额与状态均可见，实际状态被挤出视口。'
          : '00:02 +8: All tests passed!\n订单金额、支付状态与操作按钮均保持可见。',
    ),
    'stderrRef': TimelinePreviewFixtures.resource('$id-stderr', ''),
  },
);

Widget _nativeScene({bool expanded = false}) => _host(
  Column(
    crossAxisAlignment: CrossAxisAlignment.stretch,
    children: [
      toolDetailPreviewItem(_nativeExec(), expanded: expanded),
      toolDetailPreviewItem(
        _nativeExec(
          id: 'failed-order-check',
          purpose: '检查小字号下的订单状态',
          status: 'failed',
        ),
        expanded: false,
      ),
      toolDetailPreviewItem(
        _nativeExec(
          id: 'host-order-check',
          purpose: '在主机检查订单汇总布局',
          domain: 'host',
          status: 'running',
        ),
        expanded: false,
      ),
      toolDetailPreviewItem(
        _nativeExec(id: 'legacy-order-check', purpose: null),
        expanded: false,
      ),
    ],
  ),
);

@Preview(
  name: 'EXEC-purpose-native · 普通会话 · 目的与失败状态',
  group: 'EXEC-purpose · 命令目的',
  size: Size(820, 420),
)
Widget execPurposeNativePreview() => _nativeScene();

@Preview(
  name: 'EXEC-purpose-native-expanded · 普通会话 · 完整命令',
  group: 'EXEC-purpose · 命令目的',
  size: Size(820, 820),
)
Widget execPurposeNativeExpandedPreview() => _nativeScene(expanded: true);

@Preview(
  name: 'EXEC-purpose-native-narrow · 普通会话 · 窄窗',
  group: 'EXEC-purpose · 命令目的',
  size: Size(360, 520),
)
Widget execPurposeNativeNarrowPreview() => _nativeScene();

AcpTimelineToolCallItem _acpTool({
  required String id,
  required String name,
  required String title,
  required AcpToolKindView kind,
  required AcpJsonObject input,
  AcpToolCallStatusView status = AcpToolCallStatusView.completed,
  String? output,
  List<AcpToolCallLocationView> locations = const [],
}) => AcpTimelineToolCallItem(
  id: id,
  toolCallId: id,
  kindLabel: kind.name,
  rawName: name,
  status: mapAcpToolStatus(status),
  locations: [
    for (final location in locations)
      '${location.path}${location.line == null ? '' : ':${location.line}'}',
  ],
  tool: mapAcpToolPresentation(
    AcpToolCallId(id),
    AcpToolCallUpdateFieldsView(
      name: name,
      title: title,
      kind: kind,
      status: status,
      rawInput: input,
      rawOutput: output == null ? null : AcpJsonString(output),
      locations: locations,
    ),
  ),
);

AcpTimelineProcessRow _acpRow() => AcpTimelineProcessRow(
  id: 'acp-order-summary-work',
  items: [
    _acpTool(
      id: 'acp-read-order-summary',
      name: 'read_file',
      title: '读取订单汇总组件',
      kind: AcpToolKindView.read,
      input: AcpJsonObject({
        'path': const AcpJsonString('lib/features/orders/order_summary.dart'),
      }),
      output: 'class OrderSummary extends StatelessWidget { … }',
      locations: const [
        AcpToolCallLocationView(
          path: 'lib/features/orders/order_summary.dart',
          line: 42,
        ),
      ],
    ),
    _acpTool(
      id: 'acp-host-mcp-exec-order-summary',
      name: 'mcp__anywork__anywork_exec',
      title: 'Run mcp__anywork__anywork_exec',
      kind: AcpToolKindView.execute,
      input: AcpJsonObject({
        'command': const AcpJsonString(_command),
        'purpose': const AcpJsonString(_purpose),
        'cwd': const AcpJsonString('/workspace/星河工作台'),
        'domain': const AcpJsonString('workspace'),
      }),
      output: '00:02 +8: All tests passed!\n订单金额与状态均保持可见。',
    ),
    _acpTool(
      id: 'acp-host-mcp-exec-browser',
      name: 'mcp__anywork__anywork_exec',
      title: 'Run mcp__anywork__anywork_exec',
      kind: AcpToolKindView.execute,
      status: AcpToolCallStatusView.inProgress,
      input: AcpJsonObject({
        'command': const AcpJsonString('chromium --version'),
        'purpose': const AcpJsonString('确认截图浏览器版本'),
        'domain': const AcpJsonString('workspace'),
      }),
    ),
  ],
);

@Preview(
  name: 'EXEC-purpose-acp · ACP Host MCP · 带目的的 exec',
  group: 'EXEC-purpose · 命令目的',
  size: Size(820, 520),
)
Widget execPurposeAcpPreview() => _host(
  AcpTimelineProcessGroupView(
    row: _acpRow(),
    location: WorkDisplayLocation.history,
    initiallyExpanded: true,
  ),
);

@Preview(
  name: 'EXEC-purpose-acp-narrow · ACP Host MCP · 窄窗',
  group: 'EXEC-purpose · 命令目的',
  size: Size(360, 620),
)
Widget execPurposeAcpNarrowPreview() => _host(
  AcpTimelineProcessGroupView(
    row: _acpRow(),
    location: WorkDisplayLocation.history,
    initiallyExpanded: true,
  ),
);

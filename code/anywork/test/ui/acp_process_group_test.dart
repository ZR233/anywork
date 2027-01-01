import 'package:anywork/src/features/conversation/timeline/widgets/timeline_expanded_items.dart';
import 'package:anywork/src/features/conversation/timeline/widgets/timeline_expandable_item.dart';
import 'package:anywork/src/app/theme/material3_theme.dart';
import 'package:anywork/src/features/conversation/acp/acp_views.dart';
import 'package:anywork/src/features/conversation/acp/connectors/acp_timeline_connector.dart';
import 'package:anywork/src/features/conversation/acp/view_models/acp_content_view_model.dart';
import 'package:anywork/src/features/conversation/acp/view_models/acp_timeline_view_model.dart';
import 'package:anywork/src/features/conversation/timeline/state/patch_presentation.dart';
import 'package:anywork/src/features/conversation/timeline/state/tool_presentation.dart';
import 'package:anywork/src/features/conversation/timeline/tools/tool_item_view.dart';
import 'package:anywork/src/features/conversation/timeline/widgets/completion_run_view.dart'
    show WorkDisplayLocation;
import 'package:anywork/src/features/conversation/timeline/widgets/timeline_activity_row.dart';
import 'package:anywork/src/features/conversation/timeline/widgets/timeline_patch_diff_view.dart';
import 'package:anywork/src/features/conversation/timeline/widgets/timeline_reasoning_view.dart';
import 'package:anywork/src/features/conversation/timeline/widgets/timeline_work_group_shell.dart';
import 'package:anywork/src/l10n/app_localizations.dart';
import 'package:anywork/src/shared/latest_scroll.dart';
import 'package:anywork/src/shared/studio_chrome.dart';
import 'package:anywork/src/shared/markdown/studio_markdown_code_block.dart';
import 'package:anywork/src/shared/studio_driver_keys.dart';
import 'package:anywork_client/acp_sessions.dart';
import 'package:flutter/rendering.dart';
import 'package:anywork_previews/src/features/conversation/acp/previews/acp_process_group_previews.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:gpt_markdown/custom_widgets/code_field.dart';
import 'package:material_ui/material_ui.dart';

import 'acp_components_support.dart';
import '../support/acp_host_tool_fixture.dart';
import '../support/pump_client_future.dart';

Finder get _reading => find.descendant(
  of: find.byType(AcpConversationContentView),
  matching: find.byWidgetPredicate(
    (widget) => widget is CustomScrollView && widget.reverse,
    description: 'ACP reversed conversation viewport',
  ),
);

ScrollPosition _readingPosition(WidgetTester tester) =>
    tester.widget<CustomScrollView>(_reading).controller!.position;

Widget _app(Widget child) => MaterialApp(
  theme: pureStudioTheme(),
  locale: const Locale('zh'),
  localizationsDelegates: [
    AppLocalizations.delegate,
    ...GlobalMaterialLocalizations.delegates,
  ],
  supportedLocales: AppLocalizations.supportedLocales,
  home: Scaffold(body: SingleChildScrollView(child: child)),
);

AcpTimelineToolCallItem _tool({
  bool patch = false,
  String? kindLabel,
  String arguments = '完整参数不可隐藏',
  String output = '完整输出',
  String name = '更新文件',
  String? acpProgramSource,
}) => AcpTimelineToolCallItem(
  id: 'tool',
  toolCallId: 'call',
  status: AcpToolStatusKind.completed,
  kindLabel: kindLabel,
  tool: TimelineToolPresentation(
    id: 'tool',
    toolCallId: 'call',
    name: name,
    presentationContract: kindLabel == null
        ? 'acp.tool'
        : 'acp.tool.$kindLabel',
    acpHostToolName: name == 'run_code' ? 'anywork_run_code' : null,
    statusString: 'succeeded',
    arguments: arguments,
    output: output,
    acpProgramSource: acpProgramSource,
  ),
  diffs: patch
      ? [
          const TimelinePatchDocument(
            files: [
              TimelinePatchFile(
                op: TimelinePatchFileOp.add,
                path: 'sample.txt',
                chunks: [
                  TimelinePatchChunk(
                    context: null,
                    lines: [
                      TimelinePatchLine(
                        kind: TimelinePatchLineKind.addition,
                        text: 'new',
                      ),
                    ],
                  ),
                ],
              ),
            ],
          ),
        ]
      : const [],
);

AcpToolEntryChangeView _reportedTool(
  int index,
  String id, {
  String? title,
  String? name,
  AcpToolCallStatusView status = AcpToolCallStatusView.completed,
  String? output,
  AcpJsonValue? input,
}) => AcpToolEntryChangeView(
  index: index,
  call: AcpToolCallView(
    toolCallId: AcpToolCallId(id),
    kind: AcpToolKindView.execute,
    status: status,
    title: title ?? name ?? id,
    name: name,
    rawInput: input,
    rawOutput: output == null ? null : AcpJsonString(output),
  ),
);

void main() {
  testWidgets('ACP 工具结束到下一步到达的空档不缩小实时行或插入第二行', (tester) async {
    final harness = await AcpComponentHarness.create();
    addTearDown(() => harness.close(tester));
    await tester.pumpWidget(
      harness.scope(
        const LatestScrollScope(
          child: AcpTimelineConnector(threadId: 'thread'),
        ),
      ),
    );
    await tester.pumpAndSettle();
    harness.entry(acpTextEntry(0, '核对样例', kind: AcpEntryKindView.user));
    harness.emit(
      AcpActivityUpdatedEventView((
        kind: AcpSessionActivityKind.running,
        promptRun: AcpRunIdView(
          instance: harness.owner.state.target!.instance,
          sequence: BigInt.one,
        ),
        parkedRun: null,
        detail: null,
      )),
    );
    final active = find.byWidgetPredicate(
      (w) => w is TimelineActivityRow && w.active,
    );
    await pumpClientUntil(tester, () => active.evaluate().isNotEmpty, '等待响应');
    final waiting = tester.getRect(active);
    final readingAction = find.byType(ReturnToLatestButton);
    expect(readingAction, findsOneWidget);
    expect(
      tester.getBottomLeft(readingAction).dy,
      lessThanOrEqualTo(tester.getTopLeft(find.byType(AcpLiveActivityBar)).dy),
      reason: '回到最新属于阅读区，不能隔开实时栏与输入框',
    );
    harness.entry(
      _reportedTool(
        1,
        'read',
        name: 'read',
        status: AcpToolCallStatusView.inProgress,
      ),
    );
    await pumpClientUntil(
      tester,
      () => harness.owner.state.content.last is AcpConversationToolItem,
      '工具开始',
    );
    await tester.pump();
    await tester.pump(const Duration(milliseconds: 400));
    final executing = tester.getRect(active);
    harness.entry(_reportedTool(1, 'read', name: 'read'));
    await pumpClientUntil(
      tester,
      () =>
          (harness.owner.state.content.last as AcpConversationToolItem)
              .fields
              .status ==
          AcpToolCallStatusView.completed,
      '工具结束，运行尚未结束',
    );
    await tester.pump();
    await tester.pump(const Duration(milliseconds: 400));
    expect(tester.getRect(active), executing, reason: '工具间隙必须保留原位顶行');
    expect(waiting, executing);
    expect(find.byType(TimelineActivityRow), findsOneWidget);
    expect(tester.widget<TimelineActivityRow>(active).header, isTrue);
  });

  testWidgets('边界交接：尾组只入历史一次并保留展开选择', (tester) async {
    final harness = await AcpComponentHarness.create();
    addTearDown(() => harness.close(tester));
    await tester.pumpWidget(
      harness.scope(const AcpTimelineConnector(threadId: 'thread')),
    );
    await tester.pumpAndSettle();
    harness.entry(acpTextEntry(0, '问题', kind: AcpEntryKindView.user));
    harness.emit(_running(harness));
    await pumpClientUntil(
      tester,
      () =>
          find.byKey(const ValueKey('acp-live-waiting')).evaluate().isNotEmpty,
      '等待实时栏',
    );
    harness.entry(
      _reportedTool(
        1,
        'read',
        name: 'read',
        status: AcpToolCallStatusView.inProgress,
      ),
    );
    await pumpClientUntil(
      tester,
      () => harness.owner.state.content.length == 2,
      '尾组进入实时栏',
    );
    await tester.pump();
    final liveHeader = find.descendant(
      of: find.byType(AcpLiveActivityBar),
      matching: find.byType(TimelineActivityRow),
    );
    expect(liveHeader, findsOneWidget);
    await tester.tap(liveHeader);
    await tester.pump(const Duration(milliseconds: 300));
    expect(find.byType(TimelineToolItemView), findsOneWidget);

    harness.entry(acpTextEntry(2, '可见回答'));
    await pumpClientUntil(
      tester,
      () => harness.owner.state.content.length == 3,
      '可见回答到达',
    );
    await tester.pump();
    await tester.pump(const Duration(milliseconds: 300));

    expect(
      find.descendant(
        of: find.byType(AcpLiveActivityBar),
        matching: find.byType(AcpTimelineProcessGroupView),
      ),
      findsNothing,
      reason: '边界之后过程组不再留在实时栏',
    );
    expect(find.byType(AcpTimelineProcessGroupView), findsOneWidget);
    expect(
      find.byType(TimelineToolItemView),
      findsOneWidget,
      reason: '展开选择随稳定组身份保留',
    );
    final rows = tester
        .widget<AcpConversationContentView>(
          find.byType(AcpConversationContentView),
        )
        .rows;
    expect(rows.whereType<AcpTimelineProcessRow>(), hasLength(1));
    expect(
      rows.map((row) => row.id).toSet(),
      hasLength(rows.length),
      reason: '同一内容只出现一处',
    );
  });

  testWidgets('冷回放的历史过程组显示工作记录', (tester) async {
    final harness = await AcpComponentHarness.create(
      entries: [_reportedTool(0, 'replay', name: 'read')],
    );
    addTearDown(() => harness.close(tester));
    await tester.pumpWidget(
      harness.scope(const AcpTimelineConnector(threadId: 'thread')),
    );
    await tester.pumpAndSettle();
    expect(find.text('工作记录'), findsOneWidget, reason: '没有本次展示观察到的起止就不伪造耗时');
  });

  testWidgets('本次展示观察到的工作段封存后显示工作时长', (tester) async {
    final harness = await AcpComponentHarness.create();
    addTearDown(() => harness.close(tester));
    await tester.pumpWidget(
      harness.scope(const AcpTimelineConnector(threadId: 'thread')),
    );
    await tester.pumpAndSettle();
    harness.emit(_running(harness));
    harness.entry(
      _reportedTool(
        0,
        'read',
        name: 'read',
        status: AcpToolCallStatusView.inProgress,
      ),
    );
    await pumpClientUntil(
      tester,
      () => find
          .descendant(
            of: find.byType(AcpLiveActivityBar),
            matching: find.byType(AcpTimelineProcessGroupView),
          )
          .evaluate()
          .isNotEmpty,
      '尾组进入实时栏',
    );
    harness.emit(
      const AcpActivityUpdatedEventView((
        kind: AcpSessionActivityKind.completed,
        promptRun: null,
        parkedRun: null,
        detail: null,
      )),
    );
    await pumpClientUntil(
      tester,
      () =>
          harness.owner.state.activity.kind == AcpSessionActivityKind.completed,
      '轮次结束',
    );
    await tester.pump();
    expect(find.byType(AcpLiveActivityBar), findsNothing);
    expect(find.textContaining('工作了'), findsOneWidget);
  });

  testWidgets('待决交互让位不吞掉工作组，恢复沿用计时，停泊时可回看原工作', (tester) async {
    final harness = await AcpComponentHarness.create();
    addTearDown(() => harness.close(tester));
    await tester.pumpWidget(
      harness.scope(const AcpTimelineConnector(threadId: 'thread')),
    );
    await tester.pumpAndSettle();
    final running = _running(harness);
    final run = running.activity.promptRun;
    harness.emit(running);
    harness.entry(_reportedTool(0, 'read', name: 'read'));
    final group = find.byType(AcpTimelineProcessGroupView);
    await pumpClientUntil(tester, () => group.evaluate().isNotEmpty, '工作组出现');
    AcpTimelineProcessGroupView current() => tester.widget(group);
    final start = current().timing.startedAtMillis;
    expect(start, isNotNull);
    expect(current().location, WorkDisplayLocation.live);
    for (final kind in [
      AcpSessionActivityKind.waitingInteraction,
      AcpSessionActivityKind.running,
      AcpSessionActivityKind.parked,
    ]) {
      final parked = kind == AcpSessionActivityKind.parked;
      harness.emit(
        AcpActivityUpdatedEventView((
          kind: kind,
          promptRun: parked ? null : run,
          parkedRun: parked ? run : null,
          detail: null,
        )),
      );
      await pumpClientUntil(
        tester,
        () => harness.owner.state.activity.kind == kind,
        kind.name,
      );
      await tester.pump();
      expect(group, findsOneWidget, reason: kind.name);
      final live = kind == AcpSessionActivityKind.running;
      expect(
        find.byType(AcpLiveActivityBar),
        live ? findsOneWidget : findsNothing,
      );
      expect(
        current().location,
        live ? WorkDisplayLocation.live : WorkDisplayLocation.history,
      );
      expect(current().timing.startedAtMillis, isNotNull);
      expect(current().timing.finishedAtMillis, parked ? isNotNull : isNull);
    }
  });

  testWidgets('停止封存已收内容，恢复运行后旧组不再激活', (tester) async {
    final harness = await AcpComponentHarness.create();
    addTearDown(() => harness.close(tester));
    await tester.pumpWidget(
      harness.scope(const AcpTimelineConnector(threadId: 'thread')),
    );
    await tester.pumpAndSettle();
    harness.emit(_running(harness));
    harness.entry(
      _reportedTool(
        0,
        'read',
        name: 'read',
        status: AcpToolCallStatusView.inProgress,
      ),
    );
    await pumpClientUntil(
      tester,
      () => find
          .descendant(
            of: find.byType(AcpLiveActivityBar),
            matching: find.byType(AcpTimelineProcessGroupView),
          )
          .evaluate()
          .isNotEmpty,
      '尾组进入实时栏',
    );
    harness.emit(
      AcpActivityUpdatedEventView((
        kind: AcpSessionActivityKind.stopping,
        promptRun: AcpRunIdView(
          instance: harness.owner.state.target!.instance,
          sequence: BigInt.one,
        ),
        parkedRun: null,
        detail: null,
      )),
    );
    await pumpClientUntil(
      tester,
      () =>
          harness.owner.state.activity.kind == AcpSessionActivityKind.stopping,
      '停止中',
    );
    await tester.pump();
    expect(find.byType(AcpLiveActivityBar), findsNothing);
    expect(
      find.byType(AcpTimelineProcessGroupView),
      findsOneWidget,
      reason: '停止保留已收可读内容',
    );
    expect(find.textContaining('工作了'), findsOneWidget);

    harness.emit(_running(harness));
    await pumpClientUntil(
      tester,
      () => harness.owner.state.activity.kind == AcpSessionActivityKind.running,
      '恢复运行',
    );
    await tester.pump();
    expect(
      find.descendant(
        of: find.byType(AcpLiveActivityBar),
        matching: find.byType(AcpTimelineProcessGroupView),
      ),
      findsNothing,
      reason: '已封存的组不因新运行重新激活',
    );
    expect(find.byKey(const ValueKey('acp-live-waiting')), findsOneWidget);
    expect(find.byType(AcpTimelineProcessGroupView), findsOneWidget);
  });

  testWidgets('工作转流式正文：过程组收尾显示工作时长，正文只出现一次', (tester) async {
    final harness = await AcpComponentHarness.create();
    addTearDown(() => harness.close(tester));
    await tester.pumpWidget(
      harness.scope(const AcpTimelineConnector(threadId: 'thread')),
    );
    await tester.pumpAndSettle();
    harness.emit(_running(harness));
    harness.entry(
      _reportedTool(
        0,
        'read',
        name: 'read',
        status: AcpToolCallStatusView.inProgress,
      ),
    );
    await pumpClientUntil(
      tester,
      () => find
          .descendant(
            of: find.byType(AcpLiveActivityBar),
            matching: find.byType(AcpTimelineProcessGroupView),
          )
          .evaluate()
          .isNotEmpty,
      '尾组进入实时栏',
    );
    harness.entry(acpTextEntry(1, '流式正文'));
    await pumpClientUntil(
      tester,
      () => harness.owner.state.content.length == 2,
      '流式正文到达',
    );
    await tester.pump();
    await tester.pump(const Duration(milliseconds: 300));
    expect(find.text('流式正文'), findsOneWidget, reason: '正文只出现一次');
    expect(find.byType(AcpTimelineProcessGroupView), findsOneWidget);
    expect(
      find.textContaining('工作了'),
      findsOneWidget,
      reason: '工具到正文的转换必须先给过程组收尾',
    );

    harness.emit(
      const AcpActivityUpdatedEventView((
        kind: AcpSessionActivityKind.completed,
        promptRun: null,
        parkedRun: null,
        detail: null,
      )),
    );
    await pumpClientUntil(
      tester,
      () =>
          harness.owner.state.activity.kind == AcpSessionActivityKind.completed,
      '轮次结束',
    );
    await tester.pump();
    expect(find.byType(AcpLiveActivityBar), findsNothing);
    expect(find.text('流式正文'), findsOneWidget);
    expect(find.textContaining('工作了'), findsOneWidget);
  });

  testWidgets('首帧已有的尾部工具与无完成时间的历史回答不被新运行拖出历史', (tester) async {
    final harness = await AcpComponentHarness.create(
      entries: [
        _reportedTool(0, 'old', name: 'read'),
        acpTextEntry(1, '历史回答'),
      ],
    );
    addTearDown(() => harness.close(tester));
    await tester.pumpWidget(
      harness.scope(const AcpTimelineConnector(threadId: 'thread')),
    );
    await tester.pumpAndSettle();
    harness.emit(_running(harness));
    await pumpClientUntil(
      tester,
      () =>
          find.byKey(const ValueKey('acp-live-waiting')).evaluate().isNotEmpty,
      '等待实时栏',
    );
    expect(
      find.descendant(
        of: find.byType(AcpLiveActivityBar),
        matching: find.byType(AcpTimelineProcessGroupView),
      ),
      findsNothing,
      reason: '首帧已有的旧尾部不冒充当前',
    );
    expect(find.byType(AcpTimelineProcessGroupView), findsOneWidget);
    expect(find.text('历史回答'), findsOneWidget);
    expect(find.text('工作记录'), findsOneWidget, reason: '没有观察到起点就不报耗时');
  });

  testWidgets('切换会话后旧实时栏不残留，回到原会话仍只有一个实时位置', (tester) async {
    final harness = await AcpComponentHarness.create();
    addTearDown(() => harness.close(tester));
    await pumpClientFuture(tester, harness.openSecondConversation(), '打开第二个会话');
    final thread = ValueNotifier('thread');
    addTearDown(thread.dispose);
    await tester.pumpWidget(
      harness.scope(
        ValueListenableBuilder(
          valueListenable: thread,
          builder: (context, threadId, _) =>
              AcpTimelineConnector(threadId: threadId),
        ),
      ),
    );
    await tester.pumpAndSettle();
    harness.emit(_running(harness));
    harness.entry(
      _reportedTool(
        0,
        'read',
        name: 'read',
        status: AcpToolCallStatusView.inProgress,
      ),
    );
    await pumpClientUntil(
      tester,
      () => find.byType(AcpLiveActivityBar).evaluate().isNotEmpty,
      '旧会话实时栏',
    );

    thread.value = 'second';
    await tester.pump();
    await tester.pump(const Duration(milliseconds: 300));
    expect(find.byType(AcpLiveActivityBar), findsNothing);
    expect(find.byType(AcpTimelineProcessGroupView), findsNothing);

    thread.value = 'thread';
    await tester.pump();
    await tester.pump(const Duration(milliseconds: 300));
    expect(find.byType(AcpLiveActivityBar), findsOneWidget);
    expect(find.byType(AcpTimelineProcessGroupView), findsOneWidget);
  });

  testWidgets('窄窗实时栏只有一个实时位置且不溢出', (tester) async {
    tester.view.physicalSize = const Size(340, 740);
    tester.view.devicePixelRatio = 1;
    addTearDown(tester.view.resetPhysicalSize);
    addTearDown(tester.view.resetDevicePixelRatio);
    final harness = await AcpComponentHarness.create();
    addTearDown(() => harness.close(tester));
    await tester.pumpWidget(
      harness.scope(const AcpTimelineConnector(threadId: 'thread')),
    );
    await tester.pumpAndSettle();
    harness.emit(_running(harness));
    harness.entry(
      _reportedTool(
        0,
        'read',
        name: 'read',
        status: AcpToolCallStatusView.inProgress,
      ),
    );
    await pumpClientUntil(
      tester,
      () => find.byType(AcpLiveActivityBar).evaluate().isNotEmpty,
      '窄窗实时栏',
    );
    await tester.pump();
    expect(find.byType(TimelineActivityRow), findsOneWidget);
    expect(tester.takeException(), isNull);
  });

  testWidgets('回放混合工具按真实分类计数，精确标题只改显示', (tester) async {
    final harness = await AcpComponentHarness.create(
      entries: [
        acpTextEntry(0, '\n  ', kind: AcpEntryKindView.thought),
        _reportedTool(1, 'title-1', title: 'MCP Tool anywork_run_code'),
        _reportedTool(2, 'title-2', title: 'MCP Tool anywork_run_code'),
        _reportedTool(
          3,
          'program-error',
          name: 'mcp_anywork_0127d502_anywork_run_code',
          status: AcpToolCallStatusView.failed,
          output: '原始程序错误',
        ),
        _reportedTool(4, 'title-wait', title: 'MCP Tool anywork_wait'),
        _reportedTool(5, 'command', name: 'anywork__anywork_exec_command'),
        _reportedTool(6, 'task', name: 'mcp_anywork_anywork_task'),
        _reportedTool(7, 'wait', name: 'mcp_anywork_anywork_wait'),
        _reportedTool(
          8,
          'wrapped-command',
          name: 'call_mcp_tool',
          title: 'MCP Tool anywork_exec_command',
          input: AcpJsonObject({
            'ServerName': const AcpJsonString('anywork'),
            'ToolName': const AcpJsonString('anywork_exec_command'),
            'Arguments': AcpJsonObject({
              'purpose': const AcpJsonString('包装内目的'),
              'command': const AcpJsonString('echo wrapped'),
            }),
          }),
        ),
        _reportedTool(
          9,
          'wrapped-wait',
          name: 'call_mcp_tool',
          title: 'MCP Tool anywork_wait',
          input: AcpJsonObject({
            'ServerName': const AcpJsonString('anywork'),
            'ToolName': const AcpJsonString('anywork_wait'),
            'Arguments': AcpJsonObject({}),
          }),
        ),
      ],
    );
    addTearDown(() => harness.close(tester));
    await tester.pumpWidget(
      harness.scope(const AcpTimelineConnector(threadId: 'thread')),
    );
    await tester.pumpAndSettle();
    expect(find.text('工作记录'), findsOneWidget);
    expect(find.text('1 项失败'), findsOneWidget);
    await tester.tap(find.byType(TimelineActivityRow).first);
    await tester.pumpAndSettle();
    expect(find.byType(TimelineReasoningView), findsNothing);
    expect(find.text('运行代码'), findsNWidgets(3));
    expect(find.text('等待任务'), findsNWidgets(3));
    expect(find.text('管理任务'), findsOneWidget);
    expect(find.text('执行命令'), findsOneWidget);
    expect(find.textContaining('包装内目的'), findsOneWidget);
    expect(find.text('失败'), findsNothing);
    expect(find.byIcon(Icons.error_outline), findsNothing);
    final semantics = tester.ensureSemantics();
    try {
      await tester.pump();
      expect(
        find.bySemanticsLabel(RegExp(r'运行代码.*已失败', dotAll: true)),
        findsOneWidget,
      );
    } finally {
      semantics.dispose();
    }
    final children = tester.widgetList<TimelineToolItemView>(
      find.byType(TimelineToolItemView),
    );
    expect(children.map((view) => view.item.toolCallId), [
      'title-1',
      'title-2',
      'program-error',
      'title-wait',
      'command',
      'task',
      'wait',
      'wrapped-command',
      'wrapped-wait',
    ]);
    for (final title in children.where(
      (view) => view.item.toolCallId.startsWith('title-'),
    )) {
      expect(title.item.acpHostToolName, isNull);
      expect(title.item.acpProgramSource, isNull);
    }
    final failed = find.byKey(const ValueKey(('acp-tool', 'program-error')));
    await tester.tap(find.descendant(of: failed, matching: find.text('运行代码')));
    await tester.pumpAndSettle();
    expect(find.text('原始程序错误'), findsOneWidget);
  });

  testWidgets('窄窗独立思考、工具执行和等待使用相同实际顶行几何', (tester) async {
    final harness = await AcpComponentHarness.create(
      entries: [
        acpTextEntry(
          0,
          '正在检查依赖和项目设置，确认此前的修改不会影响现有工作，'
          '再逐个核对可见状态和文件的完整路径。',
          kind: AcpEntryKindView.thought,
        ),
      ],
    );
    addTearDown(() => harness.close(tester));
    await pumpClientUntil(tester, () {
      final state = harness.owner.state;
      final entry = state.content.singleOrNull;
      return state.ready &&
          entry is AcpConversationMessageItem &&
          entry.parts.singleOrNull?.kind == AcpEntryKindView.thought;
    }, 'the owner publishes the initial thought entry');

    Future<String> pump() async {
      final rows = mapAcpTimelineRows(
        threadId: 'thread',
        content: harness.owner.state.content,
        running: true,
      );
      expect(rows, hasLength(1), reason: '这段活动保持同一个时间线位置');
      final row = rows.single as AcpTimelineProcessRow;
      await tester.pumpWidget(
        acpTestApp(
          Align(
            alignment: Alignment.topLeft,
            child: SizedBox(
              width: 248,
              child: AcpTimelineProcessGroupView(
                row: row,
                location: WorkDisplayLocation.live,
              ),
            ),
          ),
        ),
      );
      await tester.pump();
      return row.id;
    }

    ({double height, double x, double baseline, Rect slot, double font})
    measure() {
      final rowFinder = find.byType(TimelineActivityRow);
      final row = tester.widget<TimelineActivityRow>(rowFinder);
      expect(row.header, isTrue);
      final label = find.descendant(
        of: rowFinder,
        matching: find.text(row.label),
      );
      final paragraph = tester.renderObject<RenderParagraph>(label);
      final rowRect = tester.getRect(rowFinder);
      final indicator = find.descendant(
        of: rowFinder,
        matching: find.byType(TimelineActivityIndicator),
      );
      // The nearest sized ancestor owns the slot, not the animated glyph.
      final leading = find
          .ancestor(of: indicator, matching: find.byType(SizedBox))
          .first;
      final slot = tester.getRect(leading).shift(-rowRect.topLeft);
      final font = paragraph.text.style?.fontSize;
      // Outside parent layout, calculate the baseline at the rendered width.
      final baseline = paragraph.getDryBaseline(
        paragraph.constraints,
        TextBaseline.alphabetic,
      );
      expect(slot.isEmpty, isFalse);
      expect(font, isNotNull);
      return (
        height: rowRect.height,
        x: tester.getTopLeft(label).dx,
        baseline: tester.getTopLeft(label).dy - rowRect.top + baseline!,
        slot: slot,
        font: font!,
      );
    }

    final id = await pump();
    expect(
      find.byType(TimelineWorkGroupShell),
      findsOneWidget,
      reason: '单段思考也是一个可展开工作组',
    );
    final thought = measure();
    final thoughtLabel = tester
        .widget<TimelineActivityRow>(find.byType(TimelineActivityRow))
        .label;
    expect(
      tester
          .renderObject<RenderParagraph>(find.text(thoughtLabel))
          .didExceedMaxLines,
      isTrue,
    );

    harness.entry(
      _reportedTool(
        1,
        'program',
        name: 'anywork_anywork_run_code',
        status: AcpToolCallStatusView.inProgress,
      ),
    );
    await pumpClientUntil(tester, () {
      final content = harness.owner.state.content;
      final entry = content.lastOrNull;
      return content.length == 2 &&
          entry is AcpConversationToolItem &&
          entry.toolCallId.value == 'program' &&
          entry.fields.status == AcpToolCallStatusView.inProgress;
    }, 'the owner publishes the running program after the thought');
    expect(await pump(), id);
    expect(find.text('运行代码'), findsOneWidget);
    expect(measure(), thought);

    harness.entry(
      _reportedTool(1, 'program', name: 'anywork_anywork_run_code'),
    );
    harness.entry(
      _reportedTool(
        2,
        'wait',
        name: 'anywork_anywork_wait',
        status: AcpToolCallStatusView.inProgress,
      ),
    );
    await pumpClientUntil(tester, () {
      final content = harness.owner.state.content;
      if (content.length != 3) return false;
      final program = content[1];
      final wait = content[2];
      return program is AcpConversationToolItem &&
          program.toolCallId.value == 'program' &&
          program.fields.status == AcpToolCallStatusView.completed &&
          wait is AcpConversationToolItem &&
          wait.toolCallId.value == 'wait' &&
          wait.fields.status == AcpToolCallStatusView.inProgress;
    }, 'the owner publishes the completed program and running wait');
    expect(await pump(), id);
    expect(find.text('等待任务'), findsOneWidget);
    expect(measure(), thought);
    expect(tester.takeException(), isNull);
    await tester.pumpWidget(const SizedBox.shrink());
  });

  testWidgets(
    'active Host code group localizes its header and uses shared member disclosure',
    (tester) async {
      final item = mapAcpHostToolItem(
        'thread',
        hostTool('host-code', status: 'running', source: 'return 42'),
      );
      await tester.pumpWidget(
        acpTestApp(
          AcpTimelineProcessGroupView(
            initiallyExpanded: true,
            location: WorkDisplayLocation.live,
            row: AcpTimelineProcessRow(id: 'host-code-group', items: [item]),
          ),
        ),
      );
      await tester.pump();
      final rows = tester
          .widgetList<TimelineActivityRow>(find.byType(TimelineActivityRow))
          .toList();
      expect(rows.first.label, '运行代码');
      expect(rows.first.icon, Icons.code);
      expect(rows.last.label, '运行代码');
      expect(rows.last.meta, '运行中');
      expect(rows.last.active, isTrue);
      expect(rows.last.icon, Icons.code);
      expect(
        tester
            .widget<TimelineToolItemView>(find.byType(TimelineToolItemView))
            .workGroupMember,
        isTrue,
      );
      expect(find.byType(StudioCodeBlock), findsNothing);
      expect(find.byType(StudioMarkdownCodeBlock), findsNothing);
      expect(find.byType(CodeField), findsNothing);
      await tester.tap(find.byType(TimelineActivityRow).last);
      await tester.pump(const Duration(milliseconds: 300));
      final source = tester.widget<StudioMarkdownCodeBlock>(
        find.byType(StudioMarkdownCodeBlock),
      );
      expect(source.language, 'lua');
      expect(source.code, 'return 42');
      final field = tester.widget<CodeField>(find.byType(CodeField));
      expect(field.name, 'lua');
      expect(field.codes, 'return 42');
      expect(find.byType(TimelineExpandedItems), findsOneWidget);
      expect(find.byType(TimelineExpandableItem), findsOneWidget);
      expect(find.byType(SelectionArea), findsOneWidget);
      expect(tester.takeException(), isNull);
    },
  );

  for (final status in [
    AcpToolStatusKind.inProgress,
    AcpToolStatusKind.failed,
  ]) {
    testWidgets('过程组与组内工具颜色服从应用主题而非外层展开主题：$status', (tester) async {
      await tester.pumpWidget(
        ListTileTheme(
          data: const ListTileThemeData(
            tileColor: Colors.black,
            selectedTileColor: Colors.black,
            textColor: Colors.white,
            iconColor: Colors.white,
          ),
          child: ExpansionTileTheme(
            data: const ExpansionTileThemeData(
              backgroundColor: Colors.black,
              collapsedBackgroundColor: Colors.black,
              textColor: Colors.white,
              collapsedTextColor: Colors.white,
              iconColor: Colors.white,
              collapsedIconColor: Colors.white,
            ),
            child: acpTestApp(
              LiveStatusMotionHost(
                child: AcpTimelineProcessGroupView(
                  row: sampleAcpProcessRow(status: status),
                  location: status == AcpToolStatusKind.inProgress
                      ? WorkDisplayLocation.live
                      : WorkDisplayLocation.history,
                ),
              ),
            ),
          ),
        ),
      );
      final theme = pureStudioTheme();
      final colors = theme.colorScheme;
      final groupShell = find.byType(TimelineWorkGroupShell);
      expect(groupShell, findsOneWidget);

      void checkHeaderTextColor() {
        final headerRow = tester.widget<TimelineActivityRow>(
          find.byType(TimelineActivityRow).first,
        );
        final headerParagraph = tester.widget<RichText>(
          find
              .descendant(
                of: find.text(headerRow.label),
                matching: find.byType(RichText),
              )
              .first,
        );
        expect(headerParagraph.text.style?.color, isNot(Colors.white));
        if (!headerRow.active) {
          expect(headerParagraph.text.style?.color, colors.onSurfaceVariant);
        } else {
          expect(headerParagraph.text.style?.color, colors.onSurface);
        }
      }

      checkHeaderTextColor();
      await tester.tap(find.byType(TimelineActivityRow).first);
      await tester.pump(const Duration(milliseconds: 300));
      checkHeaderTextColor();

      final innerTiles = find.descendant(
        of: find.byType(AcpWorkGroupMemberView),
        matching: find.byType(ListTile),
      );
      expect(innerTiles, findsWidgets);
      for (final tileElement in tester.elementList(innerTiles)) {
        expect(
          ListTileTheme.of(tileElement).tileColor,
          theme.listTileTheme.tileColor,
        );
        expect(ListTileTheme.of(tileElement).tileColor, isNot(Colors.black));
        expect(ListTileTheme.of(tileElement).textColor, isNot(Colors.white));
        expect(
          ExpansionTileTheme.of(tileElement).backgroundColor,
          isNot(Colors.black),
        );
      }

      await tester.tap(find.byType(TimelineActivityRow).first);
      await tester.pump(const Duration(milliseconds: 300));
      checkHeaderTextColor();
    });
  }

  testWidgets('控制通知不会占用 Rust 指定的过程条目位置', (tester) async {
    final harness = await AcpComponentHarness.create(
      updates: [
        const AcpSessionInfoUpdateView(),
        AcpAvailableCommandsUpdateView(commands: const []),
      ],
      entries: [_protocolTool(0, 'before'), _protocolTool(1, 'after')],
    );
    addTearDown(() => harness.close(tester));
    await tester.pumpWidget(
      harness.scope(const AcpTimelineConnector(threadId: 'thread')),
    );
    await tester.pumpAndSettle();
    final group = tester.widget<AcpTimelineProcessGroupView>(
      find.byType(AcpTimelineProcessGroupView),
    );
    expect(
      group.row.items.whereType<AcpTimelineToolCallItem>().map(
        (item) => item.toolCallId,
      ),
      ['before', 'after'],
    );
    expect(group.row.items, hasLength(2));
  });

  testWidgets('已展开组追加成员和更新已展开正文仍跟随底部', (tester) async {
    final harness = await AcpComponentHarness.create(
      entries: [
        ..._scrollHistory(),
        _protocolTool(30, 'follow', output: '初始输出'),
      ],
    );
    addTearDown(() => harness.close(tester));
    await tester.pumpWidget(
      harness.scope(const AcpTimelineConnector(threadId: 'thread')),
    );
    await tester.pumpAndSettle();
    await tester.tap(find.byType(TimelineActivityRow).first);
    await tester.pumpAndSettle();
    await tester.tap(find.text('工具 follow'));
    await tester.pumpAndSettle();
    final position = _readingPosition(tester);
    expect(position.maxScrollExtent, greaterThan(300));
    expect(position.extentBefore, lessThan(1));
    expect(find.text('初始输出').hitTestable(), findsOneWidget);

    int outerRows() => tester
        .widget<AcpConversationContentView>(
          find.byType(AcpConversationContentView),
        )
        .rows
        .length;
    final oldCount = outerRows();
    final group = find.byType(AcpTimelineProcessGroupView);
    final originalGroup = tester.element(group);

    harness.entry(_protocolTool(31, 'appended'));
    await tester.pumpAndSettle();
    expect(outerRows(), oldCount);
    expect(tester.element(group), same(originalGroup));
    expect(find.text('工具 appended').hitTestable(), findsOneWidget);
    expect(find.text('初始输出').hitTestable(), findsOneWidget);
    expect(position.extentBefore, lessThan(1));

    const updated = '初始输出\n连接已确认\n后续正文可见';
    harness.entry(_protocolTool(30, 'follow', output: updated));
    await tester.pumpAndSettle();
    expect(outerRows(), oldCount);
    expect(tester.element(group), same(originalGroup));
    expect(find.text(updated).hitTestable(), findsOneWidget);
    expect(find.text('工具 appended').hitTestable(), findsOneWidget);
    expect(position.extentBefore, lessThan(1));
  });

  testWidgets('ACP 上翻可继续阅读，手动滚回或点击 Flyer 按钮恢复', (tester) async {
    final harness = await AcpComponentHarness.create(
      entries: [
        ..._scrollHistory(),
        _protocolTool(30, 'reading', output: '初始输出'),
      ],
    );
    addTearDown(() => harness.close(tester));
    await tester.pumpWidget(
      harness.scope(const AcpTimelineConnector(threadId: 'thread')),
    );
    await tester.pumpAndSettle();
    await tester.tap(find.byType(TimelineActivityRow).first);
    await tester.pumpAndSettle();
    await tester.tap(find.text('工具 reading'));
    await tester.pumpAndSettle();
    final position = _readingPosition(tester);
    final returnButton = find.byKey(StudioDriverKeys.timelineReturnLatest);
    expect(returnButton.hitTestable(), findsNothing);
    expect(position.extentBefore, lessThan(1));

    await tester.drag(_reading, const Offset(0, 400));
    await tester.pump(const Duration(milliseconds: 250));
    await tester.pumpAndSettle();
    final oldEnd = position.maxScrollExtent;
    final heldOffset = position.extentBefore;
    expect(position.extentBefore, greaterThan(160));
    expect(returnButton.hitTestable(), findsOneWidget);
    harness.entry(_protocolTool(31, 'reading-appended'));
    await tester.pumpAndSettle();
    expect(position.maxScrollExtent, greaterThan(oldEnd));
    expect(position.extentBefore, greaterThanOrEqualTo(heldOffset - 1));
    expect(position.extentBefore, greaterThan(160));
    expect(returnButton.hitTestable(), findsOneWidget);

    await tester.drag(_reading, Offset(0, -(position.extentBefore + 100)));
    await tester.pumpAndSettle();
    expect(position.extentBefore, lessThan(1));
    expect(returnButton.hitTestable(), findsNothing);

    final resumedEnd = position.maxScrollExtent;
    harness.entry(_protocolTool(32, 'reading-resumed'));
    await tester.pumpAndSettle();
    expect(position.maxScrollExtent, greaterThan(resumedEnd));
    expect(find.text('工具 reading-resumed').hitTestable(), findsOneWidget);
    expect(position.extentBefore, lessThan(1));

    await tester.drag(_reading, const Offset(0, 400));
    await tester.pump(const Duration(milliseconds: 250));
    await tester.pumpAndSettle();
    expect(returnButton.hitTestable(), findsOneWidget);
    await tester.tap(returnButton);
    await tester.pumpAndSettle();
    expect(returnButton.hitTestable(), findsNothing);
    expect(position.extentBefore, lessThan(1));
  });

  for (final patch in [false, true]) {
    testWidgets('展开工具完整展示参数及输出，含补丁=$patch', (tester) async {
      await tester.pumpWidget(
        _app(
          AcpWorkGroupMemberView(
            item: _tool(patch: patch, kindLabel: patch ? 'edit' : 'execute'),
            initiallyExpanded: true,
          ),
        ),
      );
      expect(find.byType(TimelineToolItemView), findsOneWidget);
      expect(
        find.byType(TimelinePatchDiffView),
        patch ? findsOneWidget : findsNothing,
      );
      if (patch) {
        expect(find.text('sample.txt'), findsOneWidget);
        expect(find.text('原始参数与输出'), findsOneWidget);
        expect(find.text('完整参数不可隐藏'), findsNothing);
        await tester.tap(find.text('原始参数与输出'));
        await tester.pumpAndSettle();
      }
      expect(find.text('完整参数不可隐藏'), findsOneWidget);
      expect(find.text('完整输出'), findsOneWidget);
    });
  }

  testWidgets('ACP run_code 在窄窗内自然换行并保留完整 Lua 原文', (tester) async {
    final source =
        '  local text = "`*_# [x]${'很长的文字' * 80}"\n'
        '${List.filled(18, '  -- 保留这行\n').join()}  return text  ';
    tester.view.physicalSize = const Size(340, 720);
    tester.view.devicePixelRatio = 1;
    addTearDown(tester.view.resetPhysicalSize);
    addTearDown(tester.view.resetDevicePixelRatio);
    await tester.pumpWidget(
      _app(
        AcpWorkGroupMemberView(
          item: _tool(
            kindLabel: 'execute',
            name: 'run_code',
            arguments: '{}',
            output: '',
            acpProgramSource: source,
          ),
          initiallyExpanded: true,
        ),
      ),
    );
    final field = tester.widget<StudioCodeBlock>(find.byType(StudioCodeBlock));
    expect(field.language, 'lua');
    expect(field.text, source);
    expect(field.horizontalScroll, isFalse);
    expect(field.maxHeight, isNull);
    expect(find.text('展开全部'), findsNothing);
    expect(tester.takeException(), isNull);
  });

  testWidgets('无详情轻量工具不可展开且不显示箭头', (tester) async {
    await tester.pumpWidget(
      _app(
        AcpWorkGroupMemberView(
          item: _tool(kindLabel: 'think', arguments: '', output: ''),
        ),
      ),
    );
    final row = tester.widget<TimelineActivityRow>(
      find.byType(TimelineActivityRow),
    );
    expect(row.expandable, isFalse);
    expect(row.meta, isNull);
    expect(row.icon, Icons.psychology_outlined);
  });

  for (final status in [
    AcpToolStatusKind.completed,
    AcpToolStatusKind.failed,
  ]) {
    testWidgets('过程默认折叠，展开后复用共享组件且支持逐项折叠：$status', (tester) async {
      final row = sampleAcpProcessRow(status: status, longContent: true);
      await tester.pumpWidget(
        _app(
          LiveStatusMotionHost(
            child: AcpTimelineProcessGroupView(
              row: row,
              location: WorkDisplayLocation.history,
            ),
          ),
        ),
      );
      expect(find.byType(TimelineToolItemView), findsNothing);
      expect(
        find.text('工作记录'),
        findsOneWidget,
        reason: '历史过程组使用 Native 历史标题，不伪造耗时',
      );
      expect(
        find.text('1 项失败'),
        status == AcpToolStatusKind.failed ? findsOneWidget : findsNothing,
      );
      expect(find.byIcon(Icons.work_outline), findsNothing);
      expect(find.byIcon(Icons.error_outline), findsNothing);

      await tester.tap(find.byType(TimelineActivityRow).first);
      await tester.pumpAndSettle();

      expect(find.byType(TimelineActivityRail), findsWidgets);
      expect(find.byType(TimelineReasoningView), findsOneWidget);
      expect(find.byType(TimelineToolItemView), findsOneWidget);

      // 含 Diff 的编辑工具默认展开
      expect(find.byType(TimelinePatchDiffView), findsOneWidget);
      expect(
        tester
            .widget<TimelinePatchDiffView>(find.byType(TimelinePatchDiffView))
            .softWrap,
        isTrue,
      );
      expect(find.text('audio/wav'), findsOneWidget);
      expect(find.text('官方验证参考资料'), findsOneWidget);
      expect(find.text('失败'), findsNothing);
      expect(find.byIcon(Icons.error_outline), findsNothing);

      // 思考条默认折叠，点击后可在同一过程组内单独展开与收起
      expect(find.textContaining('思考正文：'), findsNothing);
      await tester.tap(find.text('核对接口与调用链'));
      await tester.pumpAndSettle();
      expect(find.textContaining('思考正文：'), findsOneWidget);
      await tester.tap(find.text('核对接口与调用链'));
      await tester.pumpAndSettle();
      expect(find.textContaining('思考正文：'), findsNothing);

      // 工具也可单独收起与重新展开
      await tester.tap(find.text('更新过程展示'));
      await tester.pumpAndSettle();
      expect(find.byType(TimelinePatchDiffView), findsNothing);
      await tester.tap(find.text('更新过程展示'));
      await tester.pumpAndSettle();
      expect(find.byType(TimelinePatchDiffView), findsOneWidget);

      final groupRow = tester.widget<TimelineActivityRow>(
        find.byType(TimelineActivityRow).first,
      );
      expect(groupRow.isIssue, isFalse);

      expect(
        find.descendant(
          of: find.byType(AcpTimelineProcessGroupView),
          matching: find.byWidgetPredicate(
            (widget) =>
                widget is SingleChildScrollView &&
                widget.scrollDirection == Axis.vertical,
          ),
        ),
        findsNothing,
      );
      expect(
        find.descendant(
          of: find.byType(AcpTimelineProcessGroupView),
          matching: find.byWidgetPredicate(
            (widget) =>
                widget is Scrollable &&
                axisDirectionToAxis(widget.axisDirection) == Axis.vertical,
          ),
        ),
        findsNothing,
        reason: '独立过程组不能引入嵌套纵向 Scrollable 或 SelectableText 的隐式滚动位置',
      );
      for (final scrollElement
          in find
              .descendant(
                of: find.byType(AcpTimelineProcessGroupView),
                matching: find.byType(SingleChildScrollView),
              )
              .evaluate()) {
        expect(
          find.ancestor(
            of: find.byWidget(scrollElement.widget),
            matching: find.byType(CodeField),
          ),
          findsOneWidget,
          reason: '过程组内仅允许 Markdown 原生 CodeField 横向滚动',
        );
      }
      for (final code in tester.widgetList<StudioCodeBlock>(
        find.byType(StudioCodeBlock),
      )) {
        expect(code.maxHeight, isNull);
        expect(code.horizontalScroll, isFalse);
      }
    });
  }

  testWidgets('过程组标题覆盖进行中与已完成各类诚实状态且不伪造耗时', (tester) async {
    // 1. 进行中：execute 工具用进度环、单行呈现工具名与计数，不再出现第二行“执行中”
    final execRow = AcpTimelineProcessRow(
      id: 'running-exec',
      items: const [
        AcpTimelineToolCallItem(
          id: 't1',
          toolCallId: 'c1',
          status: AcpToolStatusKind.inProgress,
          kindLabel: 'execute',
          tool: TimelineToolPresentation(
            id: 't1',
            toolCallId: 'c1',
            name: 'cargo test',
            presentationContract: 'acp.tool.execute',
            statusString: 'running',
            arguments: '',
            output: '',
          ),
        ),
      ],
    );
    await tester.pumpWidget(
      acpTestApp(
        LiveStatusMotionHost(
          child: AcpTimelineProcessGroupView(
            row: execRow,
            location: WorkDisplayLocation.live,
          ),
        ),
      ),
    );
    expect(find.text('cargo test'), findsOneWidget);
    expect(find.text('1 个工具'), findsOneWidget);
    expect(find.text('执行中'), findsNothing);
    expect(find.byType(CircularProgressIndicator), findsOneWidget);

    // 2. 进行中：非 execute 工具与思考展示单行概要，不显示第二行
    final thoughtRunning = AcpTimelineProcessRow(
      id: 'running-thought',
      items: const [
        AcpTimelineThoughtItem(
          id: 'th1',
          summary: '正在分析依赖树',
          active: true,
          blocks: [AcpTextBlockPresentation(text: '正在分析依赖树')],
        ),
      ],
    );
    await tester.pumpWidget(
      acpTestApp(
        LiveStatusMotionHost(
          child: AcpTimelineProcessGroupView(
            row: thoughtRunning,
            location: WorkDisplayLocation.live,
          ),
        ),
      ),
    );
    expect(find.text('正在分析依赖树'), findsOneWidget);
    expect(find.text('执行中'), findsNothing);
    final activeRow = tester.widget<TimelineActivityRow>(
      find.byType(TimelineActivityRow).first,
    );
    expect(activeRow.header, isTrue);
    expect(activeRow.indicatorStyle, TimelineActivityIndicatorStyle.restingCat);

    // 3. 已完成：多段思考使用紧凑历史组。
    final thoughtsDone = AcpTimelineProcessRow(
      id: 'done-thoughts',
      items: const [
        AcpTimelineThoughtItem(
          id: 'th1',
          summary: '思考一',
          blocks: [AcpTextBlockPresentation(text: '思考一')],
        ),
        AcpTimelineThoughtItem(
          id: 'th2',
          summary: '思考二',
          blocks: [AcpTextBlockPresentation(text: '思考二')],
        ),
      ],
    );
    await tester.pumpWidget(
      _app(
        AcpTimelineProcessGroupView(
          row: thoughtsDone,
          location: WorkDisplayLocation.history,
        ),
      ),
    );
    expect(find.text('工作记录'), findsOneWidget);
    expect(find.byIcon(Icons.psychology_alt_outlined), findsNothing);
    await tester.tap(find.byType(TimelineActivityRow).first);
    await tester.pumpAndSettle();
    expect(find.text('思考一'), findsOneWidget);
    expect(find.text('思考二'), findsOneWidget);
  });

  testWidgets('失败保留类别图标、可访问状态与原始输出', (tester) async {
    const output = '验证失败：权限不足，原文件未改动。';
    final renderedOutput = find.text(output, findRichText: true);
    final tool = sampleAcpProcessRow(status: AcpToolStatusKind.failed).items
        .whereType<AcpTimelineToolCallItem>()
        .single
        .copyWith(diffs: const []);
    await tester.pumpWidget(_app(AcpWorkGroupMemberView(item: tool)));
    expect(renderedOutput, findsNothing);
    expect(find.byIcon(Icons.edit_note_rounded), findsOneWidget);
    expect(find.byIcon(Icons.error_outline), findsNothing);
    expect(find.text('失败'), findsNothing);
    final semantics = tester.ensureSemantics();
    try {
      await tester.pump();
      expect(
        find.bySemanticsLabel(RegExp(r'更新过程展示.*已失败', dotAll: true)),
        findsOneWidget,
      );
    } finally {
      semantics.dispose();
    }
    await tester.tap(find.byType(TimelineActivityRow));
    await tester.pumpAndSettle();
    expect(find.text('resource://verification/details'), findsOneWidget);
    expect(renderedOutput, findsNothing);
    final raw = find.text('原始参数与输出').hitTestable();
    expect(raw, findsOneWidget);
    await tester.tap(raw);
    await tester.pumpAndSettle();
    expect(renderedOutput, findsOneWidget);
  });

  testWidgets('原位状态更新、成员追加和组身份替换不串展开状态', (tester) async {
    final source = ValueNotifier(
      sampleAcpProcessRow(status: AcpToolStatusKind.inProgress),
    );
    addTearDown(source.dispose);
    await tester.pumpWidget(
      _app(
        LiveStatusMotionHost(
          child: ValueListenableBuilder<AcpTimelineProcessRow>(
            valueListenable: source,
            builder: (context, row, _) => AcpTimelineProcessGroupView(
              key: ValueKey(row.id),
              row: row,
              location: WorkDisplayLocation.history,
            ),
          ),
        ),
      ),
    );
    expect(find.text('工作记录'), findsOneWidget);
    expect(find.text('执行中'), findsNothing);
    expect(find.byType(TimelineToolItemView), findsNothing);
    await tester.tap(find.byType(TimelineActivityRow).first);
    await tester.pump(const Duration(milliseconds: 300));
    expect(find.byType(TimelineToolItemView), findsOneWidget);
    final completed = sampleAcpProcessRow();
    source.value = AcpTimelineProcessRow(
      id: completed.id,
      items: [
        ...completed.items,
        const AcpTimelineThoughtItem(id: 'extra', summary: '追加思考', blocks: []),
      ],
    );
    await tester.pumpAndSettle();
    expect(find.text('工作记录'), findsOneWidget);
    expect(find.text('追加思考'), findsOneWidget);
    source.value = sampleAcpProcessRow(id: 'different:process');
    await tester.pumpAndSettle();
    expect(
      find.byType(TimelineToolItemView),
      findsNothing,
      reason: '新组不能继承旧组的展开选择',
    );
    source.value = completed;
    await tester.pumpAndSettle();
    expect(
      find.byType(TimelineToolItemView),
      findsOneWidget,
      reason: '原组恢复时使用自己的 PageStorage 状态',
    );
  });

  testWidgets('生产内容列表滚出再返回保留当前观察的展开选择', (tester) async {
    final row = sampleAcpProcessRow();
    await tester.pumpWidget(
      acpTestApp(
        AcpConversationContentView(
          threadId: 'scroll',
          header: const AcpTimelineHeaderViewState(
            ready: true,
            loading: false,
            hasConversationalContent: true,
          ),
          rows: [
            row,
            for (var index = 1; index <= 50; index++)
              AcpTimelineMessageRow(
                AcpTimelineAssistantMessage(
                  id: 'message-$index',
                  blocks: [
                    AcpTextBlockPresentation(text: '后续独立消息 $index\n第二行\n第三行'),
                  ],
                ),
              ),
          ],
          itemBuilder: (context, row) => switch (row) {
            AcpTimelineMessageRow(:final item) => AcpTimelineEntryView(
              item: item,
            ),
            AcpTimelineProcessRow() => AcpTimelineProcessGroupView(
              row: row,
              location: WorkDisplayLocation.history,
            ),
          },
        ),
      ),
    );
    final list = _reading;
    Future<Finder> reveal(Finder target) async {
      await _readingPosition(tester)
          .ensureVisible(tester.renderObject(target), alignment: .5);
      await tester.pumpAndSettle();
      final hittable = target.hitTestable();
      expect(hittable, findsOneWidget);
      return hittable;
    }

    await tester.pumpAndSettle();
    await tester.drag(list, const Offset(0, 6000));
    await tester.pumpAndSettle();
    final header = find
        .descendant(
          of: find.byType(AcpTimelineProcessGroupView),
          matching: find.byType(TimelineActivityRow),
        )
        .first;
    await tester.tap(await reveal(header));
    await tester.pumpAndSettle();
    expect(find.byType(TimelineToolItemView), findsOneWidget);
    final toolTitle = find.text('更新过程展示');
    expect(find.byType(TimelinePatchDiffView), findsOneWidget);
    await tester.tap(await reveal(toolTitle));
    await tester.pumpAndSettle();
    expect(find.byType(TimelinePatchDiffView), findsNothing);
    await tester.drag(list, const Offset(0, -6000));
    await tester.pumpAndSettle();
    expect(
      find.byType(AcpTimelineProcessGroupView),
      findsNothing,
      reason: '确实离开虚拟列表缓存范围',
    );
    await tester.drag(list, const Offset(0, 6000));
    await tester.pumpAndSettle();
    expect(find.byType(TimelineToolItemView), findsOneWidget);
    expect(
      find.byType(TimelinePatchDiffView),
      findsNothing,
      reason: '逐项收起的选择应覆盖 Diff 默认展开',
    );
    await tester.tap(await reveal(header));
    await tester.pumpAndSettle();
    expect(find.byType(TimelineToolItemView), findsNothing);
    await tester.drag(list, const Offset(0, -6000));
    await tester.pumpAndSettle();
    await tester.drag(list, const Offset(0, 6000));
    await tester.pumpAndSettle();
    expect(
      find.byType(TimelineToolItemView),
      findsNothing,
      reason: '明确收起后也不能被滚动重新展开',
    );
  });

  testWidgets('切换 ACP 会话后从新会话的最新位置开始跟随', (tester) async {
    final thread = ValueNotifier('previous');
    addTearDown(thread.dispose);
    await tester.pumpWidget(
      acpTestApp(
        ValueListenableBuilder(
          valueListenable: thread,
          builder: (context, threadId, _) => AcpConversationContentView(
            threadId: threadId,
            header: const AcpTimelineHeaderViewState(
              ready: true,
              loading: false,
              hasConversationalContent: true,
            ),
            rows: [
              for (var index = 0; index < 12; index++)
                AcpTimelineMessageRow(
                  AcpTimelineAssistantMessage(
                    id: '$threadId $index',
                    blocks: const [],
                  ),
                ),
            ],
            itemBuilder: (context, row) =>
                SizedBox(height: 100, child: Text(row.id)),
          ),
        ),
      ),
    );
    final list = _reading;
    final returnButton = find.byKey(StudioDriverKeys.timelineReturnLatest);
    await tester.pumpAndSettle();
    await tester.drag(list, const Offset(0, 400));
    await tester.pump(const Duration(milliseconds: 250));
    await tester.pumpAndSettle();
    expect(returnButton.hitTestable(), findsOneWidget);

    thread.value = 'next';
    await tester.pumpAndSettle();
    expect(returnButton.hitTestable(), findsNothing);
    expect(_readingPosition(tester).extentBefore, lessThan(1));
    expect(find.text('next 11').hitTestable(), findsOneWidget);
  });

  testWidgets('实际 connector 按可见消息分组并原位更新旧工具', (tester) async {
    final harness = await AcpComponentHarness.create(
      entries: [
        acpTextEntry(0, '用户问题', kind: AcpEntryKindView.user),
        acpTextEntry(1, '可见阶段进展一'),
        acpTextEntry(1, '完整思考', part: 1, kind: AcpEntryKindView.thought),
        _protocolTool(2, 'first'),
        acpTextEntry(3, '可见阶段进展二'),
        _protocolTool(4, 'second'),
      ],
    );
    addTearDown(() => harness.close(tester));
    await tester.pumpWidget(
      harness.scope(const AcpTimelineConnector(threadId: 'thread')),
    );
    await tester.pumpAndSettle();
    expect(find.text('用户问题'), findsOneWidget);
    expect(find.text('可见阶段进展一'), findsOneWidget);
    expect(find.text('可见阶段进展二'), findsOneWidget);
    expect(find.byType(AcpTimelineProcessGroupView), findsNWidgets(2));
    expect(find.byType(TimelineToolItemView), findsNothing);
    final firstGroup = find.byWidgetPredicate(
      (widget) =>
          widget is AcpTimelineProcessGroupView &&
          widget.row.items.whereType<AcpTimelineToolCallItem>().any(
            (item) => item.toolCallId == 'first',
          ),
    );
    await tester.tap(
      find
          .descendant(
            of: firstGroup,
            matching: find.byType(TimelineActivityRow),
          )
          .first,
    );
    await tester.pumpAndSettle();
    expect(find.text('完整思考'), findsWidgets);
    expect(find.text('工具 first'), findsOneWidget);
    await tester.tap(find.text('工具 first'));
    await tester.pumpAndSettle();
    harness.entry(
      _protocolTool(
        2,
        'first',
        status: AcpToolCallStatusView.failed,
        output: '原位更新的失败输出',
      ),
    );
    await tester.pumpAndSettle();
    final first = tester.widget<AcpTimelineProcessGroupView>(firstGroup);
    expect(
      first.row.items.whereType<AcpTimelineToolCallItem>().single.status,
      AcpToolStatusKind.failed,
    );
    expect(find.textContaining('原位更新的失败输出'), findsOneWidget);
    expect(find.text('工具 second'), findsNothing, reason: '其他组仍独立折叠');
  });

  for (final size in [const Size(340, 740), const Size(760, 800)]) {
    testWidgets('生产装配长内容在 $size 和大字下自然换行', (tester) async {
      tester.view.physicalSize = size;
      tester.view.devicePixelRatio = 1;
      addTearDown(tester.view.resetPhysicalSize);
      addTearDown(tester.view.resetDevicePixelRatio);
      await tester.pumpWidget(
        acpTestApp(
          MediaQuery(
            data: MediaQueryData(
              size: size,
              textScaler: const TextScaler.linear(1.8),
            ),
            child: sampleAcpConversation(),
          ),
        ),
      );
      await tester.pumpAndSettle();
      expect(find.text('本轮验证结束，失败详情保留在过程组中。').hitTestable(), findsOneWidget);
      await tester.drag(_reading, const Offset(0, 500));
      await tester.pumpAndSettle();
      expect(tester.takeException(), isNull);
      expect(_reading, findsOneWidget);
      expect(_readingPosition(tester).extentBefore, greaterThan(0));
      expect(
        find.byWidgetPredicate(
          (widget) =>
              widget is SingleChildScrollView &&
              widget.scrollDirection == Axis.vertical,
        ),
        findsNothing,
        reason: '长代码、嵌入文本和补丁只使用会话主纵向滚动',
      );
      for (final scrollElement
          in find.byType(SingleChildScrollView).evaluate()) {
        expect(
          find.ancestor(
            of: find.byWidget(scrollElement.widget),
            matching: find.byType(CodeField),
          ),
          findsOneWidget,
          reason: '仅允许 Markdown 原生 CodeField 内的横向滚动',
        );
      }
    });
  }

  testWidgets('连续工具条目沿用过程组的呈现壳', (tester) async {
    final harness = await AcpComponentHarness.create(
      entries: [_protocolTool(0, 'before'), _protocolTool(1, 'after')],
    );
    addTearDown(() => harness.close(tester));
    await tester.pumpAndSettle();
    final rows = mapAcpTimelineRows(
      threadId: 'thread',
      content: harness.owner.state.content,
      running: false,
    );
    final group = rows.single as AcpTimelineProcessRow;
    expect(
      group.items.whereType<AcpTimelineToolCallItem>().map(
        (item) => item.toolCallId,
      ),
      ['before', 'after'],
    );
  });

  test('formatAcpJsonText 保留多行字符串原文并缩进 JSON 对象', () {
    expect(formatAcpJsonText(const AcpJsonString('第一行\n第二行')), '第一行\n第二行');
    expect(
      formatAcpJsonText(
        AcpJsonObject({
          'path': const AcpJsonString('a.dart'),
          'line': AcpJsonInteger(BigInt.from(10)),
        }),
      ),
      '{\n  "path": "a.dart",\n  "line": 10\n}',
    );
  });
}

AcpToolEntryChangeView _protocolTool(
  int index,
  String id, {
  String? output,
  String? diffText,
  AcpToolCallStatusView status = AcpToolCallStatusView.completed,
}) => AcpToolEntryChangeView(
  index: index,
  call: AcpToolCallView(
    toolCallId: AcpToolCallId(id),
    title: '工具 $id',
    kind: diffText == null ? AcpToolKindView.execute : AcpToolKindView.edit,
    status: status,
    content: [
      if (diffText != null)
        AcpToolDiffView(path: 'lib/$id.dart', newText: diffText),
    ],
    rawInput: const AcpJsonString('工具完整参数'),
    rawOutput: AcpJsonString(output ?? '工具完整输出'),
  ),
);

Iterable<AcpMessageEntryChangeView> _scrollHistory() sync* {
  for (var index = 0; index < 30; index++) {
    yield acpTextEntry(
      index,
      '历史消息 $index',
      kind: index.isEven ? AcpEntryKindView.user : AcpEntryKindView.text,
    );
  }
}

AcpActivityUpdatedEventView _running(AcpComponentHarness harness) =>
    AcpActivityUpdatedEventView((
      kind: AcpSessionActivityKind.running,
      promptRun: AcpRunIdView(
        instance: harness.owner.state.target!.instance,
        sequence: BigInt.one,
      ),
      parkedRun: null,
      detail: null,
    ));

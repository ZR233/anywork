import 'dart:async';
import 'dart:ui' as ui;

import 'package:anywork/src/app/theme/material3_theme.dart';
import 'package:anywork/src/features/conversation/acp/views/acp_conversation_content_view.dart';
import 'package:anywork/src/features/conversation/acp/widgets/acp_timeline_process_group_view.dart';
import 'package:anywork_previews/src/features/conversation/acp/previews/acp_work_activity_previews.dart';
import 'package:anywork_previews/src/features/conversation/timeline/previews/timeline_component_previews.dart';
import 'package:anywork_previews/src/features/conversation/timeline/previews/conversation_live_status_previews.dart';
import 'package:anywork_previews/src/features/conversation/timeline/previews/plan_detail_previews.dart';
import 'package:anywork_previews/src/features/conversation/timeline/previews/timeline_preview_fixtures.dart';
import 'package:anywork_previews/src/features/conversation/timeline/previews/tool_detail_previews.dart';
import 'package:anywork/src/features/conversation/interactions/views/plan_confirmation_view.dart';
import 'package:anywork/src/features/conversation/timeline/views/plan_detail_view.dart';
import 'package:anywork/src/features/conversation/timeline/views/plan_receipt_view.dart';
import 'package:anywork/src/features/conversation/timeline/views/timeline_view.dart';
import 'package:anywork/src/features/conversation/timeline/widgets/conversation_activity_bar.dart';
import 'package:anywork/src/features/conversation/timeline/widgets/completion_run_view.dart';
import 'package:anywork/src/features/conversation/timeline/widgets/timeline_activity_row.dart';
import 'package:anywork/src/features/conversation/timeline/widgets/timeline_children_view.dart';
import 'package:anywork/src/features/conversation/timeline/widgets/timeline_resource_range_view.dart';
import 'package:anywork/src/features/conversation/timeline/widgets/work_group_member_view.dart';
import 'package:anywork/src/shared/studio_badges.dart';
import 'package:anywork/src/shared/studio_markdown.dart';
import 'package:anywork/src/shared/latest_scroll.dart';
import 'package:anywork/src/l10n/app_localizations.dart';
import 'package:anywork/src/shared/studio_driver_keys.dart';
import 'package:material_ui/material_ui.dart';
import 'package:flutter/gestures.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:gpt_markdown/custom_widgets/custom_divider.dart';
import 'package:gpt_markdown/gpt_markdown.dart';

void main() {
  testWidgets('ACP 工作活动预览用生产组件显示四个阶段', (tester) async {
    tester.view.devicePixelRatio = 1;
    tester.view.physicalSize = const Size(760, 720);
    addTearDown(tester.view.resetPhysicalSize);
    addTearDown(tester.view.resetDevicePixelRatio);

    await tester.pumpWidget(acpWorkActivityComparisonPreview());
    // Three live indicators keep animating; one more frame lays out the rows.
    await tester.pump();

    expect(
      find.byType(AcpTimelineEntryView),
      findsNothing,
      reason: '单段思考也是过程组，不再单独成行',
    );
    expect(find.byType(AcpTimelineProcessGroupView), findsNWidgets(4));
    final headers = tester
        .widgetList<TimelineActivityRow>(find.byType(TimelineActivityRow))
        .where((row) => row.header && row.active);
    expect(
      headers.map((row) => row.label),
      unorderedEquals(['我会先检查上传失败的请求，再验证重试流程。', '运行代码', '等待任务']),
    );
    expect(
      find.text('工作记录'),
      findsOneWidget,
      reason: '已完成阶段回到历史列表并使用 Native 历史标题',
    );
    expect(find.text('管理任务'), findsOneWidget, reason: '完成组已展开');
    expect(tester.takeException(), isNull);
  });

  testWidgets('one latest action resumes both conversation viewports', (
    tester,
  ) async {
    tester.view.devicePixelRatio = 1;
    tester.view.physicalSize = const Size(960, 720);
    addTearDown(() {
      tester.view.resetPhysicalSize();
      tester.view.resetDevicePixelRatio();
    });
    Future<void> layout() async {
      // The live indicator keeps animating. Pump the layout, its scroll
      // callbacks and the resulting button/viewport update.
      await tester.pump();
      await tester.pump();
      await tester.pump();
    }

    await tester.pumpWidget(timelineFollowLatestPreview());
    await layout();

    final latest = find.byKey(StudioDriverKeys.timelineReturnLatest);
    final history = find.descendant(
      of: find.byType(TimelineView),
      matching: find.byType(Scrollable),
    );
    final response = find.descendant(
      of: find.byType(ConversationResponseView),
      matching: find.byType(Scrollable),
    );
    final historyPosition = tester.state<ScrollableState>(history).position;
    final responsePosition = tester.state<ScrollableState>(response).position;

    Future<void> wheel(Finder viewport, double delta) async {
      await tester.sendEventToBinding(
        PointerScrollEvent(
          position: tester.getCenter(viewport),
          scrollDelta: Offset(0, delta),
        ),
      );
      await layout();
    }

    expect(latest, findsNothing);
    expect(historyPosition.extentBefore, 0);
    expect(responsePosition.extentAfter, 0);

    await wheel(response, -110);
    expect(responsePosition.extentAfter, greaterThan(0));
    expect(latest, findsOneWidget);
    await wheel(response, 1000);
    expect(responsePosition.extentAfter, 0);
    expect(latest, findsNothing);

    await wheel(history, -235);
    expect(historyPosition.extentBefore, greaterThan(0));
    expect(latest, findsOneWidget);
    await wheel(response, -110);
    expect(latest, findsOneWidget);
    final historyOffset = historyPosition.pixels;
    final responseOffset = responsePosition.pixels;

    await tester.tap(find.text('追加模拟输出'));
    await layout();
    expect(historyPosition.pixels, historyOffset);
    expect(responsePosition.pixels, responseOffset);
    expect(
      find.descendant(of: latest, matching: find.text('有新输出 · 回到最新')),
      findsOneWidget,
    );

    await tester.tap(latest);
    await layout();
    expect(historyPosition.extentBefore, 0);
    expect(responsePosition.extentAfter, 0);
    expect(latest, findsNothing);

    await tester.tap(find.text('追加模拟输出'));
    await layout();
    expect(historyPosition.extentBefore, 0);
    expect(responsePosition.extentAfter, 0);
    expect(latest, findsNothing);
    expect(tester.takeException(), isNull);
  });

  testWidgets('hiding a viewport cancels its pending reposition', (
    tester,
  ) async {
    final controller = ScrollController();
    final restore = Completer<bool>();
    var visible = true;
    var requests = 0;
    late StateSetter updateVisibility;
    await tester.pumpWidget(
      MaterialApp(
        localizationsDelegates: AppLocalizations.localizationsDelegates,
        supportedLocales: AppLocalizations.supportedLocales,
        home: Scaffold(
          body: LatestScrollScope(
            child: Column(
              children: [
                Expanded(
                  child: StatefulBuilder(
                    builder: (context, setState) {
                      updateVisibility = setState;
                      return Visibility(
                        visible: visible,
                        maintainState: true,
                        child: LatestScrollViewport(
                          controller: controller,
                          onResume: () => ++requests == 1
                              ? restore.future
                              : Future.value(true),
                          child: ListView.builder(
                            controller: controller,
                            itemCount: 32,
                            itemExtent: 48,
                            itemBuilder: (_, index) => Text('Message $index'),
                          ),
                        ),
                      );
                    },
                  ),
                ),
                const ReturnToLatestButton(),
              ],
            ),
          ),
        ),
      ),
    );
    addTearDown(() async {
      await tester.pumpWidget(const SizedBox.shrink());
      controller.dispose();
    });
    await tester.pumpAndSettle();

    final action = find.byKey(StudioDriverKeys.timelineReturnLatest);
    await tester.drag(find.byType(ListView), const Offset(0, 220));
    await tester.pumpAndSettle();
    final readingOffset = controller.offset;
    expect(action, findsOneWidget);
    await tester.tap(action);
    expect(requests, 1);

    updateVisibility(() => visible = false);
    await tester.pumpAndSettle();
    expect(action, findsNothing);
    updateVisibility(() => visible = true);
    await tester.pumpAndSettle();
    restore.complete(true);
    await tester.pumpAndSettle();
    expect(controller.offset, readingOffset);
    expect(action, findsOneWidget);

    await tester.tap(action);
    await tester.pumpAndSettle();
    expect(controller.position.extentAfter, 0);
    expect(action, findsNothing);
  });

  testWidgets('已封存工具工作组只在展开后呈现成员，失败不改变工作组标题', (tester) async {
    tester.view.devicePixelRatio = 1;
    tester.view.physicalSize = const Size(1067, 720);
    addTearDown(() {
      tester.view.resetPhysicalSize();
      tester.view.resetDevicePixelRatio();
    });

    await tester.pumpWidget(sealedToolWorkGroupCollapsedPreview());
    await tester.pumpAndSettle();

    final header = find.byKey(
      const ValueKey('completion-run-header:sealed-tool-preview-group'),
    );
    expect(header, findsOneWidget);
    expect(find.textContaining('历史正文保持文档式阅读'), findsOneWidget);
    expect(find.text('搜索未成功，但已封存工作组仍保留在两段正文之间。'), findsOneWidget);
    expect(find.text('exec 执行完成：测试命令成功退出。'), findsNothing);
    expect(find.text('搜索服务暂时不可用'), findsNothing);

    final title = find.byKey(const ValueKey('work-header-title'));
    final collapsedTitleStyle = tester.widget<Text>(title).style;
    final collapsedHeaderIcon = tester.widget<Icon>(
      find.descendant(of: header, matching: find.byType(Icon)).first,
    );
    expect(collapsedHeaderIcon.icon, Icons.chevron_right_rounded);

    await tester.tap(header);
    await tester.pumpAndSettle();

    expect(find.text('exec 执行完成：测试命令成功退出。'), findsOneWidget);
    expect(find.text('搜索服务暂时不可用'), findsWidgets);
    expect(tester.widget<Text>(title).style?.color, collapsedTitleStyle?.color);
    expect(
      tester
          .widget<Icon>(
            find.descendant(of: header, matching: find.byType(Icon)).first,
          )
          .icon,
      Icons.keyboard_arrow_down_rounded,
    );
    expect(tester.takeException(), isNull);
  });

  testWidgets('正文与工作组间距不随作者和时间变化，成员没有重复缩进', (tester) async {
    tester.view.devicePixelRatio = 1;
    addTearDown(() {
      tester.view.resetPhysicalSize();
      tester.view.resetDevicePixelRatio();
    });
    for (final narrow in [false, true]) {
      tester.view.physicalSize = narrow
          ? const Size(390, 1040)
          : const Size(1040, 680);
      await tester.pumpWidget(
        narrow ? timelineSpacingNarrowPreview() : timelineSpacingPreview(),
      );
      await tester.pumpAndSettle();
      final workHeaders = find.byType(CompletionRunView);
      expect(workHeaders, findsNWidgets(2));
      Finder workHeader(int index) =>
          find.byKey(ValueKey('completion-run-header:spacing-group-$index'));
      for (final work in tester.widgetList<CompletionRunView>(workHeaders)) {
        expect(work.timing.startedAtMillis, 100_000);
        expect(work.timing.finishedAtMillis, 225_000);
        expect(work.location, WorkDisplayLocation.history);
        expect(work.initiallyExpanded, isFalse);
      }
      final items = [
        find.byKey(const ValueKey('chat-item:spacing-intro')),
        find.byKey(const ValueKey('chat-item:spacing-plain')),
        workHeader(0),
        find.byKey(const ValueKey('chat-item:spacing-result-0')),
        workHeader(1),
        find.byKey(const ValueKey('chat-item:spacing-result-1')),
      ];
      final gaps = [
        for (var i = 1; i < items.length; i++)
          tester.getRect(items[i]).top - tester.getRect(items[i - 1]).bottom,
      ];
      expect(gaps.first, inInclusiveRange(8, 16));
      for (final gap in gaps) {
        expect(gap, closeTo(gaps.first, .01), reason: '同作者、跨时间与工作组边界应共享条目间距');
      }
      await tester.tap(items[2]);
      await tester.pumpAndSettle();
      final rows = find.byType(TimelineActivityRow);
      final members = find.descendant(
        of: find.byType(TimelineChildrenView),
        matching: rows,
      );
      expect(members, findsNWidgets(3));
      final rects = [
        for (final element in members.evaluate())
          tester.getRect(find.byWidget(element.widget)),
      ];
      for (var i = 1; i < rects.length; i++) {
        expect(rects[i].left, rects.first.left);
        expect(
          rects[i].top,
          closeTo(rects[i - 1].bottom, .01),
          reason: '活动行已有自然行高，成员外壳不能再叠加消息间距',
        );
      }
      final rail = tester.getRect(find.byType(TimelineChildrenView));
      expect(rects.first.left, closeTo(rail.left, .01));
      expect(rects.first.right, closeTo(rail.right, .01));
      expect(tester.takeException(), isNull);
      await tester.pumpWidget(const SizedBox.shrink());
    }
  });

  testWidgets('Plan workspace 工况仅装配生产展示组件，短窗与大字可达', (tester) async {
    tester.view.devicePixelRatio = 1;
    addTearDown(() {
      tester.view.resetPhysicalSize();
      tester.view.resetDevicePixelRatio();
    });
    for (final (id, size, preview) in [
      ('drafting', const Size(760, 720), planDraftingPreview),
      ('awaiting', const Size(760, 720), planAwaitingPreview),
      ('feedback', const Size(760, 720), planFeedbackPreview),
      ('submitting', const Size(760, 720), planSubmittingPreview),
      ('error', const Size(760, 720), planErrorPreview),
      ('revision', const Size(760, 720), planRevisionPreview),
      ('approved', const Size(760, 720), planApprovedPreview),
      ('full', const Size(1040, 720), planFullPreview),
      ('narrow', const Size(360, 760), planNarrowPreview),
      ('large', const Size(360, 900), planLargePreview),
      ('short', const Size(640, 480), planShortPreview),
      ('history', const Size(760, 720), planHistoryPreview),
    ]) {
      tester.view.physicalSize = size;
      await tester.pumpWidget(
        ListTileTheme(
          data: const ListTileThemeData(
            tileColor: Colors.black,
            textColor: Colors.white,
            iconColor: Colors.white,
          ),
          child: preview(),
        ),
      );
      if (id == 'submitting') {
        await tester.pump(const Duration(milliseconds: 300));
      } else {
        await tester.pumpAndSettle();
      }
      expect(find.byKey(ValueKey('plan-preview:$id')), findsOneWidget);
      expect(tester.takeException(), isNull, reason: id);
      if (id == 'history') {
        expect(find.byType(PlanReceiptView), findsNWidgets(4));
        expect(find.byType(PlanConfirmationView), findsNothing);
        expect(find.byType(TextField), findsNothing);
        final receipts = tester
            .widgetList<PlanReceiptView>(find.byType(PlanReceiptView))
            .toList();
        expect(receipts.every((receipt) => !receipt.isOpen), isTrue);
        expect(find.byType(PlanDetailView), findsNothing);
        expect(find.text('已批准'), findsOneWidget);
        expect(find.text('已请求修改'), findsOneWidget);
        await tester.tap(find.text('已请求修改'));
        await tester.pumpAndSettle();
        expect(find.byType(PlanDetailView), findsOneWidget);
        expect(find.text('历史计划'), findsOneWidget);
        expect(
          tester
              .widgetList<PlanReceiptView>(find.byType(PlanReceiptView))
              .where((receipt) => receipt.isOpen)
              .single
              .statusLabel,
          '已请求修改',
        );
        expect(find.text('已批准此计划并开始执行'), findsNothing);
        expect(find.text('v1'), findsNothing);
        expect(find.text('v2'), findsNothing);
        expect(
          Theme.of(tester.element(find.text('已批准'))).brightness,
          Brightness.light,
        );
      } else {
        expect(find.byType(PlanDetailView), findsOneWidget);
        if (id != 'drafting') {
          final panel = tester.getRect(find.byType(PlanDetailView));
          final document = tester.getRect(find.byType(StudioMarkdownTheme));
          final padding = panel.width < 520 ? 20.0 : 24.0;
          expect(
            document.left,
            closeTo(panel.left + padding, 1),
            reason: '$id 的短正文也必须对齐阅读列左缘，不能按内容宽度居中',
          );
          expect(
            document.right,
            closeTo(panel.right - padding, 1),
            reason: '$id 的正文应填满面板实际可用宽度',
          );
        }
      }
      if (id == 'awaiting') {
        final revise = find.byKey(StudioDriverKeys.planSubmitRevision);
        expect(tester.widget<OutlinedButton>(revise).onPressed, isNull);
        await tester.enterText(
          find.byKey(StudioDriverKeys.planFeedbackInput),
          '保留这个预览草稿',
        );
        await tester.pump();
        expect(tester.widget<OutlinedButton>(revise).onPressed, isNotNull);
        await tester.ensureVisible(revise);
        await tester.tap(revise);
        await tester.pumpAndSettle();
        expect(
          tester
              .widget<Text>(find.byKey(StudioDriverKeys.planDetailsStatus))
              .data,
          '等待确认',
          reason: '预览回调不伪造批准或修订的业务结果',
        );
      }
      if (id == 'submitting') {
        expect(
          tester
              .widget<TextField>(find.byKey(StudioDriverKeys.planFeedbackInput))
              .enabled,
          isFalse,
        );
        expect(
          tester
              .widget<TextField>(find.byKey(StudioDriverKeys.planFeedbackInput))
              .controller!
              .text,
          '请先保留当前选中的会话，再补充空结果提示。',
        );
        expect(
          tester
              .widget<FilledButton>(find.byKey(StudioDriverKeys.planApprove))
              .onPressed,
          isNull,
        );
        expect(
          tester
              .widget<OutlinedButton>(
                find.byKey(StudioDriverKeys.planSubmitRevision),
              )
              .onPressed,
          isNull,
        );
      }
      if (id == 'short' || id == 'large' || id == 'narrow') {
        final approve = find.byKey(StudioDriverKeys.planApprove);
        await tester.ensureVisible(approve);
        await tester.pumpAndSettle();
        expect(approve.hitTestable(), findsOneWidget, reason: id);
        expect(tester.getSize(approve).height, greaterThanOrEqualTo(48));
        final input = tester.getRect(
          find.byKey(StudioDriverKeys.planFeedbackInput),
        );
        expect(tester.getRect(approve).right, closeTo(input.right, 1));
        expect(tester.takeException(), isNull, reason: id);
      }
      await tester.pumpWidget(const SizedBox.shrink());
    }
  });

  testWidgets('Plan 正文局部排版同时用于详情和回执，普通 Markdown 保留原主题', (tester) async {
    const headings = ['阅读标题', '实施范围', '步骤', '补充', '细节', '备注'];
    const document =
        '# 阅读标题\n\n## 实施范围\n\n### 步骤\n\n#### 补充\n\n##### 细节\n\n###### 备注\n\n正文内容。';
    Widget markdown(String id) => StudioMarkdown(
      key: ValueKey(id),
      id: id,
      text: document,
      imageBuilder: (_, _) => const SizedBox.shrink(),
    );
    await tester.pumpWidget(
      MaterialApp(
        theme: pureStudioTheme(),
        locale: const Locale('zh'),
        localizationsDelegates: [
          AppLocalizations.delegate,
          ...GlobalMaterialLocalizations.delegates,
        ],
        supportedLocales: AppLocalizations.supportedLocales,
        home: Scaffold(
          body: SingleChildScrollView(
            child: Column(
              children: [
                SizedBox(
                  height: 400,
                  child: PlanDetailView(
                    identity: 'typography',
                    body: markdown('plan-detail-body'),
                  ),
                ),
                SizedBox(
                  height: 400,
                  child: PlanDetailView(
                    identity: 'receipt-typography',
                    feedback: const Text('请补充验证方式。'),
                    body: markdown('plan-receipt-body'),
                  ),
                ),
                markdown('ordinary-body'),
              ],
            ),
          ),
        ),
      ),
    );
    await tester.pumpAndSettle();
    Finder renderer(String id) => find.descendant(
      of: find.byKey(ValueKey(id)),
      matching: find.byType(GptMarkdown),
    );
    TextStyle renderedStyle(Finder root, String label) {
      final styles = <TextStyle>[];
      void visit(InlineSpan span, TextStyle inherited) {
        final effective = inherited.merge(span.style);
        if (span is TextSpan) {
          if (span.text == label) styles.add(effective);
          for (final child in span.children ?? const <InlineSpan>[]) {
            visit(child, effective);
          }
        }
      }

      for (final rich in tester.widgetList<RichText>(
        find.descendant(of: root, matching: find.byType(RichText)),
      )) {
        visit(rich.text, const TextStyle());
      }
      expect(styles, hasLength(1), reason: '检查真实渲染的 $label 文本跨度');
      return styles.single;
    }

    final outside = renderer('ordinary-body');
    final base = GptMarkdownTheme.of(tester.element(outside));
    final official = GptMarkdownThemeData(brightness: Brightness.light);
    final officialHeadings = [
      official.h1,
      official.h2,
      official.h3,
      official.h4,
      official.h5,
      official.h6,
    ];
    for (var level = 0; level < headings.length; level++) {
      final actual = renderedStyle(outside, headings[level]);
      expect(actual.fontSize, officialHeadings[level]!.fontSize);
      expect(actual.fontWeight, officialHeadings[level]!.fontWeight);
    }
    expect(
      find.descendant(of: outside, matching: find.byType(CustomDivider)),
      findsOneWidget,
      reason: '同一真实 Markdown 在 Plan 外继续使用原主题的 h1 分隔线',
    );
    for (final id in ['plan-detail-body', 'plan-receipt-body']) {
      final rendered = renderer(id);
      expect(
        find.ancestor(of: rendered, matching: find.byType(StudioMarkdownTheme)),
        findsOneWidget,
      );
      final scoped = GptMarkdownTheme.of(tester.element(rendered));
      expect(scoped.h1?.fontSize, 24);
      expect(scoped.h1?.height, 1.4);
      expect(scoped.h2?.fontSize, 18);
      expect(scoped.h3?.fontSize, 16);
      expect(scoped.h1?.fontWeight, FontWeight.w600);
      expect(scoped.h1?.fontFamily, base.h1?.fontFamily);
      expect(scoped.h1?.color, base.h1?.color);
      expect(scoped.linkColor, base.linkColor);
      expect(scoped.inlineCode, same(base.inlineCode));
      expect(scoped.styleSheet, same(base.styleSheet));
      for (var level = 0; level < headings.length; level++) {
        final actual = renderedStyle(rendered, headings[level]);
        expect(actual.fontWeight, FontWeight.w600);
        expect(
          actual.fontSize,
          level < 3 ? [24.0, 18.0, 16.0][level] : lessThanOrEqualTo(16),
        );
      }
      expect(
        find.descendant(of: rendered, matching: find.byType(CustomDivider)),
        findsNothing,
        reason: '$id 的真实 Markdown 渲染不应自动插入 h1 分隔线',
      );
      expect(
        scoped.h1?.fontSize,
        lessThan(base.h1!.fontSize!),
        reason: 'Plan 排版必须局部生效，不改变普通 Markdown 的标题层级',
      );
    }
    expect(tester.takeException(), isNull);
  });

  testWidgets(
    'public component previews mount production widgets without a runtime',
    (tester) async {
      for (final preview in [
        timelineMarkdownPreview,
        timelinePlainTextPreview,
        timelineActivityRowPreview,
        timelineToolDetailsPreview,
        timelineWebSearchPreview,
        timelineWaitToolPreview,
        timelineWaitDetailsPreview,
        timelineChildrenPreview,
        timelineErrorShowcasePreview,
        timelineErrorNarrowPreview,
      ]) {
        await tester.pumpWidget(preview());
        await tester.pumpAndSettle();
        expect(tester.takeException(), isNull);
        await tester.pumpWidget(const SizedBox.shrink());
      }
    },
  );

  testWidgets('content preview uses production ExpansionTile state', (
    tester,
  ) async {
    await tester.pumpWidget(timelineContentWindowPreview());
    await tester.pumpAndSettle();
    final disclosure = find.byType(TimelineResourceRangeView);
    expect(disclosure, findsOneWidget);
    final tile = find.descendant(
      of: disclosure,
      matching: find.byType(ExpansionTile),
    );
    expect(tile, findsOneWidget);

    ExpansibleController controller() {
      final title = find.byWidget(tester.widget<ExpansionTile>(tile).title);
      expect(title, findsOneWidget);
      return ExpansibleController.of(tester.element(title));
    }

    final copy = find.byKey(
      StudioDriverKeys.timelineContentCopyWindow('preview-deferred', 'text'),
    );
    final heading = find.text('查看正文');
    expect(controller().isExpanded, isFalse);
    expect(copy, findsNothing);
    await tester.tap(heading);
    await tester.pumpAndSettle();
    expect(controller().isExpanded, isTrue);
    expect(copy, findsOneWidget);
    expect(
      find.descendant(of: copy, matching: find.byIcon(Icons.copy_rounded)),
      findsOneWidget,
    );
    await tester.tap(heading);
    await tester.pumpAndSettle();
    expect(controller().isExpanded, isFalse);
    expect(copy, findsNothing);
    await tester.tap(heading);
    await tester.pumpAndSettle();
    expect(controller().isExpanded, isTrue);
    expect(copy, findsOneWidget);
  });

  testWidgets('用户复制图标在气泡外且与末端对齐，最终正文复制仅显示图标', (tester) async {
    await tester.pumpWidget(timelineTextCopyPreview());
    await tester.pumpAndSettle();

    Finder copy(int row) => find.byKey(
      StudioDriverKeys.timelineContentCopyWindow(
        'preview-copy-event-$row',
        'body',
      ),
    );
    final bubble = find.byKey(
      const ValueKey('timeline-prompt-bubble:preview-copy-event-1'),
    );
    final userCopy = copy(1);
    expect(
      tester.getTopRight(userCopy).dy,
      greaterThanOrEqualTo(tester.getBottomRight(bubble).dy),
    );
    expect(tester.getTopRight(userCopy).dx, tester.getTopRight(bubble).dx);
    expect(copy(2), findsNothing);
    expect(copy(4), findsOneWidget);
    expect(copy(3), findsNothing);
    expect(userCopy.hitTestable(), findsNothing);
    expect(copy(4).hitTestable(), findsNothing);
    final bounds = tester.getRect(copy(4));
    final mouse = await tester.createGesture(kind: ui.PointerDeviceKind.mouse);
    await mouse.addPointer(location: tester.getCenter(bubble));
    await tester.pumpAndSettle();
    expect(userCopy.hitTestable(), findsOneWidget);
    await mouse.moveTo(bounds.center - const Offset(0, 24));
    await tester.pumpAndSettle();
    expect(copy(4).hitTestable(), findsOneWidget);
    expect(find.text('14:32'), findsOneWidget);
    await mouse.moveTo(bounds.center);
    await tester.pumpAndSettle();
    expect(tester.getRect(copy(4)), bounds);
    expect(copy(4).hitTestable(), findsOneWidget);
    await mouse.removePointer();
    await tester.pumpAndSettle();
    expect(copy(4).hitTestable(), findsNothing);
    expect(find.text('复制'), findsNothing);
    final copyLabel = MaterialLocalizations.of(tester.element(userCopy))
        .copyButtonLabel;
    final copyTooltips = find.byTooltip(copyLabel);
    expect(copyTooltips, findsNWidgets(2));
    for (var i = 0; i < 2; i++) {
      expect(
        tester.getSemantics(copyTooltips.at(i)).getSemanticsData().tooltip,
        copyLabel,
      );
    }
  });

  testWidgets(
    'synthetic PNG preview decodes at its declared size and opens production dialog',
    (tester) async {
      // Engine image decoding is real asynchronous work, outside fake time.
      await tester.runAsync(() async {
        final codec = await ui.instantiateImageCodec(
          TimelinePreviewFixtures.imageBytes,
        );
        try {
          final frame = await codec.getNextFrame();
          try {
            expect(
              (frame.image.width, frame.image.height),
              (
                TimelinePreviewFixtures.imageWidth,
                TimelinePreviewFixtures.imageHeight,
              ),
            );
          } finally {
            frame.image.dispose();
          }
        } finally {
          codec.dispose();
        }
      });
      await tester.pumpWidget(timelineImagePreview());
      await tester.pumpAndSettle();
      final thumbnail = find.byKey(
        StudioDriverKeys.viewImageThumbnail('preview-image'),
      );
      expect(tester.getSize(thumbnail).width, greaterThan(100));
      expect(tester.getSize(thumbnail).height, greaterThan(100));
      await tester.tap(thumbnail);
      await tester.pumpAndSettle();
      expect(
        find.byKey(StudioDriverKeys.timelineImageDialog('preview-image')),
        findsOneWidget,
      );
      expect(find.text('synthetic-landscape-320x180.png'), findsOneWidget);
      await tester.tap(find.byKey(StudioDriverKeys.timelineImageClose));
      await tester.pumpAndSettle();
      expect(find.byType(Dialog), findsNothing);
      expect(tester.takeException(), isNull);
    },
  );

  testWidgets('工作组成员重构预览覆盖折叠摘要、混合矩阵、成员展开详情、对照与 360px 大字号无溢出', (tester) async {
    tester.view.devicePixelRatio = 1;
    addTearDown(() {
      tester.view.resetPhysicalSize();
      tester.view.resetDevicePixelRatio();
    });

    tester.view.physicalSize = const Size(760, 260);
    await tester.pumpWidget(
      conversationLiveStatusReasoningHeaderCollapsedPreview(),
    );
    await tester.pump();
    expect(
      find.text('Designing ToolResult views', findRichText: true),
      findsOneWidget,
    );
    expect(find.textContaining('****', findRichText: true), findsNothing);
    expect(
      find.text('Phase A Designing WorkGroupMemberView', findRichText: true),
      findsOneWidget,
    );
    expect(tester.takeException(), isNull);

    tester.view.physicalSize = const Size(820, 1080);
    await tester.pumpWidget(conversationLiveStatusMixedMatrixPreview());
    await tester.pump();
    expect(find.byType(WorkGroupMemberView), findsNWidgets(12));
    expect(find.textContaining('思考 ·'), findsNothing);
    final commands = {
      for (final row in tester.widgetList<TimelineActivityRow>(
        find.byType(TimelineActivityRow),
      ))
        row.label: row,
    };
    expect(
      commands['cargo flutter test --no-pub test/ui']!.essentialMeta,
      '运行中',
    );
    expect(
      commands['cargo test -p pl-studio-runtime timeline::']!.essentialMeta,
      isNull,
    );
    expect(commands['cargo flutter analyze']!.isIssue, isTrue);
    expect(find.byIcon(Icons.terminal), findsNWidgets(2));
    expect(find.byIcon(Icons.error_outline), findsOneWidget);
    expect(find.textContaining('退出码 101'), findsOneWidget);
    expect(
      commands['cargo xtask preview-gui --headless']!.essentialMeta,
      '后台运行',
    );
    expect(find.byType(StudioCompactChip), findsOneWidget);
    expect(find.text('reviewer'), findsOneWidget);
    expect(find.textContaining('thread-66137'), findsNothing);
    expect(tester.takeException(), isNull);

    tester.view.physicalSize = const Size(820, 1060);
    await tester.pumpWidget(
      conversationLiveStatusMemberDetailsExpandedPreview(),
    );
    await tester.pump();
    expect(
      find.textContaining(
        'Analysis failed: missing required parameter',
        findRichText: true,
      ),
      findsOneWidget,
    );
    final stderr = find.text('标准错误');
    expect(stderr, findsOneWidget);
    expect(find.textContaining('[stderr] error:'), findsNothing);
    await tester.tap(stderr);
    // This live preview has a continuously animated activity indicator.
    await tester.pump();
    await tester.pump(const Duration(milliseconds: 250));
    await tester.pump();
    expect(
      find.textContaining('[stderr] error:', findRichText: true),
      findsOneWidget,
    );
    expect(
      find.textContaining('WorkGroupMemberRegistry 匹配分派表', findRichText: true),
      findsOneWidget,
    );
    expect(tester.takeException(), isNull);

    tester.view.physicalSize = const Size(820, 820);
    await tester.pumpWidget(conversationLiveVsHistoryWorkGroupPreview());
    await tester.pump();
    expect(find.byType(CompletionRunView), findsOneWidget);
    expect(find.text('工作了 38 秒'), findsOneWidget);
    expect(find.byType(WorkGroupMemberView), findsNWidgets(9));
    expect(tester.takeException(), isNull);

    tester.view.physicalSize = const Size(360, 1020);
    await tester.pumpWidget(
      conversationLiveStatusWorkGroupNarrowScaledPreview(),
    );
    await tester.pump();
    expect(tester.takeException(), isNull);

    tester.view.physicalSize = const Size(960, 640);
    for (final preview in [
      failedExecToolDetailPreview,
      backgroundExecToolDetailPreview,
      readAgentSessionToolDetailPreview,
    ]) {
      await tester.pumpWidget(preview());
      await tester.pump();
      final row = tester.widget<TimelineActivityRow>(
        find.byType(TimelineActivityRow),
      );
      expect(row.label, isNot(contains('thread-66137')));
      expect(tester.takeException(), isNull);
    }
  });
}

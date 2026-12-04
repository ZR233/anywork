import '../support/test_app_lifecycle.dart';
import '../support/chat_fixtures.dart';

import 'package:anywork/src/app/app_graph.dart';
import 'package:anywork/src/app/theme/material3_theme.dart';
import 'package:anywork/src/features/shell/studio_shell.dart';
import 'package:anywork/src/features/conversation/timeline/connectors/timeline_connector.dart';
import 'package:anywork/src/features/conversation/timeline/views/plan_detail_view.dart';
import 'package:anywork/src/l10n/app_localizations.dart';
import 'package:anywork/src/shared/studio_driver_keys.dart';
import 'package:anywork/src/shared/studio_markdown.dart';
import 'package:anywork_client/studio_client.dart';
import 'package:material_ui/material_ui.dart';
import 'package:flutter_riverpod/flutter_riverpod.dart';
import 'package:flutter_test/flutter_test.dart';

import '../support/pump_client_future.dart';
import '../support/recording_demo_transport.dart';
import '../support/test_statistics_feed.dart';

void main() {
  TestWidgetsFlutterBinding.ensureInitialized();

  testWidgets('当前计划按真实状态重开，缺正文为空态且无计划时不造入口', (tester) async {
    tester.view.physicalSize = const Size(1200, 900);
    tester.view.devicePixelRatio = 1.0;
    addTearDown(() {
      tester.view.resetPhysicalSize();
      tester.view.resetDevicePixelRatio();
    });

    final transport = RecordingDemoTransport();
    final graph = testAppGraph(
      statisticsFeed: const TestStatisticsFeedPort(),
      transport: transport,
      clientId: 'plan-runtime-document',
    );
    await pumpClientFuture(tester, graph.client.bootstrap(), 'bootstrap');
    await pumpClientFuture(
      tester,
      (graph
            ..timeline.updateReadDemand(chatDemand)
            ..setConversationPageVisible(true))
          .client
          .directoryCommands
          .selectThread('thread-main'),
      'select thread',
    );
    await pumpClientUntil(
      tester,
      () =>
          graph.client.conversations.visibleThreadId.value == 'thread-main' &&
          graph.client.conversations
                  .existingSession('thread-main')
                  ?.state
                  .hasSnapshot ==
              true,
      'thread snapshot',
    );

    final session = graph.client.conversations.session('thread-main');
    final markdown =
        '# Delivery Blueprint\n\nKeep the current draft readable.\n\n'
        '${List.generate(80, (index) => 'Reading paragraph $index.').join('\n\n')}';
    Future<void> publishPlan(PlanRuntimeView? plan, {bool cold = false}) async {
      final next = transport.seedConversationState(
        'thread-main',
        (current) => current.copyWith(
          interactions: const [],
          runtime: cold
              ? current.runtime.copyWith(plan: plan, execution: null)
              : current.runtime.copyWith(plan: plan),
          activity: null,
        ),
      );
      await pumpClientUntil(
        tester,
        () => session.state.revision >= next.revision,
        'Plan metadata received',
      );
    }

    await publishPlan(
      PlanRuntimeView(
        revision: 4,
        state: PlanRuntimePhase.revisionRequested,
        updatedAt: DateTime.utc(2026, 3, 18),
        document: PlanDocumentView(
          version: 7,
          markdown: markdown,
          contentHash: 'revision-document',
        ),
      ),
    );

    await tester.pumpWidget(
      ProviderScope(
        overrides: [appGraphProvider.overrideWithValue(graph)],
        child: MaterialApp(
          theme: pureStudioTheme(),
          locale: const Locale('zh'),
          localizationsDelegates: [
            AppLocalizations.delegate,
            ...GlobalMaterialLocalizations.delegates,
          ],
          supportedLocales: AppLocalizations.supportedLocales,
          home: const Scaffold(
            body: SizedBox(
              width: 1100,
              height: 720,
              child: AgentWorkspacePane(threadId: 'thread-main'),
            ),
          ),
        ),
      ),
    );
    await tester.pumpAndSettle();

    expect(find.byKey(StudioDriverKeys.planDetails), findsNothing);
    expect(find.byKey(StudioDriverKeys.statusPlanEntry), findsOneWidget);
    expect(session.state.meta?.plan?.document, isNull);
    final feed = transport.feedFor('thread-main');
    expect(feed.sessionDetailRequests, isEmpty);
    await tester.tap(find.byKey(StudioDriverKeys.statusPlanEntry));
    await tester.pumpAndSettle();

    expect(transport.feedFor('thread-main'), same(feed));
    expect(feed.sessionDetailRequests, [
      (kind: SessionDetailKind.plan, offset: 0, maxBytes: 64 * 1024),
    ]);
    expect(
      tester
          .widget<StudioMarkdown>(
            find.byKey(StudioDriverKeys.planDetailsMarkdown),
          )
          .text,
      markdown,
    );

    expect(
      tester.widget<Text>(find.byKey(StudioDriverKeys.planDetailsStatus)).data,
      '已请求修改',
    );
    expect(find.text('已批准'), findsNothing);
    expect(find.text('等待确认'), findsNothing);
    expect(find.byKey(const ValueKey('plan-approve')), findsNothing);
    expect(
      find.descendant(
        of: find.byKey(StudioDriverKeys.rightSidebarTab('plan')),
        matching: find.text('实施计划'),
        matchRoot: true,
      ),
      findsOneWidget,
      reason: '导航标题不再重复 Markdown 文档标题',
    );

    final timelineFinder = find.byType(TimelineConnector, skipOffstage: false);
    // 非待确认 Plan 默认右侧并排展示，主时间线与边栏共存。
    expect(
      find.byKey(StudioDriverKeys.rightSidebarResizeHandle),
      findsOneWidget,
    );
    expect(find.byType(TimelineConnector), findsOneWidget);
    final timelineElement = tester.element(timelineFinder);
    final planState = tester.state(find.byType(PlanDetailView));
    final scroll = tester
        .widget<SingleChildScrollView>(
          find.byKey(StudioDriverKeys.planDetailsScroll),
        )
        .controller!;
    scroll.jumpTo(180);
    await tester.pump();
    final readingOffset = scroll.offset;
    expect(readingOffset, greaterThan(0));
    await tester.tap(find.byKey(StudioDriverKeys.rightSidebarExpandMode));
    await tester.pumpAndSettle();
    expect(find.byKey(StudioDriverKeys.rightSidebarResizeHandle), findsNothing);
    expect(find.byType(TimelineConnector), findsNothing);
    expect(tester.state(find.byType(PlanDetailView)), same(planState));
    expect(tester.element(timelineFinder), same(timelineElement));
    expect(scroll.offset, closeTo(readingOffset, 1));
    await tester.tap(find.byKey(StudioDriverKeys.rightSidebarExpandMode));
    await tester.pumpAndSettle();
    expect(
      find.byKey(StudioDriverKeys.rightSidebarResizeHandle),
      findsOneWidget,
    );
    tester.view.physicalSize = const Size(640, 900);
    await tester.pumpAndSettle();
    expect(find.byKey(StudioDriverKeys.rightSidebarResizeHandle), findsNothing);
    expect(tester.state(find.byType(PlanDetailView)), same(planState));
    expect(tester.element(timelineFinder), same(timelineElement));
    expect(scroll.offset, closeTo(readingOffset, 1));
    tester.view.physicalSize = const Size(1200, 900);
    await tester.pumpAndSettle();
    expect(
      find.byKey(StudioDriverKeys.rightSidebarResizeHandle),
      findsOneWidget,
    );
    expect(scroll.offset, closeTo(readingOffset, 1));
    await tester.tap(find.byKey(StudioDriverKeys.rightSidebarExpandMode));
    await tester.pumpAndSettle();
    expect(find.byKey(StudioDriverKeys.rightSidebarResizeHandle), findsNothing);
    expect(tester.state(find.byType(PlanDetailView)), same(planState));
    expect(tester.element(timelineFinder), same(timelineElement));
    expect(scroll.offset, closeTo(readingOffset, 1));
    await tester.tap(find.byKey(StudioDriverKeys.rightSidebarCollapse));
    await tester.pumpAndSettle();
    await publishPlan(
      PlanRuntimeView(
        revision: 5,
        state: PlanRuntimePhase.approved,
        updatedAt: DateTime.utc(2026, 3, 19),
        document: PlanDocumentView(
          version: 8,
          markdown: markdown,
          contentHash: 'cold-approved-document',
        ),
      ),
      cold: true,
    );
    await tester.pumpAndSettle();
    expect(session.state.runtime?.execution, isNull);
    expect(session.state.activity, isNull);
    expect(session.state.meta?.plan?.revision, 5);
    expect(session.state.meta?.plan?.document, isNull);
    await tester.tap(find.byKey(StudioDriverKeys.statusPlanEntry));
    await tester.pumpAndSettle();
    expect(
      tester.widget<Text>(find.byKey(StudioDriverKeys.planDetailsStatus)).data,
      '已批准',
    );
    expect(
      find.textContaining(
        'Keep the current draft readable.',
        findRichText: true,
      ),
      findsOneWidget,
      reason: 'The cold session feed still serves the approved Plan detail',
    );
    expect(find.byKey(StudioDriverKeys.planApprove), findsNothing);
    expect(find.byKey(StudioDriverKeys.planSubmitRevision), findsNothing);
    await tester.tap(find.byKey(StudioDriverKeys.rightSidebarCollapse));
    await tester.pumpAndSettle();
    await publishPlan(
      PlanRuntimeView(
        revision: 6,
        state: PlanRuntimePhase.drafting,
        updatedAt: DateTime.utc(2026, 3, 19),
        document: null,
      ),
    );
    await tester.pumpAndSettle();
    for (var reopen = 0; reopen < 2; reopen++) {
      await tester.tap(find.byKey(StudioDriverKeys.statusPlanEntry));
      await tester.pumpAndSettle();
      expect(
        tester
            .widget<Text>(find.byKey(StudioDriverKeys.planDetailsStatus))
            .data,
        '起草中',
      );
      expect(find.text('计划正在起草'), findsNothing);
      expect(find.text('准备好后，你可以在这里阅读完整计划。'), findsNothing);
      expect(find.byKey(StudioDriverKeys.planDetailsMarkdown), findsNothing);
      expect(find.byKey(StudioDriverKeys.planApprove), findsNothing);
      await tester.tap(find.byKey(StudioDriverKeys.rightSidebarCollapse));
      await tester.pumpAndSettle();
    }

    await publishPlan(null);
    await tester.pumpAndSettle();
    expect(find.byKey(StudioDriverKeys.planDetails), findsNothing);
    expect(find.byKey(StudioDriverKeys.statusPlanEntry), findsNothing);

    // Exercise the actual shell footer, whose height budget is smaller than
    // the full Plan form in this viewport.
    await transport.publishWorkspace(
      session.state.workspace!.copyWith(
        interactions: [
          PendingInteraction(
            id: 'short-plan',
            threadId: 'thread-main',
            turnId: 'short-turn',
            kind: InteractionKind.userInput,
            title: 'Plan',
            body: markdown,
            payload: UserInputInteractionPayload(
              questions: [
                UserQuestionView(
                  id: agentSessionPlanConfirmationQuestionId,
                  header: 'Plan',
                  question: markdown,
                  isSecret: false,
                  options: [],
                ),
              ],
            ),
          ),
        ],
      ),
    );
    await pumpClientUntil(
      tester,
      () => find.byKey(StudioDriverKeys.planDetails).evaluate().isNotEmpty,
      'new pending Plan opens',
    );
    expect(
      find.byKey(StudioDriverKeys.rightSidebarResizeHandle),
      findsOneWidget,
    );
    expect(find.byType(TimelineConnector), findsOneWidget);
    final pendingTimeline = tester.element(timelineFinder);
    final pendingPlanState = tester.state(find.byType(PlanDetailView));
    final feedback = tester.element(find.byKey(StudioDriverKeys.planApprove));
    await tester.tap(find.byKey(StudioDriverKeys.rightSidebarExpandMode));
    await tester.pump();
    expect(find.byKey(StudioDriverKeys.rightSidebarResizeHandle), findsNothing);
    expect(
      tester.getSize(find.byKey(StudioDriverKeys.planDetails)).width,
      tester.getSize(find.byType(AgentWorkspacePane)).width,
    );
    expect(find.byType(TimelineConnector), findsNothing);
    await tester.tap(find.byKey(StudioDriverKeys.rightSidebarExpandMode));
    await tester.pump();
    expect(
      find.byKey(StudioDriverKeys.rightSidebarResizeHandle),
      findsOneWidget,
    );
    tester.view.physicalSize = const Size(640, 900);
    await tester.pump();
    expect(find.byKey(StudioDriverKeys.rightSidebarResizeHandle), findsNothing);
    tester.view.physicalSize = const Size(1200, 900);
    await tester.pump();
    expect(
      find.byKey(StudioDriverKeys.rightSidebarResizeHandle),
      findsOneWidget,
    );
    expect(tester.state(find.byType(PlanDetailView)), same(pendingPlanState));
    expect(tester.element(timelineFinder), same(pendingTimeline));
    expect(
      tester.element(find.byKey(StudioDriverKeys.planApprove)),
      same(feedback),
    );
    await tester.tap(find.byKey(StudioDriverKeys.rightSidebarCollapse));
    await tester.pump();
    expect(find.byKey(StudioDriverKeys.planDetails), findsNothing);
    tester.view.physicalSize = const Size(1190, 900);
    await tester.pump();
    expect(
      find.byKey(StudioDriverKeys.planDetails),
      findsNothing,
      reason: '同一待确认交互重建不会重新打开已手动关闭的计划',
    );
    // Reopen through the actual summary intent without changing interaction.
    await tester.tap(find.byKey(StudioDriverKeys.planSummary));
    await tester.pump();
    expect(
      find.byKey(StudioDriverKeys.rightSidebarResizeHandle),
      findsOneWidget,
    );
    tester.view.physicalSize = const Size(640, 480);
    // The real shell may keep activity animations alive. Wait for the Plan
    // outlet instead of requiring all unrelated animations to stop.
    await pumpClientUntil(
      tester,
      () =>
          find.byKey(StudioDriverKeys.planDetails).evaluate().isNotEmpty &&
          find.byKey(StudioDriverKeys.planApprove).evaluate().isNotEmpty,
      'short viewport Plan outlets',
    );
    expect(tester.takeException(), isNull);
    expect(
      find.byKey(const ValueKey('plan-workspace-footer-scroll')),
      findsOneWidget,
    );
    await tester.ensureVisible(find.byKey(StudioDriverKeys.planApprove));
    await pumpClientUntil(
      tester,
      () => find
          .byKey(StudioDriverKeys.planApprove)
          .hitTestable()
          .evaluate()
          .isNotEmpty,
      'short viewport Plan approval reachable',
    );
    expect(
      find.byKey(StudioDriverKeys.planApprove).hitTestable(),
      findsOneWidget,
    );
    expect(
      find.byKey(StudioDriverKeys.planSubmitRevision).hitTestable(),
      findsOneWidget,
    );

    await tester.pumpWidget(const SizedBox.shrink());
    await pumpClientFuture(
      tester,
      graph.close(budget: ClientCloseBudget(const Duration(seconds: 5))),
      'plan runtime document close',
    );
  });
}

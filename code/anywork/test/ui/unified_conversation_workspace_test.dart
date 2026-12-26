import 'dart:async';
import 'dart:convert';

import 'package:anywork/src/app/app_graph.dart';
import 'package:anywork/src/app/theme/material3_theme.dart';
import 'package:anywork/src/features/conversation/acp/acp_views.dart';
import 'package:anywork/src/features/conversation/acp/connectors/acp_workspace_connector.dart';
import 'package:anywork/src/features/conversation/acp/view_models/acp_session_view_model.dart';
import 'package:anywork/src/features/conversation/interactions/views/plan_confirmation_view.dart';
import 'package:anywork/src/features/conversation/timeline/connectors/file_reading_panel.dart';
import 'package:anywork/src/features/conversation/timeline/views/plan_detail_view.dart';
import 'package:anywork/src/features/conversation/workspace/conversation_workspace.dart';
import 'package:anywork/src/features/shell/studio_shell.dart';
import 'package:anywork/src/features/todo/todo_panel.dart';
import 'package:anywork/src/l10n/app_localizations.dart';
import 'package:anywork/src/l10n/studio_l10n.dart';
import 'package:anywork/src/shared/studio_driver_keys.dart';
import 'package:anywork/src/shared/studio_markdown.dart';
import 'package:anywork_client/acp_sessions.dart';
import 'package:anywork_client/models.dart' hide PlanConfirmationView;
import 'package:flutter/services.dart';
import 'package:flutter_riverpod/flutter_riverpod.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:material_ui/material_ui.dart';

import '../support/chat_fixtures.dart';
import '../support/pump_client_future.dart';
import '../support/recording_demo_transport.dart';
import '../support/test_app_lifecycle.dart';
import '../support/test_statistics_feed.dart';
import 'acp_components_support.dart';

Widget _zhApp(Widget child) => MaterialApp(
  theme: pureStudioTheme(),
  locale: const Locale('zh'),
  localizationsDelegates: [
    AppLocalizations.delegate,
    ...GlobalMaterialLocalizations.delegates,
  ],
  supportedLocales: AppLocalizations.supportedLocales,
  home: Scaffold(body: child),
);

void main() {
  group('ConversationWorkspaceShell & ConversationRightSidebar', () {
    testWidgets(
      'split mode extends sidebar to status bar top, compresses left dock, and preserves state across modes',
      (tester) async {
        await tester.binding.setSurfaceSize(const Size(1280, 800));
        addTearDown(() => tester.binding.setSurfaceSize(null));

        final state = ConversationSidebarState<String>();
        final composerController = TextEditingController(text: '保留输入草稿');
        addTearDown(composerController.dispose);
        double? reportedCustomWidth;

        const todo = TimelineTodoListUpdate(
          callId: 'todo-1',
          items: [
            TimelineTodoItem(step: '统一右侧边栏壳层', status: 'completed'),
            TimelineTodoItem(step: '对齐底部状态栏', status: 'inProgress'),
          ],
        );

        Widget buildHarness() => _zhApp(
          StatefulBuilder(
            builder: (context, setState) {
              final entries = <ConversationSidebarPanelEntry>[
                ConversationSidebarPanelEntry(
                  kind: ConversationSidebarPanelKind.todo,
                  icon: Icons.checklist_outlined,
                  label: '待办',
                  defaultLayoutMode: ConversationSidebarLayoutMode.split,
                  expandedDockBehavior:
                      ConversationExpandedDockBehavior.coverAll,
                  defaultWidthBuilder: (_) => 380.0,
                  builder: (_) => const TodoPanel(todo: todo),
                ),
                ConversationSidebarPanelEntry(
                  kind: ConversationSidebarPanelKind.file,
                  icon: Icons.article_outlined,
                  label: 'notes.md',
                  onDismiss: () => setState(() => state.closeFile()),
                  builder: (_) => const Center(child: Text('Markdown 文档内容')),
                ),
              ];
              final activeKind = state.isOpen ? state.activeKind : null;
              final activeEntry = activeKind == null
                  ? null
                  : entries.firstWhere(
                      (entry) => entry.kind == activeKind,
                      orElse: () => entries.first,
                    );
              final activeLayoutMode = activeEntry == null
                  ? ConversationSidebarLayoutMode.split
                  : state.layoutModeFor(
                      activeEntry.kind,
                      defaultMode: activeEntry.defaultLayoutMode,
                    );
              return ConversationWorkspaceShell(
                readingArea: const SizedBox.expand(
                  key: ValueKey('unified-reading-area'),
                ),
                footerDockBuilder: (_, _) => Padding(
                  key: const ValueKey('unified-footer-dock'),
                  padding: const EdgeInsets.all(12),
                  child: TextField(
                    key: const ValueKey('unified-composer-field'),
                    controller: composerController,
                  ),
                ),
                statusBar: Container(
                  key: const ValueKey('unified-status-bar'),
                  height: 38,
                  color: Colors.grey.shade200,
                  child: Row(
                    mainAxisAlignment: MainAxisAlignment.end,
                    children: [
                      ConversationSidebarToggleButton(
                        available: entries.isNotEmpty,
                        expanded: state.isOpen,
                        onPressed: () => setState(
                          () => state.toggleSidebar(
                            availableOrder: [for (final e in entries) e.kind],
                          ),
                        ),
                      ),
                    ],
                  ),
                ),
                sidebarBuilder: activeEntry == null
                    ? null
                    : (_, presentation) => ConversationRightSidebar(
                        entries: entries,
                        activeKind: activeEntry.kind,
                        presentation: presentation,
                        onSelectKind: (kind) =>
                            setState(() => state.openPanel(kind)),
                        onToggleLayoutMode: () => setState(
                          () => state.toggleLayoutMode(
                            activeEntry.kind,
                            defaultMode: activeEntry.defaultLayoutMode,
                          ),
                        ),
                        onCollapse: () => setState(state.collapse),
                      ),
                sidebarExpanded:
                    activeEntry != null &&
                    activeLayoutMode == ConversationSidebarLayoutMode.expanded,
                expandedDockBehavior:
                    activeEntry?.expandedDockBehavior ??
                    ConversationExpandedDockBehavior.coverAll,
                sidebarCustomWidth: reportedCustomWidth,
                sidebarDefaultWidthBuilder: activeEntry?.defaultWidthBuilder,
                onSidebarWidthChanged: (w) => reportedCustomWidth = w,
                onCollapseSidebar: () => setState(state.collapse),
              );
            },
          ),
        );

        await tester.pumpWidget(buildHarness());
        await tester.pumpAndSettle();

        final statusBarFinder = find.byKey(
          const ValueKey('unified-status-bar'),
        );
        expect(tester.getRect(statusBarFinder).width, closeTo(1280, 1));
        expect(find.byKey(StudioDriverKeys.rightSidebar), findsNothing);
        final composerElement = tester.element(
          find.byKey(const ValueKey('unified-composer-field')),
        );
        final timelineElement = tester.element(
          find.byKey(const ValueKey('unified-reading-area')),
        );

        // Open sidebar in split mode.
        await tester.tap(find.byKey(StudioDriverKeys.rightSidebarToggle));
        await tester.pumpAndSettle();

        final sidebarRect = tester.getRect(
          find.byKey(StudioDriverKeys.rightSidebar),
        );
        final statusRect = tester.getRect(statusBarFinder);
        final footerRect = tester.getRect(
          find.byKey(const ValueKey('unified-footer-dock')),
        );
        final readingRect = tester.getRect(
          find.byKey(const ValueKey('unified-reading-area')),
        );

        expect(statusRect.width, closeTo(1280, 1));
        expect(sidebarRect.bottom, closeTo(statusRect.top, 1.0));
        expect(sidebarRect.width, closeTo(380, 1.0));
        expect(footerRect.right, lessThanOrEqualTo(sidebarRect.left + 1.0));
        expect(readingRect.right, lessThanOrEqualTo(sidebarRect.left + 1.0));
        expect(
          tester.element(find.byKey(const ValueKey('unified-composer-field'))),
          same(composerElement),
        );
        expect(
          tester.element(find.byKey(const ValueKey('unified-reading-area'))),
          same(timelineElement),
        );
        expect(composerController.text, '保留输入草稿');

        // Drag divider left to widen sidebar, then double-tap to reset.
        final divider = find.byKey(StudioDriverKeys.rightSidebarResizeHandle);
        await tester.drag(divider, const Offset(-80, 0));
        await tester.pumpAndSettle();
        final draggedWidth = tester
            .getRect(find.byKey(StudioDriverKeys.rightSidebar))
            .width;
        expect(draggedWidth, closeTo(460, 2.0));
        expect(reportedCustomWidth, closeTo(460, 2.0));

        // Double-tap resets to default width (380).
        await tester.tap(divider);
        await tester.pump(const Duration(milliseconds: 50));
        await tester.tap(divider);
        await tester.pumpAndSettle();
        expect(
          tester.getRect(find.byKey(StudioDriverKeys.rightSidebar)).width,
          closeTo(380, 2.0),
        );
        expect(reportedCustomWidth, isNull);

        // Semantics increase/decrease adjusts width by resizeStep (24px).
        final resizeSemantics = find.semantics.byLabel(
          tester.element(divider).l10n.rightSidebarResize,
        );
        tester.semantics.increase(resizeSemantics);
        await tester.pumpAndSettle();
        expect(
          tester.getRect(find.byKey(StudioDriverKeys.rightSidebar)).width,
          closeTo(404, 2.0),
        );
        tester.semantics.decrease(resizeSemantics);
        await tester.pumpAndSettle();
        expect(
          tester.getRect(find.byKey(StudioDriverKeys.rightSidebar)).width,
          closeTo(380, 2.0),
        );

        // Temporary panels remain available without duplicating status entries.
        await tester.tap(find.byTooltip('切换面板'));
        await tester.pumpAndSettle();
        await tester.tap(find.byKey(StudioDriverKeys.rightSidebarTab('file')));
        await tester.pumpAndSettle();
        expect(find.text('Markdown 文档内容'), findsOneWidget);
        await tester.tap(find.byKey(StudioDriverKeys.rightSidebarFileClose));
        await tester.pumpAndSettle();
        expect(find.byKey(StudioDriverKeys.rightSidebar), findsNothing);

        // Reopen & toggle coverAll full width, keeping status bar visible below.
        await tester.tap(find.byKey(StudioDriverKeys.rightSidebarToggle));
        await tester.pumpAndSettle();
        await tester.tap(find.byKey(StudioDriverKeys.rightSidebarExpandMode));
        await tester.pumpAndSettle();
        final fullSidebarRect = tester.getRect(
          find.byKey(StudioDriverKeys.rightSidebar),
        );
        expect(fullSidebarRect.width, closeTo(1280, 1.0));
        expect(fullSidebarRect.bottom, closeTo(statusRect.top, 1.0));
        expect(tester.getRect(statusBarFinder).width, closeTo(1280, 1.0));
      },
      semanticsEnabled: true,
    );

    testWidgets(
      'explicitly expanded plan keeps confirmation bar below and compresses confirmation left in split',
      (tester) async {
        await tester.binding.setSurfaceSize(const Size(1280, 800));
        addTearDown(() => tester.binding.setSurfaceSize(null));

        final state = ConversationSidebarState<String>()
          ..observePlan(
            identity: 'interaction:1',
            pending: true,
            pendingDefaultMode: ConversationSidebarLayoutMode.expanded,
          );

        await tester.pumpWidget(
          _zhApp(
            StatefulBuilder(
              builder: (context, setState) {
                final entry = ConversationSidebarPanelEntry(
                  kind: ConversationSidebarPanelKind.plan,
                  icon: Icons.description_outlined,
                  label: '实施计划',
                  badge: const PlanDetailStatusBadge(
                    status: PlanDetailStatus.awaitingConfirmation,
                  ),
                  defaultLayoutMode: ConversationSidebarLayoutMode.expanded,
                  expandedDockBehavior:
                      ConversationExpandedDockBehavior.keepFooterBelow,
                  defaultWidthBuilder: (w) => (w * 0.48).clamp(360.0, 620.0),
                  builder: (_) => const PlanDetailView(
                    identity: 'interaction:1',
                    body: Text('Full blueprint body'),
                  ),
                );
                final mode = state.layoutModeFor(
                  entry.kind,
                  defaultMode: entry.defaultLayoutMode,
                );
                return ConversationWorkspaceShell(
                  readingArea: const SizedBox.expand(),
                  footerDockBuilder: (_, _) => PlanConfirmationView(
                    interactionId: 'interaction:1',
                    available: true,
                    enabled: true,
                    error: null,
                    onSubmitRevision: (_) {},
                    onApprove: () {},
                  ),
                  sidebarBuilder: !state.isOpen
                      ? null
                      : (_, presentation) => ConversationRightSidebar(
                          entries: [entry],
                          activeKind: entry.kind,
                          presentation: presentation,
                          onSelectKind: (_) {},
                          onToggleLayoutMode: () => setState(
                            () => state.toggleLayoutMode(
                              entry.kind,
                              defaultMode: entry.defaultLayoutMode,
                            ),
                          ),
                          onCollapse: () => setState(state.collapse),
                        ),
                  sidebarExpanded:
                      state.isOpen &&
                      mode == ConversationSidebarLayoutMode.expanded,
                  expandedDockBehavior: entry.expandedDockBehavior,
                  sidebarDefaultWidthBuilder: entry.defaultWidthBuilder,
                  statusBar: Container(
                    key: const ValueKey('plan-status-bar'),
                    height: 38,
                    alignment: Alignment.centerRight,
                    child: ConversationSidebarToggleButton(
                      available: true,
                      expanded: state.isOpen,
                      onPressed: () => setState(
                        () => state.toggleSidebar(
                          availableOrder: const [
                            ConversationSidebarPanelKind.plan,
                          ],
                        ),
                      ),
                    ),
                  ),
                );
              },
            ),
          ),
        );
        await tester.pumpAndSettle();

        final sidebarRectExpanded = tester.getRect(
          find.byKey(StudioDriverKeys.rightSidebar),
        );
        final confirmRectExpanded = tester.getRect(
          find.byType(PlanConfirmationView),
        );
        final statusRect = tester.getRect(
          find.byKey(const ValueKey('plan-status-bar')),
        );
        expect(sidebarRectExpanded.width, closeTo(1280, 1.0));
        expect(confirmRectExpanded.width, closeTo(1280, 1.0));
        expect(
          sidebarRectExpanded.bottom,
          lessThanOrEqualTo(confirmRectExpanded.top + 1.0),
        );
        expect(confirmRectExpanded.bottom, closeTo(statusRect.top, 1.0));

        // Enter draft feedback and switch to split mode.
        await tester.enterText(
          find.byKey(StudioDriverKeys.planFeedbackInput),
          '请保留分栏输入',
        );
        final confirmState = tester.state(find.byType(PlanConfirmationView));
        await tester.tap(find.byKey(StudioDriverKeys.rightSidebarExpandMode));
        await tester.pumpAndSettle();

        final sidebarRectSplit = tester.getRect(
          find.byKey(StudioDriverKeys.rightSidebar),
        );
        final confirmRectSplit = tester.getRect(
          find.byType(PlanConfirmationView),
        );
        expect(
          confirmRectSplit.right,
          lessThanOrEqualTo(sidebarRectSplit.left + 1.0),
        );
        expect(sidebarRectSplit.bottom, closeTo(statusRect.top, 1.0));
        expect(confirmRectSplit.bottom, closeTo(statusRect.top, 1.0));
        expect(
          tester.state(find.byType(PlanConfirmationView)),
          same(confirmState),
        );
        expect(find.text('请保留分栏输入'), findsOneWidget);

        // Narrow window switches pending plan back to full-width reading above footer.
        await tester.binding.setSurfaceSize(const Size(640, 800));
        await tester.pumpAndSettle();
        expect(
          tester.getRect(find.byKey(StudioDriverKeys.rightSidebar)).width,
          closeTo(640, 1.0),
        );
        expect(
          tester.getRect(find.byType(PlanConfirmationView)).width,
          closeTo(640, 1.0),
        );
      },
    );

    testWidgets(
      'narrow viewport mounts coverAll overlay above status bar and closes via scrim or Escape',
      (tester) async {
        await tester.binding.setSurfaceSize(const Size(640, 800));
        addTearDown(() => tester.binding.setSurfaceSize(null));

        final state = ConversationSidebarState<String>()
          ..openPanel(ConversationSidebarPanelKind.todo);
        const todo = TimelineTodoListUpdate(
          callId: 'todo-narrow',
          items: [TimelineTodoItem(step: '检查窄窗浮层', status: 'inProgress')],
        );

        await tester.pumpWidget(
          _zhApp(
            StatefulBuilder(
              builder: (context, setState) => ConversationWorkspaceShell(
                readingArea: const SizedBox.expand(),
                footerDockBuilder: (_, _) => const SizedBox(height: 64),
                sidebarBuilder: !state.isOpen
                    ? null
                    : (_, presentation) => ConversationRightSidebar(
                        entries: [
                          ConversationSidebarPanelEntry(
                            kind: ConversationSidebarPanelKind.todo,
                            icon: Icons.checklist_outlined,
                            label: '待办',
                            builder: (_) => const Column(
                              children: [
                                TextField(
                                  key: ValueKey('overlay-focus-target'),
                                ),
                                Expanded(child: TodoPanel(todo: todo)),
                              ],
                            ),
                          ),
                        ],
                        activeKind: ConversationSidebarPanelKind.todo,
                        presentation: presentation,
                        onSelectKind: (_) {},
                        onCollapse: () => setState(state.collapse),
                      ),
                onCollapseSidebar: () => setState(state.collapse),
                statusBar: Container(
                  key: const ValueKey('narrow-status-bar'),
                  height: 38,
                  alignment: Alignment.centerRight,
                  child: ConversationSidebarToggleButton(
                    available: true,
                    expanded: state.isOpen,
                    onPressed: () => setState(
                      () => state.toggleSidebar(
                        availableOrder: const [
                          ConversationSidebarPanelKind.todo,
                        ],
                      ),
                    ),
                  ),
                ),
              ),
            ),
          ),
        );
        await tester.pumpAndSettle();

        final overlayRect = tester.getRect(
          find.byKey(StudioDriverKeys.rightSidebar),
        );
        final statusRect = tester.getRect(
          find.byKey(const ValueKey('narrow-status-bar')),
        );
        expect(overlayRect.width, closeTo(440, 1.0));
        expect(overlayRect.bottom, lessThanOrEqualTo(statusRect.top + 1.0));
        expect(
          find.byKey(StudioDriverKeys.rightSidebarOverlayScrim),
          findsOneWidget,
        );

        // Tap scrim closes overlay.
        await tester.tapAt(const Offset(40, 200));
        await tester.pumpAndSettle();
        expect(find.byKey(StudioDriverKeys.rightSidebar), findsNothing);

        // Reopen overlay, focus inside overlay, and press Escape to close.
        await tester.tap(find.byKey(StudioDriverKeys.rightSidebarToggle));
        await tester.pumpAndSettle();
        await tester.tap(find.byKey(const ValueKey('overlay-focus-target')));
        await tester.pumpAndSettle();
        await tester.sendKeyEvent(LogicalKeyboardKey.escape);
        await tester.pumpAndSettle();
        expect(find.byKey(StudioDriverKeys.rightSidebar), findsNothing);
      },
    );

    testWidgets(
      'Plan history reads the selected receipt and keeps the pending Plan and feedback isolated',
      (tester) async {
        await tester.binding.setSurfaceSize(const Size(1200, 900));
        addTearDown(() => tester.binding.setSurfaceSize(null));
        const threadId = 'thread-main';
        const pending = '# Current implementation\n\nCurrent pending body.';
        const old = '# Previous approval\n\nEarlier approved body.';
        const revised = '# Requested revision\n\nFrozen revision body.';
        final oldBytes = utf8.encode(old).length;
        final oldRef = ResourceContentRef(
          resourceId: '01930bd0-6100-7000-8000-000000000006',
          bytes: oldBytes,
          mediaType: 'text/markdown',
        );
        final oldRead = Completer<ResourceWindow>();
        final transport = RecordingDemoTransport()
          ..onFeedOpened = (feed) {
            feed.mapReset = (reset) => TimelineReset(
              items: [
                TimelinePlanResolution(
                  id: 'old-plan',
                  seq: 1,
                  decision: 'approved',
                  documentRef: oldRef,
                ),
                const TimelinePlanResolution(
                  id: 'revised-plan',
                  seq: 2,
                  decision: 'revisionRequested',
                  document: revised,
                  feedback: 'Keep the earlier notes',
                ),
                TimelineUserMessage(
                  id: 'plan-notes',
                  seq: 3,
                  channel: 'user',
                  text: 'Plan notes',
                  attachments: const [
                    {
                      'id': 'notes',
                      'modality': 'file',
                      'mediaType': 'text/markdown',
                      'byteSize': 0,
                      'filename': 'notes.md',
                    },
                  ],
                ),
              ],
              hasMoreOlder: false,
              revision: reset.revision,
            );
            feed.onReadResource = (_, _, _, _) => oldRead.future;
          };
        final graph = testAppGraph(
          transport: transport,
          statisticsFeed: const TestStatisticsFeedPort(),
          clientId: 'history-plan-sidebar',
        );
        await pumpClientFuture(tester, graph.client.bootstrap(), 'bootstrap');
        await pumpClientFuture(
          tester,
          (graph
                ..timeline.updateReadDemand(chatDemand)
                ..setConversationPageVisible(true))
              .client
              .directoryCommands
              .selectThread(threadId),
          'select thread',
        );
        transport.seedConversationState(
          threadId,
          (workspace) => workspace.copyWith(
            interactions: [
              const PendingInteraction(
                id: 'current-plan',
                threadId: threadId,
                turnId: 'current-turn',
                kind: InteractionKind.userInput,
                title: 'Current implementation',
                body: pending,
                payload: UserInputInteractionPayload(
                  questions: [
                    UserQuestionView(
                      id: agentSessionPlanConfirmationQuestionId,
                      header: 'Current implementation',
                      question: pending,

                      options: [],
                    ),
                  ],
                ),
              ),
            ],
            runtime: workspace.runtime.copyWith(
              plan: PlanRuntimeView(
                revision: 3,
                state: PlanRuntimePhase.awaitingConfirmation,
                updatedAt: DateTime.utc(2026, 4, 2),
                document: const PlanDocumentView(
                  version: 3,
                  markdown: pending,
                  contentHash: 'current-pending-plan',
                ),
              ),
            ),
            activity: null,
          ),
        );
        await tester.pumpWidget(
          ProviderScope(
            overrides: [appGraphProvider.overrideWithValue(graph)],
            child: _zhApp(const AgentWorkspacePane(threadId: threadId)),
          ),
        );
        final body = find.byKey(StudioDriverKeys.planDetailsMarkdown);
        String displayedPlan() => tester.widget<StudioMarkdown>(body).text;
        final sidebar = find.byKey(StudioDriverKeys.rightSidebar);
        final currentTab = find.byKey(StudioDriverKeys.rightSidebarTab('plan'));
        final historyTab = find.byKey(
          StudioDriverKeys.rightSidebarTab('planHistory'),
        );
        final divider = find.byKey(StudioDriverKeys.rightSidebarResizeHandle);
        final approve = find.byKey(StudioDriverKeys.planApprove);
        final feedbackInput = find.byKey(StudioDriverKeys.planFeedbackInput);
        final oldCard = find.byKey(
          StudioDriverKeys.timelinePlanReceipt('old-plan'),
        );
        final revisedCard = find.byKey(
          StudioDriverKeys.timelinePlanReceipt('revised-plan'),
        );
        await pumpClientUntil(
          tester,
          () => body.evaluate().isNotEmpty && approve.evaluate().isNotEmpty,
          'current pending Plan opens',
        );
        final feed = transport.feedFor(threadId);
        expect(displayedPlan(), pending);
        expect(divider, findsOneWidget);
        expect(
          tester.getRect(feedbackInput).right,
          lessThan(tester.getRect(sidebar).left),
        );
        expect(historyTab, findsNothing);
        expect(feed.resourceRequests, isEmpty);

        await tester.enterText(feedbackInput, 'Current draft feedback');
        final approvalElement = tester.element(approve);
        await pumpClientUntil(
          tester,
          () => oldCard.hitTestable().evaluate().isNotEmpty,
          'history card remains visible beside the current Plan',
        );
        expect(feed.resourceRequests, isEmpty);
        await tester.tap(oldCard);
        await pumpClientUntil(
          tester,
          () => feed.resourceRequests.isNotEmpty,
          'opening the old receipt requests its frozen body',
        );
        final request = feed.resourceRequests.single;
        expect(request.threadId, threadId);
        expect(request.resourceId, oldRef.resourceId);
        expect(request.offset, 0);
        expect(request.maxBytes, inInclusiveRange(1, 65536));
        expect(historyTab.hitTestable(), findsOneWidget);
        expect(currentTab, findsNothing);
        expect(divider, findsOneWidget);
        expect(displayedPlan(), isEmpty);
        expect(find.byType(LinearProgressIndicator), findsOneWidget);
        expect(
          find.byWidgetPredicate(
            (widget) => widget is StudioMarkdown && widget.text == pending,
          ),
          findsNothing,
        );
        expect(find.descendant(of: sidebar, matching: approve), findsNothing);

        await tester.tap(revisedCard);
        await tester.pump();
        expect(displayedPlan(), revised);
        expect(find.text('Keep the earlier notes'), findsOneWidget);
        oldRead.complete(
          ResourceWindow(offset: 0, text: old, totalBytes: oldBytes, eof: true),
        );
        await tester.pump();
        expect(displayedPlan(), revised);
        expect(feed.resourceRequests, hasLength(1));

        await tester.binding.setSurfaceSize(const Size(640, 900));
        await tester.pump();
        final scrim = find.byKey(StudioDriverKeys.rightSidebarOverlayScrim);
        expect(scrim, findsOneWidget);
        expect(divider, findsNothing);
        expect(displayedPlan(), revised);
        await tester.tapAt(const Offset(32, 200));
        await tester.pump();
        expect(sidebar, findsNothing);
        await tester.binding.setSurfaceSize(const Size(1200, 900));
        await tester.pump();

        await tester.tap(revisedCard);
        await tester.pump();
        expect(displayedPlan(), revised);
        expect(divider, findsOneWidget);
        await tester.tap(revisedCard);
        await tester.pump();
        expect(sidebar, findsNothing);
        await tester.tap(revisedCard);
        await tester.pump();
        expect(displayedPlan(), revised);

        await tester.tap(oldCard);
        await pumpClientUntil(
          tester,
          () => body.evaluate().isNotEmpty && displayedPlan() == old,
          'reopening the earlier receipt reads its own body',
        );
        expect(feed.resourceRequests.map((read) => read.resourceId), [
          oldRef.resourceId,
          oldRef.resourceId,
        ]);
        expect(find.text('Keep the earlier notes'), findsNothing);
        await tester.tap(revisedCard);
        await tester.pump();
        expect(displayedPlan(), revised);

        await tester.tap(find.byTooltip('切换面板'));
        await tester.pumpAndSettle();
        await tester.tap(currentTab);
        await pumpClientUntil(
          tester,
          () => body.evaluate().isNotEmpty && displayedPlan() == pending,
          'the pending tab returns to its own document',
        );
        expect(find.text('Current draft feedback'), findsOneWidget);
        expect(tester.element(approve), same(approvalElement));
        await tester.tap(find.byTooltip('切换面板'));
        await tester.pumpAndSettle();
        await tester.tap(historyTab);
        await tester.pumpAndSettle();
        expect(displayedPlan(), revised);
        await tester.tap(
          find.byKey(StudioDriverKeys.rightSidebarPlanHistoryClose),
        );
        await pumpClientUntil(
          tester,
          () => body.evaluate().isNotEmpty && displayedPlan() == pending,
          'closing history restores the pending tab',
        );
        expect(historyTab, findsNothing);
        expect(divider, findsOneWidget);
        expect(find.text('Current draft feedback'), findsOneWidget);

        final notesCard = find.descendant(
          of: find.byKey(StudioDriverKeys.timelineRow('plan-notes')),
          matching: find.text('notes.md'),
        );
        final closeHistory = find.byKey(
          StudioDriverKeys.rightSidebarPlanHistoryClose,
        );
        final closeFile = find.byKey(StudioDriverKeys.rightSidebarFileClose);
        final filePanel = find.byType(FileReadingPanel);
        final historyFeedback = find.text('Keep the earlier notes');
        for (final (firstCard, secondCard, closeFirst, closeSecond, shown) in [
          (revisedCard, notesCard, closeHistory, closeFile, filePanel),
          (notesCard, revisedCard, closeFile, closeHistory, historyFeedback),
        ]) {
          await tester.tap(firstCard);
          await tester.pump();
          await tester.tap(secondCard);
          await tester.pump();
          expect(shown, findsOneWidget);

          await tester.tap(find.byTooltip('切换面板'));
          await tester.pumpAndSettle();
          await tester.tap(closeFirst);
          await tester.pumpAndSettle();
          expect(closeFirst, findsNothing);
          expect(shown, findsOneWidget);
          expect(find.text('Current draft feedback'), findsOneWidget);

          await tester.tap(closeSecond);
          await tester.pump();
          expect(sidebar, findsOneWidget);
          expect(closeSecond, findsNothing);
          await pumpClientUntil(
            tester,
            () => body.evaluate().isNotEmpty && displayedPlan() == pending,
            'closing both temporary tabs returns to the pending Plan',
          );
          expect(tester.element(approve), same(approvalElement));
          expect(find.text('Current draft feedback'), findsOneWidget);
        }

        await tester.pumpWidget(const SizedBox.shrink());
        await pumpClientFuture(
          tester,
          graph.close(budget: ClientCloseBudget(const Duration(seconds: 5))),
          'close Plan history workspace',
        );
      },
    );
  });

  group('ACP unified sidebar connector', () {
    testWidgets(
      'ACP remount restores the pending Plan selection and releases temporary files',
      (tester) async {
        await tester.binding.setSurfaceSize(const Size(1280, 800));
        addTearDown(() => tester.binding.setSurfaceSize(null));
        final harness = await AcpComponentHarness.create();
        addTearDown(() => harness.close(tester));
        final second = await harness.openSecondConversation();
        final firstId = harness.owner.state.target!.threadId;
        final secondId = second.owner.state.target!.threadId;

        Future<void> showPage(String threadId) => tester.pumpWidget(
          harness.scope(
            AcpWorkspaceConnector(key: ValueKey(threadId), threadId: threadId),
          ),
        );

        await showPage(firstId);
        await tester.pumpAndSettle();
        harness.emit(
          AcpWorkflowStateUpdatedEventView(
            AcpWorkflowStateView(
              modeId: 'mode.auto',
              plan: PlanRuntimeView(
                revision: 1,
                state: PlanRuntimePhase.awaitingConfirmation,
                updatedAt: DateTime.utc(2026),
                document: const PlanDocumentView(
                  version: 1,
                  markdown: '# Awaiting a decision',
                  contentHash: 'resident-plan',
                ),
              ),
              pendingInteraction: const AcpPendingPlanConfirmationView('plan'),
            ),
          ),
        );
        harness.entry(
          AcpMessageEntryChangeView(
            index: 0,
            part: 0,
            kind: AcpEntryKindView.text,
            chunks: const [
              AcpContentChunkView(
                content: AcpEmbeddedResourceView(
                  resource: AcpTextResourceContentsView(
                    uri: 'file:///docs/notes.md',
                    mimeType: 'text/markdown',
                    text: '# Temporary notes',
                  ),
                ),
              ),
            ],
          ),
        );
        await tester.pumpAndSettle();

        final sidebar = find.byKey(StudioDriverKeys.rightSidebar);
        final toggle = find.byKey(StudioDriverKeys.rightSidebarToggle);
        final collapse = find.byKey(StudioDriverKeys.rightSidebarCollapse);
        final divider = find.byKey(StudioDriverKeys.rightSidebarResizeHandle);
        final plan = find.byType(PlanDetailView);
        final file = find.byType(FileReadingPanel);
        final openNotes = find.byKey(
          const ValueKey('acp-open-markdown:file:///docs/notes.md'),
        );
        final ownerProvider = acpConversationOwnerProvider(firstId);
        void expectSplitPlan() {
          expect(plan, findsOneWidget);
          expect(divider, findsOneWidget);
          expect(file, findsNothing);
        }

        Future<void> remountFirst() async {
          await showPage(secondId);
          final container = ProviderScope.containerOf(
            tester.element(find.byType(AcpWorkspaceConnector)),
          );
          await pumpClientUntil(
            tester,
            () => !container.read(ownerProvider.exists),
            'dispose the departed page provider while its Client owner stays',
          );
          expect(
            harness.client.acpSessions.conversationForThread(firstId),
            same(harness.owner),
          );
          await showPage(firstId);
          expect(
            sidebar,
            findsNothing,
            reason: 'reattachment is still loading',
          );
          expect(toggle, findsNothing);
          await tester.pumpAndSettle();
        }

        expectSplitPlan();
        await remountFirst();
        expectSplitPlan();

        await tester.tap(collapse);
        await tester.pumpAndSettle();
        await remountFirst();
        expect(sidebar, findsNothing);
        await tester.tap(toggle);
        await tester.pumpAndSettle();
        expectSplitPlan();

        for (final wasOpen in [true, false]) {
          if (!wasOpen) {
            await tester.tap(collapse);
            await tester.pumpAndSettle();
          }
          await tester.ensureVisible(openNotes);
          await tester.tap(openNotes);
          await tester.pumpAndSettle();
          final request = tester.widget<FileReadingPanel>(file).request;
          expect(request.isActive(), isTrue);
          expect(
            find.textContaining('Temporary notes', findRichText: true),
            findsOneWidget,
          );

          await remountFirst();
          expect(request.isActive(), isFalse);
          if (!wasOpen) {
            expect(sidebar, findsNothing);
            await tester.tap(toggle);
            await tester.pumpAndSettle();
          }
          expectSplitPlan();
        }

        harness.emit(
          const AcpWorkflowStateUpdatedEventView(
            AcpWorkflowStateView(modeId: 'mode.auto'),
          ),
        );
        await tester.pumpAndSettle();
        expect(sidebar, findsNothing);
        expect(find.byType(PlanConfirmationView), findsNothing);
        await tester.tap(toggle);
        await tester.pumpAndSettle();
        expect(
          find.byKey(StudioDriverKeys.rightSidebarTab('workflow')),
          findsOneWidget,
        );
        expect(plan, findsNothing);
        expect(
          harness.port.calls.where((call) => call.$1 == 'open'),
          hasLength(2),
        );
      },
    );

    testWidgets(
      'host Plan keeps its feedback and layout through a failed decision',
      (tester) async {
        const wide = Size(1280, 800);
        await tester.binding.setSurfaceSize(wide);
        addTearDown(() => tester.binding.setSurfaceSize(null));
        final harness = await AcpComponentHarness.create();
        addTearDown(() => harness.close(tester));
        await tester.pumpWidget(
          harness.scope(const AcpWorkspaceConnector(threadId: 'thread')),
        );
        await tester.pumpAndSettle();

        void publishPlan(int revision, String? pendingId) {
          harness.emit(
            AcpWorkflowStateUpdatedEventView(
              AcpWorkflowStateView(
                modeId: 'mode.auto',
                plan: PlanRuntimeView(
                  revision: revision,
                  state: pendingId == null
                      ? PlanRuntimePhase.approved
                      : PlanRuntimePhase.awaitingConfirmation,
                  updatedAt: DateTime.utc(2026),
                  document: PlanDocumentView(
                    version: revision,
                    markdown: '# Host plan\n\nDocument revision $revision.',
                    contentHash: 'revision-$revision',
                  ),
                ),
                pendingInteraction: pendingId == null
                    ? null
                    : AcpPendingPlanConfirmationView(pendingId),
              ),
            ),
          );
        }

        final sidebar = find.byKey(StudioDriverKeys.rightSidebar);
        final feedback = find.byKey(StudioDriverKeys.planFeedbackInput);
        final layout = find.byKey(StudioDriverKeys.rightSidebarExpandMode);
        final collapse = find.byKey(StudioDriverKeys.rightSidebarCollapse);
        final restore = find.byKey(StudioDriverKeys.rightSidebarToggle);
        final revise = find.byKey(StudioDriverKeys.planSubmitRevision);
        final approve = find.byKey(StudioDriverKeys.planApprove);
        final error = find.byKey(StudioDriverKeys.planFeedbackError);
        final composer = find.byType(AcpConversationComposerView);
        final confirmation = find.byType(PlanConfirmationView);

        publishPlan(1, 'first');
        await tester.pumpAndSettle();
        expect(
          tester.getRect(feedback).right,
          lessThan(tester.getRect(sidebar).left),
        );
        expect(find.byType(PlanDetailView), findsOneWidget);
        expect(composer, findsNothing);
        final originalConfirmation = tester.state(confirmation);
        await tester.enterText(feedback, 'Keep the scope narrow.');
        await tester.tap(layout);
        await tester.pumpAndSettle();
        expect(
          tester.getRect(sidebar).bottom,
          lessThan(tester.getRect(feedback).top),
        );
        await tester.tap(layout);
        await tester.pumpAndSettle();

        final attempt = Completer<void>();
        harness.port.hostInteractionAnswerResult = attempt;
        await tester.tap(revise);
        await tester.pump();
        expect(tester.widget<OutlinedButton>(revise).onPressed, isNull);
        final request =
            harness.port.calls
                    .where((call) => call.$1 == 'answerHostInteraction')
                    .single
                    .$2
                as AcpHostInteractionAnswerRequestView;
        expect(request.target, harness.owner.state.target);
        expect(request.interactionId, 'first');
        expect(
          (request.answer as AcpHostRevisePlanView).feedback,
          'Keep the scope narrow.',
        );

        attempt.completeError(
          AcpBusinessFailureView(
            kind: AcpBusinessFailureKindView.rpc,
            message: 'Decision was rejected.',
          ),
        );
        await tester.pumpAndSettle();
        expect(tester.widget<Text>(error).data, 'Decision was rejected.');
        expect(tester.widget<OutlinedButton>(revise).onPressed, isNotNull);
        await tester.tap(collapse);
        await tester.pumpAndSettle();
        publishPlan(2, 'first');
        await tester.pumpAndSettle();
        expect(sidebar, findsNothing);
        expect(tester.state(confirmation), same(originalConfirmation));
        expect(
          tester.widget<TextField>(feedback).controller!.text,
          'Keep the scope narrow.',
        );
        expect(tester.widget<Text>(error).data, 'Decision was rejected.');

        await tester.tap(restore);
        await tester.pumpAndSettle();
        expect(
          tester.getRect(feedback).right,
          lessThan(tester.getRect(sidebar).left),
        );
        expect(
          find.textContaining('Document revision 2', findRichText: true),
          findsOneWidget,
        );
        await tester.binding.setSurfaceSize(const Size(640, 800));
        await tester.pumpAndSettle();
        expect(tester.getSize(sidebar).width, 640);
        expect(
          tester.getRect(sidebar).bottom,
          lessThan(tester.getRect(feedback).top),
        );
        expect(tester.state(confirmation), same(originalConfirmation));
        await tester.binding.setSurfaceSize(wide);
        await tester.pumpAndSettle();
        expect(
          tester.getRect(feedback).right,
          lessThan(tester.getRect(sidebar).left),
        );

        publishPlan(3, 'second');
        await tester.pumpAndSettle();
        expect(
          tester.getRect(feedback).right,
          lessThan(tester.getRect(sidebar).left),
        );
        expect(tester.widget<TextField>(feedback).controller!.text, isEmpty);
        expect(error, findsNothing);
        harness.port.hostInteractionAnswerResult = null;
        await tester.tap(approve);
        await tester.pump();
        expect(tester.widget<FilledButton>(approve).onPressed, isNull);
        final approved =
            harness.port.calls.last.$2 as AcpHostInteractionAnswerRequestView;
        expect(approved.target, request.target);
        expect(approved.interactionId, 'second');
        expect(approved.answer, isA<AcpHostApprovePlanView>());
        publishPlan(3, null);
        await tester.pumpAndSettle();
        expect(confirmation, findsNothing);
        expect(composer, findsOneWidget);
      },
    );

    testWidgets(
      'guards uninitialized host plan, opens initialized plan and steps in sidebar, and opens embedded markdown resource',
      (tester) async {
        await tester.binding.setSurfaceSize(const Size(1280, 800));
        addTearDown(() => tester.binding.setSurfaceSize(null));

        final harness = await AcpComponentHarness.create();
        await tester.pumpWidget(
          harness.scope(
            const SizedBox.expand(
              child: AcpWorkspaceConnector(threadId: 'thread'),
            ),
          ),
        );
        await tester.pumpAndSettle();

        harness.emit(
          const AcpInitializedEventView(
            AcpAgentCapabilitiesView(
              image: false,
              audio: false,
              embeddedContext: true,
              loadSession: true,
              listSessions: true,
              resumeSession: true,
            ),
          ),
        );
        // Uninitialized sentinel host plan (`revision == 0 && document == null`)
        // must not expose a Plan tab or status bar pill.
        harness.emit(
          AcpWorkflowStateUpdatedEventView(
            AcpWorkflowStateView(
              modeId: 'mode.auto',
              modeDisplayName: '自动',
              plan: PlanRuntimeView(
                revision: 0,
                state: PlanRuntimePhase.drafting,
                updatedAt: DateTime.utc(2026),
              ),
            ),
          ),
        );
        await tester.pumpAndSettle();

        expect(find.byKey(StudioDriverKeys.statusPlanEntry), findsNothing);
        expect(find.byKey(StudioDriverKeys.rightSidebarToggle), findsOneWidget);

        // Emit initialized host MCP plan + ACP steps + embedded Markdown resource.
        harness.emit(
          AcpWorkflowStateUpdatedEventView(
            AcpWorkflowStateView(
              modeId: 'mode.auto',
              modeDisplayName: '自动',
              plan: PlanRuntimeView(
                revision: 1,
                state: PlanRuntimePhase.approved,
                updatedAt: DateTime.utc(2026),
                document: const PlanDocumentView(
                  version: 1,
                  markdown: '# ACP Host Plan\n\nAligned with Native sidebar.',
                  contentHash: 'acp-plan-h1',
                ),
              ),
            ),
          ),
        );
        harness.update(
          AcpPlanView(
            entries: const [
              AcpPlanEntryView(
                content: '准备统一工作区外壳',
                priority: AcpPlanPriorityView.high,
                status: AcpPlanStatusView.completed,
              ),
              AcpPlanEntryView(
                content: '迁入 ACP 执行步骤',
                priority: AcpPlanPriorityView.medium,
                status: AcpPlanStatusView.inProgress,
              ),
            ],
          ),
        );
        harness.entry(
          AcpMessageEntryChangeView(
            index: 0,
            part: 0,
            kind: AcpEntryKindView.text,
            chunks: const [
              AcpContentChunkView(
                content: AcpEmbeddedResourceView(
                  resource: AcpTextResourceContentsView(
                    uri: 'file:///docs/spec.md',
                    mimeType: 'text/markdown',
                    text: '# Spec Preview\n\nOpened inside unified sidebar.',
                  ),
                ),
              ),
            ],
          ),
        );
        await tester.pumpAndSettle();

        // Open host Plan via status bar pill.
        expect(find.byKey(StudioDriverKeys.statusPlanEntry), findsOneWidget);
        await tester.tap(find.byKey(StudioDriverKeys.statusPlanEntry));
        await tester.pumpAndSettle();
        expect(
          tester
              .widget<Text>(find.byKey(StudioDriverKeys.planDetailsStatus))
              .data,
          '已批准',
        );
        expect(
          find.textContaining('ACP Host Plan', findRichText: true),
          findsOneWidget,
        );
        expect(
          tester.getRect(find.byKey(StudioDriverKeys.rightSidebar)).width,
          lessThan(1280),
        );

        // Toggle steps panel via status bar steps pill.
        expect(
          find.byKey(const ValueKey('acp-plan-status-pill')),
          findsOneWidget,
        );
        await tester.tap(find.byKey(const ValueKey('acp-plan-status-pill')));
        await tester.pumpAndSettle();
        expect(find.byType(AcpPlanPanel), findsOneWidget);
        expect(find.text('迁入 ACP 执行步骤'), findsOneWidget);

        // Verify left composer is compressed alongside the right sidebar.
        final sidebarRect = tester.getRect(
          find.byKey(StudioDriverKeys.rightSidebar),
        );
        final statusBarRect = tester.getRect(find.byType(AcpStatusBarView));
        final composerRect = tester.getRect(
          find.byType(AcpConversationComposerView),
        );
        expect(statusBarRect.width, closeTo(1280, 1.0));
        expect(sidebarRect.bottom, closeTo(statusBarRect.top, 1.0));
        expect(composerRect.right, lessThanOrEqualTo(sidebarRect.left + 1.0));

        // Open embedded Markdown resource in unified sidebar.
        await tester.tap(
          find.byKey(const ValueKey('acp-open-markdown:file:///docs/spec.md')),
        );
        await tester.pumpAndSettle();
        expect(find.text('spec.md'), findsWidgets);
        expect(
          find.textContaining('Spec Preview', findRichText: true),
          findsOneWidget,
        );

        await harness.close(tester);
      },
    );
  });
}

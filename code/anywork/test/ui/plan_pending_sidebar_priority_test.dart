import 'package:anywork/src/app/theme/material3_theme.dart';
import 'package:anywork/src/features/conversation/interactions/views/plan_confirmation_view.dart';
import 'package:anywork/src/features/conversation/timeline/views/plan_detail_view.dart';
import 'package:anywork/src/features/conversation/workspace/conversation_workspace.dart';
import 'package:anywork/src/l10n/app_localizations.dart';
import 'package:anywork/src/shared/studio_driver_keys.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:material_ui/material_ui.dart';

void main() {
  final sidebar = find.byKey(StudioDriverKeys.rightSidebar);
  final planTab = find.byKey(StudioDriverKeys.rightSidebarTab('plan'));
  final fileTab = find.byKey(StudioDriverKeys.rightSidebarTab('file'));
  final divider = find.byKey(StudioDriverKeys.rightSidebarResizeHandle);
  final approve = find.byKey(StudioDriverKeys.planApprove);
  final expandMode = find.byKey(StudioDriverKeys.rightSidebarExpandMode);
  final collapse = find.byKey(StudioDriverKeys.rightSidebarCollapse);

  testWidgets('列表 → 待决自动优先 → 调全宽 → 完成后列表恢复', (tester) async {
    await tester.binding.setSurfaceSize(const Size(1280, 800));
    addTearDown(() => tester.binding.setSurfaceSize(null));
    final harness = _WorkspaceHarness();
    await _pumpWorkspace(tester, harness);
    harness.workspaceKey.currentState!.openAgentList();
    await tester.pumpAndSettle();
    expect(find.text('agent-list'), findsOneWidget);

    harness.publishPending('interaction-1');
    await tester.pumpAndSettle();

    expect(planTab, findsOneWidget);
    expect(find.text('agent-list'), findsNothing);
    expect(approve, findsOneWidget);
    expect(find.descendant(of: sidebar, matching: approve), findsNothing);
    expect(divider, findsOneWidget);
    expect(
      tester.getRect(approve).right,
      lessThan(tester.getRect(sidebar).left),
    );

    // 调全宽仍是在阅读计划：批准入口仍在下方，决定后仍要恢复列表。
    await tester.tap(expandMode);
    await tester.pumpAndSettle();
    expect(tester.getRect(sidebar).width, closeTo(1280, 1.0));
    expect(approve.hitTestable(), findsOneWidget);

    harness.publishResolved('plan-2');
    await tester.pumpAndSettle();

    expect(find.text('agent-list'), findsOneWidget);
    expect(planTab, findsNothing);
    expect(approve, findsNothing);
    expect(divider, findsOneWidget);
  });

  testWidgets('先打开文件后收到新待确认计划：自动优先，结束后恢复文件面板', (tester) async {
    await tester.binding.setSurfaceSize(const Size(1280, 800));
    addTearDown(() => tester.binding.setSurfaceSize(null));
    final harness = _WorkspaceHarness();
    await _pumpWorkspace(tester, harness);
    await tester.tap(find.byKey(const ValueKey('open-file')));
    await tester.pumpAndSettle();
    expect(find.text('file-body'), findsOneWidget);

    harness.publishPending('interaction-1');
    await tester.pumpAndSettle();
    expect(planTab, findsOneWidget);
    expect(find.text('file-body'), findsNothing);
    expect(approve, findsOneWidget);

    harness.publishResolved('plan-2');
    await tester.pumpAndSettle();

    expect(fileTab, findsOneWidget);
    expect(find.text('file-body'), findsOneWidget);
    expect(approve, findsNothing);
  });

  testWidgets('窄窗收到新待确认计划：全宽阅读并保留下方反馈栏', (tester) async {
    await tester.binding.setSurfaceSize(const Size(640, 800));
    addTearDown(() => tester.binding.setSurfaceSize(null));
    final harness = _WorkspaceHarness();
    harness.publishPending('interaction-1');
    await _pumpWorkspace(tester, harness);

    expect(planTab, findsOneWidget);
    expect(divider, findsNothing);
    expect(tester.getRect(sidebar).width, closeTo(640, 1.0));
    expect(approve.hitTestable(), findsOneWidget);
    expect(
      tester.getRect(sidebar).bottom,
      lessThanOrEqualTo(tester.getRect(approve).top + 1.0),
    );
  });

  testWidgets('同一交互不重开，缩放不重开，重新提请才再次打开', (tester) async {
    await tester.binding.setSurfaceSize(const Size(1280, 800));
    addTearDown(() => tester.binding.setSurfaceSize(null));
    final harness = _WorkspaceHarness();
    harness.publishPending('interaction-1');
    await _pumpWorkspace(tester, harness);
    expect(planTab, findsOneWidget);

    await tester.tap(collapse);
    await tester.pumpAndSettle();
    expect(sidebar, findsNothing);

    harness.rebuild();
    await tester.pumpAndSettle();
    await tester.binding.setSurfaceSize(const Size(640, 800));
    await tester.pumpAndSettle();
    await tester.binding.setSurfaceSize(const Size(1280, 800));
    await tester.pumpAndSettle();
    expect(sidebar, findsNothing);

    harness.publishPending('interaction-2');
    await tester.pumpAndSettle();

    expect(planTab, findsOneWidget);
    expect(approve, findsOneWidget);
  });

  testWidgets('非待确认计划不自动打开右栏', (tester) async {
    await tester.binding.setSurfaceSize(const Size(1280, 800));
    addTearDown(() => tester.binding.setSurfaceSize(null));
    final harness = _WorkspaceHarness();
    harness.publishResolved('plan-1');
    await _pumpWorkspace(tester, harness);
    harness.publishResolved('plan-2');
    await tester.pumpAndSettle();

    expect(sidebar, findsNothing);
  });

  testWidgets('自动打开后手动切回文件：待决结束尊重手动选择', (tester) async {
    await tester.binding.setSurfaceSize(const Size(1280, 800));
    addTearDown(() => tester.binding.setSurfaceSize(null));
    final harness = _WorkspaceHarness();
    await _pumpWorkspace(tester, harness);
    await tester.tap(find.byKey(const ValueKey('open-file')));
    await tester.pumpAndSettle();

    harness.publishPending('interaction-1');
    await tester.pumpAndSettle();
    expect(planTab, findsOneWidget);

    await tester.tap(find.byKey(const ValueKey('open-file')));
    await tester.pumpAndSettle();
    expect(fileTab, findsOneWidget);

    harness.publishResolved('plan-2');
    await tester.pumpAndSettle();

    expect(fileTab, findsOneWidget);
    expect(find.text('file-body'), findsOneWidget);
  });

  testWidgets('恢复目标面板消失时不留空白边栏', (tester) async {
    await tester.binding.setSurfaceSize(const Size(1280, 800));
    addTearDown(() => tester.binding.setSurfaceSize(null));
    final harness = _WorkspaceHarness();
    await _pumpWorkspace(tester, harness);
    harness.workspaceKey.currentState!.openAgentList();
    await tester.pumpAndSettle();

    harness.publishPending('interaction-1');
    await tester.pumpAndSettle();
    expect(planTab, findsOneWidget);

    harness.publishResolved('plan-2', agentPanelsAvailable: false);
    await tester.pumpAndSettle();

    expect(sidebar, findsNothing);
  });
}

Future<void> _pumpWorkspace(
  WidgetTester tester,
  _WorkspaceHarness harness,
) async {
  await tester.pumpWidget(harness.build());
  await tester.pumpAndSettle();
}

/// 用共享的会话工作区真实组件驱动右栏，不复制任何计划业务状态。
final class _WorkspaceHarness {
  _WorkspaceHarness() : workspaceKey = GlobalKey<ConversationWorkspaceState>();

  final GlobalKey<ConversationWorkspaceState> workspaceKey;
  void Function(VoidCallback)? _setState;

  ConversationWorkspacePlan? _plan;
  String _interactionId = 'interaction-1';
  bool agentPanelsAvailable = true;

  /// 发布一个待确认交互；[id] 即真实交互身份。
  void publishPending(String id) {
    _interactionId = id;
    _plan = _planFor(id, pending: true);
    rebuild();
  }

  /// 结束待决交互，保留只读计划入口。
  void publishResolved(String identity, {bool? agentPanelsAvailable}) {
    if (agentPanelsAvailable != null) {
      this.agentPanelsAvailable = agentPanelsAvailable;
    }
    _plan = _planFor(identity, pending: false);
    rebuild();
  }

  void rebuild() => _setState?.call(() {});

  ConversationWorkspacePlan _planFor(
    String identity, {
    required bool pending,
  }) => ConversationWorkspacePlan(
    identity: identity,
    badge: PlanDetailStatusBadge(
      status: pending
          ? PlanDetailStatus.awaitingConfirmation
          : PlanDetailStatus.approved,
    ),
    pending: pending,
    builder: (_) =>
        PlanDetailView(identity: identity, body: const Text('plan-body')),
  );

  Widget build() => _zhApp(
    StatefulBuilder(
      builder: (context, setState) {
        _setState = setState;
        return ConversationWorkspace(
          key: workspaceKey,
          threadId: 'thread',
          readingBuilder: (_, sidebar) => Column(
            children: [
              TextButton(
                key: const ValueKey('open-file'),
                onPressed: () => sidebar.openFile(
                  ConversationWorkspaceFile(
                    identity: 'notes',
                    filename: 'notes.md',
                    isCurrent: () => true,
                    builder: (_) => const Text('file-body'),
                  ),
                ),
                child: const Text('open-file'),
              ),
              const Expanded(child: Text('timeline')),
            ],
          ),
          footerDockBuilder: (_, _, _) => _plan?.pending ?? false
              ? PlanConfirmationView(
                  interactionId: _interactionId,
                  available: true,
                  enabled: true,
                  error: null,
                  onSubmitRevision: (_) {},
                  onApprove: () {},
                )
              : const SizedBox(height: 64, child: Text('composer')),
          statusBarBuilder: (_, _) =>
              const SizedBox(height: 38, child: Text('status')),
          agentInfoPanel: agentPanelsAvailable
              ? (_) => const Text('agent-info')
              : null,
          agentListPanel: agentPanelsAvailable
              ? (_, _) => const Text('agent-list')
              : null,
          plan: _plan,
        );
      },
    ),
  );
}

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

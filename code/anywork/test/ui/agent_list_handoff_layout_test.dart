import 'package:anywork/src/app/theme/material3_theme.dart';
import 'package:anywork/src/features/conversation/workspace/conversation_workspace.dart';
import 'package:anywork/src/l10n/app_localizations.dart';
import 'package:anywork/src/shared/studio_driver_keys.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:material_ui/material_ui.dart';

const _target = 'thread-target';

Finder get _list => find.text('agent-list-panel');

Finder get _scrim => find.byKey(StudioDriverKeys.rightSidebarOverlayScrim);

Widget _app(Widget child) => MaterialApp(
  theme: pureStudioTheme(),
  locale: const Locale('zh'),
  localizationsDelegates: [
    AppLocalizations.delegate,
    ...GlobalMaterialLocalizations.delegates,
  ],
  supportedLocales: AppLocalizations.supportedLocales,
  home: Scaffold(body: child),
);

/// 目标线程的工作区：成员列表面板只渲染一个可识别标记。
Widget _workspace({
  required GlobalKey<ConversationWorkspaceState> key,
  String? handoff,
  required VoidCallback onApplied,
}) => _app(
  ConversationWorkspace(
    key: key,
    threadId: _target,
    agentListPanel: (_, _) => const Text('agent-list-panel'),
    agentInfoPanel: (_) => const Text('agent-info-panel'),
    agentListHandoff: handoff,
    onAgentListHandoffApplied: onApplied,
    readingBuilder: (_, _) => const Text('timeline'),
    footerDockBuilder: (_, _, _) => const SizedBox.shrink(),
    statusBarBuilder: (_, _) => const SizedBox.shrink(),
  ),
);

void main() {
  testWidgets('宽屏并排：成功进入目标会话后实际显示成员列表', (tester) async {
    await tester.binding.setSurfaceSize(const Size(1200, 800));
    addTearDown(() => tester.binding.setSurfaceSize(null));
    final key = GlobalKey<ConversationWorkspaceState>();
    var applied = 0;

    await tester.pumpWidget(_workspace(key: key, onApplied: () => applied++));
    expect(_list, findsNothing);

    await tester.pumpWidget(
      _workspace(key: key, handoff: _target, onApplied: () => applied++),
    );
    await tester.pump();
    expect(_list, findsOneWidget);
    // 与 shell 一致：达到并排阈值时不走窄窗浮层。
    expect(_scrim, findsNothing);
    expect(applied, greaterThan(0), reason: '承接后清除意图');
  });

  testWidgets('窄屏覆盖：成功进入目标会话后关闭右栏', (tester) async {
    await tester.binding.setSurfaceSize(const Size(400, 800));
    addTearDown(() => tester.binding.setSurfaceSize(null));
    final key = GlobalKey<ConversationWorkspaceState>();
    var applied = 0;

    await tester.pumpWidget(_workspace(key: key, onApplied: () => applied++));
    key.currentState!.openAgentList();
    await tester.pump();
    expect(_list, findsOneWidget);
    // 智能体面板默认 coverAll：窄窗由 shell 以停靠浮层呈现。
    expect(_scrim, findsOneWidget);

    await tester.pumpWidget(
      _workspace(key: key, handoff: _target, onApplied: () => applied++),
    );
    await tester.pump();
    expect(_list, findsNothing);
    expect(_scrim, findsNothing);
  });

  testWidgets('并排阈值边界与 shell 判定一致', (tester) async {
    addTearDown(() => tester.binding.setSurfaceSize(null));
    const threshold = ConversationWorkspaceShell.sideBySideThreshold;
    for (final (width, keepsList) in [
      (threshold, true),
      (threshold - 1, false),
    ]) {
      await tester.binding.setSurfaceSize(Size(width, 800));
      final key = GlobalKey<ConversationWorkspaceState>();
      await tester.pumpWidget(
        _workspace(key: key, handoff: _target, onApplied: () {}),
      );
      await tester.pump();
      expect(
        _list,
        keepsList ? findsOneWidget : findsNothing,
        reason: '可用宽度 $width',
      );
    }
  });

  testWidgets('宽屏全宽展开：成功进入目标会话后关闭右栏', (tester) async {
    await tester.binding.setSurfaceSize(const Size(1200, 800));
    addTearDown(() => tester.binding.setSurfaceSize(null));
    final key = GlobalKey<ConversationWorkspaceState>();
    var applied = 0;

    await tester.pumpWidget(_workspace(key: key, onApplied: () => applied++));
    key.currentState!.openAgentList();
    await tester.pump();
    expect(_list, findsOneWidget);
    await tester.tap(find.byKey(StudioDriverKeys.rightSidebarExpandMode));
    await tester.pump();
    expect(_list, findsOneWidget);
    expect(_scrim, findsNothing);

    await tester.pumpWidget(
      _workspace(key: key, handoff: _target, onApplied: () => applied++),
    );
    await tester.pump();
    expect(_list, findsNothing);
  });
}

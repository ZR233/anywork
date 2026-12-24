import 'package:anywork/src/app/theme/material3_theme.dart';
import 'package:anywork/src/features/shell/sidebar/sidebar_views.dart';
import 'package:anywork/src/l10n/app_localizations.dart';
import 'package:anywork_client/models.dart' show StudioProject;
import 'package:flutter/widget_previews.dart';
import 'package:material_ui/material_ui.dart';

/// The project's real sidebar row owns the "..." menu and its anchored overlay.
/// Preview actions remain local: no project command, clipboard or routing.
@Preview(name: '项目行 / 更多菜单', group: '设置 · 全局与项目', size: Size(1100, 740))
Widget projectSettingsMenuPreview() => const _ProjectMenuPreview();

class _ProjectMenuPreview extends StatefulWidget {
  const _ProjectMenuPreview();

  @override
  State<_ProjectMenuPreview> createState() => _ProjectMenuPreviewState();
}

class _ProjectMenuPreviewState extends State<_ProjectMenuPreview> {
  static const _project = StudioProject(
    id: 'project-sample',
    name: '设计工作台',
    path: '/work/design-studio',
  );

  bool _expanded = true;
  bool _pinned = false;

  void _onAction(BuildContext menuContext, SidebarProjectAction action) {
    if (action == SidebarProjectAction.pin) {
      setState(() => _pinned = !_pinned);
    }
    final message = switch (action) {
      SidebarProjectAction.settings => '打开“设计工作台”的项目设置',
      SidebarProjectAction.pin => _pinned ? '已置顶项目' : '已取消置顶',
      SidebarProjectAction.copyPath => '复制项目路径',
      SidebarProjectAction.close => '关闭项目',
      SidebarProjectAction.retryRecovery => '重试恢复',
    };
    ScaffoldMessenger.of(menuContext)
      ..hideCurrentSnackBar()
      ..showSnackBar(SnackBar(content: Text(message)));
  }

  @override
  Widget build(BuildContext context) {
    const locale = Locale('zh');
    return MaterialApp(
      debugShowCheckedModeBanner: false,
      locale: locale,
      theme: pureStudioTheme(locale: locale),
      localizationsDelegates: [
        AppLocalizations.delegate,
        ...GlobalMaterialLocalizations.delegates,
      ],
      supportedLocales: AppLocalizations.supportedLocales,
      home: Scaffold(
        body: Align(
          alignment: Alignment.topLeft,
          child: SizedBox(
            width: 336,
            child: Builder(
              builder: (menuContext) => SidebarProjectRow(
                project: _project,
                selected: true,
                expanded: _expanded,
                pinned: _pinned,
                touchMode: true,
                onToggle: () => setState(() => _expanded = !_expanded),
                onNewSession: () => ScaffoldMessenger.of(
                  menuContext,
                ).showSnackBar(const SnackBar(content: Text('在“设计工作台”中创建会话'))),
                onAction: (action) => _onAction(menuContext, action),
              ),
            ),
          ),
        ),
      ),
    );
  }
}

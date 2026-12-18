import 'package:anywork_client/studio_client.dart';
import 'package:flutter/widget_previews.dart';
import 'package:material_ui/material_ui.dart';

import 'package:anywork/src/app/theme/material3_theme.dart';
import 'package:anywork/src/features/conversation/composer/views/start_environment_view.dart';
import 'package:anywork/src/features/conversation/widgets/missing_worktree_banner.dart';
import 'package:anywork/src/features/shell/studio_shell.dart';
import 'package:anywork/src/features/shell/worktree_status_pill.dart';
import 'package:anywork/src/l10n/app_localizations.dart';
import 'package:anywork/src/l10n/studio_l10n.dart';
import 'package:anywork/src/shared/studio_driver_keys.dart';
import 'package:anywork/src/shared/studio_menu_label.dart';

const _worktreePath =
    '/home/user/.anywork/worktrees/thread-worktree/pure-lang-pure';

ThreadWorktreeStatus _status({
  WorktreeInspection inspection = WorktreeInspection.available,
  String? branchName,
  String? headCommit = 'a1b2c3d4e5f60718293a4b5c6d7e8f90',
  bool? dirty = false,
  int? changedCount = 0,
  bool hasSnapshot = false,
  String migrationState = 'none',
  String state = 'active',
  String? baseRef = 'main',
}) => ThreadWorktreeStatus(
  inspection: inspection,
  path: _worktreePath,
  repositoryRoot: '/work/pure-lang-pure',
  baseRef: baseRef,
  baseCommit: 'a1b2c3d4e5f60718293a4b5c6d7e8f90',
  headCommit: headCommit,
  branchName: branchName,
  dirty: dirty,
  changedCount: changedCount,
  hasSnapshot: hasSnapshot,
  migrationState: migrationState,
  state: state,
);

Widget _host(Widget child) => MaterialApp(
  debugShowCheckedModeBanner: false,
  locale: const Locale('zh'),
  theme: pureStudioTheme(locale: const Locale('zh')),
  localizationsDelegates: [
    AppLocalizations.delegate,
    ...GlobalMaterialLocalizations.delegates,
  ],
  supportedLocales: AppLocalizations.supportedLocales,
  home: Scaffold(
    body: Padding(padding: const EdgeInsets.all(20), child: child),
  ),
);

Widget _environmentBar({
  required RepositoryBranchListing listing,
  String? selected,
}) => _host(
  StartEnvironmentView(
    projectSelector: const StudioMenuLabel(
      label: 'pure-lang-pure',
      maxWidth: 180,
    ),
    defaultMode: DelegationMode.profile,
    defaultPreference: DelegationPreference.balanced,
    modeOverride: null,
    preferenceOverride: null,
    workspaceMode: ThreadWorkspaceMode.worktree,
    isStandalone: false,
    enabled: true,
    workspaceId: 'project-local',
    worktreeBaseRef: selected,
    branchLister: (_) async => listing,
    onWorktreeBaseRefChanged: (_) {},
    onModeChanged: (_) {},
    onPreferenceChanged: (_) {},
    onWorkspaceModeChanged: (_) {},
  ),
);

const _branches = RepositoryBranchListing(
  currentBranch: 'main',
  headCommit: 'a1b2c3d4e5f60718293a4b5c6d7e8f90',
  branches: [
    BranchInfo(
      name: 'main',
      commit: 'a1b2c3d4e5f60718293a4b5c6d7e8f90',
      isHead: true,
    ),
    BranchInfo(
      name: 'feature/worktree-pool',
      commit: '9f8e7d6c5b4a39281706f5e4d3c2b1a0',
      isHead: false,
    ),
    BranchInfo(
      name: 'fix/timeline-layout',
      commit: '11223344556677889900aabbccddeeff',
      isHead: false,
    ),
  ],
);

const _unbornBranches = RepositoryBranchListing(
  currentBranch: 'main',
  headCommit: null,
  branches: [],
);

@Preview(name: '工作树 / 新建会话环境栏 · 分支选择器', group: '工作树会话', size: Size(960, 200))
Widget worktreeStartEnvironmentPreview() => _environmentBar(listing: _branches);

@Preview(name: '工作树 / 新建会话环境栏 · 仓库尚无提交', group: '工作树会话', size: Size(960, 200))
Widget worktreeStartEnvironmentUnbornPreview() =>
    _environmentBar(listing: _unbornBranches);

@Preview(name: '工作树 / 顶栏状态胶囊 · 四态', group: '工作树会话', size: Size(960, 240))
Widget worktreeStatusPillStatesPreview() => _host(
  Column(
    crossAxisAlignment: CrossAxisAlignment.start,
    mainAxisSize: MainAxisSize.min,
    children: [
      WorktreeStatusPill(status: _status()),
      const SizedBox(height: 12),
      WorktreeStatusPill(
        status: _status(
          branchName: 'feat/worktree-pool',
          dirty: true,
          changedCount: 3,
        ),
      ),
      const SizedBox(height: 12),
      WorktreeStatusPill(
        status: _status(
          inspection: WorktreeInspection.missing,
          headCommit: null,
          dirty: null,
          changedCount: null,
          hasSnapshot: true,
          state: 'preserved',
        ),
      ),
      const SizedBox(height: 12),
      WorktreeStatusPill(status: _status(migrationState: 'pendingLocalMove')),
    ],
  ),
);

@Preview(name: '工作树 / 缺失警示条 · 三态', group: '工作树会话', size: Size(960, 320))
Widget missingWorktreeBannerPreview() => _host(
  Column(
    crossAxisAlignment: CrossAxisAlignment.stretch,
    mainAxisSize: MainAxisSize.min,
    children: [
      MissingWorktreeBanner(
        status: _status(
          inspection: WorktreeInspection.missing,
          headCommit: null,
          dirty: null,
          changedCount: null,
          state: 'preserved',
        ),
        onRecreate: () async {},
        onArchive: () {},
      ),
      const SizedBox(height: 12),
      MissingWorktreeBanner(
        status: _status(
          inspection: WorktreeInspection.missing,
          headCommit: null,
          dirty: null,
          changedCount: null,
          hasSnapshot: true,
          state: 'preserved',
        ),
        onRecreate: () async {},
        onArchive: () {},
      ),
      const SizedBox(height: 12),
      MissingWorktreeBanner(
        status: _status(
          inspection: WorktreeInspection.missing,
          headCommit: null,
          dirty: null,
          changedCount: null,
          hasSnapshot: true,
          state: 'preserved',
        ),
        onRecreate: () async {},
        onArchive: () {},
        recreating: true,
      ),
    ],
  ),
);

@Preview(name: '工作树 / 在此创建分支弹窗', group: '工作树会话', size: Size(560, 320))
Widget worktreeCreateBranchDialogPreview() =>
    _host(Center(child: WorktreeCreateBranchDialog(onSubmit: (_) async {})));

@Preview(name: '工作树 / 归档与删除确认弹窗', group: '工作树会话', size: Size(960, 420))
Widget worktreeDestructiveDialogsPreview() => _host(
  Builder(
    builder: (context) => Column(
      crossAxisAlignment: CrossAxisAlignment.start,
      mainAxisSize: MainAxisSize.min,
      children: [
        ThreadDestructiveActionDialog(
          title: context.l10n.sidebarArchiveSessionConfirmTitle,
          body: context.l10n.sidebarArchiveSessionConfirmBody,
          actionLabel: context.l10n.sidebarArchiveSessionConfirmAction,
          confirmKey: StudioDriverKeys.archiveThreadConfirm,
        ),
        const SizedBox(height: 12),
        ThreadDestructiveActionDialog(
          title: context.l10n.sidebarDeleteSessionConfirmTitle('工作树会话'),
          body: context.l10n.sidebarDeleteSessionConfirmBody,
          actionLabel: context.l10n.sidebarDeleteSessionConfirmAction,
          confirmKey: StudioDriverKeys.deleteThreadConfirm('preview'),
          danger: true,
        ),
      ],
    ),
  ),
);

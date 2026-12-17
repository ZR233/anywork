import 'dart:async';
import 'dart:io';
import 'dart:ui' as ui;

import 'package:anywork/src/app/app_graph.dart';
import 'package:anywork/src/app/theme/material3_theme.dart';
import 'package:anywork/src/app/theme/studio_tokens.dart';
import 'package:anywork/src/features/conversation/composer/composer.dart';
import 'package:anywork/src/features/conversation/composer/views/start_environment_view.dart';
import 'package:anywork/src/features/conversation/widgets/missing_worktree_banner.dart';
import 'package:anywork/src/features/settings/settings_worktree_recovery.dart';
import 'package:anywork/src/features/shell/sidebar/sidebar_views.dart';
import 'package:anywork/src/features/shell/studio_shell.dart';
import 'package:anywork/src/features/shell/worktree_status_pill.dart';
import 'package:anywork/src/l10n/app_localizations.dart';
import 'package:anywork/src/l10n/studio_l10n.dart';
import 'package:anywork/src/presentation/providers/client_provider.dart';
import 'package:anywork/src/shared/studio_driver_keys.dart';
import 'package:anywork/src/shared/studio_menu_label.dart';
import 'package:anywork_client/studio_client.dart';
import 'package:flutter/foundation.dart';
import 'package:flutter/rendering.dart';
import 'package:flutter/services.dart';
import 'package:flutter_riverpod/flutter_riverpod.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:material_ui/material_ui.dart';

import '../support/pump_client_future.dart';
import '../support/recording_demo_transport.dart';
import '../support/test_app_lifecycle.dart';
import '../support/test_statistics_feed.dart';

const _project = StudioProject(
  id: 'project-local',
  name: 'pure-lang',
  path: r'C:\Projects\pure-lang',
);

/// 演示 fixture 里已有的根会话；受管工作树事实由测试传输注入。
const _seededThreadId = 'thread-main';

final _worktreeRow = SessionDirectoryRow(
  backend: NativeAgentBackendView(
    config: const NativeAgentConfigView(),
    status: ThreadStatusView.idle,
  ),
  sessionId: 'session-thread-main',
  agentId: _seededThreadId,
  threadId: _seededThreadId,
  workspaceId: _project.id,
  title: 'Flutter + FRB 重构',
  mode: ThreadModeId.auto,
  delegationMode: DelegationMode.profile,
  delegationPreference: DelegationPreference.balanced,
  updatedAt: DateTime.utc(2026),
  workspacePath: _project.path,
  workspaceMode: ThreadWorkspaceMode.worktree,
);

/// 演示传输的测试扩展：为指定会话提供可演化的受管工作树事实。
class _WorktreeTransport extends RecordingDemoTransport {
  final Map<String, _SyntheticWorktree> _worktrees = {};

  void seedWorktree(
    String threadId, {
    WorktreeInspection inspection = WorktreeInspection.available,
    String? branchName,
    bool? dirty = false,
    int? changedCount = 0,
    bool hasSnapshot = false,
    String migrationState = 'none',
    String state = 'active',
  }) {
    _worktrees[threadId] = _SyntheticWorktree(
      threadId: threadId,
      inspection: inspection,
      branchName: branchName,
      dirty: dirty,
      changedCount: changedCount,
      hasSnapshot: hasSnapshot,
      migrationState: migrationState,
      state: state,
    );
  }

  @override
  Future<ThreadWorktreeStatus?> getThreadWorktreeStatus(String threadId) async {
    return _worktrees[threadId]?.status() ??
        super.getThreadWorktreeStatus(threadId);
  }

  @override
  Future<ThreadWorktreeStatus> createThreadWorktreeBranch(
    String threadId,
    String branchName,
  ) async {
    final worktree = _worktrees[threadId];
    if (worktree == null) {
      return super.createThreadWorktreeBranch(threadId, branchName);
    }
    worktree.branchName = branchName.trim();
    return worktree.status();
  }

  @override
  Future<ThreadWorktreeStatus> recreateThreadWorktree(
    String threadId, {
    String? baseRef,
  }) async {
    final worktree = _worktrees[threadId];
    if (worktree == null) {
      return super.recreateThreadWorktree(threadId, baseRef: baseRef);
    }
    worktree.inspection = WorktreeInspection.available;
    worktree.state = 'active';
    return worktree.status();
  }

  @override
  Future<ThreadWorktreeStatus?> retryWorktreeMigration({
    required String ownerKind,
    required String ownerThreadId,
  }) async {
    final worktree = _worktrees[ownerThreadId];
    if (worktree != null) {
      worktree.migrationState = 'none';
      return worktree.status();
    }
    return super.retryWorktreeMigration(
      ownerKind: ownerKind,
      ownerThreadId: ownerThreadId,
    );
  }
}

class _SyntheticWorktree {
  _SyntheticWorktree({
    required this.threadId,
    required this.inspection,
    required this.branchName,
    required this.dirty,
    required this.changedCount,
    required this.hasSnapshot,
    required this.migrationState,
    required this.state,
  });

  final String threadId;
  WorktreeInspection inspection;
  String? branchName;
  bool? dirty;
  int? changedCount;
  bool hasSnapshot;
  String migrationState;
  String state;

  ThreadWorktreeStatus status() => ThreadWorktreeStatus(
    inspection: inspection,
    path: '/home/user/.anywork/worktrees/$threadId/pure-lang',
    repositoryRoot: repositoryRoot,
    baseRef: 'main',
    baseCommit: 'a1b2c3d4e5f60718293a4b5c6d7e8f90',
    headCommit: 'a1b2c3d4e5f60718293a4b5c6d7e8f90',
    branchName: branchName,
    dirty: dirty,
    changedCount: changedCount,
    hasSnapshot: hasSnapshot,
    migrationState: migrationState,
    state: state,
  );

  static const repositoryRoot = r'C:\Projects\pure-lang';
}

Widget _app(Widget child, {ThemeData? theme}) => MaterialApp(
  debugShowCheckedModeBanner: false,
  theme: theme ?? pureStudioTheme(),
  locale: const Locale('zh'),
  localizationsDelegates: [
    AppLocalizations.delegate,
    ...GlobalMaterialLocalizations.delegates,
  ],
  supportedLocales: AppLocalizations.supportedLocales,
  home: Scaffold(body: child),
);

Widget _scope(AppGraph graph, Widget child) => ProviderScope(
  overrides: [appGraphProvider.overrideWithValue(graph)],
  child: child,
);

/// 带动画的等待：每帧推进 50ms，同时放行真实异步。
Future<void> _pumpUntil(
  WidgetTester tester,
  bool Function() ready,
  String stage,
) async {
  for (var frame = 0; frame < 120; frame++) {
    if (ready()) return;
    await tester.runAsync(() async {});
    await tester.pump(const Duration(milliseconds: 50));
  }
  fail('did not settle: $stage');
}

Future<({AppGraph graph, _WorktreeTransport transport, String workspaceId})>
_mount(WidgetTester tester, {Widget? child}) async {
  tester.view.physicalSize = const Size(1280, 900);
  tester.view.devicePixelRatio = 1;
  addTearDown(tester.view.resetPhysicalSize);
  addTearDown(tester.view.resetDevicePixelRatio);
  final transport = _WorktreeTransport();
  final graph = testAppGraph(
    transport: transport,
    statisticsFeed: const TestStatisticsFeedPort(),
    clientId: 'worktree-session',
  );
  addTearDown(() async {
    await tester.pumpWidget(const SizedBox.shrink());
    final report = await pumpClientFuture(
      tester,
      graph.close(budget: testCloseBudget()),
      'close worktree graph',
    );
    expect(report.complete, isTrue, reason: describeTestCloseReport(report));
  });
  await pumpClientFuture(tester, graph.client.bootstrap(), 'bootstrap');
  final project = graph.client.project.state.projects!.values.firstWhere(
    (candidate) => !candidate.isStandalone && candidate.sshAlias == null,
  );
  graph.client.selection.selectProject(project.id);
  await tester.pumpWidget(
    _scope(
      graph,
      _app(
        child ??
            Composer(target: ComposerTarget.start(workspaceId: project.id)),
      ),
    ),
  );
  await tester.pumpAndSettle();
  return (graph: graph, transport: transport, workspaceId: project.id);
}

/// 与会话详情页相同的装配：状态来自同一条读取，动作走同一条命令。
class _MissingBannerHost extends ConsumerWidget {
  const _MissingBannerHost({required this.threadId, required this.row});

  final String threadId;
  final SessionDirectoryRow row;

  @override
  Widget build(BuildContext context, WidgetRef ref) {
    final status = ref.watch(threadWorktreeStatusProvider(threadId)).value;
    if (status == null || !showsMissingWorktreeBanner(status)) {
      return const SizedBox.shrink();
    }
    final commands = ref.watch(anyworkClientProvider).threadCommands;
    return MissingWorktreeBanner(
      status: status,
      onRecreate: () async {
        await commands.recreateThreadWorktree(threadId: threadId);
        ref.invalidate(threadWorktreeStatusProvider(threadId));
      },
      onArchive: () => unawaited(
        removeThreadFromShell(
          context,
          ref.read(anyworkClientProvider),
          row,
          deleting: false,
        ),
      ),
    );
  }
}

SessionDirectoryRow _thread({required String id, bool archived = false}) =>
    SessionDirectoryRow(
      backend: NativeAgentBackendView(
        config: const NativeAgentConfigView(),
        status: ThreadStatusView.idle,
      ),
      sessionId: 'session-$id',
      agentId: 'agent-$id',
      threadId: id,
      workspaceId: _project.id,
      title: 'Session $id',
      mode: ThreadModeId.auto,
      delegationMode: DelegationMode.automatic,
      delegationPreference: DelegationPreference.balanced,
      updatedAt: DateTime.utc(2026),
      workspacePath: _project.path,
      workspaceMode: ThreadWorkspaceMode.worktree,
      archived: archived,
    );

SidebarThreadRow _sidebarRow({
  required SessionDirectoryRow thread,
  required ValueChanged<SidebarThreadAction> onAction,
  bool archived = false,
  bool restorePending = false,
  bool worktreeUnavailable = false,
  StudioRecoveryIssue? recoveryIssue,
}) => SidebarThreadRow(
  row: thread,
  project: _project,
  selected: false,
  pinned: false,
  hostApps: const SidebarHostApps(
    terminalUnavailableReason: 'Unavailable in this test.',
  ),
  onSelect: () {},
  onAction: onAction,
  archived: archived,
  touchMode: true,
  restorePending: restorePending,
  recoveryIssue: recoveryIssue,
  worktreeUnavailable: worktreeUnavailable,
);

void main() {
  testWidgets('新建会话的起始分支选择器更新草稿', (tester) async {
    final fixture = await _mount(tester);
    final draft = fixture.graph.client.drafts.startDraft;
    final workspaceId = fixture.workspaceId;

    expect(
      find.byKey(StudioDriverKeys.sessionWorktreeBaseBranch),
      findsNothing,
    );
    draft.setWorkspaceMode(workspaceId, ThreadWorkspaceMode.worktree);
    await tester.pumpAndSettle();

    final trigger = find.byKey(StudioDriverKeys.sessionWorktreeBaseBranch);
    expect(trigger, findsOneWidget);
    await tester.tap(trigger);
    await tester.pumpAndSettle();

    await tester.tap(
      find.byKey(
        StudioDriverKeys.sessionWorktreeBaseBranchOption(
          'feature/worktree-pool',
        ),
      ),
    );
    await tester.pumpAndSettle();
    expect(
      draft.state.forProject(workspaceId).worktreeBaseRef,
      'feature/worktree-pool',
    );
    expect(find.text('feature/worktree-pool'), findsOneWidget);

    await tester.tap(trigger);
    await tester.pumpAndSettle();
    await tester.tap(
      find.byKey(StudioDriverKeys.sessionWorktreeBaseBranchOption('default')),
    );
    await tester.pumpAndSettle();
    expect(draft.state.forProject(workspaceId).worktreeBaseRef, isNull);
  });

  testWidgets('顶栏状态胶囊创建分支后显示新分支名', (tester) async {
    final fixture = await _mount(tester);
    const threadId = _seededThreadId;
    fixture.transport.seedWorktree(threadId);
    await tester.pumpWidget(
      _scope(
        fixture.graph,
        _app(
          Align(
            alignment: Alignment.topLeft,
            child: ThreadWorktreeStatusPill(threadId: threadId),
          ),
        ),
      ),
    );
    await pumpClientUntil(
      tester,
      () =>
          find.byKey(StudioDriverKeys.worktreeStatusPill).evaluate().isNotEmpty,
      'show the worktree status pill',
    );
    expect(find.textContaining('detached @'), findsOneWidget);

    await tester.tap(find.byKey(StudioDriverKeys.worktreeStatusPill));
    await tester.pumpAndSettle();
    await tester.tap(find.byKey(StudioDriverKeys.worktreeCreateBranchAction));
    await tester.pumpAndSettle();

    await tester.enterText(
      find.byKey(StudioDriverKeys.worktreeCreateBranchInput),
      'feat/worktree-pool',
    );
    await tester.pumpAndSettle();
    await tester.tap(find.byKey(StudioDriverKeys.worktreeCreateBranchConfirm));
    await _pumpUntil(
      tester,
      () => find
          .byKey(StudioDriverKeys.worktreeCreateBranchInput)
          .evaluate()
          .isEmpty,
      'close the create-branch dialog',
    );
    await _pumpUntil(
      tester,
      () => find
          .descendant(
            of: find.byKey(StudioDriverKeys.worktreeStatusPill),
            matching: find.text('feat/worktree-pool'),
          )
          .evaluate()
          .isNotEmpty,
      'show the created branch name',
    );
    expect(find.textContaining('detached @'), findsNothing);
  });

  testWidgets('身份不符的工作树显示异常警示态', (tester) async {
    final fixture = await _mount(tester);
    fixture.transport.seedWorktree(
      _seededThreadId,
      inspection: WorktreeInspection.identityMismatch,
    );
    await tester.pumpWidget(
      _scope(
        fixture.graph,
        _app(
          Align(
            alignment: Alignment.topLeft,
            child: ThreadWorktreeStatusPill(threadId: _seededThreadId),
          ),
        ),
      ),
    );
    await pumpClientUntil(
      tester,
      () =>
          find.byKey(StudioDriverKeys.worktreeStatusPill).evaluate().isNotEmpty,
      'show the anomalous worktree pill',
    );
    expect(find.text('工作树异常'), findsOneWidget);
    expect(find.textContaining('detached @'), findsNothing);
  });

  testWidgets('缺失工作树警示条可重建并恢复', (tester) async {
    final fixture = await _mount(tester);
    const threadId = _seededThreadId;
    fixture.transport.seedWorktree(
      threadId,
      inspection: WorktreeInspection.missing,
      dirty: null,
      changedCount: null,
      state: 'preserved',
    );
    await tester.pumpWidget(
      _scope(
        fixture.graph,
        _app(_MissingBannerHost(threadId: threadId, row: _worktreeRow)),
      ),
    );
    await pumpClientUntil(
      tester,
      () => find
          .byKey(StudioDriverKeys.missingWorktreeBanner)
          .evaluate()
          .isNotEmpty,
      'show the missing worktree banner',
    );

    await tester.tap(
      find.byKey(StudioDriverKeys.missingWorktreeRecreateButton),
    );
    await pumpClientUntil(
      tester,
      () =>
          find.byKey(StudioDriverKeys.missingWorktreeBanner).evaluate().isEmpty,
      'recreate the missing worktree',
    );
    expect(tester.takeException(), isNull);
  });

  testWidgets('缺失工作树警示条触发归档确认并使用缺失文案', (tester) async {
    final fixture = await _mount(tester);
    const threadId = _seededThreadId;
    fixture.transport.seedWorktree(
      threadId,
      inspection: WorktreeInspection.missing,
      dirty: null,
      changedCount: null,
      state: 'preserved',
    );
    await tester.pumpWidget(
      _scope(
        fixture.graph,
        _app(_MissingBannerHost(threadId: threadId, row: _worktreeRow)),
      ),
    );
    await pumpClientUntil(
      tester,
      () => find
          .byKey(StudioDriverKeys.missingWorktreeBanner)
          .evaluate()
          .isNotEmpty,
      'show the missing worktree banner',
    );

    await tester.tap(find.byKey(StudioDriverKeys.missingWorktreeArchiveButton));
    await pumpClientUntil(
      tester,
      () => find.byType(ThreadDestructiveActionDialog).evaluate().isNotEmpty,
      'open the archive confirmation',
    );
    final l10n = tester
        .element(find.byType(ThreadDestructiveActionDialog))
        .l10n;
    expect(
      find.text(l10n.sidebarArchiveWorktreeMissingConfirmBody),
      findsOneWidget,
    );
    expect(find.text(l10n.sidebarArchiveSessionConfirmBody), findsNothing);

    // 取消即回到原状：归档命令不发出，缺失警示条仍在。
    await tester.tap(find.text(l10n.commonCancel));
    await _pumpUntil(
      tester,
      () => find.byType(ThreadDestructiveActionDialog).evaluate().isEmpty,
      'close the archive confirmation',
    );
    expect(find.byKey(StudioDriverKeys.missingWorktreeBanner), findsOneWidget);
  });

  testWidgets('归档行的恢复按钮在恢复中显示进度并禁止重复点击', (tester) async {
    final actions = <SidebarThreadAction>[];
    final thread = _thread(id: 'archived', archived: true);
    await tester.pumpWidget(
      _app(
        Center(
          child: SizedBox(
            width: 560,
            child: Material(
              child: _sidebarRow(
                thread: thread,
                onAction: actions.add,
                archived: true,
                restorePending: true,
              ),
            ),
          ),
        ),
      ),
    );
    final restore = find.byKey(ValueKey('thread-restore-${thread.threadId}'));
    expect(restore, findsOneWidget);
    expect(
      find.descendant(
        of: restore,
        matching: find.byType(CircularProgressIndicator),
      ),
      findsOneWidget,
    );
    expect(tester.widget<IconButton>(restore).onPressed, isNull);
    await tester.tap(restore);
    expect(actions, isEmpty);

    await tester.pumpWidget(
      _app(
        Center(
          child: SizedBox(
            width: 560,
            child: Material(
              child: _sidebarRow(
                thread: thread,
                onAction: actions.add,
                archived: true,
              ),
            ),
          ),
        ),
      ),
    );
    expect(
      find.descendant(
        of: restore,
        matching: find.byType(CircularProgressIndicator),
      ),
      findsNothing,
    );
    expect(tester.widget<IconButton>(restore).onPressed, isNotNull);
  });

  testWidgets('活跃工作树会话的恢复异常高亮行尾标识', (tester) async {
    final thread = _thread(id: 'anomaly');
    await tester.pumpWidget(
      _app(
        Center(
          child: SizedBox(
            width: 560,
            child: Material(
              child: _sidebarRow(
                thread: thread,
                onAction: (_) {},
                worktreeUnavailable: true,
                recoveryIssue: StudioRecoveryIssue(
                  id: 'worktree-missing',
                  scope: RecoveryIssueScope.thread,
                  category: RecoveryIssueCategory.repository,
                  impact: RecoveryIssueImpact.advisory,
                  availableActions: const [RecoveryIssueAction.retry],
                  threadId: thread.threadId,
                  detail: 'missing worktree',
                  worktree: WorktreeRecoveryPreview(
                    inspection: WorktreeInspection.missing,
                    ownerKind: WorktreeOwnerKind.session,
                    ownerThreadId: thread.threadId,
                    leaseRevision: 1,
                    state: 'preserved',
                    repositoryRoot: _project.path,
                    path: '/home/user/.anywork/worktrees/$thread/pure-lang',
                    branch: null,
                    baseCommit: 'base',
                    headCommit: null,
                    dirty: null,
                    changedFiles: null,
                    ignoredFiles: null,
                  ),
                ),
              ),
            ),
          ),
        ),
      ),
    );
    final marker = find.byKey(
      StudioDriverKeys.threadWorkspaceMode(thread.threadId),
    );
    expect(marker, findsOneWidget);
    final tooltip = tester.widget<Tooltip>(
      find.ancestor(of: marker, matching: find.byType(Tooltip)).first,
    );
    expect(tooltip.message, '工作树异常');
    expect(tester.widget<Icon>(marker).color, isNotNull);
  });

  testWidgets('设置页为待迁移工作树提供重试迁移', (tester) async {
    final fixture = await _mount(tester);
    const threadId = _seededThreadId;
    fixture.transport.seedWorktree(
      threadId,
      migrationState: 'pendingLocalMove',
    );
    fixture.transport.emitRecovery(
      RecoveryStateSnapshot(
        revision: (fixture.graph.client.recoverySnapshot?.revision ?? 0) + 1,
        values: [
          StudioRecoveryIssue(
            id: 'worktree-migration',
            scope: RecoveryIssueScope.thread,
            category: RecoveryIssueCategory.repository,
            impact: RecoveryIssueImpact.advisory,
            availableActions: const [RecoveryIssueAction.retry],
            threadId: threadId,
            detail: 'pending local move',
            worktree: WorktreeRecoveryPreview(
              inspection: WorktreeInspection.available,
              ownerKind: WorktreeOwnerKind.session,
              ownerThreadId: threadId,
              leaseRevision: 1,
              state: 'active',
              repositoryRoot: _project.path,
              path: '/home/user/.anywork/worktrees/$threadId/pure-lang',
              branch: null,
              baseCommit: 'base',
              headCommit: 'head',
              dirty: false,
              changedFiles: const [],
              ignoredFiles: const [],
            ),
          ),
        ],
      ),
    );
    await tester.pumpWidget(
      _scope(fixture.graph, _app(const WorktreeRecoveryPanel())),
    );
    await tester.pumpAndSettle();
    final panel = find.byKey(const ValueKey('settings-worktree-recovery'));
    await tester.ensureVisible(panel);
    await tester.tap(panel);
    await pumpClientUntil(
      tester,
      () => find
          .byKey(ValueKey('worktree-migration-retry-session-$threadId'))
          .evaluate()
          .isNotEmpty,
      'show the retry migration action',
    );

    final retry = find.byKey(
      ValueKey('worktree-migration-retry-session-$threadId'),
    );
    await tester.ensureVisible(retry);
    await tester.pumpAndSettle();
    await tester.tap(retry);
    await pumpClientUntil(
      tester,
      () => find
          .byKey(ValueKey('worktree-migration-retry-session-$threadId'))
          .evaluate()
          .isEmpty,
      'complete the worktree migration retry',
    );
  });

  _captureReviewScreenshots();
}

// ---------------------------------------------------------------------------
// 审查截图：只在 ANYWORK_CAPTURE_UI_REVIEW_DIR 设置时写盘。
// ---------------------------------------------------------------------------

const _reviewFontFamily = 'AnyworkReviewSans';

Future<void> _loadFontAsset(String family, String assetKey) async {
  try {
    final data = await rootBundle.load(assetKey);
    final loader = FontLoader(family);
    loader.addFont(Future.value(data));
    await loader.load();
  } on Object {
    // 资产缺失时保留测试环境的默认字体。
  }
}

Future<void> _loadReviewFonts() async {
  await _loadFontAsset('MaterialIcons', 'fonts/MaterialIcons-Regular.otf');
  await _loadFontAsset(
    studioCodeFontFamily,
    'packages/gpt_markdown/lib/fonts/JetBrainsMono-Regular.ttf',
  );
  for (final path in const [
    '/usr/share/fonts/opentype/noto/NotoSansCJK-Regular.ttc',
    '/usr/share/fonts/truetype/wqy/wqy-zenhei.ttc',
  ]) {
    final file = File(path);
    if (!file.existsSync()) continue;
    final loader = FontLoader(_reviewFontFamily);
    loader.addFont(Future.value(ByteData.sublistView(file.readAsBytesSync())));
    await loader.load();
    break;
  }
}

ThemeData _reviewTheme() {
  final base = pureStudioTheme();
  return base.copyWith(
    textTheme: base.textTheme.apply(fontFamily: _reviewFontFamily),
  );
}

ThemeData _darkReviewTheme() {
  final scheme = ColorScheme.fromSeed(
    seedColor: const Color(0xffd9cab9),
    brightness: Brightness.dark,
  );
  return ThemeData(
    useMaterial3: true,
    visualDensity: VisualDensity.compact,
    colorScheme: scheme,
    fontFamily: _reviewFontFamily,
    textTheme: Typography.material2021(
      platform: defaultTargetPlatform,
      colorScheme: scheme,
    ).white.apply(fontFamily: _reviewFontFamily),
    extensions: const [
      StudioSemanticColors(
        eyeAccent: Color(0xff8fb4c7),
        activeIndicator: Color(0xff8fb4c7),
        success: Color(0xff9cc5a4),
        successContainer: Color(0xff2f4034),
        warning: Color(0xffe6c08d),
        warningContainer: Color(0xff4b3b24),
      ),
    ],
  );
}

Widget _reviewHost(GlobalKey boundaryKey, Widget child, {ThemeData? theme}) =>
    MaterialApp(
      debugShowCheckedModeBanner: false,
      theme: theme ?? _reviewTheme(),
      locale: const Locale('zh'),
      localizationsDelegates: [
        AppLocalizations.delegate,
        ...GlobalMaterialLocalizations.delegates,
      ],
      supportedLocales: AppLocalizations.supportedLocales,
      builder: (context, navigator) =>
          RepaintBoundary(key: boundaryKey, child: navigator!),
      home: Scaffold(body: child),
    );

Future<void> _capture(
  WidgetTester tester,
  GlobalKey boundaryKey,
  String fileName,
) async {
  final directory = Platform.environment['ANYWORK_CAPTURE_UI_REVIEW_DIR'];
  if (directory == null || directory.isEmpty) return;
  final boundary =
      boundaryKey.currentContext!.findRenderObject()! as RenderRepaintBoundary;
  await tester.runAsync(() async {
    final image = await boundary.toImage(pixelRatio: 2);
    final data = await image.toByteData(format: ui.ImageByteFormat.png);
    final file = File('$directory/$fileName');
    await file.parent.create(recursive: true);
    await file.writeAsBytes(data!.buffer.asUint8List());
  });
}

const _reviewBranches = RepositoryBranchListing(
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
    BranchInfo(
      name: 'chore/dependency-bump',
      commit: '0f1e2d3c4b5a69788796a5b4c3d2e1f0',
      isHead: false,
    ),
    BranchInfo(
      name: 'docs/release-notes',
      commit: 'abcdef0123456789abcdef0123456789',
      isHead: false,
    ),
    BranchInfo(
      name: 'refactor/timeline-groups',
      commit: 'fedcba9876543210fedcba9876543210',
      isHead: false,
    ),
    BranchInfo(
      name: 'fix/composer-ime',
      commit: '00112233445566778899aabbccddeeff',
      isHead: false,
    ),
  ],
);

void _noop() {}

Future<void> _noopAsync() async {}

Future<void> _noopBranch(String branchName) async {}

ThreadWorktreeStatus _status({
  WorktreeInspection inspection = WorktreeInspection.available,
  String? branchName,
  String? headCommit = 'a1b2c3d4e5f60718293a4b5c6d7e8f90',
  bool? dirty = false,
  int? changedCount = 0,
  bool hasSnapshot = false,
  String migrationState = 'none',
  String state = 'active',
}) => ThreadWorktreeStatus(
  inspection: inspection,
  path: '/home/user/.anywork/worktrees/thread-worktree/pure-lang-pure',
  repositoryRoot: '/work/pure-lang-pure',
  baseRef: 'main',
  baseCommit: 'a1b2c3d4e5f60718293a4b5c6d7e8f90',
  headCommit: headCommit,
  branchName: branchName,
  dirty: dirty,
  changedCount: changedCount,
  hasSnapshot: hasSnapshot,
  migrationState: migrationState,
  state: state,
);

void _captureReviewScreenshots() {
  testWidgets('审查截图：新建会话起始分支选择器', (tester) async {
    await tester.runAsync(_loadReviewFonts);
    tester.view.physicalSize = const Size(960, 520);
    tester.view.devicePixelRatio = 1;
    addTearDown(tester.view.resetPhysicalSize);
    addTearDown(tester.view.resetDevicePixelRatio);
    final boundaryKey = GlobalKey();
    await tester.pumpWidget(
      _reviewHost(
        boundaryKey,
        Padding(
          padding: const EdgeInsets.all(24),
          child: StartEnvironmentView(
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
            worktreeBaseRef: null,
            branchLister: (_) async => _reviewBranches,
            onWorktreeBaseRefChanged: (_) {},
            onModeChanged: (_) {},
            onPreferenceChanged: (_) {},
            onWorkspaceModeChanged: (_) {},
          ),
        ),
      ),
    );
    await tester.pump();
    await tester.pumpAndSettle();
    await tester.tap(find.byKey(StudioDriverKeys.sessionWorktreeBaseBranch));
    await tester.pumpAndSettle();
    await _capture(tester, boundaryKey, '01_start_env_branch_selector.png');
  });

  testWidgets('审查截图：顶栏状态胶囊与操作菜单', (tester) async {
    await tester.runAsync(_loadReviewFonts);
    tester.view.physicalSize = const Size(960, 540);
    tester.view.devicePixelRatio = 1;
    addTearDown(tester.view.resetPhysicalSize);
    addTearDown(tester.view.resetDevicePixelRatio);
    final boundaryKey = GlobalKey();
    await tester.pumpWidget(
      _reviewHost(
        boundaryKey,
        Padding(
          padding: const EdgeInsets.all(24),
          child: Align(
            alignment: Alignment.topLeft,
            child: Wrap(
              spacing: 16,
              runSpacing: 16,
              children: [
                WorktreeStatusPill(
                  status: _status(),
                  onRefresh: _noop,
                  onCreateBranch: _noopBranch,
                  onCopyPath: _noop,
                ),
                WorktreeStatusPill(
                  status: _status(
                    branchName: 'feat/worktree-pool',
                    dirty: true,
                    changedCount: 3,
                  ),
                  onRefresh: _noop,
                  onCreateBranch: _noopBranch,
                  onCopyPath: _noop,
                ),
                WorktreeStatusPill(
                  status: _status(
                    inspection: WorktreeInspection.missing,
                    headCommit: null,
                    dirty: null,
                    changedCount: null,
                    hasSnapshot: true,
                    state: 'preserved',
                  ),
                  onRefresh: _noop,
                  onRecreate: _noopAsync,
                  onCopyPath: _noop,
                ),
                WorktreeStatusPill(
                  status: _status(migrationState: 'pendingLocalMove'),
                  onRefresh: _noop,
                  onRetryMigration: _noopAsync,
                ),
              ],
            ),
          ),
        ),
      ),
    );
    await tester.pumpAndSettle();
    await tester.tap(find.byKey(StudioDriverKeys.worktreeStatusPill).at(1));
    await tester.pumpAndSettle();
    await _capture(tester, boundaryKey, '02_header_pills_and_menu.png');
  });

  testWidgets('审查截图：缺失警示条与创建分支弹窗', (tester) async {
    await tester.runAsync(_loadReviewFonts);
    tester.view.physicalSize = const Size(960, 560);
    tester.view.devicePixelRatio = 1;
    addTearDown(tester.view.resetPhysicalSize);
    addTearDown(tester.view.resetDevicePixelRatio);
    final boundaryKey = GlobalKey();
    await tester.pumpWidget(
      _reviewHost(
        boundaryKey,
        Padding(
          padding: const EdgeInsets.all(24),
          child: Column(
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
              const SizedBox(height: 16),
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
              const SizedBox(height: 24),
              // 同屏无遮罩：弹窗以卡片形式直接排在横幅下方，便于核验亮色对比度。
              Center(
                child: Builder(
                  builder: (context) => Theme(
                    data: Theme.of(context).copyWith(
                      dialogTheme: DialogThemeData(
                        backgroundColor: context.colors.surfaceContainerLowest,
                        shape: RoundedRectangleBorder(
                          borderRadius: BorderRadius.circular(StudioRadii.md),
                          side: BorderSide(
                            color: context.colors.outlineVariant.withValues(
                              alpha: 0.7,
                            ),
                          ),
                        ),
                      ),
                    ),
                    child: WorktreeCreateBranchDialog(onSubmit: (_) async {}),
                  ),
                ),
              ),
            ],
          ),
        ),
      ),
    );
    await tester.pumpAndSettle();
    await _capture(tester, boundaryKey, '03_missing_banner_and_dialog.png');
  });

  testWidgets('审查截图：暗色主题组合', (tester) async {
    await tester.runAsync(_loadReviewFonts);
    tester.view.physicalSize = const Size(960, 560);
    tester.view.devicePixelRatio = 1;
    addTearDown(tester.view.resetPhysicalSize);
    addTearDown(tester.view.resetDevicePixelRatio);
    final boundaryKey = GlobalKey();
    await tester.pumpWidget(
      _reviewHost(
        boundaryKey,
        Padding(
          padding: const EdgeInsets.all(24),
          child: Column(
            crossAxisAlignment: CrossAxisAlignment.start,
            mainAxisSize: MainAxisSize.min,
            children: [
              WorktreeBaseBranchSelector(
                workspaceId: 'project-local',
                selected: null,
                onChanged: (_) {},
                branchLister: (_) async => _reviewBranches,
              ),
              const SizedBox(height: 16),
              WorktreeStatusPill(
                status: _status(
                  branchName: 'feat/worktree-pool',
                  dirty: true,
                  changedCount: 3,
                ),
              ),
              const SizedBox(height: 16),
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
            ],
          ),
        ),
        theme: _darkReviewTheme(),
      ),
    );
    await tester.pump();
    await tester.pumpAndSettle();
    await _capture(tester, boundaryKey, '04_dark_theme_overview.png');
  });
}

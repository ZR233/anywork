part of 'studio_shell.dart';

class SessionHeader extends ConsumerWidget {
  const SessionHeader({required this.state, super.key});

  final HeaderView state;

  @override
  Widget build(BuildContext context, WidgetRef ref) {
    final thread = state.selectedRootRow;
    final project = state.selectedProject;
    final recoveryIssues =
        ref.watch(recoveryStoreProvider).value?.values ??
        const <StudioRecoveryIssue>[];
    final projectLabel = project == null
        ? ''
        : project.isStandalone
        ? thread?.workspacePath ?? ''
        : project.name.trim();
    final isNative = thread?.backend is NativeAgentBackendView;
    final subtitleParts = <String>[
      if (projectLabel.isNotEmpty) projectLabel,
      if (thread != null && isNative) ...[
        thread.workspaceMode == ThreadWorkspaceMode.worktree
            ? context.l10n.composerWorkspaceModeWorktree
            : context.l10n.composerWorkspaceModeLocal,
        context.delegationSummary(
          DelegationSettingsView(
            mode: thread.delegationMode,
            preference: thread.delegationPreference,
          ),
        ),
      ],
    ];
    final subtitle = subtitleParts.join(' · ');
    return Padding(
      padding: const EdgeInsets.symmetric(horizontal: 24, vertical: 10),
      child: LayoutBuilder(
        builder: (context, constraints) {
          final title = Column(
            crossAxisAlignment: CrossAxisAlignment.start,
            mainAxisSize: MainAxisSize.min,
            children: [
              Text(
                thread?.title ?? context.l10n.shellNoSession,
                maxLines: 1,
                overflow: TextOverflow.ellipsis,
                style: context.text.titleLarge?.copyWith(
                  fontWeight: FontWeight.w600,
                ),
              ),
              if (thread != null && subtitle.isNotEmpty) ...[
                const SizedBox(height: 2),
                Tooltip(
                  richMessage: TextSpan(
                    children: [
                      TextSpan(
                        text: thread.workspacePath,
                        style: const TextStyle(
                          fontFamily: studioCodeFontFamily,
                        ),
                      ),
                      if (isNative)
                        TextSpan(text: '\n${context.l10n.delegationFrozen}'),
                    ],
                  ),
                  child: Text(
                    subtitle,
                    maxLines: 1,
                    overflow: TextOverflow.ellipsis,
                    style: context.text.bodySmall?.copyWith(
                      color: context.colors.onSurfaceVariant,
                    ),
                  ),
                ),
              ],
            ],
          );
          // Actions stay on one row when they fit and stack vertically when the
          // window is too narrow, so the open-workspace menu never overflows.
          final hasWorkspaceTarget =
              state.selectedProject != null && state.selectedRootRow != null;
          final hasHeaderActions = state.agents.isNotEmpty || thread != null;
          final actions = OverflowBar(
            spacing: 8,
            overflowSpacing: 4,
            overflowAlignment: OverflowBarAlignment.start,
            children: [
              if (state.agents.isNotEmpty) ...[
                AgentSwitcherMenu(
                  agents: state.agents,
                  workspaceRows: state.workspaceRows,
                  recoveryIssues: recoveryIssues,
                  selectedThreadId: state.selectedThreadId,
                  pendingInteractionThreadIds: {
                    for (final interaction in state.pendingInteractions)
                      interaction.threadId,
                  },
                ),
              ],
              if (thread != null)
                _SessionCostChip(
                  rootThreadId: thread.threadId,
                  sessionId: thread.sessionId,
                ),
              if (hasWorkspaceTarget) _SessionOpenWorkspaceMenu(state: state),
            ],
          );
          if (constraints.maxWidth < 520) {
            return Column(
              crossAxisAlignment: CrossAxisAlignment.start,
              children: [title, if (hasHeaderActions) actions],
            );
          }
          return Row(
            children: [
              Expanded(child: title),
              if (hasHeaderActions) ...[
                const SizedBox(width: 16),
                // Bound the actions: this non-flexible row child would
                // otherwise receive unbounded width and let the overflow bar
                // stay on one line past the header. The title keeps the rest,
                // and the overflow bar stacks once actions exceed the cap.
                ConstrainedBox(
                  constraints: BoxConstraints(
                    maxWidth:
                        constraints.maxWidth * _headerActionsWidthFraction,
                  ),
                  child: actions,
                ),
              ],
            ],
          );
        },
      ),
    );
  }
}

class _SessionCostChip extends ConsumerWidget {
  const _SessionCostChip({required this.rootThreadId, required this.sessionId});

  final String rootThreadId;
  final String sessionId;

  @override
  Widget build(BuildContext context, WidgetRef ref) {
    final summary = ref.watch(
      sessionCostsStoreProvider(rootThreadId).select((clock) {
        final state = clock.value;
        if (clock.sync.phase == DomainSyncPhase.failed ||
            state?.readFailed == true) {
          return _SessionCostAvailability.failed;
        }
        if (state != null) {
          final totals = state.cost?.costs.standard ?? CostTotals.empty;
          if (totals.completeness != CostCompleteness.empty) return totals;
          if (state.statisticsPending) return _SessionCostAvailability.loading;
          if (!state.statisticsGap) return totals;
        }
        return switch (clock.sync.phase) {
          DomainSyncPhase.connecting ||
          DomainSyncPhase.reconnecting => _SessionCostAvailability.loading,
          _ => _SessionCostAvailability.unavailable,
        };
      }),
    );
    final l10n = context.l10n;
    final unavailableLabel = switch (summary) {
      _SessionCostAvailability.loading => l10n.sessionCostLoading,
      _SessionCostAvailability.failed => l10n.sessionCostReadFailed,
      _ => l10n.sessionCostUnavailable,
    };
    return TextButton(
      key: StudioDriverKeys.sessionCost,
      style: TextButton.styleFrom(
        foregroundColor: context.colors.onSurfaceVariant,
      ),
      onPressed: () => showDialog<void>(
        context: context,
        builder: (context) => _SessionCostDetails(
          rootThreadId: rootThreadId,
          sessionId: sessionId,
        ),
      ),
      child: switch (summary) {
        final CostTotals totals => CostSummaryReadout(totals: totals),
        _ => Tooltip(
          message: unavailableLabel,
          excludeFromSemantics: true,
          child: Text('—', semanticsLabel: unavailableLabel),
        ),
      },
    );
  }
}

enum _SessionCostAvailability { loading, unavailable, failed }

class _SessionCostDetails extends ConsumerWidget {
  const _SessionCostDetails({
    required this.rootThreadId,
    required this.sessionId,
  });

  final String rootThreadId;
  final String sessionId;

  @override
  Widget build(BuildContext context, WidgetRef ref) {
    final clock = ref.watch(visibleSessionCostsProvider(rootThreadId));
    final state = clock.value;
    final cost = state?.cost;
    final failed = clock.sync.phase == DomainSyncPhase.failed;
    final l10n = context.l10n;
    return AlertDialog(
      title: Text(l10n.sessionAllAgentsCostTooltip),
      scrollable: true,
      content: SizedBox(
        width: 460,
        child: Column(
          crossAxisAlignment: CrossAxisAlignment.start,
          children: [
            if (state == null && !failed)
              LinearProgressIndicator(semanticsLabel: l10n.statusCost),
            if (state != null)
              CostDetails(costs: cost?.costs ?? CostSummary.empty),
            for (final label in ledgerHealthLabels(
              context,
              pending: state?.statisticsPending ?? false,
              gap: state?.statisticsGap ?? false,
              readFailed: failed || (state?.readFailed ?? false),
            ))
              Text(label),
            for (final group in cost?.purposeCosts ?? const <PurposeCostView>[])
              ExpansionTile(
                key: ValueKey(group.purpose),
                title: Text(_purposeLabel(context, group.purpose)),
                children: [CostDetails(costs: group.costs, compact: true)],
              ),
            if (state != null)
              ExpansionTile(
                key: const ValueKey('session-costs-by-account'),
                tilePadding: EdgeInsets.zero,
                title: Text(l10n.costAccountTotals),
                children: [
                  _SessionAccountCostGroups(
                    rootThreadId: rootThreadId,
                    sessionId: sessionId,
                    displayedCosts: cost?.costs ?? CostSummary.empty,
                  ),
                ],
              ),
          ],
        ),
      ),
    );
  }
}

class _SessionAccountCostGroups extends ConsumerWidget {
  const _SessionAccountCostGroups({
    required this.rootThreadId,
    required this.sessionId,
    required this.displayedCosts,
  });

  final String rootThreadId;
  final String sessionId;
  final CostSummary displayedCosts;

  @override
  Widget build(BuildContext context, WidgetRef ref) {
    final l10n = context.l10n;
    final text = context.text;
    final query = (
      sessionId: sessionId,
      startUtc: null,
      endUtc: null,
      groupBy: UsageCostGroupBy.account,
    );
    ref.listen(
      visibleSessionCostsProvider(rootThreadId).select(
        (clock) =>
            clock.value?.source?.ledgerRevision ??
            BigInt.from(clock.value?.revision ?? 0),
      ),
      (_, _) => ref.invalidate(costLedgerProvider(query)),
    );
    final ledger = ref.watch(costLedgerProvider(query));
    final labels = ref.watch(accountsStateProvider).accounts;
    final projection = ledger.value;
    return Column(
      crossAxisAlignment: CrossAxisAlignment.start,
      spacing: 8,
      children: [
        if (ledger.hasError)
          Text(
            l10n.costReadFailed,
            style: text.bodySmall?.copyWith(color: context.colors.error),
          )
        else if (projection == null)
          const LinearProgressIndicator()
        else ...[
          if (ledger.isLoading)
            Text(l10n.costAccountGroupsRefreshing, style: text.bodySmall)
          // The ledger revision is writer-local. Session costs have their
          // own publication sequence, so compare their reported cost scopes.
          else if (projection.costs != displayedCosts)
            Text(l10n.costAccountGroupsUnaligned, style: text.bodySmall),
          for (final line in ledgerHealthLabels(
            context,
            pending: projection.health.statisticsPending,
            gap: projection.health.statisticsGap,
            readFailed: projection.health.readFailed,
          ))
            Text(line, style: text.bodySmall),
          if (projection.groups.isEmpty)
            Text(l10n.costNoRecords, style: text.bodySmall),
          for (final group in projection.groups)
            StatusDetailPanel(
              title: group.id == null
                  ? l10n.costUnattributed
                  : labels
                            .where((a) => a.identity.accountId == group.id)
                            .firstOrNull
                            ?.name ??
                        group.id!,
              children: [
                CostDetails(costs: group.costs, compact: true),
                for (final account in labels.where(
                  (a) => a.identity.accountId == group.id,
                ))
                  if (account.billingPolicy case final policy?) ...[
                    Text(l10n.costCurrentPolicy, style: text.labelSmall),
                    BillingPolicySummary(
                      policy: policy,
                      explicit: account.billingPolicyOverride != null,
                    ),
                  ],
              ],
            ),
        ],
      ],
    );
  }
}

String _purposeLabel(BuildContext context, String? purpose) =>
    switch (purpose) {
      'main' || 'turn' => context.l10n.costPurposeMain,
      'summary' => context.l10n.costPurposeSummary,
      'review' => context.l10n.costPurposeReview,
      'title' => context.l10n.costPurposeTitle,
      null => context.l10n.costPurposeUnknown,
      String value => value,
    };

/// 会话顶栏「打开工作区」菜单：并列 VS Code、Zed 与终端三个外部入口。
///
/// 有当前会话及所属项目即显示入口，不以编辑器安装情况控制整个入口；
/// 三项各自探测可用性，不可用时禁用并说明原因。目标取自所选会话。
class _SessionOpenWorkspaceMenu extends ConsumerWidget {
  const _SessionOpenWorkspaceMenu({required this.state});

  final HeaderView state;

  @override
  Widget build(BuildContext context, WidgetRef ref) {
    final project = state.selectedProject;
    final thread = state.selectedRootRow;
    if (project == null || thread == null) {
      return const SizedBox.shrink();
    }
    final vsCodeAvailable =
        ref.watch(vsCodeAvailabilityProvider).value ?? false;
    final zedAvailable = ref.watch(zedAvailabilityProvider).value ?? false;
    final terminalAvailable =
        ref.watch(terminalAvailabilityProvider).value ?? false;
    final label = context.l10n.sessionOpenWorkspace;
    // 悬停与读屏都暴露完整打开目标；远端项目补充 Host 别名前缀。
    final alias = project.sshAlias;
    final targetDescription = alias == null
        ? thread.workspacePath
        : '$alias:${thread.workspacePath}';
    return StudioMenuButton(
      tooltip: '$label\n$targetDescription',
      buttonKey: StudioDriverKeys.sessionOpenWorkspaceMenu,
      alignmentOffset: const Offset(6, 6),
      menuChildren: [
        workspaceOpenMenuItem(
          key: StudioDriverKeys.sessionOpenWorkspaceVsCode,
          icon: const HostAppLogo(
            app: HostAppIcon.vsCode,
            fallback: Icons.code,
          ),
          label: context.l10n.sessionOpenInVsCode,
          targetDescription: targetDescription,
          available: vsCodeAvailable,
          unavailableReason: context.l10n.sessionVsCodeUnavailable,
          onActivated: () =>
              _openThreadWorkspaceInVsCode(context, ref, project, thread),
        ),
        workspaceOpenMenuItem(
          key: StudioDriverKeys.sessionOpenWorkspaceZed,
          icon: const HostAppLogo(app: HostAppIcon.zed, fallback: Icons.code),
          label: context.l10n.sessionOpenInZed,
          targetDescription: targetDescription,
          available: zedAvailable,
          unavailableReason: context.l10n.sessionZedUnavailable,
          onActivated: () =>
              _openThreadWorkspaceInZed(context, ref, project, thread),
        ),
        workspaceOpenMenuItem(
          key: StudioDriverKeys.sessionOpenWorkspaceTerminal,
          icon: const HostAppLogo(
            app: HostAppIcon.terminal,
            fallback: Icons.terminal,
          ),
          label: context.l10n.sessionOpenInTerminal,
          targetDescription: targetDescription,
          available: terminalAvailable,
          unavailableReason: _terminalUnavailableReason(context),
          onActivated: () =>
              _openThreadWorkspaceInTerminal(context, ref, project, thread),
        ),
      ],
      child: Row(
        mainAxisSize: MainAxisSize.min,
        children: [
          Icon(
            Icons.folder_open_outlined,
            size: 18,
            color: context.colors.onSurfaceVariant,
          ),
          const SizedBox(width: 8),
          Text(label),
          const SizedBox(width: 4),
          Icon(
            Icons.keyboard_arrow_down,
            size: 16,
            color: context.colors.onSurfaceVariant,
          ),
        ],
      ),
    );
  }
}

/// 终端不可用的原因按宿主终端入口说明，不猜测其他已安装终端；
/// 页眉菜单与侧栏会话菜单共用。
String _terminalUnavailableReason(BuildContext context) {
  if (isWindowsPlatform) {
    return context.l10n.sessionTerminalUnavailableWindows;
  }
  if (isLinuxPlatform) {
    return context.l10n.sessionTerminalUnavailableLinux;
  }
  return context.l10n.sessionTerminalUnavailableGeneric;
}

/// 会话级「在 VS Code 打开工作区」：目标始终由会话 canonical
/// `workspacePath` 与项目 SSH 别名决定，远端复用 `~/.ssh/config` 真实
/// 配置；失败通过 SnackBar 反馈，不新增后端能力。供会话页眉菜单与侧栏
/// 会话菜单共用。
Future<void> _openThreadWorkspaceInVsCode(
  BuildContext context,
  WidgetRef ref,
  StudioProject project,
  SessionDirectoryRow row,
) async {
  final messenger = ScaffoldMessenger.maybeOf(context);
  final l10n = context.l10n;
  // launcher 必须在首个 await 前读取；context 失效后再访问 ref 会抛错。
  final launcher = ref.read(vsCodeLauncherProvider);
  String? uri;
  String? failure;
  if (project.sshAlias case final alias?) {
    try {
      // SSH 列表没有命令 lane。这里直接读 data source，不往 data/ 补方法。
      final servers = await ref
          .read(anyworkClientProvider)
          .remote
          .listSshServers();
      // await 恢复后先确认 context 仍在，再继续启动或反馈 UI。
      if (!context.mounted) return;
      final server = servers
          .where((server) => server.alias == alias)
          .firstOrNull;
      if (server == null) {
        failure = l10n.sessionOpenServerMissing;
      } else {
        uri = buildRemoteVsCodeFolderUri(
          alias: server.alias,
          remotePath: row.workspacePath,
        );
      }
    } on Object {
      failure = l10n.sessionVsCodeOpenFailed;
    }
  } else {
    uri = buildLocalVsCodeFolderUri(row.workspacePath);
  }
  if (uri != null) {
    try {
      await launcher(uri);
    } on Object {
      failure = l10n.sessionVsCodeOpenFailed;
    }
  }
  if (failure != null &&
      context.mounted &&
      messenger != null &&
      messenger.mounted) {
    messenger.showSnackBar(SnackBar(content: Text(failure)));
  }
}

/// 会话级「在 Zed 打开工作区」，与 [_openThreadWorkspaceInVsCode] 共享
/// 同一 canonical 打开目标语义。
Future<void> _openThreadWorkspaceInZed(
  BuildContext context,
  WidgetRef ref,
  StudioProject project,
  SessionDirectoryRow row,
) async {
  final messenger = ScaffoldMessenger.maybeOf(context);
  final l10n = context.l10n;
  // launcher 必须在首个 await 前读取；context 失效后再访问 ref 会抛错。
  final launcher = ref.read(zedLauncherProvider);
  ZedWorkspaceTarget? target;
  String? failure;
  if (project.sshAlias case final alias?) {
    try {
      // SSH 列表没有命令 lane。这里直接读 data source，不往 data/ 补方法。
      final servers = await ref
          .read(anyworkClientProvider)
          .remote
          .listSshServers();
      // await 恢复后先确认 context 仍在，再继续启动或反馈 UI。
      if (!context.mounted) return;
      final server = servers
          .where((server) => server.alias == alias)
          .firstOrNull;
      if (server == null) {
        failure = l10n.sessionOpenServerMissing;
      } else {
        target = RemoteSshZedWorkspaceTarget(
          alias: server.alias,
          remotePath: row.workspacePath,
        );
      }
    } on Object {
      failure = l10n.sessionZedOpenFailed;
    }
  } else {
    target = LocalZedWorkspaceTarget(directory: row.workspacePath);
  }
  if (target != null) {
    try {
      await launcher(target);
    } on Object {
      failure = l10n.sessionZedOpenFailed;
    }
  }
  if (failure != null &&
      context.mounted &&
      messenger != null &&
      messenger.mounted) {
    messenger.showSnackBar(SnackBar(content: Text(failure)));
  }
}

/// 会话级「在终端打开工作区」，与 [_openThreadWorkspaceInVsCode] 共享
/// 同一 canonical 打开目标语义。
Future<void> _openThreadWorkspaceInTerminal(
  BuildContext context,
  WidgetRef ref,
  StudioProject project,
  SessionDirectoryRow row,
) async {
  final messenger = ScaffoldMessenger.maybeOf(context);
  final l10n = context.l10n;
  // launcher 必须在首个 await 前读取；context 失效后再访问 ref 会抛错。
  final launcher = ref.read(terminalLauncherProvider);
  HostTerminalTarget? target;
  String? failure;
  if (project.sshAlias case final alias?) {
    try {
      // SSH 列表没有命令 lane。这里直接读 data source，不往 data/ 补方法。
      final servers = await ref
          .read(anyworkClientProvider)
          .remote
          .listSshServers();
      // await 恢复后先确认 context 仍在，再继续启动或反馈 UI。
      if (!context.mounted) return;
      final server = servers
          .where((server) => server.alias == alias)
          .firstOrNull;
      if (server == null) {
        failure = l10n.sessionOpenServerMissing;
      } else {
        target = RemoteSshTerminalTarget(
          alias: server.alias,
          remotePath: row.workspacePath,
        );
      }
    } on Object {
      failure = l10n.sessionTerminalOpenFailed;
    }
  } else {
    target = LocalHostTerminalTarget(directory: row.workspacePath);
  }
  if (target != null) {
    try {
      await launcher(target);
    } on Object {
      failure = l10n.sessionTerminalOpenFailed;
    }
  }
  if (failure != null &&
      context.mounted &&
      messenger != null &&
      messenger.mounted) {
    messenger.showSnackBar(SnackBar(content: Text(failure)));
  }
}

/// 宽屏顶栏 actions 最多占用的横向比例，其余横向空间留给会话标题。
const double _headerActionsWidthFraction = 0.7;

class _Footer extends StatelessWidget {
  const _Footer({
    required this.threadId,
    required this.compact,
    this.contentKey,
  });

  final String threadId;

  /// 矮窗口紧凑布局：只收缩 composer 的留白与输入行数，不隐藏任何操作。
  final bool compact;

  /// footer 区域的可定位句柄（供驱动按区域定位）。
  final Key? contentKey;

  @override
  Widget build(BuildContext context) {
    final footer = DecoratedBox(
      decoration: BoxDecoration(color: context.colors.surface),
      child: LayoutBuilder(
        builder: (context, constraints) => Column(
          mainAxisSize: MainAxisSize.min,
          children: [
            // 活动条使用输入区布局后的剩余高度，展开时只压缩自身。
            Flexible(
              fit: FlexFit.loose,
              child: LiveStatusBar(threadId: threadId),
            ),
            // Column 会用无界高度测量非 flex 子项。把底部区的高度上限传给
            // ComposerDockView，让长问答表单在已有的滚动容器内显示。
            ConstrainedBox(
              constraints: BoxConstraints(maxHeight: constraints.maxHeight),
              child: Composer(
                target: ComposerTarget.thread(threadId: threadId),
                compact: compact,
              ),
            ),
          ],
        ),
      ),
    );
    return contentKey == null
        ? footer
        : KeyedSubtree(key: contentKey, child: footer);
  }
}

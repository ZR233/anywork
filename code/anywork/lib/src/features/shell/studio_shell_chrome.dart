part of 'studio_shell.dart';

class SessionHeader extends ConsumerWidget {
  const SessionHeader({required this.state, super.key});

  final HeaderView state;

  @override
  Widget build(BuildContext context, WidgetRef ref) {
    final thread = state.selectedRootRow;
    final members = thread == null
        ? null
        : ref.watch(sessionAgentsProvider(thread.sessionId));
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
              if (members != null &&
                  (members.sync.phase == DomainSyncPhase.failed ||
                      members.sync.phase == DomainSyncPhase.reconnecting))
                Tooltip(
                  message:
                      members.sync.errorMessage ??
                      context.l10n.settingsSyncStateReconnecting,
                  child: IconButton(
                    icon: const Icon(Icons.sync_problem_outlined),
                    onPressed: members.sync.phase == DomainSyncPhase.failed
                        ? () => ref
                              .read(anyworkClientProvider)
                              .retryResource<SessionAgentsState>(
                                thread!.sessionId,
                              )
                        : null,
                    tooltip: context.l10n.sidebarRetry,
                    key: const ValueKey('session-members-sync'),
                  ),
                )
              else if (members != null && !members.loaded)
                const SizedBox.square(
                  dimension: 16,
                  child: CircularProgressIndicator(strokeWidth: 2),
                ),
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
                  sessionId: thread.sessionId,
                  agents: state.agents,
                ),
              if (thread != null &&
                  thread.workspaceMode == ThreadWorkspaceMode.worktree)
                ThreadWorktreeStatusPill(threadId: thread.threadId),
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
  const _SessionCostChip({required this.sessionId, required this.agents});

  final String sessionId;
  final List<StudioAgentView> agents;

  @override
  Widget build(BuildContext context, WidgetRef ref) {
    final view = ref.watch(
      visibleSessionCostsProvider(sessionId).select((clock) {
        final state = clock.value;
        if (clock.sync.phase == DomainSyncPhase.failed) {
          return const _SessionCostView.state(_SessionCostAvailability.failed);
        }
        if (state != null) {
          final costs = state.cost?.costs ?? CostSummary.empty;
          if (costs.standard.completeness != CostCompleteness.empty) {
            return _SessionCostView.costs(costs);
          }
          if (state.statisticsPending) {
            return const _SessionCostView.state(
              _SessionCostAvailability.loading,
            );
          }
          if (!state.statisticsGap) return _SessionCostView.costs(costs);
        }
        return switch (clock.sync.phase) {
          DomainSyncPhase.connecting || DomainSyncPhase.reconnecting =>
            const _SessionCostView.state(_SessionCostAvailability.loading),
          _ => const _SessionCostView.state(
            _SessionCostAvailability.unavailable,
          ),
        };
      }),
    );
    final l10n = context.l10n;
    final unavailableLabel = switch (view.availability) {
      _SessionCostAvailability.loading => l10n.sessionCostLoading,
      _SessionCostAvailability.failed => l10n.sessionCostReadFailed,
      _ => l10n.sessionCostUnavailable,
    };
    return TextButton(
      key: StudioDriverKeys.sessionCost,
      style: TextButton.styleFrom(
        foregroundColor: context.colors.onSurfaceVariant,
      ),
      onPressed: () {
        if (view.availability == _SessionCostAvailability.failed) {
          ref
              .read(anyworkClientProvider)
              .retryResource<SessionCostsStateView>(sessionId);
        }
        showDialog<void>(
          context: context,
          builder: (context) =>
              _SessionCostDetails(sessionId: sessionId, agents: agents),
        );
      },
      child: switch (view.costs) {
        final costs? => Tooltip(
          richMessage: TextSpan(
            children: [
              TextSpan(
                text:
                    '${l10n.costStandard}: '
                    '${costTotalsLabel(context, costs.standard)}\n',
              ),
              TextSpan(
                text:
                    '${l10n.costActual}: '
                    '${costTotalsLabel(context, costs.actual)}\n',
              ),
              TextSpan(
                text:
                    '${l10n.costTelemetryTitle}: '
                    '${costCoverageRatio(context, costs.standard.coverage)}',
              ),
            ],
          ),
          child: CostSummaryReadout(totals: costs.standard),
        ),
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

/// One selected session-cost reading: either both dimensions or why there is
/// none yet. Equality keeps the toolbar from rebuilding on unrelated syncs.
class _SessionCostView {
  const _SessionCostView.costs(this.costs) : availability = null;
  const _SessionCostView.state(this.availability) : costs = null;

  final CostSummary? costs;
  final _SessionCostAvailability? availability;

  @override
  bool operator ==(Object other) =>
      other is _SessionCostView &&
      other.costs == costs &&
      other.availability == availability;

  @override
  int get hashCode => Object.hash(costs, availability);
}

class _SessionCostDetails extends ConsumerWidget {
  const _SessionCostDetails({required this.sessionId, required this.agents});

  final String sessionId;
  final List<StudioAgentView> agents;

  @override
  Widget build(BuildContext context, WidgetRef ref) {
    final clock = ref.watch(visibleSessionCostsProvider(sessionId));
    final state = clock.value;
    final costs = state?.cost?.costs ?? CostSummary.empty;
    final failed = clock.sync.phase == DomainSyncPhase.failed;
    return SessionCostDialog(
      agentCount: agents.length,
      costs: state == null && !failed ? null : costs,
      extraLines: ledgerHealthLabels(
        context,
        pending: state?.statisticsPending ?? false,
        gap: state?.statisticsGap ?? false,
        readFailed: failed,
      ),
      groupsBuilder: (groupBy, dimension, showInlineCoverage) =>
          _SessionCostGroups(
            sessionId: sessionId,
            agents: agents,
            groupBy: groupBy,
            dimension: dimension,
            showInlineCoverage: showInlineCoverage,
            displayedCosts: costs,
          ),
    );
  }
}

class _SessionCostGroups extends ConsumerStatefulWidget {
  const _SessionCostGroups({
    required this.sessionId,
    required this.agents,
    required this.groupBy,
    required this.dimension,
    required this.showInlineCoverage,
    required this.displayedCosts,
  });

  final String sessionId;
  final List<StudioAgentView> agents;
  final UsageCostGroupBy groupBy;
  final CostDimension dimension;
  final bool showInlineCoverage;
  final CostSummary displayedCosts;

  @override
  ConsumerState<_SessionCostGroups> createState() => _SessionCostGroupsState();
}

class _SessionCostGroupsState extends ConsumerState<_SessionCostGroups> {
  /// Last ledger stamp this grouping was read for, so one session-cost change
  /// re-reads once instead of invalidating on every rebuild.
  Object? _stamp;

  @override
  Widget build(BuildContext context) {
    final ref = this.ref;
    final l10n = context.l10n;
    final text = context.text;
    final query = (
      sessionId: widget.sessionId,
      startUtc: null,
      endUtc: null,
      groupBy: widget.groupBy,
    );
    final ledgerRevision = ref.watch(
      visibleSessionCostsProvider(widget.sessionId)
          .select((clock) => clock.value?.ledgerRevision),
    );
    final ownerEpoch = ref.watch(
      visibleSessionCostOwnerEpochProvider(widget.sessionId),
    );
    final stamp = ledgerRevision == null
        ? null
        : (widget.sessionId, ownerEpoch, ledgerRevision);
    if (_stamp != null && _stamp != stamp) {
      WidgetsBinding.instance.addPostFrameCallback((_) {
        if (mounted) ref.invalidate(costLedgerProvider(query));
      });
    }
    _stamp = stamp;

    final ledger = ref.watch(costLedgerProvider(query));
    final accounts = ref.watch(accountsStateProvider).accounts;
    final projection = ledger.value;
    if (ledger.hasError) {
      return Text(
        l10n.costReadFailed,
        style: text.bodySmall?.copyWith(color: context.colors.error),
      );
    }
    // First ledger read: the bars appear when it resolves. An indeterminate
    // indicator here would animate forever and never let a test settle.
    if (projection == null) return const SizedBox.shrink();

    CostBreakdownRow rowFor(CostLedgerGroup group) {
      switch (widget.groupBy) {
        case UsageCostGroupBy.agent:
          final key = group.agent;
          final agent = key == null
              ? null
              : widget.agents
                    .where(
                      (agent) =>
                          agent.agentId == key.agentId &&
                          agent.sessionId == key.sessionId,
                    )
                    .firstOrNull;
          final task = agent?.task.trim() ?? '';
          final role = agent?.role.trim() ?? '';
          final model = agent?.frozenModel?.modelId ?? '';
          return CostBreakdownRow(
            id: key?.agentId ?? group.id ?? l10n.costUnknown,
            label: task.isNotEmpty
                ? task
                : role.isNotEmpty
                ? role
                : group.id ?? l10n.costUnknown,
            tag: model.isNotEmpty ? model : null,
            role: agent?.isChildAgent == true && role.isNotEmpty ? role : null,
            primary: agent?.isRootAgent ?? false,
            indented: agent?.isChildAgent ?? false,
            costs: group.costs,
          );
        case UsageCostGroupBy.account:
          final account = accounts
              .where((account) => account.identity.accountId == group.id)
              .firstOrNull;
          final policy = account?.billingPolicy;
          return CostBreakdownRow(
            id: group.id ?? l10n.costUnattributed,
            label: group.id == null
                ? l10n.costUnattributed
                : account?.name ?? group.id!,
            costs: group.costs,
            details: policy == null
                ? null
                : Column(
                    crossAxisAlignment: CrossAxisAlignment.start,
                    children: [
                      Text(l10n.costCurrentPolicy, style: text.labelSmall),
                      BillingPolicySummary(
                        policy: policy,
                        explicit: account!.billingPolicyOverride != null,
                      ),
                    ],
                  ),
          );
        case UsageCostGroupBy.purpose:
          return CostBreakdownRow(
            id: group.id ?? l10n.costPurposeUnknown,
            label: _purposeLabel(context, group.id),
            costs: group.costs,
          );
        case UsageCostGroupBy.model:
          return CostBreakdownRow(
            id: group.id ?? l10n.costUnknown,
            label: group.id ?? l10n.costUnknown,
            costs: group.costs,
          );
        case UsageCostGroupBy.utcDay:
          return CostBreakdownRow(
            id: '${group.utcDay}',
            label: '${group.utcDay}',
            costs: group.costs,
          );
      }
    }

    return Column(
      crossAxisAlignment: CrossAxisAlignment.start,
      spacing: 8,
      children: [
        if (ledger.isLoading)
          Text(l10n.costAccountGroupsRefreshing, style: text.bodySmall)
        // The ledger revision is writer-local. Session costs have their
        // own publication sequence, so compare their reported cost scopes.
        else if (projection.costs != widget.displayedCosts)
          Text(l10n.costAccountGroupsUnaligned, style: text.bodySmall),
        for (final label in ledgerHealthLabels(
          context,
          pending: projection.health.statisticsPending,
          gap: projection.health.statisticsGap,
          readFailed: projection.health.readFailed,
        ))
          Text(label, style: text.bodySmall),
        CostBreakdownBarList(
          rows: [for (final group in projection.groups) rowFor(group)],
          dimension: widget.dimension,
          showInlineCoverage: widget.showInlineCoverage,
        ),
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
    final drives = ref.watch(
      appGraphProvider.select((graph) => graph.desktopFiles),
    );
    final alias = project.sshAlias;
    final targetDescription = alias == null
        ? thread.workspacePath
        : '$alias:${thread.workspacePath}';
    return StudioMenuButton(
      tooltip: '$label\n$targetDescription',
      buttonKey: StudioDriverKeys.sessionOpenWorkspaceMenu,
      alignmentOffset: const Offset(6, 6),
      menuChildren: [
        if (alias != null && drives != null)
          _NetworkDriveMenu(
            key: ValueKey(thread.threadId),
            files: drives,
            id: thread.threadId,
          ),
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

class _Footer extends ConsumerWidget {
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
  Widget build(BuildContext context, WidgetRef ref) {
    final row = ref.watch(threadMetadataStoreProvider(threadId)).frame?.row;
    final worktree =
        row != null &&
            row.isRootRow &&
            !row.archived &&
            row.workspaceMode == ThreadWorkspaceMode.worktree
        ? ref.watch(threadWorktreeStatusProvider(threadId)).value
        : null;
    final missing = worktree != null && showsMissingWorktreeBanner(worktree);
    final composer = Composer(
      target: ComposerTarget.thread(threadId: threadId),
      hasLiveStatusBar: true,
      compact: compact,
    );
    final footer = DecoratedBox(
      decoration: BoxDecoration(color: context.colors.surface),
      child: LayoutBuilder(
        builder: (context, constraints) => Column(
          mainAxisSize: MainAxisSize.min,
          children: [
            if (missing)
              Padding(
                padding: const EdgeInsets.fromLTRB(24, 0, 24, 8),
                child: Center(
                  child: ConstrainedBox(
                    constraints: const BoxConstraints(
                      maxWidth: StudioLayout.conversationWidth,
                    ),
                    child: MissingWorktreeBanner(
                      status: worktree,
                      onRecreate: () async {
                        final messenger = ScaffoldMessenger.maybeOf(context);
                        await ref
                            .read(anyworkClientProvider)
                            .threadCommands
                            .recreateThreadWorktree(threadId: threadId);
                        ref.invalidate(threadWorktreeStatusProvider(threadId));
                        if (context.mounted && messenger != null) {
                          messenger.showSnackBar(
                            SnackBar(
                              content: Text(
                                context.l10n.worktreeStatusRecreated,
                              ),
                              behavior: SnackBarBehavior.floating,
                              duration: const Duration(seconds: 3),
                            ),
                          );
                        }
                      },
                      onArchive: row == null
                          ? null
                          : () => unawaited(
                              removeThreadFromShell(
                                context,
                                ref.read(anyworkClientProvider),
                                row,
                                deleting: false,
                              ),
                            ),
                    ),
                  ),
                ),
              ),
            // 活动条使用输入区布局后的剩余高度，展开时只压缩自身。
            Flexible(
              fit: FlexFit.loose,
              child: LiveStatusBar(threadId: threadId),
            ),
            // Column 会用无界高度测量非 flex 子项。把底部区的高度上限传给
            // ComposerDockView，让长问答表单在已有的滚动容器内显示。
            ConstrainedBox(
              constraints: BoxConstraints(maxHeight: constraints.maxHeight),
              child: missing
                  ? Column(
                      mainAxisSize: MainAxisSize.min,
                      children: [
                        Padding(
                          padding: const EdgeInsets.fromLTRB(24, 0, 24, 6),
                          child: Center(
                            child: ConstrainedBox(
                              constraints: const BoxConstraints(
                                maxWidth: StudioLayout.conversationWidth,
                              ),
                              child: Row(
                                children: [
                                  Icon(
                                    Icons.lock_outline,
                                    size: 14,
                                    color: context.colors.onSurfaceVariant,
                                  ),
                                  const SizedBox(width: 6),
                                  Expanded(
                                    child: Text(
                                      context
                                          .l10n
                                          .missingWorktreeComposerBlocked,
                                      style: context.text.labelSmall?.copyWith(
                                        color: context.colors.onSurfaceVariant,
                                      ),
                                    ),
                                  ),
                                ],
                              ),
                            ),
                          ),
                        ),
                        IgnorePointer(
                          child: Opacity(opacity: 0.5, child: composer),
                        ),
                      ],
                    )
                  : composer,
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

class _NetworkDriveMenu extends StatefulWidget {
  const _NetworkDriveMenu({super.key, required this.files, required this.id});
  final DesktopFiles files;
  final String id;
  @override
  State<_NetworkDriveMenu> createState() => _NetworkDriveMenuState();
}

class _NetworkDriveMenuState extends State<_NetworkDriveMenu> {
  late final _state = widget.files.access(widget.id, DesktopAction.status);
  Future<void> _run(DesktopAction action, {bool copy = false}) async {
    final files = widget.files;
    final id = widget.id;
    final messenger = ScaffoldMessenger.maybeOf(context);
    final error = context.l10n.driveUnsupported;
    try {
      final drive = await files.access(id, action);
      if (action == DesktopAction.unmount) return;
      final path = drive.path;
      if (path == null) throw StateError(error);
      if (copy) {
        await Clipboard.setData(ClipboardData(text: path));
      } else {
        await openMountedDirectory(path);
      }
    } catch (e) {
      if (messenger != null && messenger.mounted) {
        messenger.showSnackBar(SnackBar(content: Text('$error\n$e')));
      }
    }
  }

  @override
  Widget build(BuildContext context) => FutureBuilder<DesktopFile>(
    future: _state,
    builder: (context, snapshot) {
      final data = snapshot.data;
      final path = data?.path;
      final l = context.l10n;
      if (path == null) {
        return MenuItemButton(
          leadingIcon: const Icon(Icons.storage_outlined),
          onPressed: data?.enabled == true
              ? () => _run(DesktopAction.mount)
              : null,
          child: Text(l.mountNetworkDrive),
        );
      }
      return SubmenuButton(
        leadingIcon: const Icon(Icons.storage_outlined),
        menuChildren: [
          MenuItemButton(
            onPressed: () => _run(DesktopAction.status),
            child: Text(l.openNetworkFolder),
          ),
          MenuItemButton(
            onPressed: () => _run(DesktopAction.status, copy: true),
            child: Text(l.copyNetworkPath),
          ),
          MenuItemButton(
            onPressed: () => _run(DesktopAction.unmount),
            child: Text(l.unmountNetworkDrive),
          ),
        ],
        child: Text('$path · ${l.networkDrive}'),
      );
    },
  );
}

part of 'studio_sidebar.dart';

class SidebarProjectRow extends StatelessWidget {
  const SidebarProjectRow({
    super.key,
    required this.project,
    required this.selected,
    required this.expanded,
    required this.pinned,
    required this.onToggle,
    required this.onNewSession,
    required this.onAction,
    this.recoveryIssue,
    this.touchMode = false,
  });

  final StudioProject project;
  final bool selected;
  final bool expanded;
  final bool pinned;

  /// 折叠或展开该项目；筛选/归档态强制展开时为空，避免写入用户不可见的折叠状态。
  final VoidCallback? onToggle;
  final VoidCallback onNewSession;
  final ValueChanged<SidebarProjectAction> onAction;
  final StudioRecoveryIssue? recoveryIssue;
  final bool touchMode;

  @override
  Widget build(BuildContext context) {
    final issue = recoveryIssue;
    final target = touchMode ? 44.0 : 28.0;
    final blocked = issue?.blocksAccess == true;
    return KeyedSubtree(
      key: StudioDriverKeys.projectRow(project.id),
      child: Semantics(
        expanded: expanded,
        child: _SidebarHoverDetail(
          detailBuilder: (context) => Column(
            mainAxisSize: MainAxisSize.min,
            crossAxisAlignment: CrossAxisAlignment.start,
            children: [
              _projectDetailCard(context),
              if (issue != null) Text(context.recoveryIssueLabel(issue)),
            ],
          ),
          child: _SidebarTile(
            selected: selected,
            emphasized: true,
            title: project.name,
            leadingPadding: 0,
            leading: Row(
              mainAxisSize: MainAxisSize.min,
              children: [
                // 展开指示槽位不是独立按钮：整行都可折叠，指示只负责视觉与命中定位。
                SizedBox.square(
                  key: StudioDriverKeys.projectExpand(project.id),
                  dimension: target,
                  child: Center(
                    child: Icon(
                      expanded ? Icons.expand_more : Icons.chevron_right,
                      size: 16,
                      color: context.colors.onSurfaceVariant,
                    ),
                  ),
                ),
                SizedBox.square(
                  dimension: 16,
                  child: Center(
                    child: Icon(
                      project.sshAlias == null
                          ? Icons.folder_outlined
                          : Icons.dns_outlined,
                      size: 16,
                      color: context.colors.onSurfaceVariant,
                    ),
                  ),
                ),
                const SizedBox(width: 6),
              ],
            ),
            onTap: onToggle,
            // 阻塞恢复问题的项目行即使整行可点，右侧更多菜单（含重试入口）仍常显。
            alwaysShowActions: blocked,
            showActionsWhenDisabled: false,
            touchMode: touchMode,
            trailing: Row(
              mainAxisSize: MainAxisSize.min,
              children: [
                if (project.sshAlias != null)
                  Tooltip(
                    message: project.sshAlias!,
                    child: ConstrainedBox(
                      constraints: const BoxConstraints(maxWidth: 64),
                      child: Padding(
                        padding: const EdgeInsets.symmetric(horizontal: 3),
                        child: Text(
                          project.sshAlias!,
                          maxLines: 1,
                          overflow: TextOverflow.ellipsis,
                          style: context.text.labelSmall,
                        ),
                      ),
                    ),
                  ),
                if (issue != null)
                  RecoveryIssueIndicator(issue: issue, size: 16),
                // 常驻新建入口：折叠热区与项目的行内操作互不干扰。
                _tileIconButton(
                  key: StudioDriverKeys.projectNewSession(project.id),
                  tooltip:
                      '${context.l10n.sidebarNewSession} · ${project.name}',
                  icon: Icons.add,
                  minTarget: target,
                  onPressed: blocked ? null : onNewSession,
                ),
              ],
            ),
            actions: SidebarProjectMenu(
              menuKey: StudioDriverKeys.projectMenu(project.id),
              pinned: pinned,
              minTarget: target,
              recoveryIssueId: issue?.scope == RecoveryIssueScope.project
                  ? issue?.id
                  : null,
              canRetryRecovery:
                  issue?.scope == RecoveryIssueScope.project &&
                  issue?.canRetry == true,
              onAction: onAction,
            ),
          ),
        ),
      ),
    );
  }

  Widget _projectDetailCard(BuildContext context) {
    final alias = project.sshAlias;
    final environment = alias == null
        ? context.l10n.sidebarLocal
        : 'SSH · $alias';
    return Column(
      crossAxisAlignment: CrossAxisAlignment.start,
      mainAxisSize: MainAxisSize.min,
      children: [
        // 详情卡内部可滚动，完整展示 canonical 项目名，不设行数上限；
        // 截断只发生在行内单行渲染。
        Text(
          project.name,
          style: context.text.labelLarge?.copyWith(fontWeight: FontWeight.w600),
        ),
        const SizedBox(height: 8),
        _SidebarDetailRow(
          leading: Icon(
            alias == null ? Icons.computer_outlined : Icons.dns_outlined,
            size: 15,
            color: context.colors.onSurfaceVariant,
          ),
          value: environment,
        ),
        _SidebarDetailRow(
          leading: Icon(
            Icons.folder_open_outlined,
            size: 15,
            color: context.colors.onSurfaceVariant,
          ),
          value: project.path,
          monospace: true,
        ),
      ],
    );
  }
}

/// Loading, missing and failure are distinct; only this identity may be retained.
class SidebarThreadContent extends StatelessWidget {
  const SidebarThreadContent({
    super.key,
    required this.threadId,
    required this.row,
    required this.loading,
    required this.loaded,
    required this.error,
    required this.onRetry,
    required this.rowBuilder,
  });

  final String threadId;
  final SessionDirectoryRow? row;
  final bool loading;
  final bool loaded;
  final String? error;
  final VoidCallback onRetry;
  final Widget Function(SessionDirectoryRow row) rowBuilder;

  @override
  Widget build(BuildContext context) => Column(
    crossAxisAlignment: CrossAxisAlignment.stretch,
    children: [
      if (row case final value?) rowBuilder(value),
      if (error case final message?)
        Row(
          key: ValueKey('sidebar-thread-error-$threadId'),
          children: [
            Expanded(
              child: Text(
                message,
                maxLines: 2,
                overflow: TextOverflow.ellipsis,
              ),
            ),
            TextButton(
              onPressed: onRetry,
              child: Text(context.l10n.sidebarRetry),
            ),
          ],
        )
      else if (row == null && (loading || !loaded))
        Align(
          alignment: AlignmentDirectional.centerStart,
          child: LinearProgressIndicator(
            key: ValueKey('sidebar-thread-loading-$threadId'),
          ),
        )
      else if (row == null)
        Text(
          context.l10n.studioFailureCodeNotFound,
          key: ValueKey('sidebar-thread-missing-$threadId'),
        ),
    ],
  );
}

class SidebarThreadRow extends StatelessWidget {
  const SidebarThreadRow({
    super.key,
    required this.row,
    required this.project,
    required this.selected,
    required this.pinned,
    required this.hostApps,
    required this.onSelect,
    required this.onAction,
    this.recoveryIssue,
    this.worktreeUnavailable = false,
    this.archived = false,
    this.touchMode = false,
    this.removalPending = false,
    this.restorePending = false,
    this.costDetailsBuilder,
  });

  final SessionDirectoryRow row;
  final StudioProject project;
  final bool selected;
  final bool pinned;
  final SidebarHostApps hostApps;
  final VoidCallback onSelect;
  final ValueChanged<SidebarThreadAction> onAction;
  final StudioRecoveryIssue? recoveryIssue;

  /// 该会话的工作树在恢复目录里带有不可用的受检结论。
  ///
  /// 行首指示只展示该会话影响最大的一条恢复问题；工作树结论由调用方单独投影，因此
  /// 执行受阻等其他问题不会遮住行尾的工作树提醒。
  final bool worktreeUnavailable;
  final bool archived;
  final bool touchMode;
  final bool removalPending;
  final bool restorePending;
  final Widget Function(BuildContext context, bool compact)? costDetailsBuilder;

  ThreadStatusView? get _status => switch (row.backend) {
    NativeAgentBackendView(:final status) => status,
    AcpAgentBackendView() => switch (row.acpActivity) {
      AcpDirectoryActivity.running ||
      AcpDirectoryActivity.parked => ThreadStatusView.running,
      AcpDirectoryActivity.waitingInteraction =>
        ThreadStatusView.waitingInteraction,
      AcpDirectoryActivity.cancelling => ThreadStatusView.cancelling,
      null => null,
    },
  };

  /// 活跃工作树会话在恢复目录里带有不可用的物理检查结论。
  bool get _worktreeAnomaly =>
      worktreeUnavailable && row.workspaceMode.isWorktree && !archived;

  @override
  Widget build(BuildContext context) {
    final issue = recoveryIssue;
    final target = touchMode ? 44.0 : 28.0;
    final alias = project.sshAlias;
    final status = _status;
    final tile = KeyedSubtree(
      key: StudioDriverKeys.threadRow(row.threadId),
      child: _SidebarHoverDetail(
        detailBuilder: (context) => _threadDetail(context, compact: true),
        child: _SidebarTile(
          selected: selected && !archived,
          title: row.title,
          touchMode: touchMode,
          leadingPadding: 8,
          leading: Row(
            mainAxisSize: MainAxisSize.min,
            children: [
              SizedBox.square(
                key: ValueKey('thread-status-slot-${row.threadId}'),
                dimension: 16,
                child: Center(
                  child: archived || status == null
                      ? const SizedBox.shrink()
                      : _ThreadStatusBadge(
                          status: status,
                          parked:
                              row.acpActivity == AcpDirectoryActivity.parked,
                        ),
                ),
              ),
              const SizedBox(width: 6),
            ],
          ),
          onTap: archived || removalPending || issue?.blocksAccess == true
              ? null
              : () {
                  Tooltip.dismissAllToolTips();
                  onSelect();
                },
          leadingActionsAlwaysVisible: pinned && !archived,
          leadingActions: archived
              ? null
              : _tileIconButton(
                  key: StudioDriverKeys.pinThread(row.threadId),
                  tooltip: pinned
                      ? context.l10n.sidebarUnpin
                      : context.l10n.sidebarPin,
                  icon: pinned ? Icons.push_pin : Icons.push_pin_outlined,
                  minTarget: target,
                  onPressed: () => onAction(SidebarThreadAction.pin),
                ),
          trailing: Row(
            mainAxisSize: MainAxisSize.min,
            children: [
              if (issue != null)
                Padding(
                  padding: const EdgeInsets.symmetric(horizontal: 4),
                  child: RecoveryIssueIndicator(issue: issue, size: 16),
                ),
              if (row.workspaceMode.isWorktree)
                SizedBox.square(
                  dimension: 28,
                  child: Center(
                    child: Tooltip(
                      message: _worktreeAnomaly
                          ? context.l10n.sidebarWorktreeIssue
                          : context.l10n.sidebarSessionWorktree,
                      child: Icon(
                        Icons.account_tree_outlined,
                        key: StudioDriverKeys.threadWorkspaceMode(row.threadId),
                        size: 15,
                        color: _worktreeAnomaly
                            ? context.statusColors.warning
                            : null,
                      ),
                    ),
                  ),
                ),
            ],
          ),
          actions: archived
              ? Row(
                  mainAxisSize: MainAxisSize.min,
                  children: [
                    SidebarThreadMenu(
                      row: row,
                      archived: true,
                      canRetryRecovery: false,
                      blocked: false,
                      targetDescription: row.workspacePath,
                      hostApps: hostApps,
                      minTarget: target,
                      onAction: onAction,
                      onDetails: () => _openDetails(context),
                    ),
                    _tileIconButton(
                      key: ValueKey('thread-restore-${row.threadId}'),
                      tooltip: context.l10n.sidebarRestore,
                      icon: Icons.unarchive_outlined,
                      minTarget: target,
                      onPressed: removalPending || restorePending
                          ? null
                          : () => onAction(SidebarThreadAction.restore),
                      child: restorePending
                          ? const SizedBox.square(
                              dimension: 14,
                              child: CircularProgressIndicator(
                                strokeWidth: 1.8,
                              ),
                            )
                          : null,
                    ),
                    _tileIconButton(
                      key: StudioDriverKeys.deleteThread(row.threadId),
                      tooltip: context.l10n.sidebarDeleteSession,
                      icon: Icons.delete_outline,
                      color: removalPending ? null : context.colors.error,
                      minTarget: target,
                      onPressed: removalPending
                          ? null
                          : () => onAction(SidebarThreadAction.delete),
                    ),
                  ],
                )
              : SidebarThreadMenu(
                  row: row,
                  removalPending: removalPending,
                  blocked: issue?.blocksAccess == true,
                  recoveryIssue: issue,
                  recoveryIssueId: issue?.scope == RecoveryIssueScope.thread
                      ? issue?.id
                      : null,
                  canRetryRecovery:
                      issue?.scope == RecoveryIssueScope.thread &&
                      issue?.canRetry == true,
                  targetDescription: alias == null
                      ? row.workspacePath
                      : '$alias:${row.workspacePath}',
                  hostApps: hostApps,
                  minTarget: target,
                  onAction: onAction,
                  onDetails: () => _openDetails(context),
                ),
        ),
      ),
    );
    if (archived ||
        row.archived ||
        !row.isRootRow ||
        row.backend is! NativeAgentBackendView ||
        removalPending ||
        issue?.blocksAccess == true) {
      return tile;
    }
    return SessionReferenceDragSource(
      reference: SessionReference(
        threadId: row.threadId,
        title: row.title,
        workspaceId: row.workspaceId,
      ),
      child: tile,
    );
  }

  void _openDetails(BuildContext context) {
    Tooltip.dismissAllToolTips();
    unawaited(
      showDialog<void>(
        context: context,
        builder: (context) => AlertDialog(
          scrollable: true,
          content: SizedBox(
            width: _sidebarDetailCardWidth,
            child: _threadDetail(context, compact: false),
          ),
          actions: [
            TextButton(
              onPressed: () => Navigator.of(context).pop(),
              child: Text(MaterialLocalizations.of(context).closeButtonLabel),
            ),
          ],
        ),
      ),
    );
  }

  Widget _threadDetail(BuildContext context, {required bool compact}) => Column(
    mainAxisSize: MainAxisSize.min,
    crossAxisAlignment: CrossAxisAlignment.start,
    children: [
      _threadDetailCard(context),
      if (recoveryIssue case final issue?)
        Text(context.recoveryIssueLabel(issue)),
      if (costDetailsBuilder case final builder?)
        Builder(builder: (context) => builder(context, compact)),
    ],
  );

  Widget _threadDetailCard(BuildContext context) {
    final alias = project.sshAlias;
    final environment = alias == null
        ? context.l10n.sidebarLocal
        : 'SSH · $alias';
    final status = _status;
    final statusLabel = row.acpActivity == AcpDirectoryActivity.parked
        ? context.l10n.acpStatusWaitingForWake
        : status == null
        ? 'ACP'
        : context.threadStatusLabel(status);
    final updated = _relativeUpdatedLabel(context, row.updatedAt);
    return Column(
      crossAxisAlignment: CrossAxisAlignment.start,
      mainAxisSize: MainAxisSize.min,
      children: [
        // 详情卡内部可滚动，完整展示 canonical 标题（含 80 字 CJK 长标题）；
        // 截断只发生在行内单行渲染。
        Text(
          row.title,
          style: context.text.labelLarge?.copyWith(fontWeight: FontWeight.w600),
        ),
        const SizedBox(height: 8),
        _SidebarDetailRow(
          leading: Icon(
            Icons.folder_outlined,
            size: 15,
            color: context.colors.onSurfaceVariant,
          ),
          value: project.isStandalone
              ? context.l10n.sidebarStandaloneSessions
              : project.name,
        ),
        _SidebarDetailRow(
          leading: Icon(
            alias == null ? Icons.computer_outlined : Icons.dns_outlined,
            size: 15,
            color: context.colors.onSurfaceVariant,
          ),
          value: environment,
        ),
        _SidebarDetailRow(
          leading: Icon(
            Icons.folder_open_outlined,
            size: 15,
            color: context.colors.onSurfaceVariant,
          ),
          value: row.workspacePath,
          monospace: true,
        ),
        _SidebarDetailRow(
          leading: DecoratedBox(
            decoration: BoxDecoration(
              color: _statusDotColor(context),
              shape: BoxShape.circle,
            ),
            child: const SizedBox.square(dimension: 8),
          ),
          value: '$statusLabel · $updated',
        ),
      ],
    );
  }

  Color _statusDotColor(BuildContext context) => switch (_status) {
    null => context.colors.onSurfaceVariant,
    ThreadStatusView.faulted ||
    ThreadStatusView.closeFailed => context.colors.error,
    ThreadStatusView.waitingInteraction => context.statusColors.warning,
    ThreadStatusView.queued ||
    ThreadStatusView.running ||
    ThreadStatusView.cancelling ||
    ThreadStatusView.closing => context.statusColors.activeIndicator,
    ThreadStatusView.idle || ThreadStatusView.closed =>
      context.colors.onSurfaceVariant.withValues(alpha: 0.6),
  };
}

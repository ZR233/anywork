import 'dart:async';

import 'package:anywork_client/studio_client.dart';
import 'package:flutter/foundation.dart' show mapEquals;
import 'package:material_ui/material_ui.dart';
import 'package:flutter_riverpod/flutter_riverpod.dart';

import '../../app/theme/studio_tokens.dart';
import '../../domain/models/agent_list_stop.dart';
import '../../domain/models/agent_membership.dart';
import '../../l10n/studio_l10n.dart';
import '../../presentation/providers/client_provider.dart';
import '../../presentation/providers/account_domains.dart';
import '../../shared/studio_driver_keys.dart';
import '../../shared/widgets/studio_menu_button.dart';
import 'recovery_issue_indicator.dart';

/// 智能体切换列表。
///
/// 行选择保持原行为；有当前执行且具备停止资格的行另外提供独立的停止按钮。停止目标
/// 固定为该行的 Thread 与执行身份：点击不触发行选择、不打开子会话、不创建草稿，原
/// 选中会话不变（design/19 §19.6.1、design/25 §25.7）。
class AgentSwitcherMenu extends ConsumerStatefulWidget {
  const AgentSwitcherMenu({
    required this.agents,
    required this.workspaceRows,
    this.recoveryIssues = const [],
    required this.selectedThreadId,
    this.pendingInteractionThreadIds = const {},
    super.key,
  });

  final List<StudioAgentView> agents;
  final List<SessionDirectoryRow> workspaceRows;
  final List<StudioRecoveryIssue> recoveryIssues;
  final String? selectedThreadId;

  /// Native 会话待决交互；与 ACP 元数据独立，不改变停止资格。
  final Set<String> pendingInteractionThreadIds;

  @override
  ConsumerState<AgentSwitcherMenu> createState() => _AgentSwitcherMenuState();
}

class _AgentSwitcherMenuState extends ConsumerState<AgentSwitcherMenu> {
  /// Client 命令板里各成员的停止命令状态（threadId → `stop:<threadId>`）。
  ///
  /// 请求在途与失败都从这里派生：命令板跨 widget 重建与菜单重开存活，行内不再维护
  /// 自己的在途表，目录刷新与命令板变化都按同一事实收敛。
  Map<String, CommandStatus> _stopCommands = const {};
  LatestWatch<ThreadCommandBoard>? _stopWatch;

  /// 只为「跨过未确认阈值」触发一次重建（threadId 维度）。
  final Map<String, Timer> _stopTimers = {};

  /// 用户重试被 Client 排队的登记时间：threadId → `startedAtMs`（纯视觉信号）。
  ///
  /// `StopQueued` 表示这次点击已排在当前在途请求之后、尚未发出：行内继续按「请求
  /// 在途」渲染并保持禁用；排队重试真正发出时会换登记时间，信号自动失效。
  final Map<String, int?> _queuedStopStartedAt = {};

  /// 计时器已经跨过阈值的那次登记时间：threadId → `startedAtMs`（纯视觉信号）。
  ///
  /// 判定仍以命令板 `startedAtMs` 的 elapsed 为准；换了登记时间（重试）或不再等待
  /// 回执时自动失效。
  final Map<String, int> _stopUnconfirmedFired = {};

  /// 行内请求迟迟未被受理的判定阈值。
  static const Duration _stopUnconfirmedAfter = Duration(seconds: 15);

  /// 行内停止请求的在途事实（尚未受理）：来自命令板，目标编号必须仍是该行执行。
  bool _stopPendingFor(String threadId, String executionId) {
    final command = _stopCommands[threadId];
    return command != null &&
        command.isPending &&
        !command.accepted &&
        command.target.label == executionId;
  }

  /// 该行的在途请求是否已超过阈值且仍未被受理。
  ///
  /// elapsed 来自命令板 `startedAtMs`（跨重建稳定）；`_stopUnconfirmedFired` 只把
  /// 「计时器已到点」的时刻保留到下一次命令板更新。
  bool _stopUnconfirmedFor(StudioAgentView agent) {
    if (_nativeExecution(agent)?.phase.isStopping ?? false) return false;
    final command = _stopCommands[agent.threadId];
    if (command == null ||
        !command.isPending ||
        command.accepted ||
        command.startedAtMs == 0 ||
        command.target.label != _nativeExecution(agent)?.id) {
      return false;
    }
    // 用户已重试且被 Client 排队：按「请求在途」渲染，不显示未确认。
    if (_queuedStopStartedAt[agent.threadId] == command.startedAtMs) {
      return false;
    }
    if (_stopUnconfirmedFired[agent.threadId] == command.startedAtMs) {
      return true;
    }
    return DateTime.now().millisecondsSinceEpoch - command.startedAtMs >=
        _stopUnconfirmedAfter.inMilliseconds;
  }

  /// 已受理、正在等 canonical 收敛的停止目标：来自命令板 `accepted`。
  String? _acceptedStopFor(StudioAgentView agent) {
    final command = _stopCommands[agent.threadId];
    if (command == null || !command.isPending || !command.accepted) return null;
    return command.target.label;
  }

  /// 命令板记录的停止失败原因：它跨重建可见，不需要菜单自己记住。
  ///
  /// 只在该命令仍指向这一行的当前执行时展示：目录换执行或成员结束后，那条失败
  /// 描述的是上一次目标，不再属于这一行。
  StudioFailure? _stopFailureFor(StudioAgentView agent) {
    final command = _stopCommands[agent.threadId];
    if (command == null || command.phase != CommandPhase.failed) return null;
    if (command.target.label != _nativeExecution(agent)?.id) return null;
    return command.error;
  }

  /// 按命令板事实安排每行「跨过未确认阈值」的那一次重建。
  ///
  /// 只在「已发出、尚未受理、canonical 未进入清理」阶段计时；受理、清理或条目消失即撤销。
  void _syncStopUnconfirmed() {
    final now = DateTime.now().millisecondsSinceEpoch;
    for (final agent in widget.agents) {
      final threadId = agent.threadId;
      final command = _stopCommands[threadId];
      final awaitingReceipt =
          command != null &&
          command.isPending &&
          !command.accepted &&
          !(_nativeExecution(agent)?.phase.isStopping ?? false) &&
          command.target.label == _nativeExecution(agent)?.id;
      _stopTimers.remove(threadId)?.cancel();
      if (!awaitingReceipt || command.startedAtMs == 0) {
        _stopUnconfirmedFired.remove(threadId);
        continue;
      }
      if (_stopUnconfirmedFired[threadId] != null &&
          _stopUnconfirmedFired[threadId] != command.startedAtMs) {
        // 换了登记时间（重试）：旧信号失效。
        _stopUnconfirmedFired.remove(threadId);
      }
      final remaining =
          command.startedAtMs + _stopUnconfirmedAfter.inMilliseconds - now;
      // 已过阈值：本次 build 直接显示未确认，不再安排计时。
      if (remaining <= 0) continue;
      final startedAtMs = command.startedAtMs;
      _stopTimers[threadId] = Timer(Duration(milliseconds: remaining), () {
        _stopTimers.remove(threadId);
        if (!mounted) return;
        setState(() => _stopUnconfirmedFired[threadId] = startedAtMs);
      });
    }
  }

  @override
  void initState() {
    super.initState();
    _attachStopCommands();
  }

  bool _hasPendingInteraction(StudioAgentView agent, SessionDirectoryRow? row) {
    if (_isClosed(agent)) return false;
    if (_isAcp(agent, row)) {
      return _acpActivity(agent, row) ==
          AcpDirectoryActivity.waitingInteraction;
    }
    return _nativeState(agent) is WaitingInteractionStudioAgent ||
        widget.pendingInteractionThreadIds.contains(agent.threadId);
  }

  bool _isRunning(StudioAgentView agent, SessionDirectoryRow? row) =>
      !_hasPendingInteraction(agent, row) &&
      (_isAcp(agent, row)
          ? _acpActivity(agent, row) == AcpDirectoryActivity.running
          : _nativeState(agent) is RunningStudioAgent);

  _AgentMenuTone _tone(StudioAgentView agent, SessionDirectoryRow? row) {
    if (_isClosed(agent)) return _AgentMenuTone.neutral;
    if (!_isAcp(agent, row) && _nativeState(agent) is CloseFailedStudioAgent) {
      return _AgentMenuTone.error;
    }
    if (_hasPendingInteraction(agent, row)) return _AgentMenuTone.warning;
    if (_isAcp(agent, row)) {
      if (row?.backend is! AcpAgentBackendView) return _AgentMenuTone.neutral;
      return _acpActivity(agent, row) == null
          ? _AgentMenuTone.idle
          : _AgentMenuTone.active;
    }
    return (_nativeState(agent)?.isActive ?? false)
        ? _AgentMenuTone.active
        : _AgentMenuTone.idle;
  }

  Widget _countBadge(
    BuildContext context,
    int count, {
    required String label,
    required IconData icon,
    required _AgentMenuTone tone,
  }) {
    final color = tone.colorOf(context);
    return Tooltip(
      message: label,
      // The badge announces the count explicitly instead of announcing it twice.
      excludeFromSemantics: true,
      child: Semantics(
        label: label,
        excludeSemantics: true,
        child: Row(
          mainAxisSize: MainAxisSize.min,
          children: [
            const SizedBox(width: 6),
            Icon(icon, size: 12, color: color),
            const SizedBox(width: 2),
            Text(
              '$count',
              style: context.text.labelSmall?.copyWith(color: color),
            ),
          ],
        ),
      ),
    );
  }

  /// 行内停止：目标固定为该行渲染时的执行编号，结果状态完全由命令板表达。
  ///
  /// 点击不触发行选择、不打开子会话、不创建草稿；`StopQueued` 表示这次点击已排在当前
  /// 请求之后、尚未发出，界面继续按「请求在途」渲染并保持禁用。
  void _requestStop(StudioAgentView agent, String executionId) {
    // 本次点击之前该行的登记时间：被排队时用它标记「这次重试尚未发出」。
    final queuedAtMs = _stopCommands[agent.threadId]?.startedAtMs;
    unawaited(
      ref
          .read(anyworkClientProvider)
          .threadCommands
          .stopAgent(agent.threadId, expectedExecutionId: executionId)
          .then(
            (outcome) {
              if (!mounted) return;
              switch (outcome) {
                // 已受理：命令板随即将 `accepted` 置位，行内据此显示「正在停止」。
                case StopRequested():
                // 没有产生请求：命令板不会出现条目，行按目录事实渲染。
                case StopNoExecution():
                case StopNotQualified():
                  break;
                // 排队重试：尚未发出，继续按「请求在途」渲染（隐藏未确认提示、
                // 保持禁用），不当作成功、不新建计时。
                case StopQueued():
                  setState(
                    () => _queuedStopStartedAt[agent.threadId] = queuedAtMs,
                  );
              }
            },
            // 失败原因由命令板 `CommandStatus.error` 承载，菜单不另存一份。
            onError: (Object error) {},
          ),
    );
  }

  @override
  void dispose() {
    for (final timer in _stopTimers.values) {
      timer.cancel();
    }
    _stopTimers.clear();
    _stopUnconfirmedFired.clear();
    _queuedStopStartedAt.clear();
    _stopWatch?.observation.cancel();
    _stopWatch = null;
    super.dispose();
  }

  /// 把命令板按成员归并：行内只关心自己的 `stop:<threadId>`。
  static Map<String, CommandStatus> _stopsByThread(
    Map<String, CommandStatus> commands,
  ) {
    return {
      for (final entry in commands.entries)
        if (entry.key.startsWith('stop:')) entry.key.substring(5): entry.value,
    };
  }

  /// 订阅 Client 命令板：行内停止的在途与失败都随它收敛。
  ///
  /// 菜单在任意位置重建（打开/关闭、切换会话、上层刷新）都不会丢失在途事实，因为
  /// 事实只在命令板里；这里只持有一个只读观察。
  void _attachStopCommands() {
    final client = ref.read(anyworkClientProvider);
    final commands = client.threadCommands;
    final watch = commands.source.watchLatest((next) {
      if (!mounted) return;
      final stops = _stopsByThread(next.commands);
      if (mapEquals(stops, _stopCommands)) return;
      setState(() => _stopCommands = stops);
      _syncStopUnconfirmed();
    });
    _stopWatch = watch;
    _stopCommands = _stopsByThread(watch.value.commands);
    // 挂载时命令可能已经在途（重建/重开菜单）：立刻按登记时间安排阈值重建。
    _syncStopUnconfirmed();
  }

  @override
  Widget build(BuildContext context) {
    final agents = AgentDirectoryQueries.menuOrder(widget.agents);
    final byAgentId = {
      for (final member in widget.agents) member.agentId: member,
    };
    // Metadata enriches the directory; absence of a row cannot remove a member.
    final byThreadId = {
      for (final row in widget.workspaceRows) row.threadId: row,
    };
    final rootProjectId = widget.workspaceRows
        .where((row) => row.isRootRow)
        .firstOrNull
        ?.workspaceId;
    var aggregateTone = _AgentMenuTone.idle;
    var running = 0;
    var waiting = 0;
    for (final agent in agents) {
      final row = byThreadId[agent.threadId];
      final tone = _tone(agent, row);
      if (tone.index > aggregateTone.index) aggregateTone = tone;
      if (_hasPendingInteraction(agent, row)) waiting++;
      if (_isRunning(agent, row)) running++;
    }
    final viewport = MediaQuery.sizeOf(context);
    final availableWidth = (viewport.width - 24)
        .clamp(0.0, double.infinity)
        .toDouble();
    final minimumWidth = availableWidth < 240 ? availableWidth : 240.0;
    final menuWidth = (viewport.width * 0.36)
        .clamp(minimumWidth, availableWidth)
        .toDouble();
    // Reserve the compact header and overlay insets so a long menu can stay
    // below its anchor and scroll instead of being flipped over the header.
    // 高度上限让菜单只占用有限纵向空间，其余条目滚动查看。
    final menuHeight = (viewport.height - 96)
        .clamp(0.0, _agentMenuMaxHeight)
        .toDouble();
    return StudioMenuButton(
      // The trigger already displays its complete localized label.
      tooltip: '',
      buttonKey: StudioDriverKeys.agentSwitcher,
      // 关闭官方 UnconstrainedBox 包装，让下方 MenuStyle 的宽度约束真正生效；
      // 菜单宽度因此稳定、各行等宽，标题过长只做行内省略。
      crossAxisUnconstrained: false,
      menuStyle: MenuStyle(
        minimumSize: WidgetStatePropertyAll(Size(menuWidth, 0)),
        maximumSize: WidgetStatePropertyAll(Size(menuWidth, menuHeight)),
        padding: const WidgetStatePropertyAll(EdgeInsets.all(4)),
      ),
      alignmentOffset: const Offset(6, 6),
      menuChildren: [
        for (final agent in agents)
          _agentRow(
            agent,
            row: byThreadId[agent.threadId],
            rootProjectId: rootProjectId,
            selected: agent.threadId == widget.selectedThreadId,
            menuWidth: menuWidth,
            depth: _agentDepth(agent, byAgentId),
          ),
      ],
      child: Row(
        mainAxisSize: MainAxisSize.min,
        children: [
          Icon(Icons.circle, size: 6, color: aggregateTone.colorOf(context)),
          const SizedBox(width: 8),
          Text(
            context.l10n.statusAgentsCount(
              agents.where((agent) => !_isClosed(agent)).length,
            ),
          ),
          if (running > 0)
            _countBadge(
              context,
              running,
              label: context.l10n.agentSwitcherRunningCount(running),
              icon: Icons.play_arrow_rounded,
              tone: _AgentMenuTone.active,
            ),
          if (waiting > 0)
            _countBadge(
              context,
              waiting,
              label: context.l10n.agentSwitcherWaitingCount(waiting),
              icon: Icons.help_outline,
              tone: _AgentMenuTone.warning,
            ),
          const SizedBox(width: 4),
          const Icon(Icons.keyboard_arrow_down, size: 14),
        ],
      ),
    );
  }

  /// 成员层级深度：沿 `parentAgentId` 链在本次菜单成员集合内计数。
  ///
  /// 深度只用于缩进展示；判据是目录行的 typed 父链接，不是路径或 ID 形状。
  int _agentDepth(
    StudioAgentView agent,
    Map<String, StudioAgentView> byAgentId,
  ) {
    var depth = 0;
    var current = agent;
    final visited = <String>{};
    while (current.parentAgentId != null && visited.add(current.agentId)) {
      final parent = byAgentId[current.parentAgentId!];
      if (parent == null) break;
      depth += 1;
      current = parent;
    }
    return depth;
  }

  /// 固定四列：选中标记、双行摘要、运行状态、停止操作。
  ///
  /// MenuItemButton 继续负责选择、聚焦与菜单生命周期；其正文内用 Flex 分配列宽，
  /// 不让有无停止按钮、错误图标或状态说明改变列位与行高。
  Widget _agentRow(
    StudioAgentView agent, {
    required SessionDirectoryRow? row,
    required String? rootProjectId,
    required bool selected,
    required double menuWidth,
    required int depth,
  }) {
    final recoveryIssue = recoveryIssuesForTarget(
      widget.recoveryIssues,
      workspaceId: row?.workspaceId ?? rootProjectId,
      threadId: agent.threadId,
    ).firstOrNull;
    final isAcp = _isAcp(agent, row);
    final nativeState = isAcp ? null : _nativeState(agent);
    final summary = row?.title.trim().isNotEmpty == true
        ? row!.title
        : agent.task.trim().isNotEmpty
        ? agent.task
        : context.roleLabel(agent.role);
    final secondaryStyle = Theme.of(context).textTheme.labelSmall
        ?.copyWith(color: context.colors.onSurfaceVariant);
    final role = agent.role.trim();
    final roleLabel = role.isEmpty
        ? null
        : (isRetiredAgentRow(agent)
              ? context.l10n.agentRoleRetired
              : context.roleLabel(role));
    final frozen = isAcp ? null : agent.frozenModel ?? row?.frozenModel;
    final account = frozen == null
        ? null
        : ref
              .watch(modelSelectionAccountsProvider)
              .where((account) => account.id == frozen.accountId)
              .firstOrNull;
    final descriptor = account?.models
        .where((model) => model.modelId == frozen?.modelId)
        .firstOrNull;
    final modelLabel = isAcp
        ? context.l10n.accountsAcp
        : frozen == null
        ? context.l10n.delegationModelNotRecorded
        : descriptor?.displayName.isNotEmpty == true
        ? descriptor!.displayName
        : frozen.modelId;
    final subtitle = [?roleLabel, modelLabel].join(' · ');
    final modelTooltip = isAcp || frozen == null
        ? subtitle
        : '$modelLabel\n${frozen.accountId} / ${frozen.modelId}\n${context.l10n.statusReasoningEffort}: ${frozen.effort ?? context.l10n.statisticsReasoningEffortUnspecified}';
    final stop = isAcp
        ? const AgentListStopState(action: AgentListStopAction.none)
        : AgentListStopState.resolve(
            agent: agent,
            acceptedExecutionId: _acceptedStopFor(agent),
          );
    final stopFailure = isAcp ? null : _stopFailureFor(agent);
    final unconfirmed =
        stop.action == AgentListStopAction.stop &&
        _stopPendingFor(agent.threadId, stop.executionId!) &&
        _stopUnconfirmedFor(agent);
    final stopNote = switch (stop.action) {
      AgentListStopAction.stopping => context.l10n.agentStopping,
      AgentListStopAction.stoppedWaitingScheduling =>
        context.l10n.agentStopWaitingScheduling,
      _ => null,
    };
    final defaultStatus = isAcp
        ? _acpStatusLabel(context, agent, row)
        : nativeState == null
        ? context.l10n.agentListStatusUnknown
        : context.threadStatusLabel(_agentThreadStatus(nativeState));
    final statusDetail = stopFailure != null
        ? context.l10n.agentStopFailed(_stopFailureText(context, stopFailure))
        : unconfirmed
        ? context.l10n.composerBlockerUnknown
        : stopNote ?? defaultStatus;
    final status = stopFailure != null
        ? context.l10n.agentListStatusFailed
        : unconfirmed
        ? context.l10n.agentListStatusUnknown
        : switch (stop.action) {
            AgentListStopAction.stopping => context.l10n.agentStopping,
            AgentListStopAction.stoppedWaitingScheduling =>
              context.l10n.agentListStatusWaiting,
            _ => switch (nativeState) {
              WaitingInteractionStudioAgent() =>
                context.l10n.agentListStatusInput,
              _ => defaultStatus,
            },
          };
    final statusKey = stopFailure != null
        ? ValueKey('agent-stop-failure-${agent.threadId}')
        : unconfirmed
        ? ValueKey('agent-stop-unconfirmed-${agent.threadId}')
        : stopNote != null
        ? StudioDriverKeys.agentStopNote(agent.threadId)
        : null;
    // Recovery 是独立诊断，不替换运行状态。它始终在状态列内部占位，
    // 诊断出现或消失也不会移动四列边界。
    final statusWidth = (menuWidth < 320 ? 56.0 : 72.0) + _agentRecoverySize;
    final contentWidth = (menuWidth - 24).clamp(0.0, menuWidth);
    final summaryWidth =
        contentWidth -
        _agentCheckSize -
        _agentActionSize -
        statusWidth -
        _agentRowGap * 3;
    final indent = (depth * _agentIndentStep).clamp(
      0.0,
      (summaryWidth - 48).clamp(0.0, menuWidth),
    );
    return MenuItemButton(
      key: StudioDriverKeys.agentRow(agent.threadId),
      onPressed: recoveryIssue?.blocksAccess == true
          ? null
          : () {
              unawaited(
                ref
                    .read(anyworkClientProvider)
                    .directoryCommands
                    .selectAgentThread(agent.threadId)
                    .catchError((Object error) {
                      if (!mounted) return;
                      ScaffoldMessenger.of(context).showSnackBar(
                        SnackBar(
                          content: Text(
                            context.recoveryIssueFailureLabel(error),
                          ),
                        ),
                      );
                    }),
              );
            },
      style: MenuItemButton.styleFrom(
        padding: const EdgeInsets.symmetric(horizontal: 8, vertical: 6),
        minimumSize: const Size(0, 48),
        shape: RoundedRectangleBorder(borderRadius: BorderRadius.circular(8)),
        backgroundColor: selected
            ? Theme.of(context).colorScheme.surfaceContainerHigh
            : null,
      ),
      child: SizedBox(
        width: contentWidth,
        child: Row(
          children: [
            SizedBox(
              key: ValueKey('agent-selection-slot-${agent.threadId}'),
              width: _agentCheckSize,
              child: Visibility(
                visible: selected,
                maintainSize: true,
                maintainAnimation: true,
                maintainState: true,
                child: const Icon(Icons.check, size: _agentCheckSize),
              ),
            ),
            const SizedBox(width: _agentRowGap),
            Expanded(
              child: Padding(
                padding: EdgeInsetsDirectional.only(start: indent),
                child: Column(
                  mainAxisSize: MainAxisSize.min,
                  crossAxisAlignment: CrossAxisAlignment.start,
                  children: [
                    Tooltip(
                      message: summary,
                      child: Text(
                        summary,
                        key: StudioDriverKeys.agentTaskSummary(agent.threadId),
                        maxLines: 1,
                        overflow: TextOverflow.ellipsis,
                      ),
                    ),
                    Tooltip(
                      message: modelTooltip,
                      excludeFromSemantics: isAcp,
                      child: Text(
                        subtitle,
                        key: StudioDriverKeys.agentModel(agent.threadId),
                        maxLines: 1,
                        overflow: TextOverflow.ellipsis,
                        style: secondaryStyle,
                      ),
                    ),
                  ],
                ),
              ),
            ),
            const SizedBox(width: _agentRowGap),
            SizedBox(
              key: ValueKey('agent-status-slot-${agent.threadId}'),
              width: statusWidth,
              child: Row(
                children: [
                  SizedBox(
                    width: _agentRecoverySize,
                    height: _agentActionSize,
                    child: recoveryIssue == null
                        ? null
                        : recoveryIssue.canRetry
                        ? IconButton(
                            key: StudioDriverKeys.retryRecoveryIssue(
                              recoveryIssue.id,
                            ),
                            tooltip: context.l10n.runtimeFatalRetry,
                            padding: EdgeInsets.zero,
                            constraints: const BoxConstraints.tightFor(
                              width: _agentRecoverySize,
                              height: _agentActionSize,
                            ),
                            iconSize: 18,
                            onPressed: () async {
                              try {
                                await ref
                                    .read(anyworkClientProvider)
                                    .directoryCommands
                                    .retryRecovery();
                              } on Object catch (error) {
                                if (!mounted) return;
                                ScaffoldMessenger.of(context).showSnackBar(
                                  SnackBar(content: Text(error.toString())),
                                );
                              }
                            },
                            icon: RecoveryIssueIndicator(issue: recoveryIssue),
                          )
                        : Center(
                            child: RecoveryIssueIndicator(issue: recoveryIssue),
                          ),
                  ),
                  Expanded(
                    child: Tooltip(
                      message: statusDetail,
                      // The text already announces the full status, even when
                      // its visual label is shortened.
                      excludeFromSemantics: true,
                      child: Text(
                        status,
                        semanticsLabel: statusDetail,
                        key: statusKey,
                        maxLines: 1,
                        overflow: TextOverflow.ellipsis,
                        textAlign: TextAlign.end,
                        style: secondaryStyle?.copyWith(
                          color: stopFailure != null
                              ? context.colors.error
                              : unconfirmed
                              ? context.statusColors.warning
                              : _tone(agent, row).colorOf(context),
                        ),
                      ),
                    ),
                  ),
                ],
              ),
            ),
            const SizedBox(width: _agentRowGap),
            SizedBox.square(
              key: ValueKey('agent-action-slot-${agent.threadId}'),
              dimension: _agentActionSize,
              child: _stopControl(agent, stop, summary: summary),
            ),
          ],
        ),
      ),
    );
  }

  /// 行内停止控制：只有可停止、正在停止或等待调度时出现，永不是「继续」。
  Widget _stopControl(
    StudioAgentView agent,
    AgentListStopState stop, {
    required String summary,
  }) {
    if (!stop.showsControl) return const SizedBox.shrink();
    if (stop.action == AgentListStopAction.stop) {
      final executionId = stop.executionId!;
      // 请求在途：只禁用按钮，不写「正在停止」——受理还没被服务端证明。在途事实
      // 来自 Client 命令板，重建或重开菜单都能恢复。
      final pending = _stopPendingFor(agent.threadId, executionId);
      // 迟迟未被受理：允许用同一执行编号再试一次，并说明结果未确认。
      final unconfirmed = pending && _stopUnconfirmedFor(agent);
      return IconButton(
        key: StudioDriverKeys.agentStop(agent.threadId),
        iconSize: 18,
        visualDensity: VisualDensity.compact,
        tooltip: context.l10n.agentStopSemantics(summary),
        onPressed: pending && !unconfirmed
            ? null
            : () => _requestStop(agent, executionId),
        icon: pending && !unconfirmed
            ? const SizedBox.square(
                dimension: 14,
                child: CircularProgressIndicator(strokeWidth: 2),
              )
            : const Icon(Icons.stop_circle_outlined),
      );
    }
    if (stop.action == AgentListStopAction.stopping) {
      return const Center(
        child: SizedBox.square(
          dimension: 14,
          child: CircularProgressIndicator(strokeWidth: 2),
        ),
      );
    }
    // 等待主智能体调度的行没有可点操作；外层操作槽始终保留。
    return const SizedBox.shrink();
  }
}

/// `n agents` 菜单最多占用的高度，超出部分滚动查看。
const double _agentMenuMaxHeight = 320;

/// 任务概要与状态文本之间的行内间距。
const double _agentRowGap = 8;

/// 单层层级缩进的步长，以及行尾选中勾占位宽度。
const double _agentIndentStep = 12;
const double _agentCheckSize = 18;
const double _agentActionSize = 36;
const double _agentRecoverySize = 24;

// Ordering sets the trigger's priority when multiple members have a status.
enum _AgentMenuTone {
  idle,
  neutral,
  active,
  warning,
  error;

  Color colorOf(BuildContext context) => switch (this) {
    idle => context.statusColors.success,
    neutral => context.colors.onSurfaceVariant,
    active => context.statusColors.activeIndicator,
    warning => context.statusColors.warning,
    error => context.colors.error,
  };
}

bool _isAcp(StudioAgentView agent, SessionDirectoryRow? row) =>
    agent.activity is AcpStudioAgentActivity ||
    row?.backend is AcpAgentBackendView;

bool _isClosed(StudioAgentView agent) => switch (agent.activity) {
  AcpStudioAgentActivity(:final explicitlyClosed) => explicitlyClosed,
  NativeStudioAgentActivity(:final state) => state is ClosedStudioAgent,
};

AcpDirectoryActivity? _acpActivity(
  StudioAgentView agent,
  SessionDirectoryRow? row,
) => !_isClosed(agent) && row?.backend is AcpAgentBackendView
    ? row!.acpActivity
    : null;

String _acpStatusLabel(
  BuildContext context,
  StudioAgentView agent,
  SessionDirectoryRow? row,
) {
  final l10n = context.l10n;
  if (_isClosed(agent)) {
    return context.threadStatusLabel(ThreadStatusView.closed);
  }
  if (row?.backend is! AcpAgentBackendView) return l10n.agentListStatusUnknown;
  return switch (_acpActivity(agent, row)) {
    AcpDirectoryActivity.waitingInteraction =>
      l10n.statusTurnWaitingForUserInput,
    AcpDirectoryActivity.running => l10n.agentDetailStatusRunning,
    AcpDirectoryActivity.parked => l10n.acpStatusWaitingForWake,
    AcpDirectoryActivity.cancelling => l10n.toolStatusCancelling,
    null => context.threadStatusLabel(ThreadStatusView.idle),
  };
}

String _stopFailureText(BuildContext context, Object error) {
  final reason = studioFailureReason(error);
  if (reason != null) return context.composerFailureReasonLabel(reason);
  final failure = error is StudioFailure ? error : null;
  return failure?.message ?? error.toString();
}

StudioAgentState? _nativeState(StudioAgentView agent) =>
    switch (agent.activity) {
      NativeStudioAgentActivity(:final state) => state,
      AcpStudioAgentActivity() => null,
    };

AgentExecutionView? _nativeExecution(StudioAgentView agent) =>
    switch (agent.activity) {
      NativeStudioAgentActivity(:final execution) => execution,
      AcpStudioAgentActivity() => null,
    };

ThreadStatusView _agentThreadStatus(StudioAgentState state) => switch (state) {
  IdleStudioAgent() => ThreadStatusView.idle,
  RunningStudioAgent() => ThreadStatusView.running,
  WaitingInteractionStudioAgent() => ThreadStatusView.waitingInteraction,
  ClosingStudioAgent() => ThreadStatusView.closing,
  ClosedStudioAgent() => ThreadStatusView.closed,
  CloseFailedStudioAgent() => ThreadStatusView.closeFailed,
};

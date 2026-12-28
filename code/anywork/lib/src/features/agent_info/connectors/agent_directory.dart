import 'dart:async';

import 'package:anywork_client/studio_client.dart';
import 'package:flutter/foundation.dart' show mapEquals;
import 'package:material_ui/material_ui.dart';
import 'package:flutter_riverpod/flutter_riverpod.dart';

import '../../../app/theme/studio_tokens.dart';
import '../../../domain/models/agent_list_stop.dart';
import '../../../l10n/studio_l10n.dart';
import '../../../presentation/providers/client_provider.dart';
import '../../../shared/studio_driver_keys.dart';
import '../../shell/recovery_issue_indicator.dart';
import '../agent_info_views.dart';
import '../widgets/subagent_row.dart';
import '../view_models/subagent_list_view_model.dart';

class AgentDirectory extends ConsumerStatefulWidget {
  const AgentDirectory({
    required this.snapshot,
    required this.currentDetails,
    required this.childDetails,
    required this.onOpen,
    this.recoveryIssues = const [],
    this.onShowingDetails,
    super.key,
  });

  final AgentDirectorySnapshot snapshot;
  final List<StudioRecoveryIssue> recoveryIssues;
  final Widget currentDetails;
  final ChildDetailsBuilder childDetails;

  /// 进入该成员会话。
  final ValueChanged<String> onOpen;

  /// 列表在目录与成员详情之间切换时通知外部。
  final ValueChanged<bool>? onShowingDetails;

  @override
  ConsumerState<AgentDirectory> createState() => _AgentDirectoryState();
}

class _AgentDirectoryState extends ConsumerState<AgentDirectory> {
  /// Client 命令板里各成员的停止命令状态（threadId → `stop:<threadId>`）。
  ///
  /// 请求在途与失败都从这里派生：命令板跨 widget 重建与列表重开存活，行内不再维护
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

  /// 命令板记录的停止失败原因：它跨重建可见，不需要列表自己记住。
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
    for (final agent in widget.snapshot.agents) {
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
            // 失败原因由命令板 `CommandStatus.error` 承载，列表不另存一份。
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
  /// 列表在任意位置重建（打开/关闭、切换会话、上层刷新）都不会丢失在途事实，因为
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
    // 挂载时命令可能已经在途（重建/重开列表）：立刻按登记时间安排阈值重建。
    _syncStopUnconfirmed();
  }

  @override
  Widget build(BuildContext context) {
    final agents = {
      for (final agent in widget.snapshot.agents) agent.threadId: agent,
    };
    return SubagentList(
      data: widget.snapshot.data,
      currentDetails: widget.currentDetails,
      childDetails: widget.childDetails,
      onOpen: widget.onOpen,
      onShowingDetails: widget.onShowingDetails,
      controls: (row) => _controls(row, agents[row.threadId]!),
      rowBuilder: _rowBuilder,
    );
  }

  /// 生产装配层：只对合格的 ACP 子成员补齐对端上报模型。
  ///
  /// 预览与组件测试直接渲染列表，不经过这里，行内因此不会访问 Client。
  Widget _rowBuilder(
    SubagentRowData row,
    Widget Function(String? model) buildRow,
  ) {
    final target = _acpModelTarget(row);
    if (target == null) return buildRow(null);
    return _AcpModelRow(target: target, buildRow: buildRow);
  }

  /// 只有合格的 ACP 子成员才取值：主成员、已关闭成员与访问受阻成员都跳过。
  AcpMemberTarget? _acpModelTarget(SubagentRowData row) {
    final identity = row.acpIdentity;
    if (identity == null) return null;
    if (row.root) return null;
    if (row.status == SubagentStatus.closed ||
        row.status == SubagentStatus.closeFailed) {
      return null;
    }
    if (_blocksAccess(row)) return null;
    return (
      sessionId: identity.sessionId,
      agentId: identity.agentId,
      threadId: row.threadId,
    );
  }

  bool _blocksAccess(SubagentRowData row) =>
      recoveryIssuesForTarget(
        widget.recoveryIssues,
        workspaceId: widget.snapshot.workspaceId,
        threadId: row.threadId,
      ).firstOrNull?.blocksAccess ==
      true;

  AgentRowControls _controls(SubagentRowData row, StudioAgentView agent) {
    final recoveryIssue = recoveryIssuesForTarget(
      widget.recoveryIssues,
      workspaceId: widget.snapshot.workspaceId,
      threadId: agent.threadId,
    ).firstOrNull;
    final stop = AgentListStopState.resolve(
      agent: agent,
      acceptedExecutionId: _acceptedStopFor(agent),
    );
    final stopFailure = _stopFailureFor(agent);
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
    final detail = stopFailure != null
        ? context.l10n.agentStopFailed(_stopFailureText(context, stopFailure))
        : unconfirmed
        ? context.l10n.composerBlockerUnknown
        : stopNote;
    final label = stopFailure != null
        ? context.l10n.agentListStatusFailed
        : unconfirmed
        ? context.l10n.agentListStatusUnknown
        : stop.action == AgentListStopAction.stoppedWaitingScheduling
        ? context.l10n.agentListStatusWaiting
        : stopNote;
    final statusKey = stopFailure != null
        ? ValueKey('agent-stop-failure-${agent.threadId}')
        : unconfirmed
        ? ValueKey('agent-stop-unconfirmed-${agent.threadId}')
        : stopNote != null
        ? StudioDriverKeys.agentStopNote(agent.threadId)
        : null;
    return (
      blocked: recoveryIssue?.blocksAccess == true,
      recovery: recoveryIssue == null
          ? null
          : recoveryIssue.canRetry
          ? IconButton(
              key: StudioDriverKeys.retryRecoveryIssue(recoveryIssue.id),
              tooltip: context.l10n.runtimeFatalRetry,
              padding: EdgeInsets.zero,
              visualDensity: VisualDensity.compact,
              onPressed: () async {
                try {
                  await ref
                      .read(anyworkClientProvider)
                      .directoryCommands
                      .retryRecovery();
                } on Object catch (error) {
                  if (!mounted) return;
                  ScaffoldMessenger.of(context)
                      .showSnackBar(SnackBar(content: Text(error.toString())));
                }
              },
              icon: RecoveryIssueIndicator(issue: recoveryIssue),
            )
          : RecoveryIssueIndicator(issue: recoveryIssue),
      stop: _stopControl(agent, stop, summary: row.task),
      status: detail == null || label == null
          ? null
          : Tooltip(
              message: detail,
              excludeFromSemantics: true,
              child: Text(
                label,
                key: statusKey,
                semanticsLabel: detail,
                maxLines: 1,
                overflow: TextOverflow.ellipsis,
                style: context.text.labelMedium?.copyWith(
                  color: stopFailure != null
                      ? context.colors.error
                      : unconfirmed
                      ? context.statusColors.warning
                      : context.colors.onSurfaceVariant,
                ),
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
      // 来自 Client 命令板，重建或重开列表都能恢复。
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

String _stopFailureText(BuildContext context, Object error) {
  final reason = studioFailureReason(error);
  if (reason != null) return context.composerFailureReasonLabel(reason);
  final failure = error is StudioFailure ? error : null;
  return failure?.message ?? error.toString();
}

AgentExecutionView? _nativeExecution(StudioAgentView agent) =>
    switch (agent.activity) {
      NativeStudioAgentActivity(:final execution) => execution,
      AcpStudioAgentActivity() => null,
    };

/// 行级订阅 ACP 成员的对端上报模型。
///
/// 只读宿主已发布成员信息（实例为零），不打开连接、不请求对端；读取失败按
/// “模型未知”处理，失败原因由成员详情按需呈现。
class _AcpModelRow extends ConsumerWidget {
  const _AcpModelRow({required this.target, required this.buildRow});

  final AcpMemberTarget target;
  final Widget Function(String? model) buildRow;

  @override
  Widget build(BuildContext context, WidgetRef ref) {
    final model = ref.watch(acpMemberModelProvider(target)).value;
    return buildRow(model);
  }
}

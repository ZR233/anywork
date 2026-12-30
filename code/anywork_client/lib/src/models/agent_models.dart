import 'delegation_models.dart';
import 'thread_directory_models.dart'
    show AcpAgentBackendView, AcpDirectoryActivity, SessionDirectoryRow;

/// 一个会话当前执行的生命周期阶段。
///
/// 阶段来自规范状态里的执行记录，不按「有没有活动轮次」推导：准备、等待保存、
/// 等待准入与清理期间同样有可停止的执行身份。
enum AgentExecutionPhase {
  preparing,
  awaitingStorage,
  running,
  stopping;

  /// Canonical wire 标签。
  String get label => name;

  /// 停止请求已被受理、清理尚未结束。
  bool get isStopping => this == AgentExecutionPhase.stopping;
}

/// 主会话自身或智能体目录某一行的当前执行身份。
///
/// 精确停止的目标就是这里的 [id]；它独立于当前选中的会话与轮次投影。
final class AgentExecutionView {
  const AgentExecutionView({
    required this.id,
    required this.phase,
    this.turnId,
    this.followupPending = false,
  });

  final bool followupPending;
  final String id;
  final AgentExecutionPhase phase;

  /// 已创建轮次时为其编号；准备期允许为空。
  final String? turnId;

  bool get isStopping => phase.isStopping;

  @override
  bool operator ==(Object other) =>
      identical(this, other) ||
      other is AgentExecutionView &&
          id == other.id &&
          phase == other.phase &&
          turnId == other.turnId &&
          followupPending == other.followupPending;

  @override
  int get hashCode => Object.hash(id, phase, turnId, followupPending);
}

sealed class StudioAgentState {
  const StudioAgentState();

  bool get isActive => switch (this) {
    RunningStudioAgent() || WaitingInteractionStudioAgent() => true,
    IdleStudioAgent() ||
    ClosingStudioAgent() ||
    ClosedStudioAgent() ||
    CloseFailedStudioAgent() => false,
  };

  String get label => switch (this) {
    IdleStudioAgent() => 'idle',
    RunningStudioAgent() => 'running',
    WaitingInteractionStudioAgent() => 'waitingInteraction',
    ClosingStudioAgent() => 'closing',
    ClosedStudioAgent() => 'closed',
    CloseFailedStudioAgent() => 'closeFailed',
  };

  @override
  bool operator ==(Object other) => runtimeType == other.runtimeType;

  @override
  int get hashCode => runtimeType.hashCode;
}

final class IdleStudioAgent extends StudioAgentState {
  const IdleStudioAgent();
}

final class RunningStudioAgent extends StudioAgentState {
  const RunningStudioAgent(this.turnId);
  final String turnId;

  @override
  bool operator ==(Object other) =>
      other is RunningStudioAgent && turnId == other.turnId;

  @override
  int get hashCode => Object.hash(runtimeType, turnId);
}

final class WaitingInteractionStudioAgent extends StudioAgentState {
  const WaitingInteractionStudioAgent(this.turnId, this.interactionId);
  final String turnId;
  final String interactionId;

  @override
  bool operator ==(Object other) =>
      other is WaitingInteractionStudioAgent &&
      turnId == other.turnId &&
      interactionId == other.interactionId;

  @override
  int get hashCode => Object.hash(runtimeType, turnId, interactionId);
}

final class ClosingStudioAgent extends StudioAgentState {
  const ClosingStudioAgent();
}

final class ClosedStudioAgent extends StudioAgentState {
  const ClosedStudioAgent();
}

final class CloseFailedStudioAgent extends StudioAgentState {
  const CloseFailedStudioAgent();
}

/// 目录运行事实按后端区分；ACP 未观察到的状态不映射为 Native 空闲。
sealed class StudioAgentActivity {
  const StudioAgentActivity();
}

final class NativeStudioAgentActivity extends StudioAgentActivity {
  const NativeStudioAgentActivity({
    required this.state,
    this.execution,
    this.canStop = false,
    this.awaitingScheduling = false,
  });

  final StudioAgentState state;
  final AgentExecutionView? execution;
  final bool canStop;
  final bool awaitingScheduling;

  @override
  bool operator ==(Object other) =>
      identical(this, other) ||
      other is NativeStudioAgentActivity &&
          state == other.state &&
          execution == other.execution &&
          canStop == other.canStop &&
          awaitingScheduling == other.awaitingScheduling;

  @override
  int get hashCode =>
      Object.hash(state, execution, canStop, awaitingScheduling);
}

/// 显式关闭意图不等于执行或工作树清理已完成。
final class AcpStudioAgentActivity extends StudioAgentActivity {
  const AcpStudioAgentActivity({required this.explicitlyClosed});

  final bool explicitlyClosed;

  @override
  bool operator ==(Object other) =>
      identical(this, other) ||
      other is AcpStudioAgentActivity &&
          explicitlyClosed == other.explicitlyClosed;

  @override
  int get hashCode => Object.hash(runtimeType, explicitlyClosed);
}

enum AgentMemberStatus {
  unknown,
  preparing,
  awaitingStorage,
  running,
  waitingInteraction,
  scheduled,
  stopping,
  parked,
  closing,
  closeFailed,
  closeRequested,
  idle,
  closed,
}

enum AgentMemberCloseState { open, requested, closing, failed, closed }

/// Shared product projection for member display and operations.
///
/// `status` describes observed activity, `closeState` describes close/cleanup,
/// and `stopTarget` exists only when the source published an exact stoppable
/// Native execution. Only a current, matching directory row can establish an idle external member.
final class AgentMemberProjection {
  const AgentMemberProjection({
    required this.status,
    required this.closeState,
    this.observedExecutionId,
    this.awaitingScheduling = false,
    this.interactionId,
    this.canSubmitFrozenStop = false,
    this.stopTarget,
  });

  final AgentMemberStatus status;
  final AgentMemberCloseState closeState;
  final String? observedExecutionId;
  final bool awaitingScheduling;
  final String? interactionId;

  /// Allows forwarding a caller-frozen ID even if this snapshot has no
  /// execution object. It never supplies an ID itself.
  final bool canSubmitFrozenStop;

  /// Can be used to create a new stop request only from this exact identity.
  final AgentStopTarget? stopTarget;
}

/// A frozen Native execution identity. It is not inferred from activity text.
final class AgentStopTarget {
  const AgentStopTarget(this.executionId);

  final String executionId;
}

/// 智能体目录行：成员身份四元组加成员执行事实。
///
/// `sessionId` 是归属判据，`parentAgentId` 是 root/child 判据；两者都只读
/// 目录字段，不从 Thread 快照或 ID 形状推导。
class StudioAgentView {
  const StudioAgentView({
    required this.agentId,
    required this.sessionId,
    required this.threadId,
    required this.role,
    required this.delegationMode,
    required this.delegationPreference,
    this.parentAgentId,
    this.frozenModel,
    required this.task,
    required this.activity,
    required this.updatedAt,
    this.summary,
  });

  final String agentId;
  final String sessionId;
  final String? parentAgentId;
  final String threadId;
  final String role;
  final DelegationMode delegationMode;
  final DelegationPreference delegationPreference;
  final NewThreadModelRoute? frozenModel;
  final String task;
  final String? summary;
  final StudioAgentActivity activity;
  final DateTime updatedAt;

  bool get isRootAgent => parentAgentId == null;

  bool get isChildAgent => parentAgentId != null;

  @override
  bool operator ==(Object other) =>
      identical(this, other) ||
      other is StudioAgentView &&
          agentId == other.agentId &&
          sessionId == other.sessionId &&
          parentAgentId == other.parentAgentId &&
          threadId == other.threadId &&
          role == other.role &&
          delegationMode == other.delegationMode &&
          delegationPreference == other.delegationPreference &&
          frozenModel == other.frozenModel &&
          task == other.task &&
          summary == other.summary &&
          activity == other.activity &&
          updatedAt == other.updatedAt;

  @override
  int get hashCode => Object.hash(
    agentId,
    sessionId,
    parentAgentId,
    threadId,
    role,
    delegationMode,
    delegationPreference,
    frozenModel,
    task,
    summary,
    activity,
    updatedAt,
  );
}

AgentMemberProjection projectAgentMember(
  StudioAgentView agent, {
  SessionDirectoryRow? directoryRow,
  bool isCurrent = true,
}) {
  return switch (agent.activity) {
    NativeStudioAgentActivity(
      :final state,
      :final execution,
      :final canStop,
      :final awaitingScheduling,
    ) =>
      _projectNativeMember(
        state,
        execution: execution,
        canStop: canStop,
        awaitingScheduling: awaitingScheduling,
        isCurrent: isCurrent,
      ),
    AcpStudioAgentActivity(explicitlyClosed: true) =>
      const AgentMemberProjection(
        status: AgentMemberStatus.closeRequested,
        closeState: AgentMemberCloseState.requested,
      ),
    AcpStudioAgentActivity() => _projectAcpMember(
      agent,
      isCurrent ? directoryRow : null,
    ),
  };
}

AgentMemberProjection _projectNativeMember(
  StudioAgentState state, {
  required AgentExecutionView? execution,
  required bool canStop,
  required bool awaitingScheduling,
  required bool isCurrent,
}) {
  final canSubmitFrozenStop =
      isCurrent &&
      canStop &&
      state is! ClosingStudioAgent &&
      state is! ClosedStudioAgent &&
      state is! CloseFailedStudioAgent;
  final stopTarget =
      canSubmitFrozenStop &&
          execution != null &&
          execution.phase != AgentExecutionPhase.stopping
      ? AgentStopTarget(execution.id)
      : null;
  final status = !isCurrent && state is! ClosedStudioAgent
      ? AgentMemberStatus.unknown
      : switch (state) {
          ClosedStudioAgent() => AgentMemberStatus.closed,
          ClosingStudioAgent() => AgentMemberStatus.closing,
          CloseFailedStudioAgent() => AgentMemberStatus.closeFailed,
          _ when execution?.phase == AgentExecutionPhase.stopping =>
            AgentMemberStatus.stopping,
          WaitingInteractionStudioAgent() =>
            AgentMemberStatus.waitingInteraction,
          RunningStudioAgent() ||
          IdleStudioAgent() => switch (execution?.phase) {
            AgentExecutionPhase.preparing => AgentMemberStatus.preparing,
            AgentExecutionPhase.awaitingStorage =>
              AgentMemberStatus.awaitingStorage,
            AgentExecutionPhase.running => AgentMemberStatus.running,
            AgentExecutionPhase.stopping => AgentMemberStatus.stopping,
            null =>
              state is RunningStudioAgent
                  ? AgentMemberStatus.running
                  : AgentMemberStatus.idle,
          },
        };
  final scheduled =
      isCurrent &&
      awaitingScheduling &&
      switch (status) {
        AgentMemberStatus.closed ||
        AgentMemberStatus.closing ||
        AgentMemberStatus.closeFailed ||
        AgentMemberStatus.waitingInteraction ||
        AgentMemberStatus.stopping => false,
        _ => true,
      };
  return AgentMemberProjection(
    status: scheduled ? AgentMemberStatus.scheduled : status,
    closeState: switch (state) {
      ClosedStudioAgent() => AgentMemberCloseState.closed,
      ClosingStudioAgent() => AgentMemberCloseState.closing,
      CloseFailedStudioAgent() => AgentMemberCloseState.failed,
      _ => AgentMemberCloseState.open,
    },
    observedExecutionId: execution?.id,
    awaitingScheduling: awaitingScheduling,
    interactionId: state is WaitingInteractionStudioAgent
        ? state.interactionId
        : null,
    canSubmitFrozenStop: canSubmitFrozenStop,
    stopTarget: stopTarget,
  );
}

AgentMemberProjection _projectAcpMember(
  StudioAgentView agent,
  SessionDirectoryRow? row,
) {
  if (row == null ||
      row.threadId != agent.threadId ||
      row.agentId != agent.agentId ||
      row.sessionId != agent.sessionId ||
      row.backend is! AcpAgentBackendView) {
    return const AgentMemberProjection(
      status: AgentMemberStatus.unknown,
      closeState: AgentMemberCloseState.open,
    );
  }
  final status = switch (row.acpActivity) {
    AcpDirectoryActivity.running => AgentMemberStatus.running,
    AcpDirectoryActivity.waitingInteraction =>
      AgentMemberStatus.waitingInteraction,
    AcpDirectoryActivity.parked => AgentMemberStatus.parked,
    AcpDirectoryActivity.cancelling => AgentMemberStatus.stopping,
    null => AgentMemberStatus.idle,
  };
  return AgentMemberProjection(
    status: status,
    closeState: AgentMemberCloseState.open,
  );
}

extension StudioAgentMemberProjection on StudioAgentView {
  AgentMemberProjection get memberProjection => projectAgentMember(this);
}

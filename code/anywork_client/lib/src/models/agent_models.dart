import 'delegation_models.dart';
import 'failure_models.dart';
import 'thread_directory_models.dart';
import '../acp_sessions/domain/acp_business_models.dart';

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
  const AcpStudioAgentActivity({
    required this.explicitlyClosed,
    this.closeStatus,
  });

  final bool explicitlyClosed;
  final ThreadStatusView? closeStatus;

  @override
  bool operator ==(Object other) =>
      identical(this, other) ||
      other is AcpStudioAgentActivity &&
          explicitlyClosed == other.explicitlyClosed &&
          closeStatus == other.closeStatus;

  @override
  int get hashCode => Object.hash(runtimeType, explicitlyClosed, closeStatus);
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
  faulted,
  idle,
  closed,
}

enum AgentMemberCloseState { open, requested, closing, failed, closed }

enum AgentMemberIdentity { unknown, root, child }

enum AgentComposerMode { editable, runtimeDriven, unavailable }

enum AgentMemberDenial { unknown, child, retired, closing, closed, closeFailed }

/// Shared product projection for member display and operations.
///
/// `status` describes observed activity, `closeState` describes close/cleanup,
/// and `stopTarget` exists only when the source published an exact stoppable
/// Native execution. Only a current, matching directory row can establish an idle external member.
final class AgentMemberProjection {
  const AgentMemberProjection({
    required this.identity,
    required this.status,
    this.retired = false,
    required this.closeState,
    this.observedExecutionId,
    this.awaitingScheduling = false,
    this.interactionId,
    this.canSubmitFrozenStop = false,
    this.stopTarget,
  });

  static const childRequiresParent = StudioFailure(
    code: StudioFailureCode.permissionDenied,
    message: 'A child agent is continued and instructed by the main session',
    retryable: false,
    correlationId: 'client-child-requires-parent-scheduling',
    reason: StudioFailureReason.childThreadRequiresParentScheduling,
  );

  final AgentMemberIdentity identity;
  final bool retired;
  final AgentMemberStatus status;

  bool get isRoot => identity == AgentMemberIdentity.root;
  bool get isChild => identity == AgentMemberIdentity.child;
  bool get canSubmit => inputDenial == null;
  bool get canStopFromComposer =>
      isRoot && !blocksExecution && status != AgentMemberStatus.unknown;
  bool get canChangeMode => canSubmit && status == AgentMemberStatus.idle;
  bool get blocksExecution => closeState != AgentMemberCloseState.open;

  AgentMemberDenial? get inputDenial {
    if (identity == AgentMemberIdentity.unknown) {
      return AgentMemberDenial.unknown;
    }
    return switch (closeState) {
      AgentMemberCloseState.open when status == AgentMemberStatus.unknown =>
        AgentMemberDenial.unknown,
      AgentMemberCloseState.open when retired => AgentMemberDenial.retired,
      AgentMemberCloseState.open when isChild => AgentMemberDenial.child,
      AgentMemberCloseState.open => null,
      AgentMemberCloseState.requested ||
      AgentMemberCloseState.closing => AgentMemberDenial.closing,
      AgentMemberCloseState.failed => AgentMemberDenial.closeFailed,
      AgentMemberCloseState.closed => AgentMemberDenial.closed,
    };
  }

  AgentComposerMode get composerMode => switch (inputDenial) {
    null => AgentComposerMode.editable,
    AgentMemberDenial.child => AgentComposerMode.runtimeDriven,
    _ => AgentComposerMode.unavailable,
  };

  /// An open session qualifies both identities. Directory activity alone
  /// never carries either the product instance or the SDK run.
  static AcpInterruptRequestView? interruptTarget({
    required AcpSessionTargetView? target,
    required AcpSessionActivityView activity,
    required AcpRunIdView? stoppingRun,
    required bool current,
  }) {
    final run = activity.stoppableRun;
    if (!current ||
        target == null ||
        target.instance <= BigInt.zero ||
        target.sessionId.trim().isEmpty ||
        target.agentId.trim().isEmpty ||
        target.threadId.trim().isEmpty ||
        run == null ||
        run == stoppingRun) {
      return null;
    }
    return AcpInterruptRequestView(target: target, run: run);
  }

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
  return projectThreadMember(
    agent.threadId,
    agent: agent,
    directoryRow: directoryRow,
    isCurrent: isCurrent,
  );
}

AgentMemberProjection projectThreadMember(
  String threadId, {
  SessionDirectoryRow? directoryRow,
  StudioAgentView? agent,
  bool isCurrent = true,
}) {
  final row = directoryRow;
  const unknown = AgentMemberProjection(
    identity: AgentMemberIdentity.unknown,
    status: AgentMemberStatus.unknown,
    closeState: AgentMemberCloseState.open,
  );
  if (threadId.trim().isEmpty ||
      (agent == null && row == null) ||
      (agent != null && agent.threadId != threadId) ||
      (row != null && row.threadId != threadId) ||
      (row != null &&
          agent != null &&
          (row.sessionId != agent.sessionId ||
              row.agentId != agent.agentId ||
              row.parentAgentId != agent.parentAgentId ||
              (row.backend is AcpAgentBackendView) !=
                  (agent.activity is AcpStudioAgentActivity)))) {
    return unknown;
  }
  final parent = row?.parentAgentId ?? agent?.parentAgentId;
  final id = row?.agentId ?? agent!.agentId;
  final session = row?.sessionId ?? agent!.sessionId;
  if (session.trim().isEmpty ||
      id.trim().isEmpty ||
      parent == id ||
      parent?.trim().isEmpty == true) {
    return unknown;
  }
  final identity = !isCurrent
      ? AgentMemberIdentity.unknown
      : parent == null
      ? AgentMemberIdentity.root
      : AgentMemberIdentity.child;
  final activity = agent?.activity;
  final backend = row?.backend;
  final rowStatus = backend is NativeAgentBackendView ? backend.status : null;
  final native = activity is NativeStudioAgentActivity ? activity : null;
  final state = native?.state;
  final closing =
      activity is AcpStudioAgentActivity && activity.explicitlyClosed
      ? activity.closeStatus
      : switch (state) {
          ClosedStudioAgent() => ThreadStatusView.closed,
          ClosingStudioAgent() => ThreadStatusView.closing,
          CloseFailedStudioAgent() => ThreadStatusView.closeFailed,
          _ => null,
        };
  final closed = rowStatus == ThreadStatusView.closed
      ? rowStatus
      : closing ?? (rowStatus?.blocksNewExecution == true ? rowStatus : null);
  if (closed != null) {
    return AgentMemberProjection(
      identity: identity,
      status: switch (closed) {
        ThreadStatusView.closed => AgentMemberStatus.closed,
        ThreadStatusView.closeFailed => AgentMemberStatus.closeFailed,
        _ => AgentMemberStatus.closing,
      },
      closeState: switch (closed) {
        ThreadStatusView.closed => AgentMemberCloseState.closed,
        ThreadStatusView.closeFailed => AgentMemberCloseState.failed,
        _ => AgentMemberCloseState.closing,
      },
    );
  }
  if (activity case AcpStudioAgentActivity(explicitlyClosed: true)) {
    return AgentMemberProjection(
      identity: identity,
      status: AgentMemberStatus.closeRequested,
      closeState: AgentMemberCloseState.requested,
    );
  }
  if (!isCurrent) return unknown;
  final retired =
      parent != null && isRetiredAgentRole(agent?.role ?? row!.role);
  if (native != null) {
    return _projectNativeMember(native, identity, retired, rowStatus);
  }
  final status = row == null
      ? AgentMemberStatus.unknown
      : _directoryStatus(rowStatus, row.acpActivity);
  return AgentMemberProjection(
    identity: identity,
    retired: retired,
    status: status,
    closeState: AgentMemberCloseState.open,
  );
}

AgentMemberProjection _projectNativeMember(
  NativeStudioAgentActivity activity,
  AgentMemberIdentity identity,
  bool retired,
  ThreadStatusView? rowStatus,
) {
  final state = activity.state;
  final execution = activity.execution;
  final awaitingScheduling = activity.awaitingScheduling;
  final stopping = execution?.isStopping == true;
  final canSubmitFrozenStop = !retired && activity.canStop && !stopping;
  final stopTarget =
      canSubmitFrozenStop && execution != null && execution.id.trim().isNotEmpty
      ? AgentStopTarget(execution.id)
      : null;
  final status = switch (state) {
    _ when stopping => AgentMemberStatus.stopping,
    WaitingInteractionStudioAgent() => AgentMemberStatus.waitingInteraction,
    _ when awaitingScheduling => AgentMemberStatus.scheduled,
    // A row may retain the previous turn's activity. Only surface a
    // recoverable fault when the member has no newer execution.
    IdleStudioAgent()
        when execution == null && rowStatus == ThreadStatusView.faulted =>
      AgentMemberStatus.faulted,
    _ => switch (execution?.phase) {
      AgentExecutionPhase.preparing => AgentMemberStatus.preparing,
      AgentExecutionPhase.awaitingStorage => AgentMemberStatus.awaitingStorage,
      AgentExecutionPhase.running => AgentMemberStatus.running,
      AgentExecutionPhase.stopping => AgentMemberStatus.stopping,
      null =>
        state is RunningStudioAgent
            ? AgentMemberStatus.running
            : AgentMemberStatus.idle,
    },
  };
  return AgentMemberProjection(
    identity: identity,
    retired: retired,
    status: status,
    closeState: AgentMemberCloseState.open,
    observedExecutionId: execution?.id,
    awaitingScheduling: awaitingScheduling,
    interactionId: state is WaitingInteractionStudioAgent
        ? state.interactionId
        : null,
    canSubmitFrozenStop: canSubmitFrozenStop,
    stopTarget: stopTarget,
  );
}

AgentMemberStatus _directoryStatus(
  ThreadStatusView? rowStatus,
  AcpDirectoryActivity? acpActivity,
) => switch (rowStatus) {
  ThreadStatusView.idle => AgentMemberStatus.idle,
  ThreadStatusView.faulted => AgentMemberStatus.faulted,
  ThreadStatusView.queued => AgentMemberStatus.scheduled,
  ThreadStatusView.running => AgentMemberStatus.running,
  ThreadStatusView.waitingInteraction => AgentMemberStatus.waitingInteraction,
  ThreadStatusView.cancelling => AgentMemberStatus.stopping,
  null => switch (acpActivity) {
    AcpDirectoryActivity.running => AgentMemberStatus.running,
    AcpDirectoryActivity.waitingInteraction =>
      AgentMemberStatus.waitingInteraction,
    AcpDirectoryActivity.parked => AgentMemberStatus.parked,
    AcpDirectoryActivity.cancelling => AgentMemberStatus.stopping,
    null => AgentMemberStatus.idle,
  },
  _ => AgentMemberStatus.unknown,
};

extension StudioAgentMemberProjection on StudioAgentView {
  AgentMemberProjection get memberProjection => projectAgentMember(this);
}

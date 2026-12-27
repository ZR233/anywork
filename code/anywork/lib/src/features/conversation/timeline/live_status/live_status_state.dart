import 'package:anywork_client/models.dart';
import 'package:flutter/foundation.dart' show immutable, listEquals;

/// 存储阻塞的 typed 严重度分类；由后端 [ThreadStorageStateView] 直接派生，绝不解析错误文本。
enum LiveStorageSeverity {
  fault,
  paused,
  resumeRequired,
  resumeReady;

  static LiveStorageSeverity fromStorage(ThreadStorageStateView? storage) {
    if (storage == null) return fault;
    if (storage.resumeRequired && storage.canResume) return resumeReady;
    if (storage.hasFault) return fault;
    if (storage.resumeRequired) return resumeRequired;
    return paused;
  }
}

const _liveActiveToolStatuses = {
  'running',
  'streaming',
  'approved',
  'started',
  'queued',
  'cancelling',
  'awaitingApproval',
  'waitingApproval',
  'waiting',
};

bool isLiveToolActive(String status) =>
    _liveActiveToolStatuses.contains(status);

bool isLiveWorkMemberActive(WorkGroupMember member) => switch (member) {
  WorkGroupReasoning(:final outcome) => outcome == 'running',
  WorkGroupToolCall(:final status) => isLiveToolActive(status),
  WorkGroupAgent(:final status) =>
    status == 'running' || status == 'queued' || status == 'active',
  WorkGroupFileChange() || WorkGroupSkill() || WorkGroupFallback() => false,
};

/// 实时状态栏前端展示层的单一扁平状态机（7 个互斥态）。
///
/// 与主时间线 `Work`（折叠过程）vs `Boundary`（直接展示）切分完全对齐：
/// - 所有过程工作（准备、等待模型 API、思考、工具、运行中 `Program`/`Process`）统一归入
///   [LiveStatusWorkingState]（事件等待时显示「等待中」，其余时间显示最新摘要或「思考中」）。
/// - 遇到不相容的独立边界/相位时立即互斥切换；非 `Working` 态不展示脱离的运行中进程，
///   下次重新进入 `Working` 时再从工作组内恢复展示。
@immutable
sealed class LiveStatusState {
  const LiveStatusState();
}

/// 隐藏状态（空闲或由交互区接管）。
final class LiveStatusHidden extends LiveStatusState {
  const LiveStatusHidden();
}

/// 思考与工作组容器状态（包含可折叠的单行工作条目列表与单行思考摘要）。
final class LiveStatusWorkingState extends LiveStatusState {
  LiveStatusWorkingState({
    required this.threadId,
    required List<WorkGroupMember> items,
    this.activityKind,
    this.waitingForEvent = false,
    this.reasoningPreview,
    this.startedAtMs,
    this.waitingApiStartedAtMs,
  }) : items = List.unmodifiable(items);

  final String threadId;
  final List<WorkGroupMember> items;
  final ConversationActivityKind? activityKind;
  final bool waitingForEvent;
  final String? reasoningPreview;
  final int? startedAtMs;
  final int? waitingApiStartedAtMs;

  @override
  bool operator ==(Object other) =>
      identical(this, other) ||
      other is LiveStatusWorkingState &&
          threadId == other.threadId &&
          listEquals(items, other.items) &&
          activityKind == other.activityKind &&
          waitingForEvent == other.waitingForEvent &&
          reasoningPreview == other.reasoningPreview &&
          startedAtMs == other.startedAtMs &&
          waitingApiStartedAtMs == other.waitingApiStartedAtMs;

  @override
  int get hashCode => Object.hash(
    LiveStatusWorkingState,
    threadId,
    Object.hashAll(items),
    activityKind,
    waitingForEvent,
    reasoningPreview,
    startedAtMs,
    waitingApiStartedAtMs,
  );
}

/// 文本流持续输出状态。
final class LiveStatusStreamingState extends LiveStatusState {
  const LiveStatusStreamingState({
    required this.attemptId,
    required this.itemId,
    required this.text,
    this.steering = false,
    this.startedAtMs,
  });

  final String attemptId;
  final String itemId;
  final String text;
  final bool steering;
  final int? startedAtMs;

  @override
  bool operator ==(Object other) =>
      identical(this, other) ||
      other is LiveStatusStreamingState &&
          attemptId == other.attemptId &&
          itemId == other.itemId &&
          text == other.text &&
          steering == other.steering &&
          startedAtMs == other.startedAtMs;

  @override
  int get hashCode => Object.hash(
    LiveStatusStreamingState,
    attemptId,
    itemId,
    text,
    steering,
    startedAtMs,
  );
}

/// 上下文压缩状态。
final class LiveStatusCompactingState extends LiveStatusState {
  const LiveStatusCompactingState({required this.manual, this.startedAtMs});

  final bool manual;
  final int? startedAtMs;

  @override
  bool operator ==(Object other) =>
      identical(this, other) ||
      other is LiveStatusCompactingState &&
          manual == other.manual &&
          startedAtMs == other.startedAtMs;

  @override
  int get hashCode =>
      Object.hash(LiveStatusCompactingState, manual, startedAtMs);
}

/// 模型连接中断重连状态。
final class LiveStatusReconnectingState extends LiveStatusState {
  const LiveStatusReconnectingState({
    required this.attemptId,
    required this.message,
    this.retryAfterMs,
    required this.attempt,
    required this.maxAttempts,
    this.transport,
    this.fallbackTransport,
    this.reasonKind,
    this.startedAtMs,
  });

  final String attemptId;
  final String message;
  final int? retryAfterMs;
  final int attempt;
  final int maxAttempts;
  final String? transport;
  final String? fallbackTransport;
  final String? reasonKind;
  final int? startedAtMs;

  @override
  bool operator ==(Object other) =>
      identical(this, other) ||
      other is LiveStatusReconnectingState &&
          attemptId == other.attemptId &&
          message == other.message &&
          retryAfterMs == other.retryAfterMs &&
          attempt == other.attempt &&
          maxAttempts == other.maxAttempts &&
          transport == other.transport &&
          fallbackTransport == other.fallbackTransport &&
          reasonKind == other.reasonKind &&
          startedAtMs == other.startedAtMs;

  @override
  int get hashCode => Object.hash(
    LiveStatusReconnectingState,
    attemptId,
    message,
    retryAfterMs,
    attempt,
    maxAttempts,
    transport,
    fallbackTransport,
    reasonKind,
    startedAtMs,
  );
}

/// 用户中断后的停止中终态锁存展示。
final class LiveStatusStoppingState extends LiveStatusState {
  const LiveStatusStoppingState({this.startedAtMs});

  final int? startedAtMs;

  @override
  bool operator ==(Object other) =>
      identical(this, other) ||
      other is LiveStatusStoppingState && startedAtMs == other.startedAtMs;

  @override
  int get hashCode => Object.hash(LiveStatusStoppingState, startedAtMs);
}

/// 非运行期存储阻塞告警状态（全部字段来自后端 typed [ThreadStorageStateView]）。
final class LiveStatusStorageBlockedState extends LiveStatusState {
  const LiveStatusStorageBlockedState({
    required this.severity,
    this.detail,
    this.storage,
  });

  final LiveStorageSeverity severity;
  final String? detail;
  final ThreadStorageStateView? storage;

  @override
  bool operator ==(Object other) =>
      identical(this, other) ||
      other is LiveStatusStorageBlockedState &&
          severity == other.severity &&
          detail == other.detail &&
          storage == other.storage;

  @override
  int get hashCode =>
      Object.hash(LiveStatusStorageBlockedState, severity, detail, storage);
}

/// 实时状态栏对外发布的只读投影视图。
@immutable
final class LiveStatusView {
  const LiveStatusView({
    required this.threadId,
    required this.state,
    this.primaryActivity,
    this.revision = 0,
  });

  final String threadId;
  final LiveStatusState state;
  final ConversationActivityView? primaryActivity;
  final int revision;

  @override
  bool operator ==(Object other) =>
      identical(this, other) ||
      other is LiveStatusView &&
          threadId == other.threadId &&
          state == other.state &&
          primaryActivity == other.primaryActivity &&
          revision == other.revision;

  @override
  int get hashCode => Object.hash(threadId, state, primaryActivity, revision);
}

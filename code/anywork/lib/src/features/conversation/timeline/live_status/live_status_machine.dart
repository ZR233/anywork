import 'package:anywork_client/models.dart' as feed;

import 'live_status_state.dart';

/// 只读展示投影：每次从后端快照、活动、交互和存储事实计算 7 态互斥 [LiveStatusState]，
/// 不保存任务生命周期，也不自行推进 Step。
abstract final class LiveStatusMachine {
  static LiveStatusView project(
    String threadId,
    feed.LiveStatusSnapshot snapshot, {
    required DateTime receivedAt,
    feed.PendingInteraction? interaction,
    feed.ThreadStorageStateView? storageState,
    feed.ThreadActivityView? activity,
  }) {
    final canonicalActivity = feed.projectConversationActivity(
      activity: activity,
      storage: storageState,
      interaction: interaction,
    );
    final state = _resolveState(
      threadId,
      snapshot,
      interaction: interaction,
      storageState: storageState,
      activity: canonicalActivity,
    );
    return LiveStatusView(
      threadId: threadId,
      state: state,
      primaryActivity:
          canonicalActivity ?? _deriveDiagnosticActivity(threadId, state),
      revision: snapshot.revision,
    );
  }

  static LiveStatusState _resolveState(
    String threadId,
    feed.LiveStatusSnapshot snapshot, {
    required feed.PendingInteraction? interaction,
    required feed.ThreadStorageStateView? storageState,
    required feed.ConversationActivityView? activity,
  }) {
    // 1. 存在待决交互时（根线程交互栏与子线程底部只读区各自承载详情），状态栏统一退避隐藏。
    if (interaction != null) {
      return const LiveStatusHidden();
    }

    // 2. 停止中锁存最高运行期优先级。
    if (activity?.kind == feed.ConversationActivityKind.stopping ||
        snapshot.phase is feed.LiveStatusStopping) {
      final startedAtMs = switch (snapshot.phase) {
        feed.LiveStatusStopping(:final startedAtMs) => startedAtMs,
        _ => null,
      };
      return LiveStatusStoppingState(startedAtMs: startedAtMs);
    }

    // 3. 存储已暂停执行时，优先级高于运行/思考/流式展示，避免暂停态下继续显示"思考中"。
    if (storageState != null &&
        storageState.execution == feed.ThreadStorageExecution.paused &&
        _needsStorageAlert(storageState)) {
      return LiveStatusStorageBlockedState(
        severity: LiveStorageSeverity.fromStorage(storageState),
        detail: _nonEmpty(storageState.lastError),
        storage: storageState,
      );
    }

    // 3. 模型重连、4. 压缩、5. 文本流输出、6. 思考与工作组严格互斥。
    //    非 Working 相位不单独展示脱离的运行中进程；下次重新进入 Working 时再从组内展示。
    switch (snapshot.phase) {
      case feed.LiveStatusReconnecting(
        :final attemptId,
        :final message,
        :final retryAfterMs,
        :final attempt,
        :final maxAttempts,
        :final transport,
        :final fallbackTransport,
        :final reasonKind,
        :final startedAtMs,
      ):
        return LiveStatusReconnectingState(
          attemptId: attemptId,
          message: message,
          retryAfterMs: retryAfterMs,
          attempt: attempt,
          maxAttempts: maxAttempts,
          transport: transport,
          fallbackTransport: fallbackTransport,
          reasonKind: reasonKind,
          startedAtMs: startedAtMs,
        );
      case feed.LiveStatusCompacting(:final manual, :final startedAtMs):
        return LiveStatusCompactingState(
          manual: manual,
          startedAtMs: startedAtMs,
        );
      case feed.LiveStatusStreamingText(
        :final attemptId,
        :final itemId,
        :final text,
        :final startedAtMs,
      ):
        return LiveStatusStreamingState(
          attemptId: attemptId,
          itemId: itemId,
          text: text,
          steering: activity?.kind == feed.ConversationActivityKind.steering,
          startedAtMs: startedAtMs,
        );
      case feed.LiveStatusWorking(
        :final items,
        :final waitingForEvent,
        :final reasoningPreview,
        :final startedAtMs,
        :final waitingApiStartedAtMs,
      ):
        return LiveStatusWorkingState(
          threadId: threadId,
          items: _mergeActiveTasks(
            items,
            activity?.activeTools ?? const <feed.ThreadActivityToolEntry>[],
          ),
          activityKind: activity?.kind,
          waitingForEvent: waitingForEvent,
          reasoningPreview: reasoningPreview,
          startedAtMs: startedAtMs,
          waitingApiStartedAtMs: waitingApiStartedAtMs,
        );
      case feed.LiveStatusStopping():
      case feed.LiveStatusIdle():
        break;
    }

    // 7. 非运行主阶段下由 typed 存储状态驱动单行存储阻塞告警。
    if (storageState != null && _needsStorageAlert(storageState)) {
      return LiveStatusStorageBlockedState(
        severity: LiveStorageSeverity.fromStorage(storageState),
        detail: _nonEmpty(storageState.lastError),
        storage: storageState,
      );
    }

    return const LiveStatusHidden();
  }

  /// 将后端仍在运行的 Program / Process / Tool 按稳定 callId 收敛进 Working 工作组。
  static List<feed.WorkGroupMember> _mergeActiveTasks(
    List<feed.WorkGroupMember> items,
    List<feed.ThreadActivityToolEntry> activeTasks,
  ) {
    final liveTasks = [
      for (final task in activeTasks)
        if (task.state != feed.ThreadActivityToolState.finished) task,
    ];
    if (liveTasks.isEmpty) return items;

    final tasksByCallId = <String, feed.ThreadActivityToolEntry>{
      for (final task in liveTasks) task.callId: task,
    };
    final matchedCallIds = <String>{};
    final merged = <feed.WorkGroupMember>[];

    for (final member in items) {
      if (member case final feed.WorkGroupToolCall tool) {
        final task = tasksByCallId[tool.callId];
        if (task != null) {
          matchedCallIds.add(tool.callId);
          final taskSummary = task.singleLineLabel;
          final existingSummary = tool.summary.trim();
          final mergedSummary =
              existingSummary.isNotEmpty && existingSummary != tool.toolName
              ? tool.summary
              : taskSummary;
          merged.add(
            feed.WorkGroupToolCall(
              id: tool.id,
              seq: tool.seq,
              callId: tool.callId,
              turnId: tool.turnId ?? task.originTurnId,
              toolName: tool.toolName,
              presentationContract: tool.presentationContract,
              execution: tool.execution ?? _executionFromTask(task),
              status: _activeToolStatus(task.state),
              summary: mergedSummary,
              arguments: tool.arguments,
              resultPreview:
                  _nonEmpty(task.outputPreview) ?? tool.resultPreview,
              payloadJson: tool.payloadJson,
              waitJson: tool.waitJson,
              startedAtMs: tool.startedAtMs ?? task.startedAtMs,
              finishedAtMs: null,
            ),
          );
          continue;
        }
      }
      merged.add(member);
    }

    for (final task in liveTasks) {
      if (matchedCallIds.contains(task.callId)) continue;
      merged.add(
        feed.WorkGroupToolCall(
          id: 'call:${task.callId}',
          seq: 0,
          callId: task.callId,
          turnId: task.originTurnId,
          toolName: task.name,
          presentationContract: _contractForTask(task.kind),
          execution: _executionFromTask(task),
          status: _activeToolStatus(task.state),
          summary: task.singleLineLabel,
          arguments: null,
          resultPreview: _nonEmpty(task.outputPreview),
          payloadJson: '{}',
          startedAtMs: task.startedAtMs,
          finishedAtMs: null,
        ),
      );
    }

    return merged;
  }

  static String _activeToolStatus(feed.ThreadActivityToolState state) =>
      switch (state) {
        feed.ThreadActivityToolState.running => 'running',
        feed.ThreadActivityToolState.awaitingApproval => 'awaitingApproval',
        feed.ThreadActivityToolState.cancelling => 'cancelling',
        feed.ThreadActivityToolState.finished => 'completed',
      };

  static String? _contractForTask(feed.ThreadActivityTaskKind kind) =>
      switch (kind) {
        feed.ThreadActivityTaskKind.program => 'builtin.run_code@3',
        feed.ThreadActivityTaskKind.process => 'builtin.exec@3',
        feed.ThreadActivityTaskKind.tool => null,
      };

  static feed.ToolExecutionMetadata? _executionFromTask(
    feed.ThreadActivityToolEntry task,
  ) {
    if (task.backgroundExecution case final exec?) return exec;
    final domain = _nonEmpty(task.domain);
    if (domain == null) return null;
    return feed.ToolExecutionMetadata(domain: domain);
  }

  static bool _needsStorageAlert(feed.ThreadStorageStateView storage) =>
      storage.hasFault ||
      storage.resumeRequired ||
      storage.execution == feed.ThreadStorageExecution.paused;

  static String? _nonEmpty(String? text) {
    final trimmed = text?.trim();
    return trimmed == null || trimmed.isEmpty ? null : trimmed;
  }

  static feed.ConversationActivityView? _deriveDiagnosticActivity(
    String threadId,
    LiveStatusState state,
  ) {
    feed.ConversationActivityView activity(
      feed.ConversationActivityKind kind, {
      String? id,
      String? summary,
      String? thinkingSummary,
      String? errorMessage,
      feed.ThreadStorageStateView? storage,
      int activeToolCount = 0,
    }) => feed.ConversationActivityView(
      identity: id ?? '$threadId:${kind.name}',
      kind: kind,
      summary: summary,
      thinkingSummary: thinkingSummary,
      errorMessage: errorMessage,
      storage: storage,
      activeToolCount: activeToolCount,
    );

    return switch (state) {
      LiveStatusWorkingState(waitingForEvent: true, :final items) => activity(
        feed.ConversationActivityKind.waiting,
        id: 'live-work:$threadId',
        activeToolCount: items.where(isLiveWorkMemberActive).length,
      ),
      LiveStatusWorkingState(:final items, :final reasoningPreview) => activity(
        items.isEmpty
            ? feed.ConversationActivityKind.thinking
            : feed.ConversationActivityKind.runningTool,
        id: 'live-work:$threadId',
        thinkingSummary: reasoningPreview,
        activeToolCount: items.where(isLiveWorkMemberActive).length,
      ),
      LiveStatusStreamingState(:final itemId) => activity(
        feed.ConversationActivityKind.responding,
        id: itemId,
      ),
      LiveStatusCompactingState() => activity(
        feed.ConversationActivityKind.compacting,
      ),
      LiveStatusStoppingState() => activity(
        feed.ConversationActivityKind.stopping,
      ),
      LiveStatusStorageBlockedState(:final detail, :final storage) => activity(
        feed.ConversationActivityKind.storageBlocked,
        errorMessage: detail,
        storage: storage,
      ),
      LiveStatusHidden() || LiveStatusReconnectingState() => null,
    };
  }
}

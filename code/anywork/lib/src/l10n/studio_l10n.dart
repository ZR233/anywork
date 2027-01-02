import 'package:material_ui/material_ui.dart';

import 'package:anywork_client/models.dart';

import '../domain/models/composer_primary_action.dart';
import 'app_localizations.dart';

extension StudioLocalizationsX on BuildContext {
  AppLocalizations get l10n => AppLocalizations.of(this);

  String compileModeLabel(ThreadModeId mode) {
    if (mode == ThreadModeId.auto) return l10n.workflowModeAuto;
    return mode.id;
  }

  /// Maps a canonical workflow state id to its localized display label.
  ///
  /// Only the built-in Auto workflow phases (and legacy stopped) are localized;
  /// an unknown or future state id is returned unchanged so canonical identity
  /// is never hidden behind a wrong translation.
  String workflowStateLabel(String stateId) {
    return switch (stateId.trim()) {
      'triage' => l10n.workflowStateTriage,
      'simple' => l10n.workflowStateSimple,
      'planning' => l10n.workflowStatePlanning,
      'editing_documents' => l10n.workflowStateEditingDocuments,
      'working' => l10n.workflowStateWorking,
      'integrating' => l10n.workflowStateIntegrating,
      'reviewing' => l10n.workflowStateReviewing,
      'completed' => l10n.workflowStateCompleted,
      'stopped' => l10n.workflowStateStopped,
      _ => stateId,
    };
  }

  /// Maps a canonical built-in thread mode id to its localized display label.
  ///
  /// Custom or unknown modes are returned unchanged.
  String workflowModeLabel(String modeId) {
    return switch (modeId.trim()) {
      'mode.auto' || 'mode.simple' || 'mode.task' => l10n.workflowModeAuto,
      _ => modeId,
    };
  }

  /// 吞吐量标签：数值由运行时提供，单位按 locale 追加（如“词元/秒”）；
  /// 估算值带 `≈`，实测与未知来源不加标记。纯展示入口，不依赖证据枚举。
  String tokenThroughputLabel(
    double? tokensPerSecond, {
    bool estimated = false,
  }) {
    final value = formatTokenThroughputValue(tokensPerSecond);
    if (value == null) return l10n.statusThroughputUnavailable;
    final label = l10n.statusThroughputValue(value);
    return estimated ? '≈ $label' : label;
  }

  /// Maps a canonical account protocol (vendor adapter) to its display label.
  ///
  /// 身份来自 canonical `protocol` 值，不按模板 ID、显示名或地址推断。
  String protocolKindLabel(String protocol) {
    return switch (protocol) {
      'open_ai' => l10n.accountProtocolOpenAi,
      'deep_seek' => l10n.accountProtocolDeepSeek,
      'zhipu' => l10n.accountProtocolZhipu,
      'mi_mo' => l10n.accountProtocolMiMo,
      'xai' => l10n.accountProtocolXai,
      'gemini' => l10n.accountProtocolGemini,
      'minimax' => 'MiniMax',
      'open_ai_compatible' => l10n.accountProtocolCustom,
      _ => protocol,
    };
  }

  /// Maps a canonical wire API to its localized display label.
  String modelWireApiLabel(String protocol) {
    return switch (protocol) {
      'responses' => l10n.modelProtocolResponses,
      'chat_completions' => l10n.modelProtocolChatCompletions,
      'gemini_generate_content' => l10n.modelProtocolGeminiGenerateContent,
      _ => protocol,
    };
  }

  /// Maps a canonical connection mode to its localized display label.
  String modelConnectionLabel(String mode) {
    return switch (mode) {
      'web_socket' => l10n.modelConnectionWebSocket,
      'http' => l10n.modelConnectionHttp,
      _ => mode,
    };
  }

  /// 固定活动条的准确阶段标签。
  ///
  /// 与 Timeline 的推理/工具组标签彼此独立：那里描述“历史上发生过什么”，这里只描述
  /// “此刻在做什么”。等待响应、接续与实际推理分别显示；保存被明确阻塞时
  /// 显示准确原因，而不是回落到“思考中”。存储状态按 typed `canResume` 区分“已恢复
  /// 待继续”“等待保存恢复”与“具体故障”，绝不解析错误文本来判定。
  String conversationActivityLabel(ConversationActivityView view) {
    final storage = view.storage;
    return switch (view.kind) {
      ConversationActivityKind.preparing => l10n.conversationActivityPreparing,
      ConversationActivityKind.compacting =>
        l10n.conversationActivityCompacting,
      ConversationActivityKind.waitingApi =>
        l10n.conversationActivityWaitingApi,
      ConversationActivityKind.steering => l10n.conversationActivitySteering,
      ConversationActivityKind.thinking => l10n.timelineReasoningActive,
      ConversationActivityKind.responding =>
        l10n.conversationActivityResponding,
      ConversationActivityKind.planning => l10n.statusTurnPlanning,
      ConversationActivityKind.waiting => l10n.timelineToolStateWaiting,
      ConversationActivityKind.idle => l10n.threadStatusIdle,
      ConversationActivityKind.runningTool =>
        view.wait == null
            ? l10n.timelineReasoningActive
            : switch (view.wait!.intent) {
                ThreadWaitEventsIntentView(:final targets) =>
                  targets.isEmpty
                      ? l10n.conversationActivityWaitingMessages
                      : l10n.conversationActivityWaitingTools,
                ThreadWaitTimerIntentView() =>
                  l10n.conversationActivityWaitingTimer,
              },
      ConversationActivityKind.awaitingApproval =>
        l10n.statusInteractionToolApproval,
      ConversationActivityKind.awaitingInput => l10n.statusInteractionUserInput,
      ConversationActivityKind.stopping => l10n.conversationActivityStopping,
      ConversationActivityKind.storageBlocked =>
        storage == null
            ? l10n.conversationActivitySaveFailed
            // 已核验可继续（`canResume`）表示保存已恢复、水位核验通过；core 的故障闩在
            // 显式继续前可能仍保留上一次的错误文本，此时不能显示“保存故障”，而应明确
            // “已保存，等待继续执行”。
            : storage.resumeRequired && storage.canResume
            ? l10n.conversationActivityResumeReady
            : storage.hasFault
            ? l10n.conversationActivitySaveFailed
            : storage.resumeRequired
            ? l10n.conversationActivityResumeRequired
            : l10n.conversationActivitySavePaused,
    };
  }

  String interactionKindLabel(InteractionKind kind) {
    return switch (kind) {
      InteractionKind.toolApproval => l10n.statusInteractionToolApproval,
      InteractionKind.userInput => l10n.statusInteractionUserInput,
    };
  }

  /// Maps a model modality to its localized display name.
  String modalityLabel(ModelModalityView modality) {
    return switch (modality) {
      ModelModalityView.text => l10n.modalityText,
      ModelModalityView.image => l10n.modalityImage,
      ModelModalityView.audio => l10n.modalityAudio,
      ModelModalityView.video => l10n.modalityVideo,
      ModelModalityView.file => l10n.modalityFile,
    };
  }

  /// Maps an attachment modality to its localized display name.
  String attachmentModalityLabel(AttachmentModalityView modality) {
    return switch (modality) {
      AttachmentModalityView.image => l10n.modalityImage,
      AttachmentModalityView.video => l10n.modalityVideo,
      AttachmentModalityView.file => l10n.modalityFile,
    };
  }

  /// Maps a protocol role key to its localized display name.
  ///
  /// Fixed roles translate to the current locale; an empty role falls back to a
  /// generic label; unknown extension roles are returned unchanged so custom
  /// identities are never hidden or rewritten.
  String roleLabel(String role) {
    return switch (role.trim()) {
      'explorer' => l10n.roleExplorer,
      'planner' => l10n.rolePlanner,
      'executor' => l10n.roleExecutor,
      'worktree_executor' => l10n.roleWorktreeExecutor,
      'reviewer' => l10n.roleReviewer,
      '' => l10n.roleEmpty,
      _ => role,
    };
  }

  /// Maps a fixed agent role key to its localized responsibility summary.
  ///
  /// System Agent cards and route rows share this single mapping so the same
  /// role always renders the same description in the active locale; unknown
  /// roles fall back to the generic summary instead of leaking runtime
  /// metadata, while user profiles never reach this mapping.
  String roleDescription(String role) {
    return switch (role.trim()) {
      'explorer' => l10n.settingsRoleExplorerDescription,
      'planner' => l10n.settingsRolePlannerDescription,
      'executor' => l10n.settingsRoleExecutorDescription,
      'worktree_executor' => l10n.settingsRoleWorktreeExecutorDescription,
      'reviewer' => l10n.settingsRoleReviewerDescription,
      _ => l10n.settingsRoleFallbackDescription,
    };
  }

  /// Maps a thread lifecycle status to its localized display label.
  ///
  /// The header agent switcher and the status bar share this single mapping so
  /// the same canonical status always renders the same localized text.
  String threadStatusLabel(ThreadStatusView status) {
    return switch (status) {
      ThreadStatusView.idle => l10n.threadStatusIdle,
      ThreadStatusView.queued => l10n.agentDetailStatusQueued,
      ThreadStatusView.running => l10n.agentDetailStatusRunning,
      ThreadStatusView.waitingInteraction => l10n.statusTurnWaitingForUserInput,
      ThreadStatusView.cancelling => l10n.threadStatusCancelling,
      ThreadStatusView.closing => l10n.agentDetailStatusClosing,
      ThreadStatusView.closed => l10n.threadStatusClosed,
      ThreadStatusView.closeFailed => l10n.threadStatusCloseFailed,
      ThreadStatusView.faulted => l10n.agentDetailStatusErrored,
    };
  }

  /// Maps a canonical tool status to its localized status-pill label.
  ///
  /// Unknown statuses are returned unchanged so extension or future values are
  /// never hidden behind a wrong translation.
  String toolStatusLabel(String status) {
    return switch (status.trim()) {
      'queued' => l10n.agentDetailStatusQueued,
      'running' ||
      'streaming' ||
      'approved' ||
      'started' => l10n.agentDetailStatusRunning,
      'awaitingApproval' => l10n.toolStatusAwaitingApproval,
      'succeeded' => l10n.agentDetailStatusCompleted,
      'failed' => l10n.toolStatusFailed,
      'denied' => l10n.toolStatusDenied,
      'cancelled' => l10n.toolStatusCancelled,
      'cancelling' => l10n.toolStatusCancelling,
      'interrupted' => l10n.agentDetailStatusInterrupted,
      'budgetLimited' => l10n.timelineReasoningBudgetLimited,
      _ => status,
    };
  }

  /// 主输入区被阻塞的类型化原因。
  ///
  /// 保存、模型与工作区阻塞由 canonical 事实判定；后端明确拒绝时用
  /// [StudioFailureReason] 的 typed 文案，缺失原因才退到中性说明，不把原始错误
  /// 文本当成原因分类。
  String composerBlockerLabel(ComposerBlocker blocker) {
    return switch (blocker) {
      ComposerStorageBlocker(readyToResume: true) =>
        l10n.conversationActivityResumeReady,
      ComposerStorageBlocker() => l10n.composerBlockedStorage,
      ComposerModelBlocker(accountDisabled: true) =>
        l10n.composerBlockedAccountDisabled,
      ComposerModelBlocker() => l10n.composerBlockedModel,
      ComposerRecoveryBlocker(:final issue) => recoveryIssueLabel(issue),
      ComposerFailureBlocker(:final reason, :final recoveryIssue) =>
        recoveryIssue == null
            ? composerFailureReasonLabel(reason)
            : recoveryIssueLabel(recoveryIssue),
    };
  }

  /// Localized GUI rendering of a typed Recovery issue. SDK diagnostics retain
  /// canonical IDs, owners, detail and action names independently of this text.
  String recoveryIssueLabel(StudioRecoveryIssue issue) {
    final owner = switch (issue.scope) {
      RecoveryIssueScope.application => l10n.recoveryOwnerApplication,
      RecoveryIssueScope.project =>
        issue.workspaceId == null
            ? l10n.recoveryUnknownOwner
            : l10n.recoveryOwnerProject(issue.workspaceId!),
      RecoveryIssueScope.thread =>
        issue.threadId == null
            ? l10n.recoveryUnknownOwner
            : l10n.recoveryOwnerThread(
                issue.threadId!,
                issue.workspaceId ?? l10n.recoveryUnknownOwner,
              ),
    };
    final impact = switch (issue.impact) {
      RecoveryIssueImpact.advisory => l10n.recoveryImpactAdvisory,
      RecoveryIssueImpact.executionBlocked =>
        l10n.recoveryImpactExecutionBlocked,
      RecoveryIssueImpact.accessBlocked => l10n.recoveryImpactAccessBlocked,
    };
    final actions = [
      for (final action in issue.availableActions)
        switch (action) {
          RecoveryIssueAction.retry => l10n.runtimeFatalRetry,
          RecoveryIssueAction.cleanupWorktree => l10n.settingsWorktreeCleanup,
        },
    ];
    return l10n.recoveryDiagnostic(
      issue.id,
      owner,
      impact,
      issue.detail,
      actions.isEmpty ? l10n.recoveryNoAvailableActions : actions.join(' · '),
    );
  }

  /// Localized display for a typed Client failure without rendering its SDK
  /// diagnostic message as user-facing UI text.
  String recoveryIssueFailureLabel(Object error) {
    final issue = recoveryIssueFromFailure(
      error is StudioFailure ? error : null,
    );
    if (issue == null) {
      return error.toString();
    }
    return recoveryIssueLabel(issue);
  }

  /// 后端 typed 失败原因的用户说明。
  String composerFailureReasonLabel(StudioFailureReason? reason) {
    return switch (reason) {
      StudioFailureReason.speechPaymentRequired => l10n.speechPaymentError,
      StudioFailureReason.childThreadRequiresParentScheduling =>
        l10n.composerFailureChildRequiresParentScheduling,
      StudioFailureReason.continuationUnavailable =>
        l10n.composerFailureContinuationUnavailable,
      StudioFailureReason.staleContinuation =>
        l10n.composerFailureStaleContinuation,
      StudioFailureReason.staleExecution => l10n.composerFailureStaleExecution,
      StudioFailureReason.executionInProgress =>
        l10n.composerFailureExecutionInProgress,
      StudioFailureReason.interactionNotHosted =>
        l10n.composerFailureInteractionNotHosted,
      StudioFailureReason.staleInteraction =>
        l10n.composerFailureStaleInteraction,
      StudioFailureReason.invalidDemand =>
        l10n.studioFailureCodeInvalidArgument,
      // A local content/collection revision expired, not the whole conversation.
      StudioFailureReason.staleContent ||
      StudioFailureReason.staleCurrentReference ||
      StudioFailureReason.staleReadScope ||
      StudioFailureReason.staleLspBinding =>
        l10n.studioFailureCodeStaleRevision,
      StudioFailureReason.conversationResyncRequired =>
        l10n.studioFailureConversationResyncRequired,
      StudioFailureReason.protocolVersionMismatch =>
        l10n.studioFailureCodeProtocol,
      // 归档会话只读：使用专用的继续/提交阻塞说明，不复用侧栏的归档标签。
      StudioFailureReason.threadArchived => l10n.composerBlockedArchived,
      null => l10n.composerBlockerUnknown,
    };
  }

  /// 继续点记录的已知中断原因；`null` 用中性说明，绝不回填「用户停止」。
  String composerContinuationReasonLabel(ContinuationReason? reason) {
    return switch (reason) {
      ContinuationReason.userStop => l10n.composerContinueReasonUserStop,
      ContinuationReason.hostShutdown =>
        l10n.composerContinueReasonHostShutdown,
      ContinuationReason.processInterrupted =>
        l10n.composerContinueReasonProcessInterrupted,
      ContinuationReason.stepLimit => l10n.composerContinueReasonStepLimit,
      ContinuationReason.executionFailed =>
        l10n.composerContinueReasonExecutionFailed,
      null => l10n.composerContinueReasonUnknown,
    };
  }

  /// Maps a canonical todo item status to its localized status-pill label.
  String todoStatusLabel(String status) {
    return switch (status.trim()) {
      'completed' => l10n.timelineTodoCompleted,
      'inProgress' => l10n.timelineTodoInProgress,
      'pending' => l10n.timelineTodoPending,
      _ => status,
    };
  }

  /// Maps a canonical account status to its localized display label.
  ///
  /// `ready` only describes configured credentials, not verified connectivity.
  /// `ready` and `missingCredential` are the only canonical statuses today;
  /// any other value is returned unchanged so unknown or future statuses are
  /// never mislabeled as a configuration state.
  String accountStatusLabel(String status) {
    return switch (status.trim()) {
      'ready' => l10n.settingsConfigured,
      'missingCredential' => l10n.settingsAccountMissingCredential,
      _ => status,
    };
  }

  /// Maps a canonical SSH connection state to its localized display label.
  String sshConnectionStateLabel(String state) {
    return switch (state.trim()) {
      'ready' => l10n.settingsSshReady,
      'disconnected' => l10n.settingsSshStateDisconnected,
      'connecting' => l10n.settingsSshStateConnecting,
      'waitingForInput' => l10n.settingsSshStateWaitingForInput,
      'closing' => l10n.settingsSshStateClosing,
      'failed' => l10n.settingsSshStateFailed,
      _ => state,
    };
  }

  /// Maps a canonical worktree lease state to its localized display label.
  String worktreeStateLabel(String state) {
    return switch (state.trim()) {
      'prepared' => l10n.settingsWorktreeStatePrepared,
      'active' => l10n.settingsWorktreeStateActive,
      'preserved' => l10n.settingsWorktreeStatePreserved,
      'cleanupRequested' => l10n.settingsWorktreeStateCleanupRequested,
      'cleaned' => l10n.settingsWorktreeStateCleaned,
      _ => state,
    };
  }
}

extension ConversationActivityKindX on ConversationActivityKind {
  IconData get icon => switch (this) {
    ConversationActivityKind.preparing => Icons.menu_book_outlined,
    ConversationActivityKind.compacting => Icons.compress_outlined,
    ConversationActivityKind.waitingApi => Icons.hourglass_empty,
    ConversationActivityKind.steering => Icons.sync,
    ConversationActivityKind.thinking => Icons.psychology_alt_outlined,
    ConversationActivityKind.responding => Icons.edit_note_outlined,
    ConversationActivityKind.planning => Icons.route_outlined,
    ConversationActivityKind.runningTool => Icons.build_outlined,
    ConversationActivityKind.waiting => Icons.hourglass_empty,
    ConversationActivityKind.idle => Icons.pause_circle_outline,
    ConversationActivityKind.awaitingApproval => Icons.verified_outlined,
    ConversationActivityKind.awaitingInput => Icons.help_outline,
    ConversationActivityKind.stopping => Icons.stop_circle_outlined,
    ConversationActivityKind.storageBlocked => Icons.error_outline,
  };

  /// 保存故障使用错误色，其余状态跟随中性/强调色。
  bool get isIssue => this == ConversationActivityKind.storageBlocked;
}

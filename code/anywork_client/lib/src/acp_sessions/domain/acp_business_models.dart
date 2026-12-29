import 'dart:convert' show utf8;

import '../../models/conversation_feed_models.dart' show WorkGroupToolCall;
import '../../models/interaction_models.dart' show UserQuestionView;
import '../../models/runtime_models.dart'
    show
        ActiveSkill,
        PlanRuntimeView,
        WorkflowRunView,
        WorkflowRuntimeGraphSnapshotView;

import '../../models/acp_models.dart' show AcpAuthMethodKindView;
import 'acp_content.dart';
import 'acp_session_payloads.dart';
import 'acp_updates.dart';
import 'acp_values.dart';

sealed class AcpOpenIntentView {
  const AcpOpenIntentView();
}

final class AcpNewIntentView extends AcpOpenIntentView {
  const AcpNewIntentView();
}

final class AcpLoadIntentView extends AcpOpenIntentView {
  const AcpLoadIntentView(this.sessionId);
  final AcpRemoteSessionId sessionId;
}

final class AcpResumeIntentView extends AcpOpenIntentView {
  const AcpResumeIntentView(this.sessionId);
  final AcpRemoteSessionId sessionId;
}

/// Reattaches an existing product member using Load, or Resume when Load is
/// unavailable. Never creates a remote session or replays a previous prompt.
final class AcpRecoverIntentView extends AcpOpenIntentView {
  const AcpRecoverIntentView(this.sessionId);
  final AcpRemoteSessionId sessionId;
}

final class OpenAcpSessionRequestView {
  const OpenAcpSessionRequestView({
    required this.accountId,
    required this.expectedConnectionRevision,
    required this.workspaceId,
    required this.intent,
    this.threadId,
  });
  final String accountId;
  final BigInt expectedConnectionRevision;
  final String workspaceId;
  final String? threadId;
  final AcpOpenIntentView intent;
}

/// Product membership and Studio materialization generation.
///
/// The three product IDs are independent, and [instance] is not an SDK run or
/// permission generation. Commands must carry the original target unchanged.
final class AcpSessionTargetView {
  const AcpSessionTargetView({
    required this.sessionId,
    required this.agentId,
    required this.threadId,
    required this.instance,
  });
  final String sessionId;
  final String agentId;
  final String threadId;
  final BigInt instance;
  @override
  bool operator ==(Object other) =>
      other is AcpSessionTargetView &&
      sessionId == other.sessionId &&
      agentId == other.agentId &&
      threadId == other.threadId &&
      instance == other.instance;
  @override
  int get hashCode => Object.hash(sessionId, agentId, threadId, instance);
}

/// Original SDK run qualification, independent of the product target instance.
final class AcpRunIdView {
  const AcpRunIdView({required this.instance, required this.sequence});
  final BigInt instance;
  final BigInt sequence;
  @override
  bool operator ==(Object other) =>
      other is AcpRunIdView &&
      instance == other.instance &&
      sequence == other.sequence;
  @override
  int get hashCode => Object.hash(instance, sequence);
}

/// Original SDK permission qualification, independent of the target instance.
final class AcpPermissionIdView {
  const AcpPermissionIdView({required this.instance, required this.sequence});
  final BigInt instance;
  final BigInt sequence;
  @override
  bool operator ==(Object other) =>
      other is AcpPermissionIdView &&
      instance == other.instance &&
      sequence == other.sequence;
  @override
  int get hashCode => Object.hash(instance, sequence);
}

enum AcpBusinessFailureKindView {
  busy,
  stale,
  notReady,
  closed,
  unsupported,
  unsupportedVersion,
  serverVersionMismatch,
  invalidOption,
  rpc,
  installRequired,
  installationInvalid,
  unsupportedPlatform,
  missingExecutable,
  invalidWorkingDirectory,
  invalidDefinition,
  io,
  cancelled,
  preparation,
  publication,
}

final class AcpBusinessAuthMethodView {
  const AcpBusinessAuthMethodView({
    required this.id,
    required this.name,
    required this.kind,
    this.description,
  });
  final String id;
  final String name;
  final AcpAuthMethodKindView kind;
  final String? description;
}

final class AcpBusinessFailureView implements Exception {
  AcpBusinessFailureView({
    required this.kind,
    required this.message,
    this.rpcCode,
    this.rpcData,
    Iterable<AcpBusinessAuthMethodView> authMethods = const [],
  }) : authMethods = List.unmodifiable(authMethods);
  final AcpBusinessFailureKindView kind;
  final int? rpcCode;
  final String message;
  final AcpJsonValue? rpcData;
  final List<AcpBusinessAuthMethodView> authMethods;
  @override
  String toString() =>
      'AcpBusinessFailureView(${kind.name}, rpcCode: $rpcCode)';
}

final class AcpCommandOutcomeUnknown implements Exception {
  const AcpCommandOutcomeUnknown({required this.command, required this.cause});
  final String command;
  final Object cause;
  @override
  String toString() =>
      'ACP $command outcome unknown; the command was not resent';
}

final class AcpObservationDisposed implements Exception {
  const AcpObservationDisposed();
  @override
  String toString() =>
      'ACP observation was released; the business operation may continue';
}

/// An official non-exhaustive payload variant unsupported by this SDK version.
///
/// Adapters must fail explicitly rather than dropping the value, coercing it to
/// a known variant, or inventing Native state. [typeName] identifies the variant.
final class AcpUnsupportedPayload implements Exception {
  const AcpUnsupportedPayload(this.typeName);
  final String typeName;
  @override
  String toString() => 'Unsupported ACP payload: $typeName';
}

sealed class AcpResultView<T> {
  const AcpResultView();
}

final class AcpSuccessView<T> extends AcpResultView<T> {
  const AcpSuccessView(this.value);
  final T value;
}

final class AcpFailureView<T> extends AcpResultView<T> {
  const AcpFailureView(this.error);
  final AcpBusinessFailureView error;
}

enum AcpObservationGapView { windowExceeded, disconnected, encoding }

typedef AcpTextPerformanceView = ({
  int estimatedOutputTokens,
  int responseMillis,
});

final class AcpUsageSnapshotView {
  const AcpUsageSnapshotView({
    required this.used,
    required this.size,
    required this.updatedAt,
  });

  final BigInt used;
  final BigInt size;
  final int updatedAt;

  @override
  bool operator ==(Object other) =>
      other is AcpUsageSnapshotView &&
      used == other.used &&
      size == other.size &&
      updatedAt == other.updatedAt;

  @override
  int get hashCode => Object.hash(used, size, updatedAt);
}

final class AcpCostSnapshotView {
  const AcpCostSnapshotView({
    required this.amount,
    required this.currency,
    required this.updatedAt,
  });

  final String amount;
  final String currency;
  final int updatedAt;

  @override
  bool operator ==(Object other) =>
      other is AcpCostSnapshotView &&
      amount == other.amount &&
      currency == other.currency &&
      updatedAt == other.updatedAt;

  @override
  int get hashCode => Object.hash(amount, currency, updatedAt);
}

final class AcpTextPerformanceSnapshotView {
  const AcpTextPerformanceSnapshotView({
    required this.estimatedOutputTokens,
    required this.responseMillis,
    required this.updatedAt,
  });

  final int estimatedOutputTokens;
  final int responseMillis;
  final int updatedAt;

  @override
  bool operator ==(Object other) =>
      other is AcpTextPerformanceSnapshotView &&
      estimatedOutputTokens == other.estimatedOutputTokens &&
      responseMillis == other.responseMillis &&
      updatedAt == other.updatedAt;

  @override
  int get hashCode =>
      Object.hash(estimatedOutputTokens, responseMillis, updatedAt);
}

final class AcpServerInfoView {
  const AcpServerInfoView({
    required this.name,
    required this.version,
    this.title,
  });

  final String name;
  final String version;
  final String? title;

  @override
  bool operator ==(Object other) =>
      other is AcpServerInfoView &&
      name == other.name &&
      version == other.version &&
      title == other.title;

  @override
  int get hashCode => Object.hash(name, version, title);
}

final class AcpConfigItemSnapshotView {
  const AcpConfigItemSnapshotView({
    required this.id,
    required this.name,
    this.category,
    required this.valueId,
    required this.valueLabel,
  });

  final String id;
  final String name;
  final String? category;
  final String valueId;
  final String valueLabel;

  @override
  bool operator ==(Object other) =>
      other is AcpConfigItemSnapshotView &&
      id == other.id &&
      name == other.name &&
      category == other.category &&
      valueId == other.valueId &&
      valueLabel == other.valueLabel;

  @override
  int get hashCode => Object.hash(id, name, category, valueId, valueLabel);
}

final class AcpSessionInfoSnapshotView {
  AcpSessionInfoSnapshotView({
    this.usage,
    this.cost,
    this.textPerformance,
    this.textPerformanceRun,
    this.lastStopReason,
    this.serverInfo,
    Iterable<AcpConfigItemSnapshotView> activeConfig = const [],
    this.completedTurns,
    required this.updatedAt,
  }) : activeConfig = List.unmodifiable(activeConfig);

  final AcpUsageSnapshotView? usage;
  final AcpCostSnapshotView? cost;
  final AcpTextPerformanceSnapshotView? textPerformance;
  final AcpRunIdView? textPerformanceRun;
  final String? lastStopReason;
  final AcpServerInfoView? serverInfo;
  final List<AcpConfigItemSnapshotView> activeConfig;
  final int? completedTurns;
  final int updatedAt;

  @override
  bool operator ==(Object other) {
    if (identical(this, other)) return true;
    if (other is! AcpSessionInfoSnapshotView) return false;
    if (usage != other.usage ||
        cost != other.cost ||
        textPerformance != other.textPerformance ||
        textPerformanceRun != other.textPerformanceRun ||
        lastStopReason != other.lastStopReason ||
        serverInfo != other.serverInfo ||
        completedTurns != other.completedTurns ||
        updatedAt != other.updatedAt ||
        activeConfig.length != other.activeConfig.length) {
      return false;
    }
    for (var i = 0; i < activeConfig.length; i++) {
      if (activeConfig[i] != other.activeConfig[i]) return false;
    }
    return true;
  }

  @override
  int get hashCode => Object.hash(
    usage,
    cost,
    textPerformance,
    textPerformanceRun,
    lastStopReason,
    serverInfo,
    Object.hashAll(activeConfig),
    completedTurns,
    updatedAt,
  );
}

enum AcpLocalStopView { user, replacement, closing }

final class AcpCompletedRunView {
  AcpCompletedRunView({
    required this.run,
    required this.completionSequence,
    this.localStop,
    required this.result,
    required this.summary,
    required this.truncated,
    this.textPerformance,
  }) {
    if (utf8.encode(summary).length > 16 * 1024) {
      throw ArgumentError('ACP completion summary exceeds the 16 KiB boundary');
    }
  }
  final AcpRunIdView run;
  final BigInt completionSequence;
  final AcpLocalStopView? localStop;
  final AcpResultView<AcpPromptResponseView> result;
  final String summary;
  final bool truncated;
  final AcpTextPerformanceView? textPerformance;
}

sealed class AcpSessionEventView {
  const AcpSessionEventView();
}

final class AcpAgentCapabilitiesView {
  const AcpAgentCapabilitiesView({
    required this.image,
    required this.audio,
    required this.embeddedContext,
    required this.loadSession,
    required this.listSessions,
    required this.resumeSession,
  });

  final bool image;
  final bool audio;
  final bool embeddedContext;
  final bool loadSession;
  final bool listSessions;
  final bool resumeSession;
}

final class AcpInitializedEventView extends AcpSessionEventView {
  const AcpInitializedEventView(this.capabilities, {this.serverInfo});
  final AcpAgentCapabilitiesView capabilities;
  final AcpServerInfoView? serverInfo;
}

final class AcpUpdateEventView extends AcpSessionEventView {
  const AcpUpdateEventView(
    this.update, {
    this.textPerformance,
    this.textPerformanceRun,
  });
  final AcpTextPerformanceView? textPerformance;
  final AcpRunIdView? textPerformanceRun;
  final AcpSessionNotificationView update;
}

enum AcpEntryKindView { user, text, thought }

sealed class AcpEntryChangeView {
  const AcpEntryChangeView({required this.index});

  final int index;
}

final class AcpFinalTextEntryChangeView extends AcpEntryChangeView {
  const AcpFinalTextEntryChangeView({
    required super.index,
    required this.part,
    required this.completedAt,
  });
  final int part;
  final DateTime completedAt;
}

final class AcpMessageEntryChangeView extends AcpEntryChangeView {
  AcpMessageEntryChangeView({
    required super.index,
    required this.part,
    required this.kind,
    required Iterable<AcpContentChunkView> chunks,
    this.operationId,
  }) : chunks = List.unmodifiable(chunks);

  final int part;
  final AcpEntryKindView kind;
  final List<AcpContentChunkView> chunks;

  /// Identity of the local Composer command that created this user entry.
  final String? operationId;
}

final class AcpToolEntryChangeView extends AcpEntryChangeView {
  const AcpToolEntryChangeView({required super.index, required this.call});

  final AcpToolCallView call;
}

final class AcpOtherEntryChangeView extends AcpEntryChangeView {
  const AcpOtherEntryChangeView({required super.index, required this.update});

  final AcpSessionUpdateView update;
}

/// Ordered changes to display entries owned by the original session.
final class AcpEntryPageEventView extends AcpSessionEventView {
  AcpEntryPageEventView(Iterable<AcpEntryChangeView> changes)
    : changes = List.unmodifiable(changes);

  final List<AcpEntryChangeView> changes;
}

final class AcpTextPerformanceEventView extends AcpSessionEventView {
  const AcpTextPerformanceEventView({
    required this.performance,
    required this.run,
  });

  final AcpTextPerformanceView performance;
  final AcpRunIdView run;
}

final class AcpReadyEventView extends AcpSessionEventView {
  const AcpReadyEventView(this.response);
  final AcpNewSessionResponseView response;
}

final class AcpFailedEventView extends AcpSessionEventView {
  const AcpFailedEventView(this.error);
  final AcpBusinessFailureView error;
}

final class AcpPermissionEventView extends AcpSessionEventView {
  const AcpPermissionEventView({
    required this.id,
    required this.request,
    this.canRememberForSession = false,
  });
  final AcpPermissionIdView id;
  final AcpPermissionRequestView request;
  final bool canRememberForSession;
}

final class AcpConfiguredEventView extends AcpSessionEventView {
  const AcpConfiguredEventView(this.response);
  final AcpConfiguredResponseView response;
}

final class AcpModeSetEventView extends AcpSessionEventView {
  const AcpModeSetEventView(this.modeId);
  final AcpModeId modeId;
}

final class AcpWorkflowStateView {
  const AcpWorkflowStateView({
    this.modeId,
    this.modeDisplayName,
    this.run,
    this.graph,
    this.plan,
    this.pendingInteraction,
  });

  final String? modeId;
  final String? modeDisplayName;
  final WorkflowRunView? run;
  final WorkflowRuntimeGraphSnapshotView? graph;
  final PlanRuntimeView? plan;
  final AcpPendingInteractionView? pendingInteraction;
}

sealed class AcpPendingInteractionView {
  const AcpPendingInteractionView(this.id);

  final String id;
}

final class AcpPendingQuestionView extends AcpPendingInteractionView {
  AcpPendingQuestionView(super.id, Iterable<UserQuestionView> questions)
    : questions = List.unmodifiable(questions);

  final List<UserQuestionView> questions;
}

final class AcpPendingPlanConfirmationView extends AcpPendingInteractionView {
  const AcpPendingPlanConfirmationView(super.id);
}

/// Admission of a host prompt in this observation's original SDK session.
final class AcpRunStoppingEventView extends AcpSessionEventView {
  const AcpRunStoppingEventView(this.run, this.stopping);
  final AcpRunIdView run;
  final bool stopping;
}

final class AcpHostPromptStartedEventView extends AcpSessionEventView {
  const AcpHostPromptStartedEventView(this.run);
  final AcpRunIdView run;
}

final class AcpCompletedEventView extends AcpSessionEventView {
  const AcpCompletedEventView(this.completed);
  final AcpCompletedRunView completed;
}

enum AcpSessionActivityKind {
  idle,
  running,
  waitingInteraction,
  parked,
  stopping,
  completed,
  cancelled,
  failed,
}

/// Resident logical work, not the history or lifecycle of individual prompts.
typedef AcpSessionActivityView = ({
  AcpSessionActivityKind kind,
  AcpRunIdView? promptRun,
  AcpRunIdView? parkedRun,
  String? detail,
});

const acpIdleActivity = (
  kind: AcpSessionActivityKind.idle,
  promptRun: null,
  parkedRun: null,
  detail: null,
);

extension AcpSessionActivityActions on AcpSessionActivityView {
  AcpRunIdView? get stoppableRun =>
      kind == AcpSessionActivityKind.stopping ? null : promptRun ?? parkedRun;
}

final class AcpActivityUpdatedEventView extends AcpSessionEventView {
  const AcpActivityUpdatedEventView(this.activity);
  final AcpSessionActivityView activity;
}

final class AcpWorkflowStateUpdatedEventView extends AcpSessionEventView {
  const AcpWorkflowStateUpdatedEventView(this.state);
  final AcpWorkflowStateView state;
}

final class AcpHostToolCallView {
  const AcpHostToolCallView({
    required this.member,
    this.taskId,
    this.parentCallId,
    this.displayId,
    this.historical = false,
  });

  final WorkGroupToolCall member;
  final String? taskId;
  final String? parentCallId;
  final String? displayId;
  final bool historical;
}

final class AcpHostToolsUpdatedEventView extends AcpSessionEventView {
  AcpHostToolsUpdatedEventView(Iterable<AcpHostToolCallView> calls)
    : calls = List.unmodifiable(calls);

  final List<AcpHostToolCallView> calls;
}

final class AcpActiveSkillsUpdatedEventView extends AcpSessionEventView {
  AcpActiveSkillsUpdatedEventView(Iterable<ActiveSkill> activeSkills)
    : activeSkills = List.unmodifiable(activeSkills);

  final List<ActiveSkill> activeSkills;
}

final class AcpGapEventView extends AcpSessionEventView {
  const AcpGapEventView(this.gap);
  final AcpObservationGapView gap;
}

sealed class AcpSessionFrameView {
  const AcpSessionFrameView();
}

final class AcpAcceptedFrameView extends AcpSessionFrameView {
  const AcpAcceptedFrameView({
    required this.target,
    required this.hasObservation,
    this.activity = acpIdleActivity,
    this.historyIncomplete = false,
    this.activeRun,
    this.stoppingRun,
    this.infoSnapshot,
    this.workflowState,
    this.activeSkills = const [],
  });
  final AcpSessionTargetView target;
  final bool hasObservation;
  final AcpSessionActivityView activity;
  final bool historyIncomplete;
  final AcpRunIdView? activeRun;
  final AcpRunIdView? stoppingRun;
  final AcpSessionInfoSnapshotView? infoSnapshot;
  final AcpWorkflowStateView? workflowState;
  final List<ActiveSkill> activeSkills;
}

final class AcpSettledFrameView extends AcpSessionFrameView {
  const AcpSettledFrameView(this.result);
  final AcpResultView<void> result;
}

final class AcpEventFrameView extends AcpSessionFrameView {
  const AcpEventFrameView(this.event);
  final AcpSessionEventView event;
}

final class AcpBusinessSnapshotView {
  AcpBusinessSnapshotView({
    required this.target,
    this.activity = acpIdleActivity,
    required this.ready,
    required this.closing,
    required this.configPending,
    this.acpSessionId,
    Iterable<AcpSessionConfigOptionView>? configOptions,
    this.modes,
    this.activeRun,
    this.stoppingRun,
    this.lastCompleted,
    this.observationGap,
    this.infoSnapshot,
    this.workflowState,
    Iterable<ActiveSkill> activeSkills = const [],
    Iterable<AcpBusinessAuthMethodView> authMethods = const [],
  }) : configOptions = configOptions == null
           ? null
           : List.unmodifiable(configOptions),
       authMethods = List.unmodifiable(authMethods),
       activeSkills = List.unmodifiable(activeSkills);
  final AcpSessionTargetView target;
  final AcpSessionActivityView activity;
  final AcpRemoteSessionId? acpSessionId;
  final bool ready;
  final bool closing;
  final bool configPending;
  final List<AcpSessionConfigOptionView>? configOptions;
  final AcpSessionModeStateView? modes;
  final AcpRunIdView? activeRun;
  final AcpRunIdView? stoppingRun;
  final AcpCompletedRunView? lastCompleted;
  final AcpObservationGapView? observationGap;
  final AcpSessionInfoSnapshotView? infoSnapshot;
  final AcpWorkflowStateView? workflowState;
  final List<ActiveSkill> activeSkills;
  final List<AcpBusinessAuthMethodView> authMethods;
}

final class AcpMemberCloseFailureView {
  const AcpMemberCloseFailureView({
    required this.threadId,
    required this.message,
  });
  final String threadId;
  final String message;
}

final class AcpBusinessCloseView {
  AcpBusinessCloseView({
    required this.localComplete,
    required this.sdkFinished,
    required this.cleanupTimedOut,
    required this.unfinishedControls,
    this.remoteCloseError,
    this.sdkError,
    this.driverError,
    this.unfinishedPrompt,
    this.lastCompleted,
    Iterable<AcpMemberCloseFailureView> ownerFailures = const [],
  }) : ownerFailures = List.unmodifiable(ownerFailures);
  final bool localComplete;
  final bool sdkFinished;
  final bool cleanupTimedOut;
  final AcpBusinessFailureView? remoteCloseError;
  final AcpBusinessFailureView? sdkError;
  final String? driverError;
  final AcpRunIdView? unfinishedPrompt;
  final bool unfinishedControls;
  final AcpCompletedRunView? lastCompleted;
  final List<AcpMemberCloseFailureView> ownerFailures;
}

final class AcpPromptRequestView {
  AcpPromptRequestView({
    required this.target,
    required Iterable<AcpContentBlockView> content,
  }) : content = List.unmodifiable(content);
  final AcpSessionTargetView target;
  final List<AcpContentBlockView> content;
}

final class AcpReplaceRequestView {
  AcpReplaceRequestView({
    required this.target,
    required this.run,
    required Iterable<AcpContentBlockView> content,
  }) : content = List.unmodifiable(content);
  final AcpSessionTargetView target;
  final AcpRunIdView run;
  final List<AcpContentBlockView> content;
}

final class AcpInterruptRequestView {
  const AcpInterruptRequestView({required this.target, required this.run});
  final AcpSessionTargetView target;
  final AcpRunIdView run;
}

final class AcpConfigureRequestView {
  const AcpConfigureRequestView({
    required this.target,
    required this.configId,
    required this.value,
  });
  final AcpSessionTargetView target;
  final AcpConfigId configId;
  final AcpSessionConfigValueView value;
}

final class AcpSetModeRequestView {
  const AcpSetModeRequestView({required this.target, required this.modeId});
  final AcpSessionTargetView target;
  final AcpModeId modeId;
}

final class AcpSetThreadModeRequestView {
  const AcpSetThreadModeRequestView({
    required this.target,
    required this.modeId,
  });
  final AcpSessionTargetView target;
  final String modeId;
}

final class AcpPermissionAnswerRequestView {
  const AcpPermissionAnswerRequestView({
    required this.target,
    required this.permissionId,
    this.optionId,
    this.rememberForSession = false,
  });
  final AcpSessionTargetView target;
  final AcpPermissionIdView permissionId;
  final AcpPermissionOptionId? optionId;
  final bool rememberForSession;
}

sealed class AcpHostInteractionAnswerView {
  const AcpHostInteractionAnswerView();
}

final class AcpHostQuestionAnswerView extends AcpHostInteractionAnswerView {
  AcpHostQuestionAnswerView(Map<String, List<String>> answers)
    : answers = Map.unmodifiable({
        for (final entry in answers.entries)
          entry.key: List<String>.unmodifiable(entry.value),
      });

  final Map<String, List<String>> answers;
}

final class AcpHostApprovePlanView extends AcpHostInteractionAnswerView {
  const AcpHostApprovePlanView();
}

final class AcpHostRevisePlanView extends AcpHostInteractionAnswerView {
  const AcpHostRevisePlanView(this.feedback);

  final String feedback;
}

final class AcpHostCancelInteractionView extends AcpHostInteractionAnswerView {
  const AcpHostCancelInteractionView();
}

final class AcpHostInteractionAnswerRequestView {
  const AcpHostInteractionAnswerRequestView({
    required this.target,
    required this.interactionId,
    required this.answer,
  });

  final AcpSessionTargetView target;
  final String interactionId;
  final AcpHostInteractionAnswerView answer;
}

final class AcpListRequestView {
  const AcpListRequestView({required this.target, required this.request});
  final AcpSessionTargetView target;
  final AcpListSessionsRequestView request;
}

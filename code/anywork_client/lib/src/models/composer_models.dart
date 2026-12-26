import 'dart:math';

import 'attachment_models.dart';
import 'session_reference_models.dart';
import 'delegation_models.dart';
import 'collection_equality.dart';
import 'thread_directory_models.dart';
import 'settings_models.dart';
import 'studio_enums.dart';
import 'thread_preparation_models.dart';

class SubmitPromptReceipt {
  const SubmitPromptReceipt({
    required this.threadId,
    required this.inputId,
    required this.cursor,
  });

  final String threadId;
  final String inputId;
  final int cursor;
}

class StartNewThreadResult {
  const StartNewThreadResult({required this.thread, required this.receipt});

  final StudioThread thread;
  final SubmitPromptReceipt receipt;
}

class ArchiveThreadResult {
  const ArchiveThreadResult({
    required this.archivedRootId,
    required this.removedThreadIds,
    this.nextRoot,
  });

  final String archivedRootId;
  final List<String> removedThreadIds;
  final SessionDirectoryRow? nextRoot;
}

class DeleteThreadResult {
  DeleteThreadResult({
    required this.deletedRootId,
    required Iterable<String> deletedThreadIds,
    this.nextRoot,
  }) : deletedThreadIds = List.unmodifiable(deletedThreadIds);

  final String deletedRootId;
  final List<String> deletedThreadIds;
  final SessionDirectoryRow? nextRoot;
}

// An identity belongs to one immutable submission; unchanged failed drafts reuse it.
String newPromptInputId() {
  final random = Random.secure();
  return 'input-${List.generate(16, (_) => random.nextInt(256).toRadixString(16).padLeft(2, '0')).join()}';
}

sealed class ComposerThreadState {
  const ComposerThreadState();
  const factory ComposerThreadState.idle({
    String draft,
    List<AttachmentRef> attachments,
    List<SessionReference> sessionReferences,
    int submissionRevision,
    int attachmentGeneration,
  }) = IdleComposerThreadState;
  const factory ComposerThreadState.failure({
    required Object error,
    String draft,
    List<AttachmentRef> attachments,
    List<SessionReference> sessionReferences,
    int submissionRevision,
    int attachmentGeneration,
    String? inputId,
  }) = FailedComposerThreadState;

  String get draft;
  List<AttachmentRef> get attachments;
  List<SessionReference> get sessionReferences;
  int get submissionRevision;
  int get attachmentGeneration;
  String? get inputId => switch (this) {
    SubmittingComposerThreadState(:final inputId) => inputId,
    FailedComposerThreadState(:final inputId) => inputId,
    IdleComposerThreadState() => null,
  };
  Object? get failure => switch (this) {
    FailedComposerThreadState(:final failure) => failure,
    IdleComposerThreadState() || SubmittingComposerThreadState() => null,
  };
  String? get error => failure?.toString();
  bool get isSubmissionPending => this is SubmittingComposerThreadState;

  ComposerThreadState updateDraft(String value) {
    if (value == draft) return this;
    if (this case SubmittingComposerThreadState(:final inputId)) {
      return SubmittingComposerThreadState(
        draft: value,
        attachments: attachments,
        sessionReferences: sessionReferences,
        submissionRevision: submissionRevision,
        attachmentGeneration: attachmentGeneration,
        inputId: inputId,
      );
    }
    return IdleComposerThreadState(
      draft: value,
      attachments: attachments,
      sessionReferences: sessionReferences,
      submissionRevision: submissionRevision,
      attachmentGeneration: attachmentGeneration,
    );
  }

  ComposerThreadState updateAttachments(List<AttachmentRef> value) {
    if (this case SubmittingComposerThreadState(:final inputId)) {
      return SubmittingComposerThreadState(
        draft: draft,
        attachments: List.unmodifiable(value),
        sessionReferences: sessionReferences,
        submissionRevision: submissionRevision,
        attachmentGeneration: attachmentGeneration + 1,
        inputId: inputId,
      );
    }
    return IdleComposerThreadState(
      draft: draft,
      attachments: List.unmodifiable(value),
      sessionReferences: sessionReferences,
      submissionRevision: submissionRevision,
      attachmentGeneration: attachmentGeneration + 1,
    );
  }

  ComposerThreadState updateSessionReferences(List<SessionReference> value) {
    final references = normalizeSessionReferences(value);
    if (listEquals(references, sessionReferences)) return this;
    if (this case SubmittingComposerThreadState(:final inputId)) {
      return SubmittingComposerThreadState(
        draft: draft,
        attachments: attachments,
        sessionReferences: references,
        submissionRevision: submissionRevision,
        attachmentGeneration: attachmentGeneration,
        inputId: inputId,
      );
    }
    return IdleComposerThreadState(
      draft: draft,
      attachments: attachments,
      sessionReferences: references,
      submissionRevision: submissionRevision,
      attachmentGeneration: attachmentGeneration,
    );
  }

  /// Remove only this reference; an in-flight submission keeps its frozen copy.
  ComposerThreadState removeAttachment(String draftId) {
    if (!attachments.any((attachment) => attachment.id == draftId)) {
      return this;
    }
    final next = <AttachmentRef>[
      for (final attachment in attachments)
        if (attachment.id != draftId) attachment,
    ];
    if (this case SubmittingComposerThreadState()) {
      return SubmittingComposerThreadState(
        draft: draft,
        attachments: List.unmodifiable(next),
        sessionReferences: sessionReferences,
        submissionRevision: submissionRevision,
        attachmentGeneration: attachmentGeneration + 1,
        inputId: inputId!,
      );
    }
    return updateAttachments(next);
  }

  @override
  bool operator ==(Object other) {
    return identical(this, other) ||
        other is ComposerThreadState &&
            runtimeType == other.runtimeType &&
            draft == other.draft &&
            listEquals(attachments, other.attachments) &&
            listEquals(sessionReferences, other.sessionReferences) &&
            submissionRevision == other.submissionRevision &&
            attachmentGeneration == other.attachmentGeneration &&
            inputId == other.inputId &&
            failure == other.failure;
  }

  @override
  int get hashCode => Object.hash(
    runtimeType,
    draft,
    Object.hashAll(attachments),
    Object.hashAll(sessionReferences),
    submissionRevision,
    attachmentGeneration,
    inputId,
    failure,
  );

  ComposerThreadState reportFailure(Object error) {
    if (isSubmissionPending) return this;
    return FailedComposerThreadState(
      draft: draft,
      attachments: attachments,
      sessionReferences: sessionReferences,
      error: error,
      submissionRevision: submissionRevision,
      attachmentGeneration: attachmentGeneration,
      inputId: inputId,
    );
  }

  ComposerThreadState beginSubmission() {
    if (isSubmissionPending ||
        (draft.trim().isEmpty &&
            attachments.isEmpty &&
            sessionReferences.isEmpty)) {
      return this;
    }
    return _startSubmission();
  }

  ComposerThreadState beginCommandSubmission() =>
      isSubmissionPending ? this : _startSubmission();
  ComposerThreadState _startSubmission() => SubmittingComposerThreadState(
    draft: draft,
    attachments: attachments,
    sessionReferences: sessionReferences,
    submissionRevision: submissionRevision + 1,
    attachmentGeneration: attachmentGeneration,
    inputId: inputId ?? newPromptInputId(),
  );

  ComposerThreadState accept(
    SubmitPromptReceipt receipt, {
    required int submissionRevision,
    required String inputId,
  }) {
    if (!_matchesSubmittingRevision(submissionRevision) ||
        receipt.inputId != inputId) {
      return this;
    }
    return IdleComposerThreadState(
      submissionRevision: this.submissionRevision,
      attachmentGeneration: attachmentGeneration,
    );
  }

  ComposerThreadState fail(Object error, {required int submissionRevision}) {
    if (!_matchesSubmittingRevision(submissionRevision)) return this;
    return FailedComposerThreadState(
      draft: draft,
      attachments: attachments,
      sessionReferences: sessionReferences,
      error: error,
      submissionRevision: this.submissionRevision,
      attachmentGeneration: attachmentGeneration,
      inputId: inputId,
    );
  }

  bool _matchesSubmittingRevision(int revision) =>
      this is SubmittingComposerThreadState && submissionRevision == revision;
}

final class IdleComposerThreadState extends ComposerThreadState {
  const IdleComposerThreadState({
    this.draft = '',
    this.attachments = const [],
    this.sessionReferences = const [],
    this.submissionRevision = 0,
    this.attachmentGeneration = 0,
  });
  @override
  final String draft;
  @override
  final List<AttachmentRef> attachments;
  @override
  final List<SessionReference> sessionReferences;
  @override
  final int submissionRevision;
  @override
  final int attachmentGeneration;
}

final class SubmittingComposerThreadState extends ComposerThreadState {
  const SubmittingComposerThreadState({
    required this.draft,
    required this.attachments,
    this.sessionReferences = const [],
    required this.submissionRevision,
    required this.attachmentGeneration,
    required this.inputId,
  });
  @override
  final String draft;
  @override
  final List<AttachmentRef> attachments;
  @override
  final List<SessionReference> sessionReferences;
  @override
  final int submissionRevision;
  @override
  final int attachmentGeneration;
  @override
  final String inputId;
}

final class FailedComposerThreadState extends ComposerThreadState {
  const FailedComposerThreadState({
    required Object error,
    this.draft = '',
    this.attachments = const [],
    this.sessionReferences = const [],
    this.submissionRevision = 0,
    this.attachmentGeneration = 0,
    this.inputId,
  }) : failure = error;
  @override
  final Object failure;
  @override
  String get error => failure.toString();
  @override
  final String draft;
  @override
  final List<AttachmentRef> attachments;
  @override
  final List<SessionReference> sessionReferences;
  @override
  final int submissionRevision;
  @override
  final int attachmentGeneration;
  @override
  final String? inputId;
}

/// 起始页草稿。相等性按值比较，供 ViewProvider 过滤通知。
class StartSessionDraft {
  const StartSessionDraft({
    this.project = const StartSessionProjectDraft(),
    this.modelIntents = const {},
    this.effortIntents = const {},
    this.serviceTierIntents = const {},
    this.preparations = const {},
    this.submitting = false,
    this.frozen = false,
    this.revision = 0,
  });

  final StartSessionProjectDraft project;
  final Map<String, StartSessionModelIntent> modelIntents;
  final Map<String, String> effortIntents;
  final Map<String, String> serviceTierIntents;
  final Map<String, NewThreadPreparation> preparations;
  final bool submitting;
  final bool frozen;
  bool get locked => submitting || frozen;
  final int revision;

  StartSessionProjectDraft forProject(String? workspaceId) =>
      workspaceId == null ? const StartSessionProjectDraft() : project;

  /// `worktree` 会话的起始分支或引用；null 使用仓库当前 `HEAD`。
  String? get worktreeBaseRef => project.worktreeBaseRef;

  StartSessionModelIntent? modelIntentFor(ThreadModeId mode) =>
      modelIntents[mode.id];

  String? effortIntentFor(ThreadModeId mode) {
    final effort = effortIntents[mode.id];
    if (effort == null || effort.isEmpty) return null;
    return effort;
  }

  StartSessionDraft copyWith({
    StartSessionProjectDraft? project,
    Map<String, StartSessionModelIntent>? modelIntents,
    Map<String, String>? effortIntents,
    Map<String, String>? serviceTierIntents,
    Map<String, NewThreadPreparation>? preparations,
    bool? submitting,
    bool? frozen,
    int? revision,
  }) {
    return StartSessionDraft(
      project: project ?? this.project,
      modelIntents: modelIntents ?? this.modelIntents,
      effortIntents: effortIntents ?? this.effortIntents,
      serviceTierIntents: serviceTierIntents ?? this.serviceTierIntents,
      preparations: preparations ?? this.preparations,
      submitting: submitting ?? this.submitting,
      frozen: frozen ?? this.frozen,
      revision: revision ?? this.revision,
    );
  }

  @override
  bool operator ==(Object other) =>
      identical(this, other) ||
      other is StartSessionDraft &&
          submitting == other.submitting &&
          frozen == other.frozen &&
          revision == other.revision &&
          project == other.project &&
          _mapEquals(modelIntents, other.modelIntents) &&
          _mapEquals(effortIntents, other.effortIntents) &&
          _mapEquals(serviceTierIntents, other.serviceTierIntents) &&
          _mapEquals(preparations, other.preparations);

  @override
  int get hashCode => Object.hash(
    submitting,
    frozen,
    revision,
    project,
    _mapHash(modelIntents),
    _mapHash(effortIntents),
    _mapHash(serviceTierIntents),
    _mapHash(preparations),
  );
}

class StartSessionProjectDraft {
  const StartSessionProjectDraft({
    this.text = '',
    this.sessionReferences = const [],
    this.mode = ThreadModeId.auto,
    this.workspaceMode = ThreadWorkspaceMode.local,
    this.worktreeBaseRef,
    this.delegationModeOverride,
    this.delegationPreferenceOverride,
    this.acpAccountId,
  });

  final String text;
  final List<SessionReference> sessionReferences;
  final ThreadModeId mode;
  final ThreadWorkspaceMode workspaceMode;

  /// `worktree` 会话的起始分支或引用；null 使用仓库当前 `HEAD`。
  final String? worktreeBaseRef;
  final DelegationMode? delegationModeOverride;
  final DelegationPreference? delegationPreferenceOverride;
  final String? acpAccountId;

  DelegationSettingsView resolveDelegation(DelegationSettingsView defaults) =>
      DelegationSettingsView(
        mode: delegationModeOverride ?? defaults.mode,
        preference: delegationPreferenceOverride ?? defaults.preference,
      );

  StartSessionProjectDraft copyWith({
    String? text,
    List<SessionReference>? sessionReferences,
    ThreadModeId? mode,
    ThreadWorkspaceMode? workspaceMode,
    Object? worktreeBaseRef = _delegationUnchanged,
    Object? delegationModeOverride = _delegationUnchanged,
    Object? delegationPreferenceOverride = _delegationUnchanged,
    Object? acpAccountId = _delegationUnchanged,
  }) {
    return StartSessionProjectDraft(
      text: text ?? this.text,
      sessionReferences: sessionReferences == null
          ? this.sessionReferences
          : normalizeSessionReferences(sessionReferences),
      mode: mode ?? this.mode,
      workspaceMode: workspaceMode ?? this.workspaceMode,
      worktreeBaseRef: identical(worktreeBaseRef, _delegationUnchanged)
          ? this.worktreeBaseRef
          : worktreeBaseRef as String?,
      acpAccountId: identical(acpAccountId, _delegationUnchanged)
          ? this.acpAccountId
          : acpAccountId as String?,
      delegationModeOverride:
          identical(delegationModeOverride, _delegationUnchanged)
          ? this.delegationModeOverride
          : delegationModeOverride as DelegationMode?,
      delegationPreferenceOverride:
          identical(delegationPreferenceOverride, _delegationUnchanged)
          ? this.delegationPreferenceOverride
          : delegationPreferenceOverride as DelegationPreference?,
    );
  }

  @override
  bool operator ==(Object other) =>
      identical(this, other) ||
      other is StartSessionProjectDraft &&
          text == other.text &&
          listEquals(sessionReferences, other.sessionReferences) &&
          mode == other.mode &&
          acpAccountId == other.acpAccountId &&
          delegationModeOverride == other.delegationModeOverride &&
          delegationPreferenceOverride == other.delegationPreferenceOverride &&
          workspaceMode == other.workspaceMode &&
          worktreeBaseRef == other.worktreeBaseRef;

  @override
  int get hashCode => Object.hash(
    text,
    Object.hashAll(sessionReferences),
    mode,
    workspaceMode,
    worktreeBaseRef,
    acpAccountId,
    delegationModeOverride,
    delegationPreferenceOverride,
  );
}

const _delegationUnchanged = Object();

class StartSessionModelIntent {
  const StartSessionModelIntent({
    required this.accountId,
    required this.modelId,
  });

  final String accountId;
  final String modelId;

  @override
  bool operator ==(Object other) =>
      identical(this, other) ||
      other is StartSessionModelIntent &&
          accountId == other.accountId &&
          modelId == other.modelId;

  @override
  int get hashCode => Object.hash(accountId, modelId);
}

/// 显示规则：显式 intent 优先，否则使用命令 lane 已组合的 `pending.target ?? canonical`。
ModeModelRouteView? overlayStartSessionRoute({
  required ThreadModeId mode,
  required ModeModelRouteView? laneRoute,
  StartSessionModelIntent? modelIntent,
  String? effortIntent,
}) {
  final explicitEffort = effortIntent != null && effortIntent.isNotEmpty
      ? effortIntent
      : null;
  if (modelIntent == null && explicitEffort == null) return laneRoute;
  final accountId = modelIntent?.accountId ?? laneRoute?.accountId;
  final modelId = modelIntent?.modelId ?? laneRoute?.modelId;
  if (accountId == null ||
      modelId == null ||
      accountId.isEmpty ||
      modelId.isEmpty) {
    return laneRoute;
  }
  return ModeModelRouteView(
    modeId: mode,
    accountId: accountId,
    modelId: modelId,
    effort:
        explicitEffort ??
        (laneRoute != null &&
                laneRoute.accountId == accountId &&
                laneRoute.modelId == modelId
            ? laneRoute.effort
            : ''),
  );
}

bool _mapEquals<K, V>(Map<K, V> left, Map<K, V> right) {
  if (identical(left, right)) return true;
  if (left.length != right.length) return false;
  for (final entry in left.entries) {
    if (right[entry.key] != entry.value) return false;
  }
  return true;
}

int _mapHash<K, V>(Map<K, V> values) => Object.hashAll(
  (values.entries.toList()..sort(
        (left, right) => left.key.toString().compareTo(right.key.toString()),
      ))
      .map((entry) => Object.hash(entry.key, entry.value)),
);

final class AttachmentReferenceBoard {
  const AttachmentReferenceBoard({
    this.sessionDraft = const ComposerThreadState.idle(),
  });
  final ComposerThreadState sessionDraft;

  ComposerThreadState newThread(String workspaceId) => sessionDraft;

  @override
  bool operator ==(Object other) =>
      identical(this, other) ||
      other is AttachmentReferenceBoard && sessionDraft == other.sessionDraft;

  @override
  int get hashCode => sessionDraft.hashCode;
}

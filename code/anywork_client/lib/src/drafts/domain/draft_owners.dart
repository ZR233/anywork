import 'dart:typed_data';

import '../../../models.dart';
import '../../contracts/stamps.dart';
import '../../observation/latest_value.dart';
import '../../../acp_sessions.dart';
import 'session_draft_transport.dart';

abstract interface class ComposerDraftOwner {
  ComposerThreadState get state;
  ValueObservation<ComposerThreadState> get source;
  ValueObservation<List<ComposerSubmission>> get submissions;
  String get threadId;
  DraftStamp get stamp;
  void updateDraft(String value);
  void updateSessionReferences(List<SessionReference> references);
  void reportFailure(Object error);
  Future<void> addLocalAttachments(List<String> paths);
  Future<void> addAttachmentSources(List<AttachmentSource> sources);
  Future<void> addRemoteAttachment(String url);
  Future<void> addClipboardImage(Uint8List pngBytes);
  Future<void> removeAttachment(String draftId);
  Future<void> submit();
  Future<void> cancelSubmission();
  Future<void> retrySubmission(String inputId);
  Future<void> removeSubmission(String inputId);
  void markInputsPresented(Iterable<String> inputIds);
  Future<void> discard();
  Future<void> close();
}

abstract interface class StartSessionDraftOwner {
  StartSessionDraft get state;
  ValueObservation<StartSessionDraft> get source;
  ValueObservation<Map<String, List<ComposerSubmission>>> get submissions;
  void updateDraft(String workspaceId, String text);
  void updateSessionReferences(
    String workspaceId,
    List<SessionReference> references,
  );
  void setAcpService(String workspaceId, String? accountId);
  Future<void> open(String workspaceId);
  ValueObservation<DraftAcpCacheState?> get acpConfiguration;
  Map<AcpConfigId, AcpSessionConfigValueView> get acpSelections;
  AcpModeId? get acpMode;
  Future<void> refreshAcpConfiguration();
  void setAcpConfig(AcpConfigId id, AcpSessionConfigValueView value);
  void setAcpMode(AcpModeId id);
  Future<void> addAttachments(
    String workspaceId,
    List<AttachmentSource> sources,
  );
  Future<void> removeAttachment(String workspaceId, String attachmentId);
  Future<void> discard();

  /// Mutations initiated by the preparation UI require the same current
  /// workspace and frozen first input. Stale requests leave drafts intact.
  Future<void> abandonFirstInput(String workspaceId, String inputId);
  Future<void> reopenRejectedStart(String workspaceId, String inputId);
  Future<bool> recoverFirstInput(String workspaceId, String inputId);
  void setMode(String workspaceId, ThreadModeId mode);
  void setWorkspaceMode(String workspaceId, ThreadWorkspaceMode mode);

  /// 选择 `worktree` 会话的起始分支或引用；切到 `local` 或切换项目后自动清空。
  void setWorktreeBaseRef(String workspaceId, String? baseRef);
  void setDelegationModeOverride(String workspaceId, DelegationMode? mode);
  void setDelegationPreferenceOverride(
    String workspaceId,
    DelegationPreference? preference,
  );
  void setModelIntent(ThreadModeId mode, String accountId, String modelId);
  void setEffortIntent(ThreadModeId mode, String effort);
  void setServiceTierIntent(ThreadModeId mode, String? serviceTier);
  Future<bool> submit(String workspaceId);
  Future<void> cancelSubmission(String workspaceId);
  Future<bool> retrySubmission(String workspaceId, String inputId);
  Future<void> removeSubmission(String workspaceId, String inputId);
  void markInputsPresented(Iterable<String> inputIds);
  ModeModelRouteView resolveRoute(ThreadModeId mode);

  /// Persists any pending unsaved draft edits for [workspaceId] while the workspace is still active.
  Future<void> flushProject(String workspaceId);
  Future<void> discardProject(String workspaceId);

  /// Freezes edits and flushes an editable draft before transport shutdown.
  Future<void>? flushForExit();
  Future<void> close();
}

abstract interface class AttachmentReferencesOwner {
  AttachmentReferenceBoard get state;
  ValueObservation<AttachmentReferenceBoard> get source;
  Future<void> admitNewThread({
    required String workspaceId,
    required ThreadModeId mode,
    required List<AttachmentSource> sources,
  });
  Future<void> removeNewThreadDraft(String workspaceId, String draftId);
  Future<void> addNewThreadRemote({
    required String workspaceId,
    required ThreadModeId mode,
    required String url,
  });
  Future<void> addNewThreadClipboard({
    required String workspaceId,
    required ThreadModeId mode,
    required Uint8List pngBytes,
  });
  void reportNewThreadFailure(String workspaceId, Object error);
  Future<void> close();
}

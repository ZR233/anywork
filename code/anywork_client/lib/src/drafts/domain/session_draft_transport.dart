import 'dart:typed_data';

import '../../../acp_sessions.dart';
import '../../../models.dart';

/// The platform adapter reads and mutates the single draft owned by Studio.
abstract interface class SessionDraftTransport {
  Future<SavedSessionDraft?> readSessionRetryInput(String threadId);

  Future<void> discardSessionRetryInput(String threadId, String operationId);

  Future<SavedSessionDraft> openSessionDraft({String? workspaceId});

  Future<SavedSessionDraft> reopenSessionDraft(
    SessionDraftStartRequest request,
  );
  Future<SavedSessionDraft> saveSessionDraft(
    String threadId,
    int expectedRevision,
    SessionDraftEdit edit,
  );

  Future<SavedSessionDraft> addSessionDraftAttachments(
    String threadId,
    int expectedRevision,
    String uploadOperation,
    List<AttachmentSource> sources,
  );

  Future<SavedSessionDraft> removeSessionDraftAttachment(
    String threadId,
    int expectedRevision,
    String attachmentId,
  );

  Future<Uint8List> readSessionDraftAttachment(
    String threadId,
    String attachmentId,
  );

  Future<void> discardSessionDraft(String threadId, int expectedRevision);

  Future<DraftAcpCacheState> readDraftAcpConfiguration(
    String accountId,
    int expectedConnectionRevision, {
    bool refresh = false,
  });

  Future<SessionDraftStartResult> submitSessionDraft(
    SessionDraftStartRequest request, {
    required void Function(ThreadPreparationProgress) onProgress,
  });

  Future<SessionDraftStartResult?> readSessionDraftStart(
    SessionDraftStartRequest request,
  );
  Future<bool> cancelSessionDraftStart(SessionDraftStartRequest request);
}

final class SavedSessionDraft {
  const SavedSessionDraft({
    required this.sessionId,
    required this.agentId,
    required this.threadId,
    required this.revision,
    required this.edit,
    required this.attachments,
    this.activeStart,
  });

  final String sessionId;
  final String agentId;
  final String threadId;
  final int revision;
  final SessionDraftEdit edit;
  final List<SavedDraftAttachment> attachments;
  final SessionDraftStartRequest? activeStart;

  List<AttachmentRef> attachmentReferences(SessionDraftTransport transport) => [
    for (final item in attachments)
      AttachmentRef(
        id: item.id,
        filename: item.filename,
        mediaType: item.mediaType,
        byteSize: item.byteSize,
        modality: item.mediaType.startsWith('image/')
            ? AttachmentModalityView.image
            : item.mediaType.startsWith('video/')
            ? AttachmentModalityView.video
            : AttachmentModalityView.file,
        source: SavedDraftAttachmentSource(
          item.filename,
          () => transport.readSessionDraftAttachment(threadId, item.id),
        ),
      ),
  ];
}

final class SavedDraftAttachment {
  const SavedDraftAttachment({
    required this.id,
    required this.filename,
    required this.mediaType,
    required this.byteSize,
  });

  final String id;
  final String filename;
  final String mediaType;
  final int byteSize;
}

final class SessionDraftEdit {
  const SessionDraftEdit({
    required this.workspaceId,
    required this.project,
    required this.backend,
  });

  final String? workspaceId;
  final StartSessionProjectDraft project;
  final SessionDraftBackend backend;
}

sealed class SessionDraftBackend {
  const SessionDraftBackend();
}

final class NativeSessionDraftBackend extends SessionDraftBackend {
  const NativeSessionDraftBackend({this.route, this.serviceTier});

  final ModeModelRouteView? route;
  final String? serviceTier;
}

final class AcpSessionDraftBackend extends SessionDraftBackend {
  const AcpSessionDraftBackend({
    required this.accountId,
    required this.connectionRevision,
    this.selections = const {},
    this.legacyMode,
  });

  final String accountId;
  final int connectionRevision;
  final Map<AcpConfigId, AcpSessionConfigValueView> selections;
  final AcpModeId? legacyMode;
}

final class DraftAcpConfiguration {
  const DraftAcpConfiguration({
    required this.accountId,
    required this.connectionRevision,
    required this.fetchedAt,
    required this.options,
    required this.modes,
  });

  final String accountId;
  final int connectionRevision;
  final DateTime fetchedAt;
  final List<AcpSessionConfigOptionView>? options;
  final AcpSessionModeStateView? modes;
}

enum DraftAcpCachePhase {
  loading,
  ready,
  stale,
  failed,
  authenticationRequired,
}

final class DraftAcpCacheState {
  const DraftAcpCacheState(
    this.phase, {
    this.snapshot,
    this.refreshing = false,
    this.failure,
  });

  final DraftAcpCachePhase phase;
  final DraftAcpConfiguration? snapshot;
  final bool refreshing;
  final AcpAuthFailureView? failure;
}

final class SessionDraftStartRequest {
  const SessionDraftStartRequest({
    required this.threadId,
    required this.workspaceId,
    required this.expectedRevision,
    required this.operationId,
  });

  final String threadId;
  final String workspaceId;
  final int expectedRevision;
  final String operationId;

  @override
  bool operator ==(Object other) =>
      identical(this, other) ||
      other is SessionDraftStartRequest &&
          other.threadId == threadId &&
          other.workspaceId == workspaceId &&
          other.expectedRevision == expectedRevision &&
          other.operationId == operationId;

  @override
  int get hashCode =>
      Object.hash(threadId, workspaceId, expectedRevision, operationId);
}

sealed class SessionDraftStartResult {
  const SessionDraftStartResult();
}

enum SessionDraftStartPhase {
  frozen,
  workspacePrepared,
  promoted,
  backendOpening,
  backendReady,
  published,
  inputDispatching,
}

final class SessionDraftStartPending extends SessionDraftStartResult {
  const SessionDraftStartPending(this.phase);

  final SessionDraftStartPhase phase;
}

final class SessionDraftBackendRejected extends SessionDraftStartResult {
  const SessionDraftBackendRejected(this.error);

  final Object error;
}

final class SessionDraftNativeSubmitted extends SessionDraftStartResult {
  const SessionDraftNativeSubmitted(this.result);

  final StartNewThreadResult result;
}

final class SessionDraftAcpSubmitted extends SessionDraftStartResult {
  const SessionDraftAcpSubmitted(this.target, this.submission);

  final AcpSessionTargetView target;
  final AcpComposerReceipt submission;
}

final class SessionDraftNeedsInput extends SessionDraftStartResult {
  const SessionDraftNeedsInput(this.threadId, this.error);

  final String threadId;
  final Object error;
}

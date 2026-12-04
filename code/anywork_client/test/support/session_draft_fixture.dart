import 'dart:typed_data';

import 'package:anywork_client/drafts_ports.dart';
import 'package:anywork_client/studio_client.dart';

/// In-memory stand-in for the Rust draft port. Tests supply only the backend result.
mixin MemorySessionDraftFixture on StudioTransport
    implements SessionDraftTransport {
  SavedSessionDraft? _stored;
  int _identity = 0;
  final _contents = <String, Uint8List>{};
  final startRequests = <SessionDraftStartRequest>[];
  final statuses = <String, SessionDraftStartResult>{};
  final cancellationRequests = <SessionDraftStartRequest>[];
  final retryInputs = <String, SavedSessionDraft>{};

  SavedSessionDraft? get storedDraft => _stored;

  String get nextDraftThreadId => 'new-thread';
  String get nextDraftSessionId => 'draft-session-${++_identity}';
  String get draftAgentId => 'draft-agent-$_identity';

  Future<SessionDraftStartResult> startDraftAtHost(
    SavedSessionDraft draft,
    SessionDraftStartRequest request,
    void Function(ThreadPreparationProgress) onProgress,
  );

  @override
  Future<SavedSessionDraft> openSessionDraft() async =>
      _stored ??= SavedSessionDraft(
        sessionId: nextDraftSessionId,
        agentId: draftAgentId,
        threadId: nextDraftThreadId,
        revision: 0,
        edit: const SessionDraftEdit(
          workspaceId: null,
          project: StartSessionProjectDraft(),
          backend: NativeSessionDraftBackend(),
        ),
        attachments: const [],
      );

  SavedSessionDraft _atRevision(String id, int revision) {
    final draft = _stored;
    if (draft == null || draft.threadId != id || draft.revision != revision) {
      throw StateError('Stale draft');
    }
    return draft;
  }

  SavedSessionDraft _replace(
    SavedSessionDraft draft, {
    SessionDraftEdit? edit,
    List<SavedDraftAttachment>? attachments,
  }) => _stored = SavedSessionDraft(
    sessionId: draft.sessionId,
    agentId: draft.agentId,
    threadId: draft.threadId,
    revision: draft.revision + 1,
    edit: edit ?? draft.edit,
    attachments: attachments ?? draft.attachments,
  );

  @override
  Future<SavedSessionDraft?> readSessionRetryInput(String threadId) async =>
      retryInputs[threadId];

  @override
  Future<void> discardSessionRetryInput(
    String threadId,
    String operationId,
  ) async {
    if (retryInputs[threadId]?.activeStart?.operationId != operationId) {
      throw StateError('Stale retry input');
    }
    retryInputs.remove(threadId);
  }

  @override
  Future<SavedSessionDraft> reopenSessionDraft(
    SessionDraftStartRequest request,
  ) => throw UnsupportedError(
    'This fixture does not simulate root creation rejection',
  );

  @override
  Future<SavedSessionDraft> saveSessionDraft(
    String threadId,
    int expectedRevision,
    SessionDraftEdit edit,
  ) async => _replace(_atRevision(threadId, expectedRevision), edit: edit);

  @override
  Future<SavedSessionDraft> addSessionDraftAttachments(
    String threadId,
    int expectedRevision,
    String uploadOperation,
    List<AttachmentSource> sources,
  ) async {
    final draft = _atRevision(threadId, expectedRevision);
    final attachments = [...draft.attachments];
    for (final source in sources) {
      final (filename, bytes) = switch (source) {
        BytesAttachmentSource(:final filename, :final bytes) => (
          filename,
          bytes,
        ),
        LocalFileAttachmentSource(:final path) => (
          path.split('/').last,
          Uint8List(0),
        ),
        RemoteUrlAttachmentSource(:final url) => (
          Uri.parse(url).pathSegments.last,
          Uint8List(0),
        ),
        SavedDraftAttachmentSource(:final filename, :final read) => (
          filename,
          await read(),
        ),
      };
      final id = '$uploadOperation-${attachments.length}';
      _contents[id] = bytes;
      attachments.add(
        SavedDraftAttachment(
          id: id,
          filename: filename,
          mediaType:
              attachmentImageMediaType(filename, bytes: bytes) ??
              'application/octet-stream',
          byteSize: bytes.length,
        ),
      );
    }
    return _replace(draft, attachments: attachments);
  }

  @override
  Future<SavedSessionDraft> removeSessionDraftAttachment(
    String threadId,
    int expectedRevision,
    String attachmentId,
  ) async {
    final draft = _atRevision(threadId, expectedRevision);
    _contents.remove(attachmentId);
    return _replace(
      draft,
      attachments: [
        for (final attachment in draft.attachments)
          if (attachment.id != attachmentId) attachment,
      ],
    );
  }

  @override
  Future<Uint8List> readSessionDraftAttachment(
    String threadId,
    String attachmentId,
  ) async =>
      _contents[attachmentId] ?? (throw StateError('Missing attachment'));

  @override
  Future<void> discardSessionDraft(
    String threadId,
    int expectedRevision,
  ) async {
    final draft = _atRevision(threadId, expectedRevision);
    for (final attachment in draft.attachments) {
      _contents.remove(attachment.id);
    }
    _stored = null;
  }

  @override
  Future<DraftAcpCacheState> readDraftAcpConfiguration(
    String accountId,
    int expectedConnectionRevision, {
    bool refresh = false,
  }) async => const DraftAcpCacheState(DraftAcpCachePhase.ready);

  @override
  Future<SessionDraftStartResult> submitSessionDraft(
    SessionDraftStartRequest request, {
    required void Function(ThreadPreparationProgress) onProgress,
  }) async {
    if (statuses[request.operationId] case final result?) return result;
    final draft = _atRevision(request.threadId, request.expectedRevision);
    startRequests.add(request);
    final result = await startDraftAtHost(draft, request, onProgress);
    statuses[request.operationId] = result;
    if (result is! SessionDraftStartPending) _stored = null;
    return result;
  }

  @override
  Future<SessionDraftStartResult?> readSessionDraftStart(
    SessionDraftStartRequest request,
  ) async => statuses[request.operationId];

  @override
  Future<bool> cancelSessionDraftStart(SessionDraftStartRequest request) async {
    cancellationRequests.add(request);
    return true;
  }
}

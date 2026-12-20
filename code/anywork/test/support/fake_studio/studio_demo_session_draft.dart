part of 'studio_demo_api.dart';

mixin _DemoSessionDraft on StudioTransport implements SessionDraftTransport {
  final _demoDrafts = <String, SavedSessionDraft>{};
  final _demoDraftBytes = <String, Uint8List>{};
  final _demoStartResults = <String, SessionDraftStartResult>{};
  SessionDraftStartRequest? _demoDraftStart;

  String _demoScopeKey(String? workspaceId) =>
      (workspaceId == null || workspaceId.isEmpty) ? '_default' : workspaceId;

  @override
  Future<SavedSessionDraft?> readSessionRetryInput(String threadId) async =>
      null;

  @override
  Future<void> discardSessionRetryInput(
    String threadId,
    String operationId,
  ) async {}

  @override
  Future<SavedSessionDraft> openSessionDraft({String? workspaceId}) async {
    final key = _demoScopeKey(workspaceId);
    return _demoDrafts[key] ??= SavedSessionDraft(
      sessionId: newPromptInputId(),
      agentId: newPromptInputId(),
      threadId: newPromptInputId(),
      revision: 0,
      edit: SessionDraftEdit(
        workspaceId: workspaceId,
        project: const StartSessionProjectDraft(),
        backend: const NativeSessionDraftBackend(),
      ),
      attachments: const [],
    );
  }

  (String, SavedSessionDraft) _currentDemoDraftEntry(String id, int revision) {
    for (final entry in _demoDrafts.entries) {
      final draft = entry.value;
      if (draft.threadId == id && draft.revision == revision) {
        return (entry.key, draft);
      }
    }
    throw StateError('The demo draft changed');
  }

  SavedSessionDraft _currentDemoDraft(String id, int revision) =>
      _currentDemoDraftEntry(id, revision).$2;

  SavedSessionDraft _replaceDemoDraft(
    SavedSessionDraft draft, {
    SessionDraftEdit? edit,
    List<SavedDraftAttachment>? attachments,
  }) {
    final key = _demoDrafts.entries
        .firstWhere(
          (entry) => entry.value.threadId == draft.threadId,
          orElse: () => MapEntry(_demoScopeKey(draft.edit.workspaceId), draft),
        )
        .key;
    return _demoDrafts[key] = SavedSessionDraft(
      sessionId: draft.sessionId,
      agentId: draft.agentId,
      threadId: draft.threadId,
      revision: draft.revision + 1,
      edit: edit ?? draft.edit,
      attachments: attachments ?? draft.attachments,
    );
  }

  @override
  Future<SavedSessionDraft> saveSessionDraft(
    String threadId,
    int expectedRevision,
    SessionDraftEdit edit,
  ) async => _replaceDemoDraft(
    _currentDemoDraft(threadId, expectedRevision),
    edit: edit,
  );

  @override
  Future<SavedSessionDraft> addSessionDraftAttachments(
    String threadId,
    int expectedRevision,
    String uploadOperation,
    List<AttachmentSource> sources,
  ) async {
    final draft = _currentDemoDraft(threadId, expectedRevision);
    // The demo displays synthetic attachment metadata. It never reads from a
    // user's file path or contacts an external provider.
    final attachments = [...draft.attachments];
    for (final source in sources) {
      final (filename, bytes) = switch (source) {
        BytesAttachmentSource(:final filename, :final bytes) => (
          filename,
          bytes,
        ),
        LocalFileAttachmentSource(:final path) => (
          path.split(RegExp(r'[/\\]')).last,
          Uint8List(0),
        ),
        RemoteUrlAttachmentSource(:final filename, :final url) => (
          filename ?? Uri.parse(url).pathSegments.lastOrNull ?? 'attachment',
          Uint8List(0),
        ),
        SavedDraftAttachmentSource(:final filename) => (filename, Uint8List(0)),
      };
      final id = newPromptInputId();
      _demoDraftBytes[id] = bytes;
      attachments.add(
        SavedDraftAttachment(
          id: id,
          filename: filename,
          byteSize: bytes.length,
          mediaType:
              attachmentImageMediaType(filename, bytes: bytes) ??
              'application/octet-stream',
        ),
      );
    }
    return _replaceDemoDraft(draft, attachments: attachments);
  }

  @override
  Future<SavedSessionDraft> removeSessionDraftAttachment(
    String threadId,
    int expectedRevision,
    String attachmentId,
  ) async {
    final draft = _currentDemoDraft(threadId, expectedRevision);
    return _replaceDemoDraft(
      draft,
      attachments: draft.attachments
          .where((item) => item.id != attachmentId)
          .toList(),
    );
  }

  @override
  Future<Uint8List> readSessionDraftAttachment(
    String threadId,
    String attachmentId,
  ) async =>
      _demoDraftBytes[attachmentId] ??
      (throw StateError('Unknown demo attachment'));

  @override
  Future<SavedSessionDraft> reopenSessionDraft(
    SessionDraftStartRequest request,
  ) async {
    throw StateError('The preview has no rejected first submission');
  }

  @override
  Future<void> discardSessionDraft(
    String threadId,
    int expectedRevision,
  ) async {
    final (key, draft) = _currentDemoDraftEntry(threadId, expectedRevision);
    for (final item in draft.attachments) {
      _demoDraftBytes.remove(item.id);
    }
    _demoDrafts.remove(key);
  }

  @override
  Future<DraftAcpCacheState> readDraftAcpConfiguration(
    String accountId,
    int expectedConnectionRevision, {
    bool refresh = false,
  }) async => DraftAcpCacheState(
    DraftAcpCachePhase.ready,
    snapshot: DraftAcpConfiguration(
      accountId: accountId,
      connectionRevision: expectedConnectionRevision,
      fetchedAt: DateTime.now(),
      options: const [],
      modes: null,
    ),
  );

  @override
  Future<SessionDraftStartResult> submitSessionDraft(
    SessionDraftStartRequest request, {
    required void Function(ThreadPreparationProgress) onProgress,
  }) async {
    if (_demoStartResults[request.operationId] case final saved?) return saved;
    final (key, draft) = _currentDemoDraftEntry(
      request.threadId,
      request.expectedRevision,
    );
    final backend = draft.edit.backend;
    if (backend is! NativeSessionDraftBackend || backend.route == null) {
      throw StateError('The demo requires a Native model route');
    }
    final project = draft.edit.project;
    _demoDraftStart = request;
    try {
      await for (final event in startNewThread(
        request.workspaceId,
        StudioPromptInput(
          inputId: request.operationId,
          text: project.text,
          attachments: [
            for (final item in draft.attachments)
              AttachmentRef(
                id: item.id,
                modality: AttachmentModalityView.file,
                mediaType: item.mediaType,
                filename: item.filename,
                source: AttachmentSource.bytes(
                  item.filename,
                  _demoDraftBytes[item.id]!,
                ),
              ),
          ],
        ),
        project.mode,
        route: backend.route!,
        workspaceMode: project.workspaceMode.id,
        worktreeBaseRef: project.worktreeBaseRef,
        serviceTier: backend.serviceTier,
        delegationMode:
            project.delegationModeOverride ?? DelegationMode.profile,
        delegationPreference:
            project.delegationPreferenceOverride ??
            DelegationPreference.balanced,
      )) {
        switch (event) {
          case NewThreadStartProgress(:final progress):
            onProgress(progress);
          case NewThreadStartSucceeded(:final result):
            _demoDrafts.remove(key);
            return _demoStartResults[request.operationId] =
                SessionDraftNativeSubmitted(result);
          case NewThreadStartFailed(:final error):
            throw error;
        }
      }
      throw StateError('The demo start ended without a result');
    } finally {
      _demoDraftStart = null;
    }
  }

  @override
  Future<SessionDraftStartResult?> readSessionDraftStart(
    SessionDraftStartRequest request,
  ) async => _demoStartResults[request.operationId];

  @override
  Future<bool> cancelSessionDraftStart(
    SessionDraftStartRequest request,
  ) async => false;
}

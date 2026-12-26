part of 'studio_api.dart';

mixin _FrbSessionDraftTransport implements SessionDraftTransport {
  Future<void> _ensureReady();

  Future<T> _draftCall<T>(Future<T> Function() command) async {
    await _ensureReady();
    return FrbStudioTransport._bridgeCall(command);
  }

  @override
  Future<SavedSessionDraft> openSessionDraft({String? workspaceId}) async =>
      _savedDraftFromFrb(
        await _draftCall(
          () => frb_draft.studioOpenSessionDraft(workspaceId: workspaceId),
        ),
      );

  @override
  Future<SavedSessionDraft?> readSessionRetryInput(String threadId) async {
    final result = await _draftCall(
      () => frb_draft.studioReadSessionRetryInput(threadId: threadId),
    );
    return result == null ? null : _savedDraftFromFrb(result);
  }

  @override
  Future<void> discardSessionRetryInput(String threadId, String operationId) =>
      _draftCall(
        () => frb_draft.studioDiscardSessionRetryInput(
          threadId: threadId,
          operationId: operationId,
        ),
      );

  @override
  Future<SavedSessionDraft> reopenSessionDraft(
    SessionDraftStartRequest request,
  ) async => _savedDraftFromFrb(
    await _draftCall(
      () => frb_draft.studioReopenSessionDraft(
        request: _startRequestToFrb(request),
      ),
    ),
  );

  @override
  Future<SavedSessionDraft> saveSessionDraft(
    String threadId,
    int expectedRevision,
    SessionDraftEdit edit,
  ) async => _savedDraftFromFrb(
    await _draftCall(
      () => frb_draft.studioSaveSessionDraft(
        threadId: threadId,
        expectedRevision: BigInt.from(expectedRevision),
        content: _draftEditToFrb(edit),
      ),
    ),
  );

  @override
  Future<SavedSessionDraft> addSessionDraftAttachments(
    String threadId,
    int expectedRevision,
    String uploadOperation,
    List<AttachmentSource> sources,
  ) async => _savedDraftFromFrb(
    await _draftCall(
      () async => frb_draft.studioAddSessionDraftAttachments(
        threadId: threadId,
        expectedRevision: BigInt.from(expectedRevision),
        uploadOperation: uploadOperation,
        sources: await Future.wait(sources.map(_bridgeAttachmentSource)),
      ),
    ),
  );

  @override
  Future<SavedSessionDraft> removeSessionDraftAttachment(
    String threadId,
    int expectedRevision,
    String attachmentId,
  ) async => _savedDraftFromFrb(
    await _draftCall(
      () => frb_draft.studioRemoveSessionDraftAttachment(
        threadId: threadId,
        expectedRevision: BigInt.from(expectedRevision),
        attachmentId: attachmentId,
      ),
    ),
  );

  @override
  Future<Uint8List> readSessionDraftAttachment(
    String threadId,
    String attachmentId,
  ) => _draftCall(
    () => frb_draft.studioReadSessionDraftAttachment(
      threadId: threadId,
      attachmentId: attachmentId,
    ),
  );

  @override
  Future<void> discardSessionDraft(String threadId, int expectedRevision) =>
      _draftCall(
        () => frb_draft.studioDiscardSessionDraft(
          threadId: threadId,
          expectedRevision: BigInt.from(expectedRevision),
        ),
      );

  @override
  Future<DraftAcpCacheState> readDraftAcpConfiguration(
    String accountId,
    int expectedConnectionRevision, {
    bool refresh = false,
  }) async {
    await _ensureReady();
    final state = await _acpBusinessCall(
      () => frb_draft.studioReadAcpDraftConfiguration(
        accountId: accountId,
        expectedConnectionRevision: BigInt.from(expectedConnectionRevision),
        refresh: refresh,
      ),
    );
    return switch (state) {
      frb_draft.BridgeAcpConfigCacheState_Loading() => const DraftAcpCacheState(
        DraftAcpCachePhase.loading,
      ),
      frb_draft.BridgeAcpConfigCacheState_AuthenticationRequired() =>
        const DraftAcpCacheState(DraftAcpCachePhase.authenticationRequired),
      frb_draft.BridgeAcpConfigCacheState_Ready(:final snapshot) =>
        DraftAcpCacheState(
          DraftAcpCachePhase.ready,
          snapshot: _draftConfigurationFromFrb(snapshot),
        ),
      frb_draft.BridgeAcpConfigCacheState_Stale(
        :final snapshot,
        :final refreshing,
        :final failure,
      ) =>
        DraftAcpCacheState(
          DraftAcpCachePhase.stale,
          snapshot: _draftConfigurationFromFrb(snapshot),
          refreshing: refreshing,
          failure: failure == null ? null : _acpFailureFromFrb(failure),
        ),
      frb_draft.BridgeAcpConfigCacheState_Failed(:final failure) =>
        DraftAcpCacheState(
          DraftAcpCachePhase.failed,
          failure: _acpFailureFromFrb(failure),
        ),
    };
  }

  @override
  Future<SessionDraftStartResult> submitSessionDraft(
    SessionDraftStartRequest request, {
    required void Function(ThreadPreparationProgress) onProgress,
  }) async {
    await _ensureReady();
    await for (final event in frb_draft.studioSubmitSessionDraft(
      request: _startRequestToFrb(request),
    )) {
      switch (event) {
        case frb_draft.BridgeDraftStartEvent_Progress(:final field0):
          onProgress(_threadPreparationProgressFromFrb(field0));
        case frb_draft.BridgeDraftStartEvent_State(:final field0):
          return _draftStartFromFrb(field0);
        case frb_draft.BridgeDraftStartEvent_Failed(:final field0):
          throw _acpBusinessError(field0);
      }
    }
    throw StateError('The first input stream ended without a receipt');
  }

  @override
  Future<SessionDraftStartResult?> readSessionDraftStart(
    SessionDraftStartRequest request,
  ) async {
    await _ensureReady();
    final state = await _acpBusinessCall(
      () => frb_draft.studioReadSessionDraftStart(
        request: _startRequestToFrb(request),
      ),
    );
    return state == null ? null : _draftStartFromFrb(state);
  }

  @override
  Future<bool> cancelSessionDraftStart(SessionDraftStartRequest request) =>
      _draftCall(
        () => frb_draft.studioCancelSessionDraftStart(
          request: _startRequestToFrb(request),
        ),
      );
}

DraftAcpConfiguration _draftConfigurationFromFrb(
  frb_draft.BridgeAcpDraftConfiguration configuration,
) => DraftAcpConfiguration(
  accountId: configuration.accountId,
  connectionRevision: configuration.connectionRevision.toInt(),
  fetchedAt: DateTime.fromMillisecondsSinceEpoch(
    configuration.fetchedAt.toInt() * 1000,
    isUtc: true,
  ),
  options: configuration.options?.map(acp_mapper.acpConfigFromFrb).toList(),
  modes: configuration.modes == null
      ? null
      : acp_mapper.acpModesFromFrb(configuration.modes!),
);

frb_draft.BridgeDraftStartRequest _startRequestToFrb(
  SessionDraftStartRequest request,
) => frb_draft.BridgeDraftStartRequest(
  threadId: request.threadId,
  workspaceId: request.workspaceId,
  expectedRevision: BigInt.from(request.expectedRevision),
  operationId: request.operationId,
);

SessionDraftStartResult _draftStartFromFrb(
  frb_draft.BridgeDraftStartState state,
) => switch (state) {
  frb_draft.BridgeDraftStartState_Starting(:final phase) =>
    SessionDraftStartPending(SessionDraftStartPhase.values.byName(phase.name)),
  frb_draft.BridgeDraftStartState_BackendRejected(:final error) =>
    SessionDraftBackendRejected(acp_mapper.acpFailureFromFrb(error)),
  frb_draft.BridgeDraftStartState_NativeSubmitted(:final response) =>
    SessionDraftNativeSubmitted(
      StartNewThreadResult(
        thread: _threadFromFrb(response.thread),
        receipt: SubmitPromptReceipt(
          threadId: response.receipt.threadId,
          inputId: response.receipt.inputId,
          cursor: response.receipt.revision.toInt(),
        ),
      ),
    ),
  frb_draft.BridgeDraftStartState_NativeNeedsInput(
    :final thread,
    :final error,
  ) =>
    SessionDraftNeedsInput(thread.id, _studioFailure(error)),
  frb_draft.BridgeDraftStartState_AcpSubmitted(:final target, :final receipt) =>
    SessionDraftAcpSubmitted(
      acp_mapper.acpTargetFromFrb(target),
      _acpComposerReceiptFromFrb(receipt),
    ),
  frb_draft.BridgeDraftStartState_AcpNeedsInput(
    :final threadId,
    :final error,
  ) =>
    SessionDraftNeedsInput(threadId, acp_mapper.acpFailureFromFrb(error)),
};

SavedSessionDraft _savedDraftFromFrb(frb_draft.BridgeSessionDraft draft) {
  final content = draft.content;
  final mode = ThreadModeId.fromId(content.mode);
  final backend = switch (content.backend) {
    frb_draft.BridgeDraftBackend_Native(:final route, :final serviceTier) =>
      NativeSessionDraftBackend(
        route: route == null
            ? null
            : ModeModelRouteView(
                modeId: mode,
                accountId: route.accountId,
                modelId: route.modelId,
                effort: route.effort ?? '',
              ),
        serviceTier: serviceTier,
      ),
    frb_draft.BridgeDraftBackend_Acp(
      :final accountId,
      :final expectedConnectionRevision,
      :final selections,
      :final legacyMode,
    ) =>
      AcpSessionDraftBackend(
        accountId: accountId,
        connectionRevision: expectedConnectionRevision.toInt(),
        selections: {
          for (final selection in selections)
            acp_business.AcpConfigId(
              selection.id.value,
            ): switch (selection.value) {
              frb_acp_types.BridgeAcpConfigValue_ValueId(:final value) =>
                acp_business.AcpSelectConfigValueView(
                  acp_business.AcpConfigValueId(value.value),
                ),
              frb_acp_types.BridgeAcpConfigValue_Boolean(:final value) =>
                acp_business.AcpBooleanConfigValueView(value),
            },
        },
        legacyMode: legacyMode == null
            ? null
            : acp_business.AcpModeId(legacyMode.value),
      ),
  };
  return SavedSessionDraft(
    sessionId: draft.sessionId,
    agentId: draft.agentId,
    threadId: draft.threadId,
    revision: draft.revision.toInt(),
    activeStart: switch (draft.activeStart) {
      final request? => SessionDraftStartRequest(
        threadId: request.threadId,
        workspaceId: request.workspaceId,
        expectedRevision: request.expectedRevision.toInt(),
        operationId: request.operationId,
      ),
      null => null,
    },
    edit: SessionDraftEdit(
      workspaceId: content.workspaceId,
      project: StartSessionProjectDraft(
        mode: mode,
        workspaceMode: ThreadWorkspaceMode.fromId(content.workspaceMode.name),
        worktreeBaseRef: content.worktreeBaseRef,
        text: content.text,
        sessionReferences: content.sessionReferences
            .map(_sessionReferenceFromFrb)
            .toList(),
        acpAccountId: backend is AcpSessionDraftBackend
            ? backend.accountId
            : null,
        delegationModeOverride: content.delegationMode == null
            ? null
            : _delegationModeFromFrb(content.delegationMode!),
        delegationPreferenceOverride: content.delegationPreference == null
            ? null
            : _delegationPreferenceFromFrb(content.delegationPreference!),
      ),
      backend: backend,
    ),
    attachments: [
      for (final attachment in draft.attachments)
        SavedDraftAttachment(
          id: attachment.id,
          filename: attachment.filename,
          mediaType: attachment.mediaType,
          byteSize: attachment.byteSize.toInt(),
        ),
    ],
  );
}

frb_draft.BridgeSessionDraftContent _draftEditToFrb(SessionDraftEdit edit) {
  final project = edit.project;
  return frb_draft.BridgeSessionDraftContent(
    workspaceId: edit.workspaceId,
    workspaceMode: project.workspaceMode.isWorktree
        ? frb_acp_types.BridgeAcpWorkspaceMode.worktree
        : frb_acp_types.BridgeAcpWorkspaceMode.local,
    worktreeBaseRef: project.worktreeBaseRef,
    mode: project.mode.id,
    text: project.text,
    sessionReferences: project.sessionReferences
        .map(_sessionReferenceToFrb)
        .toList(),
    delegationMode: project.delegationModeOverride == null
        ? null
        : _delegationModeToFrb(project.delegationModeOverride!),
    delegationPreference: project.delegationPreferenceOverride == null
        ? null
        : _delegationPreferenceToFrb(project.delegationPreferenceOverride!),
    backend: switch (edit.backend) {
      NativeSessionDraftBackend(:final route, :final serviceTier) =>
        frb_draft.BridgeDraftBackend.native(
          route: route == null
              ? null
              : frb.BridgeNewThreadModelRoute(
                  accountId: route.accountId,
                  modelId: route.modelId,
                  effort: route.effort.isEmpty ? null : route.effort,
                ),
          serviceTier: serviceTier,
        ),
      AcpSessionDraftBackend(
        :final accountId,
        :final connectionRevision,
        :final selections,
        :final legacyMode,
      ) =>
        frb_draft.BridgeDraftBackend.acp(
          accountId: accountId,
          expectedConnectionRevision: BigInt.from(connectionRevision),
          selections: [
            for (final entry in selections.entries)
              frb_draft.BridgeDraftAcpSelection(
                id: frb_acp_types.BridgeAcpConfigId(value: entry.key.value),
                value: acp_mapper.acpConfigValueToFrb(entry.value),
              ),
          ],
          legacyMode: legacyMode == null
              ? null
              : frb_acp_types.BridgeAcpModeId(value: legacyMode.value),
        ),
    },
  );
}

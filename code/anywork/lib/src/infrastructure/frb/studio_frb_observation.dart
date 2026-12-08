part of 'studio_api.dart';

Future<ObservationSource> _openFrbObservation(
  ObservationRequest request,
  ClientResourceId resourceId,
) async {
  final bridgeRequest = switch (request) {
    TokenSpeedRequest(:final key) =>
      frb_observation_types.BridgeObservationRequest.tokenSpeed(
        agentKeyToFrb(key),
      ),
    RecoveryStateRequest() =>
      const frb_observation_types.BridgeObservationRequest.recoveryState(),
    ProjectDirectoryRequest() =>
      const frb_observation_types.BridgeObservationRequest.projectDirectory(),
    AgentDirectoryRequest() =>
      const frb_observation_types.BridgeObservationRequest.agentDirectory(),
    SessionAgentsRequest(:final sessionId) =>
      frb_observation_types.BridgeObservationRequest.sessionAgents(
        sessionId: sessionId,
      ),
    SettingsConfigRequest() =>
      const frb_observation_types.BridgeObservationRequest.settingsConfig(),
    ModelCatalogRequest() =>
      const frb_observation_types.BridgeObservationRequest.modelCatalog(),
    McpCatalogRequest(:final scope) =>
      frb_observation_types.BridgeObservationRequest.mcpCatalog(
        scope: _mcpScopeToFrb(scope),
      ),
    ThreadMcpRequest(:final threadId) =>
      frb_observation_types.BridgeObservationRequest.threadMcp(
        threadId: threadId,
      ),
    ThreadLspRequest(:final threadId) =>
      frb_observation_types.BridgeObservationRequest.threadLsp(
        threadId: threadId,
      ),
    LspRequest() => const frb_observation_types.BridgeObservationRequest.lsp(),
    SkillsRequest(:final workspaceId) =>
      frb_observation_types.BridgeObservationRequest.skills(
        workspaceId: workspaceId,
      ),
    ThreadModeCatalogRequest() =>
      const frb_observation_types.BridgeObservationRequest.threadModeCatalog(),
    SessionCostsRequest(:final rootThreadId) =>
      frb_observation_types.BridgeObservationRequest.sessionCosts(
        rootThreadId: rootThreadId,
      ),
    ChildInteractionsRequest(:final hostThreadId) =>
      frb_observation_types.BridgeObservationRequest.childInteractions(
        hostThreadId: hostThreadId,
      ),
    UpdaterRequest() =>
      const frb_observation_types.BridgeObservationRequest.updater(),
    PersistenceRequest() =>
      const frb_observation_types.BridgeObservationRequest.persistence(),
    PersistenceQueueRequest() =>
      const frb_observation_types.BridgeObservationRequest.persistenceQueue(),
    AgentProfilesRequest() =>
      const frb_observation_types.BridgeObservationRequest.agentProfiles(),
    BotsRequest() =>
      const frb_observation_types.BridgeObservationRequest.bots(),
    _ => throw ObservationProtocolMismatch(
      exportId: request.exportId,
      reason: 'unsupported observation request ${request.runtimeType}',
    ),
  };
  final handle = await FrbStudioTransport._bridgeCall(
    () => frb_observation.openObservation(request: bridgeRequest),
  );
  return _FrbObservationSource(resourceId, request, handle);
}

final class _FrbObservationSource implements ObservationSource {
  _FrbObservationSource(this.resourceId, this._request, this._handle);

  @override
  final ClientResourceId resourceId;
  final ObservationRequest _request;
  final frb_observation.BridgeObservationHandle _handle;
  Future<ObservationRawFrame>? _reading;
  Future<void>? _closing;
  bool _disposed = false;

  @override
  Future<ObservationRawFrame> next() {
    if (_closing != null) {
      return Future.value(const ObservationRawFrame.closed());
    }
    if (_reading != null) {
      throw StateError('Observation next is already in flight');
    }
    return _reading = (() async {
      try {
        final frame = await FrbStudioTransport._bridgeCall(_handle.next);
        if (_closing != null) return const ObservationRawFrame.closed();
        return switch (frame) {
          frb_observation_types.BridgeObservationFrame_Snapshot(
            :final stamp,
            :final value,
          ) =>
            ObservationRawFrame.snapshot(
              stamp: _stamp(stamp),
              payload: decodeFrbObservationValue(_request, value),
            ),
          frb_observation_types.BridgeObservationFrame_Deleted(:final stamp) =>
            ObservationRawFrame.deleted(
              stamp: stamp == null ? null : _stamp(stamp),
            ),
          frb_observation_types.BridgeObservationFrame_Closed() =>
            const ObservationRawFrame.closed(),
          frb_observation_types.BridgeObservationFrame_Lagged(:final missed) =>
            ObservationRawFrame.lagged(
              exactObservationRevision(_request.exportId, missed),
            ),
          frb_observation_types.BridgeObservationFrame_ResyncRequired() =>
            const ObservationRawFrame.resyncRequired(),
        };
      } finally {
        _reading = null;
      }
    })();
  }

  ResourceStamp _stamp(frb_observation_types.BridgeObservationStamp stamp) =>
      ResourceStamp(
        resourceKey: stamp.resourceKey,
        ownerEpoch: stamp.ownerEpoch,
        revision: exactObservationRevision(_request.exportId, stamp.revision),
      );

  @override
  void requestClose() {
    if (_closing != null) return;
    final completed = Completer<void>();
    _closing = completed.future;
    _observeBackground(completed.future);
    completed.complete(_closeNative());
  }

  Future<void> _closeNative() async {
    await FrbStudioTransport._bridgeCall(_handle.close);
    final pending = _reading;
    if (pending != null) {
      await pending.then<void>((_) {}, onError: (Object _, StackTrace _) {});
    }
    _handle.dispose();
    _disposed = true;
  }

  @override
  Future<void> close() {
    requestClose();
    return _closing!;
  }

  @override
  Future<void> retryClose() {
    if (!_disposed) _closing = null;
    return close();
  }
}

/// Decodes the value paired with the typed bridge request.
Object decodeFrbObservationValue(
  ObservationRequest request,
  frb_observation_types.BridgeObservationValue value,
) => switch ((request, value)) {
  (
    TokenSpeedRequest(),
    frb_observation_types.BridgeObservationValue_TokenSpeed(:final field0),
  ) =>
    TokenSpeedSnapshot(
      tokensPerSecond: field0.tokensPerSecond,
      source: switch (field0.source) {
        frb_agent.BridgeTokenSpeedSource.live => TokenSpeedSource.live,
        frb_agent.BridgeTokenSpeedSource.lastCompleted =>
          TokenSpeedSource.lastCompleted,
        frb_agent.BridgeTokenSpeedSource.unavailable =>
          TokenSpeedSource.unavailable,
      },
      evidence: field0.evidence == null
          ? null
          : evidenceFromFrb(field0.evidence!),
    ),
  (
    RecoveryStateRequest(),
    frb_observation_types.BridgeObservationValue_RecoveryState(:final field0),
  ) =>
    _recoveryStateFromFrb(field0),
  (
    ProjectDirectoryRequest(),
    frb_observation_types.BridgeObservationValue_ProjectDirectory(
      :final field0,
    ),
  ) =>
    _projectDirectoryFromFrb(field0),
  (
    AgentDirectoryRequest(),
    frb_observation_types.BridgeObservationValue_AgentDirectory(:final field0),
  ) =>
    _agentDirectoryFromFrb(field0),
  (
    SessionAgentsRequest(),
    frb_observation_types.BridgeObservationValue_SessionAgents(:final field0),
  ) =>
    SessionAgentsState(
      field0.sessionId,
      _agentDirectoryFromFrb(field0.directory),
    ),
  (
    SettingsConfigRequest(),
    frb_observation_types.BridgeObservationValue_SettingsConfig(:final field0),
  ) =>
    SettingsConfigState(_settingsConfigStateFromFrb(field0)),
  (
    ModelCatalogRequest(),
    frb_observation_types.BridgeObservationValue_ModelCatalog(:final field0),
  ) =>
    ModelCatalogState(_modelCatalogStateFromFrb(field0)),
  (
    McpCatalogRequest(),
    frb_observation_types.BridgeObservationValue_McpCatalog(:final field0),
  ) =>
    _mcpCatalogFromFrb(field0),
  (
    ThreadMcpRequest(),
    frb_observation_types.BridgeObservationValue_ThreadMcp(:final field0),
  ) =>
    _threadMcpStateFromFrb(field0),
  (
    ThreadLspRequest(),
    frb_observation_types.BridgeObservationValue_ThreadLsp(:final field0),
  ) =>
    _threadLspStateFromFrb(field0),
  (
    LspRequest(),
    frb_observation_types.BridgeObservationValue_Lsp(:final field0),
  ) =>
    _lspStateFromFrb(field0),
  (
    SkillsRequest(),
    frb_observation_types.BridgeObservationValue_Skills(:final field0),
  ) =>
    _skillsStateFromFrb(field0),
  (
    ThreadModeCatalogRequest(),
    frb_observation_types.BridgeObservationValue_ThreadModeCatalog(
      :final field0,
    ),
  ) =>
    _threadModeCatalogFromFrb(field0),
  (
    SessionCostsRequest(),
    frb_observation_types.BridgeObservationValue_SessionCosts(:final field0),
  ) =>
    _sessionCostsStateFromFrb(field0),
  (
    ChildInteractionsRequest(),
    frb_observation_types.BridgeObservationValue_ChildInteractions(
      :final field0,
    ),
  ) =>
    _childInteractionsStateFromFrb(field0),
  (
    UpdaterRequest(),
    frb_observation_types.BridgeObservationValue_Updater(:final field0),
  ) =>
    updaterStateFromFrb(field0),
  (
    PersistenceRequest(),
    frb_observation_types.BridgeObservationValue_Persistence(:final field0),
  ) =>
    _persistenceStateFromFrb(field0),
  (
    PersistenceQueueRequest(),
    frb_observation_types.BridgeObservationValue_PersistenceQueue(
      :final field0,
    ),
  ) =>
    _persistenceQueueStateFromFrb(field0),
  (
    AgentProfilesRequest(),
    frb_observation_types.BridgeObservationValue_AgentProfiles(:final field0),
  ) =>
    _agentProfilesStateFromFrb(field0),
  (
    BotsRequest(),
    frb_observation_types.BridgeObservationValue_Bots(:final field0),
  ) =>
    _botsStateFromFrb(field0),
  _ => throw ObservationProtocolMismatch(
    exportId: request.exportId,
    reason: 'unexpected bridge value ${value.runtimeType}',
  ),
};

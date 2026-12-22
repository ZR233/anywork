part of 'studio_api.dart';

typedef _Request = BridgeObservationRequest;

Future<ObservationSource> _openFrbObservation(
  ObservationRequest<Object?> request,
  ClientResourceId resourceId,
) async {
  final bridgeRequest = switch (StudioObservation.of(request)) {
    StudioObservation.agentStatistics => _Request.agentStatistics(
      agentKeyToFrb(request.key as AgentKey),
    ),
    StudioObservation.tokenSpeed => _Request.tokenSpeed(
      agentKeyToFrb(request.key as AgentKey),
    ),
    StudioObservation.recoveryState => const _Request.recoveryState(),
    StudioObservation.projectDirectory => const _Request.projectDirectory(),
    StudioObservation.agentDirectory => const _Request.agentDirectory(),
    StudioObservation.sessionAgents => _Request.sessionAgents(
      sessionId: request.key as String,
    ),
    StudioObservation.settingsConfig => const _Request.settingsConfig(),
    StudioObservation.modelCatalog => const _Request.modelCatalog(),
    StudioObservation.mcpCatalog => _Request.mcpCatalog(
      scope: _mcpScopeToFrb(request.key as McpScope),
    ),
    StudioObservation.threadMcp => _Request.threadMcp(
      threadId: request.key as String,
    ),
    StudioObservation.threadLsp => _Request.threadLsp(
      threadId: request.key as String,
    ),
    StudioObservation.lsp => const _Request.lsp(),
    StudioObservation.skills => _Request.skills(
      workspaceId: request.key as String,
    ),
    StudioObservation.threadModeCatalog => const _Request.threadModeCatalog(),
    StudioObservation.sessionCosts => _Request.sessionCosts(
      sessionId: request.key as String,
    ),
    StudioObservation.childInteractions => _Request.childInteractions(
      hostThreadId: request.key as String,
    ),
    StudioObservation.updater => const _Request.updater(),
    StudioObservation.persistence => const _Request.persistence(),
    StudioObservation.persistenceQueue => const _Request.persistenceQueue(),
    StudioObservation.agentProfiles => const _Request.agentProfiles(),
    StudioObservation.bots => const _Request.bots(),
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
  final ObservationRequest<Object?> _request;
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
          BridgeObservationFrame_Snapshot(:final stamp, :final value) =>
            ObservationRawFrame.snapshot(
              stamp: _stamp(stamp),
              payload: decodeFrbObservationValue(_request, value),
            ),
          BridgeObservationFrame_Deleted(
            :final resourceKey,
            :final ownerEpoch,
            :final revision,
          ) =>
            ObservationRawFrame.deleted(
              stamp: (
                resourceKey: resourceKey,
                ownerEpoch: ownerEpoch,
                revision: revision == null
                    ? null
                    : exactObservationRevision(_request.exportId, revision),
              ),
            ),
          BridgeObservationFrame_Closed() => const ObservationRawFrame.closed(),
        };
      } finally {
        _reading = null;
      }
    })();
  }

  ResourceStamp _stamp(BridgeObservationStamp stamp) => ResourceStamp(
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
  ObservationRequest<Object?> request,
  BridgeObservationValue value,
) => switch ((StudioObservation.of(request), value)) {
  (
    StudioObservation.agentStatistics,
    BridgeObservationValue_AgentStatistics(:final field0),
  ) =>
    agentSnapshotFromFrb(field0),
  (
    StudioObservation.tokenSpeed,
    BridgeObservationValue_TokenSpeed(:final field0),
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
    StudioObservation.recoveryState,
    BridgeObservationValue_RecoveryState(:final field0),
  ) =>
    _recoveryStateFromFrb(field0),
  (
    StudioObservation.projectDirectory,
    BridgeObservationValue_ProjectDirectory(:final field0),
  ) =>
    _projectDirectoryFromFrb(field0),
  (
    StudioObservation.agentDirectory,
    BridgeObservationValue_AgentDirectory(:final field0),
  ) =>
    _agentDirectoryFromFrb(field0),
  (
    StudioObservation.sessionAgents,
    BridgeObservationValue_SessionAgents(:final field0),
  ) =>
    SessionAgentsState(
      field0.sessionId,
      _agentDirectoryFromFrb(field0.directory),
    ),
  (
    StudioObservation.settingsConfig,
    BridgeObservationValue_SettingsConfig(:final field0),
  ) =>
    SettingsConfigState(_settingsConfigStateFromFrb(field0)),
  (
    StudioObservation.modelCatalog,
    BridgeObservationValue_ModelCatalog(:final field0),
  ) =>
    ModelCatalogState(_modelCatalogStateFromFrb(field0)),
  (
    StudioObservation.mcpCatalog,
    BridgeObservationValue_McpCatalog(:final field0),
  ) =>
    _mcpCatalogFromFrb(field0),
  (
    StudioObservation.threadMcp,
    BridgeObservationValue_ThreadMcp(:final field0),
  ) =>
    _threadMcpStateFromFrb(field0),
  (
    StudioObservation.threadLsp,
    BridgeObservationValue_ThreadLsp(:final field0),
  ) =>
    _threadLspStateFromFrb(field0),
  (StudioObservation.lsp, BridgeObservationValue_Lsp(:final field0)) =>
    _lspStateFromFrb(field0),
  (StudioObservation.skills, BridgeObservationValue_Skills(:final field0)) =>
    _skillsStateFromFrb(field0),
  (
    StudioObservation.threadModeCatalog,
    BridgeObservationValue_ThreadModeCatalog(:final field0),
  ) =>
    _threadModeCatalogFromFrb(field0),
  (
    StudioObservation.sessionCosts,
    BridgeObservationValue_SessionCosts(:final field0),
  ) =>
    _sessionCostsStateFromFrb(field0),
  (
    StudioObservation.childInteractions,
    BridgeObservationValue_ChildInteractions(:final field0),
  ) =>
    _childInteractionsStateFromFrb(field0),
  (StudioObservation.updater, BridgeObservationValue_Updater(:final field0)) =>
    updaterStateFromFrb(field0),
  (
    StudioObservation.persistence,
    BridgeObservationValue_Persistence(:final field0),
  ) =>
    _persistenceStateFromFrb(field0),
  (
    StudioObservation.persistenceQueue,
    BridgeObservationValue_PersistenceQueue(:final field0),
  ) =>
    _persistenceQueueStateFromFrb(field0),
  (
    StudioObservation.agentProfiles,
    BridgeObservationValue_AgentProfiles(:final field0),
  ) =>
    _agentProfilesStateFromFrb(field0),
  (StudioObservation.bots, BridgeObservationValue_Bots(:final field0)) =>
    _botsStateFromFrb(field0),
  _ => throw ObservationProtocolMismatch(
    exportId: request.exportId,
    reason: 'unexpected bridge value ${value.runtimeType}',
  ),
};

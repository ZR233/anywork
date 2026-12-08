part of 'studio_demo_api.dart';

/// A bounded latest-only pull source. The owner publishes full snapshots;
/// an idle reader needs only the newest one, not an event backlog.
final class _DemoLatestSource implements ObservationSource {
  _DemoLatestSource(this.resourceId, ObservationRawFrame initial)
    : _latest = initial;

  @override
  final ClientResourceId resourceId;
  ObservationRawFrame? _latest;
  Completer<ObservationRawFrame>? _pending;
  void Function()? onClose;
  bool _closed = false;

  void publish(ObservationRawFrame frame) {
    if (_closed) return;
    final pending = _pending;
    if (pending == null) {
      _latest = frame;
    } else {
      _pending = null;
      pending.complete(frame);
    }
  }

  @override
  Future<ObservationRawFrame> next() {
    if (_closed) return Future.value(const ObservationRawFrame.closed());
    if (_pending != null) {
      throw StateError('Observation next is already in flight');
    }
    if (_latest case final frame?) {
      _latest = null;
      return Future.value(frame);
    }
    return (_pending = Completer()).future;
  }

  @override
  void requestClose() {
    if (_closed) return;
    publish(const ObservationRawFrame.closed());
    _closed = true;
    _latest = null;
    onClose?.call();
  }

  @override
  Future<void> close() async => requestClose();

  @override
  Future<void> retryClose() => close();
}

final class _DemoDirectoryChangeSignal {
  _DemoDirectoryChangeSignal(this._transport, {this.threadId}) {
    _transport._directoryListeners.add(_changed);
  }

  final DemoStudioTransport _transport;
  final String? threadId;
  Completer<void>? _wake;
  bool _dirty = true;
  bool _closed = false;

  void _changed(List<String> threadIds) {
    if (threadId != null && !threadIds.contains(threadId)) return;
    _dirty = true;
    _wake?.complete();
    _wake = null;
  }

  Future<bool> next() async {
    while (!_dirty && !_closed) {
      await (_wake ??= Completer<void>()).future;
    }
    _dirty = false;
    return !_closed;
  }

  void requestClose() {
    if (_closed) return;
    _closed = true;
    _transport._directoryListeners.remove(_changed);
    _wake?.complete();
    _wake = null;
  }

  Future<void> close() async => requestClose();

  Future<void> retryClose() => close();
}

List<String> _mcpObservationKey(McpScope scope) => switch (scope) {
  HostMcpScope() => const ['host'],
  SshMcpScope(:final sshAlias) => ['ssh', sshAlias],
};

extension on DemoStudioTransport {
  void _notifyDirectoryListeners(List<String> threadIds) {
    if (_runtimeExiting) return;
    for (final notify in _directoryListeners.toList()) {
      notify(threadIds);
    }
  }

  void _publishObservation(String id, [List<String> key = const []]) {
    if (_runtimeExiting) return;
    if (id == SettingsConfigRequest.id) {
      _notifyAccountObservations(
        (target) =>
            target is AccountSummariesTarget ||
            target is AccountDetailTarget ||
            target is ChatGptLoginTarget,
      );
    } else if (id == ModelCatalogRequest.id) {
      _notifyAccountObservations((target) => target is AccountModelsTarget);
    }
    final listeners =
        _observationListeners[encodeObservationResourceKey(id, key)];
    if (listeners == null) return;
    for (final notify in listeners.toList()) {
      notify();
    }
  }

  ObservationSource _openStudioObservation(
    ObservationRequest request,
    ClientResourceId resourceId,
  ) {
    _ensureDemoRunning();
    return switch (request) {
      ProjectDirectoryRequest() => _listenSnapshot<ProjectDirectoryState>(
        resourceId,
        request.exportId,
        const [],
        () => _demoProjectDirectory(),
        (value) => value.revision,
      ),
      AgentDirectoryRequest() => _listenSnapshot<AgentDirectoryState>(
        resourceId,
        request.exportId,
        const [],
        () => _demoAgentDirectory(),
        (value) => value.revision,
      ),
      SessionAgentsRequest(:final sessionId) =>
        _listenSnapshot<SessionAgentsState>(
          resourceId,
          request.exportId,
          [sessionId],
          () => SessionAgentsState(
            sessionId,
            _demoAgentDirectory(sessionId: sessionId),
          ),
          (value) => value.directory.revision,
        ),
      SettingsConfigRequest() => _listenSnapshot<SettingsConfigState>(
        resourceId,
        request.exportId,
        const [],
        () => SettingsConfigState(_demoSettingsState()),
        (value) => value.snapshot.revision,
      ),
      ModelCatalogRequest() => _listenSnapshot<ModelCatalogState>(
        resourceId,
        request.exportId,
        const [],
        () => ModelCatalogState(_demoSettingsState()),
        (value) => value.snapshot.modelCatalogRevision,
      ),
      McpCatalogRequest(:final scope) => _listenSnapshot<McpCatalogSnapshot>(
        resourceId,
        request.exportId,
        _mcpObservationKey(scope),
        () => _demoMcpCatalog(scope),
        (value) => value.revision,
      ),
      ThreadMcpRequest(:final threadId) =>
        _listenSnapshot<ThreadMcpStateSnapshot>(
          resourceId,
          request.exportId,
          [threadId],
          () => _demoThreadMcp(threadId),
          (value) => value.generation,
        ),
      ThreadLspRequest(:final threadId) =>
        _listenSnapshot<ThreadLspStateSnapshot>(
          resourceId,
          request.exportId,
          [threadId],
          () => _demoThreadLsp(threadId),
          (value) => value.revision,
        ),
      LspRequest() => _listenSnapshot<LspStateSnapshot>(
        resourceId,
        request.exportId,
        const [],
        () => _demoLspState(),
        (value) => value.revision,
      ),
      SkillsRequest(:final workspaceId) => _listenSnapshot<SkillsStateSnapshot>(
        resourceId,
        request.exportId,
        [workspaceId],
        () => _demoSkillsState(workspaceId, _skillsRevision),
        (value) => value.revision,
      ),
      ThreadModeCatalogRequest() => _listenSnapshot<ThreadModeCatalogView>(
        resourceId,
        request.exportId,
        const [],
        () => _demoThreadModeCatalog(),
        (value) => value.revision,
      ),
      SessionCostsRequest(:final rootThreadId) =>
        _listenSnapshot<SessionCostsStateView>(
          resourceId,
          request.exportId,
          [rootThreadId],
          () => _demoSessionCosts(rootThreadId),
          (value) => value.revision,
        ),
      ChildInteractionsRequest(:final hostThreadId) =>
        _listenSnapshot<ChildInteractionsStateView>(
          resourceId,
          request.exportId,
          [hostThreadId],
          () => _demoChildInteractionsState(hostThreadId),
          (value) => value.state.revision,
        ),
      UpdaterRequest() => _listenSnapshot<UpdaterStateSnapshot>(
        resourceId,
        request.exportId,
        const [],
        () => _demoUpdaterState(),
        (value) => value.revision,
      ),
      PersistenceRequest() => _listenSnapshot<PersistenceStateSnapshot>(
        resourceId,
        request.exportId,
        const [],
        () => _demoPersistenceState(),
        (value) => value.revision,
      ),
      PersistenceQueueRequest() => _listenSnapshot<PersistenceQueueStateView>(
        resourceId,
        request.exportId,
        const [],
        () => _demoPersistenceQueueState(),
        (value) => value.revision,
      ),
      AgentProfilesRequest() => _listenSnapshot<AgentProfilesStateView>(
        resourceId,
        request.exportId,
        const [],
        () => readAgentProfilesStateSync(),
        (value) => value.revision,
      ),
      BotsRequest() => _listenSnapshot<BotsStateSnapshot>(
        resourceId,
        request.exportId,
        const [],
        () => _demoBotsState(),
        (value) => value.revision,
      ),

      _ => throw ArgumentError.value(
        request,
        'request',
        'Unsupported demo observation',
      ),
    };
  }

  ObservationSource _listenSnapshot<T extends Object>(
    ClientResourceId resourceId,
    String id,
    List<String> key,
    T Function() read,
    int Function(T) revision,
  ) {
    final resourceKey = encodeObservationResourceKey(id, key);
    ObservationRawFrame snapshot() {
      final value = read();
      return ObservationRawFrame.snapshot(
        stamp: ResourceStamp(
          resourceKey: resourceKey,
          ownerEpoch: _ownerEpoch,
          revision: revision(value),
        ),
        payload: value,
      );
    }

    final source = _DemoLatestSource(resourceId, snapshot());
    void notify() => source.publish(snapshot());
    final listeners = _observationListeners.putIfAbsent(resourceKey, () => {});
    listeners.add(notify);
    source.onClose = () {
      listeners.remove(notify);
      if (listeners.isEmpty) _observationListeners.remove(resourceKey);
    };
    if (lspActivityLoop && id == LspRequest.id) _startLspActivityLoop();
    return source;
  }
}

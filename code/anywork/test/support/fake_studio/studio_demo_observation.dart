part of 'studio_demo_api.dart';

typedef _Topic = StudioObservation;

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
      if (frame is ObservationRawDeleted) requestClose();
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
      if (frame is ObservationRawDeleted) requestClose();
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

extension on DemoStudioTransport {
  void _notifyDirectoryListeners(List<String> threadIds) {
    if (_runtimeExiting) return;
    for (final notify in _directoryListeners.toList()) {
      notify(threadIds);
    }
  }

  void _publishObservation(StudioObservation observation, [Object? key]) {
    if (_runtimeExiting) return;
    if (observation == _Topic.settingsConfig) {
      _notifyAccountObservations(
        (target) =>
            target is AccountSummariesTarget ||
            target is AccountDetailTarget ||
            target is ChatGptLoginTarget,
      );
    } else if (observation == _Topic.modelCatalog) {
      _notifyAccountObservations((target) => target is AccountModelsTarget);
    }
    final listeners =
        _observationListeners[observation.requestFor(key).resourceKey];
    if (listeners == null) return;
    for (final notify in listeners.toList()) {
      notify();
    }
  }

  ObservationSource _openStudioObservation(
    ObservationRequest<Object?> request,
    ClientResourceId resourceId,
  ) {
    _ensureDemoRunning();
    final observation = _Topic.of(request);
    final resourceKey = request.resourceKey;
    String id() => request.key as String;
    ObservationSource listenFrames(ObservationRawFrame Function() frame) {
      final baseline = frame();
      final source = _DemoLatestSource(resourceId, baseline);
      if (baseline is! ObservationRawDeleted) {
        final listeners = _observationListeners.putIfAbsent(
          resourceKey,
          () => {},
        );
        void notify() => source.publish(frame());
        listeners.add(notify);
        source.onClose = () {
          listeners.remove(notify);
          if (listeners.isEmpty) _observationListeners.remove(resourceKey);
        };
      }
      return source;
    }

    ObservationSource listen<T extends Object>(
      T Function() read,
      int Function(T) revision,
    ) => listenFrames(() {
      final value = read();
      return _observationSnapshot(resourceKey, revision(value), value);
    });

    final source = switch (observation) {
      _Topic.agentStatistics => _DemoLatestSource(
        resourceId,
        _agentStatisticsFrame(request),
      ),
      _Topic.tokenSpeed => _DemoLatestSource(
        resourceId,
        _tokenSpeedFrame(request),
      ),
      _Topic.recoveryState => listen(
        () => _recovery,
        (value) => value.revision,
      ),
      _Topic.projectDirectory => listen(
        _demoProjectDirectory,
        (value) => value.revision,
      ),
      _Topic.agentDirectory => listen(
        _demoAgentDirectory,
        (value) => value.revision,
      ),
      _Topic.sessionAgents => listen(
        () => SessionAgentsState(id(), _demoAgentDirectory(sessionId: id())),
        (value) => value.directory.revision,
      ),
      _Topic.settingsConfig => listen(
        () => SettingsConfigState(_demoSettingsState()),
        (value) => value.snapshot.revision,
      ),
      _Topic.modelCatalog => listen(
        () => ModelCatalogState(_demoSettingsState()),
        (value) => value.snapshot.modelCatalogRevision,
      ),
      _Topic.mcpCatalog => listen(
        () => _demoMcpCatalog(request.key as McpScope),
        (value) => value.revision,
      ),
      _Topic.threadMcp => listen(
        () => _demoThreadMcp(id()),
        (value) => value.generation,
      ),
      _Topic.threadLsp => listen(
        () => _demoThreadLsp(id()),
        (value) => value.revision,
      ),
      _Topic.lsp => listen(_demoLspState, (value) => value.revision),
      _Topic.skills => listen(
        () => _demoSkillsState(id(), _skillsRevision),
        (value) => value.revision,
      ),
      _Topic.threadModeCatalog => listen(
        _demoThreadModeCatalog,
        (value) => value.revision,
      ),
      _Topic.sessionCosts => listenFrames(
        () => _sessionCostsFrame(id(), resourceKey),
      ),
      _Topic.childInteractions => listen(
        () => _demoChildInteractionsState(id()),
        (value) => value.state.revision,
      ),
      _Topic.updater => listen(_demoUpdaterState, (value) => value.revision),
      _Topic.persistence => listen(
        _demoPersistenceState,
        (value) => value.revision,
      ),
      _Topic.persistenceQueue => listen(
        _demoPersistenceQueueState,
        (value) => value.revision,
      ),
      _Topic.agentProfiles => listen(
        readAgentProfilesStateSync,
        (value) => value.revision,
      ),
      _Topic.bots => listen(_demoBotsState, (value) => value.revision),
    };
    if (lspActivityLoop && observation == _Topic.lsp) _startLspActivityLoop();
    return source;
  }

  ObservationRawFrame _agentStatisticsFrame(
    ObservationRequest<Object?> request,
  ) {
    final key = request.key as AgentKey;
    final snapshot = DemoAgentStatisticsPort.buildFixtureSnapshot(
      key,
      readRuntime: statisticsRuntime,
      ownerEpoch: _ownerEpoch,
    );
    if (snapshot == null) {
      return _observationDeleted(request.resourceKey);
    }
    return _observationSnapshot(
      request.resourceKey,
      snapshot.revision,
      snapshot,
    );
  }

  ObservationRawFrame _tokenSpeedFrame(ObservationRequest<Object?> request) {
    final key = request.key as AgentKey;
    final speed = DemoAgentStatisticsPort.fixtureOutputSpeed(key);
    if (speed == null || statisticsRuntime(key.agentId) == null) {
      return _observationDeleted(request.resourceKey);
    }
    return _observationSnapshot(
      request.resourceKey,
      1,
      TokenSpeedSnapshot(
        tokensPerSecond: speed,
        source: TokenSpeedSource.lastCompleted,
        evidence: StatisticsEvidence.measured,
      ),
    );
  }

  ObservationRawFrame _sessionCostsFrame(String sessionId, String resourceKey) {
    if (_deletedCostSessions.contains(sessionId)) {
      return _observationDeleted(resourceKey);
    }
    final value = _demoSessionCosts(sessionId);
    if (value != null) {
      return _observationSnapshot(resourceKey, _threadDirectoryRevision, value);
    }
    throw StudioFailure(
      code: StudioFailureCode.notFound,
      message: 'Unknown demo session $sessionId',
      retryable: false,
      correlationId: 'demo-session-costs',
    );
  }

  ObservationRawFrame _observationDeleted(String key) =>
      ObservationRawFrame.deleted(
        stamp: (resourceKey: key, ownerEpoch: _ownerEpoch, revision: null),
      );

  ObservationRawFrame _observationSnapshot(
    String key,
    int revision,
    Object payload,
  ) => ObservationRawFrame.snapshot(
    stamp: ResourceStamp(
      resourceKey: key,
      ownerEpoch: _ownerEpoch,
      revision: revision,
    ),
    payload: payload,
  );
}

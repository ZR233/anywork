/// The ordinary Studio observation contract, shared by production and demo.
library;

import 'models.dart';
import 'src/observation/observation_binding.dart';
import 'statistics.dart'
    show AgentKey, AgentStatisticsSnapshot, TokenSpeedSnapshot;

export 'src/observation/observation_binding.dart' show ObservationRequest;

enum StudioObservation {
  agentStatistics('statistics.agent.v1'),
  tokenSpeed('statistics.token_speed.v1'),
  recoveryState('recovery.state.v1'),
  projectDirectory('studio.project_directory.v1'),
  agentDirectory('studio.agent_directory.v1'),
  sessionAgents('studio.session_agents.v1'),
  settingsConfig('config.settings.v1'),
  modelCatalog('config.model_catalog.v1'),
  mcpCatalog('config.mcp_catalog.v1'),
  threadMcp('studio.thread_mcp.v1'),
  threadLsp('studio.thread_lsp.v1'),
  lsp('studio.lsp.v1'),
  skills('studio.skills.v1'),
  threadModeCatalog('config.thread_mode_catalog.v1'),
  sessionCosts('studio.session_costs.v1'),
  childInteractions('studio.child_interactions.v1'),
  updater('studio.updater.v1'),
  persistence('studio.persistence.v1'),
  persistenceQueue('studio.persistence_queue.v1'),
  agentProfiles('config.agent_profiles.v1'),
  bots('studio.bots.v1');

  const StudioObservation(this.exportId);
  final String exportId;

  static final _byExportId = {
    for (final observation in values) observation.exportId: observation,
  };

  /// Dispatches the shared request; scoped keys keep their SDK type.
  static StudioObservation of(ObservationRequest<Object?> request) =>
      _byExportId[request.exportId] ??
      (throw ArgumentError.value(
        request.exportId,
        'request',
        'unknown Studio observation',
      ));

  /// Builds the same validated request as the SDK observer.
  ObservationRequest<Object?> requestFor([Object? key]) =>
      _bindings[this]!.requestFor(key);

  ObservationBinding<Object> _createBinding() => switch (this) {
    agentStatistics => scopedBinding<AgentKey, AgentStatisticsSnapshot>(
      id: exportId,
      normalize: (key) {
        _nonblank(key.sessionId);
        _nonblank(key.agentId);
        return key;
      },
      valueKey: (value) => value.agent,
      keyParts: (key) => [key.sessionId, key.agentId],
    ),
    tokenSpeed => scopedBinding<AgentKey, TokenSpeedSnapshot>(
      id: exportId,
      normalize: (key) {
        _nonblank(key.sessionId);
        _nonblank(key.agentId);
        return key;
      },
      keyParts: (key) => [key.sessionId, key.agentId],
    ),
    recoveryState => globalBinding<RecoveryStateSnapshot>(id: exportId),
    projectDirectory => globalBinding<ProjectDirectoryState>(id: exportId),
    agentDirectory => globalBinding<AgentDirectoryState>(id: exportId),
    sessionAgents => _byId<SessionAgentsState>((value) => value.sessionId),
    settingsConfig => globalBinding<SettingsConfigState>(id: exportId),
    modelCatalog => globalBinding<ModelCatalogState>(id: exportId),
    mcpCatalog => scopedBinding<McpScope, McpCatalogSnapshot>(
      id: exportId,
      normalize: (scope) {
        if (scope case SshMcpScope(:final sshAlias)) _nonblank(sshAlias);
        return scope;
      },
      valueKey: (value) => value.scope,
      keyParts: (scope) => switch (scope) {
        HostMcpScope() => ['host'],
        SshMcpScope(:final sshAlias) => ['ssh', sshAlias],
      },
    ),
    threadMcp => _byId<ThreadMcpStateSnapshot>((value) => value.threadId),
    threadLsp => _byId<ThreadLspStateSnapshot>((value) => value.threadId),
    lsp => globalBinding<LspStateSnapshot>(id: exportId),
    skills => _byId<SkillsStateSnapshot>((value) => value.workspaceId),
    threadModeCatalog => globalBinding<ThreadModeCatalogView>(id: exportId),
    sessionCosts => _byId<SessionCostsStateView>((value) => value.sessionId),
    childInteractions => _byId<ChildInteractionsStateView>(
      (value) => value.hostThreadId,
    ),
    updater => globalBinding<UpdaterStateSnapshot>(id: exportId),
    persistence => globalBinding<PersistenceStateSnapshot>(id: exportId),
    persistenceQueue => globalBinding<PersistenceQueueStateView>(id: exportId),
    agentProfiles => globalBinding<AgentProfilesStateView>(id: exportId),
    bots => globalBinding<BotsStateSnapshot>(id: exportId),
  };

  ObservationBinding<T> _byId<T extends Object>(String Function(T) valueKey) =>
      scopedBinding<String, T>(
        id: exportId,
        keyParts: (key) => [key],
        normalize: _nonblank,
        valueKey: valueKey,
      );
}

String _nonblank(String key) {
  if (key.trim().isEmpty) throw ArgumentError('key must not be blank');
  return key;
}

final _bindings = {
  for (final observation in StudioObservation.values)
    observation: observation._createBinding(),
};

/// Canonical complete-state bindings. A transport only maps its native or
/// demo data to SDK snapshots; it does not declare key or value bindings.
List<ObservationBinding<Object>> createStudioObservationBindings() =>
    List.unmodifiable(_bindings.values);

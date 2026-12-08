import '../../../models.dart';
import '../../../observations.dart';
import '../../observation/observation_client.dart'
    show attachObservationProjection;
import '../anywork_client.dart';
import '../stores/domain_sync.dart';

/// Feeds existing canonical stores from typed observation leases. The
/// observation client owns sharing, transport, reconnection and retirement.
final class StudioChannels {
  StudioChannels(this._client);
  final AnyworkClient _client;

  ObservationLease<T> _project<T extends Object>(
    Object? key,
    void Function(T, ResourceStamp) accept, {
    void Function()? prepare,
    void Function(DomainSyncStatus)? transport,
    void Function()? retire,
  }) {
    final lease = _client.observe<T>(key);
    attachObservationProjection<T>(lease, () {
      prepare?.call();
      ResourceStamp? applied;
      return (state) {
        if ((state.value, state.stamp) case (final value?, final stamp?)
            when stamp != applied) {
          applied = stamp;
          accept(value, stamp);
        }
        transport?.call(DomainSyncStatus.fromObservation(state));
      };
    }, retire ?? () => transport?.call(const DomainSyncStatus()));
    return lease;
  }

  ObservationLease<ProjectDirectoryState> observeProjectDirectory() {
    return _project<ProjectDirectoryState>(null, (value, _) {
      if (_client.project.applyProjectDirectory(value))
        _client.reconcileSelectedProject();
    }, transport: (sync) => _client.project.applyProjectTransport(sync));
  }

  ObservationLease<AgentDirectoryState> observeAgentDirectory() {
    return _project<AgentDirectoryState>(null, (value, _) {
      _client.project.applyAgentDirectory(value);
    }, transport: (sync) => _client.project.applyAgentTransport(sync));
  }

  ObservationLease<SessionAgentsState> observeSessionAgents(String sessionId) {
    return _project<SessionAgentsState>(
      sessionId,
      (value, _) {
        _client.applySessionAgents(sessionId, value.directory);
      },
      prepare: () => _client.admitSessionAgents(sessionId),
      transport: (sync) => _client.applySessionAgentsTransport(sessionId, sync),
      retire: () => _client.retireSessionAgents(sessionId),
    );
  }

  ObservationLease<SettingsConfigState> observeSettingsConfig() {
    return _project<SettingsConfigState>(null, (value, _) {
      _client.acceptSettingsSnapshot(
        value.snapshot,
        scope: SettingsMergeScope.configOnly,
      );
    }, transport: (sync) => _client.settings.applyConfigTransport(sync));
  }

  ObservationLease<ModelCatalogState> observeModelCatalog() {
    return _project<ModelCatalogState>(null, (value, _) {
      _client.acceptSettingsSnapshot(
        value.snapshot,
        scope: SettingsMergeScope.catalogOnly,
      );
    });
  }

  ObservationLease<McpCatalogSnapshot> observeMcpCatalog(McpScope scope) {
    return _project<McpCatalogSnapshot>(
      scope,
      (value, _) => _client.mcpCatalog(scope).apply(value),
      prepare: () => _client.mcpCatalog(scope),
      transport: (sync) => _client.mcpCatalog(scope).applyTransport(sync),
    );
  }

  ObservationLease<ThreadMcpStateSnapshot> observeThreadMcp(String threadId) {
    return _project<ThreadMcpStateSnapshot>(
      threadId,
      (value, _) => _client.threadMcp(threadId).apply(value),
      prepare: () => _client.threadMcp(threadId),
      transport: (sync) => _client.threadMcp(threadId).applyTransport(sync),
    );
  }

  ObservationLease<ThreadLspStateSnapshot> observeThreadLsp(String threadId) {
    return _project<ThreadLspStateSnapshot>(
      threadId,
      (value, _) => _client.threadLsp(threadId).apply(value),
      prepare: () => _client.threadLsp(threadId),
      transport: (sync) => _client.threadLsp(threadId).applyTransport(sync),
    );
  }

  ObservationLease<LspStateSnapshot> observeLsp() {
    return _project<LspStateSnapshot>(null, (value, _) {
      _client.lsp.apply(value);
    }, transport: (sync) => _client.lsp.applyTransport(sync));
  }

  ObservationLease<SkillsStateSnapshot> observeSkills(String workspaceId) {
    return _project<SkillsStateSnapshot>(
      workspaceId,
      (value, _) => _client.skills(workspaceId).apply(value),
      prepare: () => _client.skills(workspaceId),
      transport: (sync) => _client.skills(workspaceId).applyTransport(sync),
    );
  }

  ObservationLease<ThreadModeCatalogView> observeThreadModeCatalog() {
    return _project<ThreadModeCatalogView>(null, (value, _) {
      _client.modeCatalog.apply(value);
    }, transport: (sync) => _client.modeCatalog.applyTransport(sync));
  }

  ObservationLease<SessionCostsStateView> observeSessionCosts(
    String sessionId,
  ) {
    return _project<SessionCostsStateView>(
      sessionId,
      (value, stamp) {
        _client.applySessionCosts(value, stamp: stamp);
      },
      prepare: () => _client.sessionCosts(sessionId),
      transport: (sync) =>
          _client.existingSessionCosts(sessionId)?.applyTransport(sync),
      retire: () => _client.retireSessionCosts(sessionId),
    );
  }

  ObservationLease<ChildInteractionsStateView> observeChildInteractions(
    String hostThreadId,
  ) {
    return _project<ChildInteractionsStateView>(
      hostThreadId,
      (value, _) => _client.childInteractions(hostThreadId).accept(value),
      prepare: () => _client.childInteractions(hostThreadId),
      transport: (sync) =>
          _client.childInteractions(hostThreadId).applyTransport(sync),
    );
  }

  ObservationLease<UpdaterStateSnapshot> observeUpdater() {
    return _project<UpdaterStateSnapshot>(null, (value, _) {
      _client.updater.apply(value);
    }, transport: (sync) => _client.updater.applyTransport(sync));
  }

  ObservationLease<PersistenceStateSnapshot> observePersistence() {
    return _project<PersistenceStateSnapshot>(null, (value, _) {
      _client.persistence.applyState(value);
    }, transport: (sync) => _client.persistence.applyStateTransport(sync));
  }

  ObservationLease<PersistenceQueueStateView> observePersistenceQueue() {
    return _project<PersistenceQueueStateView>(null, (value, _) {
      _client.persistence.applyQueue(value);
    }, transport: (sync) => _client.persistence.applyQueueTransport(sync));
  }

  ObservationLease<AgentProfilesStateView> observeAgentProfiles() {
    return _project<AgentProfilesStateView>(null, (value, _) {
      _client.settings.applyAgentProfiles(value);
    }, transport: (sync) => _client.settings.applyAgentProfilesTransport(sync));
  }

  ObservationLease<BotsStateSnapshot> observeBots() {
    return _project<BotsStateSnapshot>(null, (value, _) {
      _client.bots.apply(value);
    }, transport: (sync) => _client.bots.applyTransport(sync));
  }
}

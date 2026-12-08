import 'dart:async';

import '../../../models.dart';
import '../../../observations.dart';
import '../../observation/observation_client.dart' show onObservationRelease;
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
    void Function(DomainSyncStatus)? transport,
    void Function()? retire,
  }) {
    final lease = _client.observe<T>(key);
    ResourceStamp? applied;
    void update(ObservationState<T> state) {
      if ((state.value, state.stamp) case (final value?, final stamp?)
          when stamp != applied) {
        applied = stamp;
        accept(value, stamp);
      }
      transport?.call(DomainSyncStatus.fromObservation(state));
    }

    var released = false;
    final watch = lease.state.watch(update);
    onObservationRelease(lease, () {
      released = true;
      watch.cancel();
      // Page leases can be released while Riverpod disposes providers.
      scheduleMicrotask(() {
        if (_client.observations.demandCount<T>(key) != 0) return;
        if (retire != null) {
          retire();
        } else {
          transport?.call(const DomainSyncStatus());
        }
      });
    });
    scheduleMicrotask(() {
      if (!released) update(lease.current);
    });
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
    _client.admitSessionAgents(sessionId);
    return _project<SessionAgentsState>(
      sessionId,
      (value, _) {
        _client.applySessionAgents(sessionId, value.directory);
      },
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
    final store = _client.mcpCatalog(scope);
    return _project<McpCatalogSnapshot>(scope, (value, _) {
      store.apply(value);
    }, transport: (sync) => store.applyTransport(sync));
  }

  ObservationLease<ThreadMcpStateSnapshot> observeThreadMcp(String threadId) {
    final store = _client.threadMcp(threadId);
    return _project<ThreadMcpStateSnapshot>(threadId, (value, _) {
      store.apply(value);
    }, transport: (sync) => store.applyTransport(sync));
  }

  ObservationLease<ThreadLspStateSnapshot> observeThreadLsp(String threadId) {
    final store = _client.threadLsp(threadId);
    return _project<ThreadLspStateSnapshot>(threadId, (value, _) {
      store.apply(value);
    }, transport: (sync) => store.applyTransport(sync));
  }

  ObservationLease<LspStateSnapshot> observeLsp() {
    return _project<LspStateSnapshot>(null, (value, _) {
      _client.lsp.apply(value);
    }, transport: (sync) => _client.lsp.applyTransport(sync));
  }

  ObservationLease<SkillsStateSnapshot> observeSkills(String workspaceId) {
    final store = _client.skills(workspaceId);
    return _project<SkillsStateSnapshot>(workspaceId, (value, _) {
      store.apply(value);
    }, transport: (sync) => store.applyTransport(sync));
  }

  ObservationLease<ThreadModeCatalogView> observeThreadModeCatalog() {
    return _project<ThreadModeCatalogView>(null, (value, _) {
      _client.modeCatalog.apply(value);
    }, transport: (sync) => _client.modeCatalog.applyTransport(sync));
  }

  ObservationLease<SessionCostsStateView> observeSessionCosts(
    String sessionId,
  ) {
    final store = _client.sessionCosts(sessionId);
    return _project<SessionCostsStateView>(
      sessionId,
      (value, stamp) {
        _client.applySessionCosts(value, stamp: stamp);
      },
      transport: (sync) => store.applyTransport(sync),
      retire: () => _client.retireSessionCosts(sessionId),
    );
  }

  ObservationLease<ChildInteractionsStateView> observeChildInteractions(
    String hostThreadId,
  ) {
    final store = _client.childInteractions(hostThreadId);
    return _project<ChildInteractionsStateView>(hostThreadId, (value, _) {
      store.accept(value);
    }, transport: (sync) => store.applyTransport(sync));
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

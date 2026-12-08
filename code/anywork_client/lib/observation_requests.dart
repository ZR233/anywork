/// Typed requests shared by observation transports, not UI consumers.
library;

import 'src/models/settings_models.dart' show McpScope;
import 'src/observation/observation_binding.dart';
import 'src/statistics/agent/domain/agent_statistics_models.dart' show AgentKey;

final class TokenSpeedRequest implements ObservationRequest {
  const TokenSpeedRequest(this.key);

  static const id = 'statistics.token_speed.v1';
  final AgentKey key;

  @override
  String get exportId => id;
}

final class RecoveryStateRequest implements ObservationRequest {
  const RecoveryStateRequest();

  static const id = 'recovery.state.v1';

  @override
  String get exportId => id;
}

final class ProjectDirectoryRequest implements ObservationRequest {
  const ProjectDirectoryRequest();

  static const id = 'studio.project_directory.v1';

  @override
  String get exportId => id;
}

final class AgentDirectoryRequest implements ObservationRequest {
  const AgentDirectoryRequest();

  static const id = 'studio.agent_directory.v1';

  @override
  String get exportId => id;
}

final class SessionAgentsRequest implements ObservationRequest {
  const SessionAgentsRequest(this.sessionId);

  static const id = 'studio.session_agents.v1';
  final String sessionId;

  @override
  String get exportId => id;
}

final class SettingsConfigRequest implements ObservationRequest {
  const SettingsConfigRequest();

  static const id = 'config.settings.v1';

  @override
  String get exportId => id;
}

final class ModelCatalogRequest implements ObservationRequest {
  const ModelCatalogRequest();

  static const id = 'config.model_catalog.v1';

  @override
  String get exportId => id;
}

final class McpCatalogRequest implements ObservationRequest {
  const McpCatalogRequest(this.scope);

  static const id = 'config.mcp_catalog.v1';
  final McpScope scope;

  @override
  String get exportId => id;
}

final class ThreadMcpRequest implements ObservationRequest {
  const ThreadMcpRequest(this.threadId);

  static const id = 'studio.thread_mcp.v1';
  final String threadId;

  @override
  String get exportId => id;
}

final class ThreadLspRequest implements ObservationRequest {
  const ThreadLspRequest(this.threadId);

  static const id = 'studio.thread_lsp.v1';
  final String threadId;

  @override
  String get exportId => id;
}

final class LspRequest implements ObservationRequest {
  const LspRequest();

  static const id = 'studio.lsp.v1';

  @override
  String get exportId => id;
}

final class SkillsRequest implements ObservationRequest {
  const SkillsRequest(this.workspaceId);

  static const id = 'studio.skills.v1';
  final String workspaceId;

  @override
  String get exportId => id;
}

final class ThreadModeCatalogRequest implements ObservationRequest {
  const ThreadModeCatalogRequest();

  static const id = 'config.thread_mode_catalog.v1';

  @override
  String get exportId => id;
}

final class SessionCostsRequest implements ObservationRequest {
  const SessionCostsRequest(this.rootThreadId);

  static const id = 'studio.session_costs.v1';
  final String rootThreadId;

  @override
  String get exportId => id;
}

final class ChildInteractionsRequest implements ObservationRequest {
  const ChildInteractionsRequest(this.hostThreadId);

  static const id = 'studio.child_interactions.v1';
  final String hostThreadId;

  @override
  String get exportId => id;
}

final class UpdaterRequest implements ObservationRequest {
  const UpdaterRequest();

  static const id = 'studio.updater.v1';

  @override
  String get exportId => id;
}

final class PersistenceRequest implements ObservationRequest {
  const PersistenceRequest();

  static const id = 'studio.persistence.v1';

  @override
  String get exportId => id;
}

final class PersistenceQueueRequest implements ObservationRequest {
  const PersistenceQueueRequest();

  static const id = 'studio.persistence_queue.v1';

  @override
  String get exportId => id;
}

final class AgentProfilesRequest implements ObservationRequest {
  const AgentProfilesRequest();

  static const id = 'config.agent_profiles.v1';

  @override
  String get exportId => id;
}

final class BotsRequest implements ObservationRequest {
  const BotsRequest();

  static const id = 'studio.bots.v1';

  @override
  String get exportId => id;
}

import 'package:anywork_client/models.dart';
import 'package:anywork_client/observation_composition.dart';
import 'package:anywork_client/observation_requests.dart';
import 'package:anywork_client/statistics.dart';

/// The public observation exports of both native and demo composition.
final observationBindings = List<ObservationBinding<Object>>.unmodifiable([
  scopedBinding<AgentKey, TokenSpeedSnapshot>(
    id: TokenSpeedRequest.id,
    delivery: ObservationDelivery.latest,
    normalize: (key) {
      if (key.sessionId.trim().isEmpty || key.agentId.trim().isEmpty) {
        throw ArgumentError('sessionId and agentId must be nonempty');
      }
      return key;
    },
    resourceKey: (key) => encodeObservationResourceKey(TokenSpeedRequest.id, [
      key.sessionId,
      key.agentId,
    ]),
    request: TokenSpeedRequest.new,
    decode: (value) => value as TokenSpeedSnapshot,
  ),
  globalBinding<RecoveryStateSnapshot>(
    id: RecoveryStateRequest.id,
    delivery: ObservationDelivery.latest,
    resourceKey: encodeObservationResourceKey(RecoveryStateRequest.id),
    request: RecoveryStateRequest.new,
    decode: (value) => value as RecoveryStateSnapshot,
  ),
  globalBinding<ProjectDirectoryState>(
    id: ProjectDirectoryRequest.id,
    delivery: ObservationDelivery.latest,
    resourceKey: encodeObservationResourceKey(ProjectDirectoryRequest.id),
    request: ProjectDirectoryRequest.new,
    decode: (value) => value as ProjectDirectoryState,
  ),
  globalBinding<AgentDirectoryState>(
    id: AgentDirectoryRequest.id,
    delivery: ObservationDelivery.latest,
    resourceKey: encodeObservationResourceKey(AgentDirectoryRequest.id),
    request: AgentDirectoryRequest.new,
    decode: (value) => value as AgentDirectoryState,
  ),
  scopedBinding<String, SessionAgentsState>(
    id: SessionAgentsRequest.id,
    delivery: ObservationDelivery.latest,
    normalize: _nonblankKey,
    resourceKey: (key) =>
        encodeObservationResourceKey(SessionAgentsRequest.id, [key]),
    request: SessionAgentsRequest.new,
    decode: (value) => value as SessionAgentsState,
  ),
  globalBinding<SettingsConfigState>(
    id: SettingsConfigRequest.id,
    delivery: ObservationDelivery.latest,
    resourceKey: encodeObservationResourceKey(SettingsConfigRequest.id),
    request: SettingsConfigRequest.new,
    decode: (value) => value as SettingsConfigState,
  ),
  globalBinding<ModelCatalogState>(
    id: ModelCatalogRequest.id,
    delivery: ObservationDelivery.latest,
    resourceKey: encodeObservationResourceKey(ModelCatalogRequest.id),
    request: ModelCatalogRequest.new,
    decode: (value) => value as ModelCatalogState,
  ),
  scopedBinding<McpScope, McpCatalogSnapshot>(
    id: McpCatalogRequest.id,
    delivery: ObservationDelivery.latest,
    normalize: (scope) {
      if (scope case SshMcpScope(:final sshAlias)) _nonblankKey(sshAlias);
      return scope;
    },
    resourceKey: (scope) =>
        encodeObservationResourceKey(McpCatalogRequest.id, switch (scope) {
          HostMcpScope() => ['host'],
          SshMcpScope(:final sshAlias) => ['ssh', sshAlias],
        }),
    request: McpCatalogRequest.new,
    decode: (value) => value as McpCatalogSnapshot,
  ),
  scopedBinding<String, ThreadMcpStateSnapshot>(
    id: ThreadMcpRequest.id,
    delivery: ObservationDelivery.latest,
    normalize: _nonblankKey,
    resourceKey: (key) =>
        encodeObservationResourceKey(ThreadMcpRequest.id, [key]),
    request: ThreadMcpRequest.new,
    decode: (value) => value as ThreadMcpStateSnapshot,
  ),
  scopedBinding<String, ThreadLspStateSnapshot>(
    id: ThreadLspRequest.id,
    delivery: ObservationDelivery.latest,
    normalize: _nonblankKey,
    resourceKey: (key) =>
        encodeObservationResourceKey(ThreadLspRequest.id, [key]),
    request: ThreadLspRequest.new,
    decode: (value) => value as ThreadLspStateSnapshot,
  ),
  globalBinding<LspStateSnapshot>(
    id: LspRequest.id,
    delivery: ObservationDelivery.latest,
    resourceKey: encodeObservationResourceKey(LspRequest.id),
    request: LspRequest.new,
    decode: (value) => value as LspStateSnapshot,
  ),
  scopedBinding<String, SkillsStateSnapshot>(
    id: SkillsRequest.id,
    delivery: ObservationDelivery.latest,
    normalize: _nonblankKey,
    resourceKey: (key) => encodeObservationResourceKey(SkillsRequest.id, [key]),
    request: SkillsRequest.new,
    decode: (value) => value as SkillsStateSnapshot,
  ),
  globalBinding<ThreadModeCatalogView>(
    id: ThreadModeCatalogRequest.id,
    delivery: ObservationDelivery.latest,
    resourceKey: encodeObservationResourceKey(ThreadModeCatalogRequest.id),
    request: ThreadModeCatalogRequest.new,
    decode: (value) => value as ThreadModeCatalogView,
  ),
  scopedBinding<String, SessionCostsStateView>(
    id: SessionCostsRequest.id,
    delivery: ObservationDelivery.latest,
    normalize: _nonblankKey,
    resourceKey: (key) =>
        encodeObservationResourceKey(SessionCostsRequest.id, [key]),
    request: SessionCostsRequest.new,
    decode: (value) => value as SessionCostsStateView,
  ),
  scopedBinding<String, ChildInteractionsStateView>(
    id: ChildInteractionsRequest.id,
    delivery: ObservationDelivery.latest,
    normalize: _nonblankKey,
    resourceKey: (key) =>
        encodeObservationResourceKey(ChildInteractionsRequest.id, [key]),
    request: ChildInteractionsRequest.new,
    decode: (value) => value as ChildInteractionsStateView,
  ),
  globalBinding<UpdaterStateSnapshot>(
    id: UpdaterRequest.id,
    delivery: ObservationDelivery.latest,
    resourceKey: encodeObservationResourceKey(UpdaterRequest.id),
    request: UpdaterRequest.new,
    decode: (value) => value as UpdaterStateSnapshot,
  ),
  globalBinding<PersistenceStateSnapshot>(
    id: PersistenceRequest.id,
    delivery: ObservationDelivery.latest,
    resourceKey: encodeObservationResourceKey(PersistenceRequest.id),
    request: PersistenceRequest.new,
    decode: (value) => value as PersistenceStateSnapshot,
  ),
  globalBinding<PersistenceQueueStateView>(
    id: PersistenceQueueRequest.id,
    delivery: ObservationDelivery.latest,
    resourceKey: encodeObservationResourceKey(PersistenceQueueRequest.id),
    request: PersistenceQueueRequest.new,
    decode: (value) => value as PersistenceQueueStateView,
  ),
  globalBinding<AgentProfilesStateView>(
    id: AgentProfilesRequest.id,
    delivery: ObservationDelivery.latest,
    resourceKey: encodeObservationResourceKey(AgentProfilesRequest.id),
    request: AgentProfilesRequest.new,
    decode: (value) => value as AgentProfilesStateView,
  ),
  globalBinding<BotsStateSnapshot>(
    id: BotsRequest.id,
    delivery: ObservationDelivery.latest,
    resourceKey: encodeObservationResourceKey(BotsRequest.id),
    request: BotsRequest.new,
    decode: (value) => value as BotsStateSnapshot,
  ),
]);

String _nonblankKey(String key) {
  if (key.trim().isEmpty) {
    throw ArgumentError.value(key, 'key', 'must not be blank');
  }
  return key;
}

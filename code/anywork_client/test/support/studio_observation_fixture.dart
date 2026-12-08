import 'package:anywork_client/observation_requests.dart';
import 'package:anywork_client/observation_composition.dart';

import 'dart:async';

import 'package:anywork_client/studio_client.dart';

final class TestObservationSource implements ObservationSource {
  TestObservationSource(this.resourceId, this.controller);

  @override
  final ClientResourceId resourceId;
  final StreamController<ObservationRawFrame> controller;
  late final _frames = StreamIterator(controller.stream);

  @override
  Future<ObservationRawFrame> next() async => await _frames.moveNext()
      ? _frames.current
      : const ObservationRawFrame.closed();

  final closeRequested = Completer<void>();
  final closeAcknowledged = Completer<void>();
  int closeCalls = 0;
  int retryCloseCalls = 0;
  Completer<void>? closeGate;
  Object? closeFailure;
  Future<void>? _cancelling;

  @override
  void requestClose() {
    if (closeRequested.isCompleted) return;
    closeRequested.complete();
    _cancelling = _frames.cancel();
    unawaited(controller.close());
  }

  @override
  Future<void> close() async {
    closeCalls++;
    requestClose();
    await closeGate?.future;
    if (closeFailure case final failure?) throw failure;
    await _cancelling;
    if (!closeAcknowledged.isCompleted) closeAcknowledged.complete();
  }

  @override
  Future<void> retryClose() {
    retryCloseCalls++;
    return close();
  }
}

String observationKey(ObservationRequest request) =>
    encodeObservationResourceKey(request.exportId, switch (request) {
      SessionAgentsRequest(:final sessionId) => [sessionId],
      McpCatalogRequest(:final scope) => switch (scope) {
        HostMcpScope() => ['host'],
        SshMcpScope(:final sshAlias) => ['ssh', sshAlias],
      },
      ThreadMcpRequest(:final threadId) => [threadId],
      ThreadLspRequest(:final threadId) => [threadId],
      SkillsRequest(:final workspaceId) => [workspaceId],
      SessionCostsRequest(:final rootThreadId) => [rootThreadId],
      ChildInteractionsRequest(:final hostThreadId) => [hostThreadId],

      _ => const [],
    });

ObservationRawFrame observationSnapshot(
  ObservationRequest request,
  Object value, [
  int? revision,
  String epoch = 'test-observation',
]) => ObservationRawFrame.snapshot(
  stamp: ResourceStamp(
    resourceKey: observationKey(request),
    ownerEpoch: epoch,
    revision:
        revision ??
        switch (value) {
          ProjectDirectoryState(:final revision) => revision,
          AgentDirectoryState(:final revision) => revision,
          SessionAgentsState(:final directory) => directory.revision,
          SettingsConfigState(:final snapshot) => snapshot.revision,
          ModelCatalogState(:final snapshot) => snapshot.modelCatalogRevision,
          McpCatalogSnapshot(:final revision) => revision,
          ThreadMcpStateSnapshot(:final generation) => generation,
          ThreadLspStateSnapshot(:final revision) => revision,
          LspStateSnapshot(:final revision) => revision,
          SkillsStateSnapshot(:final revision) => revision,
          ThreadModeCatalogView(:final revision) => revision,
          SessionCostsStateView(:final revision) => revision,
          ChildInteractionsStateView(:final state) => state.revision,
          UpdaterStateSnapshot(:final revision) => revision,
          PersistenceStateSnapshot(:final revision) => revision,
          PersistenceQueueStateView(:final revision) => revision,
          AgentProfilesStateView(:final revision) => revision,
          BotsStateSnapshot(:final revision) => revision,

          _ => throw ArgumentError.value(value, 'value'),
        },
  ),
  payload: value,
);

/// Compose a minimal product fixture for SDK store/command tests. Application
/// tests use the actual composition bindings instead.
ObservationClient composeTestStudioObservations(
  ObservationTransport transport,
  ClientScope scope, {
  ObservationTransport? recovery,
}) => composeObservationClient(
  bindings: [
    _global<ProjectDirectoryState>(
      ProjectDirectoryRequest.id,
      ProjectDirectoryRequest.new,
    ),
    _global<AgentDirectoryState>(
      AgentDirectoryRequest.id,
      AgentDirectoryRequest.new,
    ),
    _scoped<String, SessionAgentsState>(
      SessionAgentsRequest.id,
      SessionAgentsRequest.new,
    ),
    _global<SettingsConfigState>(
      SettingsConfigRequest.id,
      SettingsConfigRequest.new,
    ),
    _global<ModelCatalogState>(ModelCatalogRequest.id, ModelCatalogRequest.new),
    _scoped<McpScope, McpCatalogSnapshot>(
      McpCatalogRequest.id,
      McpCatalogRequest.new,
    ),
    _scoped<String, ThreadMcpStateSnapshot>(
      ThreadMcpRequest.id,
      ThreadMcpRequest.new,
    ),
    _scoped<String, ThreadLspStateSnapshot>(
      ThreadLspRequest.id,
      ThreadLspRequest.new,
    ),
    _global<LspStateSnapshot>(LspRequest.id, LspRequest.new),
    _scoped<String, SkillsStateSnapshot>(SkillsRequest.id, SkillsRequest.new),
    _global<ThreadModeCatalogView>(
      ThreadModeCatalogRequest.id,
      ThreadModeCatalogRequest.new,
    ),
    _scoped<String, SessionCostsStateView>(
      SessionCostsRequest.id,
      SessionCostsRequest.new,
    ),
    _scoped<String, ChildInteractionsStateView>(
      ChildInteractionsRequest.id,
      ChildInteractionsRequest.new,
    ),
    _global<UpdaterStateSnapshot>(UpdaterRequest.id, UpdaterRequest.new),
    _global<PersistenceStateSnapshot>(
      PersistenceRequest.id,
      PersistenceRequest.new,
    ),
    _global<PersistenceQueueStateView>(
      PersistenceQueueRequest.id,
      PersistenceQueueRequest.new,
    ),
    _global<AgentProfilesStateView>(
      AgentProfilesRequest.id,
      AgentProfilesRequest.new,
    ),
    _global<BotsStateSnapshot>(BotsRequest.id, BotsRequest.new),

    _global<RecoveryStateSnapshot>(
      RecoveryStateRequest.id,
      RecoveryStateRequest.new,
    ),
  ],
  transport: _FixtureTransport(transport, recovery),
  scope: scope,
  backoff: const ReconnectBackoff(baseDelay: Duration.zero),
);

ObservationBinding<T> _global<T extends Object>(
  String id,
  ObservationRequest Function() create,
) => globalBinding<T>(
  id: id,
  delivery: ObservationDelivery.latest,
  resourceKey: encodeObservationResourceKey(id),
  request: create,
  decode: (value) => value as T,
);

ObservationBinding<T> _scoped<K extends Object, T extends Object>(
  String id,
  ObservationRequest Function(K) create,
) => scopedBinding<K, T>(
  id: id,
  delivery: ObservationDelivery.latest,
  resourceKey: (key) => observationKey(create(key)),
  request: create,
  decode: (value) => value as T,
);

final class _FixtureTransport implements ObservationTransport {
  const _FixtureTransport(this.transport, this.recovery);
  final ObservationTransport transport;
  final ObservationTransport? recovery;
  @override
  Future<ObservationSource> open(
    ObservationRequest request, {
    required ClientResourceId resourceId,
  }) => (request is RecoveryStateRequest ? recovery ?? transport : transport)
      .open(request, resourceId: resourceId);
}

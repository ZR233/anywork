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

String observationKey(ObservationRequest<Object?> request) =>
    request.resourceKey;

ObservationRawSnapshot observationSnapshot(
  ObservationRequest<Object?> request,
  Object value, [
  int? revision,
  String epoch = 'test-observation',
]) => ObservationRawSnapshot(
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

/// Exercise the same canonical bindings as both application transports.
ObservationClient composeTestStudioObservations(
  ObservationTransport transport,
  ClientScope scope, {
  ObservationTransport? recovery,
}) => composeObservationClient(
  bindings: createStudioObservationBindings(),
  transport: _FixtureTransport(transport, recovery),
  scope: scope,
  backoff: const ReconnectBackoff(baseDelay: Duration.zero),
);

final class _FixtureTransport implements ObservationTransport {
  const _FixtureTransport(this.transport, this.recovery);
  final ObservationTransport transport;
  final ObservationTransport? recovery;
  @override
  Future<ObservationSource> open(
    ObservationRequest<Object?> request, {
    required ClientResourceId resourceId,
  }) =>
      (request.exportId == StudioObservation.recoveryState.exportId
              ? recovery ?? transport
              : transport)
          .open(request, resourceId: resourceId);
}

import 'support/recovery_observation.dart';
import 'support/studio_observation_fixture.dart';

import 'package:anywork_client/observation_requests.dart';
import 'package:anywork_client/observation_composition.dart';
import 'package:anywork_client/observations.dart'
    show
        ObservationKeyRejected,
        ObservationLease,
        ObservationPhase,
        ObservationProtocolMismatch;

import 'dart:async';

import 'package:anywork_client/studio_client.dart';
import 'package:test/test.dart';

final class _TopicTransport implements StudioTransport, ObservationTransport {
  _TopicTransport() : root = ClientScope(owner: 'topic-test') {
    ownerScope = root.child('transport');
    addTearDown(() async {
      expect((await root.close(budget: _budget())).complete, isTrue);
    });
  }

  final ClientScope root;
  late final ClientScope ownerScope;
  final List<_TopicSource> sources = [];
  final List<Completer<_TopicSource>> _opened = [];
  final threadLspResetRequests =
      <({String threadId, String bindingId, String serverId})>[];
  final threadLspResetStarted = Completer<void>();
  Completer<ThreadLspStateSnapshot>? threadLspResetResult;

  Future<_TopicSource> created(int index) {
    if (sources.length > index) return Future.value(sources[index]);
    while (_opened.length <= index) _opened.add(Completer());
    return _opened[index].future;
  }

  Future<_TopicSource> opened(int index) async {
    final source = await created(index);
    await source.listening.future;
    return source;
  }

  @override
  Future<ObservationSource> open(
    ObservationRequest<Object?> request, {
    required ClientResourceId resourceId,
  }) async {
    final source = _TopicSource(request, resourceId);
    final index = sources.length;
    sources.add(source);
    if (_opened.length > index) _opened[index].complete(source);
    return source;
  }

  @override
  Future<ThreadLspStateSnapshot> resetThreadLspServer({
    required String threadId,
    required String bindingId,
    required String serverId,
  }) {
    threadLspResetRequests.add((
      threadId: threadId,
      bindingId: bindingId,
      serverId: serverId,
    ));
    if (!threadLspResetStarted.isCompleted) {
      threadLspResetStarted.complete();
    }
    final result = threadLspResetResult;
    if (result == null) {
      throw StateError('Unexpected thread LSP reset without a result gate');
    }
    return result.future;
  }

  @override
  dynamic noSuchMethod(Invocation invocation) => throw UnsupportedError(
    'Unused fake topic capability: ${invocation.memberName}',
  );
}

/// The transport scope is the actual owner; the SDK sees only [_TopicPort].
final class _TopicSource implements ObservationSource {
  _TopicSource(this.topic, this.resourceId) {
    _frames = StreamController(sync: true, onListen: listening.complete);
    frames = _frames.stream.transform(
      StreamTransformer<_Delivery, ObservationRawFrame>.fromHandlers(
        handleData: (delivery, sink) {
          sink.add(delivery.frame);
          delivery.dispatched.complete();
        },
        handleDone: (sink) {
          consumerStopping.complete();
          // Native ACK and SDK consumer completion are independent barriers.
          unawaited(
            Future<void>.sync(() async {
              await consumerExitGate?.future;
              sink.close();
              consumerExited.complete();
            }),
          );
        },
      ),
    );
  }

  final ObservationRequest<Object?> topic;
  @override
  final ClientResourceId resourceId;
  late final StreamController<_Delivery> _frames;
  late final Stream<ObservationRawFrame> frames;
  late final _read = StreamIterator(frames);
  @override
  Future<ObservationRawFrame> next() async => await _read.moveNext()
      ? _read.current
      : const ObservationRawFrame.closed();
  final Completer<void> listening = Completer();
  final Completer<void> consumerStopping = Completer();
  final Completer<void> consumerExited = Completer();
  final Completer<void> cancellationStarted = Completer();
  final Completer<void> nativeAcknowledged = Completer();
  Completer<void>? cancellationGate;
  Completer<void>? consumerExitGate;
  Future<void>? _frameClosing;
  void Function()? onStop;
  Object? cancelFailure;
  int cancelCalls = 0;

  Future<void> emit(ObservationRawFrame frame) async {
    if (_frames.isClosed) return;
    final delivery = _Delivery(frame);
    _frames.add(delivery);
    // A dispatch is completed after the StreamIterator receives the frame, so
    // the real reducer runs before this method's caller resumes.
    await delivery.dispatched.future;
  }

  @override
  void requestClose() {
    final firstRequest = !_frames.isClosed;
    _frameClosing ??= _frames.close();
    unawaited(_read.cancel());
    if (firstRequest) onStop?.call();
  }

  @override
  Future<void> close() async {
    requestClose();
    if (!nativeAcknowledged.isCompleted) {
      cancelCalls++;
      if (!cancellationStarted.isCompleted) cancellationStarted.complete();
      await cancellationGate?.future;
      if (cancelFailure case final error?) throw error;
      nativeAcknowledged.complete();
    }
    // No SDK consumer is required for a late, never-delivered native handle.
    if (listening.isCompleted) await _frameClosing;
  }

  @override
  Future<void> retryClose() => close();
}

final class _Delivery {
  _Delivery(this.frame);
  final ObservationRawFrame frame;
  final Completer<void> dispatched = Completer();
}

ClientCloseBudget _budget() => ClientCloseBudget(const Duration(seconds: 2));

AnyworkClient _client(_TopicTransport transport, String clientId) {
  final client = AnyworkClient(
    transport: transport,
    clientId: clientId,
    scope: transport.root.child('client'),
    observations: composeTestStudioObservations(
      transport,
      transport.root.child('observations'),
      recovery: RecoveryObservationFixture(),
    ),
  );
  addTearDown(() async {
    expect((await client.close(budget: _budget())).complete, isTrue);
  });
  return client;
}

/// Minimal bootstrap facts so the real `bootstrap()` entry can run; every
/// resident topic subscription still goes through the real registry.
final class _BootstrapTopicTransport extends _TopicTransport {
  var epoch = 'epoch-boot';

  @override
  Future<StudioBootstrap> readBootstrap() async => StudioBootstrap(
    ownerEpoch: epoch,
    projectDirectory: ProjectDirectoryState(),
    threadDirectory: const ThreadDirectoryPage(rows: []),
    settingsState: SettingsStateSnapshot(),
    persistenceState: const PersistenceStateSnapshot.ready(),
  );
}

ChildInteractionSummary _hostedChildSummary(
  String hostThreadId,
  String childThreadId,
  int revision,
) => ChildInteractionSummary(
  childThreadId: childThreadId,
  interactionId: 'interaction-$childThreadId',
  kind: InteractionKind.userInput,
  revision: revision,
  interaction: PendingInteraction(
    id: 'interaction-$childThreadId',
    threadId: childThreadId,
    turnId: 'turn-$childThreadId',
    kind: InteractionKind.userInput,
    title: 'Question from $childThreadId',
    body: 'Hosted by $hostThreadId',
    revision: revision,
  ),
);

ObservationRawSnapshot _childEvent(
  String hostThreadId,
  int revision,
  List<ChildInteractionSummary> items,
) => observationSnapshot(
  StudioObservation.childInteractions.requestFor(hostThreadId),
  ChildInteractionsStateView(
    hostThreadId: hostThreadId,
    state: ReadyObservedResource(
      revision: revision,
      updatedAt: DateTime.now().millisecondsSinceEpoch,
      lastCheckedAt: null,
      value: ChildInteractionsData(items: items),
    ),
  ),
);

LspServerStateView _threadLspServer(LspServerState state) => LspServerStateView(
  id: 'same-server',
  displayName: 'same-server',
  configurationPath: null,
  phase: 'ready',
  state: state,
);

ObservationRawFrame _threadLspBaseline(ThreadLspStateSnapshot snapshot) =>
    observationSnapshot(
      StudioObservation.threadLsp.requestFor(snapshot.threadId),
      snapshot,
      snapshot.revision,
    );

ObservationRawFrame _threadLspEvent(ThreadLspStateSnapshot snapshot) =>
    observationSnapshot(
      StudioObservation.threadLsp.requestFor(snapshot.threadId),
      snapshot,
    );

SessionCostsStateView _costs(
  String sessionId,
  int ledgerRevision, {
  String? rootThreadId,
}) => SessionCostsStateView(
  sessionId: sessionId,
  rootAgentId: 'agent-for-$sessionId',
  rootThreadId: rootThreadId ?? 'root-thread-for-$sessionId',
  archived: false,
  ledgerRevision: ledgerRevision,
  statisticsPending: false,
  statisticsGap: false,
  cost: null,
);

void _testSharedProjection<T extends Object>(
  String label, {
  required ObservationLease<T> Function(AnyworkClient, String) project,
  required T Function(String, int) snapshot,
  required Object? Function(AnyworkClient, String) store,
  required int? Function(AnyworkClient, String) revision,
}) {
  for (final rawFirst in [false, true]) {
    test(
      '$label retires at last projection release (${rawFirst ? 'raw first' : 'projection first'})',
      () async {
        final transport = _TopicTransport();
        final client = _client(transport, 'mixed-$label');
        const id = 'session';
        final page = project(client, id);
        final sibling = project(client, id);
        final raw = client.observe<T>(id);
        final original = store(client, id);
        expect(original, isNotNull);
        final source = await transport.opened(0);

        Future<void> send(_TopicSource source, int next) => source.emit(
          observationSnapshot(source.topic, snapshot(id, next), next),
        );
        void expectResources(int count) {
          expect(client.observations.entryCount, count);
          expect(client.observations.openSourceCount, count);
        }

        await send(source, 1);
        expect(revision(client, id), 1);
        expect(raw.current.stamp?.revision, 1);
        await sibling.release();
        expect(store(client, id), same(original));

        if (rawFirst) {
          await raw.release();
          await send(source, 2);
          expect(revision(client, id), 2);
          expectResources(1);
          await page.release();
          await source.nativeAcknowledged.future;
          expectResources(0);
        } else {
          await page.release();
          expect(store(client, id), isNull);
          await send(source, 2);
          expect(raw.current.stamp?.revision, 2);
          expectResources(1);
        }
        expect(store(client, id), isNull);

        final returned = project(client, id);
        expect(store(client, id), isNotNull);
        expect(store(client, id), isNot(same(original)));
        final reopened = rawFirst ? await transport.opened(1) : source;
        await send(reopened, 3);
        expect(revision(client, id), 3);
        await returned.release();
        if (!rawFirst) await raw.release();
        await reopened.nativeAcknowledged.future;
        expectResources(0);
        expect(store(client, id), isNull);
        expect(transport.sources, hasLength(rawFirst ? 2 : 1));
        expect(transport.sources.map((it) => it.cancelCalls), everyElement(1));
      },
    );
  }
}

void main() {
  _testSharedProjection<SessionCostsStateView>(
    'session costs',
    project: (client, id) => client.channels.observeSessionCosts(id),
    snapshot: _costs,
    store: (client, id) => client.existingSessionCosts(id),
    revision: (client, id) => client.existingSessionCosts(id)?.state.revision,
  );
  _testSharedProjection<SessionAgentsState>(
    'session agents',
    project: (client, id) => client.channels.observeSessionAgents(id),
    snapshot: (id, revision) =>
        SessionAgentsState(id, AgentDirectoryState(revision: revision)),
    store: (client, id) => client.sessionAgentSource(id),
    revision: (client, id) => client.existingSessionAgents(id)?.revision,
  );

  test('rejected session projection installs no mirror', () async {
    final transport = _TopicTransport();
    final client = _client(transport, 'rejected-session-projection');
    expect(
      () => client.channels.observeSessionCosts(' '),
      throwsA(isA<ObservationKeyRejected>()),
    );
    expect(
      () => client.channels.observeSessionAgents(' '),
      throwsA(isA<ObservationKeyRejected>()),
    );
    expect(client.existingSessionCosts(' '), isNull);
    expect(client.sessionAgentSource(' '), isNull);
    expect(client.observations.entryCount, 0);
  });

  test(
    'cost reconnect adopts a lower revision from the new owner epoch',
    () async {
      final transport = _BootstrapTopicTransport();
      final client = _client(transport, 'cost-owner-epoch');
      client.applyBootstrap(await transport.readBootstrap());
      const sessionId = 'session';
      final topic = StudioObservation.sessionCosts.requestFor(sessionId);
      final lease = client.channels.observeSessionCosts(sessionId);
      final first = await transport.opened(0);

      final previous = _costs(sessionId, 30);
      final previousFrame = observationSnapshot(
        topic,
        previous,
        30,
        transport.epoch,
      );
      await first.emit(previousFrame);
      final mirror = client.existingSessionCosts(sessionId)!;
      expect(mirror.state.value, previous);

      transport.epoch = 'epoch-reopened';
      client.applyBootstrap(await transport.readBootstrap());
      client.applySessionCosts(previous, stamp: previousFrame.stamp);
      expect(mirror.state.loaded, isFalse);
      final second = await transport.opened(1);
      final current = _costs(sessionId, 1);
      await second.emit(
        observationSnapshot(topic, current, 1, transport.epoch),
      );
      expect(mirror.state.value, current);
      await lease.release();
    },
  );

  test('cost observation rejects another session even when its root thread matches the request', () async {
    final transport = _TopicTransport();
    final client = _client(transport, 'cost-session-key');
    const sessionId = 'requested-session';
    final lease = client.channels.observeSessionCosts(sessionId);
    final source = await transport.opened(0);
    await source.emit(
      observationSnapshot(
        source.topic,
        _costs('other-session', 1, rootThreadId: sessionId),
        1,
      ),
    );

    expect(lease.current.phase, ObservationPhase.failed);
    expect(lease.current.error, isA<ObservationProtocolMismatch>());
    expect(client.existingSessionCosts(sessionId)!.state.value, isNull);
    expect(client.existingSessionCosts('other-session'), isNull);
    await lease.release();
  });

  test('retiring cost demand releases one hundred scoped mirrors', () async {
    final transport = _TopicTransport();
    final client = _client(transport, 'repeated-cost-demand');
    for (var index = 0; index < 100; index++) {
      final sessionId = 'session-$index';
      final lease = client.channels.observeSessionCosts(sessionId);
      await transport.opened(index);
      expect(client.existingSessionCosts(sessionId), isNotNull);
      await lease.release();
      expect(client.existingSessionCosts(sessionId), isNull);
    }
    expect((await client.close(budget: _budget())).complete, isTrue);
  });

  test(
    'session cost topic updates saved usage completeness at the same amount',
    () async {
      final transport = _TopicTransport();
      final client = _client(transport, 'session-cost');
      const sessionId = 'session';
      const rootThreadId = 'root-thread';
      final topic = StudioObservation.sessionCosts.requestFor(sessionId);
      final lease = client.channels.observeSessionCosts(sessionId);
      final costs = client.existingSessionCosts(sessionId)!;
      final source = await transport.opened(0);
      const amount = CurrencyTotal(currency: 'USD', knownAmount: '0.25');

      await source.emit(
        observationSnapshot(
          topic,
          SessionCostsStateView(
            sessionId: sessionId,
            rootAgentId: 'root-agent',
            rootThreadId: rootThreadId,
            archived: false,
            ledgerRevision: 1,
            statisticsPending: false,
            statisticsGap: false,
            cost: SessionCostView(
              sessionId: sessionId,
              costs: CostSummary(
                standard: CostTotals(
                  amounts: [amount],
                  coverage: CostCoverage.empty,
                  completeness: CostCompleteness.complete,
                ),
                actual: CostTotals.empty,
              ),
            ),
          ),
          1,
        ),
      );
      expect(source.topic.key, sessionId);
      expect(costs.state.value?.sessionId, sessionId);
      expect(costs.state.value?.rootThreadId, rootThreadId);
      expect(client.existingSessionCosts(rootThreadId), isNull);
      final before = costs.state.value!.cost!;
      expect(before.costs.standard.completeness, CostCompleteness.complete);
      expect(before.costs.standard.amounts.single.knownAmount, '0.25');

      await source.emit(
        observationSnapshot(
          topic,
          const SessionCostsStateView(
            sessionId: sessionId,
            rootAgentId: 'root-agent',
            rootThreadId: rootThreadId,
            archived: false,
            ledgerRevision: 1,
            statisticsPending: false,
            statisticsGap: false,
            cost: SessionCostView(
              sessionId: sessionId,
              costs: CostSummary(
                standard: CostTotals(
                  amounts: [amount],
                  coverage: CostCoverage.empty,
                  completeness: CostCompleteness.partial,
                ),
                actual: CostTotals.empty,
              ),
            ),
          ),
          2,
        ),
      );
      final after = costs.state.value!;
      expect(costs.state.revision, 2);
      expect(after.cost!.costs.standard.completeness, CostCompleteness.partial);
      expect(after.cost!.costs.actual.completeness, CostCompleteness.empty);
      expect(after.cost!.costs.standard.amounts.single.knownAmount, '0.25');
      expect(after.cost, isNot(before));
      expect(after.statisticsPending, isFalse);
      expect(after.statisticsGap, isFalse);
      expect(after.ledgerRevision, 1);
      await lease.release();
      expect((await client.close(budget: _budget())).complete, isTrue);
    },
  );

  test(
    'scoped topic demand installs mirrors before the first native callback',
    () async {
      const sessionId = 'session';
      final transport = _TopicTransport();
      final client = _client(transport, 'scoped');
      expect(client.existingSkills('project'), isNull);
      expect(client.existingSessionCosts(sessionId), isNull);
      final skillsLease = client.channels.observeSkills('project');
      final summary = client.channels.observeSessionCosts(sessionId);
      final details = client.channels.observeSessionCosts(sessionId);
      final skills = client.existingSkills('project')!;
      final costs = client.existingSessionCosts(sessionId)!;
      expect(skills.state.loaded, isFalse);
      expect(costs.state.loaded, isFalse);
      final skillSource = await transport.opened(0);
      final costSource = await transport.opened(1);
      await skillSource.emit(
        observationSnapshot(
          StudioObservation.skills.requestFor('project'),
          SkillsStateSnapshot(
            workspaceId: 'project',
            configFingerprint: 'configured',
            catalogRevision: 2,
            skills: const ['skill'],
            warnings: const [],
            revision: 1,
          ),
          1,
        ),
      );
      await costSource.emit(
        observationSnapshot(
          StudioObservation.sessionCosts.requestFor(sessionId),
          _costs(sessionId, 3),
          3,
        ),
      );
      expect(client.existingSkills('project'), same(skills));
      expect(client.existingSessionCosts(sessionId), same(costs));
      expect(skills.state.value?.skills, ['skill']);
      expect(costs.state.revision, 3);
      await skillsLease.release();
      await summary.release();
      expect(client.existingSessionCosts(sessionId), same(costs));
      await details.release();
      expect(client.existingSessionCosts(sessionId), isNull);
      final reopened = client.channels.observeSessionCosts(sessionId);
      final newSource = await transport.opened(2);
      await newSource.emit(
        observationSnapshot(
          StudioObservation.sessionCosts.requestFor(sessionId),
          _costs(sessionId, 1),
          1,
        ),
      );
      expect(client.existingSessionCosts(sessionId), isNot(same(costs)));
      expect(client.existingSessionCosts(sessionId)!.state.revision, 1);
      await reopened.release();
      expect((await client.close(budget: _budget())).complete, isTrue);
    },
  );

  test('thread LSP late reset receipt cannot replace a newer empty binding snapshot', () async {
    final transport = _TopicTransport();
    final client = _client(transport, 'thread-lsp');
    final leaseA = client.channels.observeThreadLsp('thread-a');
    final leaseB = client.channels.observeThreadLsp('thread-b');
    final sourceA = await transport.opened(0);
    final sourceB = await transport.opened(1);
    final initialA = ThreadLspStateSnapshot(
      threadId: 'thread-a',
      revision: 10,
      bindingId: 'binding-a',
      servers: [
        _threadLspServer(const LspCheckingState(message: 'A initializing')),
      ],
    );
    final initialB = ThreadLspStateSnapshot(
      threadId: 'thread-b',
      revision: 4,
      bindingId: 'binding-b',
      servers: [
        _threadLspServer(
          const LspUnavailableState(
            checkedAt: 1,
            code: 'B',
            message: 'B unavailable',
            retryable: true,
          ),
        ),
      ],
    );
    await sourceA.emit(_threadLspBaseline(initialA));
    await sourceB.emit(_threadLspBaseline(initialB));
    final storeA = client.existingThreadLsp('thread-a')!;
    final storeB = client.existingThreadLsp('thread-b')!;
    expect(storeA.state.value, same(initialA));
    expect(storeB.state.value, same(initialB));
    expect(storeA.state.value!.servers.single.id, 'same-server');
    expect(storeB.state.value!.servers.single.id, 'same-server');

    final resetResult = Completer<ThreadLspStateSnapshot>();
    transport.threadLspResetResult = resetResult;
    final reset = client.directoryCommands.resetThreadLspServer(
      threadId: 'thread-a',
      bindingId: 'binding-a',
      serverId: 'same-server',
    );
    await transport.threadLspResetStarted.future;
    expect(transport.threadLspResetRequests, [
      (threadId: 'thread-a', bindingId: 'binding-a', serverId: 'same-server'),
    ]);

    final retiredA = const ThreadLspStateSnapshot(
      threadId: 'thread-a',
      revision: 12,
      bindingId: null,
      servers: [],
    );
    await sourceA.emit(_threadLspEvent(retiredA));
    expect(storeA.state.revision, 12);
    expect(storeA.state.value, same(retiredA));
    expect(storeB.state.value, same(initialB));

    final lateSuccess = ThreadLspStateSnapshot(
      threadId: 'thread-a',
      revision: 11,
      bindingId: 'binding-a',
      servers: [initialA.servers.single],
    );
    resetResult.complete(lateSuccess);
    expect(await reset, same(lateSuccess));
    expect(storeA.state.revision, 12);
    expect(storeA.state.value, same(retiredA));
    expect(storeA.state.value!.servers, isEmpty);
    expect(storeB.state.revision, 4);
    expect(storeB.state.value, same(initialB));

    await leaseA.release();
    await leaseB.release();
    expect(sourceA.cancelCalls, 1);
    expect(sourceB.cancelCalls, 1);
    expect((await client.close(budget: _budget())).complete, isTrue);
  });

  test(
    'child interactions topics are per-host mirrors with revision ordering',
    () async {
      final transport = _TopicTransport();
      final client = _client(transport, 'child-topics');
      expect(client.existingChildInteractions('host-a'), isNull);
      final leaseA = client.channels.observeChildInteractions('host-a');
      final storeA = client.existingChildInteractions('host-a')!;
      expect(storeA.state.canonical.loaded, isFalse);
      final sourceA = await transport.opened(0);
      // 无值基线只建立资源观察，不代表完整集合，也不能确认决议消失。
      await sourceA.emit(
        observationSnapshot(
          StudioObservation.childInteractions.requestFor('host-a'),
          ChildInteractionsStateView(
            hostThreadId: 'host-a',
            state: const UninitializedObservedResource(
              revision: 2,
              updatedAt: 123,
            ),
          ),
          2,
        ),
      );
      expect(storeA.state.canonical.loaded, isTrue);
      expect(storeA.state.hasCurrentBaseline, isFalse);
      expect(storeA.state.canonical.value?.state.value, isNull);
      expect(
        storeA.state.canonical.value!.confirmsDecision(
          childThreadId: 'child-1',
          interactionId: 'interaction-child-1',
          revision: 5,
        ),
        isFalse,
      );
      final decisionSummary = _hostedChildSummary('host-a', 'child-1', 5);
      await sourceA.emit(
        observationSnapshot(
          StudioObservation.childInteractions.requestFor('host-a'),
          ChildInteractionsStateView(
            hostThreadId: 'host-a',
            state: ReadyObservedResource(
              revision: 2,
              updatedAt: 456,
              lastCheckedAt: null,
              value: ChildInteractionsData(items: [decisionSummary]),
            ),
          ),
          3,
        ),
      );
      expect(storeA.state.hasCurrentBaseline, isTrue);
      expect(storeA.state.canonical.revision, 2);
      expect(
        storeA.state.canonical.value?.state.value?.items.single.interactionId,
        'interaction-child-1',
      );

      // 另一个宿主有独立镜像；互不覆盖。
      final leaseB = client.channels.observeChildInteractions('host-b');
      final storeB = client.existingChildInteractions('host-b')!;
      final sourceB = await transport.opened(1);
      await sourceB.emit(
        observationSnapshot(
          StudioObservation.childInteractions.requestFor('host-b'),
          ChildInteractionsStateView(
            hostThreadId: 'host-b',
            state: ReadyObservedResource(
              revision: 7,
              updatedAt: 789,
              lastCheckedAt: null,
              value: ChildInteractionsData(items: []),
            ),
          ),
          7,
        ),
      );
      expect(storeB.state.canonical.revision, 7);
      expect(storeB.state.hasCurrentBaseline, isTrue);
      expect(storeB.state.canonical.value?.state.value?.items, isEmpty);
      expect(
        storeB.state.canonical.value!.confirmsDecision(
          childThreadId: 'child-1',
          interactionId: 'interaction-child-1',
          revision: 5,
        ),
        isTrue,
        reason: '只有已知 Ready 空集合可以确认交互消失',
      );
      expect(storeA.state.canonical.revision, 2);

      // 旧 revision 事件被拒；新 revision 事件替换集合。
      await sourceA.emit(
        observationSnapshot(
          StudioObservation.childInteractions.requestFor('host-a'),
          _childEvent('host-a', 1, [
            _hostedChildSummary('host-a', 'child-1', 9),
          ]).payload,
          4,
        ),
      );
      expect(
        storeA.state.canonical.value?.state.value?.items.single.revision,
        5,
      );
      final nextCollection = _childEvent('host-a', 3, const []);
      await sourceA.emit(
        observationSnapshot(
          StudioObservation.childInteractions.requestFor('host-a'),
          nextCollection.payload,
          5,
        ),
      );
      expect(storeA.state.canonical.value?.state.value?.items, isEmpty);
      expect(storeA.state.canonical.revision, 3);

      // 同租约内的短暂滞后/重连只更新 sync：资格与集合身份保持不变。
      final canonicalBeforeLag = storeA.state.canonical;
      await sourceA.emit(const ObservationRawFrame.closed());
      expect(storeA.state.hasCurrentBaseline, isTrue);
      expect(
        identical(storeA.state.canonical.value, canonicalBeforeLag.value),
        isTrue,
        reason: '重连窗口保留同一集合对象',
      );
      expect(storeA.state.canonical.sync.phase, DomainSyncPhase.reconnecting);

      // 全部租约释放到 idle：撤销资格并推进观察代次，lastKnown 集合保留。
      final canonicalBeforeIdle = storeA.state.canonical;
      await leaseA.release();
      await leaseB.release();
      expect(sourceA.cancelCalls, 1);
      expect(sourceB.cancelCalls, 1);
      expect(client.observations.entryCount, 0);
      expect(storeA.state.hasCurrentBaseline, isFalse);
      expect(storeA.state.observationGeneration, 1);
      expect(storeA.state.canonical.sync.phase, DomainSyncPhase.idle);
      expect(
        identical(storeA.state.canonical.value, canonicalBeforeIdle.value),
        isTrue,
        reason: 'idle 只撤资格，不清 lastKnown 集合',
      );
      // 一个新的页面需求重订本域：更旧帧不得恢复资格或改变内容；同 revision
      // 的完整新基线恢复本代资格，且不重写 canonical 对象。
      final canonicalAtIdle = storeA.state.canonical;
      final thirdLease = client.channels.observeChildInteractions('host-a');
      // 滞后触发的自动重订在租约释放后不再建立；本次新需求即第二个真实源。
      final thirdSourceA = await transport.opened(2);
      await thirdSourceA.emit(
        observationSnapshot(
          StudioObservation.childInteractions.requestFor('host-a'),
          ChildInteractionsStateView(
            hostThreadId: 'host-a',
            state: ReadyObservedResource(
              revision: 1,
              updatedAt: 1001,
              lastCheckedAt: null,
              value: ChildInteractionsData(
                items: [_hostedChildSummary('host-a', 'child-9', 1)],
              ),
            ),
          ),
          1,
        ),
      );
      expect(storeA.state.hasCurrentBaseline, isFalse);
      expect(storeA.state.canonical.revision, 3);
      expect(storeA.state.canonical.value?.state.value?.items, isEmpty);
      await thirdSourceA.emit(
        observationSnapshot(
          StudioObservation.childInteractions.requestFor('host-a'),
          ChildInteractionsStateView(
            hostThreadId: 'host-a',
            state: ReadyObservedResource(
              revision: 3,
              updatedAt: 1002,
              lastCheckedAt: null,
              value: ChildInteractionsData(items: []),
            ),
          ),
          3,
        ),
      );
      expect(storeA.state.hasCurrentBaseline, isTrue);
      expect(
        identical(storeA.state.canonical.value, canonicalAtIdle.value),
        isTrue,
        reason: '等 revision 首帧只确认资格，不重写 canonical 集合值',
      );
      expect(storeA.state.canonical.revision, 3);
      await thirdLease.release();
      expect((await client.close(budget: _budget())).complete, isTrue);
    },
  );

  test('child interactions data freezes its items', () {
    final input = <ChildInteractionSummary>[
      _hostedChildSummary('host-a', 'child-1', 5),
    ];
    final view = ChildInteractionsStateView(
      hostThreadId: 'host-a',
      state: ReadyObservedResource(
        revision: 1,
        updatedAt: 123,
        lastCheckedAt: null,
        value: ChildInteractionsData(items: input),
      ),
    );
    input.clear();
    expect(view.state.value!.items, hasLength(1), reason: '数据构造边界复制输入列表');
    expect(
      () => view.state.value!.items.clear(),
      throwsUnsupportedError,
      reason: '读取到的列表不可变异',
    );
    expect(view.hostThreadId, 'host-a');
    expect(view.state.revision, 1);
  });

  test('leaving child interactions before baseline invalidates that observation once', () async {
    final transport = _TopicTransport();
    final client = _client(transport, 'child-before-baseline');
    const host = 'host-a';
    final lease = client.channels.observeChildInteractions(host);
    final store = client.existingChildInteractions(host)!;
    final source = await transport.opened(0);

    expect(store.state.canonical.sync.phase, DomainSyncPhase.connecting);
    expect(store.state.observationGeneration, 0);
    await lease.release();
    await lease.release();
    expect(store.state.hasCurrentBaseline, isFalse);
    expect(store.state.observationGeneration, 1);
    expect(store.state.canonical.sync.phase, DomainSyncPhase.idle);
    expect(source.cancelCalls, 1);
  });

  test('closing the queue display idles only its projection while raw observation continues', () async {
    final transport = _BootstrapTopicTransport();
    final client = _client(transport, 'queue-display');
    await client.bootstrap();
    final store = client.persistence;
    expect(store.state.queueSync.phase, DomainSyncPhase.idle);
    expect(
      transport.sources.map((it) => StudioObservation.of(it.topic)),
      isNot(contains(StudioObservation.persistenceQueue)),
    );

    final raw = client.observe<PersistenceQueueStateView>();
    final source = await transport.opened(5);
    final lease = client.channels.observePersistenceQueue();
    expect(
      StudioObservation.of(source.topic),
      StudioObservation.persistenceQueue,
    );
    Future<void> send(int revision) => source.emit(
      observationSnapshot(
        source.topic,
        PersistenceQueueStateView(
          revision: revision,
          queue: const PersistenceQueueSnapshot.empty(),
        ),
        revision,
      ),
    );
    await send(1);
    expect(store.state.queueRevision, 1);
    expect(store.state.queueSync.phase, DomainSyncPhase.ready);

    await lease.release();
    expect(store.state.queueSync.phase, DomainSyncPhase.idle);
    await send(2);
    expect(raw.current.value?.revision, 2);
    expect(store.state.queueRevision, 1);
    expect(source.cancelCalls, 0);
    await raw.release();
    expect(source.cancelCalls, 1);
  });

  test(
    'bootstrap and project selection leave settings topics idle until visible',
    () async {
      final transport = _BootstrapTopicTransport();
      final client = _client(transport, 'boot');
      await client.bootstrap();
      client.selection.selectProject('project');
      expect(client.observations.demandCount<BotsStateSnapshot>(), 0);
      final scope = client.channels.observeBots();
      final source = await transport.opened(5);
      expect(
        source.topic,
        isA<ObservationRequest<Null>>().having(
          StudioObservation.of,
          "export",
          StudioObservation.bots,
        ),
      );
      await source.emit(
        observationSnapshot(
          StudioObservation.bots.requestFor(),
          BotsStateSnapshot(
            revision: 2,
            updatedAt: 1718000000,
            bots: [
              BotSnapshot(
                id: 'bot-boot',
                name: '启动机器人',
                workspaceId: 'project',
                appId: 'cli_boot',
                platform: BotPlatform.feishuChina,
                enabled: true,
                toolsEnabled: false,
                configRevision: 1,
                trustedOpenIds: const [],
                trustedChatIds: const [],
                connection: const BotConnectionDisabled(),
                credential: BotCredentialAvailability.missing,
                pairing: const [],
                canChangeAppId: true,
                createdAt: 1718000000,
                updatedAt: 1718000000,
              ),
            ],
          ),
          2,
        ),
      );
      expect(client.bots.state.loaded, isTrue);
      expect(client.bots.state.revision, 2);
      expect(client.bots.state.value?.bots.single.id, 'bot-boot');

      // Typed increments keep flowing into the canonical store.
      await source.emit(
        observationSnapshot(
          StudioObservation.bots.requestFor(),
          BotsStateSnapshot(revision: 3, updatedAt: 1718000001, bots: const []),
        ),
      );
      expect(client.bots.state.revision, 3);
      expect(client.bots.state.value?.bots, isEmpty);

      await scope.release();
      expect(client.observations.demandCount<BotsStateSnapshot>(), 0);
      expect(source.cancelCalls, 1);
      expect((await client.close(budget: _budget())).complete, isTrue);
    },
  );
}

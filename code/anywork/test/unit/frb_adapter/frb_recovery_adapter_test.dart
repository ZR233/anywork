import 'package:anywork/src/infrastructure/demo/studio_demo_api.dart'
    show DemoStudioTransport;
import 'package:flutter_riverpod/misc.dart' show ProviderListenable;
import 'package:anywork/src/infrastructure/frb/studio_api.dart';

import 'dart:async';

import 'package:anywork/src/app/app_composition.dart';
import 'package:anywork/src/app/app_graph.dart';
import 'package:anywork/src/infrastructure/frb/observation_bindings.dart';
import 'package:anywork/src/presentation/providers/typed_observation.dart';
import 'package:anywork/src/rust/api/studio/observation.dart';
import 'package:anywork/src/rust/api/studio/observation/types.dart';
import 'package:anywork/src/rust/api/studio/statistics/types/agent.dart';
import 'package:anywork/src/rust/frb_generated.dart' show RustLib, RustLibApi;
import 'package:anywork_client/observation_composition.dart';
import 'package:anywork_client/observation_requests.dart';
import 'package:anywork_client/observations.dart'
    show ObservationProtocolMismatch, ObservationKeyRejected;
import 'package:anywork_client/statistics.dart';
import 'package:flutter_riverpod/flutter_riverpod.dart';
import 'package:anywork/src/rust/api/studio/types/response.dart'
    as response_dto;
import 'package:anywork/src/rust/api/studio/types/runtime.dart' as runtime_dto;
import 'package:anywork_client/studio_client.dart';
import 'package:flutter_test/flutter_test.dart';

void main() {
  test(
    'production bindings reject ambiguous registrations and invalid keys',
    () async {
      final api = _Api();
      final graph = _nativeGraph(api);
      const agent = AgentKey(sessionId: 'session', agentId: 'agent');
      expect(
        () => graph.client.observe<TokenSpeedSnapshot>(),
        throwsA(isA<ObservationKeyRejected>()),
      );
      expect(
        () => graph.client.frames<TokenSpeedSnapshot>('agent'),
        throwsA(isA<ObservationKeyRejected>()),
      );
      expect(
        () => graph.client.subscribe<RecoveryStateSnapshot>(agent),
        throwsA(isA<ObservationKeyRejected>()),
      );
      expect(observationBindings, hasLength(20));
      final mcp = observationBindings.singleWhere(
        (binding) => binding.exportId == McpCatalogRequest.id,
      );
      expect(
        mcp.resourceKey(const HostMcpScope()),
        '["config.mcp_catalog.v1","host"]',
      );
      expect(
        mcp.resourceKey(const SshMcpScope(sshAlias: 'build/远端')),
        '["config.mcp_catalog.v1","ssh","build/远端"]',
      );

      final port = graph.client.transport as FrbStudioTransport;
      final scope = graph.scope.child('invalid-bindings');
      ObservationBinding<T> global<T extends Object>(String id) =>
          globalBinding<T>(
            id: id,
            delivery: ObservationDelivery.latest,
            resourceKey: id,
            request: RecoveryStateRequest.new,
            decode: (value) => value as T,
          );
      for (final duplicate in [
        global<_SpeedAlias>('other'),
        global<String>(TokenSpeedRequest.id),
      ]) {
        expect(
          () => composeObservationClient(
            bindings: [...observationBindings, duplicate],
            transport: port,
            scope: scope,
          ),
          throwsArgumentError,
        );
      }
      await expectLater(
        port.open(
          const _WrongRequest(),
          resourceId: const ClientResourceId('test', 0),
        ),
        throwsA(isA<ObservationProtocolMismatch>()),
      );
      expect(api.opens, 0);
    },
  );

  test(
    'FRB, AppGraph and Riverpod share typed updates without mixing agents',
    () async {
      final api = _Api();
      final graph = _nativeGraph(api);
      final container = ProviderContainer(
        overrides: [appGraphProvider.overrideWithValue(graph)],
      );
      addTearDown(container.dispose);
      const a = AgentKey(sessionId: 'session', agentId: 'first');
      const b = AgentKey(sessionId: 'session', agentId: 'second');
      final onA = _listen(container, observe<TokenSpeedSnapshot>(a));
      final onB = _listen(container, observe<TokenSpeedSnapshot>(b));
      final onRecovery = _listen(container, observe<RecoveryStateSnapshot>());
      final first = await api.speed(a).future;
      final second = await api.speed(b).future;
      final recovery = await api.recovery.future;
      first.emit(_speedFrame(a, 1, 45));
      second.emit(_speedFrame(b, 1, 18));
      recovery.emit(_recoveryFrame(1));
      expect((await onA.waitFor((s) => s.hasValue)).value!.tokensPerSecond, 45);
      expect((await onB.waitFor((s) => s.hasValue)).value!.tokensPerSecond, 18);
      expect((await onRecovery.waitFor((s) => s.hasValue)).value!.revision, 1);
      second.emit(_speedFrame(b, 2, 24));
      expect(
        (await onB.waitFor((s) => s.stamp?.revision == 2))
            .value!
            .tokensPerSecond,
        24,
      );
      expect(container.read(observe<TokenSpeedSnapshot>(a)).stamp?.revision, 1);
      expect(
        container.read(observe<TokenSpeedSnapshot>(b)).stamp?.ownerEpoch,
        'wire-owner',
      );

      await graph.client.directoryCommands.retryRecovery();
      expect(
        container.read(observe<RecoveryStateSnapshot>()).value!.revision,
        1,
        reason: 'the command response is not observation data',
      );
      recovery.emit(_recoveryFrame(2));
      expect(
        (await onRecovery.waitFor((s) => s.stamp?.revision == 2))
            .value!
            .revision,
        2,
      );
      expect(api.opens, 3);
    },
  );

  test(
    'wrong union variant retires the opened handle without reopening',
    () async {
      final api = _Api();
      final graph = _nativeGraph(api);
      const agent = AgentKey(sessionId: 'session', agentId: 'agent');
      final next = graph.client.subscribe<TokenSpeedSnapshot>(agent).first;
      final failed = expectLater(
        next,
        throwsA(isA<ObservationProtocolMismatch>()),
      );
      final handle = await api.speed(agent).future;
      final wrongValue = _recoveryFrame(1) as BridgeObservationFrame_Snapshot;
      handle.emit(
        BridgeObservationFrame.snapshot(
          stamp: _stamp(TokenSpeedRequest.id, 1, [
            agent.sessionId,
            agent.agentId,
          ]),
          value: wrongValue.value,
        ),
      );
      await failed;
      await handle.disposed.future;
      expect(api.opens, 1);
    },
  );

  test(
    'close starts during pending native next and retry retains its handle',
    () async {
      final api = _Api();
      final graph = _nativeGraph(api);
      const agent = AgentKey(sessionId: 'session', agentId: 'agent');
      final lease = graph.client.observe<TokenSpeedSnapshot>(agent);
      final handle = await api.speed(agent).future;
      await handle.readStarted.future;
      handle.closeGate = Completer<void>();
      handle.readJoinGate = Completer<void>();
      final release = lease.release();
      final failed = expectLater(
        release,
        throwsA(
          predicate(
            (Object error) => error.toString().contains('failed to close'),
          ),
        ),
      );
      await handle.closed.future;
      expect(handle.isReading, isTrue);
      expect(handle.disposed.isCompleted, isFalse);
      handle.readJoinGate!.complete();
      await handle.readJoined.future;
      handle.closeGate!.completeError(StateError('failed to close'));
      await failed;

      handle.closeGate = null;
      await lease.release();
      expect(handle.isReading, isFalse);
      expect(handle.disposed.isCompleted, isTrue);
      expect(handle.closeCalls, 2);
      expect(api.opens, 1);
    },
  );

  test('Demo uses the same typed observation and retry contract', () async {
    final graph = createDemoAppGraph();
    addTearDown(() async {
      await (graph.client.transport as DemoStudioTransport).beginRuntimeExit(
        remainingMs: 3000,
      );
      await _close(graph);
    });
    await graph.client.bootstrap();
    const main = AgentKey(sessionId: 'thread-main', agentId: 'thread-main');
    const alt = AgentKey(sessionId: 'thread-alt', agentId: 'thread-alt');
    expect(
      (await graph.client.subscribe<TokenSpeedSnapshot>(main).first)
          .tokensPerSecond,
      150,
    );
    expect(
      (await graph.client.subscribe<TokenSpeedSnapshot>(alt).first)
          .tokensPerSecond,
      86.4,
    );
    final revision = graph.client.recoverySnapshot!.revision;
    final update = graph.client.subscribe<RecoveryStateSnapshot>().firstWhere(
      (value) => value.revision > revision,
    );
    await graph.client.directoryCommands.retryRecovery();
    expect((await update).revision, revision + 1);
    expect(graph.client.recoverySnapshot!.revision, revision + 1);
  });

  test('recovery FRB frames preserve impact gates, inspection and unknown cleanup evidence', () async {
    final api = _Api();
    final graph = _nativeGraph(api);
    const cases =
        <
          (
            runtime_dto.BridgeWorktreeInspection,
            WorktreeInspection,
            String?,
            runtime_dto.BridgeRecoveryImpact,
            RecoveryIssueImpact,
          )
        >[
          (
            runtime_dto.BridgeWorktreeInspection.available,
            WorktreeInspection.available,
            null,
            runtime_dto.BridgeRecoveryImpact.advisory,
            RecoveryIssueImpact.advisory,
          ),
          (
            runtime_dto.BridgeWorktreeInspection.missing,
            WorktreeInspection.missing,
            null,
            runtime_dto.BridgeRecoveryImpact.executionBlocked,
            RecoveryIssueImpact.executionBlocked,
          ),
          (
            runtime_dto.BridgeWorktreeInspection.missing,
            WorktreeInspection.missing,
            'topic/kept',
            runtime_dto.BridgeRecoveryImpact.executionBlocked,
            RecoveryIssueImpact.executionBlocked,
          ),
          (
            runtime_dto.BridgeWorktreeInspection.identityMismatch,
            WorktreeInspection.identityMismatch,
            null,
            runtime_dto.BridgeRecoveryImpact.executionBlocked,
            RecoveryIssueImpact.executionBlocked,
          ),
          (
            runtime_dto.BridgeWorktreeInspection.unavailable,
            WorktreeInspection.unavailable,
            null,
            runtime_dto.BridgeRecoveryImpact.accessBlocked,
            RecoveryIssueImpact.accessBlocked,
          ),
        ];

    var revision = 0;
    for (final (
          wireInspection,
          expectedInspection,
          branch,
          wireImpact,
          expectedImpact,
        )
        in cases) {
      final issue = runtime_dto.BridgeStudioRecoveryIssueDto(
        id: 'worktree-recovery',
        scope: runtime_dto.BridgeRecoveryIssueScope.thread,
        category: expectedImpact == RecoveryIssueImpact.accessBlocked
            ? runtime_dto.BridgeRecoveryIssueCategory.storage
            : runtime_dto.BridgeRecoveryIssueCategory.repository,
        impact: wireImpact,
        availableActions: const [runtime_dto.BridgeRecoveryIssueAction.retry],
        threadId: 'thread-archive-1',
        detail: 'worktree inspection needs attention',
        worktree: runtime_dto.BridgeWorktreeRecoveryPreviewDto(
          inspection: wireInspection,
          ownerKind: runtime_dto.BridgeWorktreeOwner.session,
          ownerThreadId: 'thread-archive-1',
          leaseRevision: BigInt.from(9),
          state: 'preserved',
          repositoryRoot: '/projects/demo',
          path: '/projects/demo/.anywork/worktrees/thread-archive-1/session',
          branch: branch,
          baseCommit: 'base-commit',
          headCommit: null,
          dirty: expectedInspection == WorktreeInspection.available
              ? true
              : null,
          changedFiles: expectedInspection == WorktreeInspection.available
              ? const ['src/example.rs']
              : null,
          ignoredFiles: expectedInspection == WorktreeInspection.available
              ? const ['build/']
              : null,
        ),
      );
      final result = graph.client.subscribe<RecoveryStateSnapshot>().first;
      final handle = await api.recovery.future;
      handle.emit(_recoveryFrame(++revision, [issue]));
      final recovery = await result;
      await handle.disposed.future;
      api.recovery = Completer<_Handle>();
      final convertedIssue = recovery.values.single;
      expect(convertedIssue.impact, expectedImpact);
      expect(
        recoveryIssueBlockingAccess(
          recovery.values,
          workspaceId: null,
          threadId: 'thread-archive-1',
        ),
        expectedImpact == RecoveryIssueImpact.accessBlocked
            ? same(convertedIssue)
            : isNull,
      );
      expect(
        recoveryIssueBlockingExecution(
          recovery.values,
          workspaceId: null,
          threadId: 'thread-archive-1',
        ),
        expectedImpact == RecoveryIssueImpact.advisory
            ? isNull
            : same(convertedIssue),
      );
      expect(
        recoveryIssueBlockingExecution(
          recovery.values,
          workspaceId: null,
          threadId: 'healthy-root',
        ),
        isNull,
      );
      final worktree = convertedIssue.worktree!;
      expect(worktree.inspection, expectedInspection);
      if (expectedInspection == WorktreeInspection.available) {
        expect(worktree.dirty, isTrue);
        expect(worktree.changedFiles, ['src/example.rs']);
        expect(worktree.ignoredFiles, ['build/']);
      } else {
        expect(worktree.dirty, isNull);
        expect(worktree.changedFiles, isNull);
        expect(worktree.ignoredFiles, isNull);
      }
      expect(worktree.headCommit, isNull);
      expect(worktree.branch, branch);
      expect(
        worktree.path,
        '/projects/demo/.anywork/worktrees/thread-archive-1/session',
      );
      expect(convertedIssue.availableActions, [RecoveryIssueAction.retry]);
      expect(convertedIssue.canCleanup, isFalse);
    }
  });
}

typedef _SpeedAlias = TokenSpeedSnapshot;

final class _WrongRequest implements ObservationRequest {
  const _WrongRequest();

  @override
  String get exportId => TokenSpeedRequest.id;
}

Future<void> _close(AppGraph graph) async {
  final budget = ClientCloseBudget(const Duration(seconds: 3));
  final report = await graph.close(budget: budget);
  expect(
    report.complete,
    isTrue,
    reason: report.unresolved
        .map((issue) => '${issue.owner}: ${issue.reason}')
        .join('; '),
  );
  expect((await graph.closeLifecycleRoot(budget)).complete, isTrue);
}

AppGraph _nativeGraph(_Api api) {
  RustLib.initMock(api: api);
  addTearDown(RustLib.dispose);
  final graph = createProductionAppGraph();
  (graph.client.transport as FrbStudioTransport).runtime
      .debugOverrideInitialization(() async {});
  addTearDown(() => _close(graph));
  return graph;
}

LatestValue<T> _listen<T>(
  ProviderContainer container,
  ProviderListenable<T> target,
) {
  final states = LatestValue(container.read(target));
  final subscription = container.listen(
    target,
    (_, value) => states.publish(value),
  );
  addTearDown(() {
    subscription.close();
    states.close();
  });
  return states;
}

BridgeObservationStamp _stamp(
  String id,
  int revision, [
  List<String> parts = const [],
]) => BridgeObservationStamp(
  resourceKey: encodeObservationResourceKey(id, parts),
  ownerEpoch: 'wire-owner',
  revision: BigInt.from(revision),
);

BridgeObservationFrame _speedFrame(AgentKey key, int revision, double speed) =>
    BridgeObservationFrame.snapshot(
      stamp: _stamp(TokenSpeedRequest.id, revision, [
        key.sessionId,
        key.agentId,
      ]),
      value: BridgeObservationValue.tokenSpeed(
        BridgeTokenSpeedSnapshot(
          tokensPerSecond: speed,
          source: BridgeTokenSpeedSource.live,
        ),
      ),
    );

BridgeObservationFrame _recoveryFrame(
  int revision, [
  List<runtime_dto.BridgeStudioRecoveryIssueDto> issues = const [],
]) => BridgeObservationFrame.snapshot(
  stamp: _stamp(RecoveryStateRequest.id, revision),
  value: BridgeObservationValue.recoveryState(_recoveryValue(revision, issues)),
);

response_dto.BridgeRecoveryStateSnapshot _recoveryValue(
  int revision,
  List<runtime_dto.BridgeStudioRecoveryIssueDto> issues,
) => response_dto.BridgeRecoveryStateSnapshot.ready(
  resource: runtime_dto.BridgeReadyResource(
    revision: BigInt.from(revision),
    updatedAt: 1718000000,
  ),
  value: response_dto.BridgeRecoveryStateData(issues: issues),
);

final class _Api implements RustLibApi {
  Completer<_Handle> recovery = Completer();
  final _speeds = <AgentKey, Completer<_Handle>>{};
  int opens = 0;

  Completer<_Handle> speed(AgentKey agent) =>
      _speeds.putIfAbsent(agent, Completer<_Handle>.new);

  @override
  Future<BridgeObservationHandle> crateApiStudioObservationOpenObservation({
    required BridgeObservationRequest request,
  }) async {
    opens++;
    final opened = switch (request) {
      BridgeObservationRequest_TokenSpeed(:final field0) => speed(
        AgentKey(sessionId: field0.sessionId, agentId: field0.agentId),
      ),
      BridgeObservationRequest_RecoveryState() => recovery,
      _ => throw StateError('Unexpected test request: $request'),
    };
    final handle = _Handle();
    opened.complete(handle);
    return handle;
  }

  @override
  Future<response_dto.BridgeRecoveryStateSnapshot>
  crateApiStudioHandlersLifecycleRetryRecovery() async =>
      _recoveryValue(99, []);

  @override
  dynamic noSuchMethod(Invocation invocation) => super.noSuchMethod(invocation);
}

final class _Handle implements BridgeObservationHandle {
  final _frames = StreamController<BridgeObservationFrame>();
  late final _reads = StreamIterator(_frames.stream);
  final readStarted = Completer<void>();
  final closed = Completer<void>();
  final disposed = Completer<void>();
  Completer<void>? closeGate;
  Completer<void>? readJoinGate;
  final readJoined = Completer<void>();
  bool isReading = false;
  int closeCalls = 0;

  void emit(BridgeObservationFrame frame) => _frames.add(frame);

  @override
  Future<BridgeObservationFrame> next() async {
    expect(isReading, isFalse);
    isReading = true;
    if (!readStarted.isCompleted) readStarted.complete();
    try {
      return await _reads.moveNext()
          ? _reads.current
          : const BridgeObservationFrame.closed();
    } finally {
      isReading = false;
    }
  }

  @override
  Future<void> close() async {
    closeCalls++;
    if (!closed.isCompleted) closed.complete();
    // Rust seals and joins the read before reporting either an ACK or a
    // failure from the later source cleanup.
    final gate = closeGate;
    await readJoinGate?.future;
    await _reads.cancel();
    if (!readJoined.isCompleted) readJoined.complete();
    unawaited(_frames.close());
    await gate?.future;
  }

  @override
  bool get isDisposed => disposed.isCompleted;

  @override
  void dispose() => disposed.complete();
}

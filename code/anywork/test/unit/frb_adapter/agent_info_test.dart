import 'package:anywork/src/infrastructure/frb/studio_api.dart';
import 'package:anywork/src/rust/api/studio/types/acp_business.dart' as acp;
import 'package:anywork/src/rust/api/studio/types/agent_info.dart' as wire;
import 'package:anywork/src/rust/api/studio/types/thread_stream.dart' as native;
import 'package:anywork/src/rust/frb_generated.dart' show RustLibApi;
import 'package:anywork_client/acp_sessions.dart';
import 'package:anywork_client/studio_client.dart';
import 'package:flutter_test/flutter_test.dart';

import '../../support/frb_test_lifecycle.dart';

void main() {
  test(
    'FRB Native detail preserves ordered prompt blocks and path scope',
    () async {
      final api = _AgentInfoApi();
      final transport = TestFrbStudioTransport(mockApi: api);
      for (final paths in [
        null,
        <String>[],
        ['/workspace/lib'],
      ]) {
        api.native = _native(paths: paths);
        final info = await transport.readThreadAgentInfo('child');
        expect(info.modelRouteFrozen, isTrue);
        expect(info.modelRoute?.revision, 79);
        expect(info.prompt.mergedSystemPrompt, 'Base\n\nDeveloper');
        expect(info.prompt.origin, NativePromptOrigin.savedCurrent);
        expect(info.prompt.trustedBlocks.map((block) => block.label), [
          'Base',
          'Developer',
        ]);
        expect(
          info.prompt.userContextBlocks.single.path,
          '/workspace/AGENTS.md',
        );
        expect(info.workspace?.writablePaths, paths);
        expect(info.workspace?.readOnlyWithinProject, paths?.isEmpty == true);
        expect(info.metaRevision, 91);
        expect(info.snapshotAt, -1);
      }
      expect(api.threadIds, ['child', 'child', 'child']);
    },
  );

  test('FRB ACP detail preserves absent and explicit config lists', () async {
    final api = _AgentInfoApi();
    TestFrbStudioTransport(mockApi: api);
    final port = FrbAcpBusinessPort(ensureReady: () async {});
    final instance = (BigInt.one << 64) - BigInt.one;
    final target = AcpSessionTargetView(
      sessionId: 'product-session',
      agentId: 'product-agent',
      threadId: 'product-thread',
      instance: instance,
    );
    final options = List.generate(
      30,
      (i) => wire.BridgeAcpConfigOptionDetail(
        id: 'config-$i',
        name: 'Config $i',
        kind: 'select',
        currentValueId: 'low',
        currentValueLabel: 'Low',
        optionCount: i,
      ),
    );
    for (final (options, privateChannel) in [
      (null, true),
      (<wire.BridgeAcpConfigOptionDetail>[], false),
      (options, false),
    ]) {
      api.acpSnapshot = _acp(options: options, privateChannel: privateChannel);
      final info = await port.readAgentInfo(target);
      expect(info.reportedModel, isNull);
      expect(info.reportedThoughtLevel, isNull);
      expect(info.configOptions?.length, options?.length);
      if (options?.isNotEmpty == true) {
        expect(info.configOptions!.last.id, 'config-29');
        expect(info.configOptions!.last.optionCount, 29);
      }
      expect(
        info.hostInstructions.delivery,
        privateChannel
            ? AcpHostInstructionsDelivery.antigravitySystemPromptAppend
            : AcpHostInstructionsDelivery.promptAssistantContext,
      );
      expect(
        info.hostInstructions.state,
        privateChannel
            ? AcpHostInstructionsState.deliveredOnOpen
            : AcpHostInstructionsState.pendingFirstPrompt,
      );
      expect(info.latestTurnHostState?.workflowRevision, 125);
      expect(info.workspace?.protocolCwd, '/host/acp');
      expect(info.workspace?.businessWorkspaceRoot, '/remote/project');
      expect(info.hostMcp?.observedToolCalls, 5);
      expect(info.activeMcpServers, ['dart']);
    }
    expect(
      api.targets,
      List.filled(
        3,
        acp.BridgeAcpSessionTarget(
          sessionId: target.sessionId,
          agentId: target.agentId,
          threadId: target.threadId,
          instance: instance,
        ),
      ),
    );
  });

  test('FRB rejects unsigned counters that cannot fit a Dart int', () async {
    final overflow = BigInt.one << 63;
    final api = _AgentInfoApi()
      ..native = _native(charCount: overflow)
      ..acpSnapshot = _acp(contextSize: overflow);
    final transport = TestFrbStudioTransport(mockApi: api);
    final port = FrbAcpBusinessPort(ensureReady: () async {});
    final failure = throwsA(
      isA<StudioFailure>().having(
        (value) => value.code,
        'code',
        StudioFailureCode.overloaded,
      ),
    );
    await expectLater(transport.readThreadAgentInfo('child'), failure);
    await expectLater(
      port.readAgentInfo(
        AcpSessionTargetView(
          sessionId: 'session',
          agentId: 'agent',
          threadId: 'thread',
          instance: BigInt.one,
        ),
      ),
      failure,
    );
  });
}

wire.BridgeNativeAgentInfoSnapshot _native({
  List<String>? paths,
  BigInt? charCount,
}) => wire.BridgeNativeAgentInfoSnapshot(
  threadId: 'child',
  role: 'executor',
  isChild: true,
  modelRouteFrozen: true,
  modelRoute: native.BridgeThreadModelRouteSnapshot(
    accountId: 'account',
    modelId: 'model',
    revision: BigInt.from(79),
    available: true,
  ),
  workspace: wire.BridgeAgentWorkspaceSummary(
    mode: 'directory',
    writablePaths: paths,
    readOnlyWithinProject: paths?.isEmpty == true,
  ),
  prompt: wire.BridgeNativePromptInfo(
    status: wire.BridgeNativePromptStatus.available,
    origin: wire.BridgeNativePromptOrigin.savedCurrent,
    mergedSystemPrompt: 'Base\n\nDeveloper',
    charCount: charCount ?? BigInt.from(15),
    byteCount: BigInt.from(15),
    trustedBlocks: [
      wire.BridgePromptSourceBlock(
        kind: 'base',
        label: 'Base',
        content: 'Base',
        charCount: BigInt.from(4),
      ),
      wire.BridgePromptSourceBlock(
        kind: 'developer',
        label: 'Developer',
        content: 'Developer',
        charCount: BigInt.from(9),
      ),
    ],
    userContextBlocks: [
      wire.BridgePromptSourceBlock(
        kind: 'user',
        label: 'AGENTS.md',
        path: '/workspace/AGENTS.md',
        content: 'Context',
        charCount: BigInt.from(7),
      ),
    ],
  ),
  activeSkills: const [],
  activeMcpServers: const [],
  activeLspServers: const [],
  metaRevision: BigInt.from(91),
  snapshotAt: -1,
);

wire.BridgeAcpAgentInfoSnapshot _acp({
  bool privateChannel = false,
  List<wire.BridgeAcpConfigOptionDetail>? options,
  BigInt? contextSize,
}) => wire.BridgeAcpAgentInfoSnapshot(
  threadId: 'product-thread',
  role: 'root',
  isChild: false,
  accountId: 'account',
  connectionStatus: 'ready',
  isLive: true,
  activity: const acp.BridgeAcpSessionActivity.idle(),
  configOptions: options,
  contextSize: contextSize,
  hostInstructions: wire.BridgeAcpHostInstructionsInfo(
    delivery: privateChannel
        ? wire.BridgeAcpHostInstructionsDelivery.antigravitySystemPromptAppend
        : wire.BridgeAcpHostInstructionsDelivery.promptAssistantContext,
    state: privateChannel
        ? wire.BridgeAcpHostInstructionsState.deliveredOnOpen
        : wire.BridgeAcpHostInstructionsState.pendingFirstPrompt,
    charCount: BigInt.zero,
    byteCount: BigInt.zero,
  ),
  latestTurnHostState: wire.BridgeAcpLatestTurnHostState(
    content: '[Studio Host State]',
    workflowRevision: BigInt.from(125),
  ),
  workspace: const wire.BridgeAcpWorkspaceBindingSummary(
    isSshRemote: true,
    protocolCwd: '/host/acp',
    businessWorkspaceRoot: '/remote/project',
  ),
  hostMcp: wire.BridgeAcpHostMcpSummary(
    injected: true,
    transport: 'stdio',
    observedToolCalls: BigInt.from(5),
  ),
  activeMcpServers: const ['dart'],
  snapshotAt: 100,
);

final class _AgentInfoApi implements RustLibApi {
  late wire.BridgeNativeAgentInfoSnapshot native;
  late wire.BridgeAcpAgentInfoSnapshot acpSnapshot;
  final threadIds = <String>[];
  final targets = <acp.BridgeAcpSessionTarget>[];

  @override
  Future<wire.BridgeNativeAgentInfoSnapshot>
  crateApiStudioHandlersAgentInfoStudioReadThreadAgentInfo({
    required String threadId,
  }) async {
    threadIds.add(threadId);
    return native;
  }

  @override
  Future<wire.BridgeAcpAgentInfoSnapshot>
  crateApiStudioHandlersAgentInfoStudioReadAcpAgentInfo({
    required acp.BridgeAcpSessionTarget target,
  }) async {
    targets.add(target);
    return acpSnapshot;
  }

  @override
  dynamic noSuchMethod(Invocation invocation) =>
      throw UnsupportedError('Unexpected bridge call ${invocation.memberName}');
}

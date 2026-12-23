import 'package:anywork_client/acp_sessions.dart';
import 'package:anywork_client/lifecycle.dart';
import 'package:anywork_client/studio_client.dart';
import 'package:test/test.dart';

import 'support/acp_business_port.dart';
import 'support/timeline_transport.dart';

void main() {
  test(
    'Native read forwards thread identity without acquiring a feed',
    () async {
      final transport = _Transport();
      final client = AnyworkClient(
        transport: transport,
        scope: transport.lifecycleScope.child('agent-info'),
        clientId: 'agent-info',
      );
      final budget = ClientCloseBudget(const Duration(seconds: 5));
      addTearDown(() => transport.lifecycleScope.close(budget: budget));

      final writable = ['/project/lib'];
      final skills = [('review', 'project')];
      final blocks = [
        const PromptSourceBlock(
          kind: 'base',
          label: 'Base',
          content: 'Base instructions',
          charCount: 17,
        ),
      ];
      final snapshot = NativeAgentInfoSnapshot(
        threadId: 'child',
        role: 'executor',
        isChild: true,
        modelRouteFrozen: true,
        workspace: _workspace(writable),
        prompt: NativePromptInfo(
          status: NativePromptStatus.available,
          origin: NativePromptOrigin.savedCurrent,
          mergedSystemPrompt: 'Base instructions',
          charCount: 17,
          byteCount: 17,
          trustedBlocks: blocks,
          userContextBlocks: const [],
        ),
        activeSkills: skills,
        activeMcpServers: const [],
        activeLspServers: const [],
        snapshotAt: 100,
      );
      transport.snapshot = snapshot;
      writable.clear();
      skills.clear();
      blocks.clear();

      final result = await client.readThreadAgentInfo('child');
      expect(transport.requests, ['child']);
      expect(transport.feedOpens, isEmpty);
      expect(client.conversations.existingSession('child'), isNull);
      expect(result.modelRouteFrozen, isTrue);
      expect(result.workspace!.writablePaths, ['/project/lib']);
      expect(
        () => result.workspace!.writablePaths!.clear(),
        throwsUnsupportedError,
      );
      expect(result.activeSkills, [('review', 'project')]);
      expect(result.prompt.trustedBlocks.single.content, 'Base instructions');
      expect(() => result.prompt.trustedBlocks.clear(), throwsUnsupportedError);
      expect(_workspace(null).writablePaths, isNull);
      expect(_workspace(const []).writablePaths, isEmpty);

      await client.close(budget: budget);
      await expectLater(client.readThreadAgentInfo('child'), throwsStateError);
      expect(transport.requests, ['child']);
    },
  );

  test(
    'ACP read preserves exact target and declared config semantics',
    () async {
      final port = ControlledAcpBusinessPort();
      final client = AcpSessionClient(port: port);
      addTearDown(client.dispose);
      final target = AcpSessionTargetView(
        sessionId: 'session',
        agentId: 'agent',
        threadId: 'thread',
        instance: (BigInt.one << 64) - BigInt.one,
      );
      final options = List.generate(
        27,
        (i) => AcpConfigOptionDetail(
          id: 'option-$i',
          name: 'Option $i',
          kind: 'select',
          currentValueId: 'value',
          currentValueLabel: 'Value',
          optionCount: i + 1,
        ),
      );
      for (final options in [null, <AcpConfigOptionDetail>[], options]) {
        final activeMcp = ['dart', 'filesystem'];
        final snapshot = AcpAgentInfoSnapshot(
          threadId: target.threadId,
          role: 'root',
          isChild: false,
          accountId: 'peer-account',
          connectionStatus: 'ready',
          isLive: true,
          configOptions: options,
          hostInstructions: const AcpHostInstructionsInfo(
            state: AcpHostInstructionsState.pendingFirstPrompt,
            delivery: AcpHostInstructionsDelivery.promptAssistantContext,
            charCount: 0,
            byteCount: 0,
          ),
          activeMcpServers: activeMcp,
          snapshotAt: 100,
        );
        final expectedCount = options?.length;
        options?.clear();
        activeMcp.clear();
        port.onReadAgentInfo = (_) async => snapshot;

        final result = await client.readAgentInfo(target);
        expect(result.reportedModel, isNull);
        expect(result.reportedThoughtLevel, isNull);
        expect(result.configOptions?.length, expectedCount);
        expect(result.activeMcpServers, ['dart', 'filesystem']);
        expect(() => result.activeMcpServers.clear(), throwsUnsupportedError);
        if (expectedCount == 27) {
          expect(result.configOptions!.last.id, 'option-26');
          expect(() => result.configOptions!.clear(), throwsUnsupportedError);
        }
      }
      expect(port.calls, List.filled(3, ('readAgentInfo', target)));
      expect(client.conversationForThread(target.threadId), isNull);
      await client.dispose();
      await expectLater(
        client.readAgentInfo(target),
        throwsA(isA<AcpObservationDisposed>()),
      );
      expect(port.calls, hasLength(3));
    },
  );
}

AgentWorkspaceSummary _workspace(List<String>? paths) => AgentWorkspaceSummary(
  mode: 'directory',
  writablePaths: paths,
  readOnlyWithinProject: paths?.isEmpty == true,
);

final class _Transport extends TestConversationTransport {
  late NativeAgentInfoSnapshot snapshot;
  final requests = <String>[];

  @override
  Future<NativeAgentInfoSnapshot> readThreadAgentInfo(String threadId) async {
    requests.add(threadId);
    return snapshot;
  }
}

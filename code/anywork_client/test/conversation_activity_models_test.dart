import 'package:anywork_client/studio_client.dart';
import 'package:test/test.dart';

void main() {
  group('projectConversationActivity', () {
    test(
      'maps waitingApi to thinking and normalizes summary to single line',
      () {
        const activity = ThreadActivityView(
          threadId: 'thread-1',
          identity: 'act-1',
          revision: 2,
          turnId: 'turn-1',
          executionId: 'exec-1',
          kind: ThreadActivityKind.waitingApi,
          summary: '  first line \n  second   line  ',
          thinkingSummary: 'Inspecting state',
          thinkingSeconds: 12,
          tools: ThreadActivityTools.empty,
        );

        final projected = projectConversationActivity(activity: activity);

        expect(projected, isNotNull);
        expect(projected!.kind, ConversationActivityKind.thinking);
        expect(projected.summary, 'first line second line');
        expect(projected.thinkingSummary, 'Inspecting state');
        expect(projected.thinkingSeconds, 12);
        expect(projected.turnId, 'turn-1');
        expect(projected.executionId, 'exec-1');
      },
    );

    test(
      'projects Waiting then Idle while preserving an independent process',
      () {
        const process = ThreadActivityToolEntry(
          callId: 'exec-call',
          taskId: 'pid-1',
          name: 'exec',
          summary: 'cat',
          purpose: '读取命令输入',
          cwd: '/workspace',
          arguments: ThreadActivityArgumentsKind.commandLine,
          state: ThreadActivityToolState.running,
          kind: ThreadActivityTaskKind.process,
          originProgramId: 'program-1',
          originTurnId: 'turn-1',
          domain: 'workspace',
          startedAtMs: 123000,
        );
        const program = ThreadActivityToolEntry(
          callId: 'run-code-call',
          taskId: 'program-1',
          name: 'run_code',
          summary: 'Lua program',
          arguments: ThreadActivityArgumentsKind.opaque,
          state: ThreadActivityToolState.running,
          kind: ThreadActivityTaskKind.program,
          originTurnId: 'turn-1',
          wakeIntervalMs: -1,
        );
        final waiting = projectConversationActivity(
          activity: ThreadActivityView(
            threadId: 'thread-1',
            identity: 'activity',
            revision: 1,
            turnId: 'turn-1',
            kind: ThreadActivityKind.waiting,
            summary: '',
            tools: ThreadActivityTools(
              count: 2,
              active: const [program, process],
            ),
          ),
        )!;
        expect(waiting.kind, ConversationActivityKind.waiting);
        expect(waiting.hasRunningProgram, isTrue);
        expect(waiting.activeTools, [program, process]);
        expect(waiting.activeTools.first.wakeIntervalMs, -1);

        final idle = projectConversationActivity(
          activity: ThreadActivityView(
            threadId: 'thread-1',
            identity: 'activity',
            revision: 2,
            turnId: 'turn-2',
            kind: ThreadActivityKind.idle,
            summary: '',
            tools: ThreadActivityTools(count: 1, active: const [process]),
          ),
        )!;
        expect(idle.kind, ConversationActivityKind.idle);
        expect(idle.hasRunningProgram, isFalse);
        expect(idle.turnId, 'turn-2');
        expect(idle.activeTools.single, process);
        expect(idle.activeTools.single.originTurnId, 'turn-1');
        expect(idle.activeTools.single.purpose, '读取命令输入');
        expect(idle.activeTools.single.cwd, '/workspace');
        expect(idle.activeTools.single.summary, 'cat');
      },
    );

    test(
      'projects blocked storage and clears stale errorMessage when recovered',
      () {
        const blocked = ThreadStorageStateView(
          fault: ThreadHistoryFault.writeFailed,
          faultGeneration: 3,
          execution: ThreadStorageExecution.paused,
          resumeRequired: true,
          canResume: false,
          lastError: 'Disk full',
        );
        final blockedView = projectConversationActivity(
          activity: null,
          storage: blocked,
        );
        expect(blockedView?.kind, ConversationActivityKind.storageBlocked);
        expect(blockedView?.errorMessage, 'Disk full');
        expect(blockedView?.identity, 'storage:3:writeFailed');

        const recovered = ThreadStorageStateView(
          fault: ThreadHistoryFault.writeFailed,
          faultGeneration: 3,
          execution: ThreadStorageExecution.paused,
          resumeRequired: true,
          canResume: true,
          lastError: 'Disk full',
        );
        final recoveredView = projectConversationActivity(
          activity: null,
          storage: recovered,
        );
        expect(recoveredView?.kind, ConversationActivityKind.storageBlocked);
        expect(recoveredView?.errorMessage, isNull);
        expect(recoveredView?.storage?.canResume, isTrue);
      },
    );

    test('maps interaction fallback when no activity is active', () {
      const approval = PendingInteraction(
        id: 'req-1',
        threadId: 'thread-1',
        turnId: 'turn-1',
        kind: InteractionKind.toolApproval,
        title: 'Approve tool',
        body: 'Allow exec?',
        payload: ToolApprovalInteractionPayload(
          toolName: 'exec',
          arguments: {'cmd': 'cargo test'},
          workingDirectory: '/workspace',
        ),
      );

      final approvalView = projectConversationActivity(
        activity: null,
        interaction: approval,
      );
      expect(approvalView?.kind, ConversationActivityKind.awaitingApproval);
      expect(approvalView?.summary, 'exec');
      expect(approvalView?.expandable, isTrue);
      expect(approvalView?.details.single.body, contains('cargo test'));

      const input = PendingInteraction(
        id: 'req-2',
        threadId: 'thread-1',
        turnId: 'turn-1',
        kind: InteractionKind.userInput,
        title: 'Need decision',
        body: '',
        payload: UserInputInteractionPayload(
          questions: [
            UserQuestionView(
              id: 'q1',
              header: 'Target branch',
              question: 'Which branch should receive the PR?',

              options: [],
            ),
          ],
        ),
      );

      final inputView = projectConversationActivity(
        activity: null,
        interaction: input,
      );
      expect(inputView?.kind, ConversationActivityKind.awaitingInput);
      expect(inputView?.summary, 'Target branch');
      expect(inputView?.details.single.title, 'Target branch');
    });
  });
}

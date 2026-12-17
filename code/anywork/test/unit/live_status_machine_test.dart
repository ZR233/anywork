import 'package:anywork/src/features/conversation/timeline/timeline_views.dart';
import 'package:anywork_client/models.dart' as feed;
import 'package:flutter_test/flutter_test.dart';

void main() {
  test('projects 7-state machine with strict priority arbitration', () {
    final now = DateTime.utc(2026);
    const approval = feed.PendingInteraction(
      id: 'int-1',
      threadId: 'thread-main',
      turnId: 'turn-1',
      kind: feed.InteractionKind.toolApproval,
      title: 'Run shell',
      body: 'cargo test',
      payload: feed.UnknownInteractionPayload(),
    );
    final workingSnapshot = feed.LiveStatusSnapshot(
      revision: 1,
      phase: feed.LiveStatusWorking(
        items: [
          feed.WorkGroupToolCall(
            id: 'call:1',
            seq: 1,
            callId: '1',
            toolName: 'exec',
            status: 'completed',
            summary: 'cargo test',
            payloadJson: '{}',
            startedAtMs: 100,
            finishedAtMs: 250,
          ),
        ],
        reasoningPreview: '分析状态机边界',
        startedAtMs: 100,
      ),
    );

    // 1. Any pending interaction (root or child) hides the status bar.
    final hiddenWithInteraction = LiveStatusMachine.project(
      'thread-main',
      workingSnapshot,
      receivedAt: now,
      interaction: approval,
    );
    expect(hiddenWithInteraction.state, const LiveStatusHidden());

    // 2. Stopping beats Working/Streaming/Reconnecting.
    final stoppingView = LiveStatusMachine.project(
      'thread-main',
      const feed.LiveStatusSnapshot(
        revision: 2,
        phase: feed.LiveStatusStopping(startedAtMs: 500),
      ),
      receivedAt: now,
    );
    expect(stoppingView.state, const LiveStatusStoppingState(startedAtMs: 500));

    // Activity stopping also latches Stopping even when snapshot phase lags.
    final activityStoppingView = LiveStatusMachine.project(
      'thread-main',
      workingSnapshot,
      receivedAt: now,
      activity: feed.ThreadActivityView(
        threadId: 'thread-main',
        identity: 'act-1',
        revision: 1,
        turnId: null,
        kind: feed.ThreadActivityKind.stopping,
        summary: '',
        tools: feed.ThreadActivityTools(count: 0),
      ),
    );
    expect(
      activityStoppingView.state,
      const LiveStatusStoppingState(startedAtMs: null),
    );

    // 3. Reconnecting retains retry delay and attempt counters.
    final retryView = LiveStatusMachine.project(
      'thread-main',
      const feed.LiveStatusSnapshot(
        revision: 3,
        phase: feed.LiveStatusReconnecting(
          attemptId: 'retry-1',
          message: 'Request failed',
          retryAfterMs: 2500,
          attempt: 2,
          maxAttempts: 5,
        ),
      ),
      receivedAt: now,
    );
    expect(
      retryView.state,
      const LiveStatusReconnectingState(
        attemptId: 'retry-1',
        message: 'Request failed',
        retryAfterMs: 2500,
        attempt: 2,
        maxAttempts: 5,
      ),
    );

    // 4. Compacting projects cleanly.
    final compactingView = LiveStatusMachine.project(
      'thread-main',
      const feed.LiveStatusSnapshot(
        revision: 4,
        phase: feed.LiveStatusCompacting(manual: true, startedAtMs: 700),
      ),
      receivedAt: now,
    );
    expect(
      compactingView.state,
      const LiveStatusCompactingState(manual: true, startedAtMs: 700),
    );

    // 5. Streaming projects active output state.
    final streamingView = LiveStatusMachine.project(
      'thread-main',
      const feed.LiveStatusSnapshot(
        revision: 5,
        phase: feed.LiveStatusStreamingText(
          attemptId: 'att-1',
          itemId: 'msg-1',
          text: 'Hello',
          startedAtMs: 900,
        ),
      ),
      receivedAt: now,
    );
    expect(
      streamingView.state,
      const LiveStatusStreamingState(
        attemptId: 'att-1',
        itemId: 'msg-1',
        text: 'Hello',
        startedAtMs: 900,
      ),
    );

    // 6. Working passes through WorkGroupMember items including finishedAtMs.
    final workingView = LiveStatusMachine.project(
      'thread-main',
      workingSnapshot,
      receivedAt: now,
    );
    final working = workingView.state as LiveStatusWorkingState;
    final mappedTool = working.items.single as feed.WorkGroupToolCall;
    expect(mappedTool.finishedAtMs, 250);
    expect(mappedTool.status, 'completed');
    expect(working.reasoningPreview, '分析状态机边界');

    // 7. Storage fault / blocked appears only outside active running phases.
    final storageBlockedView = LiveStatusMachine.project(
      'thread-main',
      const feed.LiveStatusSnapshot(revision: 6, phase: feed.LiveStatusIdle()),
      receivedAt: now,
      storageState: const feed.ThreadStorageStateView(
        fault: feed.ThreadHistoryFault.writeFailed,
        faultGeneration: 1,
        execution: feed.ThreadStorageExecution.paused,
        lastError: '磁盘写入失败',
      ),
    );
    expect(
      storageBlockedView.state,
      const LiveStatusStorageBlockedState(
        severity: LiveStorageSeverity.fault,
        detail: '磁盘写入失败',
        storage: feed.ThreadStorageStateView(
          fault: feed.ThreadHistoryFault.writeFailed,
          faultGeneration: 1,
          execution: feed.ThreadStorageExecution.paused,
          lastError: '磁盘写入失败',
        ),
      ),
    );

    // Plain idle without blocking storage hides the status bar.
    final idleView = LiveStatusMachine.project(
      'thread-main',
      const feed.LiveStatusSnapshot(revision: 7, phase: feed.LiveStatusIdle()),
      receivedAt: now,
    );
    expect(idleView.state, const LiveStatusHidden());
  });

  test('active Program and Process tasks fold into Working and hide outside Working', () {
    final now = DateTime.utc(2026);
    const program = feed.ThreadActivityToolEntry(
      callId: 'call-run-code',
      taskId: 'prog-1',
      name: 'run_code',
      summary: 'chromium --version',
      arguments: feed.ThreadActivityArgumentsKind.opaque,
      state: feed.ThreadActivityToolState.running,
      kind: feed.ThreadActivityTaskKind.program,
      originTurnId: 'turn-1',
      startedAtMs: 100,
    );
    const process = feed.ThreadActivityToolEntry(
      callId: 'call-exec',
      taskId: 'pid-1',
      name: 'exec',
      summary: 'chromium --version',
      arguments: feed.ThreadActivityArgumentsKind.commandLine,
      state: feed.ThreadActivityToolState.running,
      kind: feed.ThreadActivityTaskKind.process,
      originTurnId: 'turn-1',
      domain: 'host',
      outputPreview: 'Chromium 135',
      startedAtMs: 120,
    );
    final activity = feed.ThreadActivityView(
      threadId: 'thread-main',
      identity: 'act',
      revision: 1,
      turnId: 'turn-1',
      kind: feed.ThreadActivityKind.thinking,
      summary: '',
      tools: feed.ThreadActivityTools(
        count: 2,
        active: const [program, process],
      ),
    );

    // In Working: existing call-run-code card is updated to running and detached pid-1 is folded in.
    final working =
        LiveStatusMachine.project(
              'thread-main',
              feed.LiveStatusSnapshot(
                revision: 1,
                phase: feed.LiveStatusWorking(
                  items: [
                    feed.WorkGroupToolCall(
                      id: 'call:run-code',
                      seq: 1,
                      callId: 'call-run-code',
                      toolName: 'run_code',
                      presentationContract: 'builtin.run_code@3',
                      status: 'succeeded',
                      summary: 'run_code',
                      payloadJson: '{}',
                      startedAtMs: 100,
                      finishedAtMs: 105,
                    ),
                  ],
                  startedAtMs: 100,
                ),
              ),
              receivedAt: now,
              activity: activity,
            ).state
            as LiveStatusWorkingState;

    expect(working.items, hasLength(2));
    final updatedProgram = working.items[0] as feed.WorkGroupToolCall;
    expect(updatedProgram.callId, 'call-run-code');
    expect(updatedProgram.status, 'running');
    expect(updatedProgram.finishedAtMs, isNull);
    final foldedProcess = working.items[1] as feed.WorkGroupToolCall;
    expect(foldedProcess.callId, 'call-exec');
    expect(foldedProcess.status, 'running');
    expect(foldedProcess.summary, 'chromium --version');
    expect(foldedProcess.resultPreview, 'Chromium 135');
    expect(foldedProcess.execution?.domain, 'host');

    // In Idle / Streaming / Compacting / Reconnecting / Stopping: detached process is hidden.
    for (final phase in const <feed.LiveStatusPhase>[
      feed.LiveStatusIdle(),
      feed.LiveStatusStreamingText(
        attemptId: 'att-2',
        itemId: 'item-2',
        text: 'Streaming',
      ),
      feed.LiveStatusCompacting(manual: false),
      feed.LiveStatusReconnecting(
        attemptId: 'r1',
        message: 'retrying',
        attempt: 1,
      ),
      feed.LiveStatusStopping(),
    ]) {
      final projected = LiveStatusMachine.project(
        'thread-main',
        feed.LiveStatusSnapshot(revision: 2, phase: phase),
        receivedAt: now,
        activity: phase is feed.LiveStatusStopping ? null : activity,
      );
      expect(projected.state, isNot(isA<LiveStatusWorkingState>()));
    }

    // Re-entering Working restores still-running detached process into the work group.
    final nextWorking =
        LiveStatusMachine.project(
              'thread-main',
              feed.LiveStatusSnapshot(
                revision: 3,
                phase: feed.LiveStatusWorking(
                  items: const [],
                  startedAtMs: 300,
                ),
              ),
              receivedAt: now,
              activity: feed.ThreadActivityView(
                threadId: 'thread-main',
                identity: 'act',
                revision: 2,
                turnId: 'turn-2',
                kind: feed.ThreadActivityKind.thinking,
                summary: '',
                tools: feed.ThreadActivityTools(
                  count: 1,
                  active: const [process],
                ),
              ),
            ).state
            as LiveStatusWorkingState;
    expect(nextWorking.items, hasLength(1));
    expect(
      (nextWorking.items.single as feed.WorkGroupToolCall).callId,
      'call-exec',
    );
  });

  test('forwards typed model recovery metadata in LiveStatusReconnecting', () {
    final projected = LiveStatusMachine.project(
      'thread-main',
      const feed.LiveStatusSnapshot(
        revision: 9,
        phase: feed.LiveStatusReconnecting(
          attemptId: 'att-7',
          message: 'Responses websocket connection limit reached (60 minutes).',
          retryAfterMs: 1200,
          attempt: 1,
          maxAttempts: 5,
          transport: 'ws',
          fallbackTransport: 'http',
          reasonKind: 'connectionLimitReached',
          startedAtMs: 1700000000000,
        ),
      ),
      receivedAt: DateTime.utc(2026),
    );
    expect(
      projected.state,
      const LiveStatusReconnectingState(
        attemptId: 'att-7',
        message: 'Responses websocket connection limit reached (60 minutes).',
        retryAfterMs: 1200,
        attempt: 1,
        maxAttempts: 5,
        transport: 'ws',
        fallbackTransport: 'http',
        reasonKind: 'connectionLimitReached',
        startedAtMs: 1700000000000,
      ),
    );
  });

  test('paused storage overrides Working but yields to PendingInteraction and Stopping', () {
    final now = DateTime.utc(2026);
    const pausedFault = feed.ThreadStorageStateView(
      fault: feed.ThreadHistoryFault.writeFailed,
      faultGeneration: 2,
      execution: feed.ThreadStorageExecution.paused,
      resumeRequired: true,
      lastError: '磁盘写入失败',
    );
    final workingSnapshot = feed.LiveStatusSnapshot(
      revision: 10,
      phase: feed.LiveStatusWorking(items: const [], startedAtMs: 1000),
    );

    final blockedView = LiveStatusMachine.project(
      'thread-main',
      workingSnapshot,
      receivedAt: now,
      storageState: pausedFault,
    );
    expect(
      blockedView.state,
      const LiveStatusStorageBlockedState(
        severity: LiveStorageSeverity.fault,
        detail: '磁盘写入失败',
        storage: pausedFault,
      ),
    );

    final stoppingView = LiveStatusMachine.project(
      'thread-main',
      const feed.LiveStatusSnapshot(
        revision: 11,
        phase: feed.LiveStatusStopping(startedAtMs: 2000),
      ),
      receivedAt: now,
      storageState: pausedFault,
    );
    expect(
      stoppingView.state,
      const LiveStatusStoppingState(startedAtMs: 2000),
    );
  });

  test('storage severity comes from typed flags', () {
    const paused = feed.ThreadStorageExecution.paused;
    for (final (storage, expected) in [
      (null, LiveStorageSeverity.fault),
      (
        const feed.ThreadStorageStateView(execution: paused),
        LiveStorageSeverity.paused,
      ),
      (
        const feed.ThreadStorageStateView(
          execution: paused,
          resumeRequired: true,
        ),
        LiveStorageSeverity.resumeRequired,
      ),
      (
        const feed.ThreadStorageStateView(
          execution: paused,
          resumeRequired: true,
          canResume: true,
        ),
        LiveStorageSeverity.resumeReady,
      ),
    ]) {
      expect(
        LiveStorageSeverity.fromStorage(storage),
        expected,
        reason: expected.name,
      );
    }
  });
}

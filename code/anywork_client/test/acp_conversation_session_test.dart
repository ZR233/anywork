import 'dart:async';

import 'package:anywork_client/acp_sessions.dart';
import 'package:test/test.dart';

import 'support/acp_business_port.dart';

final _target = AcpSessionTargetView(
  sessionId: 'session',
  agentId: 'agent',
  threadId: 'thread',
  instance: BigInt.from(91),
);
const _remote = AcpRemoteSessionId('remote');
final _run = AcpRunIdView(instance: BigInt.from(8), sequence: BigInt.one);
final _nextRun = AcpRunIdView(instance: BigInt.from(8), sequence: BigInt.two);
final _permissionId = AcpPermissionIdView(
  instance: BigInt.from(8),
  sequence: BigInt.from(9),
);
final _request = OpenAcpSessionRequestView(
  accountId: 'account',
  expectedConnectionRevision: BigInt.one,
  workspaceId: 'workspace',
  threadId: _target.threadId,
  intent: const AcpLoadIntentView(_remote),
);
final _accepted = AcpAcceptedFrameView(target: _target, hasObservation: true);
const _settled = AcpSettledFrameView(AcpSuccessView<void>(null));
const _capabilities = AcpAgentCapabilitiesView(
  image: true,
  audio: false,
  embeddedContext: true,
  loadSession: true,
  listSessions: false,
  resumeSession: false,
);
const _input = [AcpTextContentView(text: 'question')];
const _configId = AcpConfigId('effort');
const _value = AcpBooleanConfigValueView(true);

AcpSessionFrameView _event(AcpSessionEventView event) =>
    AcpEventFrameView(event);
AcpSessionFrameView _update(AcpSessionUpdateView update) => _event(
  AcpUpdateEventView(
    AcpSessionNotificationView(sessionId: _remote, update: update),
  ),
);
AcpSessionFrameView _page(Iterable<AcpSessionUpdateView> updates) => _event(
  AcpContentPageEventView(
    updates.map(
      (update) =>
          AcpSessionNotificationView(sessionId: _remote, update: update),
    ),
  ),
);
AcpSessionFrameView _text(String text) => _update(
  AcpAgentMessageChunkView(
    AcpContentChunkView(content: AcpTextContentView(text: text)),
  ),
);
AcpSessionFrameView _timedText(
  String text,
  AcpTextPerformanceView performance, {
  AcpRunIdView? run,
}) => _event(
  AcpUpdateEventView(
    AcpSessionNotificationView(
      sessionId: _remote,
      update: AcpAgentMessageChunkView(
        AcpContentChunkView(content: AcpTextContentView(text: text)),
      ),
    ),
    textPerformance: performance,
    textPerformanceRun: run,
  ),
);

AcpSessionFrameView _ready({
  List<AcpSessionConfigOptionView>? configOptions,
  AcpSessionModeStateView? modes,
}) => _event(
  AcpReadyEventView(
    AcpNewSessionResponseView(
      sessionId: _remote,
      configOptions: configOptions,
      modes: modes,
    ),
  ),
);
AcpCompletedRunView _completion(
  AcpRunIdView run, {
  AcpTextPerformanceView? textPerformance,
  AcpStopReasonView stopReason = AcpStopReasonView.endTurn,
}) => AcpCompletedRunView(
  run: run,
  completionSequence: run.sequence,
  result: AcpSuccessView(AcpPromptResponseView(stopReason: stopReason)),
  summary: 'done',
  truncated: false,
  textPerformance: textPerformance,
);
AcpMeasuredThroughputView _measurement(AcpRunIdView run, {int tokens = 90}) => (
  run: run,
  outputTokens: BigInt.from(tokens),
  responseMillis: BigInt.from(600),
  calls: BigInt.two,
);

AcpSessionFrameView _measured(AcpRunIdView run, {int tokens = 90}) => _event(
  AcpMeasuredThroughputUpdatedEventView(_measurement(run, tokens: tokens)),
);

AcpPermissionEventView _permission() => AcpPermissionEventView(
  id: _permissionId,
  request: AcpPermissionRequestView(
    sessionId: _remote,
    toolCall: AcpToolCallUpdateView(
      toolCallId: const AcpToolCallId('tool'),
      fields: AcpToolCallUpdateFieldsView(title: 'Run'),
    ),
    options: const [
      AcpPermissionOptionView(
        optionId: AcpPermissionOptionId('once'),
        name: 'Once',
        kind: AcpPermissionOptionKindView.allowOnce,
      ),
      AcpPermissionOptionView(
        optionId: AcpPermissionOptionId('reject'),
        name: 'Reject',
        kind: AcpPermissionOptionKindView.rejectAlways,
      ),
    ],
  ),
);

ControlledAcpBusinessPort _port(ControlledAcpObservation source) =>
    ControlledAcpBusinessPort()
      ..sources.add(source)
      ..run = _run
      ..closeValue = AcpBusinessCloseView(
        localComplete: true,
        sdkFinished: true,
        cleanupTimedOut: false,
        unfinishedControls: false,
      );

void _push(ControlledAcpObservation source, AcpSessionFrameView? frame) {
  final read = source.read;
  if (read != null && !read.isCompleted) {
    read.complete(frame);
  } else if (frame != null) {
    source.frames.add(frame);
  } else {
    source.eof = true;
  }
}

Future<AcpConversationSession> _open(AcpSessionClient client) async {
  final owner = await client.openConversation(_request);
  await owner.source.waitFor((s) => s.ready && !s.openPending);
  return owner;
}

Future<AcpConversationSession> _reattach(
  AcpSessionClient client,
  ControlledAcpBusinessPort port,
  ControlledAcpObservation source,
  AcpConversationSession owner,
  List<AcpSessionFrameView> frames,
) async {
  _push(source, _event(const AcpGapEventView(AcpObservationGapView.encoding)));
  await owner.source.waitFor((state) => state.observationEnded);
  final replacement = ControlledAcpObservation(frames);
  port.sources.add(replacement);
  final attached = await client.openConversation(
    OpenAcpSessionRequestView(
      accountId: _request.accountId,
      expectedConnectionRevision: _request.expectedConnectionRevision,
      workspaceId: _request.workspaceId,
      threadId: _request.threadId,
      intent: const AcpRecoverIntentView(_remote),
    ),
  );
  await replacement.waitingForFrame.future;
  return attached;
}

void main() {
  test('host skills follow the resident baseline and live updates', () async {
    final source = ControlledAcpObservation([
      AcpAcceptedFrameView(
        target: _target,
        hasObservation: true,
        activeSkills: const ['project-communication'],
      ),
      _ready(),
      _settled,
    ]);
    final client = AcpSessionClient(port: _port(source));
    addTearDown(client.dispose);
    final owner = await _open(client);
    expect(owner.state.activeSkills, ['project-communication']);

    _push(
      source,
      _event(
        AcpActiveSkillsUpdatedEventView([
          'project-communication',
          'test-quality',
        ]),
      ),
    );
    await owner.source.waitFor((state) => state.activeSkills.length == 2);
    expect(owner.state.activeSkills, ['project-communication', 'test-quality']);
    _push(source, _text('unrelated timeline update'));
    await owner.source.waitFor((state) => state.content.isNotEmpty);
    expect(owner.state.activeSkills, ['project-communication', 'test-quality']);
  });

  test('host decisions stay pending until the original observation retires the card', () async {
    final source = ControlledAcpObservation([_accepted, _ready(), _settled]);
    final receipt = Completer<void>();
    final port = _port(source)..hostInteractionAnswerResult = receipt;
    final client = AcpSessionClient(port: port);
    addTearDown(client.dispose);
    final owner = await _open(client);
    const card = AcpPendingPlanConfirmationView('plan-card');
    final answer = AcpHostInteractionAnswerRequestView(
      target: _target,
      interactionId: card.id,
      answer: const AcpHostApprovePlanView(),
    );

    _push(
      source,
      _event(
        AcpWorkflowStateUpdatedEventView(
          const AcpWorkflowStateView(pendingInteraction: card),
        ),
      ),
    );
    await owner.source.waitFor((state) => state.pendingHostInteraction == card);
    final submitted = owner.answerHostInteraction(answer);
    expect(owner.state.hostInteractionAnswerPending, isTrue);
    await expectLater(
      owner.answerHostInteraction(answer),
      throwsA(
        isA<AcpBusinessFailureView>().having(
          (error) => error.kind,
          'kind',
          AcpBusinessFailureKindView.busy,
        ),
      ),
    );
    receipt.complete();
    await submitted;
    expect(owner.state.hostInteractionAnswerPending, isTrue);

    _push(
      source,
      _event(AcpWorkflowStateUpdatedEventView(const AcpWorkflowStateView())),
    );
    await owner.source.waitFor((state) => state.pendingHostInteraction == null);
    expect(owner.state.hostInteractionAnswerPending, isFalse);
    await expectLater(
      owner.answerHostInteraction(answer),
      throwsA(
        isA<AcpBusinessFailureView>().having(
          (error) => error.kind,
          'kind',
          AcpBusinessFailureKindView.stale,
        ),
      ),
    );
    expect(
      port.calls.where((call) => call.$1 == 'answerHostInteraction').toList(),
      [('answerHostInteraction', answer)],
    );
  });

  test('text speed updates in flight, freezes on success and retains last valid value across sends and gaps', () async {
    final source = ControlledAcpObservation([_accepted, _ready(), _settled]);
    final port = _port(source);
    final client = AcpSessionClient(port: port);
    addTearDown(client.dispose);
    final owner = await _open(client);
    await owner.send(_input);
    const live = (estimatedOutputTokens: 8, responseMillis: 500);
    _push(
      source,
      _event(
        AcpUpdateEventView(
          const AcpSessionNotificationView(
            sessionId: _remote,
            update: AcpAgentMessageChunkView(
              AcpContentChunkView(content: AcpTextContentView(text: 'hello')),
            ),
          ),
          textPerformance: live,
        ),
      ),
    );
    final running = await owner.source.waitFor(
      (state) => state.textPerformance == live,
    );
    expect(running.activeRun, _run);
    expect(running.metricsLive, isTrue);
    const finalSample = (estimatedOutputTokens: 8, responseMillis: 800);
    _push(
      source,
      _event(
        AcpCompletedEventView(_completion(_run, textPerformance: finalSample)),
      ),
    );
    final finished = await owner.source.waitFor(
      (state) => state.lastCompleted != null,
    );
    expect(finished.textPerformance, finalSample);
    expect(finished.completedTurns, 1);
    expect(finished.lastStopReasonRaw, 'endTurn');

    _push(source, _measured(_run));
    final measured = await owner.source.waitFor(
      (state) => state.measuredTokensPerSecond != null,
    );
    expect(measured.measuredTokensPerSecond, 150);
    expect(measured.textPerformance, finalSample);
    expect(measured.metricsLive, finished.metricsLive);
    expect(measured.snapshotUpdatedAt, finished.snapshotUpdatedAt);

    port.run = _nextRun;
    await owner.send(_input);
    expect(owner.state.textPerformance, finalSample);
    expect(owner.state.measuredTokensPerSecond, 150);
    _push(
      source,
      _event(AcpGapEventView(AcpObservationGapView.windowExceeded)),
    );
    final gap = await owner.source.waitFor((state) => state.observationEnded);
    expect(gap.disconnected, isFalse);
    expect(gap.textPerformance, finalSample);
    expect(gap.measuredTokensPerSecond, 150);
    expect(gap.metricsLive, isFalse);
  });

  test('the latest completed measurement yields to new text', () async {
    final source = ControlledAcpObservation([_accepted, _ready(), _settled]);
    final port = _port(source);
    final client = AcpSessionClient(port: port);
    addTearDown(client.dispose);
    final owner = await _open(client);

    await owner.send(_input);
    _push(source, _measured(_run));
    _push(source, _event(AcpCompletedEventView(_completion(_run))));
    await owner.source.waitFor((state) => state.lastCompleted?.run == _run);
    expect(owner.state.measuredTokensPerSecond, isNull);
    _push(source, _measured(_run));
    await owner.source.waitFor((state) => state.measuredTokensPerSecond == 150);

    final receipt = Completer<AcpRunIdView>();
    port.promptResult = receipt;
    final sending = owner.send(_input);
    expect(owner.state.measuredTokensPerSecond, 150);
    _push(source, _event(AcpCompletedEventView(_completion(_run))));
    _push(source, _measured(_run, tokens: 60));
    _push(source, _event(_permission()));
    await owner.source.waitFor((state) => state.pendingPermissions.isNotEmpty);
    expect(owner.state.sendPending, isTrue);
    expect(owner.state.measuredTokensPerSecond, 150);

    receipt.complete(_nextRun);
    await sending;
    const live = (estimatedOutputTokens: 8, responseMillis: 500);
    _push(source, _measured(_run, tokens: 60));
    _push(source, _event(AcpActiveSkillsUpdatedEventView(['skill'])));
    await owner.source.waitFor((state) => state.activeSkills.isNotEmpty);
    expect(owner.state.activeRun, _nextRun);
    expect(owner.state.measuredTokensPerSecond, 150);
    _push(
      source,
      _event(
        AcpUpdateEventView(
          const AcpSessionNotificationView(
            sessionId: _remote,
            update: AcpAgentMessageChunkView(
              AcpContentChunkView(content: AcpTextContentView(text: 'next')),
            ),
          ),
          textPerformance: live,
        ),
      ),
    );
    await owner.source.waitFor((state) => state.textPerformance == live);
    expect(owner.state.measuredTokensPerSecond, isNull);

    const estimate = (estimatedOutputTokens: 8, responseMillis: 800);
    _push(
      source,
      _event(
        AcpCompletedEventView(_completion(_nextRun, textPerformance: estimate)),
      ),
    );
    await owner.source.waitFor((state) => state.lastCompleted?.run == _nextRun);
    _push(source, _event(AcpCompletedEventView(_completion(_run))));
    _push(source, _measured(_run, tokens: 60));
    _push(source, _event(_permission()));
    await owner.source.waitFor((state) => state.pendingPermissions.isNotEmpty);
    expect(owner.state.lastCompleted?.run, _nextRun);
    expect(owner.state.measuredTokensPerSecond, isNull);
    expect(owner.state.textPerformance, estimate);

    final foreign = AcpRunIdView(
      instance: _nextRun.instance + BigInt.one,
      sequence: _nextRun.sequence,
    );
    _push(source, _measured(foreign, tokens: 60));
    _push(source, _measured(_nextRun, tokens: 0));
    _push(source, _event(AcpActiveSkillsUpdatedEventView([])));
    await owner.source.waitFor((state) => state.activeSkills.isEmpty);
    expect(owner.state.measuredTokensPerSecond, isNull);
    _push(source, _measured(_nextRun, tokens: 120));
    await owner.source.waitFor((state) => state.measuredTokensPerSecond == 200);
  });

  test(
    'measurements from cancelled or older runs cannot replace the last reading',
    () async {
      final source = ControlledAcpObservation([_accepted, _ready(), _settled]);
      final firstReceipt = Completer<AcpRunIdView>();
      final port = _port(source)..promptResult = firstReceipt;
      final client = AcpSessionClient(port: port);
      addTearDown(client.dispose);
      final owner = await _open(client);

      final first = owner.send(_input);
      _push(source, _event(AcpCompletedEventView(_completion(_run))));
      await owner.source.waitFor((state) => state.lastCompleted?.run == _run);
      _push(source, _measured(_run));
      await owner.source.waitFor(
        (state) => state.measuredTokensPerSecond == 150,
      );

      port.run = _nextRun;
      port.promptResult = null;
      await owner.send(_input);
      firstReceipt.complete(_run);
      await first;
      await owner.interrupt();
      _push(
        source,
        _event(
          AcpCompletedEventView(
            _completion(_nextRun, stopReason: AcpStopReasonView.cancelled),
          ),
        ),
      );
      await owner.source.waitFor(
        (state) => state.lastCompleted?.run == _nextRun,
      );
      _push(source, _measured(_nextRun, tokens: 60));
      _push(source, _measured(_run, tokens: 30));
      _push(source, null);
      await owner.source.waitFor((state) => state.observationEnded);
      expect(owner.state.measuredTokensPerSecond, 150);
    },
  );

  test(
    'load replay usage hydrates baseline snapshot without marking metricsLive',
    () async {
      final report = AcpUsageUpdateView(
        used: BigInt.from(30),
        size: BigInt.from(100),
        cost: const AcpCostView(amount: 2, currency: 'USD'),
      );
      final source = ControlledAcpObservation([
        _accepted,
        _page([report]),
        _ready(),
        _settled,
      ]);
      final client = AcpSessionClient(port: _port(source));
      addTearDown(client.dispose);
      final owner = await _open(client);
      expect(
        owner.state.content.whereType<AcpConversationUpdateItem>(),
        hasLength(1),
      );
      expect(owner.state.latestUsage?.used, BigInt.from(30));
      expect(owner.state.latestCost, (amount: 2.0, currency: 'USD'));
      expect(owner.state.metricsLive, isFalse);

      _push(
        source,
        _update(
          AcpUsageUpdateView(
            used: BigInt.from(45),
            size: BigInt.from(100),
            cost: const AcpCostView(amount: 2.5, currency: 'USD'),
          ),
        ),
      );
      await owner.source.waitFor((state) => state.metricsLive);
      expect(owner.state.latestUsage?.used, BigInt.from(45));
      expect(owner.state.previousContextUsed, BigInt.from(30));
      expect(owner.state.latestCost?.amount, 2.5);
    },
  );

  test('latest usage replaces reports, tracks delta, retains omitted cost and survives page observers', () async {
    final source = ControlledAcpObservation([_accepted, _ready(), _settled]);
    final port = _port(source);
    final client = AcpSessionClient(port: port);
    addTearDown(client.dispose);
    final owner = await _open(client);
    expect(owner.state.latestUsage, isNull);

    final zero = AcpUsageUpdateView(
      used: BigInt.zero,
      size: BigInt.from(100),
      cost: const AcpCostView(amount: 0, currency: 'USD'),
    );
    _push(source, _update(zero));
    await owner.source.waitFor((state) => state.latestUsage != null);
    expect(owner.state.latestUsage, (
      used: BigInt.zero,
      size: BigInt.from(100),
      cost: (amount: 0.0, currency: 'USD'),
    ));
    expect(owner.state.previousContextUsed, isNull);
    final page = owner.source.watch((_) {});
    page.cancel();
    _push(source, _text('unrelated content'));
    await owner.source.waitFor((state) => state.content.length == 2);
    expect(owner.state.latestUsage?.used, BigInt.zero);
    expect(client.conversationForThread('thread'), same(owner));
    expect(source.closeSignals, 0);
    expect(port.calls.map((call) => call.$1), ['open']);

    _push(
      source,
      _update(
        AcpUsageUpdateView(used: BigInt.from(25), size: BigInt.from(100)),
      ),
    );
    await owner.source.waitFor(
      (state) => state.latestUsage?.used == BigInt.from(25),
    );
    expect(owner.state.previousContextUsed, BigInt.zero);
    expect(owner.state.latestUsage?.cost, (amount: 0.0, currency: 'USD'));
    expect(owner.state.latestCost, (amount: 0.0, currency: 'USD'));
    _push(
      source,
      _update(AcpUsageUpdateView(used: BigInt.from(25), size: BigInt.zero)),
    );
    await owner.source.waitFor(
      (state) => state.latestUsage?.size == BigInt.zero,
    );
    expect(owner.state.latestUsage?.used, BigInt.from(25));
  });

  for (final end in ['gap', 'eof', 'failure']) {
    test(
      '$end retains last valid usage as non-live snapshot without rewriting retained history',
      () async {
        final report = AcpUsageUpdateView(
          used: BigInt.from(30),
          size: BigInt.from(100),
          cost: const AcpCostView(amount: 1.25, currency: 'USD'),
        );
        final source = ControlledAcpObservation([
          _accepted,
          _ready(),
          _update(report),
          _settled,
        ]);
        final client = AcpSessionClient(port: _port(source));
        addTearDown(client.dispose);
        final owner = await _open(client);
        expect(owner.state.latestUsage, isNotNull);
        expect(owner.state.metricsLive, isTrue);
        if (end == 'gap') {
          _push(
            source,
            _event(const AcpGapEventView(AcpObservationGapView.windowExceeded)),
          );
        } else if (end == 'eof') {
          _push(source, null);
        } else {
          source.read!.completeError(StateError('disconnected'));
        }
        await owner.source.waitFor((state) => state.observationEnded);
        expect(owner.state.disconnected, end == 'eof');
        expect(owner.state.metricsLive, isFalse);
        expect(owner.state.latestUsage?.used, BigInt.from(30));
        expect(owner.state.latestCost, (amount: 1.25, currency: 'USD'));
        expect(
          (owner.state.content.single as AcpConversationUpdateItem).update,
          same(report),
        );
      },
    );
  }

  test('a different session instance starts without previous usage', () async {
    final firstClient = AcpSessionClient(
      port: _port(
        ControlledAcpObservation([
          _accepted,
          _ready(),
          _update(AcpUsageUpdateView(used: BigInt.one, size: BigInt.two)),
          _settled,
        ]),
      ),
    );
    addTearDown(firstClient.dispose);
    final first = await _open(firstClient);
    expect(first.state.latestUsage, isNotNull);
    final target = AcpSessionTargetView(
      sessionId: _target.sessionId,
      agentId: _target.agentId,
      threadId: _target.threadId,
      instance: _target.instance + BigInt.one,
    );
    final secondClient = AcpSessionClient(
      port: _port(
        ControlledAcpObservation([
          AcpAcceptedFrameView(target: target, hasObservation: true),
          _ready(),
          _settled,
        ]),
      ),
    );
    addTearDown(secondClient.dispose);
    final second = await _open(secondClient);
    expect(second.state.target?.instance, target.instance);
    expect(second.state.latestUsage, isNull);
    expect(first.state.latestUsage, isNotNull);
  });

  test('formal user echo replaces only the current provisional input and keeps replay and repeated turns', () async {
    final replay = const AcpContentChunkView(
      content: AcpTextContentView(text: 'question'),
      messageId: AcpMessageId('replayed'),
    );
    final source = ControlledAcpObservation([
      _accepted,
      _update(AcpUserMessageChunkView(replay)),
      _ready(),
      _settled,
    ]);
    final port = _port(source)..promptResult = Completer<AcpRunIdView>();
    final client = AcpSessionClient(port: port);
    addTearDown(client.dispose);
    final owner = await _open(client);
    final sending = owner.send(_input);
    expect(
      owner.state.content.whereType<AcpConversationMessageItem>(),
      hasLength(2),
    );
    _push(source, _update(AcpAvailableCommandsUpdateView(commands: const [])));
    await owner.source.waitFor(
      (state) => state.content.last is AcpConversationUpdateItem,
    );
    final first = AcpContentChunkView(
      content: const AcpTextContentView(text: 'ques'),
      messageId: const AcpMessageId('official'),
      meta: AcpJsonObject({'original': const AcpJsonString('metadata')}),
    );
    const second = AcpContentChunkView(
      content: AcpTextContentView(text: 'tion'),
      messageId: AcpMessageId('official'),
    );
    _push(source, _update(AcpUserMessageChunkView(first)));
    _push(source, _update(const AcpUserMessageChunkView(second)));
    await owner.source.waitFor((state) {
      final last = state.content.last;
      return last is AcpConversationMessageItem && last.chunks.length == 2;
    });
    final users = owner.state.content
        .whereType<AcpConversationMessageItem>()
        .toList();
    expect(users, hasLength(2));
    expect(users.first.chunks.single, same(replay));
    expect(users.first.submittedContent, isNull);
    expect(users.last.chunks, [same(first), same(second)]);
    expect(users.last.submittedContent, [same(_input.single)]);
    port.promptResult!.complete(_run);
    expect(await sending, _run);
    _push(source, _text('answer'));
    _push(source, _event(AcpCompletedEventView(_completion(_run))));
    await owner.source.waitFor((state) => state.lastCompleted != null);
    port
      ..promptResult = null
      ..run = _nextRun;
    await owner.send(_input);
    _push(source, _text('answer again without echo'));
    await owner.source.waitFor(
      (state) =>
          state.content.last is AcpConversationMessageItem &&
          (state.content.last as AcpConversationMessageItem).kind ==
              AcpConversationMessageKind.assistant,
    );
    final repeated = owner.state.content
        .whereType<AcpConversationMessageItem>()
        .where((item) => item.kind == AcpConversationMessageKind.user)
        .toList();
    expect(repeated, hasLength(3));
    expect(repeated.last.chunks.single.content, same(_input.single));
  });

  for (final boundary in ['response', 'completion', 'failure']) {
    test(
      'later user updates cannot retire a local input after $boundary',
      () async {
        final source = ControlledAcpObservation([
          _accepted,
          _ready(),
          _settled,
        ]);
        final port = _port(source);
        final client = AcpSessionClient(port: port);
        addTearDown(client.dispose);
        final owner = await _open(client);
        if (boundary == 'failure') {
          port.commandError = StateError('rejected prompt');
          await expectLater(owner.send(_input), throwsStateError);
        } else {
          await owner.send(_input);
          if (boundary == 'response') {
            _push(source, _text('response'));
            await owner.source.waitFor((state) => state.content.length == 2);
          } else {
            _push(source, _event(AcpCompletedEventView(_completion(_run))));
            await owner.source.waitFor((state) => state.lastCompleted != null);
          }
        }
        const later = AcpContentChunkView(
          content: AcpTextContentView(text: 'another user message'),
          messageId: AcpMessageId('later'),
        );
        _push(source, _update(const AcpUserMessageChunkView(later)));
        await owner.source.waitFor((state) {
          final last = state.content.last;
          return last is AcpConversationMessageItem &&
              identical(last.chunks.last, later);
        });
        final users = owner.state.content
            .whereType<AcpConversationMessageItem>()
            .where((item) => item.kind == AcpConversationMessageKind.user)
            .toList();
        expect(users, hasLength(2));
        expect(users.first.chunks.single.content, same(_input.single));
        expect(users.first.submittedContent, [same(_input.single)]);
        expect(users.last.chunks.single, same(later));
        expect(users.last.submittedContent, isNull);
      },
    );
  }

  for (final patchFollowsAnotherMessage in [false, true]) {
    test(
      'reattachment preserves local insertion with a ${patchFollowsAnotherMessage ? 'patch to an earlier' : 'folded trailing'} tool',
      () async {
        const toolId = AcpToolCallId('old');
        final tool = AcpToolCallSessionUpdateView(
          AcpToolCallView(
            toolCallId: toolId,
            title: 'previous run tool',
            kind: AcpToolKindView.read,
            status: AcpToolCallStatusView.inProgress,
          ),
        );
        final patch = AcpToolCallChangedView(
          AcpToolCallUpdateView(
            toolCallId: toolId,
            fields: AcpToolCallUpdateFieldsView(
              status: AcpToolCallStatusView.completed,
            ),
          ),
        );
        const olderReply = AcpAgentMessageChunkView(
          AcpContentChunkView(content: AcpTextContentView(text: 'older reply')),
        );
        const laterReply = AcpAgentMessageChunkView(
          AcpContentChunkView(content: AcpTextContentView(text: 'later reply')),
        );
        final source = ControlledAcpObservation([
          _accepted,
          _ready(),
          _settled,
          _page([
            olderReply,
            tool,
            if (patchFollowsAnotherMessage) laterReply,
            patch,
          ]),
        ]);
        final port = _port(source);
        final client = AcpSessionClient(port: port);
        addTearDown(client.dispose);
        final owner = await _open(client);
        await source.waitingForFrame.future;
        await owner.send(_input);

        String label(AcpConversationContentItem item) => switch (item) {
          AcpConversationToolItem(:final toolCallId, :final fields) =>
            '${toolCallId.value} ${fields.status?.name}',
          AcpConversationMessageItem(:final chunks) =>
            (chunks.single.content as AcpTextContentView).text,
          _ => throw StateError('Unexpected timeline item'),
        };
        final before = [
          'older reply',
          'old completed',
          if (patchFollowsAnotherMessage) 'later reply',
          'question',
        ];
        expect(owner.state.content.map(label), before);
        final folded = AcpToolCallSessionUpdateView(
          AcpToolCallView(
            toolCallId: toolId,
            title: 'previous run tool',
            kind: AcpToolKindView.read,
            status: AcpToolCallStatusView.completed,
          ),
        );
        final attached = await _reattach(client, port, source, owner, [
          AcpAcceptedFrameView(
            target: _target,
            hasObservation: true,
            activeRun: _run,
          ),
          _page([]),
          _page([
            olderReply,
            folded,
            if (patchFollowsAnotherMessage) laterReply,
          ]),
          _ready(),
          _settled,
          _text('new reply'),
        ]);
        expect(attached.state.content.map(label), [...before, 'new reply']);
        expect(port.calls.map((call) => call.$1), ['open', 'prompt', 'open']);
      },
    );
  }

  for (final (description, sameRun, sawReply) in [
    ('binds late echo to its admitted run', true, false),
    (
      'keeps replay user messages independent for a different run',
      false,
      false,
    ),
    (
      'keeps replay user messages independent after the handshake ended',
      true,
      true,
    ),
  ]) {
    test('reattachment $description', () async {
      const independent = AcpUserMessageChunkView(
        AcpContentChunkView(content: AcpTextContentView(text: 'question')),
      );
      const lateEcho = AcpUserMessageChunkView(
        AcpContentChunkView(
          content: AcpTextContentView(text: 'peer echo with lost audience'),
        ),
      );
      final matchEcho = sameRun && !sawReply;
      const earlierReply = AcpAgentMessageChunkView(
        AcpContentChunkView(content: AcpTextContentView(text: 'earlier reply')),
      );
      final source = ControlledAcpObservation([
        _accepted,
        _ready(),
        _settled,
        _page([independent]),
      ]);
      final port = _port(source);
      final client = AcpSessionClient(port: port);
      addTearDown(client.dispose);
      final owner = await _open(client);
      await source.waitingForFrame.future;
      expect(await owner.send(_input), _run);
      if (sawReply) {
        _push(source, _page([earlierReply]));
        await owner.source.waitFor((state) => state.content.length == 3);
      }
      final attached = await _reattach(client, port, source, owner, [
        AcpAcceptedFrameView(
          target: _target,
          hasObservation: true,
          activeRun: sameRun ? _run : _nextRun,
        ),
        _page([]),
        _page([independent, if (sawReply) earlierReply, lateEcho]),
        _ready(),
        _settled,
        _text('reply'),
      ]);
      final messages = attached.state.content
          .cast<AcpConversationMessageItem>();
      expect(messages, hasLength(matchEcho ? 3 : (sawReply ? 5 : 4)));
      expect(messages.first.chunks.single, same(independent.chunk));
      expect(messages.first.submittedContent, isNull);
      if (matchEcho) {
        expect(messages[1].chunks.single, same(lateEcho.chunk));
        expect(messages[1].submittedContent, _input);
      } else {
        expect(messages[1].submittedContent, _input);
        final independentEcho = messages[messages.length - 2];
        expect(independentEcho.chunks.single, same(lateEcho.chunk));
        expect(independentEcho.submittedContent, isNull);
      }
      expect(
        (messages.last.chunks.single.content as AcpTextContentView).text,
        'reply',
      );
      expect(port.calls.map((call) => call.$1), ['open', 'prompt', 'open']);
    });
  }

  for (final endedBeforeCut in [true, false]) {
    test(
      'replacement Ready ${endedBeforeCut ? 'honors the replay tail boundary' : 'continues the same active message'}',
      () async {
        final source = ControlledAcpObservation([
          _accepted,
          _ready(),
          _settled,
        ]);
        final port = _port(source);
        final client = AcpSessionClient(port: port);
        addTearDown(client.dispose);
        final owner = await _open(client);
        const prefix = AcpAgentMessageChunkView(
          AcpContentChunkView(content: AcpTextContentView(text: 'before cut')),
        );
        final attached = await _reattach(client, port, source, owner, [
          AcpAcceptedFrameView(
            target: _target,
            hasObservation: true,
            activeRun: _nextRun,
          ),
          _page([]),
          _page([prefix]),
          if (endedBeforeCut) _page([]),
          _event(AcpCompletedEventView(_completion(_run))),
          _ready(),
          _settled,
          _text('after cut'),
        ]);
        final chunkTexts = attached.state.content
            .cast<AcpConversationMessageItem>()
            .map(
              (message) => message.chunks
                  .map((chunk) => (chunk.content as AcpTextContentView).text)
                  .toList(),
            );
        expect(
          chunkTexts,
          endedBeforeCut
              ? [
                  ['before cut'],
                  ['after cut'],
                ]
              : [
                  ['before cut', 'after cut'],
                ],
        );
        expect(attached.state.activeRun, _nextRun);
      },
    );
  }

  test('reattachment carries the real completed run without changing the active run or splitting its text', () async {
    final first = ControlledAcpObservation([_accepted, _ready(), _settled]);
    final port = _port(first);
    final client = AcpSessionClient(port: port);
    addTearDown(client.dispose);
    final owner = await _open(client);
    _push(first, _event(const AcpGapEventView(AcpObservationGapView.encoding)));
    await owner.source.waitFor((state) => state.observationEnded);

    const prefix = AcpAgentMessageChunkView(
      AcpContentChunkView(content: AcpTextContentView(text: 'prefix ')),
    );
    final completed = _completion(_run);
    final replacement = ControlledAcpObservation([
      AcpAcceptedFrameView(
        target: _target,
        hasObservation: true,
        activeRun: _nextRun,
        infoSnapshot: AcpSessionInfoSnapshotView(
          completedTurns: 1,
          updatedAt: 1,
        ),
      ),
      _page([prefix]),
      _event(AcpCompletedEventView(completed)),
      _ready(),
      _settled,
    ]);
    port.sources.add(replacement);
    final attached = await client.openConversation(
      OpenAcpSessionRequestView(
        accountId: _request.accountId,
        expectedConnectionRevision: _request.expectedConnectionRevision,
        workspaceId: _request.workspaceId,
        threadId: _request.threadId,
        intent: const AcpRecoverIntentView(_remote),
      ),
    );
    await attached.source.waitFor((state) => state.ready && !state.openPending);
    final baseline = attached.state;
    expect(baseline.lastCompleted, same(completed));
    expect(baseline.activeRun, _nextRun);
    expect(baseline.completedTurns, 1);

    _push(
      replacement,
      _timedText('suffix', (
        estimatedOutputTokens: 12,
        responseMillis: 200,
      ), run: _nextRun),
    );
    _push(replacement, _event(AcpCompletedEventView(completed)));
    _push(replacement, _event(AcpActiveSkillsUpdatedEventView(['marker'])));
    final live = await attached.source.waitFor(
      (state) => state.activeSkills.isNotEmpty,
    );
    expect(live.activeRun, _nextRun);
    expect(live.lastCompleted, same(completed));
    expect(live.completedTurns, 1);
    expect(
      (live.content.single as AcpConversationMessageItem).chunks.map(
        (chunk) => (chunk.content as AcpTextContentView).text,
      ),
      ['prefix ', 'suffix'],
    );
    expect(
      (baseline.content.single as AcpConversationMessageItem).chunks,
      hasLength(1),
    );
    for (var i = 1; i <= 130; i++) {
      _push(
        replacement,
        _timedText('!', (
          estimatedOutputTokens: 12 + i,
          responseMillis: 200 + i,
        ), run: _nextRun),
      );
    }
    final extended = await attached.source.waitFor(
      (state) => state.textPerformance?.estimatedOutputTokens == 142,
    );
    final output = extended.content.single as AcpConversationMessageItem;
    expect(output.chunks, hasLength(132));
    expect((output.chunks[64].content as AcpTextContentView).text, '!');
    expect(
      () => output.chunks[64] = output.chunks.first,
      throwsUnsupportedError,
    );
    expect(() => extended.content.clear(), throwsUnsupportedError);
    expect(
      (live.content.single as AcpConversationMessageItem).chunks,
      hasLength(2),
    );
    expect(port.calls.map((call) => call.$1), ['open', 'open']);
  });

  test(
    'one owner and shared admission return before replay and Settled',
    () async {
      final source = ControlledAcpObservation([_accepted]);
      final port = _port(source);
      final client = AcpSessionClient(port: port);
      addTearDown(client.dispose);
      final first = client.openConversation(_request);
      final second = client.openConversation(_request);
      expect(second, same(first));
      final owner = await first;
      expect(owner.state.openPending, isTrue);
      expect(owner.state.ready, isFalse);
      expect(owner.state.target, same(_target));
      expect(client.conversationForThread('thread'), same(owner));
      expect(await client.openConversation(_request), same(owner));
      final published = <List<AcpConversationContentItem>>[];
      final watch = owner.source.watch((s) => published.add(s.content));
      addTearDown(watch.cancel);
      AcpAgentMessageChunkView message(int id, String text) =>
          AcpAgentMessageChunkView(
            AcpContentChunkView(
              messageId: AcpMessageId('$id'),
              content: AcpTextContentView(text: text),
            ),
          );
      _push(
        source,
        _page([for (var i = 0; i < 70; i++) message(i, 'part $i')]),
      );
      final firstPage = await owner.source.waitFor(
        (s) => s.content.length == 70,
      );
      expect(owner.state.openPending, isTrue);
      expect(owner.state.history, AcpConversationHistory.loadReplay);
      expect(published, [same(firstPage.content)]);
      _push(source, _page([message(69, ' continued'), message(70, 'part 70')]));
      final secondPage = await owner.source.waitFor(
        (s) => s.content.length == 71,
      );
      final messages = secondPage.content.cast<AcpConversationMessageItem>();
      expect(
        messages.map((item) => item.chunks.first.messageId!.value),
        List.generate(71, (i) => '$i'),
      );
      expect(
        messages[69].chunks.map(
          (chunk) => (chunk.content as AcpTextContentView).text,
        ),
        ['part 69', ' continued'],
      );
      expect(
        (firstPage.content.last as AcpConversationMessageItem).chunks,
        hasLength(1),
      );
      expect(published, [same(firstPage.content), same(secondPage.content)]);
      _push(source, _ready());
      await owner.source.waitFor((s) => s.ready);
      _push(source, _settled);
      await owner.source.waitFor((s) => !s.openPending);
      expect(port.calls.map((c) => c.$1), ['open']);
      watch.cancel();
      _push(source, _page([message(70, 'new turn after Ready')]));
      await owner.source.waitFor((s) => s.content.length == 72);
      _push(source, _update(message(70, ' continues live')));
      final live = await owner.source.waitFor((s) {
        final last = s.content.last as AcpConversationMessageItem;
        return last.chunks.length == 2;
      });
      expect(live.content, hasLength(72));
      expect(
        (live.content.last as AcpConversationMessageItem).chunks.map(
          (chunk) => (chunk.content as AcpTextContentView).text,
        ),
        ['new turn after Ready', ' continues live'],
      );
      expect(source.closeSignals, 0);
    },
  );

  test(
    'ordered setup and config replacement preserve unrelated identities',
    () async {
      final modes = AcpSessionModeStateView(
        currentModeId: const AcpModeId('ask'),
        availableModes: const [
          AcpSessionModeView(id: AcpModeId('ask'), name: 'Ask'),
        ],
      );
      final before = AcpConfigOptionsUpdateView(
        configOptions: const [
          AcpSessionConfigOptionView(
            id: _configId,
            name: 'Before',
            kind: AcpBooleanConfigView(currentValue: false),
          ),
        ],
      );
      final source = ControlledAcpObservation([
        _accepted,
        _update(before),
        _ready(configOptions: [], modes: modes),
        _settled,
      ]);
      final port = _port(source);
      final client = AcpSessionClient(port: port);
      addTearDown(client.dispose);
      final owner = await _open(client);
      expect(
        owner.state.configOptions,
        isEmpty,
        reason: 'Ready replaces replay config',
      );
      expect(owner.state.usesLegacyModes, isFalse);
      await expectLater(
        () => owner.setMode(const AcpModeId('ask')),
        throwsA(isA<AcpBusinessFailureView>()),
      );
      final state = owner.state;
      _push(source, _text('body'));
      await owner.source.waitFor((s) => s.content.isNotEmpty);
      expect(owner.state.configOptions, same(state.configOptions));
      expect(owner.state.modes, same(state.modes));
      expect(owner.state.pendingPermissions, same(state.pendingPermissions));
      final content = owner.state.content;
      final plan = AcpPlanView(
        entries: const [
          AcpPlanEntryView(
            content: 'one',
            priority: AcpPlanPriorityView.high,
            status: AcpPlanStatusView.inProgress,
          ),
        ],
      );
      _push(source, _update(plan));
      await owner.source.waitFor((s) => s.plan != null);
      expect(owner.state.plan, same(plan));
      expect(owner.state.content, same(content));
      _push(source, _update(before));
      await owner.source.waitFor(
        (s) => identical(s.configOptions, before.configOptions),
      );
      expect(owner.state.content, same(content));
      expect(owner.state.plan, same(plan));
      expect(() => owner.state.content.clear(), throwsUnsupportedError);
    },
  );

  test(
    'chunks group only adjacent roles and tool patches replace by original ID',
    () async {
      final source = ControlledAcpObservation([_accepted, _ready(), _settled]);
      final client = AcpSessionClient(port: _port(source));
      addTearDown(client.dispose);
      final owner = await _open(client);
      final frames = [
        _text('a'),
        _event(AcpActiveSkillsUpdatedEventView(['test-quality'])),
        _text('b'),
        _update(
          const AcpAgentThoughtChunkView(
            AcpContentChunkView(content: AcpTextContentView(text: 'think')),
          ),
        ),
        _text('c'),
        _update(
          AcpToolCallSessionUpdateView(
            AcpToolCallView(
              toolCallId: const AcpToolCallId('tool'),
              title: 'Read file',
              kind: AcpToolKindView.read,
              status: AcpToolCallStatusView.pending,
              rawInput: const AcpJsonString('input'),
            ),
          ),
        ),
        _text('after tool'),
        _update(
          AcpToolCallChangedView(
            AcpToolCallUpdateView(
              toolCallId: const AcpToolCallId('tool'),
              fields: AcpToolCallUpdateFieldsView(
                status: AcpToolCallStatusView.completed,
                rawOutput: const AcpJsonString('result'),
              ),
            ),
          ),
        ),
      ];
      source.frames.addAll(frames.skip(1));
      _push(source, frames.first);
      await owner.source.waitFor(
        (s) =>
            s.content
                .whereType<AcpConversationToolItem>()
                .firstOrNull
                ?.fields
                .status ==
            AcpToolCallStatusView.completed,
      );
      expect(owner.state.content.length, 5);
      final messages = owner.state.content
          .whereType<AcpConversationMessageItem>()
          .toList();
      expect(messages.map((m) => m.kind), [
        AcpConversationMessageKind.assistant,
        AcpConversationMessageKind.thought,
        AcpConversationMessageKind.assistant,
        AcpConversationMessageKind.assistant,
      ]);
      expect(
        messages.first.chunks.map(
          (c) => (c.content as AcpTextContentView).text,
        ),
        ['a', 'b'],
      );
      final tool = owner.state.content
          .whereType<AcpConversationToolItem>()
          .single;
      expect(tool.toolCallId, const AcpToolCallId('tool'));
      expect(tool.fields.title, 'Read file');
      expect((tool.fields.rawInput as AcpJsonString).value, 'input');
      expect((tool.fields.rawOutput as AcpJsonString).value, 'result');
    },
  );

  test('config failure retains intervening notification and blocks first send until acknowledged', () async {
    final source = ControlledAcpObservation([
      _accepted,
      _ready(configOptions: []),
      _settled,
    ]);
    final port = _port(source)..configureResult = Completer<void>();
    final client = AcpSessionClient(port: port);
    addTearDown(client.dispose);
    final owner = await _open(client);
    final configure = owner.configure(_configId, _value);
    await expectLater(
      () => owner.configure(_configId, _value),
      throwsA(isA<AcpBusinessFailureView>()),
    );
    await expectLater(
      owner.send(_input),
      throwsA(isA<AcpBusinessFailureView>()),
    );
    final pushed = AcpConfigOptionsUpdateView(
      configOptions: const [
        AcpSessionConfigOptionView(
          id: _configId,
          name: 'Pushed',
          kind: AcpBooleanConfigView(currentValue: true),
        ),
      ],
    );
    _push(source, _update(pushed));
    await owner.source.waitFor(
      (s) => identical(s.configOptions, pushed.configOptions),
    );
    final failure = AcpBusinessFailureView(
      kind: AcpBusinessFailureKindView.invalidOption,
      message: 'set rejected',
    );
    final check = expectLater(configure, throwsA(same(failure)));
    port.configureResult!.completeError(failure);
    await check;
    expect(owner.state.configPending, isFalse);
    expect(owner.state.configOptions, same(pushed.configOptions));
    expect(owner.state.configError, same(failure));
    await expectLater(
      owner.send(_input),
      throwsA(isA<AcpBusinessFailureView>()),
    );
    expect(port.calls.where((c) => c.$1 == 'prompt'), isEmpty);
    owner.dismissError();
    expect(await owner.send(_input), same(_run));
    expect((port.calls.last.$2 as AcpPromptRequestView).target, same(_target));
  });

  test('config success waits for ordered result and does not roll back later pushes', () async {
    final source = ControlledAcpObservation([
      _accepted,
      _ready(configOptions: []),
      _settled,
    ]);
    final port = _port(source)..configureResult = Completer<void>();
    final client = AcpSessionClient(port: port);
    addTearDown(client.dispose);
    final owner = await _open(client);
    final configured = owner.configure(_configId, _value);
    port.configureResult!.complete();
    await configured;
    expect(
      owner.state.configPending,
      isTrue,
      reason: 'Command Future is not a configuration snapshot',
    );
    await expectLater(
      owner.send(_input),
      throwsA(isA<AcpBusinessFailureView>()),
    );
    final response = AcpConfiguredResponseView(configOptions: []);
    _push(source, _event(AcpConfiguredEventView(response)));
    await owner.source.waitFor((s) => !s.configPending);
    expect(owner.state.configOptions, same(response.configOptions));
    expect(owner.state.configError, isNull);
    final notification = AcpConfigOptionsUpdateView(
      configOptions: const [
        AcpSessionConfigOptionView(
          id: _configId,
          name: 'Newest',
          kind: AcpBooleanConfigView(currentValue: false),
        ),
      ],
    );
    _push(source, _update(notification));
    await owner.source.waitFor(
      (s) => identical(s.configOptions, notification.configOptions),
    );
    expect(await owner.send(_input), _run);
  });

  test('legacy mode uses formal command and notifications only when config is absent', () async {
    final modes = AcpSessionModeStateView(
      currentModeId: const AcpModeId('ask'),
      availableModes: const [
        AcpSessionModeView(id: AcpModeId('act'), name: 'Act'),
      ],
    );
    final source = ControlledAcpObservation([
      _accepted,
      _ready(modes: modes),
      _settled,
    ]);
    final port = _port(source)..modeResult = Completer<void>();
    final client = AcpSessionClient(port: port);
    addTearDown(client.dispose);
    final owner = await _open(client);
    expect(owner.state.usesLegacyModes, isTrue);
    final set = owner.setMode(const AcpModeId('act'));
    _push(source, _event(const AcpModeSetEventView(AcpModeId('act'))));
    await owner.source.waitFor(
      (s) => s.modes?.currentModeId == const AcpModeId('act'),
    );
    expect(owner.state.configPending, isTrue);
    port.modeResult!.complete();
    await set;
    expect(owner.state.configPending, isFalse);
    expect(port.calls.last.$1, 'setMode');
    expect((port.calls.last.$2 as AcpSetModeRequestView).target, same(_target));
  });

  test('permission and interrupt continue during set; stale and unoffered answers never cross port', () async {
    final source = ControlledAcpObservation([_accepted, _ready(), _settled]);
    final port = _port(source)..configureResult = Completer<void>();
    final client = AcpSessionClient(port: port);
    addTearDown(client.dispose);
    final owner = await _open(client);
    await owner.send(_input);
    final set = owner.configure(_configId, _value);
    final permission = _permission();
    _push(source, _event(permission));
    await owner.source.waitFor((s) => s.pendingPermissions.isNotEmpty);
    expect(owner.state.pendingPermissions.single, same(permission));
    expect(owner.state.pendingPermissions.single.request.options.length, 2);
    await expectLater(
      owner.answerPermission(
        _permissionId,
        const AcpPermissionOptionId('invented'),
      ),
      throwsA(isA<AcpBusinessFailureView>()),
    );
    await owner.answerPermission(
      _permissionId,
      const AcpPermissionOptionId('reject'),
    );
    final answer = port.calls.last.$2 as AcpPermissionAnswerRequestView;
    expect(answer.target, same(_target));
    expect(answer.permissionId, same(_permissionId));
    expect(answer.optionId, const AcpPermissionOptionId('reject'));
    await expectLater(
      owner.answerPermission(_permissionId, null),
      throwsA(isA<AcpBusinessFailureView>()),
    );
    _push(source, _event(permission));
    await owner.source.waitFor((s) => s.pendingPermissions.isNotEmpty);
    await owner.interrupt();
    expect(owner.state.pendingPermissions, isEmpty);
    expect(
      owner.state.activeRun,
      _run,
      reason: 'Interrupt is not prompt completion',
    );
    expect((port.calls.last.$2 as AcpInterruptRequestView).run, _run);
    _push(source, _text('tail while configuring'));
    await owner.source.waitFor((s) => s.content.length == 2);
    _push(
      source,
      _event(
        AcpConfiguredEventView(AcpConfiguredResponseView(configOptions: [])),
      ),
    );
    port.configureResult!.complete();
    await set;
    await owner.source.waitFor((s) => !s.configPending);
  });

  test(
    'Completed before prompt Future and late old Future cannot reset a new run',
    () async {
      final source = ControlledAcpObservation([_accepted, _ready(), _settled]);
      final oldResult = Completer<AcpRunIdView>();
      final port = _port(source)..promptResult = oldResult;
      final client = AcpSessionClient(port: port);
      addTearDown(client.dispose);
      final owner = await _open(client);
      final first = owner.send(_input);
      expect(owner.state.sendPending, isTrue);
      final completed = _completion(_run);
      _push(source, _event(AcpCompletedEventView(completed)));
      await owner.source.waitFor((s) => s.lastCompleted != null);
      expect(owner.state.sendPending, isFalse);
      port.promptResult = null;
      port.run = _nextRun;
      expect(await owner.send(_input), _nextRun);
      oldResult.complete(_run);
      expect(await first, _run);
      expect(owner.state.activeRun, _nextRun);
      expect(owner.state.lastCompleted, same(completed));
      _push(source, _text('not completion'));
      await owner.source.waitFor((s) => s.content.length == 3);
      expect(owner.state.activeRun, _nextRun);
      _push(source, _event(AcpCompletedEventView(_completion(_nextRun))));
      await owner.source.waitFor((s) => s.activeRun == null);
    },
  );

  test('only initialized capabilities enable nontext blocks; capabilities stay nullable', () async {
    final source = ControlledAcpObservation([_accepted, _ready(), _settled]);
    final port = _port(source);
    final client = AcpSessionClient(port: port);
    addTearDown(client.dispose);
    final owner = await _open(client);
    expect(owner.state.capabilities, isNull);
    const image = [AcpImageContentView(data: 'base64', mimeType: 'image/png')];
    await expectLater(
      owner.send(image),
      throwsA(isA<AcpBusinessFailureView>()),
    );
    _push(source, _event(const AcpInitializedEventView(_capabilities)));
    await owner.source.waitFor((s) => s.capabilities != null);
    expect(owner.state.capabilities, same(_capabilities));
    await expectLater(
      owner.send(const [
        AcpAudioContentView(data: 'audio', mimeType: 'audio/wav'),
      ]),
      throwsA(isA<AcpBusinessFailureView>()),
    );
    expect(await owner.send(image), _run);
    expect(port.calls.where((c) => c.$1 == 'prompt').length, 1);
  });

  for (final end in ['gap', 'eof', 'failure']) {
    test(
      '$end preserves active run without success or automatic reopen',
      () async {
        final source = ControlledAcpObservation([
          _accepted,
          _ready(),
          _settled,
        ]);
        final port = _port(source);
        final client = AcpSessionClient(port: port);
        addTearDown(client.dispose);
        final owner = await _open(client);
        await owner.send(_input);
        if (end == 'gap') {
          _push(
            source,
            _event(const AcpGapEventView(AcpObservationGapView.windowExceeded)),
          );
        } else if (end == 'eof') {
          _push(source, null);
        } else {
          source.read!.completeError(StateError('disconnected'));
        }
        await owner.source.waitFor((s) => s.observationEnded);
        expect(owner.state.disconnected, end == 'eof');
        expect(owner.state.history, AcpConversationHistory.loadReplay);
        expect(owner.state.activeRun, _run);
        expect(owner.state.lastCompleted, isNull);
        await expectLater(
          owner.send(_input),
          throwsA(isA<AcpBusinessFailureView>()),
        );
        expect(port.calls.map((c) => c.$1), ['open', 'prompt']);
      },
    );
  }

  test('resource links do not require embedded context capability', () async {
    final source = ControlledAcpObservation([_accepted, _ready(), _settled]);
    final port = _port(source);
    final client = AcpSessionClient(port: port);
    addTearDown(client.dispose);
    final owner = await _open(client);
    const link = AcpResourceLinkView(name: 'file', uri: 'file:///example');
    expect(await owner.send(const [link]), _run);
    expect(owner.state.capabilities, isNull);
    expect(
      (port.calls.last.$2 as AcpPromptRequestView).content.single,
      same(link),
    );
  });

  test(
    'late interrupt completion cannot clear the next run permission',
    () async {
      final source = ControlledAcpObservation([_accepted, _ready(), _settled]);
      final port = _port(source)..interruptResult = Completer<void>();
      final client = AcpSessionClient(port: port);
      addTearDown(client.dispose);
      final owner = await _open(client);
      await owner.send(_input);
      final interrupting = owner.interrupt();
      _push(source, _event(AcpCompletedEventView(_completion(_run))));
      await owner.source.waitFor((s) => s.lastCompleted != null);
      port.run = _nextRun;
      await owner.send(_input);
      final permission = _permission();
      _push(source, _event(permission));
      await owner.source.waitFor((s) => s.pendingPermissions.isNotEmpty);
      port.interruptResult!.complete();
      await interrupting;
      expect(owner.state.activeRun, _nextRun);
      expect(owner.state.pendingPermissions.single, same(permission));
    },
  );

  test('permission failure retains request and explicit cancellation reaches original responder', () async {
    final source = ControlledAcpObservation([_accepted, _ready(), _settled]);
    final port = _port(source);
    final client = AcpSessionClient(port: port);
    addTearDown(client.dispose);
    final owner = await _open(client);
    final permission = _permission();
    _push(source, _event(permission));
    await owner.source.waitFor((s) => s.pendingPermissions.isNotEmpty);
    final error = StateError('answer failed');
    port.commandError = error;
    await expectLater(
      owner.answerPermission(_permissionId, null),
      throwsA(same(error)),
    );
    expect(owner.state.pendingPermissions.single, same(permission));
    port.commandError = null;
    await owner.answerPermission(_permissionId, null);
    expect(owner.state.pendingPermissions, isEmpty);
    final answer = port.calls.last.$2 as AcpPermissionAnswerRequestView;
    expect(answer.optionId, isNull);
    expect(answer.permissionId, same(_permissionId));
    _push(source, _event(permission));
    await owner.source.waitFor((s) => s.pendingPermissions.isNotEmpty);
    expect(await owner.closeMember(), same(port.closeValue));
    expect(owner.state.pendingPermissions, isEmpty);
    expect(owner.state.ready, isFalse);
    expect(
      source.closeSignals,
      0,
      reason: 'Business close is distinct from observation release',
    );
  });

  test(
    'Completed before same prompt Future cannot resurrect its active run',
    () async {
      final source = ControlledAcpObservation([_accepted, _ready(), _settled]);
      final port = _port(source)..promptResult = Completer<AcpRunIdView>();
      final client = AcpSessionClient(port: port);
      addTearDown(client.dispose);
      final owner = await _open(client);
      final sending = owner.send(_input);
      _push(source, _event(AcpCompletedEventView(_completion(_run))));
      await owner.source.waitFor((s) => s.lastCompleted != null);
      port.promptResult!.complete(_run);
      await sending;
      expect(owner.state.sendPending, isFalse);
      expect(owner.state.activeRun, isNull);
    },
  );

  test(
    'resident without observation makes unavailable temporary history explicit',
    () async {
      final source = ControlledAcpObservation([
        AcpAcceptedFrameView(target: _target, hasObservation: false),
        _settled,
      ])..eof = true;
      final port = _port(source);
      final client = AcpSessionClient(port: port);
      addTearDown(client.dispose);
      final owner = await client.openConversation(_request);
      await owner.source.waitFor((s) => s.observationEnded);
      expect(
        owner.state.history,
        AcpConversationHistory.residentWithoutObservation,
      );
      expect(owner.state.ready, isFalse);
      expect(owner.state.openPending, isFalse);
      expect(owner.state.content, isEmpty);
      expect(owner.state.capabilities, isNull);
      expect(port.calls.map((c) => c.$1), ['open']);
    },
  );

  test('Client dispose joins owner read and retains failed cleanup for retry without closing business', () async {
    final source = ControlledAcpObservation([_accepted, _ready(), _settled]);
    final port = _port(source);
    final client = AcpSessionClient(port: port);
    final owner = await _open(client);
    source.cleanupError = StateError('release failed');
    await expectLater(client.dispose(), throwsStateError);
    expect(client.conversationForThread('thread'), same(owner));
    expect(source.read!.isCompleted, isTrue);
    source.cleanupError = null;
    source.cleanup = Completer<void>();
    var done = false;
    final disposing = client.dispose().then((_) => done = true);
    await Future<void>.delayed(Duration.zero);
    expect(done, isFalse);
    source.cleanup!.complete();
    await disposing;
    expect(client.conversationForThread('thread'), isNull);
    expect(port.calls.map((c) => c.$1), ['open']);
    await expectLater(
      owner.send(_input),
      throwsA(isA<AcpObservationDisposed>()),
    );
  });

  test('dispose during admission releases late resource and joins its owner admission', () async {
    final port = ControlledAcpBusinessPort()
      ..admission = Completer<AcpSessionObservationPort>();
    final client = AcpSessionClient(port: port);
    final opening = client.openConversation(_request);
    final rejected = expectLater(
      opening,
      throwsA(isA<AcpObservationDisposed>()),
    );
    final disposing = client.dispose();
    final source = ControlledAcpObservation([_accepted])
      ..cleanup = Completer<void>();
    port.admission!.complete(source);
    await rejected;
    var done = false;
    unawaited(disposing.then((_) => done = true));
    await Future<void>.delayed(Duration.zero);
    expect(done, isFalse);
    source.cleanup!.complete();
    await disposing;
    expect(source.closes, 1);
    expect(port.calls.map((c) => c.$1), ['open']);
  });

  test('resident replay does not regress the accepted usage and session info snapshot', () async {
    final snapshot = AcpSessionInfoSnapshotView(
      usage: AcpUsageSnapshotView(
        used: BigInt.from(48000),
        size: BigInt.from(200000),
        updatedAt: 1700000010,
      ),
      cost: const AcpCostSnapshotView(
        amount: 0.42,
        currency: 'USD',
        updatedAt: 1700000011,
      ),
      textPerformance: const AcpTextPerformanceSnapshotView(
        estimatedOutputTokens: 120,
        responseMillis: 2500,
        updatedAt: 1700000012,
      ),
      measuredThroughput: _measurement(_run),
      lastStopReason: 'endTurn',
      serverInfo: const AcpServerInfoView(
        name: 'claude-code',
        version: '1.4.5',
        title: 'Claude Code',
      ),
      activeConfig: const [
        AcpConfigItemSnapshotView(
          id: 'model',
          name: 'Model',
          category: 'model',
          valueId: 'sonnet',
          valueLabel: 'Claude Sonnet',
        ),
      ],
      completedTurns: 3,
      updatedAt: 1700000012,
    );
    final source = ControlledAcpObservation([
      AcpAcceptedFrameView(
        target: _target,
        hasObservation: true,
        infoSnapshot: snapshot,
      ),
      _page([
        AcpUsageUpdateView(
          used: BigInt.from(1000),
          size: BigInt.from(10000),
          cost: const AcpCostView(amount: 0.10, currency: 'USD'),
        ),
      ]),
      _ready(),
      _settled,
    ]);
    final client = AcpSessionClient(port: _port(source));
    addTearDown(client.dispose);
    final owner = await _open(client);
    expect(
      (owner.state.content.single as AcpConversationUpdateItem).update,
      isA<AcpUsageUpdateView>().having(
        (usage) => usage.used,
        'historical usage',
        BigInt.from(1000),
      ),
    );
    expect(owner.state.metricsLive, isFalse);
    expect(owner.state.latestUsage?.used, BigInt.from(48000));
    expect(owner.state.latestUsage?.size, BigInt.from(200000));
    expect(owner.state.latestCost, (amount: 0.42, currency: 'USD'));
    expect(owner.state.textPerformance, (
      estimatedOutputTokens: 120,
      responseMillis: 2500,
    ));
    expect(owner.state.measuredTokensPerSecond, 150);
    expect(owner.state.serverInfo?.version, '1.4.5');
    expect(owner.state.snapshotConfig.single.valueLabel, 'Claude Sonnet');
    expect(owner.state.lastStopReasonRaw, 'endTurn');
    expect(owner.state.completedTurns, 3);
    expect(
      owner.state.snapshotUpdatedAt,
      DateTime.fromMillisecondsSinceEpoch(1700000012 * 1000, isUtc: true),
    );
    expect(
      owner.state.usageUpdatedAt,
      DateTime.fromMillisecondsSinceEpoch(1700000010 * 1000, isUtc: true),
    );
    expect(
      owner.state.costUpdatedAt,
      DateTime.fromMillisecondsSinceEpoch(1700000011 * 1000, isUtc: true),
    );
    expect(
      owner.state.textPerformanceUpdatedAt,
      DateTime.fromMillisecondsSinceEpoch(1700000012 * 1000, isUtc: true),
    );
  });

  test(
    'resident measurement survives retained text through its completion',
    () async {
      const baseline = (estimatedOutputTokens: 120, responseMillis: 2500);
      const backlog = (estimatedOutputTokens: 10, responseMillis: 500);
      const live = (estimatedOutputTokens: 8, responseMillis: 600);

      final source = ControlledAcpObservation([
        AcpAcceptedFrameView(
          target: _target,
          hasObservation: true,
          infoSnapshot: AcpSessionInfoSnapshotView(
            textPerformance: const AcpTextPerformanceSnapshotView(
              estimatedOutputTokens: 120,
              responseMillis: 2500,
              updatedAt: 1700000012,
            ),
            measuredThroughput: _measurement(_nextRun),
            completedTurns: 2,
            updatedAt: 1700000012,
          ),
        ),
        _ready(),
        _settled,
      ]);
      final receipt = Completer<AcpRunIdView>();
      final client = AcpSessionClient(
        port: _port(source)..promptResult = receipt,
      );
      addTearDown(client.dispose);
      final owner = await _open(client);
      expect(owner.state.measuredTokensPerSecond, 150);
      final sending = owner.send(_input);

      _push(source, _timedText('earlier run', backlog));
      _push(source, _event(AcpCompletedEventView(_completion(_run))));
      _push(source, _timedText('measured run', backlog));
      await owner.source.waitFor((state) => state.content.length == 3);
      expect(owner.state.measuredTokensPerSecond, 150);
      expect(owner.state.textPerformance, baseline);
      expect(owner.state.sendPending, isTrue);

      _push(
        source,
        _event(
          AcpCompletedEventView(
            _completion(_nextRun, textPerformance: baseline),
          ),
        ),
      );
      _push(source, _event(AcpActiveSkillsUpdatedEventView(['skill'])));
      await owner.source.waitFor((state) => state.activeSkills.isNotEmpty);
      expect(owner.state.measuredTokensPerSecond, 150);
      expect(owner.state.completedTurns, 2);
      expect(owner.state.sendPending, isTrue);

      // The new run can stream before its command returns. No watch update
      // will replay the measurement that was already delivered in Accepted.
      _push(source, _timedText('new run', live));
      await owner.source.waitFor((state) => state.content.length == 4);
      expect(owner.state.measuredTokensPerSecond, isNull);
      expect(owner.state.textPerformance, live);
      expect(owner.state.sendPending, isTrue);
      final newRun = AcpRunIdView(
        instance: _nextRun.instance,
        sequence: _nextRun.sequence + BigInt.one,
      );
      receipt.complete(newRun);
      expect(await sending, newRun);
      expect(owner.state.activeRun, newRun);
    },
  );

  test(
    'resident estimate keeps its run and progress across retained text',
    () async {
      const baseline = (estimatedOutputTokens: 120, responseMillis: 2500);
      const earlier = (estimatedOutputTokens: 10, responseMillis: 500);
      const live = (estimatedOutputTokens: 140, responseMillis: 2600);
      final source = ControlledAcpObservation([
        AcpAcceptedFrameView(
          target: _target,
          hasObservation: true,
          infoSnapshot: AcpSessionInfoSnapshotView(
            textPerformance: const AcpTextPerformanceSnapshotView(
              estimatedOutputTokens: 120,
              responseMillis: 2500,
              updatedAt: 1700000012,
            ),
            textPerformanceRun: _nextRun,
            completedTurns: 1,
            updatedAt: 1700000012,
          ),
        ),
        _ready(),
        _settled,
      ]);
      final client = AcpSessionClient(port: _port(source));
      addTearDown(client.dispose);
      final owner = await _open(client);
      final baselineTime = owner.state.textPerformanceUpdatedAt;

      _push(source, _timedText('earlier run', earlier, run: _run));
      _push(
        source,
        _event(
          AcpCompletedEventView(_completion(_run, textPerformance: earlier)),
        ),
      );
      _push(
        source,
        _timedText('earlier in current run', earlier, run: _nextRun),
      );
      await owner.source.waitFor((state) => state.content.length == 2);
      expect(owner.state.lastCompleted, isNull);
      expect(owner.state.completedTurns, 1);
      expect(owner.state.textPerformance, baseline);
      expect(owner.state.textPerformanceUpdatedAt, baselineTime);

      _push(source, _timedText('current output', live, run: _nextRun));
      _push(source, _event(AcpActiveSkillsUpdatedEventView(['skill'])));
      await owner.source.waitFor((state) => state.activeSkills.isNotEmpty);
      expect(owner.state.textPerformance, live);
    },
  );

  test(
    'external run text rejects a delayed measurement for the preceding run',
    () async {
      final source = ControlledAcpObservation([_accepted, _ready(), _settled]);
      final client = AcpSessionClient(port: _port(source));
      addTearDown(client.dispose);
      final owner = await _open(client);
      const live = (estimatedOutputTokens: 8, responseMillis: 600);

      await owner.send(_input);
      _push(source, _event(AcpCompletedEventView(_completion(_run))));
      await owner.source.waitFor((state) => state.lastCompleted?.run == _run);

      _push(source, _timedText('externally started run', live, run: _nextRun));
      _push(source, _measured(_run));
      _push(source, _event(AcpActiveSkillsUpdatedEventView(['skill'])));
      await owner.source.waitFor((state) => state.activeSkills.isNotEmpty);
      expect(owner.state.activeRun, isNull);
      expect(owner.state.sendPending, isFalse);
      expect(owner.state.measuredTokensPerSecond, isNull);
      expect(owner.state.textPerformance, live);

      _push(source, _event(AcpCompletedEventView(_completion(_nextRun))));
      _push(source, _measured(_nextRun, tokens: 120));
      await owner.source.waitFor(
        (state) => state.measuredTokensPerSecond == 200,
      );
    },
  );

  test('live metric timestamps advance independently when cost is omitted or performance updates', () async {
    final source = ControlledAcpObservation([_accepted, _ready(), _settled]);
    final client = AcpSessionClient(port: _port(source));
    addTearDown(client.dispose);
    final owner = await _open(client);
    await owner.source.waitFor((s) => s.ready);

    _push(
      source,
      _event(
        AcpUpdateEventView(
          AcpSessionNotificationView(
            sessionId: _remote,
            update: AcpUsageUpdateView(
              used: BigInt.from(100),
              size: BigInt.from(1000),
              cost: const AcpCostView(amount: 0.1, currency: 'USD'),
            ),
          ),
        ),
      ),
    );
    await owner.source.waitFor((s) => s.latestCost != null);
    final firstCostAt = owner.state.costUpdatedAt;
    final firstUsageAt = owner.state.usageUpdatedAt;
    expect(firstCostAt, isNotNull);
    expect(firstUsageAt, isNotNull);
    expect(owner.state.textPerformanceUpdatedAt, isNull);

    await Future<void>.delayed(const Duration(milliseconds: 5));
    _push(
      source,
      _event(
        AcpUpdateEventView(
          AcpSessionNotificationView(
            sessionId: _remote,
            update: AcpUsageUpdateView(
              used: BigInt.from(200),
              size: BigInt.from(1000),
            ),
          ),
        ),
      ),
    );
    await owner.source.waitFor((s) => s.latestUsage?.used == BigInt.from(200));
    expect(owner.state.usageUpdatedAt!.isAfter(firstUsageAt!), isTrue);
    expect(owner.state.costUpdatedAt, firstCostAt);
    expect(owner.state.textPerformanceUpdatedAt, isNull);

    _push(
      source,
      _event(
        const AcpUpdateEventView(
          AcpSessionNotificationView(
            sessionId: _remote,
            update: AcpAgentMessageChunkView(
              AcpContentChunkView(content: AcpTextContentView(text: 'hi')),
            ),
          ),
          textPerformance: (estimatedOutputTokens: 16, responseMillis: 500),
        ),
      ),
    );
    await owner.source.waitFor((s) => s.textPerformanceUpdatedAt != null);
    expect(owner.state.costUpdatedAt, firstCostAt);
  });
}

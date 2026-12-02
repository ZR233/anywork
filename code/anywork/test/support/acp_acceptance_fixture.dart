import 'dart:async';
import 'dart:collection';

import 'package:anywork_client/acp_sessions.dart';
import 'package:flutter_test/flutter_test.dart';

import '../../../anywork_client/test/support/acp_business_port.dart';
import '../../integration_test/support/agy_host_trace.dart';

const remote = AcpRemoteSessionId('fixture-remote');
final target = AcpSessionTargetView(
  sessionId: 'fixture-session',
  agentId: 'fixture-agent',
  threadId: 'fixture-thread',
  instance: BigInt.one,
);
AcpSessionFrameView event(AcpSessionEventView v) => AcpEventFrameView(v);
AcpSessionFrameView entryPage(Iterable<AcpEntryChangeView> changes) =>
    event(AcpEntryPageEventView(changes));
AcpMessageEntryChangeView message(
  int index, {
  required int part,
  required AcpEntryKindView kind,
  required Iterable<AcpContentBlockView> content,
  AcpMessageId? messageId,
}) => AcpMessageEntryChangeView(
  index: index,
  part: part,
  kind: kind,
  chunks: content.map(
    (block) => AcpContentChunkView(content: block, messageId: messageId),
  ),
);
AcpMessageEntryChangeView user(
  int index,
  String text,
  AcpMessageId messageId,
) => message(
  index,
  part: 0,
  kind: AcpEntryKindView.user,
  content: [AcpTextContentView(text: text)],
  messageId: messageId,
);
AcpToolEntryChangeView tool(
  int index, {
  required String id,
  String? name,
  String title = 'Fixture',
  AcpToolCallStatusView status = AcpToolCallStatusView.completed,
  Iterable<AcpToolCallContentView> content = const [],
  AcpJsonValue? rawInput,
  AcpJsonValue? rawOutput,
}) => AcpToolEntryChangeView(
  index: index,
  call: AcpToolCallView(
    toolCallId: AcpToolCallId(id),
    title: title,
    name: name,
    kind: AcpToolKindView.execute,
    status: status,
    content: content,
    rawInput: rawInput,
    rawOutput: rawOutput,
  ),
);

void push(ControlledAcpObservation source, AcpSessionFrameView frame) {
  final pending = source.read;
  if (pending != null && !pending.isCompleted) {
    pending.complete(frame);
  } else {
    source.frames.add(frame);
  }
}

AcpJsonValue raw(dynamic value) => switch (value) {
  null => const AcpJsonNull(),
  bool v => AcpJsonBool(v),
  int v => AcpJsonInteger(BigInt.from(v)),
  String v => AcpJsonString(v),
  List v => AcpJsonArray(v.map(raw)),
  Map v => AcpJsonObject(v.map((k, v) => MapEntry(k.toString(), raw(v)))),
  _ => throw StateError('unsupported fixture value'),
};

final class FixturePort implements AcpBusinessPort {
  FixturePort(this.source, Iterable<int> promptEntryIndices)
    : _promptEntryIndices = Queue.of(promptEntryIndices);

  final ControlledAcpObservation source;
  final Queue<int> _promptEntryIndices;
  final calls = <(String, Object)>[];
  Completer<void>? promptAdmission;
  int _promptSequence = 0;

  @override
  Future<AcpSessionObservationPort> open(
    OpenAcpSessionRequestView request,
  ) async {
    calls.add(('open', request));
    return source;
  }

  @override
  Future<AcpRunIdView> prompt(AcpPromptRequestView request) async {
    calls.add(('prompt', request));
    final run = AcpRunIdView(
      instance: request.target.instance,
      sequence: BigInt.from(++_promptSequence),
    );
    if (request.content.isNotEmpty) {
      push(
        source,
        entryPage([
          message(
            _promptEntryIndices.removeFirst(),
            part: 0,
            kind: AcpEntryKindView.user,
            content: request.content,
          ),
        ]),
      );
    }
    await promptAdmission?.future;
    return run;
  }

  @override
  dynamic noSuchMethod(Invocation invocation) => throw UnsupportedError(
    'Unexpected fixture call ${invocation.memberName}',
  );
}

class Fixture {
  Fixture(this.source, this.port, this.owner);
  final ControlledAcpObservation source;
  final FixturePort port;
  final AcpConversationSession owner;
  static Future<Fixture> open({
    String? replay,
    Iterable<int> promptEntryIndices = const [],
  }) async {
    final source = ControlledAcpObservation([
      AcpAcceptedFrameView(target: target, hasObservation: true),
      if (replay != null)
        entryPage([user(0, replay, const AcpMessageId('fixture-replay'))]),
      event(AcpReadyEventView(AcpNewSessionResponseView(sessionId: remote))),
      const AcpSettledFrameView(AcpSuccessView<void>(null)),
    ]);
    final port = FixturePort(source, promptEntryIndices);
    final client = AcpSessionClient(port: port);
    addTearDown(client.dispose);
    final owner = await client.openConversation(
      OpenAcpSessionRequestView(
        accountId: 'fixture',
        expectedConnectionRevision: BigInt.one,
        workspaceId: 'fixture-workspace',
        threadId: target.threadId,
        intent: const AcpLoadIntentView(remote),
      ),
    );
    await owner.source.waitFor((s) => s.ready && !s.openPending);
    return Fixture(source, port, owner);
  }

  Future<void> complete() async {
    final run = owner.state.activeRun!;
    push(
      source,
      event(
        AcpCompletedEventView(
          AcpCompletedRunView(
            run: run,
            completionSequence: run.sequence,
            result: const AcpSuccessView(
              AcpPromptResponseView(stopReason: AcpStopReasonView.endTurn),
            ),
            summary: 'fixture',
            truncated: false,
          ),
        ),
      ),
    );
    await owner.source.waitFor(
      (s) => s.lastCompleted?.run == run && s.activeRun == null,
    );
  }

  Future<AgyHostTrace> calls(List<AcpToolEntryChangeView> entries) async {
    push(source, entryPage(entries));
    final state = await owner.source.waitFor(
      (s) =>
          s.observationEnded ||
          s.content.whereType<AcpConversationToolItem>().length ==
              entries.length,
    );
    expect(state.error, isNull);
    return AgyHostTrace(state.content);
  }
}

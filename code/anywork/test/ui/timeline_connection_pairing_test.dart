import 'package:anywork/src/app/app_graph.dart';
import 'package:anywork/src/features/conversation/timeline/state/chat_item_presentation.dart';
import 'package:anywork/src/features/conversation/timeline/state/timeline_feed_projection.dart';
import 'package:anywork/src/presentation/view_models/timeline_session_owner.dart';
import 'package:anywork_client/studio_client.dart';
import 'package:flutter/widgets.dart';
import 'package:flutter_test/flutter_test.dart';

import '../support/conversation_feed_fixtures.dart';
import '../support/pump_client_future.dart';
import '../support/recording_demo_transport.dart';
import '../support/test_app_lifecycle.dart';
import '../support/test_statistics_feed.dart';

const _threadId = 'thread-main';

TimelineConnectionNotice _notice({
  required int seq,
  required String state,
  String entityId = 'conn:model:run1:att1:1',
  int? previousBoundarySeq,
  int? durationMs,
  int? occurredAtMs,
}) => TimelineConnectionNotice(
  id: 'msg:$seq',
  seq: seq,
  previousBoundarySeq: previousBoundarySeq ?? seq - 1,
  entityId: entityId,
  scope: 'model',
  state: state,
  transport: 'ws',
  attempt: 1,
  maxAttempts: 5,
  recoverable: true,
  reasonKind: 'connectionLimitReached',
  reason: 'limit reached',
  durationMs: durationMs,
  occurredAtMs: occurredAtMs,
);

Future<({AppGraph graph, RecordingConversationFeed feed})> _openTimeline(
  WidgetTester tester,
  String clientId,
) async {
  final transport = RecordingDemoTransport();
  final graph = testAppGraph(
    transport: transport,
    statisticsFeed: const TestStatisticsFeedPort(),
    clientId: clientId,
  );
  addTearDown(() async {
    final report = await pumpClientFuture(
      tester,
      graph.close(budget: testCloseBudget()),
      'close $clientId',
    );
    expect(report.complete, isTrue, reason: describeTestCloseReport(report));
  });
  await tester.pumpWidget(const SizedBox.shrink());
  await pumpClientFuture(tester, graph.client.bootstrap(), 'bootstrap');
  graph.setConversationPageVisible(true);
  await pumpClientFuture(
    tester,
    graph.client.directoryCommands.selectThread(_threadId),
    'select thread',
  );
  graph.timeline.updateReadDemand(50);
  await pumpClientFuture(
    tester,
    timelineReady(graph.timeline, _threadId),
    'initial reset',
  );
  return (graph: graph, feed: transport.feedFor(_threadId));
}

Future<void> _apply(
  WidgetTester tester,
  AppGraph graph,
  RecordingConversationFeed feed,
  TimelinePatch patch,
  bool Function() applied,
  String stage,
) async {
  await feed.emitAndWait(ConversationTimeline(patch: patch));
  await pumpClientUntil(tester, applied, stage);
}

List<String> _ids(TimelineDisplayLease lease) => [
  for (final message in lease.controller.messages) message.id,
];

void main() {
  testWidgets('only the last report gets actions once its turn completes', (
    tester,
  ) async {
    final (:graph, :feed) = await _openTimeline(tester, 'final-report');
    final lease = graph.timeline.lease(_threadId)!;
    TimelineAssistantText report(int seq) => TimelineAssistantText(
      id: 'msg:$seq',
      seq: seq,
      turnId: 'turn',
      channel: 'final',
      text: 'report $seq',
      outcome: 'completed',
      isFinalTurnDelivery: true,
    );
    const done = TimelineTurnOutcome(
      id: 'msg:4',
      seq: 4,
      turnId: 'turn',
      outcome: 'completed',
      occurredAtMs: 1700000000000,
    );
    ChatItemPresentation row(int i) =>
        chatItemPresentationOf(lease.controller.messages[i])!;
    await _apply(
      tester,
      graph,
      feed,
      TimelineReset(
        items: [report(2), report(3)],
        hasMoreOlder: true,
        olderCursor: 'older',
        revision: 10,
      ),
      () => lease.loadedCount == 2,
      'running',
    );
    expect(row(0).showsTextCopy, isFalse);
    expect(row(1).showsTextCopy, isFalse);
    await _apply(
      tester,
      graph,
      feed,
      TimelineAppend(items: const [done]),
      () => row(1).showsTextCopy,
      'completed',
    );
    expect(row(1).completedAt?.millisecondsSinceEpoch, done.occurredAtMs);
    expect(row(0).showsTextCopy, isFalse);
    await _apply(
      tester,
      graph,
      feed,
      TimelinePrependOlder(items: [report(1)], hasMoreOlder: false),
      () => lease.loadedCount == 3,
      'older',
    );
    expect(row(0).showsTextCopy, isFalse);
    expect(row(2).showsTextCopy, isTrue);
    await _apply(
      tester,
      graph,
      feed,
      TimelineReset(
        items: [done, report(2)],
        hasMoreOlder: false,
        revision: 11,
      ),
      () => lease.loadedCount == 1,
      'cold',
    );
    expect(row(0).showsTextCopy, isTrue);
    await _apply(
      tester,
      graph,
      feed,
      TimelineAppend(items: [report(3)]),
      () => lease.loadedCount == 2,
      'last',
    );
    expect(row(0).showsTextCopy, isFalse);
    expect(row(1).showsTextCopy, isTrue);
  });

  testWidgets('an undisplayed boundary prevents cold and live pairing', (
    tester,
  ) async {
    final (:graph, :feed) = await _openTimeline(tester, 'hidden-boundary');
    final lease = graph.timeline.lease(_threadId)!;
    final disconnect = _notice(seq: 1, state: 'disconnected');
    final reconnect = _notice(
      seq: 3,
      state: 'reconnected',
      previousBoundarySeq: 2,
    );
    await _apply(
      tester,
      graph,
      feed,
      TimelineReset(
        items: [disconnect, reconnect],
        hasMoreOlder: false,
        revision: 10,
      ),
      () => lease.controller.messages.length == 2,
      'cold reset across hidden boundary',
    );
    expect(_ids(lease), ['msg:1', 'msg:3']);
    await _apply(
      tester,
      graph,
      feed,
      TimelineReset(items: [disconnect], hasMoreOlder: false, revision: 11),
      () => lease.controller.messages.length == 1,
      'reset before live append',
    );
    await _apply(
      tester,
      graph,
      feed,
      TimelineAppend(items: [reconnect]),
      () => lease.controller.messages.length == 2,
      'live append across hidden boundary',
    );
    expect(_ids(lease), ['msg:1', 'msg:3']);
  });

  testWidgets('a live reconnect folds onto the displayed disconnect row', (
    tester,
  ) async {
    final (:graph, :feed) = await _openTimeline(
      tester,
      'timeline-connection-live',
    );
    final lease = graph.timeline.lease(_threadId)!;
    await _apply(
      tester,
      graph,
      feed,
      TimelineReset(
        items: [
          feedAssistant('msg:1', 1, 'hello'),
          _notice(seq: 2, state: 'disconnected'),
        ],
        hasMoreOlder: false,
        revision: 10,
      ),
      () => lease.controller.messages.length == 2,
      'reset applied',
    );
    expect(_ids(lease), ['msg:1', 'msg:2']);
    final appliedSets = lease.appliedSets;
    expect(
      timelineConnectionIncidentOf(lease.controller.messages.last),
      isNull,
      reason: 'an open disconnect stays alone until its recovery arrives',
    );

    await _apply(
      tester,
      graph,
      feed,
      TimelineAppend(
        items: [
          _notice(
            seq: 3,
            state: 'reconnected',
            durationMs: 2200,
            occurredAtMs: 3200,
          ),
        ],
      ),
      () => lease.appliedAppends == 1,
      'append applied',
    );
    expect(_ids(lease), [
      'msg:1',
      'msg:2',
    ], reason: 'no second row and no reset');
    expect(
      lease.appliedSets,
      appliedSets,
      reason: 'folding an append never reloads the window',
    );
    final folded = lease.controller.messages.last;
    expect(timelineConnectionIncidentOf(folded), isNotNull);
    final data = chatItemPresentationOf(folded)!.data;
    expect(data['state'], 'reconnected');
    expect(data['incidentResolved'], isTrue);
    expect(data['durationMs'], 2200);
    expect((data['events'] as List).length, 2);
  });

  testWidgets('separated or mismatched facts keep their own rows', (
    tester,
  ) async {
    final (:graph, :feed) = await _openTimeline(
      tester,
      'timeline-connection-separated',
    );
    final lease = graph.timeline.lease(_threadId)!;
    await _apply(
      tester,
      graph,
      feed,
      TimelineReset(
        items: [_notice(seq: 2, state: 'disconnected')],
        hasMoreOlder: false,
        revision: 10,
      ),
      () => lease.controller.messages.length == 1,
      'reset applied',
    );
    await _apply(
      tester,
      graph,
      feed,
      TimelineAppend(items: [feedAssistant('msg:3', 3, 'between')]),
      () => lease.appliedAppends == 1,
      'separator applied',
    );
    await _apply(
      tester,
      graph,
      feed,
      TimelineAppend(
        items: [_notice(seq: 4, state: 'reconnected', durationMs: 900)],
      ),
      () => lease.appliedAppends == 2,
      'reconnect applied',
    );
    expect(_ids(lease), ['msg:2', 'msg:3', 'msg:4']);
    for (final message in lease.controller.messages) {
      expect(timelineConnectionIncidentOf(message), isNull);
    }

    await _apply(
      tester,
      graph,
      feed,
      TimelineAppend(
        items: [
          _notice(seq: 5, state: 'disconnected', entityId: 'conn:ssh:obs:1'),
          _notice(seq: 6, state: 'reconnected', entityId: 'conn:ssh:obs:2'),
        ],
      ),
      () => lease.appliedAppends == 3,
      'mismatched incident applied',
    );
    expect(_ids(lease), ['msg:2', 'msg:3', 'msg:4', 'msg:5', 'msg:6']);
    expect(
      timelineConnectionIncidentOf(lease.controller.messages.last),
      isNull,
    );
  });

  testWidgets(
    'a cold page seam keeps both connection facts on their own rows',
    (tester) async {
      final (:graph, :feed) = await _openTimeline(
        tester,
        'timeline-connection-prepend',
      );
      final lease = graph.timeline.lease(_threadId)!;
      await _apply(
        tester,
        graph,
        feed,
        TimelineReset(
          items: [
            _notice(seq: 3, state: 'reconnected', durationMs: 2200),
            feedAssistant('msg:4', 4, 'after'),
          ],
          hasMoreOlder: true,
          olderCursor: 'cursor-1',
          revision: 10,
        ),
        () => lease.controller.messages.length == 2,
        'reset applied',
      );
      expect(
        timelineConnectionIncidentOf(lease.controller.messages.first),
        isNull,
        reason: 'a recovery whose disconnect is not loaded stays unpaired',
      );

      final appliedSets = lease.appliedSets;
      feed.onLoadOlder = (cursor, limit) async => TimelinePrependOlder(
        items: [
          feedAssistant('msg:1', 1, 'before'),
          _notice(seq: 2, state: 'disconnected'),
        ],
        hasMoreOlder: false,
      );
      await pumpClientFuture(
        tester,
        graph.timeline.loadOlder(_threadId, generation: lease.generation),
        'load older',
      );
      expect(lease.appliedPrepends, 1);
      expect(
        lease.appliedSets,
        appliedSets,
        reason: 'pairing never reloads the window',
      );
      expect(_ids(lease), [
        'msg:1',
        'msg:2',
        'msg:3',
        'msg:4',
      ], reason: 'the seam pair keeps both rows and their stable ids');
      for (final message in lease.controller.messages) {
        expect(timelineConnectionIncidentOf(message), isNull);
      }
    },
  );

  testWidgets('a folded row never absorbs another neighbouring fact', (
    tester,
  ) async {
    final (:graph, :feed) = await _openTimeline(
      tester,
      'timeline-connection-guard',
    );
    final lease = graph.timeline.lease(_threadId)!;
    await _apply(
      tester,
      graph,
      feed,
      TimelineReset(
        items: [
          _notice(seq: 2, state: 'disconnected'),
          _notice(seq: 3, state: 'reconnected', durationMs: 2200),
          _notice(seq: 4, state: 'reconnected', durationMs: 3100),
        ],
        hasMoreOlder: true,
        olderCursor: 'cursor-1',
        revision: 10,
      ),
      () => lease.controller.messages.length == 2,
      'reset applied',
    );
    expect(_ids(lease), ['msg:2', 'msg:4']);
    expect(
      timelineConnectionIncidentOf(lease.controller.messages.first),
      isNotNull,
    );
    expect(
      timelineConnectionIncidentOf(lease.controller.messages.last),
      isNull,
    );

    feed.onLoadOlder = (cursor, limit) async => TimelinePrependOlder(
      items: [_notice(seq: 1, state: 'disconnected')],
      hasMoreOlder: false,
    );
    await pumpClientFuture(
      tester,
      graph.timeline.loadOlder(_threadId, generation: lease.generation),
      'load older',
    );
    expect(_ids(lease), [
      'msg:1',
      'msg:2',
      'msg:4',
    ], reason: 'an already folded head does not absorb an older page');
    expect(timelineConnectionIncidentOf(lease.controller.messages[0]), isNull);
    expect(
      timelineConnectionIncidentOf(lease.controller.messages[1]),
      isNotNull,
    );
  });

  testWidgets('a paused append folds onto the tail when it is flushed', (
    tester,
  ) async {
    final (:graph, :feed) = await _openTimeline(
      tester,
      'timeline-connection-paused',
    );
    final lease = graph.timeline.lease(_threadId)!;
    await _apply(
      tester,
      graph,
      feed,
      TimelineReset(
        items: [_notice(seq: 2, state: 'disconnected')],
        hasMoreOlder: false,
        revision: 10,
      ),
      () => lease.controller.messages.length == 1,
      'reset applied',
    );
    await pumpClientFuture(
      tester,
      graph.timeline.enterHistory(_threadId),
      'enter history',
    );
    await _apply(
      tester,
      graph,
      feed,
      TimelineAppend(
        items: [_notice(seq: 3, state: 'reconnected', durationMs: 2200)],
      ),
      () => lease.hasNewOutput,
      'append paused',
    );
    expect(_ids(lease), ['msg:2']);
    expect(lease.appliedAppends, 0, reason: 'a paused append is not applied');

    final live = await pumpClientFuture(
      tester,
      graph.timeline.returnToLive(_threadId),
      'return to live',
    );
    expect(live, isTrue);
    expect(_ids(lease), ['msg:2']);
    expect(lease.appliedAppends, 1);
    expect(
      timelineConnectionIncidentOf(lease.controller.messages.single),
      isNotNull,
      reason: 'the flushed recovery is adjacent to the displayed tail',
    );
  });

  testWidgets('an overflowed pause rebuilds from a reset instead of folding', (
    tester,
  ) async {
    final (:graph, :feed) = await _openTimeline(
      tester,
      'timeline-connection-overflow',
    );
    final lease = graph.timeline.lease(_threadId)!;
    await _apply(
      tester,
      graph,
      feed,
      TimelineReset(
        items: [_notice(seq: 2, state: 'disconnected')],
        hasMoreOlder: false,
        revision: 10,
      ),
      () => lease.controller.messages.length == 1,
      'reset applied',
    );
    await pumpClientFuture(
      tester,
      graph.timeline.enterHistory(_threadId),
      'enter history',
    );
    // More than the bounded pause buffer: the buffered facts are dropped.
    await _apply(
      tester,
      graph,
      feed,
      TimelineAppend(
        items: [
          for (var seq = 3; seq <= 70; seq++)
            feedAssistant('msg:$seq', seq, 'filler $seq'),
        ],
      ),
      () => lease.hasNewOutput,
      'append overflowed',
    );
    await _apply(
      tester,
      graph,
      feed,
      TimelineAppend(
        items: [_notice(seq: 200, state: 'reconnected', durationMs: 2200)],
      ),
      () => true,
      'recovery dropped',
    );
    expect(_ids(lease), ['msg:2']);
    expect(lease.appliedAppends, 0);
    expect(
      timelineConnectionIncidentOf(lease.controller.messages.single),
      isNull,
      reason: 'a dropped recovery never folds onto the stale tail',
    );

    feed.onReset = (limit) async => TimelineReset(
      items: [feedAssistant('msg:300', 300, 'rebuilt')],
      hasMoreOlder: false,
      revision: 20,
    );
    final live = await pumpClientFuture(
      tester,
      graph.timeline.returnToLive(_threadId),
      'return to live',
    );
    expect(live, isTrue);
    expect(_ids(lease), ['msg:300']);
    for (final message in lease.controller.messages) {
      expect(timelineConnectionIncidentOf(message), isNull);
    }
  });
}

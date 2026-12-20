import 'dart:async';

import 'package:anywork/src/domain/models/timeline_commands.dart';
import 'package:anywork_client/studio_client.dart';
import 'package:flutter_test/flutter_test.dart';

import '../support/recording_demo_transport.dart';
import '../support/test_app_lifecycle.dart';
import '../support/test_statistics_feed.dart';

final class _FaultyCloseFeedHandle implements ConversationFeedHandle {
  _FaultyCloseFeedHandle(this._inner, {required this.failClose});

  final ConversationFeedHandle _inner;
  bool failClose;
  int closeCalls = 0;

  @override
  String get threadId => _inner.threadId;

  @override
  LiveStatusSnapshot get liveStatusSnapshot => _inner.liveStatusSnapshot;

  @override
  SessionMetaSnapshot get sessionMetaSnapshot => _inner.sessionMetaSnapshot;

  @override
  Stream<ConversationFeedEvent> get events => _inner.events;

  @override
  Future<TimelinePatch> loadOlder({required String cursor, int limit = 50}) =>
      _inner.loadOlder(cursor: cursor, limit: limit);

  @override
  Future<WorkGroupMemberPage> loadWorkGroupMembers({
    int? afterSeq,
    int? beforeSeq,
    String? cursor,
    int limit = 32,
  }) => _inner.loadWorkGroupMembers(
    afterSeq: afterSeq,
    beforeSeq: beforeSeq,
    cursor: cursor,
    limit: limit,
  );

  @override
  Future<WorkMemberDetail> readWorkMemberDetail({
    required String reference,
    String? cursor,
  }) => _inner.readWorkMemberDetail(reference: reference, cursor: cursor);

  @override
  Future<TimelineItem> readBoundaryDetail({required String eventId}) =>
      _inner.readBoundaryDetail(eventId: eventId);

  @override
  Future<ResourceWindow> readResourceWindow({
    required String threadId,
    required String resourceId,
    required int offset,
    required int maxBytes,
  }) => _inner.readResourceWindow(
    threadId: threadId,
    resourceId: resourceId,
    offset: offset,
    maxBytes: maxBytes,
  );

  @override
  Future<TimelinePatch> resetToLatest({int limit = 50}) =>
      _inner.resetToLatest(limit: limit);

  @override
  Future<SessionDetailWindow> readSessionDetail({
    required SessionDetailKind kind,
    required int offset,
    required int maxBytes,
  }) =>
      _inner.readSessionDetail(kind: kind, offset: offset, maxBytes: maxBytes);

  @override
  void requestClose() => _inner.requestClose();

  @override
  Future<void> close() async {
    closeCalls++;
    await _inner.close();
    if (failClose) {
      throw StateError('simulated native feed close failure for $threadId');
    }
  }
}

final class _FaultyFeedTransport extends RecordingDemoTransport {
  _FaultyFeedTransport({this.failingCloseThreadId});

  final String? failingCloseThreadId;
  final Map<String, _FaultyCloseFeedHandle> openedFeeds = {};

  @override
  Future<ConversationFeedHandle> openConversationFeed(
    String threadId, {
    int initialLimit = 50,
  }) async {
    final inner = await super.openConversationFeed(
      threadId,
      initialLimit: initialLimit,
    );
    final wrapped = _FaultyCloseFeedHandle(
      inner,
      failClose: threadId == failingCloseThreadId,
    );
    openedFeeds[threadId] = wrapped;
    return wrapped;
  }
}

void main() {
  TestWidgetsFlutterBinding.ensureInitialized();

  test('session A feed close error does not poison switching to unrelated session B', () async {
    final transport = _FaultyFeedTransport(failingCloseThreadId: 'thread-main');
    final graph = testAppGraph(
      statisticsFeed: const TestStatisticsFeedPort(),
      transport: transport,
      clientId: 'timeline-isolation-test',
    );
    addTearDown(
      () => graph.close(budget: ClientCloseBudget(const Duration(seconds: 5))),
    );
    await graph.client.bootstrap();

    const threadA = 'thread-main';
    const threadB = 'thread-alt';

    graph.timeline.updateReadDemand(32);
    graph.timeline.select(threadA);
    await graph.timeline.source
        .waitFor(
          (state) =>
              state?.threadId == threadA &&
              state?.connection == TimelineConnectionPhase.ready,
        )
        .timeout(const Duration(seconds: 5));

    // Switch to unrelated session B while session A's close() throws.
    graph.timeline.select(threadB);
    final readyB = await graph.timeline.source
        .waitFor(
          (state) =>
              state?.threadId == threadB &&
              state?.connection == TimelineConnectionPhase.ready,
        )
        .timeout(const Duration(seconds: 5));

    expect(readyB?.connection, TimelineConnectionPhase.ready);
    expect(readyB?.connectionError, isNull);
    expect(graph.timeline.lease(threadB), isNotNull);

    // Allow the retained failed close of threadA to succeed during teardown cleanup.
    transport.openedFeeds[threadA]?.failClose = false;
    final retryBudget = ClientCloseBudget(const Duration(seconds: 5));
    await graph.client.conversations.retryCleanup(budget: retryBudget);
    final retryReport = await graph.timeline.retryCleanup(budget: retryBudget);
    expect(retryReport.complete, isTrue);
  });

  test('detachDisplayForExit allows close to finish cleanly without waiting for mounted TimelineView unmount', () async {
    final transport = _FaultyFeedTransport();
    final graph = testAppGraph(
      statisticsFeed: const TestStatisticsFeedPort(),
      transport: transport,
      clientId: 'timeline-detach-exit-test',
    );
    await graph.client.bootstrap();

    const threadA = 'thread-main';
    graph.timeline.updateReadDemand(32);
    graph.timeline.select(threadA);
    await graph.timeline.source
        .waitFor(
          (state) =>
              state?.threadId == threadA &&
              state?.connection == TimelineConnectionPhase.ready,
        )
        .timeout(const Duration(seconds: 5));

    // Simulate a mounted TimelineView borrowing the display lease that will
    // never receive an unmount frame during detached / cleanupOnly exit.
    final lease = graph.timeline.lease(threadA)!;
    lease.bind();
    expect(lease.isMounted, isTrue);

    graph.timeline.detachDisplayForExit();
    final report = await graph.timeline
        .close(budget: ClientCloseBudget(const Duration(seconds: 5)))
        .timeout(const Duration(seconds: 2));

    expect(report.complete, isTrue);
    expect(report.unresolved, isEmpty);
    expect(transport.openedFeeds[threadA]?.closeCalls, 1);

    await graph.close(budget: ClientCloseBudget(const Duration(seconds: 5)));
  });
}

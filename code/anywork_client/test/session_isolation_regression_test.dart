import 'dart:async';

import 'package:anywork_client/lifecycle.dart';
import 'package:anywork_client/studio_client.dart';
import 'package:test/test.dart';

import 'support/timeline_transport.dart';

const _epoch = 'session-isolation-owner';
const _native = NativeAgentBackendView(
  config: NativeAgentConfigView(),
  status: ThreadStatusView.idle,
);

SessionDirectoryRow _row(String id) => SessionDirectoryRow(
  sessionId: 'session-$id',
  agentId: 'agent-$id',
  parentAgentId: null,
  threadId: id,
  workspaceId: 'project',
  title: id,
  mode: ThreadModeId.auto,
  delegationMode: DelegationMode.profile,
  delegationPreference: DelegationPreference.balanced,
  workspacePath: '/project',
  backend: _native,
  updatedAt: DateTime.utc(2026),
  archived: false,
);

StudioCommandReceipt _receipt(OperationId id, int revision) =>
    StudioCommandReceipt(
      operationId: id,
      disposition: CommitDisposition.applied,
      targets: [
        ResourceStamp(
          resourceKey: 'thread-directory',
          ownerEpoch: _epoch,
          revision: revision,
        ),
      ],
      effect: EffectPoint.immediate,
      effective: true,
      durable: true,
    );

final class _SnapshotTransport extends TestConversationTransport
    implements SessionMetaSnapshotPort {
  _SnapshotTransport() {
    directoryOwnerEpoch = _epoch;
  }

  int openFeedCalls = 0;
  int snapshotReadCalls = 0;
  late SessionMetaSnapshot nextSnapshot;
  final List<TestConversationFeed> feeds = [];

  @override
  Future<ConversationFeedHandle> openConversationFeed(
    String threadId, {
    int initialLimit = 50,
  }) async {
    openFeedCalls++;
    final feed = TestConversationFeed(
      threadId: threadId,
      initialMeta: sessionMetaForWorkspace(
        emptyConversationWorkspace(threadId).copyWith(revision: 1),
      ),
    );
    feeds.add(feed);
    return feed;
  }

  @override
  Future<SessionMetaSnapshot> readSessionMetaSnapshot(String threadId) async {
    snapshotReadCalls++;
    return nextSnapshot;
  }

  @override
  Future<ArchiveThreadCommandReply> archiveThread(
    String threadId, {
    required OperationId operationId,
  }) async {
    return ArchiveThreadCommandReply(
      result: ArchiveThreadResult(
        archivedRootId: threadId,
        removedThreadIds: [threadId],
      ),
      receipt: _receipt(operationId, 2),
    );
  }

  @override
  Future<DeleteThreadCommandReply> deleteThread(
    String threadId, {
    required OperationId operationId,
  }) async {
    return DeleteThreadCommandReply(
      result: DeleteThreadResult(
        deletedRootId: threadId,
        deletedThreadIds: [threadId],
      ),
      receipt: _receipt(operationId, 3),
    );
  }
}

void main() {
  test('resyncRuntime uses SessionMetaSnapshotPort without retiring or replacing active ConversationFeed', () async {
    final port = _SnapshotTransport()
      ..seedThread(_row('thread-a'))
      ..nextSnapshot = sessionMetaForWorkspace(
        emptyConversationWorkspace('thread-a').copyWith(
          revision: 9,
          modelRoute: const ThreadModelRouteView(
            accountId: 'acc',
            modelId: 'fresh-model',
            effort: null,
            available: true,
            revision: 4,
          ),
        ),
      );
    final client = AnyworkClient(
      transport: port,
      scope: port.lifecycleScope.child('client'),
      clientId: 'resync-isolation',
    );
    addTearDown(() async {
      final budget = ClientCloseBudget(const Duration(seconds: 10));
      final closeReport = await client.close(budget: budget);
      expect(
        closeReport.complete,
        isTrue,
        reason:
            '${closeReport.unresolved.map((r) => '${r.owner}: ${r.reason}').toList()}',
      );
      final obsReport = await port.closeObservations(budget: budget);
      expect(obsReport.complete, isTrue, reason: '${obsReport.unresolved}');
    });

    client.conversations.setVisibleThread('thread-a');
    final feed = await client.conversations.openConversationFeed('thread-a');
    final sub = feed.events.listen((_) {});
    addTearDown(sub.cancel);
    final session = client.conversations.existingSession('thread-a')!;
    await session.source.waitFor((s) => s.directoryRow != null);

    expect(port.openFeedCalls, 1);
    expect(port.snapshotReadCalls, 0);

    final refreshed = await session.resyncRuntime();
    expect(refreshed.revision, 9);
    expect(refreshed.modelRoute?.modelId, 'fresh-model');
    expect(port.snapshotReadCalls, 1);
    expect(
      port.openFeedCalls,
      1,
      reason: 'resyncRuntime must not open a second ConversationFeed',
    );
    expect(
      port.feeds.single.requestCloseCalls,
      0,
      reason: 'resyncRuntime must not retire the active visible feed',
    );
  });

  test('archiveThread and deleteThread evict per-thread session, composer, MCP and child interaction caches', () async {
    final port = _SnapshotTransport()
      ..seedThread(_row('thread-archive'))
      ..seedThread(_row('thread-delete'));
    final client = AnyworkClient(
      transport: port,
      scope: port.lifecycleScope.child('client'),
      clientId: 'eviction-isolation',
    );
    addTearDown(() async {
      final budget = ClientCloseBudget(const Duration(seconds: 10));
      final closeReport = await client.close(budget: budget);
      expect(
        closeReport.complete,
        isTrue,
        reason:
            '${closeReport.unresolved.map((r) => '${r.owner}: ${r.reason}').toList()}',
      );
      final obsReport = await port.closeObservations(budget: budget);
      expect(obsReport.complete, isTrue, reason: '${obsReport.unresolved}');
    });

    // Populate per-thread caches for both threads.
    final archiveDir = client.threadDirectory.observeThread('thread-archive');
    final deleteDir = client.threadDirectory.observeThread('thread-delete');
    await archiveDir.state.waitFor((s) => s.frame != null);
    await deleteDir.state.waitFor((s) => s.frame != null);
    for (final id in ['thread-archive', 'thread-delete']) {
      final session = client.conversations.session(id);
      await session.source.waitFor((s) => s.directoryRow != null);
      client.drafts.composer(id);
      client.threadMcp(id);
      client.childInteractions(id);
    }
    // Put a non-empty draft in thread-delete to verify delete evicts even non-empty composers.
    client.drafts.composer('thread-delete').updateDraft('unsent text');

    await client.threadCommands.archiveThread('thread-archive');
    port.emitThread(null, 'thread-archive', revision: 2);
    await archiveDir.state.waitFor((s) => s.frame?.stamp.revision == 2);
    await archiveDir.release();
    await Future<void>.delayed(Duration.zero);
    expect(client.conversations.existingSession('thread-archive'), isNull);
    expect(client.drafts.existingComposer('thread-archive'), isNull);
    expect(client.existingThreadMcp('thread-archive'), isNull);
    expect(client.existingChildInteractions('thread-archive'), isNull);

    await client.threadCommands.deleteThread('thread-delete');
    port.emitThread(null, 'thread-delete', revision: 3);
    await deleteDir.state.waitFor((s) => s.frame?.stamp.revision == 3);
    await deleteDir.release();
    await Future<void>.delayed(Duration.zero);
    expect(client.conversations.existingSession('thread-delete'), isNull);
    expect(client.drafts.existingComposer('thread-delete'), isNull);
    expect(client.existingThreadMcp('thread-delete'), isNull);
    expect(client.existingChildInteractions('thread-delete'), isNull);
  });
}

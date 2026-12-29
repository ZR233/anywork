import 'dart:async';

import 'models.dart';

/// Opens one Native conversation observation with Rust-owned timeline semantics.
abstract interface class ConversationFeedPort {
  Future<ConversationFeedHandle> openConversationFeed(
    String threadId, {
    int initialLimit = 50,
  });
}

/// Optional direct metadata reader so runtime resync never kills an active [ConversationFeedHandle].
abstract interface class SessionMetaSnapshotPort {
  Future<SessionMetaSnapshot> readSessionMetaSnapshot(String threadId);
}

/// One feed owns its initial reset, status/meta snapshots and subsequent events.
///
/// The stream is single-subscription and retains the initial events until it is
/// listened to. Queries return Rust values without applying or regrouping them.
abstract interface class ConversationFeedHandle implements ThreadResourcePort {
  String get threadId;
  LiveStatusSnapshot get liveStatusSnapshot;
  SessionMetaSnapshot get sessionMetaSnapshot;
  Stream<ConversationFeedEvent> get events;
  Future<TimelinePatch> loadOlder({required String cursor, int limit = 50});
  Future<WorkGroupMemberPage> loadWorkGroupMembers({
    int? afterSeq,
    int? beforeSeq,
    String? cursor,
    int limit = 32,
  });
  Future<WorkMemberDetail> readWorkMemberDetail({
    required String reference,
    String? cursor,
  });
  Future<TimelineItem> readBoundaryDetail({required String eventId});

  Future<SessionDetailWindow> readSessionDetail({
    required SessionDetailKind kind,
    required int offset,
    required int maxBytes,
  });

  /// Rust also emits this reset on [events]; consumers must apply it once.
  Future<TimelinePatch> resetToLatest({int limit = 50});
  void requestClose();
  Future<void> close();
}

abstract interface class ThreadResourcePort {
  /// Reads one bounded window of a thread-visible resource.
  ///
  /// Native FRB resolves this operation by [threadId], not by the feed handle;
  /// closing the feed does not revoke it while the runtime remains open.
  ///
  /// The resource ID is the only input identity: callers cannot supply a media type, size or
  /// path. Advance the cursor by the actually returned byte length, never by [maxBytes].
  Future<ResourceWindow> readResourceWindow({
    required String threadId,
    required String resourceId,
    required int offset,
    required int maxBytes,
  });
}

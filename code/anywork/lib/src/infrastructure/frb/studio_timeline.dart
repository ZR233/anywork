part of 'studio_api.dart';

final class FrbConversationFeedHandle
    extends _FrbPortProxy<_FrbRawConversationFeed>
    implements ConversationFeedHandle {
  FrbConversationFeedHandle._(super.entry, super.raw, this._ensureRuntimeReady)
    : threadId = raw.handle.threadId();

  final Future<void> Function() _ensureRuntimeReady;

  @override
  final String threadId;

  @override
  LiveStatusSnapshot get liveStatusSnapshot =>
      _snapshot(() => liveStatusFromFrb(_raw.handle.liveStatusSnapshot()));

  @override
  SessionMetaSnapshot get sessionMetaSnapshot =>
      _snapshot(() => _sessionMetaFromFrb(_raw.handle.sessionMetaSnapshot()));

  T _snapshot<T>(T Function() read) {
    try {
      _raw._checkOpen();
      return read();
    } catch (error, stack) {
      Error.throwWithStackTrace(_studioFailure(error), stack);
    }
  }

  @override
  Stream<ConversationFeedEvent> get events => _raw.events;

  @override
  Future<TimelinePatch> loadOlder({required String cursor, int limit = 50}) =>
      _raw._guardedCall(
        () => _raw.handle.loadOlder(cursor: cursor, limit: limit),
        _timelinePatchFromFrb,
      );

  @override
  Future<WorkGroupMemberPage> loadWorkGroupMembers({
    int? afterSeq,
    int? beforeSeq,
    String? cursor,
    int limit = 32,
  }) => _raw._guardedCall(
    () => _raw.handle.loadWorkGroupMembers(
      afterSeq: afterSeq == null ? null : BigInt.from(afterSeq),
      beforeSeq: beforeSeq == null ? null : BigInt.from(beforeSeq),
      cursor: cursor,
      limit: limit,
    ),
    (page) => WorkGroupMemberPage(
      members: page.members.map(_workMemberHeadFromFrb),
      next: page.next,
    ),
  );

  @override
  Future<WorkMemberDetail> readWorkMemberDetail({
    required String reference,
    String? cursor,
  }) => _raw._guardedCall(
    () =>
        _raw.handle.readWorkMemberDetail(reference: reference, cursor: cursor),
    _workMemberDetailFromFrb,
  );

  @override
  Future<TimelineItem> readBoundaryDetail({required String eventId}) =>
      _raw._guardedCall(
        () => _raw.handle.readBoundaryDetail(eventId: eventId),
        _timelineItemFromFrb,
      );

  @override
  Future<ResourceWindow> readResourceWindow({
    required String threadId,
    required String resourceId,
    required int offset,
    required int maxBytes,
  }) => _readThreadResource(
    _ensureRuntimeReady,
    threadId,
    resourceId,
    offset,
    maxBytes,
  );

  @override
  Future<SessionDetailWindow> readSessionDetail({
    required SessionDetailKind kind,
    required int offset,
    required int maxBytes,
  }) => _raw._guardedCall(() {
    if (offset < 0 || maxBytes < 0) {
      throw const StudioFailure(
        code: StudioFailureCode.invalidArgument,
        message: 'Invalid session detail window',
        retryable: false,
        correlationId: 'client-session-detail-range',
      );
    }
    return _raw.handle.readSessionDetail(
      kind: _sessionDetailKindToFrb(kind),
      offset: BigInt.from(offset),
      maxBytes: maxBytes.clamp(1, 64 * 1024),
    );
  }, _sessionDetailWindowFromFrb);

  @override
  Future<TimelinePatch> resetToLatest({int limit = 50}) => _raw._guardedCall(
    () => _raw.handle.resetToLatest(limit: limit),
    _timelinePatchFromFrb,
  );
}

final class _FrbRawConversationFeed
    extends
        _FrbRawPull<
          frb_timeline.BridgeConversationFeed,
          ConversationFeedEvent
        > {
  _FrbRawConversationFeed(
    ClientResourceId resourceId,
    frb_timeline.BridgeConversationFeed handle,
  ) : super(
        resourceId,
        handle,
        (handle) async {
          final event = await handle.nextEvent();
          return event == null ? null : _conversationEventFromFrb(event);
        },
        (handle) => handle.requestClose(),
        (handle) => handle.close(),
        (handle) => handle.dispose(),
      ) {
    _events = StreamController(onListen: _startPump, onResume: _startPump);
  }

  late final StreamController<ConversationFeedEvent> _events;
  Future<void>? _pumping;

  late final Stream<ConversationFeedEvent> events = _events.stream.takeWhile(
    (_) => !stopping,
  );

  void bind(ClientAcquisition<_FrbRawConversationFeed> entry) {
    _events.onCancel = entry.requestClose;
  }

  void _startPump() {
    if (stopping || _pumping != null) return;
    final done = Completer<void>();
    _pumping = done.future;
    done.complete(_pump());
  }

  Future<void> _pump() async {
    try {
      while (!stopping && !_events.isPaused) {
        final event = await next();
        if (stopping) break;
        if (event == null) {
          unawaited(_events.close());
          break;
        }
        _events.add(event);
      }
    } catch (error, stack) {
      if (!stopping) {
        _events.addError(_studioFailure(error), stack);
        if (!_events.isClosed) unawaited(_events.close());
      }
    } finally {
      _pumping = null;
    }
  }

  @override
  void stopDelivery() {
    if (!_events.isClosed) unawaited(_events.close());
  }

  @override
  Future<void> closeDart() async {
    await super.closeDart();
    await _pumping;
  }
}

Future<ResourceWindow> _readThreadResource(
  Future<void> Function() ensureRuntimeReady,
  String threadId,
  String resourceId,
  int offset,
  int maxBytes,
) => FrbStudioTransport._bridgeCall(() async {
  if (offset < 0 || maxBytes < 0) {
    throw const StudioFailure(
      code: StudioFailureCode.invalidArgument,
      message: 'Invalid resource window range',
      retryable: false,
      correlationId: 'client-resource-window-range',
    );
  }
  // No access to the feed's native handle: closing it does not revoke
  // thread-scoped reads. The runtime still controls admission and visibility.
  await ensureRuntimeReady();
  return _resourceWindowFromFrb(
    await frb_timeline.readResourceWindow(
      threadId: threadId,
      resourceId: resourceId,
      offset: BigInt.from(offset),
      maxBytes: maxBytes,
    ),
  );
});

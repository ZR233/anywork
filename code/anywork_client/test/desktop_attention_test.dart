import 'dart:async';

import 'package:anywork_client/lifecycle.dart';
import 'package:anywork_client/studio_client.dart';
import 'package:test/test.dart';

void main() {
  test(
    'activity owns one rowless demand and marks refresh as a new baseline',
    () async {
      final feed = _Feed();
      final store = ThreadDirectoryStore(
        feed: feed,
        scope: ClientScope(owner: 'test'),
      );
      final observation = store.observeDesktopActivity();
      final first = await feed.opened(0);
      expect(first.query, const DirectoryQuery.desktopActivity());
      expect(first.window, DirectoryWindow(limit: 1));
      first.emit(1, 9, true);
      final baseline = await observation.state.waitFor(
        (state) => !state.isLoading,
      );
      expect(baseline.isInitial, isTrue);
      expect(baseline.frame!.desktopActivity!.hasWork, isTrue);
      expect(baseline.frame!.desktopActivity!.interactionWatermark, 9);
      expect(store.observedWindows, isEmpty);
      expect(feed.metadataOpens, 0);

      first.emit(2, 10, false);
      final live = await observation.state.waitFor(
        (state) => state.frame?.stamp.revision == 2,
      );
      expect(live.isInitial, isFalse);
      expect(live.frame!.desktopActivity!.interactionWatermark, 10);

      await observation.refresh();
      expect(first.retired, isTrue);
      final second = await feed.opened(1);
      second.emit(3, 12, true);
      final reattached = await observation.state.waitFor(
        (state) => !state.isLoading,
      );
      expect(reattached.isInitial, isTrue);
      expect(reattached.frame!.desktopActivity!.interactionWatermark, 12);
      await observation.release();
      expect(second.retired, isTrue);
      final report = await store.close(
        budget: ClientCloseBudget(const Duration(seconds: 1)),
      );
      expect(report.unresolved, isEmpty);
    },
  );
}

final class _Feed implements DirectoryFeedPort {
  final List<_Handle> _handles = [];
  final Map<int, Completer<_Handle>> _waiters = {};
  int metadataOpens = 0;

  Future<_Handle> opened(int index) => index < _handles.length
      ? Future.value(_handles[index])
      : (_waiters[index] ??= Completer<_Handle>()).future;

  @override
  Future<ThreadsObservationHandle> openThreadsObservation(
    DirectoryQuery query,
    DirectoryWindow window, {
    required ClientResourceId resourceId,
  }) async {
    final handle = _Handle(query, window, resourceId);
    _waiters.remove(_handles.length)?.complete(handle);
    _handles.add(handle);
    return handle;
  }

  @override
  Future<ThreadObservationHandle> openThreadObservation(
    String threadId, {
    required ClientResourceId resourceId,
  }) async {
    metadataOpens += 1;
    throw StateError('Activity does not open threads');
  }
}

final class _Handle implements ThreadsObservationHandle {
  _Handle(this.query, this.window, this.resourceId);

  final DirectoryQuery query;
  final DirectoryWindow window;
  @override
  final ClientResourceId resourceId;
  final _frames = StreamController<ThreadDirectoryFrame>();
  late final _reader = StreamIterator(_frames.stream);
  bool retired = false;

  void emit(int revision, int mark, bool hasWork) {
    _frames.add(
      ThreadDirectoryFrame(
        query: query,
        window: window,
        stamp: ResourceStamp(
          resourceKey: query.resourceKey,
          ownerEpoch: 'test',
          revision: revision,
        ),
        threadIds: const [],
        desktopActivity: DesktopActivity(
          hasWork: hasWork,
          interactionWatermark: mark,
        ),
      ),
    );
  }

  @override
  Future<ThreadDirectoryFrame?> next() async =>
      await _reader.moveNext() ? _reader.current : null;

  @override
  void requestClose() => unawaited(_frames.close());

  @override
  Future<void> close() async {
    await _reader.cancel();
    retired = true;
  }

  @override
  Future<void> retryClose() => close();
}

import 'package:anywork_client/acp_sessions.dart';
import 'package:riverpod/riverpod.dart' show ProviderListenableSelect;
import 'package:riverpod_annotation/riverpod_annotation.dart';

import '../state/acp_timeline_row.dart';
import '../state/acp_view_state.dart';
import 'acp_content_view_model.dart';
import 'acp_session_view_model.dart';

part 'acp_timeline_view_model.g.dart';

List<AcpCapabilityKind> mapAcpCapabilities(AcpAgentCapabilitiesView? caps) {
  if (caps == null) return const [];
  return [
    if (caps.image) AcpCapabilityKind.image,
    if (caps.audio) AcpCapabilityKind.audio,
    if (caps.embeddedContext) AcpCapabilityKind.embeddedContext,
    if (caps.loadSession) AcpCapabilityKind.loadSession,
    if (caps.resumeSession) AcpCapabilityKind.resumeSession,
    if (caps.listSessions) AcpCapabilityKind.listSessions,
  ];
}

AcpGapKind? mapAcpGapKind(AcpObservationGapView? gap) => switch (gap) {
  null => null,
  AcpObservationGapView.windowExceeded => AcpGapKind.windowExceeded,
  AcpObservationGapView.disconnected => AcpGapKind.disconnected,
  AcpObservationGapView.encoding => AcpGapKind.encoding,
};

AcpHistoryOriginKind? mapAcpHistoryOrigin(AcpConversationHistory? history) =>
    switch (history) {
      null => null,
      AcpConversationHistory.newSession => AcpHistoryOriginKind.newSession,
      AcpConversationHistory.loadReplay => AcpHistoryOriginKind.loadReplay,
      AcpConversationHistory.resumedWithoutHistory =>
        AcpHistoryOriginKind.resumedWithoutHistory,
      AcpConversationHistory.residentWithoutObservation =>
        AcpHistoryOriginKind.residentWithoutObservation,
      AcpConversationHistory.incomplete => AcpHistoryOriginKind.incomplete,
    };

@riverpod
AcpTimelineHeaderViewState acpTimelineHeaderViewModel(
  Ref ref,
  String threadId,
) {
  final asyncState = ref.watch(acpConversationStateProvider(threadId));
  final state = asyncState.value;
  final rawError = asyncState.error ?? state?.error;
  return AcpTimelineHeaderViewState(
    loading: asyncState.isLoading || state?.openPending == true,
    ready: state?.ready ?? false,
    disconnected: state?.disconnected ?? false,
    observationEnded: state?.observationEnded ?? false,
    hasConversationalContent: state == null
        ? false
        : hasConversationalAcpContent(state.content),
    capabilities: mapAcpCapabilities(state?.capabilities),
    availableCommands: extractLatestAcpAvailableCommands(
      state?.content ?? const [],
    ),
    errorMessage: rawError == null ? null : formatAcpError(rawError),
    gapKind: mapAcpGapKind(state?.observationGap),
    historyKind: mapAcpHistoryOrigin(state?.history),
  );
}

@riverpod
AcpTimelineHistory acpTimelineRowsViewModel(Ref ref, String threadId) {
  final source = ref.watch(
    acpConversationStateProvider(threadId).select((state) {
      final value = state.value;
      return (
        contentTarget: value?.contentTarget,
        content: value?.content ?? const <AcpConversationContentItem>[],
        running: value?.activeRun != null,
        replaying:
            value?.ready == false &&
            value?.observationEnded == false &&
            value?.error == null &&
            value?.target == value?.contentTarget &&
            value?.history == AcpConversationHistory.loadReplay,
      );
    }),
  );
  return AcpTimelineHistory._(
    threadId: threadId,
    contentTarget: source.contentTarget,
    content: source.content,
    running: source.running,
    replaying: source.replaying,
  );
}

List<AcpTimelineRow> mapAcpTimelineRows({
  required String threadId,
  required List<AcpConversationContentItem> content,
  required bool running,
}) {
  final history = AcpTimelineHistory._(
    threadId: threadId,
    content: content,
    running: running,
  );
  return _projectRows(history, 0, {});
}

/// Indexes row boundaries from the Client's immutable snapshot. Only the
/// selected rows materialize message blocks and tool details.
final class AcpTimelineHistory {
  AcpTimelineHistory._({
    required this.threadId,
    required this.content,
    required this.running,
    this.contentTarget,
    this.replaying = false,
  }) : _latest = _latestUpdates(content) {
    _rows = _indexRows(content, _latest);
  }

  final String threadId;
  final AcpSessionTargetView? contentTarget;
  final List<AcpConversationContentItem> content;
  final bool running;
  final bool replaying;
  final _LatestUpdates _latest;
  late final List<_RowRange> _rows;
}

/// One mounted reading window. The Client owns facts and the widget owns
/// scrolling. This keeps the lower boundary and memoizes projected items.
final class AcpTimelineWindow {
  static const _pageSize = 30;

  AcpTimelineHistory? _history;
  final _presented = <int, _PresentedItem>{};
  int? _firstBoundary;
  var _readingHistory = false;
  var _firstRow = 0;
  var _generation = 0;
  List<AcpTimelineRow> _rows = const [];

  int get generation => _generation;
  List<AcpTimelineRow> get rows => _rows;

  bool get hasEarlier => _firstRow > 0;

  void update(AcpTimelineHistory next) {
    final previous = _history;
    if (identical(previous, next)) return;
    if (previous == null ||
        previous.threadId != next.threadId ||
        previous.contentTarget != next.contentTarget) {
      _generation++;
      _firstBoundary = null;
      _readingHistory = false;
      _presented.clear();
    }
    _history = next;
    final index = next._rows;
    final boundary = _firstBoundary;
    // The final replay updates and Ready may arrive in one rendered snapshot.
    if (boundary == null ||
        ((next.replaying || previous?.replaying == true) && !_readingHistory)) {
      _firstRow = (index.length - _pageSize).clamp(0, index.length);
    } else {
      _firstRow = index.indexWhere((row) => _rowOrder(row) >= boundary);
      // The leading group can disappear when its last update is superseded.
      if (_firstRow < 0) {
        _firstRow = (index.length - _pageSize).clamp(0, index.length);
      }
    }
    _refresh(next);
  }

  void retainReadingBoundary(int requestedGeneration) {
    if (requestedGeneration == generation) _readingHistory = true;
  }

  bool loadEarlier(int requestedGeneration, String? oldestId) {
    final history = _history;
    if (history == null ||
        generation != requestedGeneration ||
        !hasEarlier ||
        rows.firstOrNull?.id != oldestId) {
      return false;
    }
    retainReadingBoundary(requestedGeneration);
    _firstRow = (_firstRow - _pageSize).clamp(0, _firstRow);
    _refresh(history);
    return true;
  }

  void _refresh(AcpTimelineHistory history) {
    final index = history._rows;
    if (_firstRow < index.length) _firstBoundary = _rowOrder(index[_firstRow]);
    _rows = _projectRows(history, _firstRow, _presented);
  }
}

typedef _RowRange = ({int boundary, int start, int end, bool isMessage});
int _rowOrder(_RowRange row) => row.boundary * 2 + (row.isMessage ? 0 : 1);

typedef _PresentedItem = ({
  AcpConversationContentItem source,
  bool active,
  AcpTimelineItemPresentation item,
});

List<_RowRange> _indexRows(
  List<AcpConversationContentItem> content,
  _LatestUpdates latest,
) {
  final rows = <_RowRange>[];
  var boundary = -1;
  var processStart = -1;
  for (var i = 0; i < content.length; i++) {
    final source = content[i];
    if (source case AcpConversationMessageItem(:final kind)
        when kind != AcpConversationMessageKind.thought &&
            _hasVisibleBody(source)) {
      if (processStart >= 0) {
        rows.add((
          boundary: boundary,
          start: processStart,
          end: i,
          isMessage: false,
        ));
        processStart = -1;
      }
      rows.add((boundary: i, start: i, end: i + 1, isMessage: true));
      boundary = i;
    } else if (processStart < 0 && _isVisibleProcessItem(source, i, latest)) {
      processStart = i;
    }
  }
  if (processStart >= 0) {
    rows.add((
      boundary: boundary,
      start: processStart,
      end: content.length,
      isMessage: false,
    ));
  }
  return rows;
}

bool _hasVisibleBody(AcpConversationMessageItem item) {
  final blocks =
      item.submittedContent ?? item.chunks.map((chunk) => chunk.content);
  return blocks.any(
    (block) =>
        (block.annotations?.audience?.contains(AcpContentRoleView.user) ??
            true) &&
        (block is! AcpTextContentView || block.text.trim().isNotEmpty),
  );
}

typedef _LatestUpdates = ({int commands, int usage});

_LatestUpdates _latestUpdates(List<AcpConversationContentItem> content) {
  var commands = -1;
  var usage = -1;
  for (var i = content.length - 1; i >= 0 && (commands < 0 || usage < 0); i--) {
    if (content[i] case AcpConversationUpdateItem(:final update)) {
      if (commands < 0 && update is AcpAvailableCommandsUpdateView) {
        commands = i;
      }
      if (usage < 0 && update is AcpUsageUpdateView) usage = i;
    }
  }
  return (commands: commands, usage: usage);
}

bool _isVisibleProcessItem(
  AcpConversationContentItem source,
  int i,
  _LatestUpdates latest,
) => switch (source) {
  AcpConversationUpdateItem(
    update: AcpAvailableCommandsUpdateView(:final commands),
  ) =>
    i == latest.commands && commands.isNotEmpty,
  AcpConversationUpdateItem(update: AcpUsageUpdateView()) => i == latest.usage,
  AcpConversationMessageItem(kind: AcpConversationMessageKind.thought) =>
    _hasVisibleBody(source),
  AcpConversationMessageItem() => false,
  AcpConversationUpdateItem(update: AcpSessionInfoUpdateView()) => false,
  _ => true,
};

List<AcpTimelineRow> _projectRows(
  AcpTimelineHistory history,
  int firstRow,
  Map<int, _PresentedItem> presented,
) {
  final nextPresented = <int, _PresentedItem>{};
  AcpTimelineItemPresentation project(int index) {
    final source = history.content[index];
    final active =
        history.running &&
        index == history.content.length - 1 &&
        source is AcpConversationMessageItem &&
        source.kind == AcpConversationMessageKind.thought;
    final cached = presented[index];
    if (cached != null &&
        identical(cached.source, source) &&
        cached.active == active) {
      nextPresented[index] = cached;
      return cached.item;
    }
    final item = mapAcpTimelineItem(
      threadId: history.threadId,
      index: index,
      item: source,
      isLastAndRunning: active,
    )!;
    nextPresented[index] = (source: source, active: active, item: item);
    return item;
  }

  final rows = <AcpTimelineRow>[];
  final instance = history.contentTarget?.instance;
  final processScope = instance == null
      ? history.threadId
      : '${history.threadId}:$instance';
  for (var i = firstRow; i < history._rows.length; i++) {
    final row = history._rows[i];
    if (row.isMessage) {
      rows.add(AcpTimelineMessageRow(project(row.start)));
    } else {
      final boundary = row.boundary < 0 ? 'start' : '${row.boundary}';
      // The process shell persists expansion using its row ID. Keep the same
      // key throughout paging and reattachment, while qualifying a new replay.
      rows.add(
        AcpTimelineProcessRow(
          id: '$processScope:$boundary:process',
          items: [
            for (var index = row.start; index < row.end; index++)
              if (_isVisibleProcessItem(
                history.content[index],
                index,
                history._latest,
              ))
                project(index),
          ],
        ),
      );
    }
  }
  presented
    ..clear()
    ..addAll(nextPresented);
  return List.unmodifiable(rows);
}

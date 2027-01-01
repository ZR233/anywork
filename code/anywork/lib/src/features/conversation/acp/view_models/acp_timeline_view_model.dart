import 'package:anywork_client/accounts.dart';
import 'package:anywork_client/acp_sessions.dart';
import 'package:anywork_client/models.dart' show AcpAgentBackendView;
import 'package:riverpod/riverpod.dart' show ProviderListenableSelect;
import 'package:riverpod_annotation/riverpod_annotation.dart';

import '../../../../presentation/providers/account_domains.dart';
import '../../../../presentation/providers/thread_directory_store.dart';
import '../../timeline/work_group/work_group_presentation.dart';
import '../state/acp_live_timeline.dart';
import '../state/acp_timeline_row.dart';
import '../state/acp_view_state.dart';
import 'acp_content_view_model.dart';
import 'acp_session_view_model.dart';
import 'acp_tool_display_identity.dart';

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

String? _trimOrNull(String? value) {
  final trimmed = value?.trim();
  return trimmed == null || trimmed.isEmpty ? null : trimmed;
}

@riverpod
AcpTimelineHeaderViewState acpTimelineHeaderViewModel(
  Ref ref,
  String threadId,
) {
  if (ref.watch(acpConversationClosedProvider(threadId))) {
    return const AcpTimelineHeaderViewState(loading: false);
  }
  final owner = ref.watch(acpConversationOwnerProvider(threadId)).asData?.value;
  final asyncState = ref.watch(acpConversationStateProvider(threadId));
  final state = asyncState.value;
  final rawError = asyncState.error ?? state?.error;
  final backend = ref.watch(
    threadMetadataStoreProvider(threadId).select((s) => s.frame?.row?.backend),
  );
  final accounts = ref.watch(accountsStateProvider.select((s) => s.accounts));
  String? serviceName;
  if (backend case AcpAgentBackendView(:final reference)) {
    for (final account in accounts) {
      if (account.identity case AcpAccountIdentity(accountId: final id)
          when id == reference.accountId) {
        serviceName = _trimOrNull(account.name);
        break;
      }
    }
  }
  serviceName ??=
      _trimOrNull(state?.serverInfo?.title) ??
      _trimOrNull(state?.serverInfo?.name);

  return AcpTimelineHeaderViewState(
    loading: asyncState.isLoading || state?.openPending == true,
    ready: state?.ready ?? false,
    disconnected: state?.disconnected ?? false,
    observationEnded: state?.observationEnded ?? false,
    canRecover: owner?.canRecover ?? asyncState.hasError,
    hasConversationalContent: state == null
        ? false
        : hasConversationalAcpContent(state.content),
    serviceName: serviceName,
    availableCommands: mapAcpSlashCommands(
      state?.availableCommands ?? const [],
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
        activity: value?.activity ?? acpIdleActivity,
        interactionPending:
            (value?.pendingPermissions.isNotEmpty ?? false) ||
            value?.pendingHostInteraction != null,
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
    activity: source.activity,
    interactionPending: source.interactionPending,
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
    activity: running
        ? (
            kind: AcpSessionActivityKind.running,
            promptRun: null,
            parkedRun: null,
            detail: null,
          )
        : acpIdleActivity,
  );
  return _projectRows(history, 0, {});
}

/// Indexes row boundaries from the Client's immutable snapshot. Only the
/// selected rows materialize message blocks and tool details.
final class AcpTimelineHistory {
  AcpTimelineHistory._({
    required this.threadId,
    required this.content,
    this.activity = acpIdleActivity,
    this.interactionPending = false,
    this.contentTarget,
    this.replaying = false,
  }) {
    _rows = _indexRows(content);
  }

  final String threadId;
  final AcpSessionTargetView? contentTarget;
  final List<AcpConversationContentItem> content;
  final AcpSessionActivityView activity;
  final bool interactionPending;
  final bool replaying;
  late final List<_RowRange> _rows;

  /// 会话活动决定是否仍在工作；轮次结束、取消与失败都属于已封存。
  ///
  /// 停止、取消与待决交互都不伪装生成中：只有真正运行且没有待决面板时才展示实时栏。
  AcpLivePhase get livePhase => switch (activity.kind) {
    AcpSessionActivityKind.idle ||
    AcpSessionActivityKind.completed ||
    AcpSessionActivityKind.cancelled ||
    AcpSessionActivityKind.failed ||
    AcpSessionActivityKind.parked ||
    AcpSessionActivityKind.stopping => AcpLivePhase.sealed,
    AcpSessionActivityKind.running when interactionPending =>
      AcpLivePhase.yielding,
    AcpSessionActivityKind.running => AcpLivePhase.generating,
    AcpSessionActivityKind.waitingInteraction => AcpLivePhase.yielding,
  };

  /// 思考成员只在真正生成时显示为进行中。
  bool get generating => livePhase == AcpLivePhase.generating;
}

/// One mounted reading window. The Client owns facts and the widget owns
/// scrolling. This keeps the lower boundary and memoizes projected items.
final class AcpTimelineWindow {
  static const _pageSize = 30;

  AcpTimelineHistory? _history;
  final _presented = <_ItemPosition, _PresentedItem>{};
  _RowRange? _firstBoundary;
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
      _firstRow = index.indexWhere((row) => _compareRows(row, boundary) >= 0);
      // The replacement history may have fewer entries.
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
    if (_firstRow < index.length) _firstBoundary = index[_firstRow];
    _rows = _projectRows(history, _firstRow, _presented);
  }
}

typedef _ItemPosition = ({int entry, int part});
typedef _RowRange = ({
  _ItemPosition boundary,
  List<_ItemPosition> items,
  bool isMessage,
});

int _compareRows(_RowRange left, _RowRange right) {
  final entry = left.boundary.entry.compareTo(right.boundary.entry);
  if (entry != 0) return entry;
  final part = left.boundary.part.compareTo(right.boundary.part);
  if (part != 0) return part;
  return (left.isMessage ? 0 : 1).compareTo(right.isMessage ? 0 : 1);
}

typedef _PresentedItem = ({
  Object source,
  bool active,
  int extraCount,
  AcpTimelineItemPresentation item,
});

List<_RowRange> _indexRows(List<AcpConversationContentItem> content) {
  final rows = <_RowRange>[];
  final displayedFiles = <String>{};
  var boundary = (entry: -1, part: 0);
  var process = <_ItemPosition>[];
  var unplaced = false;

  void flushProcess() {
    if (process.isEmpty) return;
    rows.add((boundary: boundary, items: process, isMessage: false));
    process = [];
  }

  for (final (index, source) in content.indexed) {
    final outsideReplay =
        source is AcpConversationHostToolItem && source.unplaced;
    if (unplaced != outsideReplay) {
      flushProcess();
      boundary = (entry: index, part: 0);
      unplaced = outsideReplay;
    }
    if (source case AcpConversationMessageItem(:final parts)) {
      for (final (partIndex, part) in parts.indexed) {
        final position = (entry: index, part: partIndex);
        if (part.kind == AcpEntryKindView.thought) {
          if (hasVisibleAcpThought(part)) {
            process.add(position);
          }
        } else {
          flushProcess();
          rows.add((boundary: position, items: const [], isMessage: true));
          boundary = position;
        }
      }
    } else if (source is AcpConversationToolItem ||
        source is AcpConversationHostToolItem) {
      final position = (entry: index, part: 0);
      final displayId = switch (source) {
        AcpConversationHostToolItem(:final call) => call.displayId,
        AcpConversationToolItem(:final fields, :final meta) =>
          extractAcpFileDisplayId(fields, meta: meta),
        _ => null,
      };
      if (displayId == null) {
        process.add(position);
      } else if (displayedFiles.add(displayId)) {
        // The owner projection and the peer echo can carry the same stored
        // file delivery. Collapse the delivery, never a matching title.
        flushProcess();
        rows.add((boundary: position, items: const [], isMessage: true));
        boundary = position;
      }
    } else if (source case AcpConversationUpdateItem(:final update)) {
      if (!isAcpTimelineUpdate(update)) {
        continue;
      }
      final position = (entry: index, part: 0);
      if (update case AcpCompactionSummaryChunkView(:final compactionId)) {
        // Merge streamed summary chunks into the immediately preceding matching
        // compaction row (or preceding orphan summary row with same ID).
        if (process.isEmpty && rows.isNotEmpty && rows.last.isMessage) {
          final previousSource = content[rows.last.boundary.entry];
          final matchesPrevious = switch (previousSource) {
            AcpConversationUpdateItem(
              update: AcpCompactionUpdateView(compactionId: final prevId),
            ) =>
              prevId == compactionId,
            AcpConversationUpdateItem(
              update: AcpCompactionSummaryChunkView(compactionId: final prevId),
            ) =>
              prevId == compactionId,
            _ => false,
          };
          if (matchesPrevious) {
            final last = rows.removeLast();
            rows.add((
              boundary: last.boundary,
              items: [...last.items, position],
              isMessage: true,
            ));
            continue;
          }
        }
      }
      flushProcess();
      rows.add((boundary: position, items: const [], isMessage: true));
      boundary = position;
    } else {
      process.add((entry: index, part: 0));
    }
  }
  flushProcess();
  return rows;
}

List<AcpTimelineRow> _projectRows(
  AcpTimelineHistory history,
  int firstRow,
  Map<_ItemPosition, _PresentedItem> presented,
) {
  final nextPresented = <_ItemPosition, _PresentedItem>{};
  // The Client inserts host-owned observations between protocol entries.
  // Count only protocol positions when deriving IDs for protocol messages.
  var providerIndex = 0;
  final messageIndices = [
    for (final source in history.content)
      if (source is AcpConversationHostToolItem) -1 else providerIndex++,
  ];
  AcpTimelineItemPresentation project(
    _ItemPosition position, {
    List<_ItemPosition> extraPositions = const [],
  }) {
    final source = history.content[position.entry];
    final part = source is AcpConversationMessageItem
        ? source.parts[position.part]
        : null;
    final active =
        history.generating &&
        position.entry == history.content.length - 1 &&
        source is AcpConversationMessageItem &&
        position.part == source.parts.length - 1 &&
        part?.kind == AcpEntryKindView.thought;
    final identity =
        source is AcpConversationMessageItem && source.operationId != null
        ? source
        : part ?? source;
    final cached = presented[position];
    if (cached != null &&
        identical(cached.source, identity) &&
        cached.active == active &&
        cached.extraCount == extraPositions.length) {
      nextPresented[position] = cached;
      return cached.item;
    }
    final extraSummaryBlocks = <AcpContentBlockView>[
      for (final extra in extraPositions)
        if (history.content[extra.entry] case AcpConversationUpdateItem(
          update: AcpCompactionSummaryChunkView(:final content),
        ))
          content,
    ];
    final item = mapAcpTimelineItem(
      threadId: history.threadId,
      index: messageIndices[position.entry],
      partIndex: position.part,
      item: source,
      isLastAndRunning: active,
      extraSummaryBlocks: extraSummaryBlocks,
    );
    nextPresented[position] = (
      source: identity,
      active: active,
      extraCount: extraPositions.length,
      item: item,
    );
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
      rows.add(
        AcpTimelineMessageRow(project(row.boundary, extraPositions: row.items)),
      );
    } else {
      final boundary = row.boundary.entry < 0
          ? 'start'
          : project(row.boundary).id;
      final id = '$processScope:$boundary:process';
      final (:items, :echoes) = _visibleWork(
        history.content,
        row.items,
        project,
      );
      // 单段思考也是工作组：增加成员或工具暂时全部结束都不切换外壳。
      rows.add(AcpTimelineProcessRow(id: id, items: items, hostEchoes: echoes));
    }
  }
  presented
    ..clear()
    ..addAll(nextPresented);
  return List.unmodifiable(rows);
}

/// Only host members enter the Native forwarding rules. The peer's namespace
/// remains separate even when it reports a matching call ID or program name.
({
  List<AcpTimelineItemPresentation> items,
  Map<String, AcpTimelineToolCallItem> echoes,
})
_visibleWork(
  List<AcpConversationContentItem> content,
  List<_ItemPosition> positions,
  AcpTimelineItemPresentation Function(_ItemPosition) project,
) {
  final sources = positions.map((position) => content[position.entry]);
  final hostCalls = sources
      .whereType<AcpConversationHostToolItem>()
      .map((item) => item.call)
      .toList();
  if (hostCalls.isEmpty) {
    return (items: positions.map(project).toList(), echoes: const {});
  }
  final matches = matchedAcpHostEchoes(
    hostCalls,
    sources.whereType<AcpConversationToolItem>(),
  );
  final visible = {
    for (final row in workGroupPresentation(
      [for (final call in hostCalls) call.member],
      parents: {
        for (final call in hostCalls) call.member.callId: call.parentCallId,
      },
    ))
      row.member.id: row.forwardedCalls,
  };
  final items = <AcpTimelineItemPresentation>[];
  final echoes = <String, AcpTimelineToolCallItem>{};
  for (final position in positions) {
    if (matches[content[position.entry]] case final match?) {
      if (!match.receiptOnly) {
        echoes[match.callId] = project(position) as AcpTimelineToolCallItem;
      }
      continue;
    }
    if (content[position.entry] case AcpConversationHostToolItem(:final call)) {
      final parents = visible[call.member.id];
      if (parents == null) continue;
      final item = project(position) as AcpTimelineToolCallItem;
      items.add(
        parents.isEmpty ? item : item.copyWith(forwardedCalls: parents),
      );
    } else {
      items.add(project(position));
    }
  }
  return (items: items, echoes: echoes);
}

import 'acp_view_state.dart';

sealed class AcpTimelineRow {
  const AcpTimelineRow();

  String get id;
}

final class AcpTimelineMessageRow extends AcpTimelineRow {
  const AcpTimelineMessageRow(this.item);

  final AcpTimelineItemPresentation item;

  @override
  String get id => item.id;
}

final class AcpTimelineProcessRow extends AcpTimelineRow {
  AcpTimelineProcessRow({
    required this.id,
    required List<AcpTimelineItemPresentation> items,
  }) : items = List.unmodifiable(items);

  @override
  final String id;
  final List<AcpTimelineItemPresentation> items;

  int get toolCount => items.whereType<AcpTimelineToolCallItem>().length;

  int get thoughtCount => items.whereType<AcpTimelineThoughtItem>().length;

  int get readCount => items
      .whereType<AcpTimelineToolCallItem>()
      .where((tool) => tool.kindLabel == 'read')
      .length;

  int get editCount => items
      .whereType<AcpTimelineToolCallItem>()
      .where(
        (tool) =>
            tool.kindLabel == 'edit' ||
            tool.kindLabel == 'delete' ||
            tool.kindLabel == 'move',
      )
      .length;

  int get executeCount => items
      .whereType<AcpTimelineToolCallItem>()
      .where((tool) => tool.kindLabel == 'execute')
      .length;

  int get searchCount => items
      .whereType<AcpTimelineToolCallItem>()
      .where((tool) => tool.kindLabel == 'search' || tool.kindLabel == 'fetch')
      .length;

  int get otherToolCount =>
      toolCount - readCount - editCount - executeCount - searchCount;

  int get failedToolCount => items
      .whereType<AcpTimelineToolCallItem>()
      .where((tool) => tool.status == AcpToolStatusKind.failed)
      .length;

  int get totalDiffAdditions {
    var total = 0;
    for (final tool in items.whereType<AcpTimelineToolCallItem>()) {
      for (final doc in tool.diffs) {
        for (final file in doc.files) {
          total += file.additions;
        }
      }
    }
    return total;
  }

  int get totalDiffDeletions {
    var total = 0;
    for (final tool in items.whereType<AcpTimelineToolCallItem>()) {
      for (final doc in tool.diffs) {
        for (final file in doc.files) {
          total += file.deletions;
        }
      }
    }
    return total;
  }

  bool get hasOnlyThoughts =>
      items.isNotEmpty && items.every((item) => item is AcpTimelineThoughtItem);

  bool get hasOnlyTools =>
      items.isNotEmpty &&
      items.every((item) => item is AcpTimelineToolCallItem);

  AcpTimelineToolCallItem? get activeTool {
    for (final item in items.reversed) {
      if (item case final AcpTimelineToolCallItem tool
          when tool.status == AcpToolStatusKind.pending ||
              tool.status == AcpToolStatusKind.inProgress) {
        return tool;
      }
    }
    return null;
  }

  AcpTimelineThoughtItem? get activeThought {
    for (final item in items.reversed) {
      if (item case final AcpTimelineThoughtItem thought when thought.active) {
        return thought;
      }
    }
    return null;
  }

  AcpTimelineThoughtItem? get latestThought {
    for (final item in items.reversed) {
      if (item case final AcpTimelineThoughtItem thought) {
        return thought;
      }
    }
    return null;
  }

  AcpCompactionUpdatePresentation? get activeCompaction {
    for (final item in items.reversed) {
      if (item
          case AcpTimelineSessionUpdateItem(
            update: final AcpCompactionUpdatePresentation compaction,
          )
          when compaction.status == AcpCompactionStatusKind.inProgress &&
              compaction.errorMessage == null) {
        return compaction;
      }
    }
    return null;
  }

  static String thoughtSummaryText(AcpTimelineThoughtItem thought) {
    final direct = thought.summary.trim();
    if (direct.isNotEmpty) return direct;
    for (final block in thought.blocks) {
      if (block case AcpTextBlockPresentation(:final text)) {
        for (final line in text.split('\n')) {
          final trimmed = line.trim();
          if (trimmed.isNotEmpty) return trimmed;
        }
      }
    }
    return '';
  }

  bool get active => items.any(
    (item) => switch (item) {
      AcpTimelineToolCallItem(:final status) =>
        status == AcpToolStatusKind.pending ||
            status == AcpToolStatusKind.inProgress,
      AcpTimelineThoughtItem(:final active) => active,
      AcpTimelineSessionUpdateItem(
        update: AcpCompactionUpdatePresentation(:final status),
      ) =>
        status == AcpCompactionStatusKind.inProgress,
      _ => false,
    },
  );
}

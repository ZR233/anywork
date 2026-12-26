import '../../timeline/state/tool_presentation.dart';

import 'acp_view_state.dart';

sealed class AcpTimelineRow {
  const AcpTimelineRow();

  String get id;
}

final class AcpTimelineMessageRow extends AcpTimelineRow {
  const AcpTimelineMessageRow(this.item, {this.processId});

  final AcpTimelineItemPresentation item;
  final String? processId;

  @override
  String get id => processId ?? item.id;
}

final class AcpTimelineProcessRow extends AcpTimelineRow {
  AcpTimelineProcessRow({
    required this.id,
    required List<AcpTimelineItemPresentation> items,
  }) : items = List.unmodifiable(items);

  @override
  final String id;
  final List<AcpTimelineItemPresentation> items;

  AcpTimelineItemPresentation? get activeItem {
    for (final item in items.reversed) {
      if (switch (item) {
        AcpTimelineToolCallItem(:final tool) => acpToolIsActive(tool),
        AcpTimelineThoughtItem(:final active) => active,
        _ => false,
      }) {
        return item;
      }
    }
    return null;
  }

  bool get active => activeItem != null;
}

String acpThoughtSummary(AcpTimelineThoughtItem thought) {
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

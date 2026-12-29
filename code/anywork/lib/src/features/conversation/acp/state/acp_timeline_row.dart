import '../../timeline/state/tool_presentation.dart';
import '../../timeline/tools/support/tool_status_labels.dart';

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
    Map<String, AcpTimelineToolCallItem> hostEchoes = const {},
  }) : items = List.unmodifiable(items),
       _hostEchoes = Map.unmodifiable(hostEchoes);

  @override
  final String id;
  final List<AcpTimelineItemPresentation> items;
  final Map<String, AcpTimelineToolCallItem> _hostEchoes;

  /// Follow the same visible owner as the forwarded source, never a peer
  /// operation that happens to have the same string ID.
  List<AcpTimelineToolCallItem> echoesFor(AcpTimelineItemPresentation item) {
    if (_hostEchoes.isEmpty ||
        item is! AcpTimelineToolCallItem ||
        item.hostMember == null) {
      return const [];
    }
    return [
      ?_hostEchoes[item.hostMember!.callId],
      for (final parent in item.forwardedCalls) ?_hostEchoes[parent.callId],
    ];
  }

  AcpTimelineItemPresentation? get activeItem {
    for (final item in items.reversed) {
      if (switch (item) {
        AcpTimelineToolCallItem(:final tool, :final hostMember) =>
          hostMember == null
              ? acpToolIsActive(tool)
              : isTimelineToolActive(tool.statusString),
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

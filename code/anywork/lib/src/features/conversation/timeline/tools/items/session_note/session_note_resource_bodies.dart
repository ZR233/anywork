import 'package:material_ui/material_ui.dart';

import '../../support/tool_detail_panel.dart';
import '../../support/tool_detail_values.dart';
import '../../tool_item_adapter.dart';

List<Widget> sessionNoteResourceBodies(
  TimelineToolItemContext context,
  String contentLabel,
) {
  final item = context.item;
  final l10n = context.l10n;
  final lineRange = item.payload['lineRange'];
  final metadata = <ToolDetailValue>[
    if (item.payload['path'] case final String path)
      ToolDetailText(l10n.timelineToolDetailFile, path),
    if (lineRange case {'startLine': final int start, 'endLine': final int end}
        when start <= end)
      ToolDetailText(l10n.timelineToolDetailLine, '$start–$end'),
    if (item.payload['query'] case final String query)
      ToolDetailText(l10n.timelineToolDetailQuery, query),
    if (item.payload['count'] case final int count)
      ToolDetailText(l10n.timelineToolDetailCount, '$count'),
    if (item.payload['status'] case final String status)
      ToolDetailText(l10n.timelineToolDetailStatus, status),
    if (item.payload['revision'] case final int revision)
      ToolDetailText(l10n.agentInfoRevision, '$revision'),
    if (item.payload['totalBytes'] case final int bytes)
      ToolDetailText(l10n.timelineToolDetailBytes, '$bytes'),
    if (item.payload['nextStartLine'] case final int line)
      ToolDetailText(l10n.timelineToolDetailStartLine, '$line →'),
  ];
  return [
    if (metadata.isNotEmpty) TimelineToolSemanticBody(values: metadata),
    if (item.resource('contentRef') case final content?)
      context.resourceView('contentRef', contentLabel, resource: content),
  ];
}

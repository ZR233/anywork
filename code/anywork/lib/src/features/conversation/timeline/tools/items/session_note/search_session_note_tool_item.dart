import 'package:material_ui/material_ui.dart';

import '../../../../../../l10n/app_localizations.dart';
import '../../../state/tool_presentation.dart';
import '../../support/structured_tool_adapter.dart';
import '../../support/tool_detail_values.dart';
import '../../support/tool_status_labels.dart';
import '../../tool_item_adapter.dart';
import 'session_note_resource_bodies.dart';

/// Adapter for `builtin.search_session_note@1`.
class SearchSessionNoteToolItem extends StructuredTimelineToolAdapter {
  const SearchSessionNoteToolItem();

  static const String contractId = 'builtin.search_session_note@1';

  @override
  String get id => contractId;

  @override
  TimelineToolMatcher get matcher =>
      const TimelineToolMatcher.contract(contractId);

  @override
  String? rowTarget(AppLocalizations l10n, TimelineToolPresentation item) =>
      item.payload['query'] is String
      ? toolFirstLine(item.payload['query'] as String)
      : super.rowTarget(l10n, item);

  @override
  String displayName(AppLocalizations l10n, TimelineToolPresentation item) =>
      l10n.timelineToolNameSearchSessionNote;

  @override
  TimelineToolIcon buildIcon(TimelineToolItemContext context) =>
      const TimelineToolIcon.data(Icons.search);

  @override
  String? verb(AppLocalizations l10n, TimelineToolPresentation item) =>
      toolLifecycleVerb(
        item.statusString,
        running: l10n.timelineToolSearchRunning,
        failed: l10n.timelineToolSearchFailed,
        succeeded: l10n.timelineToolSearchSucceeded,
      );

  @override
  List<ToolDetailValue> input(AppLocalizations l10n, String text) => toolField(
    l10n,
    toolArguments(l10n, text),
    'query',
    l10n.timelineToolDetailQuery,
    required: true,
  );

  @override
  bool handlesResourcePath(String path) => path == '/contentRef';

  @override
  List<Widget> buildResourceBodies(TimelineToolItemContext context) =>
      sessionNoteResourceBodies(
        context,
        context.l10n.timelineToolDetailMatches,
      );
}

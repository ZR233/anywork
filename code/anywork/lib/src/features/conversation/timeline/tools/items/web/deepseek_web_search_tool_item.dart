import 'package:material_ui/material_ui.dart';

import '../../../../../../l10n/app_localizations.dart';
import '../../../../../../shared/typed_json.dart';
import '../../../state/tool_presentation.dart';
import '../../support/structured_tool_adapter.dart';
import '../../support/tool_detail_values.dart';
import '../../support/tool_status_labels.dart';
import '../../support/web_artifacts_support.dart';
import '../../tool_item_adapter.dart';

/// Adapter for `builtin.deepseek_web_search@1`.
class DeepseekWebSearchToolItem extends StructuredTimelineToolAdapter {
  const DeepseekWebSearchToolItem();

  static const String contractId = 'builtin.deepseek_web_search@1';

  @override
  String get id => contractId;

  @override
  TimelineToolMatcher get matcher =>
      const TimelineToolMatcher.contract(contractId);

  @override
  TimelineToolBodyPolicy get bodyPolicy =>
      const TimelineToolBodyPolicy(readsStructuredOutput: false);

  @override
  String displayName(AppLocalizations l10n, TimelineToolPresentation item) =>
      l10n.timelineToolNameDeepseekWebSearch;

  @override
  TimelineToolIcon buildIcon(TimelineToolItemContext context) =>
      const TimelineToolIcon.data(Icons.search);

  @override
  String? rowTarget(AppLocalizations l10n, TimelineToolPresentation item) {
    final args = decodeJsonObject(item.arguments);
    final queries = args['queries'];
    if (queries is! List) {
      final first = toolFirstLine(jsonStringValue(args['query']));
      if (first == null) return null;
      final count = args['queryCount'];
      return count is int && count > 1 ? '$first · +${count - 1}' : first;
    }
    final text = queries
        .whereType<String>()
        .map(toolFirstLine)
        .nonNulls
        .toList();
    if (text.isEmpty) return null;
    return text.length == 1
        ? text.first
        : '${text.first} · +${text.length - 1}';
  }

  @override
  String? verb(AppLocalizations l10n, TimelineToolPresentation item) =>
      toolLifecycleVerb(
        item.statusString,
        running: l10n.timelineToolSearchRunning,
        failed: l10n.timelineToolSearchFailed,
        succeeded: l10n.timelineToolSearchSucceeded,
      );

  @override
  List<ToolDetailValue> input(AppLocalizations l10n, String text) =>
      switch (toolArguments(l10n, text)) {
        {'queries': final List queries} => [
          for (final query in queries)
            switch (query) {
              final String value => ToolDetailText(
                l10n.timelineToolDetailQuery,
                value,
              ),
              _ => throw FormatException(l10n.timelineToolInvalidSearchQuery),
            },
        ],
        _ => throw FormatException(l10n.timelineToolMissingSearchQuery),
      };

  @override
  List<ToolDetailValue> output(AppLocalizations l10n, Object? result) =>
      toolTextResult(l10n, result);

  @override
  List<ToolDetailValue> decodeOutputArtifacts(
    AppLocalizations l10n,
    Object? value,
  ) => toolWebArtifacts(l10n, value);
}

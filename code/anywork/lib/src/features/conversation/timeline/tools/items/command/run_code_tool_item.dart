import 'package:material_ui/material_ui.dart';

import '../../../../../../l10n/app_localizations.dart';
import '../../../../../../shared/markdown/studio_markdown_code_block.dart';
import '../../../state/tool_presentation.dart';
import '../../../widgets/timeline_activity_row.dart';
import '../../support/run_code_detail_body.dart';
import '../../support/structured_tool_adapter.dart';
import '../../support/tool_detail_values.dart';
import '../../tool_item_adapter.dart';

/// Presents asynchronous Lua programs and their authored results.
class RunCodeToolItem extends StructuredTimelineToolAdapter {
  const RunCodeToolItem();

  static const String contractId = 'builtin.run_code@3';

  @override
  String get id => contractId;

  @override
  TimelineToolMatcher get matcher =>
      const TimelineToolMatcher.contract(contractId);

  @override
  TimelineToolBodyPolicy get bodyPolicy =>
      const TimelineToolBodyPolicy(requiresJsonObjectArguments: false);

  @override
  bool get showsElapsedDuration => true;

  @override
  String displayName(AppLocalizations l10n, TimelineToolPresentation item) =>
      l10n.timelineToolNameRunCode;

  @override
  TimelineToolIcon buildIcon(TimelineToolItemContext context) =>
      const TimelineToolIcon.data(
        Icons.code,
        activeIndicatorStyle: TimelineActivityIndicatorStyle.circularProgress,
        preserveWhenIssue: true,
      );

  @override
  String rowLabel(
    AppLocalizations l10n,
    TimelineToolPresentation item,
    String? target, {
    ToolAcceptanceProjection? acceptance,
  }) => runCodeRowLabel(l10n, item.statusString, item.arguments);

  @override
  String? rowTarget(AppLocalizations l10n, TimelineToolPresentation item) {
    final target = extractRunCodeTarget(item.arguments);
    return target.isEmpty ? null : target;
  }

  @override
  List<ToolDetailValue> input(AppLocalizations l10n, String text) {
    if (text.trim().isEmpty) {
      return const [];
    }
    return [ToolDetailText('lua', text, code: true)];
  }

  @override
  List<ToolDetailValue> output(AppLocalizations l10n, Object? result) {
    final decoded = decodeRunCodeOutputValue(result);
    return [
      if (decoded.output.isNotEmpty)
        ToolDetailText(l10n.timelineToolOutput, decoded.output, code: true),
      if (decoded.error != null &&
          decoded.error!.isNotEmpty &&
          decoded.error != decoded.output)
        ToolDetailText(
          l10n.timelineToolDetailError,
          decoded.error!,
          code: true,
        ),
    ];
  }

  @override
  Widget? buildInlineBody(
    TimelineToolItemContext context, {
    ToolAcceptanceProjection? acceptance,
  }) {
    final item = context.item;
    if (item.resource('codeRef') != null || item.arguments.trim().isEmpty) {
      return null;
    }
    return RunCodeDetailBody(
      arguments: item.arguments,
      rawSource: true,
      showOutput: false,
    );
  }

  @override
  bool handlesResourcePath(String path) =>
      const {'/codeRef', '/outputRef', '/error', '/result'}.contains(path);

  @override
  List<Widget> buildResourceBodies(TimelineToolItemContext context) {
    final item = context.item;
    final l10n = context.l10n;
    final language = item.payload['language'];
    return [
      if (item.resource('codeRef') case final source?)
        context.resourceView(
          'codeRef',
          language is String ? language : 'Lua',
          resource: source,
          showCopy: false,
          bodyBuilder: (text) => _codeBlock(text, 'lua'),
        ),
      if (item.livePreview?.isNotEmpty == true ||
          item.resource('outputRef') != null)
        context.resourceView(
          'outputRef',
          l10n.timelineToolOutput,
          text: item.livePreview,
          resource: item.resource('outputRef'),
          disclosed: true,
          showCopy: false,
          bodyBuilder: (text) => _codeBlock(text, runCodeOutputLanguage(text)),
        ),
      if (item.resource('error') case final error?)
        context.resourceView(
          'error',
          l10n.timelineToolDetailError,
          resource: error,
          showCopy: false,
          bodyBuilder: (text) => _codeBlock(text, runCodeOutputLanguage(text)),
        ),
    ];
  }

  static Widget _codeBlock(String text, String language) => text.isEmpty
      ? const SizedBox.shrink()
      : StudioMarkdownCodeBlock(code: text, language: language);
}

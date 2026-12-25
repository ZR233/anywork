import 'package:material_ui/material_ui.dart';

import '../../../../../../l10n/app_localizations.dart';
import '../../../../../../shared/typed_json.dart';
import '../../../state/tool_presentation.dart';
import '../../../state/patch_presentation.dart';
import '../../../state/chat_payload_reading.dart';
import '../../../widgets/timeline_patch_diff_view.dart';
import '../../support/structured_tool_adapter.dart';
import '../../support/tool_detail_values.dart';
import '../../../widgets/timeline_copy_path_button.dart';
import '../../support/tool_status_labels.dart';
import '../../tool_item_adapter.dart';

/// Adapter for `builtin.apply_patch@1` rendering structured multi-file diff hunks.
class ApplyPatchToolItem extends StructuredTimelineToolAdapter {
  const ApplyPatchToolItem();

  static const String contractId = 'builtin.apply_patch@1';

  @override
  String get id => contractId;

  @override
  TimelineToolMatcher get matcher =>
      const TimelineToolMatcher.contract(contractId);

  @override
  TimelineToolBodyPolicy get bodyPolicy => const TimelineToolBodyPolicy(
    requiresJsonObjectArguments: false,
    omitSuccessOutput: true,
  );

  @override
  String displayName(AppLocalizations l10n, TimelineToolPresentation item) =>
      l10n.timelineToolNameApplyPatch;

  @override
  TimelineToolIcon buildIcon(TimelineToolItemContext context) =>
      const TimelineToolIcon.data(Icons.edit_outlined);

  @override
  String? rowTarget(AppLocalizations l10n, TimelineToolPresentation item) {
    final files = item.payload['files'];
    if (files is List) {
      final target = toolFileTargetSummary([
        for (final file in files)
          if (file is Map && file['path'] is String) file['path'] as String,
      ]);
      if (target != null) return target;
    }
    final source = switch (decodeJsonObject(item.arguments)['input']) {
      final String value => value,
      _ => item.arguments,
    };
    final document = parseTimelinePatch(source);
    return document == null
        ? null
        : toolFileTargetSummary(document.files.map((file) => file.path));
  }

  @override
  String? verb(AppLocalizations l10n, TimelineToolPresentation item) =>
      toolLifecycleVerb(
        item.statusString,
        running: l10n.timelineToolEditRunning,
        failed: l10n.timelineToolEditFailed,
        succeeded: l10n.timelineToolEditSucceeded,
      );

  @override
  Widget? buildInlineBody(
    TimelineToolItemContext context, {
    ToolAcceptanceProjection? acceptance,
  }) {
    final item = context.item;
    final files = item.payload['files'];
    final arguments = item.resource('patchRef') == null ? item.arguments : '';
    final source = switch (decodeJsonObject(arguments)['input']) {
      final String input => input,
      _ => arguments,
    };
    if ((files is! List || files.isEmpty) && source.isEmpty) return null;
    final l10n = context.l10n;
    return Column(
      crossAxisAlignment: CrossAxisAlignment.stretch,
      children: [
        if (files is List)
          for (final file in files.whereType<Map<String, Object?>>())
            Wrap(
              spacing: 8,
              crossAxisAlignment: WrapCrossAlignment.center,
              children: [
                Text(switch (file['op']) {
                  'add' => l10n.timelinePatchFileAdd,
                  'update' => l10n.timelinePatchFileUpdate,
                  'delete' => l10n.timelinePatchFileDelete,
                  'move' => 'Move',
                  _ => l10n.timelineToolDetailFile,
                }),
                if (file['path'] case final String path) ...[
                  SelectableText(path),
                  TimelineCopyPathButton(path: path),
                ],
                if ((file['addedLines'], file['removedLines'])
                    case (final int additions, final int deletions)
                    when additions > 0 || deletions > 0)
                  TimelineDiffStatBadge(
                    additions: additions,
                    deletions: deletions,
                  ),
              ],
            ),
        if (source.isNotEmpty) TimelinePatchWindow(source),
      ],
    );
  }

  @override
  bool handlesResourcePath(String path) =>
      path == '/patchRef' ||
      path.startsWith('/files/') && path.endsWith('/path');

  @override
  List<Widget> buildResourceBodies(TimelineToolItemContext context) => [
    if (context.item.payload['files'] case final List files)
      for (final (index, file) in files.indexed)
        if (chatResourceRef(file is Map ? file['path'] : null) case final path?)
          context.resourceView(
            'files/$index/path',
            context.l10n.timelineToolDetailFile,
            resource: path,
          ),
    if (context.item.resource('patchRef') case final patch?)
      context.resourceView(
        'patchRef',
        context.l10n.timelineToolDetailPatch,
        resource: patch,
        pageBodyBuilder: TimelinePatchWindow.page,
      ),
  ];
}

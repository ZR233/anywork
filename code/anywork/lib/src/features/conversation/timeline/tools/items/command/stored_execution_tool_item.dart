import 'package:material_ui/material_ui.dart';

import '../../../../../../l10n/app_localizations.dart';
import '../../../../../../shared/typed_json.dart';
import '../../../state/tool_presentation.dart';
import '../../support/structured_tool_adapter.dart';
import '../../support/task_state_values_support.dart';
import '../../support/tool_detail_values.dart';
import '../../tool_item_adapter.dart';

enum StoredExecutionTool {
  stdin('builtin.write_stdin@1'),
  wait('builtin.wait@1'),
  timer('builtin.sleep@1');

  const StoredExecutionTool(this.contract);

  final String contract;
}

/// Semantic text and fields for saved execution contracts.
class StoredExecutionToolItem extends StructuredTimelineToolAdapter {
  const StoredExecutionToolItem(this.tool);

  final StoredExecutionTool tool;

  @override
  String get id => tool.contract;

  @override
  TimelineToolMatcher get matcher => TimelineToolMatcher.contract(id);

  @override
  String displayName(AppLocalizations l10n, TimelineToolPresentation item) =>
      switch (tool) {
        StoredExecutionTool.stdin => l10n.timelineToolNameWriteStdin,
        StoredExecutionTool.wait => l10n.timelineToolNameWait,
        StoredExecutionTool.timer => l10n.timelineToolNameSleep,
      };

  @override
  TimelineToolIcon buildIcon(TimelineToolItemContext context) =>
      TimelineToolIcon.data(
        tool == StoredExecutionTool.stdin
            ? Icons.terminal
            : Icons.hourglass_empty,
      );

  @override
  List<ToolDetailValue> input(AppLocalizations l10n, String text) {
    final arguments = toolArguments(l10n, text);
    return switch (tool) {
      StoredExecutionTool.stdin => toolField(
        l10n,
        arguments,
        'chars',
        l10n.timelineToolDetailStdin,
        code: true,
      ),
      StoredExecutionTool.wait => const [],
      StoredExecutionTool.timer => switch (arguments['durationMs']) {
        final num milliseconds => [
          ToolDetailText(
            l10n.timelineToolDetailWait,
            l10n.timelineToolSeconds(milliseconds / 1000),
          ),
        ],
        _ => const [],
      },
    };
  }

  @override
  List<ToolDetailValue> decodeOutput(AppLocalizations l10n, String text) =>
      switch (text.trimLeft()) {
        final String json when json.startsWith('{') => output(
          l10n,
          decodeJsonObject(json),
        ),
        _ => super.decodeOutput(l10n, text),
      };

  @override
  List<ToolDetailValue> output(AppLocalizations l10n, Object? result) =>
      switch (tool) {
        StoredExecutionTool.stdin when result is Map => toolProject(
          l10n,
          result['inputReceipt'],
          {
            'acceptedBytes': l10n.timelineToolDetailAcceptedBytes,
            'closeState': l10n.timelineToolDetailInputCloseState,
            'outcome': l10n.timelineToolDetailInputOutcome,
            'detail': l10n.timelineToolDetailInputDiagnostic,
          },
        ),
        StoredExecutionTool.wait => toolProject(
          l10n,
          toolTaskStateValues(l10n, result),
          {
            'tasks': l10n.timelineToolDetailTaskStatus,
            'timedOut': l10n.timelineToolDetailWaitTimedOut,
            'messagesReady': l10n.timelineToolDetailMessagesReady,
            'status': l10n.timelineToolDetailStatus,
            'state': l10n.timelineToolDetailStatus,
          },
        ),
        _ => const [],
      };
}

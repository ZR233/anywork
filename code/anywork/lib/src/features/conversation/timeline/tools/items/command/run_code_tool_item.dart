import 'package:material_ui/material_ui.dart';

import '../../../../../../l10n/app_localizations.dart';
import '../../../state/tool_presentation.dart';
import '../../../widgets/timeline_activity_row.dart';
import '../../support/run_code_detail_body.dart';
import '../../support/structured_tool_adapter.dart';
import '../../support/tool_detail_values.dart';
import '../../tool_item_adapter.dart';

/// Adapter for `builtin.run_code@1` Lua 5.4 Code Mode calls (plus uncontracted
/// `run_code` and historical Lua `exec` entries carrying a `code` payload).
class RunCodeToolItem extends StructuredTimelineToolAdapter {
  const RunCodeToolItem();

  static const String contractId = 'builtin.run_code@1';

  @override
  String get id => contractId;

  @override
  TimelineToolMatcher get matcher => TimelineToolMatcher.anyOf([
    const TimelineToolMatcher.contract(contractId),
    const TimelineToolMatcher.toolName('run_code', requireEmptyContract: true),
    TimelineToolMatcher.custom(
      (context) =>
          context.toolName == 'exec' &&
          (context.presentationContract == null ||
              context.presentationContract!.isEmpty) &&
          context.hasCodeArgument,
    ),
  ]);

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
  String? rowTarget(AppLocalizations l10n, TimelineToolPresentation item) {
    final target = extractRunCodeTarget(item.arguments);
    return target.isEmpty ? null : target;
  }

  @override
  List<ToolDetailValue> input(AppLocalizations l10n, String text) {
    final decoded = decodeRunCodeArguments(text);
    final code = decoded.code?.trimRight();
    if (code == null || code.isEmpty) {
      return const [];
    }
    return [ToolDetailText('lua', code, code: true)];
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
    final hasCode = item.arguments.trim().isNotEmpty;
    final decodedOutput = decodeRunCodeOutput(item.output);
    final hasOut =
        decodedOutput.output.isNotEmpty ||
        (decodedOutput.error?.isNotEmpty ?? false);
    if (!hasCode && !hasOut) return null;
    return RunCodeDetailBody(
      arguments: item.arguments,
      output: item.output,
      includeError:
          decodedOutput.error != null &&
          decodedOutput.error!.trim() != (item.error ?? '').trim(),
    );
  }

  @override
  Widget? buildToolDataBody(
    TimelineToolItemContext context, {
    ToolAcceptanceProjection? acceptance,
  }) => null;

  @override
  Widget buildWindowBody(
    TimelineToolItemContext context,
    String windowText, {
    required bool isInput,
    ToolAcceptanceProjection? acceptance,
  }) => RunCodeDetailBody(
    arguments: isInput ? windowText : '',
    output: isInput ? '' : windowText,
    showCode: isInput,
    showOutput: !isInput,
    includeError: !isInput,
  );
}

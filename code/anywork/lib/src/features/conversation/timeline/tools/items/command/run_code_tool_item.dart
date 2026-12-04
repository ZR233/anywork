import 'dart:convert';

import 'package:material_ui/material_ui.dart';

import '../../../../../../l10n/app_localizations.dart';
import '../../../state/tool_data_artifact.dart';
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
  TimelineToolBodyPolicy get bodyPolicy => const TimelineToolBodyPolicy(
    requiresJsonObjectArguments: false,
    readsArgumentsWindow: true,
  );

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
  TimelineToolRowSummary buildRowSummary(TimelineToolItemContext context) {
    final base = super.buildRowSummary(context);
    final isReceipt = switch (context.controller.toolData) {
      ToolDataArtifactPresent(
        value: {'id': String(), 'status': 'queued' || 'running'},
      ) =>
        true,
      _ => false,
    };
    if (context.item.statusString != 'succeeded' || !isReceipt) {
      return base;
    }
    final target = rowTarget(context.l10n, context.item);
    return TimelineToolRowSummary(
      icon: base.icon,
      label: [context.l10n.promptAccepted, ?target].join(' · '),
      active: base.active,
      isIssue: base.isIssue,
      isStopped: base.isStopped,
      cardKey: base.cardKey,
      disclosureKey: base.disclosureKey,
      semanticsLabel: base.semanticsLabel,
    );
  }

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
    final data = context.controller.toolData;
    final hasAuthoredData =
        data is ToolDataArtifactPresent || data is ToolDataArtifactInvalid;
    final hasCode = item.arguments.trim().isNotEmpty;
    final decodedOutput = decodeRunCodeOutput(item.output);
    final hasOut =
        !hasAuthoredData &&
        (decodedOutput.output.isNotEmpty ||
            (decodedOutput.error?.isNotEmpty ?? false));
    if (!hasCode && !hasOut) return null;
    return RunCodeDetailBody(
      arguments: item.arguments,
      rawSource: true,
      output: item.output,
      showOutput: !hasAuthoredData,
      includeError:
          decodedOutput.error != null &&
          decodedOutput.error!.trim() != (item.error ?? '').trim(),
    );
  }

  @override
  Widget? buildToolDataBody(
    TimelineToolItemContext context, {
    ToolAcceptanceProjection? acceptance,
  }) {
    final data = context.controller.toolData;
    if (data case ToolDataArtifactPresent(:final value)) {
      // Only the explicit producer value is a program result. A receipt keeps
      // its id/status here; it must not be interpreted as program completion.
      return RunCodeDetailBody(output: jsonEncode(value), showCode: false);
    }
    return super.buildToolDataBody(context, acceptance: acceptance);
  }

  @override
  bool showsOutputWindow(TimelineToolItemContext context) =>
      context.controller.toolData is! ToolDataArtifactPresent;

  @override
  Widget buildWindowBody(
    TimelineToolItemContext context,
    String windowText, {
    required bool isInput,
    ToolAcceptanceProjection? acceptance,
  }) => RunCodeDetailBody(
    arguments: isInput ? windowText : '',
    rawSource: true,
    output: isInput ? '' : windowText,
    showCode: isInput,
    showOutput: !isInput,
    includeError: !isInput,
  );
}

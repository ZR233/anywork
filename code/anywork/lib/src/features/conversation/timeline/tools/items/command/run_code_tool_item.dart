import 'package:material_ui/material_ui.dart';

import '../../../../../../l10n/app_localizations.dart';
import '../../../state/tool_data_artifact.dart';
import '../../../state/tool_presentation.dart';
import '../../../widgets/timeline_activity_row.dart';
import '../../support/run_code_detail_body.dart';
import '../../support/structured_tool_adapter.dart';
import '../../support/tool_detail_values.dart';
import '../../support/tool_status_labels.dart';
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
  bool get prioritizesError => true;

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
    final l10n = context.l10n;
    final item = context.item;
    final state = item.frozenObservation
        ? l10n.timelineToolArchivedUnfinished
        : !item.executionPresent && isTimelineToolActive(item.statusString)
        ? l10n.timelineToolNotResumed
        : _stateLabel(l10n, item.statusString, context.controller.toolData);
    return TimelineToolRowSummary(
      icon: base.icon,
      label: displayName(l10n, item),
      meta: base.meta,
      essentialMeta: state,
      keepEssentialMetaExpanded: true,
      active: base.active,
      isIssue: base.isIssue,
      isStopped: base.isStopped,
      cardKey: base.cardKey,
      disclosureKey: base.disclosureKey,
      semanticsLabel: base.semanticsLabel,
    );
  }

  String? _stateLabel(
    AppLocalizations l10n,
    String status,
    ToolDataArtifact data,
  ) => switch (status) {
    'succeeded' || 'completed' => switch (data) {
      ToolDataArtifactPresent(
        value: {'id': String(), 'status': 'queued' || 'running'},
      ) =>
        l10n.promptAccepted,
      _ => l10n.timelineToolStateCompleted,
    },
    'queued' => l10n.timelineToolStateQueued,
    'running' ||
    'streaming' ||
    'approved' ||
    'started' => l10n.timelineToolStateRunning,
    'waiting' => l10n.timelineToolStateWaiting,
    'awaitingApproval' || 'waitingApproval' => l10n.toolStatusAwaitingApproval,
    'cancelling' => l10n.timelineToolStateCancelling,
    'failed' => l10n.toolStatusFailed,
    'denied' => l10n.toolStatusDenied,
    'cancelled' => l10n.toolStatusCancelled,
    'interrupted' => l10n.timelineToolStateInterrupted,
    'backgroundStarted' => l10n.timelineToolStateBackgroundStarted,
    'backgrounded' => l10n.timelineToolStateBackgrounded,
    _ => null,
  };

  @override
  List<ToolDetailValue> input(AppLocalizations l10n, String text) {
    if (text.trim().isEmpty) {
      return const [];
    }
    return runCodeSourceValues(text);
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
    final hasCode =
        item.argumentsReference == null && item.arguments.trim().isNotEmpty;
    final output = hasAuthoredData || item.output == item.error
        ? ''
        : item.output;
    if (!hasCode && output.isEmpty) return null;
    return RunCodeDetailBody(
      arguments: hasCode ? item.arguments : '',
      output: output,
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
      final decoded = decodeRunCodeOutputValue(value);
      return RunCodeDetailBody(
        output: decoded.output,
        error: decoded.error == context.item.error ? null : decoded.error,
      );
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
    output: isInput ? '' : windowText,
  );
}

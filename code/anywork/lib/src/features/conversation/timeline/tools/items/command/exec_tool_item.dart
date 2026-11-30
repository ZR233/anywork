import 'package:material_ui/material_ui.dart';

import '../../../../../../l10n/app_localizations.dart';
import '../../../../../../shared/typed_json.dart';
import '../../../state/tool_data_artifact.dart';
import '../../../state/tool_presentation.dart';
import '../../../widgets/timeline_activity_row.dart';
import '../../support/execution_result_support.dart';
import '../../support/structured_tool_adapter.dart';
import '../../support/tool_detail_values.dart';
import '../../support/tool_status_labels.dart';
import '../../tool_item_adapter.dart';

/// Adapter for `builtin.exec@2` shell command execution (and uncontracted live
/// `exec` / `exec_command` atoms).
class ExecToolItem extends StructuredTimelineToolAdapter {
  const ExecToolItem();

  static const String contractId = 'builtin.exec@2';

  @override
  String get id => contractId;

  @override
  TimelineToolMatcher get matcher => const TimelineToolMatcher.anyOf([
    TimelineToolMatcher.contract(contractId),
    TimelineToolMatcher.toolName('exec', requireEmptyContract: true),
    TimelineToolMatcher.toolName('exec_command', requireEmptyContract: true),
  ]);

  @override
  List<String> get targetFields => const ['command'];

  @override
  bool get showsElapsedDuration => true;

  @override
  String displayName(AppLocalizations l10n, TimelineToolPresentation item) =>
      l10n.timelineToolNameExec;

  @override
  TimelineToolIcon buildIcon(TimelineToolItemContext context) =>
      const TimelineToolIcon.data(
        Icons.terminal,
        preserveWhenIssue: true,
        activeIndicatorStyle: TimelineActivityIndicatorStyle.circularProgress,
      );

  @override
  String? verb(AppLocalizations l10n, TimelineToolPresentation item) =>
      toolLifecycleVerb(
        item.statusString,
        running: l10n.timelineToolCommandRunning,
        failed: l10n.timelineToolCommandFailed,
        succeeded: l10n.timelineToolStateCompleted,
        backgroundStarted: l10n.timelineToolStateBackgroundStarted,
        backgrounded: l10n.timelineToolStateBackgrounded,
      );

  @override
  String rowLabel(
    AppLocalizations l10n,
    TimelineToolPresentation item,
    String? target, {
    ToolAcceptanceProjection? acceptance,
  }) {
    final state = verb(l10n, item) ?? statusTitle(l10n, item);
    return target == null || target.isEmpty ? state : '$target · $state';
  }

  @override
  String? rowTarget(AppLocalizations l10n, TimelineToolPresentation item) {
    final direct = super.rowTarget(l10n, item);
    if (direct != null) return direct;
    final arguments = decodeJsonObject(item.arguments);
    final nested = jsonObject(arguments['args']);
    return toolFirstLine(jsonStringValue(nested['command'])) ??
        toolFirstLine(jsonStringValue(arguments['code']));
  }

  @override
  TimelineToolRowSummary buildRowSummary(TimelineToolItemContext context) {
    final base = super.buildRowSummary(context);
    final item = context.item;
    final outputData = context.controller.toolData;
    final artifactExitCode = switch (outputData) {
      ToolDataArtifactPresent(value: final value) when value is Map =>
        value['exitCode'] is int ? value['exitCode'] as int : null,
      _ => null,
    };
    final exitCode = item.exitCode ?? artifactExitCode;
    final showExitCode =
        exitCode != null &&
        (exitCode != 0 || isTimelineToolIssue(item.statusString));
    if (!showExitCode) return base;
    final exitLabel = context.l10n.timelineToolExitCode(exitCode);
    final meta = base.meta == null ? exitLabel : '$exitLabel · ${base.meta}';
    final target = rowTarget(context.l10n, item);
    final label =
        exitCode != 0 &&
            const {'succeeded', 'completed'}.contains(item.statusString)
        ? [
            if (target != null && target.isNotEmpty) target,
            context.l10n.timelineToolCommandFailed,
          ].join(' · ')
        : base.label;
    return TimelineToolRowSummary(
      icon: base.icon,
      label: label,
      meta: meta,
      active: base.active,
      isIssue: base.isIssue || exitCode != 0,
      isStopped: base.isStopped,
      cardKey: base.cardKey,
      disclosureKey: base.disclosureKey,
      semanticsLabel: base.semanticsLabel,
    );
  }

  @override
  List<ToolDetailValue> input(AppLocalizations l10n, String text) => toolField(
    l10n,
    toolArguments(l10n, text),
    'command',
    l10n.timelineToolDetailProgram,
    code: true,
    required: true,
  );

  @override
  List<ToolDetailValue> output(AppLocalizations l10n, Object? result) =>
      toolExecutionResult(l10n, result);
}

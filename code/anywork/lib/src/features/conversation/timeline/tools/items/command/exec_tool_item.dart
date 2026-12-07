import 'package:material_ui/material_ui.dart';

import '../../../../../../l10n/app_localizations.dart';
import '../../../../../../shared/typed_json.dart';
import '../../../state/tool_data_artifact.dart';
import '../../../state/tool_presentation.dart';
import '../../../widgets/timeline_activity_row.dart';
import '../../../widgets/timeline_content_range_view.dart';
import '../../support/execution_result_support.dart';
import '../../support/structured_tool_adapter.dart';
import '../../support/terminal_detail_body.dart';
import '../../support/tool_detail_panel.dart';
import '../../support/tool_detail_values.dart';
import '../../support/tool_status_labels.dart';
import '../../tool_item_adapter.dart';

/// Presents managed process starts and process results.
///
/// `builtin.exec@2` and `exec_command` are historical presentation only. The
/// current author uses `builtin.exec@3` and the `exec` name.
class ExecToolItem extends StructuredTimelineToolAdapter {
  const ExecToolItem();

  static const String contractId = 'builtin.exec@3';

  @override
  String get id => contractId;

  @override
  TimelineToolMatcher get matcher => const TimelineToolMatcher.anyOf([
    TimelineToolMatcher.contract(contractId),
    TimelineToolMatcher.contract('builtin.exec@2'),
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
    if (item.presentationContract == contractId &&
        item.statusString == 'succeeded' &&
        outputData is ToolDataArtifactPresent &&
        outputData.value is String) {
      // Successful spawn only proves that the process identity was admitted.
      // Its independent activity/terminal facts arrive from the Rust owner.
      final target = rowTarget(context.l10n, item);
      return TimelineToolRowSummary(
        icon: base.icon,
        label: target ?? context.l10n.timelineToolNameExec,
        essentialMeta: context.l10n.promptAccepted,
        keepEssentialMetaExpanded: true,
        active: base.active,
        isIssue: base.isIssue,
        isStopped: base.isStopped,
        cardKey: base.cardKey,
        disclosureKey: base.disclosureKey,
        semanticsLabel: base.semanticsLabel,
      );
    }
    final artifactExitCode = switch (outputData) {
      ToolDataArtifactPresent(value: final Map value) => switch (value) {
        {'code': final int code} => code,
        {'exitCode': final int code} => code,
        _ => null,
      },
      _ => null,
    };
    final exitCode = item.exitCode ?? artifactExitCode;
    if (exitCode == null) return base;
    final exitLabel = context.l10n.timelineToolExitCode(exitCode);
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
      meta: base.meta,
      essentialMeta: exitLabel,
      active: base.active,
      isIssue: base.isIssue || exitCode != 0,
      isStopped: base.isStopped,
      cardKey: base.cardKey,
      disclosureKey: base.disclosureKey,
      semanticsLabel: base.semanticsLabel,
    );
  }

  @override
  List<ToolDetailValue> input(AppLocalizations l10n, String text) {
    final values = commandValues(l10n, text);
    return values.isEmpty
        ? toolField(
            l10n,
            toolArguments(l10n, text),
            'command',
            l10n.timelineToolDetailProgram,
            code: true,
            required: true,
          )
        : values;
  }

  List<ToolDetailValue> commandValues(AppLocalizations l10n, String text) {
    final arguments = decodeJsonObject(text);
    final command =
        arguments['command'] ?? jsonObject(arguments['args'])['command'];
    return command is! String || command.trim().isEmpty
        ? const []
        : [ToolDetailText(l10n.timelineToolDetailProgram, command, code: true)];
  }

  @override
  List<ToolDetailValue> output(AppLocalizations l10n, Object? result) {
    final projected = toolExecutionResult(l10n, result);
    final diagnosticTitles = toolDiagnosticFields(l10n).values.toSet();
    final seen = projected
        .whereType<ToolDetailText>()
        .where((value) => value.code)
        .map((value) => value.text.trim())
        .toSet();
    return [
      for (final value in projected)
        if (value is! ToolDetailText ||
            (!diagnosticTitles.contains(value.title) ||
                seen.add(value.text.trim())))
          value,
      if (result is Map<String, dynamic>) ...[
        for (final stream in ['stdout', 'stderr'])
          if (result['${stream}Truncated'] == true ||
              result['${stream}WasTruncated'] == true)
            ToolDetailText(
              stream == 'stdout'
                  ? l10n.timelineToolDetailStdout
                  : l10n.timelineToolDetailStderr,
              l10n.timelineLspPreviewTruncated(
                result['${stream}OmittedBytes']?.toString() ?? '?',
              ),
            ),
        for (final key in ['captureStatus', 'archiveStatus'])
          if (result[key] case final String state
              when state != 'complete' && state != 'retained')
            ToolDetailText(l10n.timelineToolDetailStatus, state),
      ],
    ];
  }

  @override
  Widget? buildInlineBody(
    TimelineToolItemContext context, {
    ToolAcceptanceProjection? acceptance,
  }) {
    final values = [
      if (context.item.argumentsReference == null)
        ...decodeInput(context.l10n, context.item.arguments),
      if (readsOutput(
        context.item.statusString,
        toolData: context.controller.toolData,
      ))
        ..._textOutput(context.l10n, context.item.output),
    ];
    return values.isEmpty ? null : TerminalDetailBody(values: values);
  }

  List<ToolDetailValue> _textOutput(AppLocalizations l10n, String text) =>
      text.isEmpty
      ? const []
      : [ToolDetailText(l10n.timelineToolDetailResult, text, code: true)];

  @override
  bool showsOutputWindow(TimelineToolItemContext context) => readsOutput(
    context.item.statusString,
    toolData: context.controller.toolData,
  );

  @override
  Widget buildWindowBody(
    TimelineToolItemContext context,
    String windowText, {
    required bool isInput,
    ToolAcceptanceProjection? acceptance,
  }) => TerminalDetailBody(
    values: isInput
        ? decodeInput(context.l10n, windowText)
        : _textOutput(context.l10n, windowText),
  );

  @override
  List<Widget> buildExpandedChildren(
    TimelineToolItemContext context,
    TimelineToolExpandedSlots slots,
  ) {
    final item = context.item;
    final data = context.controller.toolData;
    final values = decodeOutputData(context.l10n, item.output, data);
    final texts = values
        .whereType<ToolDetailText>()
        .map((v) => v.text.trim())
        .toSet();
    final children = <Widget>[
      if (item.error case final error?
          when error.trim().isNotEmpty &&
              !texts.contains(error.trim()) &&
              !(readsOutput(item.statusString, toolData: data) &&
                  item.output == error))
        Text(
          error,
          style: TextStyle(
            color: Theme.of(context.buildContext).colorScheme.error,
          ),
        ),
      if (item.timedOut &&
          !texts.contains(context.l10n.timelineToolStatusTimedOut))
        Text(context.l10n.timelineToolTimedOut),
      ?buildInlineBody(context),
      if (values.isNotEmpty) TerminalDetailBody(values: values),
      if (item.exitCode case final exitCode?
          when !values.whereType<ToolDetailText>().any(
            (value) => value.title == context.l10n.timelineToolDetailExitCode,
          ))
        Text(context.l10n.timelineToolExitCode(exitCode)),
      ...?slots.declaredContents,
      if (data is ToolDataArtifactPending)
        Text(context.l10n.timelineToolReadReading),
      if (context.additionalContentBuilder case final builder?)
        Builder(builder: builder),
    ];
    return [
      TimelineBodyReadQualification(
        value: context.controller.callbackEpoch,
        child: TimelineToolDetailPanel(children: children),
      ),
    ];
  }
}

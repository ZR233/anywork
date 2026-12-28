import 'package:material_ui/material_ui.dart';

import '../../../../../../l10n/app_localizations.dart';
import '../../../../../../shared/typed_json.dart';
import '../../../../../../shared/markdown/studio_markdown_code_block.dart';
import '../../../state/tool_presentation.dart';
import '../../../widgets/timeline_activity_row.dart';
import '../../support/structured_tool_adapter.dart';
import '../../support/terminal_detail_body.dart';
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
  bool get prioritizesError => true;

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
    final arguments = decodeJsonObject(item.displayArguments ?? item.arguments);
    final nested = jsonObject(arguments['args']);
    final purpose =
        toolFirstLine(jsonStringValue(item.payload['purpose'])) ??
        toolFirstLine(jsonStringValue(arguments['purpose'])) ??
        toolFirstLine(jsonStringValue(nested['purpose']));
    if (purpose != null) return purpose;
    final direct =
        toolFirstLine(jsonStringValue(item.payload['command'])) ??
        super.rowTarget(l10n, item);
    if (direct != null) return direct;
    return toolFirstLine(jsonStringValue(nested['command'])) ??
        toolFirstLine(jsonStringValue(arguments['code']));
  }

  @override
  TimelineToolRowSummary buildRowSummary(TimelineToolItemContext context) {
    final base = super.buildRowSummary(context);
    final item = context.item;
    final exitCode = item.exitCode;
    if (exitCode == null || exitCode == 0) return base;
    final exitLabel = context.l10n.timelineToolExitCode(exitCode);
    return TimelineToolRowSummary(
      icon: base.icon,
      label: base.label,
      meta: base.meta,
      essentialMeta: [exitLabel, ?base.essentialMeta].join(' · '),
      keepEssentialMetaExpanded: true,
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
    final arguments = toolArguments(l10n, text);
    return toolField(
      l10n,
      arguments.containsKey('command')
          ? arguments
          : jsonObject(arguments['args']),
      'command',
      l10n.timelineToolDetailProgram,
      code: true,
      required: true,
    );
  }

  List<ToolDetailValue> commandValues(AppLocalizations l10n, String text) {
    final arguments = decodeJsonObject(text);
    final command =
        arguments['command'] ?? jsonObject(arguments['args'])['command'];
    final cwd = arguments['cwd'] ?? jsonObject(arguments['args'])['cwd'];
    return [
      if (command is String && command.trim().isNotEmpty)
        ToolDetailText(l10n.timelineToolDetailProgram, command, code: true),
      if (cwd is String && cwd.trim().isNotEmpty)
        ToolDetailText(l10n.mcpCwd, cwd),
    ];
  }

  @override
  Widget? buildInlineBody(
    TimelineToolItemContext context, {
    ToolAcceptanceProjection? acceptance,
  }) {
    final item = context.item;
    final l10n = context.l10n;
    final values = <ToolDetailValue>[
      if (item.payload['command'] case final String command
          when item.resource('command') == null)
        ToolDetailText(l10n.timelineToolDetailProgram, command, code: true)
      else if (item.resource('command') == null && item.arguments.isNotEmpty)
        ...decodeInput(l10n, item.arguments),
      if (item.payload['signal'] case final Object signal)
        ToolDetailText('Signal', '$signal'),
      if (item.payload['durationMs'] case final int elapsed)
        ToolDetailText(
          l10n.timelineToolDetailStatus,
          l10n.timelineToolElapsedDuration('$elapsed ms'),
        ),
      for (final field in ['captureStatus', 'archiveStatus'])
        if (item.payload[field] case final String status
            when status != 'complete' && status != 'retained')
          ToolDetailText(l10n.timelineToolDetailStatus, status),
    ];
    return values.isEmpty ? null : TerminalDetailBody(values: values);
  }

  @override
  bool handlesResourcePath(String path) =>
      const {'/command', '/result', '/stdoutRef', '/stderrRef'}.contains(path);

  @override
  List<Widget> buildResourceBodies(TimelineToolItemContext context) {
    final item = context.item;
    final l10n = context.l10n;
    final output = item.output;
    final preview =
        item.livePreview ?? (output.trim() == item.error?.trim() ? '' : output);
    return [
      if (item.resource('command') case final command?)
        context.resourceView(
          'command',
          l10n.timelineToolDetailProgram,
          resource: command,
          disclosed: true,
          showCopy: false,
          bodyBuilder: (text) => text.isEmpty
              ? const SizedBox.shrink()
              : StudioMarkdownCodeBlock(code: text, showCopy: false),
          pageBodyBuilder: (page) => StudioMarkdownCodeBlock(
            code: page.text,
            showCopy: page.start == 0 && page.eof,
          ),
        ),
      if (preview.isNotEmpty || item.resource('result') != null)
        context.resourceView(
          'tool.result',
          l10n.timelineToolDetailResult,
          text: preview,
          resource: item.resource('result'),
          disclosed: true,
        ),
      if (item.resource('stdoutRef') case final ref? when ref.bytes > 0)
        context.resourceView(
          'stdoutRef',
          l10n.timelineToolDetailStdout,
          resource: ref,
        ),
      if (item.resource('stderrRef') case final ref? when ref.bytes > 0)
        context.resourceView(
          'stderrRef',
          l10n.timelineToolDetailStderr,
          resource: ref,
        ),
    ];
  }
}

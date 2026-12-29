import 'package:anywork_client/models.dart';
import 'package:material_ui/material_ui.dart';

import '../../../../../../l10n/app_localizations.dart';
import '../../../../../../shared/markdown/studio_markdown_code_block.dart';
import '../../../state/tool_data_value.dart';
import '../../../state/tool_presentation.dart';
import '../../../widgets/timeline_activity_row.dart';
import '../../support/run_code_detail_body.dart';
import '../../support/structured_tool_adapter.dart';
import '../../support/terminal_detail_body.dart';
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
      );

  @override
  bool get prioritizesError => true;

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
      _ => null,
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
    return [ToolDetailText('lua', text, code: true)];
  }

  @override
  List<ToolDetailValue> output(AppLocalizations l10n, Object? result) =>
      runCodeResultValues(l10n, runCodeResult(result));

  @override
  Widget? buildInlineBody(
    TimelineToolItemContext context, {
    ToolAcceptanceProjection? acceptance,
  }) {
    final item = context.item;
    final l10n = context.l10n;
    final code = item.payload['code'];
    final source = code is String ? code : item.arguments;
    final hasSource =
        item.resource('codeRef') == null && source.trim().isNotEmpty;
    final result = switch (context.controller.toolData) {
      ToolDataArtifactPresent(:final value) => runCodeResult(value),
      ToolDataArtifactAbsent()
          when _outputResource(item) == null &&
              item.livePreview?.isNotEmpty != true =>
        (output: item.output, error: null),
      _ => (output: '', error: null),
    };
    final values = runCodeResultValues(
      l10n,
      result,
      displayedError: item.error,
    );
    if (context.forwarded) {
      if (!hasSource && values.isEmpty) return null;
      return Column(
        crossAxisAlignment: CrossAxisAlignment.stretch,
        children: [
          if (hasSource)
            TerminalDetailBody(
              wrap: true,
              values: [ToolDetailText(luaSourceLabel, source, code: true)],
            ),
          if (values.isNotEmpty)
            TimelineActivityDisclosure(
              key: ValueKey('timeline-exec-raw:${item.id}'),
              titleBuilder: (_, expanded) => TimelineActivityRow(
                icon: Icons.data_object,
                label: l10n.timelineToolDetailResult,
                expanded: expanded,
              ),
              children: [TerminalDetailBody(wrap: true, values: values)],
            ),
        ],
      );
    }
    return hasSource || values.isNotEmpty
        ? TerminalDetailBody(
            wrap: true,
            values: [
              ...values.where((value) => value is ToolDetailText && value.code),
              if (hasSource) ToolDetailText(luaSourceLabel, source, code: true),
              ...values.where(
                (value) => value is ToolDetailText && !value.code,
              ),
            ],
          )
        : null;
  }

  @override
  Widget? buildToolDataBody(
    TimelineToolItemContext context, {
    ToolAcceptanceProjection? acceptance,
  }) => switch (context.controller.toolData) {
    ToolDataArtifactInvalid() => super.buildToolDataBody(
      context,
      acceptance: acceptance,
    ),
    _ => null,
  };

  static ResourceContentRef? _outputResource(TimelineToolPresentation item) =>
      item.resource('outputRef') ?? item.resource('result');

  @override
  bool handlesResourcePath(String path) =>
      const {'/codeRef', '/outputRef', '/error', '/result'}.contains(path);

  @override
  List<Widget> buildResourceBodies(TimelineToolItemContext context) {
    final item = context.item;
    final l10n = context.l10n;
    final value = item.payload['language'];
    final language = value is String && value.trim().isNotEmpty ? value : 'lua';
    final output = _outputResource(item);
    return [
      if (item.resource('error') case final error?)
        context.resourceView(
          'error',
          l10n.timelineToolDetailError,
          resource: error,
          showCopy: false,
          bodyBuilder: (text) =>
              _diagnostic(l10n.timelineToolDetailError, text),
        ),
      if (item.resource('codeRef') case final source?)
        context.resourceView(
          'codeRef',
          language,
          resource: source,
          disclosed: true,
          showCopy: false,
          bodyBuilder: (text) => text.isEmpty
              ? const SizedBox.shrink()
              : StudioMarkdownCodeBlock(
                  code: text,
                  language: language,
                  showCopy: false,
                ),
          pageBodyBuilder: (page) => StudioMarkdownCodeBlock(
            code: page.text,
            language: language,
            showCopy: page.start == 0 && page.eof,
          ),
        ),
      if (output != null ||
          (context.controller.toolData is ToolDataArtifactAbsent &&
              item.livePreview?.isNotEmpty == true))
        context.resourceView(
          'outputRef',
          l10n.timelineToolDetailResult,
          text: item.livePreview,
          resource: output,
          disclosed: !context.forwarded,
          showCopy: false,
          bodyBuilder: (text) => text.isEmpty
              ? const SizedBox.shrink()
              : TerminalResultText(
                  text: text,
                  bounded: false,
                  copy: output == null,
                ),
          pageBodyBuilder: (page) => page.text.isEmpty
              ? const SizedBox.shrink()
              : TerminalResultText(
                  text: page.text,
                  bounded: false,
                  copy: page.start == 0 && page.eof,
                ),
        ),
    ];
  }

  static Widget _diagnostic(String title, String text) => TerminalDetailBody(
    copyResult: false,
    values: [if (text.isNotEmpty) ToolDetailText(title, text, code: true)],
    wrap: true,
  );
}

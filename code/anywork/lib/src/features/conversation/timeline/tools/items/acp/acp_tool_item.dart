import 'dart:convert';

import 'package:material_ui/material_ui.dart';

import '../../../../../../app/theme/studio_tokens.dart';
import '../../../../../../l10n/app_localizations.dart';
import '../../../../../../shared/studio_chrome.dart';
import '../../../state/patch_presentation.dart';
import '../../../state/tool_presentation.dart';
import '../../../widgets/timeline_activity_row.dart';
import '../../../widgets/timeline_patch_diff_view.dart';
import '../../../widgets/timeline_copy_path_button.dart';
import '../../support/structured_tool_adapter.dart';
import '../../support/terminal_detail_body.dart';
import '../../support/tool_detail_values.dart';
import '../../tool_item_adapter.dart';
import '../command/exec_tool_item.dart';
import '../command/run_code_tool_item.dart';
import 'acp_tool_details_scope.dart';

/// Mapping from ACP protocol `ToolKind` strings to uniform icons and
/// localized category labels.
IconData acpToolKindIcon(String? kind) => switch (kind) {
  'read' => Icons.article_outlined,
  'edit' => Icons.edit_note_rounded,
  'delete' => Icons.delete_outline_rounded,
  'move' => Icons.drive_file_move_outline,
  'search' => Icons.travel_explore_rounded,
  'execute' => Icons.terminal_rounded,
  'think' => Icons.psychology_outlined,
  'fetch' => Icons.public_rounded,
  'switchMode' => Icons.swap_horiz_rounded,
  _ => Icons.handyman_outlined,
};

String? acpToolKindLocalizedLabel(AppLocalizations l10n, String? kind) =>
    switch (kind) {
      'read' => l10n.acpToolKindRead,
      'edit' => l10n.acpToolKindEdit,
      'delete' => l10n.acpToolKindDelete,
      'move' => l10n.acpToolKindMove,
      'search' => l10n.acpToolKindSearch,
      'execute' => l10n.acpToolKindExecute,
      'think' => l10n.acpToolKindThink,
      'fetch' => l10n.acpToolKindFetch,
      'switchMode' => l10n.acpToolKindSwitchMode,
      'other' => l10n.acpToolKindOther,
      _ => null,
    };

/// Adapter for ACP protocol peer-reported tool calls (`acp.tool` / `acp.tool.*`).
///
/// Intentionally does NOT extend [StructuredTimelineToolAdapter]: ACP `rawInput`
/// and `rawOutput` are peer reports that may omit output, carry plain text,
/// or wrap structured fields without Native's strict JSON schema guarantees.
class AcpToolItem extends TimelineToolItemAdapter {
  const AcpToolItem({this.hostStyleLookup});

  /// Styling lookup supplied by the owning presentation registry. It cannot
  /// replace this adapter or opt peer results into Native acceptance rules.
  final TimelineToolItemAdapter? Function(String toolName)? hostStyleLookup;

  static const String contractPrefix = 'acp.tool';

  @override
  String get id => contractPrefix;

  @override
  TimelineToolMatcher get matcher =>
      const TimelineToolMatcher.contractPrefix(contractPrefix);

  @override
  TimelineToolBodyPolicy get bodyPolicy => const TimelineToolBodyPolicy(
    requiresJsonObjectArguments: false,
    readsStructuredOutput: false,
  );

  String? _resolveKind(
    AcpToolDetailsScope? scope,
    TimelineToolPresentation item,
  ) {
    final fromScope = scope?.kind?.trim();
    if (fromScope != null && fromScope.isNotEmpty) return fromScope;
    final contract = item.presentationContract;
    if (contract.startsWith('$contractPrefix.')) {
      final suffix = contract.substring(contractPrefix.length + 1).trim();
      if (suffix.isNotEmpty) return suffix;
    }
    return null;
  }

  TimelineToolItemAdapter? _hostStyle(TimelineToolPresentation item) {
    final name = item.acpHostToolName;
    return name == null
        ? null
        : hostStyleLookup?.call(name.substring('anywork_'.length));
  }

  bool _isExecution(String? kind, TimelineToolItemAdapter? host) =>
      kind == 'execute' || host is ExecToolItem || host is RunCodeToolItem;

  @override
  String displayName(AppLocalizations l10n, TimelineToolPresentation item) {
    final style = _hostStyle(item);
    if (style != null) return style.displayName(l10n, item);
    final trimmed = item.name.trim();
    if (trimmed.isNotEmpty) return trimmed;
    final kind = _resolveKind(null, item);
    return acpToolKindLocalizedLabel(l10n, kind) ?? l10n.acpToolKindOther;
  }

  @override
  TimelineToolRowSummary buildRowSummary(TimelineToolItemContext context) {
    final l10n = context.l10n;
    final item = context.item;
    final scope = AcpToolDetailsScope.maybeOf(context.buildContext);
    final kind = _resolveKind(scope, item);
    final kindLabel = acpToolKindLocalizedLabel(l10n, kind);
    final style = _hostStyle(item);
    final label = item.acpProgram != null
        ? l10n.timelineToolNameRunCode
        : item.name.trim().isNotEmpty
        ? displayName(l10n, item)
        : (kindLabel ?? l10n.acpToolKindOther);

    final active =
        item.statusString == 'running' ||
        item.statusString == 'pending' ||
        item.statusString == 'inProgress';
    final isIssue = item.statusString == 'failed';

    final execution = item.acpProgram != null || _isExecution(kind, style);
    final state = execution
        ? switch (item.statusString) {
            'pending' => l10n.timelineToolStateQueued,
            'running' || 'inProgress' => l10n.timelineToolStateRunning,
            'succeeded' when item.acpProgram?.ownerObservation == false =>
              l10n.promptAccepted,
            'succeeded' => l10n.timelineToolStateCompleted,
            'failed' => l10n.toolStatusFailed,
            _ => null,
          }
        : null;
    final String? meta;
    if (execution) {
      meta = state;
    } else if (isIssue) {
      meta = kindLabel == null
          ? l10n.toolStatusFailed
          : '$kindLabel · ${l10n.toolStatusFailed}';
    } else {
      meta = kindLabel;
    }

    final cardKey =
        scope?.cardKey ??
        (item.toolCallId.trim().isNotEmpty
            ? ValueKey('acp-tool-${item.toolCallId}')
            : null);

    return TimelineToolRowSummary(
      icon: _rowIcon(context, style, kind),
      label: label,
      meta: execution ? null : meta,
      essentialMeta: execution ? state : null,
      keepEssentialMetaExpanded: execution,
      active: active,
      isIssue: isIssue,
      cardKey: cardKey,
      disclosureKey: ValueKey('timeline-tool-details:${item.id}'),
    );
  }

  TimelineToolIcon _rowIcon(
    TimelineToolItemContext context,
    TimelineToolItemAdapter? style,
    String? kind,
  ) {
    final shared = style is StructuredTimelineToolAdapter
        ? style.buildIcon(context)
        : null;
    // ACP owns status semantics, including preserving the category icon on
    // failure. Borrow only the specialized glyph, never its Native body policy.
    if (shared is TimelineToolIconWidget) return shared;
    return TimelineToolIcon.data(
      shared is TimelineToolIconData ? shared.icon : acpToolKindIcon(kind),
      activeIndicatorStyle: TimelineActivityIndicatorStyle.circularProgress,
      preserveWhenIssue: true,
    );
  }

  @override
  List<Widget> buildExpandedChildren(
    TimelineToolItemContext context,
    TimelineToolExpandedSlots slots,
  ) => slots.standardPanel == null ? const [] : [slots.standardPanel!];

  @override
  Widget? buildInlineBody(
    TimelineToolItemContext context, {
    ToolAcceptanceProjection? acceptance,
  }) {
    final buildContext = context.buildContext;
    final l10n = context.l10n;
    final item = context.item;
    final scope = AcpToolDetailsScope.maybeOf(buildContext);
    final locations = scope?.locations ?? const <String>[];
    final terminals = scope?.terminals ?? const <String>[];
    final diffs = scope?.diffs ?? const <TimelinePatchDocument>[];
    final contentBlocks =
        scope?.contentBlocksBuilder?.call(buildContext) ?? const <Widget>[];
    final hasArguments = item.arguments.trim().isNotEmpty;
    final hasOutput = item.output.trim().isNotEmpty;
    final host = _hostStyle(item);
    final execution =
        item.acpProgram != null ||
        _isExecution(_resolveKind(scope, item), host);
    final programSource = item.acpProgram?.source;
    // The owner publishes at most 4096 UTF-8 bytes without a completeness bit.
    // A four-byte character can leave the last three bytes of that cap unused.
    final mayBeClipped =
        item.acpProgram?.ownerObservation == true &&
        programSource != null &&
        utf8.encode(programSource).length >= 4093;
    final arguments = switch (host) {
      _ when programSource != null && programSource.trim().isNotEmpty => [
        ToolDetailText(luaSourceLabel, programSource, code: true),
      ],
      ExecToolItem() when hasArguments => host.commandValues(
        l10n,
        item.arguments,
      ),
      _ => const <ToolDetailValue>[],
    };
    final result = item.acpResult;
    final resultText = result?.text ?? item.output;
    final outputMayBeClipped =
        item.acpProgram?.ownerObservation == true &&
        utf8.encode(item.output).length >= 4093;
    final executionValues = <ToolDetailValue>[
      if (result?.isError == true)
        ToolDetailText(l10n.timelineToolDetailError, resultText, code: true),
      if (arguments.isNotEmpty)
        ...arguments
      else if (hasArguments)
        ToolDetailText(l10n.timelineToolArguments, item.arguments, code: true),
      if (resultText.isNotEmpty &&
          result?.isError != true &&
          result?.fields.isNotEmpty != true)
        ToolDetailText(l10n.timelineToolDetailResult, resultText),
    ];

    if (locations.isEmpty &&
        terminals.isEmpty &&
        diffs.isEmpty &&
        contentBlocks.isEmpty &&
        arguments.isEmpty &&
        !hasArguments &&
        !hasOutput &&
        executionValues.isEmpty) {
      return null;
    }

    final metaStyle = buildContext.text.bodySmall?.copyWith(
      color: buildContext.colors.onSurfaceVariant,
      fontFamily: studioCodeFontFamily,
    );
    final nestedCardColor = buildContext.colors.surfaceContainerLowest;
    final nestedBorder = Border.all(color: buildContext.colors.outlineVariant);

    return Column(
      crossAxisAlignment: CrossAxisAlignment.stretch,
      mainAxisSize: MainAxisSize.min,
      spacing: 8,
      children: [
        if (execution && (executionValues.isNotEmpty || result != null))
          TerminalDetailBody(
            values: executionValues,
            wrap: item.acpProgram != null,
            copySource: !mayBeClipped,
            copyResult: !outputMayBeClipped,
            resultFields: [
              if (result != null)
                for (final MapEntry(:key, :value) in result.fields.entries)
                  ToolDetailText(key, value),
            ],
            rawResult: result == null ? null : item.output,
          ),
        if (locations.isNotEmpty || terminals.isNotEmpty)
          Column(
            crossAxisAlignment: CrossAxisAlignment.stretch,
            mainAxisSize: MainAxisSize.min,
            children: [
              for (final location in locations)
                _AcpToolMetaRow(
                  icon: Icons.place_outlined,
                  text: location,
                  style: metaStyle,
                  copyText: location,
                ),
              for (final terminal in terminals)
                _AcpToolMetaRow(
                  icon: Icons.terminal_rounded,
                  text: l10n.acpToolTerminalPrefix(terminal),
                  style: metaStyle,
                ),
            ],
          ),
        for (final diff in diffs)
          TimelinePatchDiffView(
            document: diff,
            softWrap: true,
            margin: EdgeInsets.zero,
            backgroundColor: nestedCardColor,
            border: nestedBorder,
          ),
        ...contentBlocks,
        if (!execution && hasArguments)
          StudioCodeBlock(
            text: item.arguments,
            language: l10n.timelineToolArguments,
            horizontalScroll: false,
            backgroundColor: nestedCardColor,
          ),
        if (!execution && hasOutput)
          StudioCodeBlock(
            text: item.output,
            language: l10n.timelineToolOutput,
            horizontalScroll: false,
            backgroundColor: nestedCardColor,
          ),
      ],
    );
  }
}

class _AcpToolMetaRow extends StatelessWidget {
  const _AcpToolMetaRow({
    required this.icon,
    required this.text,
    this.style,
    this.copyText,
  });

  final IconData icon;
  final String text;
  final TextStyle? style;
  final String? copyText;

  @override
  Widget build(BuildContext context) {
    final copyValue = copyText;
    return Padding(
      padding: const EdgeInsets.only(bottom: 2),
      child: Row(
        crossAxisAlignment: CrossAxisAlignment.start,
        children: [
          Padding(
            padding: const EdgeInsets.only(top: 3),
            child: Icon(icon, size: 13, color: context.colors.onSurfaceVariant),
          ),
          const SizedBox(width: 6),
          Expanded(child: Text(text, style: style, softWrap: true)),
          if (copyValue != null && copyValue.trim().isNotEmpty)
            TimelineCopyPathButton(path: copyValue, padding: 2),
        ],
      ),
    );
  }
}

import 'dart:convert';

import 'package:material_ui/material_ui.dart';

import '../../../../../../app/theme/studio_tokens.dart';
import '../../../../../../l10n/app_localizations.dart';
import '../../../../../../shared/studio_chrome.dart';
import '../../../../../../shared/typed_json.dart';
import '../../../state/patch_presentation.dart';
import '../../../state/tool_presentation.dart';
import '../../../widgets/timeline_activity_row.dart';
import '../../../widgets/timeline_expandable_item.dart';
import '../../../widgets/timeline_patch_diff_view.dart';
import '../../support/structured_tool_adapter.dart';
import '../../support/terminal_detail_body.dart';
import '../../support/tool_detail_values.dart';
import '../../support/tool_status_labels.dart';
import '../../tool_item_adapter.dart';
import '../command/exec_tool_item.dart';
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

enum AcpToolCategory { read, edit, command, program, task, wait, search, other }

typedef AcpToolDisplay = ({
  AcpToolCategory category,
  String Function() label,
  IconData Function(BuildContext) icon,
  bool active,
  bool failed,
  int additions,
  int deletions,
});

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

  String? _kind(TimelineToolPresentation item) {
    final contract = item.presentationContract;
    return contract.startsWith('$contractPrefix.')
        ? contract.substring(contractPrefix.length + 1)
        : null;
  }

  // A known title borrows only a label and a glyph, never a category or logic
  // for interpreting raw input/output. An unknown title remains peer text.
  String? _titleAlias(TimelineToolPresentation item) =>
      switch (item.acpTitleToolName) {
        'anywork_run_code' ||
        'anywork_task' ||
        'anywork_wait' ||
        'anywork_api' ||
        'anywork_exec' ||
        'anywork_exec_command' ||
        'anywork_show_files' => item.acpTitleToolName,
        _ => null,
      };

  TimelineToolItemAdapter? _hostStyle(TimelineToolPresentation item) {
    final name = item.acpHostToolName ?? _titleAlias(item);
    return name == null
        ? null
        : hostStyleLookup?.call(name.substring('anywork_'.length));
  }

  AcpToolCategory _category(TimelineToolPresentation item) {
    if (_titleAlias(item) != null) return AcpToolCategory.other;
    if (item.acpProgram != null) return AcpToolCategory.program;
    final host = item.acpHostToolName;
    return switch (host) {
      'anywork_exec' || 'anywork_exec_command' => AcpToolCategory.command,
      'anywork_run_code' => AcpToolCategory.program,
      'anywork_task' => AcpToolCategory.task,
      'anywork_wait' || 'anywork_wait_agent' => AcpToolCategory.wait,
      'anywork_api' => AcpToolCategory.other,
      _ => switch (_kind(item)) {
        'read' => AcpToolCategory.read,
        'edit' || 'delete' || 'move' => AcpToolCategory.edit,
        'execute' when host == null => AcpToolCategory.command,
        'search' || 'fetch' => AcpToolCategory.search,
        _ => AcpToolCategory.other,
      },
    };
  }

  String? _namedControl(AppLocalizations l10n, String? name) => switch (name) {
    'anywork_api' => l10n.acpToolDiscoverTools,
    'anywork_task' => l10n.acpToolManageTasks,
    _ => null,
  };

  AcpToolDisplay describe(
    AppLocalizations l10n,
    TimelineToolPresentation item,
    List<TimelinePatchDocument> diffs,
  ) {
    final category = _category(item);
    var additions = 0;
    var deletions = 0;
    for (final doc in diffs) {
      for (final file in doc.files) {
        additions += file.additions;
        deletions += file.deletions;
      }
    }
    return (
      category: category,
      label: () => _displayName(l10n, item, category),
      icon: (context) => _displayIcon(context, l10n, item),
      active: acpToolIsActive(item),
      failed: item.statusString == 'failed',
      additions: additions,
      deletions: deletions,
    );
  }

  IconData _displayIcon(
    BuildContext context,
    AppLocalizations l10n,
    TimelineToolPresentation item,
  ) {
    final name = item.acpHostToolName ?? _titleAlias(item);
    if (item.acpProgram != null) return Icons.code;
    if (name == 'anywork_api') return Icons.manage_search;
    if (name == 'anywork_task') return Icons.task_alt;
    final style = _hostStyle(item);
    if (style is StructuredTimelineToolAdapter) {
      // Borrow just the registered icon glyph; the ACP row owns motion.
      final controller = TimelineToolItemController(item);
      try {
        return switch (style.buildIcon(
          TimelineToolItemContext(
            buildContext: context,
            l10n: l10n,
            item: item,
            controller: controller,
          ),
        )) {
          TimelineToolIconData(:final icon) => icon,
          TimelineToolIconWidget(:final fallbackIcon) => fallbackIcon,
        };
      } finally {
        controller.dispose();
      }
    }
    return acpToolKindIcon(_titleAlias(item) == null ? _kind(item) : null);
  }

  @override
  String displayName(AppLocalizations l10n, TimelineToolPresentation item) =>
      _displayName(l10n, item, _category(item));

  String _displayName(
    AppLocalizations l10n,
    TimelineToolPresentation item,
    AcpToolCategory category,
  ) {
    final titleAlias = _titleAlias(item);
    final style = _hostStyle(item);
    if (titleAlias != null) {
      return _namedControl(l10n, titleAlias) ??
          style?.displayName(l10n, item) ??
          item.name;
    }
    if (item.acpProgram != null) return l10n.timelineToolNameRunCode;
    final control = _namedControl(l10n, item.acpHostToolName);
    if (control != null) return control;
    final displayArguments = item.displayArguments ?? item.arguments;
    final input = item.payload['acpInputIsObject'] == true
        ? decodeJsonObject(displayArguments)
        : <String, dynamic>{};
    final args = jsonObject(input['args']);
    String? field(String key) =>
        toolFirstLine(jsonStringValue(input[key])) ??
        toolFirstLine(jsonStringValue(args[key]));
    final kind = _kind(item);
    final isCommand = category == AcpToolCategory.command;
    if (isCommand) {
      final purpose = field('purpose');
      if (purpose != null) return purpose;
    }
    if (style is StructuredTimelineToolAdapter && input.isNotEmpty) {
      final target = style.rowTarget(l10n, item);
      if (target != null) return target;
    }
    final keys = switch (kind) {
      'read' || 'edit' || 'delete' || 'move' => const ['path', 'filePath'],
      'search' => const ['query', 'pattern', 'symbol'],
      'fetch' => const ['url'],
      _ when isCommand => const ['command'],
      _ => const <String>[],
    };
    for (final key in keys) {
      final target = field(key);
      if (target != null) {
        return const {'read', 'edit', 'delete', 'move'}.contains(kind)
            ? toolPathBasename(target) ?? target
            : target;
      }
    }
    if (const {'read', 'edit', 'delete', 'move'}.contains(kind)) {
      final locations = item.payload['acpLocations'];
      if (locations is List) {
        final target = toolFileTargetSummary(locations.whereType<String>());
        if (target != null) return target;
      }
    }
    if (style != null) return style.displayName(l10n, item);
    final title = toolFirstLine(jsonStringValue(item.payload['acpTitle']));
    if (title != null) return title;
    final trimmed = item.name.trim();
    if (trimmed.isNotEmpty) return trimmed;
    return acpToolKindLocalizedLabel(l10n, kind) ?? l10n.acpToolKindOther;
  }

  @override
  TimelineToolRowSummary buildRowSummary(TimelineToolItemContext context) {
    final l10n = context.l10n;
    final item = context.item;
    final scope = AcpToolDetailsScope.maybeOf(context.buildContext);
    final display = describe(l10n, item, scope?.diffs ?? const []);
    final state = switch (item.statusString) {
      'failed' => null, // Failure is the tinted category glyph and a11y state.
      'pending' => l10n.timelineToolStateQueued,
      'running' || 'inProgress' when display.category == AcpToolCategory.wait =>
        l10n.timelineToolStateWaiting,
      'running' || 'inProgress' => l10n.timelineToolStateRunning,
      'succeeded' when item.acpProgram?.ownerObservation == false =>
        l10n.promptAccepted,
      _ => toolRowState(l10n, item),
    };
    final hasDiffStats = display.additions > 0 || display.deletions > 0;
    final trailingSemantics = [
      if (display.failed) l10n.timelineToolStateFailed,
      if (hasDiffStats)
        l10n.timelineDiffStatLabel(display.additions, display.deletions),
    ];

    return TimelineToolRowSummary(
      icon: TimelineToolIcon.data(
        display.icon(context.buildContext),
        activeIndicatorStyle: TimelineActivityIndicatorStyle.circularProgress,
        preserveWhenIssue: true,
      ),
      label: display.label(),
      essentialMeta: state,
      keepEssentialMetaExpanded: state != null,
      trailing: hasDiffStats
          ? TimelineDiffStatBadge(
              additions: display.additions,
              deletions: display.deletions,
            )
          : null,
      trailingSemantics: trailingSemantics.isEmpty
          ? null
          : trailingSemantics.join(' · '),
      active: display.active,
      isIssue: display.failed,
      cardKey:
          scope?.cardKey ??
          (item.toolCallId.trim().isEmpty
              ? null
              : ValueKey('acp-tool-${item.toolCallId}')),
      disclosureKey: ValueKey('timeline-tool-details:${item.id}'),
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
    final category = _category(item);
    final execution =
        category == AcpToolCategory.command ||
        category == AcpToolCategory.program;
    final programSource = item.acpProgram?.source;
    // The owner publishes at most 4096 UTF-8 bytes without a completeness bit.
    // A four-byte character can leave the last three bytes of that cap unused.
    final mayBeClipped =
        item.acpProgram?.ownerObservation == true &&
        programSource != null &&
        utf8.encode(programSource).length >= 4093;
    final arguments = switch (category == AcpToolCategory.command
        ? _hostStyle(item)
        : null) {
      _ when programSource != null && programSource.trim().isNotEmpty => [
        ToolDetailText(luaSourceLabel, programSource, code: true),
      ],
      final ExecToolItem host
          when hasArguments &&
              item.displayArguments == null &&
              item.payload['acpInputIsObject'] == true =>
        host.commandValues(l10n, item.arguments),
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
      if (programSource != null &&
          programSource.trim().isNotEmpty &&
          item.displayArguments != null &&
          hasArguments)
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

    final nestedCardColor = buildContext.colors.surfaceContainerLowest;
    final nestedBorder = Border.all(color: buildContext.colors.outlineVariant);
    final hasPrimaryOutput = diffs.isNotEmpty || contentBlocks.isNotEmpty;
    final rawPayloadBlocks = <Widget>[
      if (execution && (executionValues.isNotEmpty || result != null))
        TerminalDetailBody(
          values: executionValues,
          fullInline: true,
          copySource: !mayBeClipped,
          copyResult: !outputMayBeClipped,
          resultFields: [
            if (result != null)
              for (final MapEntry(:key, :value) in result.fields.entries)
                ToolDetailText(key, value),
          ],
          rawResult: result == null ? null : item.output,
        ),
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
    ];

    return Column(
      crossAxisAlignment: CrossAxisAlignment.stretch,
      mainAxisSize: MainAxisSize.min,
      spacing: 8,
      children: [
        if (locations.isNotEmpty || terminals.isNotEmpty)
          Wrap(
            spacing: 6,
            runSpacing: 6,
            children: [
              for (final location in locations)
                _AcpToolMetaChip(
                  icon: Icons.place_outlined,
                  text: location,
                  copyText: location,
                ),
              for (final terminal in terminals)
                _AcpToolMetaChip(
                  icon: Icons.terminal_rounded,
                  text: l10n.acpToolTerminalPrefix(terminal),
                  copyText: terminal,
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
        if (rawPayloadBlocks.isNotEmpty && hasPrimaryOutput)
          TimelineExpandableItem(
            disclosureKey: ValueKey('acp-tool-raw-payload:${item.id}'),
            titleBuilder: (_, expanded) => TimelineActivityRow(
              icon: Icons.data_object_outlined,
              label: l10n.acpToolRawPayloadToggle,
              expanded: expanded,
            ),
            detailChildren: rawPayloadBlocks,
          )
        else
          ...rawPayloadBlocks,
      ],
    );
  }
}

class _AcpToolMetaChip extends StatelessWidget {
  const _AcpToolMetaChip({
    required this.icon,
    required this.text,
    this.copyText,
  });

  final IconData icon;
  final String text;
  final String? copyText;

  @override
  Widget build(BuildContext context) {
    final copyValue = copyText;
    return DecoratedBox(
      decoration: BoxDecoration(
        color: context.colors.surfaceContainerLowest,
        borderRadius: BorderRadius.circular(StudioRadii.sm),
        border: Border.all(
          color: context.colors.outlineVariant.withValues(alpha: 0.7),
        ),
      ),
      child: Padding(
        padding: const EdgeInsets.symmetric(horizontal: 8, vertical: 3),
        child: Row(
          mainAxisSize: MainAxisSize.min,
          crossAxisAlignment: CrossAxisAlignment.center,
          children: [
            Icon(icon, size: 13, color: context.colors.onSurfaceVariant),
            const SizedBox(width: 5),
            Flexible(
              child: Text(
                text,
                softWrap: true,
                style: context.text.labelSmall?.copyWith(
                  color: context.colors.onSurfaceVariant,
                  fontFamily: studioCodeFontFamily,
                ),
              ),
            ),
            if (copyValue != null && copyValue.trim().isNotEmpty) ...[
              const SizedBox(width: 4),
              StudioCopyIconButton(
                text: copyValue,
                tooltip: MaterialLocalizations.of(context).copyButtonLabel,
                iconSize: 13,
                padding: const EdgeInsets.all(2),
                constraints: const BoxConstraints(minWidth: 28, minHeight: 28),
              ),
            ],
          ],
        ),
      ),
    );
  }
}

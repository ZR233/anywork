import 'package:material_ui/material_ui.dart';

import '../../../../app/theme/studio_tokens.dart';
import '../../../../l10n/studio_l10n.dart';
import '../../../../shared/studio_chrome.dart';
import '../../timeline/tools/items/acp/acp_tool_item.dart';
import '../../timeline/tools/tool_item_registry.dart';
import '../../timeline/tools/tool_item_adapter.dart';
import '../../timeline/widgets/timeline_activity_row.dart';
import '../../timeline/widgets/timeline_expanded_items.dart';
import '../../timeline/widgets/timeline_patch_diff_view.dart';
import '../../timeline/widgets/timeline_reasoning_view.dart';
import '../../timeline/widgets/timeline_work_group_shell.dart';
import '../../timeline/widgets/work_group_activity_header.dart';
import '../state/acp_timeline_row.dart';
import '../state/acp_view_state.dart';
import 'acp_content_block_view.dart';
import 'acp_work_group_member_view.dart';

class AcpTimelineProcessGroupView extends StatelessWidget {
  const AcpTimelineProcessGroupView({
    super.key,
    required this.row,
    this.initiallyExpanded = false,
    this.initiallyExpandTools = false,
    this.isSafeLink,
    this.onOpenLink,
    this.imageBuilder,
    this.onOpenMarkdownResource,
  });

  final AcpTimelineProcessRow row;
  final bool initiallyExpanded;
  final bool initiallyExpandTools;
  final bool Function(String url)? isSafeLink;
  final ValueChanged<String>? onOpenLink;
  final AcpImageWidgetBuilder? imageBuilder;
  final void Function(String uri, String text)? onOpenMarkdownResource;

  @override
  Widget build(BuildContext context) {
    return Padding(
      padding: const EdgeInsets.only(bottom: 12),
      child: TimelineWorkGroupShell(
        storageKey: PageStorageKey(row.id),
        disclosureKey: ValueKey('acp-process-group-disclosure:${row.id}'),
        initiallyExpanded: initiallyExpanded,
        railInset: row.active ? 15.5 : 9.5,
        railContentInset: row.active ? 25.5 : 17.5,
        headerBuilder: (context, expanded) => _buildHeader(context, expanded),
        bodyBuilder: (context) => TimelineExpandedItems.list(
          children: [
            for (final item in row.items)
              AcpWorkGroupMemberView(
                key: ValueKey(item.id),
                item: item,
                hostEchoes: row.echoesFor(item),
                storageScope: row.id,
                initiallyExpanded:
                    initiallyExpandTools && item is AcpTimelineToolCallItem,
                isSafeLink: isSafeLink,
                onOpenLink: onOpenLink,
                imageBuilder: imageBuilder,
                onOpenMarkdownResource: onOpenMarkdownResource,
              ),
          ],
        ),
      ),
    );
  }

  Widget _buildHeader(BuildContext context, bool expanded) {
    final l10n = context.l10n;
    final tools = {
      for (final tool in row.items.whereType<AcpTimelineToolCallItem>())
        tool: _describe(context, tool),
    };
    final active = row.activeItem;
    if (active != null) {
      final tool = tools[active];
      final text = active is AcpTimelineThoughtItem
          ? timelineMarkdownPlainText(acpThoughtSummary(active))
          : '';
      return WorkGroupActivityHeader(
        icon: tool == null ? Icons.psychology_alt_outlined : tool.icon(context),
        label:
            tool?.label() ??
            (text.isEmpty ? l10n.timelineReasoningActive : text),
        meta: tools.isNotEmpty
            ? l10n.acpProcessGroupRunningToolsMeta(tools.length)
            : row.items.length > 1
            ? l10n.acpProcessGroupRunningActivitiesMeta(row.items.length)
            : null,
        indicatorStyle: switch (tool?.category) {
          TimelineToolCategory.command || TimelineToolCategory.program =>
            TimelineActivityIndicatorStyle.circularProgress,
          _ => TimelineActivityIndicatorStyle.restingCat,
        },
        expandable: true,
        expanded: expanded,
      );
    }

    final summary = <TimelineToolCategory, int>{};
    var failed = 0;
    var additions = 0;
    var deletions = 0;
    for (final tool in tools.values) {
      summary.update(tool.category, (count) => count + 1, ifAbsent: () => 1);
      if (tool.failed) failed++;
      additions += tool.additions;
      deletions += tool.deletions;
    }
    String describe(
      TimelineToolCategory category,
      int count,
    ) => switch (category) {
      TimelineToolCategory.read => l10n.acpProcessGroupPartRead(count),
      TimelineToolCategory.edit => l10n.acpProcessGroupPartEdit(count),
      TimelineToolCategory.command => l10n.acpProcessGroupPartExecute(count),
      TimelineToolCategory.program => l10n.acpProcessGroupPartRunCode(count),
      TimelineToolCategory.task => l10n.acpProcessGroupPartTask(count),
      TimelineToolCategory.wait => l10n.acpProcessGroupPartWait(count),
      TimelineToolCategory.search => l10n.acpProcessGroupPartSearch(count),
      TimelineToolCategory.other => l10n.acpProcessGroupPartOtherTools(count),
    };
    final text = tools.isEmpty
        ? l10n.acpProcessGroupThoughtsOnly(row.items.length)
        : [
            for (final category in TimelineToolCategory.values)
              if (summary[category] case final count?)
                describe(category, count),
          ].join(' · ');
    final hasDiff = additions > 0 || deletions > 0;
    final semantics = [
      if (hasDiff) l10n.timelineDiffStatLabel(additions, deletions),
      if (failed > 0) l10n.acpProcessGroupFailedPill(failed),
    ];

    return TimelineActivityRow(
      icon: tools.isEmpty ? Icons.psychology_alt_outlined : Icons.work_outline,
      label: text,
      trailing: semantics.isEmpty
          ? null
          : Row(
              mainAxisSize: MainAxisSize.min,
              spacing: 6,
              children: [
                if (hasDiff)
                  TimelineDiffStatBadge(
                    additions: additions,
                    deletions: deletions,
                  ),
                if (failed > 0)
                  StudioPill(
                    label: l10n.acpProcessGroupFailedPill(failed),
                    tone: StudioTone.neutral,
                  ),
              ],
            ),
      trailingSemantics: semantics.isEmpty ? null : semantics.join(' · '),
      expanded: expanded,
    );
  }

  AcpToolDisplay _describe(BuildContext context, AcpTimelineToolCallItem item) {
    final tool = item.tool;
    if (item.hostMember == null) {
      return acpToolItem.describe(context.l10n, tool, item.diffs);
    }
    final adapter = timelineToolItemRegistry.resolveForPresentation(tool);
    final controller = adapter.createController(tool);
    try {
      final summary = adapter.buildRowSummary(
        TimelineToolItemContext(
          buildContext: context,
          l10n: context.l10n,
          item: tool,
          controller: controller,
        ),
      );
      return (
        category: toolWorkCategory(adapter),
        label: () => summary.label,
        icon: (_) => switch (summary.icon) {
          TimelineToolIconData(:final icon) => icon,
          TimelineToolIconWidget(:final fallbackIcon) => fallbackIcon,
        },
        active: summary.active,
        failed: summary.isIssue || tool.exitCode != null && tool.exitCode != 0,
        additions: 0,
        deletions: 0,
      );
    } finally {
      controller.dispose();
    }
  }
}

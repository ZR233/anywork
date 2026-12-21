import 'package:material_ui/material_ui.dart';

import '../../../../app/theme/studio_tokens.dart';
import '../../../../l10n/app_localizations.dart';
import '../../../../l10n/studio_l10n.dart';
import '../../../../shared/studio_chrome.dart';
import '../../timeline/tools/items/acp/acp_tool_item.dart';
import '../../timeline/tools/tool_item_registry.dart';
import '../../timeline/widgets/timeline_activity_row.dart';
import '../../timeline/widgets/timeline_expanded_items.dart';
import '../../timeline/widgets/timeline_patch_diff_view.dart';
import '../../timeline/widgets/timeline_reasoning_view.dart';
import '../../timeline/widgets/timeline_work_group_shell.dart';
import '../state/acp_timeline_row.dart';
import '../views/acp_conversation_content_view.dart';
import 'acp_content_block_view.dart';

/// ACP 连续过程区间的共享折叠分组视图，复用普通会话的 [TimelineWorkGroupShell]、
/// [TimelineActivityRow] 与 [TimelineActivityRail]，并按 ACP 原生协议形状与状态呈现标题。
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
    final active = row.active;
    return Padding(
      padding: const EdgeInsets.only(bottom: 12),
      child: TimelineWorkGroupShell(
        storageKey: PageStorageKey<String>(row.id),
        disclosureKey: ValueKey('acp-process-group-disclosure:${row.id}'),
        initiallyExpanded: initiallyExpanded,
        railInset: active ? 15.5 : 9.5,
        railContentInset: active ? 25.5 : 17.5,
        headerBuilder: (context, expanded) =>
            _AcpProcessGroupHeader(row: row, expanded: expanded),
        bodyBuilder: (context) {
          return TimelineExpandedItems.list(
            children: [
              for (final item in row.items)
                AcpTimelineEntryView(
                  key: ValueKey(item.id),
                  item: item,
                  padding: EdgeInsets.zero,
                  workGroupMember: true,
                  initiallyExpanded: initiallyExpandTools,
                  isSafeLink: isSafeLink,
                  onOpenLink: onOpenLink,
                  imageBuilder: imageBuilder,
                  onOpenMarkdownResource: onOpenMarkdownResource,
                ),
            ],
          );
        },
      ),
    );
  }
}

class _AcpProcessGroupHeader extends StatelessWidget {
  const _AcpProcessGroupHeader({required this.row, required this.expanded});

  final AcpTimelineProcessRow row;
  final bool expanded;

  @override
  Widget build(BuildContext context) {
    final l10n = context.l10n;
    if (row.active) {
      return _buildActiveHeader(context, l10n);
    }
    return _buildCompletedHeader(context, l10n);
  }

  Widget _buildActiveHeader(BuildContext context, AppLocalizations l10n) {
    final activeTool = row.activeTool;
    if (activeTool != null) {
      final adapter = timelineToolItemRegistry.resolveForPresentation(
        activeTool.tool,
      );
      final label = adapter.displayName(l10n, activeTool.tool);
      final icon = AcpToolItem.resolveHeaderIcon(
        activeTool.tool,
        kind: activeTool.kindLabel,
      );
      final meta = row.toolCount > 0
          ? l10n.acpProcessGroupRunningToolsMeta(row.toolCount)
          : l10n.acpProcessGroupRunningActivitiesMeta(row.items.length);
      final style = activeTool.kindLabel == 'execute'
          ? TimelineActivityIndicatorStyle.circularProgress
          : TimelineActivityIndicatorStyle.restingCat;
      return TimelineActivityRow(
        icon: icon,
        indicatorStyle: style,
        label: label,
        meta: meta,
        active: true,
        emphasized: true,
        header: true,
        expandable: true,
        expanded: expanded,
      );
    }

    final activeCompaction = row.activeCompaction;
    if (activeCompaction != null) {
      final statusLabel = localizedAcpCompactionStatus(
        l10n,
        activeCompaction.status,
        activeCompaction.rawStatus,
      );
      final label = l10n.acpUpdateCompaction(statusLabel);
      final meta = row.items.length > 1
          ? l10n.acpProcessGroupRunningActivitiesMeta(row.items.length)
          : null;
      return TimelineActivityRow(
        icon: Icons.compress_rounded,
        indicatorStyle: TimelineActivityIndicatorStyle.compactingZip,
        label: label,
        meta: meta,
        active: true,
        header: true,
        expandable: true,
        expanded: expanded,
      );
    }

    final thought = row.activeThought ?? row.latestThought;
    final thoughtText = thought == null
        ? ''
        : AcpTimelineProcessRow.thoughtSummaryText(thought);
    final label = thoughtText.isNotEmpty
        ? thoughtText
        : l10n.timelineReasoningActive;
    final headerTextStyle = context.text.bodySmall!.copyWith(
      color: context.colors.onSurface.withValues(alpha: .92),
      fontSize: TimelineActivityRow.headerFontSize,
      fontWeight: FontWeight.w500,
      height: 1.36,
    );
    final meta = row.items.length <= 1
        ? null
        : row.toolCount > 0
        ? l10n.acpProcessGroupRunningToolsMeta(row.toolCount)
        : l10n.acpProcessGroupRunningActivitiesMeta(row.items.length);

    return TimelineActivityRow(
      icon: Icons.psychology_alt_outlined,
      indicatorStyle: TimelineActivityIndicatorStyle.restingCat,
      label: label,
      labelWidget: thoughtText.isNotEmpty
          ? TimelineReasoningSummary(
              id: '${row.id}:header-thought',
              text: thoughtText,
              style: headerTextStyle,
              strutStyle: TimelineActivityRow.headerStrutStyle,
              inlineCodeBackgroundColor: context.colors.surfaceContainerHigh
                  .withValues(alpha: .75),
            )
          : null,
      meta: meta,
      active: true,
      header: true,
      expandable: true,
      expanded: expanded,
    );
  }

  Widget _buildCompletedHeader(BuildContext context, AppLocalizations l10n) {
    final IconData icon;
    final String summary;
    if (row.hasOnlyThoughts) {
      icon = Icons.psychology_alt_outlined;
      summary = l10n.acpProcessGroupThoughtsOnly(row.thoughtCount);
    } else if (row.toolCount > 0) {
      icon = Icons.work_outline;
      final parts = <String>[
        if (row.readCount > 0) l10n.acpProcessGroupPartRead(row.readCount),
        if (row.editCount > 0) l10n.acpProcessGroupPartEdit(row.editCount),
        if (row.executeCount > 0)
          l10n.acpProcessGroupPartExecute(row.executeCount),
        if (row.searchCount > 0)
          l10n.acpProcessGroupPartSearch(row.searchCount),
        if (row.otherToolCount > 0)
          l10n.acpProcessGroupPartOtherTools(row.otherToolCount),
      ];
      summary = parts.isNotEmpty
          ? parts.join(' · ')
          : l10n.acpProcessGroupToolsOnly(row.toolCount);
    } else {
      icon = Icons.tune_rounded;
      summary = l10n.acpProcessGroupActivitiesOnly(row.items.length);
    }

    final additions = row.totalDiffAdditions;
    final deletions = row.totalDiffDeletions;
    final hasDiffStats = additions > 0 || deletions > 0;
    final failedCount = row.failedToolCount;

    final Widget? trailing = (hasDiffStats || failedCount > 0)
        ? Row(
            mainAxisSize: MainAxisSize.min,
            spacing: 6,
            children: [
              if (hasDiffStats)
                TimelineDiffStatBadge(
                  additions: additions,
                  deletions: deletions,
                ),
              if (failedCount > 0)
                StudioPill(
                  label: l10n.acpProcessGroupFailedPill(failedCount),
                  tone: StudioTone.error,
                ),
            ],
          )
        : null;

    final trailingSemanticsParts = <String>[
      if (hasDiffStats) l10n.timelineDiffStatLabel(additions, deletions),
      if (failedCount > 0) l10n.acpProcessGroupFailedPill(failedCount),
    ];

    return TimelineActivityRow(
      icon: icon,
      label: summary,
      trailing: trailing,
      trailingSemantics: trailingSemanticsParts.isEmpty
          ? null
          : trailingSemanticsParts.join(' · '),
      active: false,
      isIssue: false,
      header: false,
      expandable: true,
      expanded: expanded,
    );
  }
}

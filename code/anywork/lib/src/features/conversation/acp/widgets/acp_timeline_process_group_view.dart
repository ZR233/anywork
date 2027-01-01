import 'package:material_ui/material_ui.dart';

import '../../../../app/theme/studio_tokens.dart';
import '../../../../l10n/studio_l10n.dart';
import '../../../../shared/studio_chrome.dart';
import '../../timeline/live_status/live_status_header_spec.dart';
import '../../timeline/state/timeline_display_models.dart';
import '../../timeline/tools/items/acp/acp_tool_item.dart';
import '../../timeline/tools/tool_item_adapter.dart';
import '../../timeline/tools/tool_item_registry.dart';
import '../../timeline/widgets/completion_run_view.dart'
    show WorkDisplayLocation;
import '../../timeline/widgets/timeline_activity_clock.dart';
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

/// ACP 过程组的唯一呈现：实时位置与历史位置共用同一外壳与成员。
///
/// 位置由展示层一次划分决定：实时组只出现在输入区上方的实时栏，历史组只出现在
/// 会话列表。已封存的历史组不会因为迟到的工具结果重新激活。
class AcpTimelineProcessGroupView extends StatelessWidget {
  const AcpTimelineProcessGroupView({
    super.key,
    required this.row,
    required this.location,
    this.timing = const WorkTiming(startedAtMillis: null),
    this.initiallyExpanded = false,
    this.initiallyExpandTools = false,
    this.isSafeLink,
    this.onOpenLink,
    this.imageBuilder,
    this.onOpenMarkdownResource,
  });

  final AcpTimelineProcessRow row;
  final WorkDisplayLocation location;
  final WorkTiming timing;
  final bool initiallyExpanded;
  final bool initiallyExpandTools;
  final bool Function(String url)? isSafeLink;
  final ValueChanged<String>? onOpenLink;
  final AcpImageWidgetBuilder? imageBuilder;
  final void Function(String uri, String text)? onOpenMarkdownResource;

  @override
  Widget build(BuildContext context) {
    final live = location == WorkDisplayLocation.live;
    final expandable = row.items.isNotEmpty;
    final group = TimelineWorkGroupShell(
      storageKey: PageStorageKey(row.id),
      disclosureKey: ValueKey('acp-process-group-disclosure:${row.id}'),
      initiallyExpanded: initiallyExpanded,
      expandable: expandable,
      scrollBody: live,
      railInset: live ? 15.5 : 9.5,
      railContentInset: live ? 25.5 : 17.5,
      headerBuilder: (context, expanded) => TimelineActivityClock(
        startedAtMillis: timing.startedAtMillis,
        finishedAtMillis: timing.finishedAtMillis,
        running: live,
        builder: (context, seconds) => live
            ? _LiveWorkHeader(
                row: row,
                expanded: expanded,
                expandable: expandable,
                seconds: seconds,
              )
            : _SealedWorkHeader(
                row: row,
                expanded: expanded,
                expandable: expandable,
                seconds: seconds,
              ),
      ),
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
    );
    return live
        ? group
        : Padding(padding: const EdgeInsets.only(bottom: 12), child: group);
  }
}

/// 实时顶行：思考、工具进展与工具之间的空档只改变标题内容，不切换外壳。
class _LiveWorkHeader extends StatelessWidget {
  const _LiveWorkHeader({
    required this.row,
    required this.expanded,
    required this.expandable,
    this.seconds,
  });

  final AcpTimelineProcessRow row;
  final bool expanded;
  final bool expandable;
  final int? seconds;

  @override
  Widget build(BuildContext context) {
    final l10n = context.l10n;
    final active = row.activeItem;
    // 实时顶行每秒重绘：只解析当前活跃成员，成员计数直接取可见成员。
    final tool = active is AcpTimelineToolCallItem
        ? _describeTool(context, active)
        : null;
    final label = switch (active) {
      null => l10n.acpLiveWaitingResponse,
      final AcpTimelineThoughtItem thought => () {
        final text = timelineMarkdownPlainText(acpThoughtSummary(thought));
        return text.isEmpty ? l10n.timelineReasoningActive : text;
      }(),
      _ => tool?.label() ?? l10n.timelineReasoningActive,
    };
    final toolCount = row.items.whereType<AcpTimelineToolCallItem>().length;
    final counts = toolCount > 0
        ? l10n.acpProcessGroupRunningToolsMeta(toolCount)
        : row.items.length > 1
        ? l10n.acpProcessGroupRunningActivitiesMeta(row.items.length)
        : null;
    final meta = seconds == null
        ? counts
        : activityDurationLabel(
            context,
            seconds!,
            kind: ActivityDurationKind.executing,
          );
    return WorkGroupActivityHeader(
      label: label,
      icon: switch (active) {
        null => Icons.more_horiz_rounded,
        AcpTimelineThoughtItem() => Icons.psychology_alt_outlined,
        _ => tool?.icon(context) ?? Icons.psychology_alt_outlined,
      },
      indicatorStyle: switch (tool?.category) {
        TimelineToolCategory.command || TimelineToolCategory.program =>
          TimelineActivityIndicatorStyle.circularProgress,
        _ => TimelineActivityIndicatorStyle.restingCat,
      },
      expandable: expandable,
      expanded: expanded,
      meta: meta,
      semanticsLabel: meta == null ? label : '$label，$meta',
    );
  }
}

/// 历史顶行：与 Native 历史工作组一致，只在已知起止时显示工作时长。
class _SealedWorkHeader extends StatelessWidget {
  const _SealedWorkHeader({
    required this.row,
    required this.expanded,
    required this.expandable,
    this.seconds,
  });

  final AcpTimelineProcessRow row;
  final bool expanded;
  final bool expandable;
  final int? seconds;

  @override
  Widget build(BuildContext context) {
    final l10n = context.l10n;
    final spec = LiveStatusHeaderSpec.forWorkGroup(
      context,
      state: DisplayBlockState.sealed,
      executionPresent: false,
      seconds: seconds,
    );
    var failed = 0;
    var additions = 0;
    var deletions = 0;
    for (final tool in _describeTools(context, row).values) {
      if (tool.failed) failed++;
      additions += tool.additions;
      deletions += tool.deletions;
    }
    final hasDiff = additions > 0 || deletions > 0;
    final semantics = [
      if (hasDiff) l10n.timelineDiffStatLabel(additions, deletions),
      if (failed > 0) l10n.acpProcessGroupFailedPill(failed),
    ];
    return TimelineActivityRow(
      label: spec.label,
      labelColor: spec.labelColor,
      icon: spec.icon,
      iconColor: spec.iconColor,
      indicatorStyle: spec.indicatorStyle,
      expandable: expandable,
      expanded: expanded,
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
      semanticsLabel: semantics.isEmpty
          ? spec.semanticsLabel
          : '${spec.semanticsLabel}，${semantics.join(' · ')}',
    );
  }
}

/// 活动标题与历史徽标取自同一份可见成员。
Map<AcpTimelineToolCallItem, AcpToolDisplay> _describeTools(
  BuildContext context,
  AcpTimelineProcessRow row,
) => {
  for (final tool in row.items.whereType<AcpTimelineToolCallItem>())
    tool: _describeTool(context, tool),
};

AcpToolDisplay _describeTool(
  BuildContext context,
  AcpTimelineToolCallItem item,
) {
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

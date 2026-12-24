import 'package:anywork_client/models.dart';
import 'package:material_ui/material_ui.dart';

import '../../tools/tool_item_registry.dart';
import '../../tools/support/tool_status_labels.dart';
import '../../widgets/timeline_activity_row.dart';
import '../work_group_member_adapter.dart';
import 'tool_member_item.dart';

/// 独立媒体附件型工具调用（如 `show_files`），在具备附件读取能力时直接渲染附件视图。
class MediaToolMemberItem extends WorkGroupMemberAdapter {
  const MediaToolMemberItem();

  @override
  String get id => 'work_group.media_tool';

  @override
  WorkGroupMemberMatcher get matcher => WorkGroupMemberMatcher.custom(
    (context) => context.member is WorkGroupToolCall && context.presentsFiles,
  );

  @override
  Widget build(WorkGroupMemberContext context) {
    final builder = context.attachmentBuilder;
    if (builder != null) {
      final item = context.toolPresentation!;
      final additional = context.additionalContentBuilder;
      if (additional == null) return builder(item);
      final tool = workGroupToolPresentationFromMember(
        context.member as WorkGroupToolCall,
        presentation: item,
      );
      return Column(
        crossAxisAlignment: CrossAxisAlignment.stretch,
        children: [
          builder(item),
          TimelineActivityTileTheme(
            child: TimelineActivityDisclosure(
              titleBuilder: (buildContext, expanded) => TimelineActivityRow(
                icon: Icons.image_outlined,
                label: timelineToolItemRegistry
                    .resolveForPresentation(tool)
                    .displayName(context.l10n, tool),
                isIssue: isTimelineToolIssue(tool.statusString),
                essentialMeta: toolRowState(context.l10n, tool),
                expanded: expanded,
              ),
              children: [Builder(builder: additional)],
            ),
          ),
        ],
      );
    }
    return const ToolMemberItem().build(context);
  }
}

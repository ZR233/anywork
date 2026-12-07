import 'package:anywork_client/models.dart';
import 'package:material_ui/material_ui.dart';

import '../connectors/timeline_feed_body_connector.dart';
import '../state/chat_item_presentation.dart';
import 'items/tool_member_item.dart';
import 'work_group_member_adapter.dart';
import 'work_group_member_registry.dart';

/// 实时工作组与历史工作组唯一的统一成员条目视图。
class WorkGroupMemberView extends StatelessWidget {
  const WorkGroupMemberView({
    required this.member,
    this.forwardedCalls = const [],
    this.isLive = false,
    this.now,
    this.bodyBuilder,
    this.attachmentBuilder,
    this.isDisplayActive,
    this.monotonicMicros,
    this.onContentLayout,
    this.initiallyExpanded = false,
    this.onExpansionChanged,
    this.registry,
    super.key,
  });

  final WorkGroupMember member;
  final List<WorkGroupToolCall> forwardedCalls;
  final bool isLive;
  final DateTime Function()? now;
  final Widget Function(String id, String text)? bodyBuilder;
  final Widget Function(ChatItemPresentation item)? attachmentBuilder;
  final bool Function()? isDisplayActive;
  final int Function()? monotonicMicros;
  final void Function(String itemId, int layoutCompletedMicros)?
  onContentLayout;
  final bool initiallyExpanded;
  final ValueChanged<bool>? onExpansionChanged;
  final WorkGroupMemberRegistry? registry;

  @override
  Widget build(BuildContext context) {
    final activeRegistry = registry ?? workGroupMemberRegistry;
    final match = WorkGroupMemberMatchContext.fromMember(
      member,
      isLive: isLive,
    );
    final adapter = activeRegistry.resolve(match);
    // Standalone file receipts can be deferred. Without a feed body reader,
    // the live footer keeps the ordinary tool row for these members.
    final attachments =
        isLive && match.presentsFiles && TimelineFeedContent.of(context) == null
        ? null
        : attachmentBuilder;
    WorkGroupMemberContext memberContext(
      WorkGroupMember value, {
      bool detailsOnly = false,
      WidgetBuilder? additionalContent,
    }) => WorkGroupMemberContext(
      buildContext: context,
      member: value,
      isLive: isLive,
      now: now,
      bodyBuilder: bodyBuilder,
      attachmentBuilder: detailsOnly ? attachmentBuilder : attachments,
      isDisplayActive: isDisplayActive,
      monotonicMicros: monotonicMicros,
      onContentLayout: onContentLayout,
      initiallyExpanded: !detailsOnly && initiallyExpanded,
      detailsOnly: detailsOnly,
      onExpansionChanged: detailsOnly ? null : onExpansionChanged,
      additionalContentBuilder: additionalContent,
    );

    return adapter.build(
      memberContext(
        member,
        additionalContent: forwardedCalls.isEmpty
            ? null
            : (_) => Column(
                crossAxisAlignment: CrossAxisAlignment.stretch,
                children: [
                  for (final parent in forwardedCalls)
                    KeyedSubtree(
                      key: ValueKey(parent.id),
                      child: const ToolMemberItem().build(
                        memberContext(parent, detailsOnly: true),
                      ),
                    ),
                ],
              ),
      ),
    );
  }
}

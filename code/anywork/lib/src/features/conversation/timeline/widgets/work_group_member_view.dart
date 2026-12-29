import 'package:anywork_client/models.dart';
import 'package:material_ui/material_ui.dart';

import '../state/chat_item_presentation.dart';
import '../state/tool_presentation.dart';
import '../work_group/work_group_member_adapter.dart';
import '../work_group/work_group_member_registry.dart';
import 'timeline_resource_reader.dart';

/// 实时工作组与历史工作组唯一的统一成员条目视图。
class WorkGroupMemberView extends StatelessWidget {
  const WorkGroupMemberView({
    required this.member,
    this.startData,
    this.latestData,
    this.forwardedCalls = const [],
    this.additionalContentBuilder,
    this.isLive = false,
    this.now,
    this.bodyBuilder,
    this.attachmentBuilder,
    this.isDisplayActive,
    this.monotonicMicros,
    this.onContentLayout,
    this.detailsOnly = false,
    this.initiallyExpanded = false,
    this.onExpansionChanged,
    this.registry,
    super.key,
  }) : presentedTool = null,
       presentedReasoning = null;

  const WorkGroupMemberView.presented({
    this.presentedTool,
    this.presentedReasoning,
    this.initiallyExpanded = false,
    this.onExpansionChanged,
    super.key,
  }) : assert((presentedTool == null) != (presentedReasoning == null)),
       member = null,
       startData = null,
       latestData = null,
       forwardedCalls = const [],
       additionalContentBuilder = null,
       isLive = false,
       now = null,
       bodyBuilder = null,
       attachmentBuilder = null,
       isDisplayActive = null,
       monotonicMicros = null,
       onContentLayout = null,
       detailsOnly = false,
       registry = null;

  final WorkGroupMember? member;
  final TimelineToolPresentation? presentedTool;
  final WorkGroupReasoningContent? presentedReasoning;
  final Map<String, Object?>? startData;
  final Map<String, Object?>? latestData;
  final List<WorkGroupToolCall> forwardedCalls;
  final WidgetBuilder? additionalContentBuilder;
  final bool isLive;
  final DateTime Function()? now;
  final Widget Function(String id, String text)? bodyBuilder;
  final Widget Function(ChatItemPresentation item)? attachmentBuilder;
  final bool Function()? isDisplayActive;
  final int Function()? monotonicMicros;
  final void Function(String itemId, int layoutCompletedMicros)?
  onContentLayout;
  final bool detailsOnly;
  final bool initiallyExpanded;
  final ValueChanged<bool>? onExpansionChanged;
  final WorkGroupMemberRegistry? registry;

  @override
  Widget build(BuildContext context) {
    Widget render(
      BuildContext context,
      Map<String, Object?>? latest,
      Map<String, Object?>? start,
    ) {
      final tool = switch (member) {
        WorkGroupToolCall member => WorkGroupMemberContext.resolveTool(
          member,
          latest,
          start,
        ),
        _ => null,
      };
      final match = switch (member) {
        final native? => WorkGroupMemberMatchContext.fromMember(
          native,
          isLive: isLive,
          toolPresentation: tool,
        ),
        null => WorkGroupMemberMatchContext(
          kind: presentedTool != null
              ? WorkGroupMemberKind.toolCall
              : WorkGroupMemberKind.reasoning,
          toolName: presentedTool?.name,
          presentationContract: presentedTool?.presentationContract,
        ),
      };
      final adapter = (registry ?? workGroupMemberRegistry).resolve(match);
      final attachments =
          isLive &&
              match.presentsFiles &&
              TimelineResourceScope.of(context) == null
          ? null
          : attachmentBuilder;
      return adapter.build(
        WorkGroupMemberContext(
          buildContext: context,
          member: member,
          presentedTool: presentedTool,
          presentedReasoning: presentedReasoning,
          startData: start,
          latestData: latest,
          toolPresentation: tool,
          isLive: isLive,
          now: now,
          bodyBuilder: bodyBuilder,
          attachmentBuilder: attachments,
          isDisplayActive: isDisplayActive,
          monotonicMicros: monotonicMicros,
          onContentLayout: onContentLayout,
          detailsOnly: detailsOnly,
          initiallyExpanded: initiallyExpanded,
          onExpansionChanged: onExpansionChanged,
          additionalContentBuilder: forwardedCalls.isEmpty
              ? additionalContentBuilder
              : (_) => Column(
                  crossAxisAlignment: CrossAxisAlignment.stretch,
                  children: [
                    for (final parent in forwardedCalls)
                      WorkGroupMemberView(
                        key: ValueKey(parent.id),
                        member: parent,
                        detailsOnly: true,
                        isLive: isLive,
                        now: now,
                        bodyBuilder: bodyBuilder,
                        attachmentBuilder: attachmentBuilder,
                        isDisplayActive: isDisplayActive,
                        monotonicMicros: monotonicMicros,
                        onContentLayout: onContentLayout,
                      ),
                    if (additionalContentBuilder case final builder?)
                      Builder(builder: builder),
                  ],
                ),
        ),
      );
    }

    return render(context, latestData, startData);
  }
}

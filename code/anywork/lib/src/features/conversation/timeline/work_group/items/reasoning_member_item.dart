import 'package:anywork_client/models.dart';
import 'package:material_ui/material_ui.dart';

import '../../../../../shared/studio_markdown.dart';
import '../../state/chat_item_presentation.dart';
import '../../state/timeline_feed_projection.dart';
import '../../widgets/content_layout_witness.dart';
import '../../widgets/timeline_reasoning_view.dart';
import '../../widgets/timeline_resource_range_view.dart';
import '../work_group_member_adapter.dart';

/// 渲染工作组内的思考条目，直接复用 [TimelineReasoningView]。
class ReasoningMemberItem extends WorkGroupMemberAdapter {
  const ReasoningMemberItem();

  @override
  String get id => 'work_group.reasoning';

  @override
  WorkGroupMemberMatcher get matcher =>
      const WorkGroupMemberMatcher.kind(WorkGroupMemberKind.reasoning);

  @override
  Widget build(WorkGroupMemberContext context) {
    if (context.presentedReasoning case final reasoning?) {
      return TimelineReasoningView(
        summary: reasoning.summary,
        body: reasoning.body,
        running: reasoning.active,
        activityHeader: reasoning.activityHeader,
        initiallyExpanded: context.initiallyExpanded,
        onExpansionChanged: context.onExpansionChanged,
      );
    }
    final member = context.member as WorkGroupReasoning;
    final fields = timelineFeedMember(member).bodies
        .where((body) => body.byteLength > 0);
    final summaries = fields
        .where((body) => body.key.startsWith('part.summaryText.'))
        .toList();
    final details = fields
        .where((body) => !body.key.startsWith('part.summaryText.'))
        .toList();
    final running =
        member.outcome == 'running' ||
        (context.isLive &&
            member.finishedAtMs == null &&
            member.outcome != 'completed' &&
            member.outcome != 'failed' &&
            member.outcome != 'cancelled');

    final body = details.isEmpty
        ? null
        : Column(
            crossAxisAlignment: CrossAxisAlignment.stretch,
            children: [
              for (final field in details) _buildBody(context, member, field),
            ],
          );
    if (context.detailsOnly) {
      return body ?? const SizedBox(height: 0);
    }

    final hasSummaryResource = summaries.any((field) => field.hasReference);
    return TimelineReasoningView(
      summary: hasSummaryResource
          ? null
          : summaries.map((field) => field.text).join(' ').trim(),
      summaryBuilder: hasSummaryResource
          ? (fallback) => Row(
              mainAxisSize: MainAxisSize.min,
              children: [
                for (final field in summaries)
                  Flexible(
                    child: _buildBody(
                      context,
                      member,
                      field,
                      summary: true,
                      fallback: fallback,
                    ),
                  ),
              ],
            )
          : null,
      body: body,
      startedAtMs: member.startedAtMs,
      finishedAtMs: member.finishedAtMs,
      now: context.now,
      running: running,
      outcome: member.outcome,
      initiallyExpanded: context.initiallyExpanded,
      onExpansionChanged: context.onExpansionChanged,
    );
  }

  Widget _buildBody(
    WorkGroupMemberContext context,
    WorkGroupReasoning member,
    ChatBodyPresentation field, {
    bool summary = false,
    String? fallback,
  }) {
    final bodyId = '${member.id}:${field.key}';
    Widget renderText(String text) =>
        context.bodyBuilder?.call(bodyId, text) ??
        StudioPlainText(id: bodyId, text: text);

    Widget witness(String text, Widget child) {
      final clock = context.monotonicMicros;
      final onLayout = context.onContentLayout;
      if (text.trim().isEmpty || clock == null || onLayout == null) {
        return child;
      }
      return ContentLayoutWitness(
        itemId: member.id,
        monotonicMicros: clock,
        onContentLayout: onLayout,
        isDisplayActive: context.isDisplayActive,
        child: child,
      );
    }

    return TimelineResourceRangeView(
      key: ValueKey((member.id, field.key)),
      itemId: member.id,
      field: field.key,
      resource: field.resource,
      text: field.text,
      label: context.l10n.timelineReasoningContent,
      disclosed: true,
      showCopy: false,
      summary: summary,
      bodyBuilder: summary
          ? (text) => TimelineReasoningSummary(
              text: text.isEmpty ? fallback ?? '' : text,
            )
          : renderText,
      witness: witness,
      isDisplayActive: context.isDisplayActive,
    );
  }
}

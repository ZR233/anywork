import '../../widgets/timeline_expandable_item.dart';

import 'dart:math' as math;

import 'package:anywork_client/models.dart';
import 'package:material_ui/material_ui.dart';

import '../../../../../app/theme/studio_tokens.dart';
import '../../../../../shared/studio_badges.dart';
import '../../../../../shared/studio_code_block.dart';
import '../../state/timeline_outcome_presentation.dart';
import '../../tools/support/tool_detail_panel.dart';
import '../../tools/support/tool_detail_values.dart';
import '../../widgets/timeline_activity_clock.dart';
import '../../widgets/timeline_activity_row.dart';
import '../../widgets/timeline_outcome_card.dart';
import '../work_group_member_adapter.dart';

/// 渲染工作组内的子智能体条目，避免裸露内部 `thread-...` ID。
class AgentMemberItem extends WorkGroupMemberAdapter {
  const AgentMemberItem();

  @override
  String get id => 'work_group.agent';

  @override
  WorkGroupMemberMatcher get matcher =>
      const WorkGroupMemberMatcher.kind(WorkGroupMemberKind.agent);

  @override
  Widget build(WorkGroupMemberContext context) {
    final l10n = context.l10n;
    final buildContext = context.buildContext;
    final member = context.member as WorkGroupAgent;
    final reducedMotion =
        MediaQuery.maybeDisableAnimationsOf(buildContext) ?? false;

    final parsed = _parseAgentPayload(context, member);
    final isRunning =
        member.status == 'running' ||
        member.status == 'queued' ||
        member.status == 'active' ||
        (context.isLive &&
            member.finishedAtMs == null &&
            member.status != 'completed' &&
            member.status != 'succeeded' &&
            member.status != 'failed' &&
            member.status != 'denied' &&
            member.status != 'cancelled' &&
            member.status != 'interrupted');
    final isFailed = member.status == 'failed' || member.status == 'denied';
    final isCancelled =
        member.status == 'cancelled' || member.status == 'interrupted';

    final roleLabel = parsed.role ?? parsed.displayName;
    final roleBadge = parsed.isAcp
        ? [l10n.accountsAcp, ?roleLabel].join(' · ')
        : roleLabel;
    final taskHeadline = parsed.taskSummary;
    final fallbackName = roleBadge ?? l10n.liveWorkKindAgent;

    final String plainLabel;
    if (roleBadge != null &&
        taskHeadline != null &&
        taskHeadline != roleLabel) {
      plainLabel = '$roleBadge · $taskHeadline';
    } else if (taskHeadline != null) {
      plainLabel = parsed.isAcp ? fallbackName : taskHeadline;
    } else {
      plainLabel = fallbackName;
    }

    final labelStyle = buildContext.text.bodySmall?.copyWith(
      color: buildContext.colors.onSurfaceVariant,
      height: 1.5,
    );
    final Widget? labelWidget =
        roleBadge != null && taskHeadline != null && taskHeadline != roleLabel
        ? LayoutBuilder(
            builder: (context, constraints) {
              if (constraints.maxWidth.isFinite && constraints.maxWidth < 120) {
                return Text(
                  plainLabel,
                  maxLines: 1,
                  softWrap: false,
                  overflow: TextOverflow.ellipsis,
                  style: labelStyle,
                );
              }
              final chipMaxWidth = constraints.maxWidth.isFinite
                  ? math.min(140.0, math.max(0.0, constraints.maxWidth - 68))
                  : 140.0;
              return Row(
                mainAxisSize: MainAxisSize.min,
                crossAxisAlignment: CrossAxisAlignment.center,
                children: [
                  StudioCompactChip(
                    label: roleBadge,
                    maxWidth: chipMaxWidth,
                    tone: isFailed ? StudioTone.error : StudioTone.neutral,
                  ),
                  const SizedBox(width: 6),
                  Flexible(
                    child: Text(
                      taskHeadline,
                      maxLines: 1,
                      softWrap: false,
                      overflow: TextOverflow.ellipsis,
                      style: labelStyle,
                    ),
                  ),
                ],
              );
            },
          )
        : null;

    final detailRows = <ToolDetailValue>[
      if (context.detailsOnly && parsed.isAcp)
        ToolDetailText(l10n.agentBackendLabel, l10n.accountsAcp),
      if (parsed.role != null)
        ToolDetailText(l10n.workGroupAgentRole, parsed.role!),
      if (parsed.displayName != null && parsed.displayName != parsed.role)
        ToolDetailText(l10n.timelineToolDetailAgent, parsed.displayName!),
      if (parsed.taskSummary != null)
        ToolDetailText(l10n.workGroupAgentTask, parsed.taskSummary!),
      ToolDetailText(
        l10n.workGroupAgentStatus,
        localizedOutcomeStatus(buildContext, member.status),
      ),
      if (member.agentId.trim().isNotEmpty &&
          member.agentId.trim() != parsed.displayName)
        ToolDetailText(
          l10n.timelineToolDetailTarget,
          member.agentId.trim(),
          code: true,
        ),
    ];

    final outcomeNotice = TimelineOutcomeNotice(
      summary: parsed.outcomeSummary,
      isIssue: isFailed,
    );
    final hasNotice =
        !parsed.outcomeSummary.isTerminalNormal &&
        ((parsed.outcomeSummary.primaryText?.isNotEmpty ?? false) ||
            parsed.outcomeSummary.failure != null ||
            parsed.outcomeSummary.cancellation != null);
    final hasRawJson =
        parsed.formattedJson != null && parsed.formattedJson != '{}';

    final expandedChildren = <Widget>[
      if (hasNotice) outcomeNotice,
      if (detailRows.isNotEmpty)
        TimelineToolDetailPanel(
          children: [TimelineToolSemanticBody(values: detailRows)],
        ),
      if (hasRawJson)
        TimelineExpandableItem(
          titleBuilder: (ctx, expanded) => TimelineActivityRow(
            icon: Icons.data_object_outlined,
            label: l10n.timelineOutcomeRawRecord,
            expanded: expanded,
          ),
          children: [
            StudioCodeBlock(
              text: parsed.formattedJson!,
              horizontalScroll: false,
            ),
          ],
        ),
    ];
    if (context.detailsOnly) {
      return Column(
        crossAxisAlignment: CrossAxisAlignment.stretch,
        children: expandedChildren,
      );
    }
    final expandable = expandedChildren.isNotEmpty;

    return TimelineActivityClock(
      startedAtMillis: member.startedAtMs,
      finishedAtMillis: member.finishedAtMs,
      running: isRunning,
      now: context.now,
      builder: (ctx, seconds) {
        final duration = seconds == null
            ? null
            : activityDurationLabel(
                ctx,
                seconds,
                kind: ActivityDurationKind.elapsed,
              );
        Widget row(BuildContext rowCtx, bool expanded) => TimelineActivityRow(
          icon: isCancelled
              ? Icons.stop_circle_outlined
              : Icons.smart_toy_outlined,
          isIssue: isFailed,
          active: isRunning && context.isLive && !reducedMotion,
          indicatorStyle: TimelineActivityIndicatorStyle.circularProgress,
          label: plainLabel,
          labelWidget: labelWidget,
          meta: duration,
          essentialMeta: isFailed
              ? l10n.toolStatusFailed
              : isCancelled
              ? l10n.toolStatusCancelled
              : isRunning
              ? l10n.timelineToolStateRunning
              : null,
          expanded: expanded,
          expandable: expandable,
        );

        if (!expandable) return row(ctx, false);
        return TimelineExpandableItem(
          initiallyExpanded: context.initiallyExpanded,
          onExpansionChanged: context.onExpansionChanged,
          titleBuilder: row,
          children: expandedChildren,
        );
      },
    );
  }
}

class _ParsedAgentPayload {
  const _ParsedAgentPayload({
    this.role,
    this.displayName,
    this.taskSummary,
    required this.isAcp,
    this.outcomeSummary = const TimelineOutcomeSummary(),
    this.formattedJson,
  });

  final String? role;
  final String? displayName;
  final String? taskSummary;
  final bool isAcp;
  final TimelineOutcomeSummary outcomeSummary;
  final String? formattedJson;
}

_ParsedAgentPayload _parseAgentPayload(
  WorkGroupMemberContext context,
  WorkGroupAgent member,
) {
  final (:data, :formattedJson) = context.readPayload(member.payloadJson);
  final identity = data?['identity'] is Map<String, dynamic>
      ? data!['identity'] as Map<String, dynamic>
      : null;
  final earlier = context.startingData;
  final startIdentity = earlier?['identity'] is Map<String, Object?>
      ? earlier!['identity'] as Map<String, Object?>
      : null;
  final outcome = data?['outcome'];
  final outcomeData =
      outcome is Map<String, dynamic> && outcome['data'] is Map<String, dynamic>
      ? outcome['data'] as Map<String, dynamic>
      : null;
  final backend = [
    identity?['backend'],
    data?['backend'],
    outcomeData?['backend'],
    startIdentity?['backend'],
    earlier?['backend'],
  ].where((value) => value == 'acp' || value == 'native').firstOrNull;

  final role =
      _readableLabel(identity?['role']) ??
      _readableLabel(data?['role']) ??
      _readableLabel(startIdentity?['role']) ??
      _readableLabel(earlier?['role']);
  final displayName =
      _readableLabel(identity?['name']) ??
      _readableLabel(identity?['displayName']) ??
      _readableLabel(data?['name']) ??
      _readableLabel(startIdentity?['name']) ??
      _readableLabel(startIdentity?['displayName']) ??
      _readableLabel(member.name);
  final taskSummary =
      _readableLabel(identity?['taskSummary']) ??
      _readableLabel(identity?['task_summary']) ??
      _readableLabel(identity?['task']) ??
      _readableLabel(data?['taskSummary']) ??
      _readableLabel(data?['task_summary']) ??
      _readableLabel(data?['summary']) ??
      _readableLabel(startIdentity?['taskSummary']) ??
      _readableLabel(startIdentity?['task_summary']) ??
      _readableLabel(startIdentity?['task']) ??
      _readableLabel(earlier?['taskSummary']) ??
      _readableLabel(outcomeData?['summary']) ??
      _readableLabel(outcomeData?['reason']) ??
      _readableLabel(member.summary);

  return _ParsedAgentPayload(
    role: role,
    displayName: displayName,
    taskSummary: taskSummary,
    isAcp: backend == 'acp',
    outcomeSummary: parseTimelineOutcome(outcome),
    formattedJson: formattedJson,
  );
}

String? _readableLabel(Object? value) {
  if (value is! String) return null;
  final trimmed = value.trim();
  if (trimmed.isEmpty || trimmed == 'Agent' || _looksLikeThreadId(trimmed)) {
    return null;
  }
  return trimmed;
}

bool _looksLikeThreadId(String value) =>
    RegExp(r'^thread-[a-zA-Z0-9_-]{6,}$').hasMatch(value);

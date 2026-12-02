import 'package:anywork_client/models.dart';
import 'package:material_ui/material_ui.dart';

import '../../../../l10n/studio_l10n.dart';
import '../../../../shared/studio_code_block.dart';
import '../tools/support/run_code_detail_body.dart';
import 'timeline_activity_clock.dart';
import 'timeline_activity_row.dart';

/// Renders the Owner's existing active collection. Expansion and the display
/// clock are local UI state; this view neither queries nor settles a task.
class ConversationTaskActivityView extends StatelessWidget {
  const ConversationTaskActivityView({
    required this.activity,
    this.members = const [],
    this.now,
    super.key,
  });

  final ConversationActivityView activity;
  final List<WorkGroupMember> members;
  final DateTime Function()? now;

  @override
  Widget build(BuildContext context) => Column(
    mainAxisSize: MainAxisSize.min,
    crossAxisAlignment: CrossAxisAlignment.stretch,
    children: [
      for (final task in activity.activeTools)
        _TaskRow(
          key: ValueKey(task.taskId ?? task.callId),
          task: task,
          member: members
              .whereType<WorkGroupToolCall>()
              .where((member) => member.callId == task.callId)
              .firstOrNull,
          now: now,
        ),
    ],
  );
}

class _TaskRow extends StatelessWidget {
  const _TaskRow({
    required this.task,
    required this.member,
    required this.now,
    super.key,
  });

  final ThreadActivityToolEntry task;
  final WorkGroupToolCall? member;
  final DateTime Function()? now;

  @override
  Widget build(BuildContext context) {
    final l10n = context.l10n;
    final (type, icon) = switch (task.kind) {
      ThreadActivityTaskKind.program => (
        l10n.timelineToolDetailProgram,
        Icons.code,
      ),
      ThreadActivityTaskKind.process => (
        l10n.conversationTaskProcess,
        Icons.terminal,
      ),
      ThreadActivityTaskKind.tool => (
        l10n.timelineToolFallback,
        Icons.build_outlined,
      ),
    };
    final status = switch (task.state) {
      ThreadActivityToolState.running => l10n.timelineToolStateRunning,
      ThreadActivityToolState.awaitingApproval =>
        l10n.toolStatusAwaitingApproval,
      ThreadActivityToolState.cancelling => l10n.timelineToolStateCancelling,
      ThreadActivityToolState.finished => l10n.timelineToolStateCompleted,
    };
    final summary = task.singleLineLabel;
    final label = '${summary == task.name ? type : summary} · $status';
    final domain = task.domain ?? task.backgroundExecution?.domain;
    final arguments = member?.arguments ?? '';
    final output = task.outputPreview ?? member?.resultPreview ?? '';
    final interval = task.wakeIntervalMs;
    final identity = task.taskId ?? task.callId;

    return TimelineActivityClock(
      startedAtMillis: task.startedAtMs,
      running: task.state != ThreadActivityToolState.finished,
      now: now,
      builder: (context, seconds) => TimelineActivityDisclosure(
        key: ValueKey('task-activity:$identity'),
        titleBuilder: (context, expanded) => TimelineActivityRow(
          label: label,
          icon: icon,
          active: task.state == ThreadActivityToolState.running,
          indicatorStyle: TimelineActivityIndicatorStyle.circularProgress,
          expanded: expanded,
          essentialMeta: domain,
          meta: seconds == null
              ? null
              : activityDurationLabel(context, seconds),
          semanticsLabel: [label, ?domain, identity].join(' · '),
        ),
        childrenPadding: const EdgeInsetsDirectional.only(
          start: TimelineActivityRow.contentIndent,
          bottom: 8,
        ),
        children: [
          SelectableText('$type · $identity'),
          if (task.originProgramId case final origin?)
            SelectableText('${l10n.timelineToolDetailProgram} · $origin'),
          if (task.kind == ThreadActivityTaskKind.program && interval != null)
            Text(
              interval == -1
                  ? l10n.conversationTaskWakeDisabled
                  : l10n.conversationTaskWakeInterval(
                      interval < 1000
                          ? l10n.timelineToolSeconds(interval / 1000)
                          : activityDurationLabel(context, interval ~/ 1000),
                    ),
            ),
          if (task.kind == ThreadActivityTaskKind.program)
            RunCodeDetailBody(arguments: arguments, output: output)
          else ...[
            if (arguments.isNotEmpty)
              StudioCodeBlock(
                text: arguments,
                language: l10n.timelineToolArguments,
                showHorizontalScrollbar: true,
              ),
            if (output.isNotEmpty)
              StudioCodeBlock(text: output, showHorizontalScrollbar: true),
          ],
        ],
      ),
    );
  }
}

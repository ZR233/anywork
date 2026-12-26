import 'dart:ui' as ui;

import 'package:material_ui/material_ui.dart';

import '../../../app/theme/studio_tokens.dart';
import '../../../l10n/studio_l10n.dart';
import '../../../shared/studio_driver_keys.dart';
import '../models/subagent_list_data.dart';
import 'subagent_cat.dart';

typedef AgentRowControls = ({
  bool blocked,
  Widget? recovery,
  Widget? status,
  Widget stop,
});

class SubagentRow extends StatelessWidget {
  const SubagentRow({
    required this.data,
    required this.clock,
    required this.sheet,
    required this.onTap,
    required this.onOpen,
    this.controls,
    super.key,
  });

  final SubagentRowData data;
  final CatClock? clock;
  final ui.Image? sheet;
  final VoidCallback onTap;
  final VoidCallback onOpen;
  final AgentRowControls? controls;

  @override
  Widget build(BuildContext context) {
    final l10n = context.l10n;
    final id = data.threadId;
    final blocked = controls?.blocked ?? false;
    final role = data.root
        ? l10n.rolePlanner
        : data.retired
        ? l10n.agentRoleRetired
        : context.roleLabel(data.role);
    final title = data.root || data.task.isEmpty || data.task == data.role
        ? role
        : data.task;
    return LayoutBuilder(
      builder: (context, bounds) {
        final compact =
            bounds.maxWidth <
            380 * MediaQuery.textScalerOf(context).scale(14) / 14;
        final avatarSize = (compact ? 36.0 : 46.0) + (data.root ? 6 : 0);
        final status = SizedBox(
          key: ValueKey('agent-status-slot-$id'),
          width: compact ? double.infinity : 100,
          height: compact ? 32 : 40,
          child: Row(
            mainAxisSize: MainAxisSize.min,
            mainAxisAlignment: compact
                ? MainAxisAlignment.start
                : MainAxisAlignment.end,
            children: [
              ?controls?.recovery,
              Flexible(child: controls?.status ?? _Status(data.status)),
            ],
          ),
        );
        return Padding(
          padding: const EdgeInsets.symmetric(horizontal: 6, vertical: 2),
          child: Material(
            key: StudioDriverKeys.agentRow(id),
            color: data.current
                ? context.colors.secondaryContainer
                : Colors.transparent,
            borderRadius: BorderRadius.circular(10),
            clipBehavior: Clip.antiAlias,
            child: Row(
              children: [
                Expanded(
                  child: Semantics(
                    selected: data.current,
                    button: true,
                    child: InkWell(
                      onTap: blocked ? null : onTap,
                      child: Padding(
                        padding: const EdgeInsetsDirectional.fromSTEB(
                          8,
                          9,
                          4,
                          9,
                        ),
                        child: Row(
                          spacing: 8,
                          children: [
                            SizedBox.square(
                              key: ValueKey('agent-selection-slot-$id'),
                              dimension: avatarSize,
                              child: _avatar(data, clock, sheet, avatarSize),
                            ),
                            Expanded(
                              child: Padding(
                                padding: EdgeInsetsDirectional.only(
                                  start:
                                      (data.depth - 1).clamp(
                                        0,
                                        compact ? 1 : 4,
                                      ) *
                                      10.0,
                                ),
                                child: _identity(
                                  context,
                                  title,
                                  role,
                                  compact ? status : null,
                                ),
                              ),
                            ),
                            if (!compact) status,
                          ],
                        ),
                      ),
                    ),
                  ),
                ),
                SizedBox.square(
                  key: ValueKey('agent-action-slot-$id'),
                  dimension: 36,
                  child: controls?.stop,
                ),
                SizedBox.square(
                  dimension: 36,
                  child: data.current
                      ? null
                      : IconButton(
                          key: ValueKey('agent-open-$id'),
                          tooltip: '${l10n.threadOpenAction} · $title',
                          icon: const Icon(Icons.north_east, size: 18),
                          visualDensity: VisualDensity.compact,
                          onPressed: blocked ? null : onOpen,
                        ),
                ),
                const SizedBox(width: 6),
              ],
            ),
          ),
        );
      },
    );
  }

  Widget _identity(
    BuildContext context,
    String title,
    String role,
    Widget? compactStatus,
  ) {
    final l10n = context.l10n;
    final id = data.threadId;
    final identity = data.modelIdentity;
    final model = data.model?.trim() ?? '';
    final effort = identity?.effort?.trim() ?? '';
    final modelLabel = data.acpIdentity != null
        ? l10n.accountsAcp
        : model.isEmpty
        ? l10n.delegationModelNotRecorded
        : model;
    final subtitle = data.root
        ? [
            if (model.isNotEmpty) model,
            if (effort.isNotEmpty) l10n.agentInfoEffortValue(effort),
          ].join(' · ')
        : [
            if (role != title && role != modelLabel) role,
            if (modelLabel != title) modelLabel,
          ].join(' · ');
    final description = identity == null
        ? subtitle
        : [
            if (model.isNotEmpty && model != identity.model) model,
            '${identity.account} / ${identity.model}',
            if (effort.isNotEmpty) l10n.agentInfoEffortValue(effort),
          ].join('\n');
    return Column(
      crossAxisAlignment: CrossAxisAlignment.start,
      spacing: 3,
      children: [
        Row(
          children: [
            Flexible(
              child: Tooltip(
                message: title,
                excludeFromSemantics: true,
                child: Text(
                  title,
                  key: StudioDriverKeys.agentTaskSummary(id),
                  style:
                      (data.root
                              ? context.text.titleMedium
                              : context.text.titleSmall)
                          ?.copyWith(fontWeight: FontWeight.w600),
                  maxLines: 1,
                  overflow: TextOverflow.ellipsis,
                ),
              ),
            ),
            if (data.current) ...[
              const SizedBox(width: 6),
              Icon(
                Icons.check,
                size: 16,
                color: context.colors.primary,
                semanticLabel: l10n.agentInfoCurrent,
              ),
            ],
          ],
        ),
        if (subtitle.isNotEmpty)
          Tooltip(
            message: description,
            excludeFromSemantics: identity == null,
            child: Text(
              subtitle,
              key: StudioDriverKeys.agentModel(id),
              maxLines: 1,
              overflow: TextOverflow.ellipsis,
              style: context.text.bodySmall?.copyWith(
                color: context.colors.onSurfaceVariant,
              ),
            ),
          ),
        ?compactStatus,
      ],
    );
  }
}

Widget _avatar(
  SubagentRowData data,
  CatClock? clock,
  ui.Image? sheet,
  double size,
) => SubagentCat(
  appearance: data.appearance,
  action: data.action,
  size: size,
  sheet: sheet,
  clock: clock,
);

class SubagentOverview extends StatelessWidget {
  const SubagentOverview({
    required this.showStatus,
    required this.showTask,
    required this.data,
    required this.clock,
    required this.sheet,
    super.key,
  });

  final SubagentRowData data;
  final CatClock? clock;
  final ui.Image? sheet;
  final bool showStatus;
  final bool showTask;

  @override
  Widget build(BuildContext context) {
    final local = MaterialLocalizations.of(context);
    final date = data.updatedAt.toLocal();
    final time = local.formatTimeOfDay(
      TimeOfDay.fromDateTime(date),
      alwaysUse24HourFormat: MediaQuery.alwaysUse24HourFormatOf(context),
    );
    final subtle = context.text.bodySmall?.copyWith(
      color: context.colors.onSurfaceVariant,
    );
    return Column(
      crossAxisAlignment: CrossAxisAlignment.start,
      children: [
        Padding(
          padding: const EdgeInsets.fromLTRB(12, 0, 16, 8),
          child: Row(
            spacing: 10,
            children: [
              _avatar(data, clock, sheet, 60),
              Expanded(
                child: Column(
                  crossAxisAlignment: CrossAxisAlignment.start,
                  spacing: 4,
                  children: [
                    if (showTask && data.task.isNotEmpty)
                      Text(data.task, style: context.text.titleSmall),
                    if (showStatus) _Status(data.status),
                    Text(
                      '${context.l10n.agentInfoUpdated} ${local.formatShortDate(date)} $time',
                      style: subtle,
                    ),
                  ],
                ),
              ),
            ],
          ),
        ),
        if (data.retired ||
            data.parentTask?.isNotEmpty == true ||
            data.summary != null)
          Padding(
            padding: const EdgeInsets.fromLTRB(16, 0, 16, 12),
            child: Column(
              crossAxisAlignment: CrossAxisAlignment.start,
              spacing: 6,
              children: [
                if (data.retired)
                  Text(context.l10n.agentRoleRetired, style: subtle),
                if (data.parentTask case final parent? when parent.isNotEmpty)
                  Text(
                    '${context.l10n.agentInfoParentTask} · $parent',
                    style: subtle,
                  ),
                if (data.summary case final summary?)
                  Text(summary, style: context.text.bodyMedium),
              ],
            ),
          ),
        Divider(height: 1, color: context.colors.outlineVariant),
      ],
    );
  }
}

class _Status extends StatelessWidget {
  const _Status(this.status);
  final SubagentStatus status;

  @override
  Widget build(BuildContext context) {
    final l10n = context.l10n;
    final (label, icon, tone) = switch (status) {
      SubagentStatus.running => (
        l10n.agentInfoChildStatusRunning,
        Icons.graphic_eq,
        StudioTone.active,
      ),
      SubagentStatus.input => (
        l10n.agentListStatusInput,
        Icons.chat_bubble_outline,
        StudioTone.warning,
      ),
      SubagentStatus.approval => (
        l10n.agentListStatusApproval,
        Icons.rule,
        StudioTone.warning,
      ),
      SubagentStatus.waiting => (
        l10n.agentInfoChildStatusWaiting,
        Icons.help_outline,
        StudioTone.warning,
      ),
      SubagentStatus.scheduled => (
        l10n.agentListStatusWaiting,
        Icons.schedule,
        StudioTone.neutral,
      ),
      SubagentStatus.preparing => (
        l10n.conversationActivityPreparing,
        Icons.hourglass_top,
        StudioTone.active,
      ),
      SubagentStatus.awaitingStorage => (
        l10n.agentInfoAwaitingStorage,
        Icons.save_outlined,
        StudioTone.warning,
      ),
      SubagentStatus.stopping => (
        l10n.agentInfoChildStatusStopping,
        Icons.stop_circle_outlined,
        StudioTone.neutral,
      ),
      SubagentStatus.closing => (
        l10n.agentInfoClosing,
        Icons.hourglass_bottom,
        StudioTone.neutral,
      ),
      SubagentStatus.closeFailed => (
        l10n.threadStatusCloseFailed,
        Icons.error_outline,
        StudioTone.error,
      ),
      SubagentStatus.parked => (
        l10n.acpStatusWaitingForWake,
        Icons.schedule,
        StudioTone.neutral,
      ),
      SubagentStatus.idle => (
        l10n.threadStatusIdle,
        Icons.bedtime_outlined,
        StudioTone.neutral,
      ),
      SubagentStatus.closed => (
        l10n.threadStatusClosed,
        Icons.archive_outlined,
        StudioTone.neutral,
      ),
      SubagentStatus.closeRequested => (
        l10n.agentInfoCloseRequested,
        Icons.schedule,
        StudioTone.neutral,
      ),
      SubagentStatus.unknown => (
        l10n.agentListStatusUnknown,
        Icons.help_outline,
        StudioTone.neutral,
      ),
    };
    final color = switch (tone) {
      StudioTone.error => context.colors.error,
      StudioTone.warning || StudioTone.active => Color.lerp(
        tone.indicator(context),
        context.colors.onSurface,
        context.colors.brightness == Brightness.dark ? .48 : .18,
      ),
      _ => tone.foreground(context),
    };
    return Tooltip(
      message: label,
      excludeFromSemantics: true,
      child: Row(
        mainAxisSize: MainAxisSize.min,
        spacing: 5,
        children: [
          Icon(icon, size: 15, color: color),
          Flexible(
            child: Text(
              label,
              semanticsLabel: label,
              maxLines: 1,
              overflow: TextOverflow.ellipsis,
              style: context.text.labelMedium?.copyWith(color: color),
            ),
          ),
        ],
      ),
    );
  }
}

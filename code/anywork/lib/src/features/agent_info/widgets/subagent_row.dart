import 'dart:ui' as ui;

import 'package:material_ui/material_ui.dart';

import '../../../app/theme/studio_tokens.dart';
import '../../../l10n/studio_l10n.dart';
import '../models/subagent_list_data.dart';
import 'subagent_cat.dart';

class SubagentRow extends StatelessWidget {
  const SubagentRow({
    required this.data,
    required this.first,
    required this.clock,
    required this.sheet,
    required this.onTap,
    super.key,
  });

  final SubagentRowData data;
  final bool first;
  final CatClock? clock;
  final ui.Image? sheet;
  final VoidCallback onTap;

  @override
  Widget build(BuildContext context) => Semantics(
    button: true,
    child: InkWell(
      key: ValueKey('agent-info-child-thread:${data.threadId}'),
      onTap: onTap,
      child: _MemberIdentity(
        data: data,
        clock: clock,
        sheet: sheet,
        divider: !first,
      ),
    ),
  );
}

class _MemberIdentity extends StatelessWidget {
  const _MemberIdentity({
    required this.data,
    required this.clock,
    required this.sheet,
    this.divider = false,
    this.detail = false,
  });

  final SubagentRowData data;
  final CatClock? clock;
  final ui.Image? sheet;
  final bool divider;
  final bool detail;

  @override
  Widget build(BuildContext context) => LayoutBuilder(
    builder: (context, bounds) {
      final scale = MediaQuery.textScalerOf(context).scale(14) / 14;
      final compact = bounds.maxWidth < 360 * scale;
      final size = compact ? 60.0 : 80.0;
      return Column(
        children: [
          if (divider)
            Divider(
              height: 1,
              indent: size + 22,
              endIndent: 16,
              color: context.colors.outlineVariant.withValues(alpha: .65),
            ),
          Padding(
            padding: const EdgeInsetsDirectional.fromSTEB(12, 5, 12, 5),
            child: Row(
              spacing: 10,
              children: [
                SubagentCat(
                  appearance: data.appearance,
                  action: data.action,
                  size: size,
                  sheet: sheet,
                  clock: clock,
                ),
                Expanded(child: _identity(context, compact)),
                if (!compact) _Status(data.status),
                if (!detail)
                  Icon(
                    Icons.chevron_right,
                    size: 16,
                    color: context.colors.onSurfaceVariant,
                  ),
              ],
            ),
          ),
        ],
      );
    },
  );

  Widget _identity(BuildContext context, bool compact) {
    final role = data.role.isEmpty
        ? context.l10n.agentInfoChild
        : context.roleLabel(data.role);
    final title = data.task.isEmpty || data.task == data.role
        ? role
        : data.task;
    final facts = [
      if (data.role.isNotEmpty && role != title) role,
      if (data.model case final model? when model.isNotEmpty && model != title)
        model,
    ];
    return Column(
      crossAxisAlignment: CrossAxisAlignment.start,
      spacing: 5,
      children: [
        Text(
          title,
          maxLines: detail ? null : 2,
          overflow: detail ? null : TextOverflow.ellipsis,
          style: context.text.titleSmall?.copyWith(fontWeight: FontWeight.w600),
        ),
        if (!detail && facts.isNotEmpty)
          Text(
            facts.join(' · '),
            maxLines: detail ? null : 1,
            overflow: detail ? null : TextOverflow.ellipsis,
            style: context.text.bodySmall?.copyWith(
              color: context.colors.onSurfaceVariant,
            ),
          ),
        if (compact) _Status(data.status),
      ],
    );
  }
}

class SubagentOverview extends StatelessWidget {
  const SubagentOverview({
    required this.data,
    required this.clock,
    required this.sheet,
    super.key,
  });

  final SubagentRowData data;
  final CatClock? clock;
  final ui.Image? sheet;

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
        _MemberIdentity(data: data, clock: clock, sheet: sheet, detail: true),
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
              Text(
                '${context.l10n.agentInfoUpdated} ${local.formatShortDate(date)} $time',
                style: subtle,
              ),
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
    return ConstrainedBox(
      constraints: const BoxConstraints(maxWidth: 125),
      child: Row(
        mainAxisSize: MainAxisSize.min,
        spacing: 5,
        children: [
          Icon(icon, size: 15, color: color),
          Flexible(
            child: Text(
              label,
              style: context.text.labelMedium?.copyWith(color: color),
            ),
          ),
        ],
      ),
    );
  }
}

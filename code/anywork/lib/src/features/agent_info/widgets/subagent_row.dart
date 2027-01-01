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
    required this.onEnter,
    required this.onDetails,
    this.controls,
    this.model,
    super.key,
  });

  final SubagentRowData data;
  final CatClock? clock;
  final ui.Image? sheet;

  /// 整行点击：直接进入该成员会话。当前成员不重复加载，访问受阻成员不触发。
  final VoidCallback onEnter;

  /// 行尾信息按钮：单独打开成员详情，不切换会话。
  final VoidCallback onDetails;
  final AgentRowControls? controls;

  /// 生产装配层解析出的模型（当前只有 ACP 对端上报模型）。
  ///
  /// 缺失时用目录里的模型；行本身不访问 Client，合成数据也不会触发读取。
  final String? model;

  @override
  Widget build(BuildContext context) {
    final l10n = context.l10n;
    final id = data.threadId;
    final blocked = controls?.blocked ?? false;
    final canEnter = !blocked && !data.current;
    final role = data.root
        ? l10n.rolePlanner
        : data.retired
        ? l10n.agentRoleRetired
        : _displayRole(context, agentRowRole(data.role));
    final title = data.root || data.task.isEmpty || data.task == data.role
        ? (role ?? '')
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
                    button: canEnter,
                    child: InkWell(
                      key: ValueKey('agent-enter-$id'),
                      onTap: canEnter ? onEnter : null,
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
                  key: ValueKey('agent-details-slot-$id'),
                  dimension: 36,
                  child: IconButton(
                    key: ValueKey('agent-details-$id'),
                    tooltip: '${l10n.settingsOpenDetails} · $title',
                    icon: const Icon(Icons.info_outline, size: 18),
                    visualDensity: VisualDensity.compact,
                    // 访问受阻同样不提供详情入口；恢复按钮仍独立可用。
                    onPressed: blocked ? null : onDetails,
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
    String? role,
    Widget? compactStatus,
  ) {
    final l10n = context.l10n;
    final id = data.threadId;
    final identity = data.modelIdentity;
    final modelName = (model ?? data.model)?.trim() ?? '';
    final effort = identity?.effort?.trim() ?? '';
    final isAcp = data.acpIdentity != null;
    final modelLabel = isAcp
        ? modelName
        : modelName.isEmpty
        ? l10n.delegationModelNotRecorded
        : modelName;
    final subtitle = data.root
        ? [
            if (modelName.isNotEmpty) modelName,
            if (effort.isNotEmpty) l10n.agentInfoEffortValue(effort),
          ].join(' · ')
        : isAcp
        ? acpAgentSubtitle(role: role, model: modelName, title: title) ?? ''
        : [
            if (role != null && role != title && role != modelLabel) role,
            if (modelLabel != title) modelLabel,
          ].join(' · ');
    final description = identity == null
        ? subtitle
        : [
            if (modelName.isNotEmpty && modelName != identity.model) modelName,
            if (identity.account.isNotEmpty)
              '${identity.account} / ${identity.model}'
            else
              identity.model,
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

/// 角色未知时整行不显示角色，不用协议名或占位文字补齐。
String? _displayRole(BuildContext context, String? role) =>
    role == null ? null : context.roleLabel(role);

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
      SubagentStatus.faulted => (
        l10n.agentListStatusFailed,
        Icons.error_outline,
        StudioTone.error,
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

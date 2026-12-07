import 'package:anywork_client/models.dart';
import 'package:material_ui/material_ui.dart';

import '../../../../app/theme/studio_tokens.dart';
import '../../../../l10n/studio_l10n.dart';
import '../../../../shared/studio_markdown.dart';
import '../state/timeline_connection_spec.dart';
import '../state/timeline_display_models.dart';
import '../widgets/timeline_activity_clock.dart';
import '../widgets/timeline_activity_row.dart';
import '../widgets/timeline_reasoning_view.dart';
import 'live_status_state.dart';

/// 将当前运行活动映射到顶行左侧统一的视觉指示样式（写作笔触、拉链、摆尾猫或进度环）。
TimelineActivityIndicatorStyle resolveLiveHeaderIndicatorStyle(
  ConversationActivityView? view, {
  bool displayingThinkingSummary = false,
}) {
  if (view == null) return TimelineActivityIndicatorStyle.restingCat;
  if (view.kind == ConversationActivityKind.responding) {
    return TimelineActivityIndicatorStyle.writing;
  }
  if (view.kind == ConversationActivityKind.compacting) {
    return TimelineActivityIndicatorStyle.compactingZip;
  }
  if (displayingThinkingSummary) {
    return TimelineActivityIndicatorStyle.restingCat;
  }
  if (view.kind == ConversationActivityKind.stopping) {
    return TimelineActivityIndicatorStyle.circularProgress;
  }
  return TimelineActivityIndicatorStyle.restingCat;
}

/// 实时状态栏与工作组标题共用的顶行视觉与语义规格。
///
/// 统一收口图标、指示器动画、`StudioTone` 语义色、减少动态效果降级、单行标题/Markdown 与耗时文案，
/// 避免各状态卡片和折叠工作组分别拼装不一致的 `Row`。
@immutable
final class LiveStatusHeaderSpec {
  const LiveStatusHeaderSpec({
    required this.label,
    required this.icon,
    required this.indicatorStyle,
    required this.active,
    required this.tone,
    this.iconColor,
    this.labelColor,
    this.labelWidget,
    this.meta,
    this.semanticsLabel,
    this.emphasized = false,
    this.isIssue = false,
  });

  final String label;
  final IconData? icon;
  final TimelineActivityIndicatorStyle indicatorStyle;
  final bool active;
  final StudioTone tone;
  final Color? iconColor;
  final Color? labelColor;
  final Widget? labelWidget;
  final String? meta;
  final String? semanticsLabel;
  final bool emphasized;
  final bool isIssue;

  Color resolvedIconColor(BuildContext context) =>
      iconColor ??
      (isIssue
          ? context.colors.error
          : tone == StudioTone.active || active
          ? StudioTone.active.indicator(context)
          : tone == StudioTone.neutral
          ? context.colors.onSurfaceVariant.withValues(alpha: .78)
          : tone.indicator(context));

  Color resolvedLabelColor(BuildContext context, {required bool header}) {
    if (labelColor != null) return labelColor!;
    if (!header) return context.colors.onSurfaceVariant;
    return active || emphasized
        ? context.colors.onSurface
        : context.colors.onSurfaceVariant;
  }

  /// 由后端 `ConversationActivityView` 派生统一顶行规格。
  factory LiveStatusHeaderSpec.forActivity(
    BuildContext context,
    ConversationActivityView view, {
    LiveStorageSeverity? storageSeverity,
    int? seconds,
    bool showTrailingMeta = true,
    Key? labelKey,
  }) {
    final reducedMotion = MediaQuery.maybeDisableAnimationsOf(context) ?? false;
    final baseLabel =
        view.errorMessage ?? context.conversationActivityLabel(view);
    final summary = _trimmed(view.summary);
    final thinkingThought = view.kind == ConversationActivityKind.thinking
        ? _trimmed(view.thinkingSummary)
        : null;

    final (
      IconData icon,
      StudioTone tone,
      bool active,
      TimelineActivityIndicatorStyle style,
      bool isIssue,
      bool emphasized,
    ) = switch (view.kind) {
      ConversationActivityKind.stopping => (
        Icons.stop_circle_outlined,
        StudioTone.neutral,
        !reducedMotion,
        TimelineActivityIndicatorStyle.circularProgress,
        false,
        false,
      ),
      ConversationActivityKind.awaitingApproval => (
        Icons.verified_outlined,
        StudioTone.warning,
        false,
        TimelineActivityIndicatorStyle.restingCat,
        false,
        true,
      ),
      ConversationActivityKind.awaitingInput => (
        Icons.help_outline,
        StudioTone.warning,
        false,
        TimelineActivityIndicatorStyle.restingCat,
        false,
        true,
      ),
      ConversationActivityKind.storageBlocked => _storageStyle(
        storageSeverity ?? LiveStorageSeverity.fromStorage(view.storage),
      ),
      ConversationActivityKind.responding => (
        view.kind.icon,
        StudioTone.active,
        true,
        TimelineActivityIndicatorStyle.writing,
        false,
        true,
      ),
      ConversationActivityKind.compacting => (
        view.kind.icon,
        StudioTone.active,
        true,
        TimelineActivityIndicatorStyle.compactingZip,
        false,
        false,
      ),
      ConversationActivityKind.planning => (
        view.kind.icon,
        StudioTone.active,
        true,
        TimelineActivityIndicatorStyle.restingCat,
        false,
        true,
      ),
      ConversationActivityKind.runningTool => (
        view.kind.icon,
        StudioTone.active,
        true,
        resolveLiveHeaderIndicatorStyle(view),
        false,
        true,
      ),
      ConversationActivityKind.waiting => (
        view.kind.icon,
        StudioTone.neutral,
        false,
        TimelineActivityIndicatorStyle.restingCat,
        false,
        false,
      ),
      ConversationActivityKind.idle => (
        view.kind.icon,
        StudioTone.neutral,
        false,
        TimelineActivityIndicatorStyle.restingCat,
        false,
        false,
      ),
      ConversationActivityKind.preparing ||
      ConversationActivityKind.thinking => (
        view.kind.icon,
        StudioTone.active,
        true,
        TimelineActivityIndicatorStyle.restingCat,
        false,
        false,
      ),
    };

    final runningToolSummary =
        view.kind == ConversationActivityKind.runningTool &&
            view.wait == null &&
            view.errorMessage == null
        ? (summary ??
              view.activeTools
                  .where((t) => t.state == ThreadActivityToolState.running)
                  .map((t) => _trimmed(t.summary))
                  .nonNulls
                  .lastOrNull)
        : null;

    final displayLabel = switch (view.kind) {
      ConversationActivityKind.thinking
          when thinkingThought != null && view.errorMessage == null =>
        thinkingThought,
      ConversationActivityKind.runningTool when runningToolSummary != null =>
        runningToolSummary,
      ConversationActivityKind.awaitingApproval ||
      ConversationActivityKind.awaitingInput
          when summary != null &&
              view.errorMessage == null &&
              view.wait == null =>
        '$baseLabel · $summary',
      _ => baseLabel,
    };

    final effectiveMeta = !showTrailingMeta
        ? null
        : seconds != null
        ? activityDurationLabel(
            context,
            seconds,
            kind: ActivityDurationKind.executing,
          )
        : view.kind == ConversationActivityKind.thinking &&
              view.thinkingSeconds != null
        ? activityDurationLabel(
            context,
            view.thinkingSeconds!,
            kind: ActivityDurationKind.executing,
          )
        : null;

    final semanticsLabel =
        view.errorMessage ??
        thinkingThought ??
        runningToolSummary ??
        summary ??
        baseLabel;
    final headerTextColor = active || emphasized
        ? context.colors.onSurface
        : context.colors.onSurfaceVariant;
    final labelStyle = context.text.bodySmall!.copyWith(
      color: headerTextColor,
      fontSize: TimelineActivityRow.headerFontSize,
      fontWeight: FontWeight.w500,
      height: 1.36,
    );
    final Widget? labelWidget =
        thinkingThought != null &&
            view.errorMessage == null &&
            (studioMarkdownNeedsRichRenderer(thinkingThought) ||
                thinkingThought.contains('\n') ||
                thinkingThought.contains('\r'))
        ? TimelineReasoningSummary(
            key: labelKey,
            id: 'live-activity-thinking-summary',
            text: thinkingThought,
            style: labelStyle,
            strutStyle: TimelineActivityRow.headerStrutStyle,
            inlineCodeBackgroundColor: context.colors.surfaceContainerHigh
                .withValues(alpha: .75),
          )
        : null;

    return LiveStatusHeaderSpec(
      label: displayLabel,
      icon: icon,
      indicatorStyle: style,
      active: active,
      tone: tone,
      iconColor: switch (tone) {
        StudioTone.active =>
          active ? context.statusColors.activeIndicator : null,
        StudioTone.neutral =>
          active
              ? StudioTone.neutral.indicator(context)
              : context.colors.onSurfaceVariant.withValues(alpha: .78),
        StudioTone.error => context.colors.error,
        StudioTone.brand ||
        StudioTone.success ||
        StudioTone.warning => tone.indicator(context),
      },
      labelColor: headerTextColor,
      labelWidget: labelWidget,
      meta: effectiveMeta,
      semanticsLabel: semanticsLabel,
      emphasized: emphasized,
      isIssue: isIssue,
    );
  }

  /// 由实时/历史工作组信息派生与时间线完全一致的组标题规格。
  factory LiveStatusHeaderSpec.forWorkGroup(
    BuildContext context, {
    required DisplayBlockState state,
    required bool executionPresent,
    ConversationActivityView? activity,
    String? thinkingSummary,
    int? seconds,
    Key? titleKey,
  }) {
    final live = state == DisplayBlockState.open;
    final l10n = context.l10n;

    if (!live) {
      final label = seconds == null
          ? l10n.timelineGroupRecord
          : activityDurationLabel(
              context,
              seconds,
              kind: ActivityDurationKind.worked,
            );
      return LiveStatusHeaderSpec(
        label: label,
        icon: null,
        indicatorStyle: TimelineActivityIndicatorStyle.restingCat,
        active: false,
        tone: StudioTone.neutral,
        iconColor: context.colors.onSurfaceVariant.withValues(alpha: .78),
        labelColor: context.colors.onSurfaceVariant,
        semanticsLabel: label,
        emphasized: false,
        isIssue: false,
      );
    }

    final duration = seconds == null
        ? null
        : activityDurationLabel(
            context,
            seconds,
            kind: ActivityDurationKind.executing,
          );

    if (executionPresent && activity != null) {
      final base = LiveStatusHeaderSpec.forActivity(
        context,
        activity,
        seconds: seconds,
        labelKey: titleKey,
      );
      final allowThoughtOverride = switch (activity.kind) {
        ConversationActivityKind.preparing ||
        ConversationActivityKind.thinking ||
        ConversationActivityKind.planning ||
        ConversationActivityKind.runningTool => true,
        _ => false,
      };
      final thought = allowThoughtOverride ? _trimmed(thinkingSummary) : null;
      if (thought == null) {
        final description = [
          base.label,
          if (base.meta != null) base.meta!,
        ].join('，');
        return LiveStatusHeaderSpec(
          label: base.label,
          icon: base.icon,
          indicatorStyle: base.indicatorStyle,
          active: base.active,
          tone: base.tone,
          iconColor: base.iconColor,
          labelColor: base.labelColor,
          labelWidget: base.labelWidget,
          meta: base.meta,
          semanticsLabel: description,
          emphasized: base.emphasized,
          isIssue: base.isIssue,
        );
      }

      final titleStyle = context.text.bodySmall!.copyWith(
        color: base.labelColor ?? context.colors.onSurface,
        fontSize: TimelineActivityRow.headerFontSize,
        fontWeight: FontWeight.w500,
        height: 1.36,
      );
      final Widget? labelWidget =
          studioMarkdownNeedsRichRenderer(thought) ||
              thought.contains('\n') ||
              thought.contains('\r')
          ? TimelineReasoningSummary(
              key: titleKey,
              id: 'work-header-summary',
              text: thought,
              style: titleStyle,
              strutStyle: TimelineActivityRow.headerStrutStyle,
              inlineCodeBackgroundColor: context.colors.surfaceContainerHigh
                  .withValues(alpha: .75),
            )
          : null;
      final fallbackLabel = context.conversationActivityLabel(activity);
      final description = [
        thought,
        if (thought != fallbackLabel) fallbackLabel,
        ?base.meta,
      ].join('，');
      return LiveStatusHeaderSpec(
        label: thought,
        icon: base.icon,
        indicatorStyle: TimelineActivityIndicatorStyle.restingCat,
        active: base.active,
        tone: base.tone,
        iconColor: base.iconColor,
        labelColor: titleStyle.color,
        labelWidget: labelWidget,
        meta: base.meta,
        semanticsLabel: description,
        emphasized: base.emphasized,
        isIssue: base.isIssue,
      );
    }

    final fallback = l10n.timelineGroupRecord;
    final description = [fallback, ?duration].join('，');
    return LiveStatusHeaderSpec(
      label: fallback,
      icon: Icons.work_outline,
      indicatorStyle: TimelineActivityIndicatorStyle.restingCat,
      active: false,
      tone: StudioTone.neutral,
      iconColor: context.colors.onSurfaceVariant.withValues(alpha: .78),
      labelColor: context.colors.onSurfaceVariant,
      meta: duration,
      semanticsLabel: description,
      emphasized: false,
      isIssue: false,
    );
  }

  static (
    IconData,
    StudioTone,
    bool,
    TimelineActivityIndicatorStyle,
    bool,
    bool,
  )
  _storageStyle(LiveStorageSeverity severity) => switch (severity) {
    LiveStorageSeverity.resumeReady => (
      Icons.check_circle_outline,
      StudioTone.success,
      false,
      TimelineActivityIndicatorStyle.restingCat,
      false,
      true,
    ),
    LiveStorageSeverity.fault => (
      Icons.error_outline,
      StudioTone.error,
      false,
      TimelineActivityIndicatorStyle.restingCat,
      true,
      true,
    ),
    LiveStorageSeverity.pressure => (
      Icons.storage_outlined,
      StudioTone.warning,
      false,
      TimelineActivityIndicatorStyle.restingCat,
      false,
      true,
    ),
    LiveStorageSeverity.resumeRequired => (
      Icons.sync_problem_outlined,
      StudioTone.warning,
      false,
      TimelineActivityIndicatorStyle.restingCat,
      false,
      true,
    ),
    LiveStorageSeverity.paused => (
      Icons.pause_circle_outline,
      StudioTone.neutral,
      false,
      TimelineActivityIndicatorStyle.restingCat,
      false,
      false,
    ),
  };

  factory LiveStatusHeaderSpec.forReconnecting(
    BuildContext context,
    String? detail, {
    int? attempt,
    int? maxAttempts,
    String? transport,
    String? fallbackTransport,
    String? reasonKind,
    String? metaOverride,
    int? seconds,
  }) {
    final l10n = context.l10n;
    final colors = context.colors;
    final statusColors = context.statusColors;
    final hasAttempt = attempt != null && attempt > 0;
    final isModelRecovery =
        hasAttempt ||
        (maxAttempts != null && maxAttempts > 0) ||
        transport != null ||
        fallbackTransport != null ||
        reasonKind != null;
    final label = isModelRecovery
        ? l10n.liveStatusModelReconnectingTitle
        : l10n.liveStatusConnectionReconnecting;
    final transportLabel = TimelineConnectionSpec.transportTransitionLabel(
      transport,
      fallbackTransport,
    );
    final attemptLabel = hasAttempt
        ? (maxAttempts != null && maxAttempts > 0
              ? l10n.timelineConnectionPillAttemptProgress(attempt, maxAttempts)
              : l10n.timelineConnectionAttemptSingle(attempt))
        : null;
    final reasonSummary =
        TimelineConnectionSpec.localizedReasonKind(l10n, reasonKind) ??
        (isModelRecovery ? null : _trimmed(detail));
    final trimmedDetail = _trimmed(detail);
    final meta =
        metaOverride ??
        (seconds != null
            ? TimelineConnectionSpec.formatConnectionDuration(
                l10n,
                seconds * 1000,
              )
            : null);
    final summaryParts = <String>[
      label,
      ?attemptLabel,
      ?transportLabel,
      ?reasonSummary,
      if (isModelRecovery && trimmedDetail != null) trimmedDetail,
      ?meta,
    ];
    final summaryText = summaryParts.join(' · ');
    final warningColor = StudioTone.warning.indicator(context);

    final labelWidget = Row(
      mainAxisSize: MainAxisSize.min,
      crossAxisAlignment: CrossAxisAlignment.center,
      children: [
        Flexible(
          fit: FlexFit.loose,
          flex: 2,
          child: Text(
            label,
            maxLines: 1,
            overflow: TextOverflow.ellipsis,
            strutStyle: TimelineActivityRow.headerStrutStyle,
            style: context.text.bodyMedium?.copyWith(
              fontSize: TimelineActivityRow.headerFontSize,
              fontWeight: FontWeight.w500,
              color: colors.onSurface,
            ),
          ),
        ),
        if (attemptLabel != null) ...[
          const SizedBox(width: 8),
          _LiveReconnectPill(
            label: attemptLabel,
            backgroundColor: statusColors.warningContainer.withValues(
              alpha: 0.72,
            ),
            borderColor: statusColors.warning.withValues(alpha: 0.3),
            foregroundColor: statusColors.warning,
          ),
        ],
        if (transportLabel != null) ...[
          const SizedBox(width: 6),
          _LiveReconnectPill(
            label: transportLabel,
            backgroundColor: colors.surfaceContainerHigh.withValues(
              alpha: 0.72,
            ),
            borderColor: colors.outlineVariant.withValues(alpha: 0.45),
            foregroundColor: colors.onSurfaceVariant,
          ),
        ],
        if (reasonSummary != null) ...[
          const SizedBox(width: 8),
          Flexible(
            fit: FlexFit.loose,
            flex: 2,
            child: Text(
              '· $reasonSummary',
              maxLines: 1,
              overflow: TextOverflow.ellipsis,
              strutStyle: TimelineActivityRow.headerStrutStyle,
              style: context.text.bodySmall?.copyWith(
                fontSize: TimelineActivityRow.headerMetaFontSize,
                color: colors.onSurfaceVariant,
              ),
            ),
          ),
        ],
      ],
    );

    return LiveStatusHeaderSpec(
      label: label,
      icon: Icons.sync_outlined,
      indicatorStyle: TimelineActivityIndicatorStyle.circularProgress,
      active: !(MediaQuery.maybeDisableAnimationsOf(context) ?? false),
      tone: StudioTone.warning,
      iconColor: warningColor,
      labelWidget: labelWidget,
      meta: meta,
      semanticsLabel: summaryText,
      emphasized: true,
    );
  }

  static String? _trimmed(String? value) {
    final trimmed = value?.trim();
    return trimmed != null && trimmed.isNotEmpty ? trimmed : null;
  }
}

class _LiveReconnectPill extends StatelessWidget {
  const _LiveReconnectPill({
    required this.label,
    required this.backgroundColor,
    required this.borderColor,
    required this.foregroundColor,
  });

  final String label;
  final Color backgroundColor;
  final Color borderColor;
  final Color foregroundColor;

  @override
  Widget build(BuildContext context) => DecoratedBox(
    decoration: BoxDecoration(
      color: backgroundColor,
      borderRadius: BorderRadius.circular(StudioRadii.pill),
      border: Border.all(color: borderColor),
    ),
    child: Padding(
      padding: const EdgeInsets.symmetric(horizontal: 7, vertical: 1),
      child: Text(
        label,
        maxLines: 1,
        style: context.text.labelSmall?.copyWith(
          fontSize: 11.5,
          fontWeight: FontWeight.w500,
          color: foregroundColor,
          height: 1.25,
        ),
      ),
    ),
  );
}

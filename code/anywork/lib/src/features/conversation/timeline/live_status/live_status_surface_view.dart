import 'dart:async';

import 'package:anywork_client/models.dart';
import 'package:material_ui/material_ui.dart';

import '../../../../app/theme/studio_tokens.dart';
import '../../../../l10n/studio_l10n.dart';
import '../connectors/interaction_details_connector.dart';
import '../state/chat_item_presentation.dart';
import '../tools/tool_item_adapter.dart';
import '../tools/tool_item_registry.dart';
import '../widgets/conversation_activity_bar.dart';
import '../widgets/conversation_activity_viewport.dart';
import '../widgets/conversation_current_views.dart';
import '../widgets/conversation_task_activity_view.dart';
import '../widgets/timeline_activity_clock.dart';
import '../widgets/timeline_activity_row.dart';
import '../widgets/timeline_activity_section.dart';
import '../widgets/timeline_markdown.dart';
import '../widgets/timeline_reasoning_view.dart';
import '../widgets/timeline_work_group_shell.dart';
import '../work_group/items/tool_member_item.dart';
import '../work_group/work_group_members_view.dart';
import 'live_status_state.dart';
import 'live_status_header_spec.dart';

/// 实时状态栏唯一纯 UI 表面：直接消费扁平单状态 [LiveStatusState]。
///
/// 采用概念稿对齐的轻量卡片几何（固定 `32×32` 左侧图标槽与表格式等宽计时），
/// 用布局区分思考、工具折叠列表、文本流输出与异常状态，杜绝二级副标题与重复堆叠行。
class LiveStatusSurfaceView extends StatelessWidget {
  const LiveStatusSurfaceView({
    required this.state,
    this.viewportKey,
    this.liveWorkInitiallyExpanded = false,
    this.now,
    this.bodyBuilder,
    this.attachmentBuilder,
    this.activity,
    super.key,
  });

  final LiveStatusState state;
  final Key? viewportKey;
  final bool liveWorkInitiallyExpanded;
  final DateTime Function()? now;
  final Widget Function(String id, String text)? bodyBuilder;
  final Widget Function(ChatItemPresentation item)? attachmentBuilder;
  final ConversationActivityView? activity;

  @override
  Widget build(BuildContext context) {
    final current = activity;
    final hasTasks = current?.activeTools.isNotEmpty ?? false;
    final parked =
        current != null &&
        (current.kind == ConversationActivityKind.waiting ||
            current.kind == ConversationActivityKind.idle) &&
        (state is LiveStatusWorkingState ||
            state is LiveStatusHidden ||
            state is LiveStatusStreamingState);
    final phase = parked
        ? _ActivityPhaseHeader(activity: current)
        : _buildPhase(context);
    if (!hasTasks) return phase;
    // The same active collection survives model streaming, Turn completion and
    // interaction presentation. No task list is retained by the Flutter view.
    final members = switch (state) {
      LiveStatusWorkingState(:final items) => items,
      _ => const <WorkGroupMember>[],
    };
    return ConversationActivityViewport(
      key: viewportKey,
      child: Column(
        mainAxisSize: MainAxisSize.min,
        crossAxisAlignment: CrossAxisAlignment.stretch,
        children: [
          phase,
          ConversationActivityBar(
            children: [
              ConversationTaskActivityView(
                activity: current!,
                members: members,
                now: now,
              ),
            ],
          ),
        ],
      ),
    );
  }

  Widget _buildPhase(BuildContext context) => switch (state) {
    LiveStatusHidden() => const SizedBox.shrink(),
    LiveStatusChildInteractionState(:final interactionId, :final payload) =>
      ConversationActivityViewport(
        key: viewportKey,
        child: ReadOnlyInteractionDetails(
          key: ValueKey(interactionId),
          id: interactionId,
          payload: payload,
        ),
      ),
    final LiveStatusWorkingState working => ConversationActivityBar(
      key: viewportKey,
      children: [
        _WorkingCard(
          key: ValueKey(('live-work', working.threadId)),
          working: (activity?.activeTools.isEmpty ?? true)
              ? working
              : LiveStatusWorkingState(
                  threadId: working.threadId,
                  items: working.items
                      .where((item) => item is! WorkGroupToolCall)
                      .toList(),
                  reasoningPreview: working.reasoningPreview,
                  startedAtMs: working.startedAtMs,
                ),
          initiallyExpanded: liveWorkInitiallyExpanded,
          now: now,
          bodyBuilder: bodyBuilder,
          attachmentBuilder: attachmentBuilder,
        ),
      ],
    ),
    final LiveStatusStreamingState streaming => ConversationActivityViewport(
      key: viewportKey,
      child: ConversationActivityBar(
        children: [
          Flexible(
            key: ValueKey(('live-streaming', streaming.itemId)),
            fit: FlexFit.loose,
            child: ConversationResponseView(
              startedAt: streaming.startedAtMs == null
                  ? null
                  : streaming.startedAtMs! ~/ 1000,
              now: now,
              child: ConversationCurrentWindowView(
                id: streaming.itemId,
                text: streaming.text,
              ),
            ),
          ),
        ],
      ),
    ),
    final LiveStatusCompactingState compacting => _SingleStatusCard(
      viewportKey: viewportKey,
      contentKey: const ValueKey('live-compacting'),
      child: _CompactingRow(compacting: compacting, now: now),
    ),
    final LiveStatusReconnectingState reconnecting => _SingleStatusCard(
      viewportKey: viewportKey,
      contentKey: const ValueKey('live-reconnecting'),
      child: _ReconnectingRow(reconnecting: reconnecting, now: now),
    ),
    final LiveStatusStoppingState stopping => _SingleStatusCard(
      viewportKey: viewportKey,
      contentKey: const ValueKey('live-stopping'),
      child: _StoppingRow(stopping: stopping, now: now),
    ),
    final LiveStatusAlertState alert => _SingleStatusCard(
      viewportKey: viewportKey,
      contentKey: ValueKey(('live-alert', alert.kind)),
      child: _AlertRow(alert: alert),
    ),
  };
}

class _ActivityPhaseHeader extends StatelessWidget {
  const _ActivityPhaseHeader({required this.activity});

  final ConversationActivityView activity;

  @override
  Widget build(BuildContext context) {
    final spec = LiveStatusHeaderSpec.forActivity(context, activity);
    return ConversationActivityBar(
      children: [
        TimelineActivityRow(
          label: spec.label,
          icon: spec.icon,
          iconColor: spec.iconColor,
          labelColor: spec.labelColor,
          active: spec.active,
          indicatorStyle: spec.indicatorStyle,
          header: true,
          expandable: false,
        ),
      ],
    );
  }
}

class _SingleStatusCard extends StatelessWidget {
  const _SingleStatusCard({
    required this.viewportKey,
    required this.contentKey,
    required this.child,
  });

  final Key? viewportKey;
  final Key contentKey;
  final Widget child;

  @override
  Widget build(BuildContext context) => ConversationActivityViewport(
    key: viewportKey,
    child: ConversationActivityBar(
      children: [
        Flexible(
          key: contentKey,
          fit: FlexFit.loose,
          child: TimelineActivitySection(header: child),
        ),
      ],
    ),
  );
}

class _WorkingCard extends StatelessWidget {
  const _WorkingCard({
    required this.working,
    required this.initiallyExpanded,
    required this.now,
    required this.bodyBuilder,
    required this.attachmentBuilder,
    super.key,
  });

  final LiveStatusWorkingState working;
  final bool initiallyExpanded;
  final DateTime Function()? now;
  final Widget Function(String id, String text)? bodyBuilder;
  final Widget Function(ChatItemPresentation item)? attachmentBuilder;

  static Widget _defaultBodyBuilder(String id, String text) => TimelineMarkdown(
    id: id,
    text: text,
    onLink: (_) {},
    isSafeLink: (_) => false,
    imageBuilder: (_, url) => Text(url),
  );

  @override
  Widget build(BuildContext context) {
    if (working.items.isEmpty) {
      return TimelineActivitySection(
        header: _buildHeader(context, expanded: false, expandable: false),
      );
    }

    final effectiveBodyBuilder = bodyBuilder ?? _defaultBodyBuilder;
    return TimelineWorkGroupShell(
      scrollBody: true,
      railInset: 15.5,
      railContentInset: 25.5,
      initiallyExpanded: initiallyExpanded,
      disclosureKey: ValueKey('live-work-disclosure:${working.threadId}'),
      headerBuilder: (context, expanded) =>
          _buildHeader(context, expanded: expanded, expandable: true),
      bodyBuilder: (context) => WorkGroupMembersView(
        members: working.items,
        isLive: true,
        now: now,
        bodyBuilder: effectiveBodyBuilder,
        attachmentBuilder: attachmentBuilder,
      ),
    );
  }

  Widget _buildHeader(
    BuildContext context, {
    required bool expanded,
    required bool expandable,
  }) {
    final reducedMotion = MediaQuery.maybeDisableAnimationsOf(context) ?? false;
    return TimelineActivityClock(
      startedAtMillis: working.startedAtMs,
      running: true,
      now: now,
      builder: (context, seconds) {
        final duration = seconds == null
            ? null
            : activityDurationLabel(
                context,
                seconds,
                kind: ActivityDurationKind.executing,
              );
        final preview = working.reasoningPreview?.trim();
        final hasSummary = preview != null && preview.isNotEmpty;
        final fallbackTitle = expandable
            ? context.l10n.timelineActivityTitle
            : context.l10n.timelineReasoningActive;
        final titleStyle = context.text.bodySmall!.copyWith(
          color: context.colors.onSurface,
          fontSize: TimelineActivityRow.headerFontSize,
          fontWeight: FontWeight.w500,
          height: 1.36,
        );

        final String label;
        final Widget? labelWidget;
        if (hasSummary) {
          final plain = timelineMarkdownPlainText(preview);
          label = plain.isEmpty ? fallbackTitle : plain;
          labelWidget = TimelineReasoningSummary(
            key: ValueKey('live-work-summary:${working.threadId}'),
            id: 'live-work-summary',
            text: preview,
            style: titleStyle,
            strutStyle: TimelineActivityRow.headerStrutStyle,
            inlineCodeBackgroundColor: context.colors.surfaceContainerHigh
                .withValues(alpha: .75),
          );
        } else {
          label = _activeToolHeadline(context) ?? fallbackTitle;
          labelWidget = null;
        }

        final indicator = working.hasRunningCommand && !hasSummary
            ? TimelineActivityIndicatorStyle.circularProgress
            : TimelineActivityIndicatorStyle.restingCat;
        return TimelineActivityRow(
          key: ValueKey('live-work-header:${working.threadId}'),
          label: label,
          labelWidget: labelWidget,
          labelColor: titleStyle.color,
          icon: Icons.psychology_outlined,
          iconColor: StudioTone.active.indicator(context),
          indicatorStyle: indicator,
          active: !reducedMotion,
          emphasized: true,
          header: true,
          expandable: expandable,
          expanded: expanded,
          meta: duration,
          metaKey: const ValueKey('conversation-activity-trailing-meta'),
          semanticsLabel: duration == null ? label : '$label，$duration',
        );
      },
    );
  }

  String? _activeToolHeadline(BuildContext context) {
    final activeTool = working.items
        .whereType<WorkGroupToolCall>()
        .where((tool) => isLiveToolActive(tool.status))
        .lastOrNull;
    if (activeTool == null) return null;
    final tool = workGroupToolPresentationFromMember(activeTool, isLive: true);
    final adapter = timelineToolItemRegistry.resolveForPresentation(tool);
    final controller = adapter.createController(tool);
    try {
      final summary = adapter.buildRowSummary(
        TimelineToolItemContext(
          buildContext: context,
          l10n: context.l10n,
          item: tool,
          controller: controller,
        ),
      );
      final trimmed = summary.label.trim();
      return trimmed.isEmpty ? null : trimmed;
    } finally {
      controller.dispose();
    }
  }
}

class _CompactingRow extends StatelessWidget {
  const _CompactingRow({required this.compacting, required this.now});

  final LiveStatusCompactingState compacting;
  final DateTime Function()? now;

  @override
  Widget build(BuildContext context) {
    final reducedMotion = MediaQuery.maybeDisableAnimationsOf(context) ?? false;
    final label = context.l10n.conversationActivityCompacting;
    return TimelineActivityClock(
      startedAtMillis: compacting.startedAtMs,
      running: true,
      now: now,
      builder: (context, seconds) {
        final duration = seconds == null
            ? null
            : activityDurationLabel(
                context,
                seconds,
                kind: ActivityDurationKind.elapsed,
              );
        return TimelineActivityRow(
          label: label,
          icon: Icons.compress_outlined,
          iconColor: StudioTone.active.indicator(context),
          indicatorStyle: TimelineActivityIndicatorStyle.compactingZip,
          active: !reducedMotion,
          emphasized: true,
          header: true,
          expandable: false,
          meta: duration,
          metaKey: const ValueKey('conversation-activity-trailing-meta'),
          semanticsLabel: duration == null ? label : '$label，$duration',
        );
      },
    );
  }
}

class _ReconnectingRow extends StatelessWidget {
  const _ReconnectingRow({required this.reconnecting, required this.now});

  final LiveStatusReconnectingState reconnecting;
  final DateTime Function()? now;

  @override
  Widget build(BuildContext context) {
    final reducedMotion = MediaQuery.maybeDisableAnimationsOf(context) ?? false;
    final l10n = context.l10n;
    final label = reconnecting.maxAttempts > 0
        ? l10n.liveStatusModelReconnecting(
            reconnecting.attempt,
            reconnecting.maxAttempts,
          )
        : l10n.liveStatusConnectionReconnecting;
    return _RetryCountdown(
      retryAfterMs: reconnecting.retryAfterMs,
      now: now,
      builder: (context, seconds) {
        final retryMeta = seconds == null
            ? null
            : l10n.timelineRetryAfterSeconds('$seconds');
        return TimelineActivityRow(
          label: label,
          icon: Icons.sync_outlined,
          iconColor: StudioTone.warning.indicator(context),
          indicatorStyle: TimelineActivityIndicatorStyle.circularProgress,
          active: !reducedMotion,
          emphasized: true,
          header: true,
          expandable: false,
          meta: retryMeta,
          metaKey: const ValueKey('conversation-activity-trailing-meta'),
          semanticsLabel: {
            label,
            if (reconnecting.message.trim().isNotEmpty)
              reconnecting.message.trim(),
            ?retryMeta,
          }.join('\n'),
        );
      },
    );
  }
}

class _StoppingRow extends StatelessWidget {
  const _StoppingRow({required this.stopping, required this.now});

  final LiveStatusStoppingState stopping;
  final DateTime Function()? now;

  @override
  Widget build(BuildContext context) {
    final reducedMotion = MediaQuery.maybeDisableAnimationsOf(context) ?? false;
    final label = context.l10n.conversationActivityStopping;
    return TimelineActivityClock(
      startedAtMillis: stopping.startedAtMs,
      running: true,
      now: now,
      builder: (context, seconds) {
        final duration = seconds == null
            ? null
            : activityDurationLabel(
                context,
                seconds,
                kind: ActivityDurationKind.elapsed,
              );
        return TimelineActivityRow(
          label: label,
          icon: Icons.stop_circle_outlined,
          iconColor: StudioTone.warning.indicator(context),
          indicatorStyle: TimelineActivityIndicatorStyle.circularProgress,
          active: !reducedMotion,
          emphasized: true,
          header: true,
          expandable: false,
          meta: duration,
          metaKey: const ValueKey('conversation-activity-trailing-meta'),
          semanticsLabel: duration == null ? label : '$label，$duration',
        );
      },
    );
  }
}

class _AlertRow extends StatelessWidget {
  const _AlertRow({required this.alert});

  final LiveStatusAlertState alert;

  @override
  Widget build(BuildContext context) {
    final l10n = context.l10n;
    final detail = alert.detail;
    final (label, icon, iconColor, labelColor, isIssue) = switch (alert.kind) {
      LiveAlertKind.approval => (
        detail ?? l10n.statusInteractionToolApproval,
        Icons.verified_outlined,
        StudioTone.warning.indicator(context),
        context.colors.onSurface,
        false,
      ),
      LiveAlertKind.storageReady => (
        l10n.conversationActivityResumeReady,
        Icons.check_circle_outline,
        StudioTone.success.indicator(context),
        context.colors.onSurface,
        false,
      ),
      LiveAlertKind.storageWarning => (
        detail ??
            (alert.storage?.pressurePaused == true
                ? l10n.conversationActivityStoragePressure
                : alert.storage?.resumeRequired == true
                ? l10n.conversationActivityResumeRequired
                : l10n.conversationActivitySavePaused),
        alert.storage?.pressurePaused == true
            ? Icons.storage_outlined
            : alert.storage?.resumeRequired == true
            ? Icons.sync_problem_outlined
            : Icons.pause_circle_outline,
        StudioTone.warning.indicator(context),
        context.colors.onSurface,
        false,
      ),
      LiveAlertKind.storageFault => (
        detail ?? l10n.conversationActivitySaveFailed,
        Icons.error_outline,
        context.colors.error,
        context.colors.error,
        true,
      ),
      LiveAlertKind.disconnected => (
        detail ?? l10n.liveStatusConnectionDisconnected,
        Icons.cloud_off_outlined,
        context.colors.error,
        context.colors.error,
        true,
      ),
      LiveAlertKind.error => (
        detail ?? l10n.conversationActivityAttentionDefault,
        Icons.error_outline,
        context.colors.error,
        context.colors.error,
        true,
      ),
    };

    return TimelineActivityRow(
      label: label,
      icon: icon,
      iconColor: iconColor,
      labelColor: labelColor,
      isIssue: isIssue,
      active: false,
      emphasized: true,
      header: true,
      expandable: false,
      semanticsLabel: label,
    );
  }
}

class _RetryCountdown extends StatefulWidget {
  const _RetryCountdown({
    required this.retryAfterMs,
    required this.now,
    required this.builder,
  });

  final int? retryAfterMs;
  final DateTime Function()? now;
  final Widget Function(BuildContext context, int? seconds) builder;

  @override
  State<_RetryCountdown> createState() => _RetryCountdownState();
}

class _RetryCountdownState extends State<_RetryCountdown> {
  Timer? _timer;
  DateTime? _targetAt;

  DateTime _currentTime() => widget.now?.call() ?? DateTime.now();

  @override
  void initState() {
    super.initState();
    _resetTarget();
  }

  @override
  void didUpdateWidget(covariant _RetryCountdown oldWidget) {
    super.didUpdateWidget(oldWidget);
    if (oldWidget.retryAfterMs != widget.retryAfterMs) {
      _resetTarget();
    }
  }

  void _resetTarget() {
    _timer?.cancel();
    _timer = null;
    final delayMs = widget.retryAfterMs;
    if (delayMs == null || delayMs <= 0) {
      _targetAt = null;
      return;
    }
    _targetAt = _currentTime().add(Duration(milliseconds: delayMs));
    _timer = Timer.periodic(const Duration(seconds: 1), (_) {
      if (!mounted) return;
      if (_remainingSeconds() <= 0) {
        _timer?.cancel();
        _timer = null;
      }
      setState(() {});
    });
  }

  int _remainingSeconds() {
    final target = _targetAt;
    if (target == null) return 0;
    final remainingMs = target.difference(_currentTime()).inMilliseconds;
    if (remainingMs <= 0) return 0;
    return (remainingMs / 1000).ceil();
  }

  @override
  void dispose() {
    _timer?.cancel();
    super.dispose();
  }

  @override
  Widget build(BuildContext context) {
    final seconds = _targetAt == null ? null : _remainingSeconds();
    return widget.builder(context, seconds);
  }
}

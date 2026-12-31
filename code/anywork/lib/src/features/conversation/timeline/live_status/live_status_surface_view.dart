import 'dart:async';

import 'package:anywork_client/models.dart' show ConversationActivityKind;

import 'package:material_ui/material_ui.dart';

import '../../../../app/theme/studio_tokens.dart';
import '../../../../l10n/studio_l10n.dart';
import '../../../../shared/studio_markdown.dart';
import '../state/chat_item_presentation.dart';
import '../state/timeline_connection_spec.dart';
import '../widgets/conversation_activity_bar.dart';
import '../widgets/conversation_activity_viewport.dart';
import '../widgets/conversation_current_views.dart';
import '../widgets/timeline_activity_clock.dart';
import '../widgets/timeline_activity_row.dart';
import '../widgets/timeline_activity_section.dart';
import '../widgets/timeline_connection_strip.dart';
import '../widgets/timeline_reasoning_view.dart';
import '../widgets/timeline_work_group_shell.dart';
import '../work_group/work_group_members_view.dart';
import '../widgets/work_group_activity_header.dart';
import 'live_status_header_spec.dart';
import 'live_status_state.dart';

/// 实时状态栏唯一纯 UI 表面：直接消费 7 态互斥 [LiveStatusState]。
///
/// 任意时刻底栏最多只呈现一张卡片；思考与工作组（含运行中命令与程序）统一由
/// `_WorkingCard` 承载，展开后经增量列表局部刷新成员行。
class LiveStatusSurfaceView extends StatelessWidget {
  const LiveStatusSurfaceView({
    required this.state,
    this.viewportKey,
    this.liveWorkInitiallyExpanded = false,
    this.now,
    this.bodyBuilder,
    this.attachmentBuilder,
    super.key,
  });

  final LiveStatusState state;
  final Key? viewportKey;
  final bool liveWorkInitiallyExpanded;
  final DateTime Function()? now;
  final Widget Function(String id, String text)? bodyBuilder;
  final Widget Function(ChatItemPresentation item)? attachmentBuilder;

  @override
  Widget build(BuildContext context) => switch (state) {
    LiveStatusHidden() => const SizedBox.shrink(),
    final LiveStatusWorkingState working => ConversationActivityBar(
      key: viewportKey,
      children: [
        _WorkingCard(
          key: ValueKey(('live-work', working.threadId)),
          working: working,
          initiallyExpanded: liveWorkInitiallyExpanded,
          now: now,
          bodyBuilder: bodyBuilder,
          attachmentBuilder: attachmentBuilder,
        ),
      ],
    ),
    // The streaming shell is a preview, not an archive window. Tool windows
    // in the working shell take part in the lease-local handoff.
    final LiveStatusStreamingState streaming => ConversationActivityViewport(
      key: viewportKey,
      child: ConversationActivityBar(
        children: [
          Flexible(
            key: ValueKey(('live-streaming', streaming.itemId)),
            fit: FlexFit.loose,
            child: ConversationResponseView(
              steering: streaming.steering,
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
    final LiveStatusReconnectingState reconnecting =>
      ConversationActivityViewport(
        key: viewportKey,
        child: ConversationActivityBar(
          children: [
            Flexible(
              key: const ValueKey('live-reconnecting'),
              fit: FlexFit.loose,
              child: _ReconnectingRow(reconnecting: reconnecting, now: now),
            ),
          ],
        ),
      ),
    final LiveStatusStoppingState stopping => _SingleStatusCard(
      viewportKey: viewportKey,
      contentKey: const ValueKey('live-stopping'),
      child: _StoppingRow(stopping: stopping, now: now),
    ),
    final LiveStatusStorageBlockedState blocked => _SingleStatusCard(
      viewportKey: viewportKey,
      contentKey: ValueKey(('live-storage-blocked', blocked.severity)),
      child: _StorageBlockedRow(blocked: blocked),
    ),
  };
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

  static Widget _defaultBodyBuilder(String id, String text) =>
      StudioMarkdown(id: id, text: text);

  @override
  Widget build(BuildContext context) {
    final effectiveBodyBuilder = bodyBuilder ?? _defaultBodyBuilder;
    final expandable = working.items.isNotEmpty;
    return TimelineWorkGroupShell(
      key: ValueKey(('live-work-shell', working.threadId)),
      expandable: expandable,
      bodyIsScrollable: true,
      railInset: 15.5,
      railContentInset: 25.5,
      initiallyExpanded: initiallyExpanded,
      disclosureKey: ValueKey('live-work-disclosure:${working.threadId}'),
      storageKey: PageStorageKey('live-work-expanded:${working.threadId}'),
      headerBuilder: (context, expanded) =>
          _buildHeader(context, expanded: expanded, expandable: expandable),
      bodyBuilder: (context) => WorkGroupMembersView(
        members: working.items,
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
    return TimelineActivityClock(
      // Both durations stay bound to their own start; the shared clock ticks
      // whenever either authoritative timestamp exists.
      startedAtMillis: working.startedAtMs ?? working.waitingApiStartedAtMs,
      running: true,
      now: now,
      builder: (context, seconds) {
        final duration = working.startedAtMs == null || seconds == null
            ? null
            : activityDurationLabel(
                context,
                seconds,
                kind: ActivityDurationKind.executing,
              );
        final preview = working.reasoningPreview?.trim();
        final hasSummary = preview != null && preview.isNotEmpty;
        final waitingApiStartedAtMs = working.waitingApiStartedAtMs;
        final waitingApiElapsedMs = waitingApiStartedAtMs == null
            ? null
            : (now?.call() ?? DateTime.now()).millisecondsSinceEpoch -
                  waitingApiStartedAtMs;
        final waitingApiTimedOut =
            working.activityKind == ConversationActivityKind.waitingApi &&
            waitingApiElapsedMs != null &&
            waitingApiElapsedMs >= const Duration(seconds: 60).inMilliseconds;
        final formattedWaitingDuration = waitingApiTimedOut
            ? TimelineConnectionSpec.formatConnectionDuration(
                context.l10n,
                waitingApiElapsedMs,
              )
            : null;
        final waitingDuration = formattedWaitingDuration == null
            ? null
            : context.l10n.conversationActivityWaitingDuration(
                formattedWaitingDuration,
              );
        final canShowSummaryWhileWaitingApi =
            waitingApiElapsedMs != null &&
            waitingApiElapsedMs >= 0 &&
            waitingApiElapsedMs < const Duration(seconds: 60).inMilliseconds;
        final phaseTitle = working.waitingForEvent
            ? context.l10n.timelineToolStateWaiting
            : switch (working.activityKind) {
                ConversationActivityKind.waitingApi
                    when !hasSummary || !canShowSummaryWhileWaitingApi =>
                  context.l10n.conversationActivityWaitingApi,
                ConversationActivityKind.waitingApi => null,
                ConversationActivityKind.steering =>
                  context.l10n.conversationActivitySteering,
                ConversationActivityKind.preparing =>
                  context.l10n.conversationActivityPreparing,
                _ => null,
              };
        final fallbackTitle =
            phaseTitle ?? context.l10n.timelineReasoningActive;
        final displaySummary = hasSummary && phaseTitle == null;
        final plain = displaySummary ? timelineMarkdownPlainText(preview) : '';
        final label = displaySummary && plain.isNotEmpty
            ? plain
            : fallbackTitle;
        final metaParts = <String>[?waitingDuration, ?duration];
        return WorkGroupActivityHeader(
          key: ValueKey('live-work-header:${working.threadId}'),
          label: label,
          labelWidget: displaySummary && plain.isNotEmpty
              ? TimelineReasoningSummary(
                  key: ValueKey('live-work-summary:${working.threadId}'),
                  id: 'live-work-summary',
                  text: preview,
                  style: TimelineActivityRow.headerLabelStyle(context),
                  strutStyle: TimelineActivityRow.headerStrutStyle,
                )
              : null,
          semanticsLabel: [label, ...metaParts].join('，'),
          icon: Icons.psychology_outlined,
          iconColor: StudioTone.active.indicator(context),
          expandable: expandable,
          expanded: expanded,
          meta: metaParts.isEmpty ? null : metaParts.join(' · '),
          metaKey: const ValueKey('conversation-activity-trailing-meta'),
        );
      },
    );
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

class _ReconnectingRow extends StatefulWidget {
  const _ReconnectingRow({required this.reconnecting, required this.now});

  final LiveStatusReconnectingState reconnecting;
  final DateTime Function()? now;

  @override
  State<_ReconnectingRow> createState() => _ReconnectingRowState();
}

class _ReconnectingRowState extends State<_ReconnectingRow> {
  bool _expanded = false;

  @override
  Widget build(BuildContext context) {
    final l10n = context.l10n;
    final reconnecting = widget.reconnecting;
    final hasAttempt = reconnecting.attempt > 0;
    final isModelRecovery =
        hasAttempt ||
        reconnecting.maxAttempts > 0 ||
        reconnecting.transport != null ||
        reconnecting.fallbackTransport != null ||
        reconnecting.reasonKind != null;
    final details = isModelRecovery
        ? TimelineConnectionSpec.buildLiveDetails(
            l10n,
            transport: reconnecting.transport,
            fallbackTransport: reconnecting.fallbackTransport,
            attempt: hasAttempt ? reconnecting.attempt : null,
            maxAttempts: reconnecting.maxAttempts > 0
                ? reconnecting.maxAttempts
                : null,
            reasonKind: reconnecting.reasonKind,
          )
        : const <TimelineConnectionKv>[];
    final trimmedMessage = reconnecting.message.trim();
    final rawDiagnostic = isModelRecovery && trimmedMessage.isNotEmpty
        ? trimmedMessage
        : null;
    final hasExpandable = details.isNotEmpty || rawDiagnostic != null;

    Widget buildWithMeta({String? metaOverride, int? seconds}) {
      final spec = LiveStatusHeaderSpec.forReconnecting(
        context,
        reconnecting.message,
        attempt: hasAttempt ? reconnecting.attempt : null,
        maxAttempts: reconnecting.maxAttempts > 0
            ? reconnecting.maxAttempts
            : null,
        transport: reconnecting.transport,
        fallbackTransport: reconnecting.fallbackTransport,
        reasonKind: reconnecting.reasonKind,
        metaOverride: metaOverride,
        seconds: seconds,
      );
      final headerRow = TimelineActivityRow(
        label: spec.label,
        icon: spec.icon,
        iconColor: spec.iconColor,
        labelColor: spec.labelColor,
        indicatorStyle: spec.indicatorStyle,
        isIssue: spec.isIssue,
        active: spec.active,
        emphasized: spec.emphasized,
        expandable: hasExpandable,
        expanded: _expanded,
        header: true,
        meta: spec.meta,
        metaKey: const ValueKey('conversation-activity-trailing-meta'),
        semanticsLabel: spec.meta == null
            ? spec.label
            : '${spec.label}，${spec.meta}',
      );
      final interactiveHeader = hasExpandable
          ? Semantics(
              button: true,
              expanded: _expanded,
              child: InkWell(
                key: const ValueKey('live-reconnecting-toggle'),
                onTap: () => setState(() => _expanded = !_expanded),
                borderRadius: BorderRadius.circular(StudioRadii.md),
                child: headerRow,
              ),
            )
          : headerRow;

      return TimelineActivitySection(
        header: interactiveHeader,
        body: hasExpandable && _expanded
            ? Padding(
                padding: const EdgeInsetsDirectional.only(
                  start: TimelineActivityRow.headerContentIndent,
                  top: 6,
                  bottom: 4,
                ),
                child: TimelineConnectionDetailsPanel(
                  key: const ValueKey('live-reconnecting-details'),
                  showRail: false,
                  details: details,
                  rawDiagnostic: rawDiagnostic,
                  accentColor: StudioTone.warning.indicator(context),
                ),
              )
            : null,
      );
    }

    if (reconnecting.retryAfterMs != null && reconnecting.retryAfterMs! > 0) {
      return _RetryCountdown(
        retryAfterMs: reconnecting.retryAfterMs,
        now: widget.now,
        builder: (context, seconds) {
          final retryMeta = seconds == null
              ? null
              : l10n.timelineRetryAfterSeconds('$seconds');
          return buildWithMeta(metaOverride: retryMeta);
        },
      );
    }

    return TimelineActivityClock(
      startedAtMillis: reconnecting.startedAtMs,
      running: reconnecting.startedAtMs != null,
      now: widget.now,
      builder: (context, seconds) => buildWithMeta(seconds: seconds),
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

class _StorageBlockedRow extends StatelessWidget {
  const _StorageBlockedRow({required this.blocked});

  final LiveStatusStorageBlockedState blocked;

  @override
  Widget build(BuildContext context) {
    final l10n = context.l10n;
    final detail = blocked.detail;
    final (
      label,
      icon,
      iconColor,
      labelColor,
      isIssue,
    ) = switch (blocked.severity) {
      LiveStorageSeverity.resumeReady => (
        l10n.conversationActivityResumeReady,
        Icons.check_circle_outline,
        StudioTone.success.indicator(context),
        context.colors.onSurface,
        false,
      ),
      LiveStorageSeverity.fault => (
        detail ?? l10n.conversationActivitySaveFailed,
        Icons.error_outline,
        context.colors.error,
        context.colors.error,
        true,
      ),
      LiveStorageSeverity.resumeRequired => (
        detail ?? l10n.conversationActivityResumeRequired,
        Icons.sync_problem_outlined,
        StudioTone.warning.indicator(context),
        context.colors.onSurface,
        false,
      ),
      LiveStorageSeverity.paused => (
        detail ?? l10n.conversationActivitySavePaused,
        Icons.pause_circle_outline,
        StudioTone.neutral.indicator(context),
        context.colors.onSurfaceVariant,
        false,
      ),
    };

    return TimelineActivityRow(
      label: label,
      icon: icon,
      iconColor: iconColor,
      labelColor: labelColor,
      isIssue: isIssue,
      active: false,
      emphasized: blocked.severity != LiveStorageSeverity.paused,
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

import 'package:anywork_client/models.dart'
    show CostSummary, formatTokenCount, tokenCountUnknown;
import 'package:material_ui/material_ui.dart';

import '../../../../app/theme/studio_tokens.dart';
import '../../../../l10n/app_localizations.dart';
import '../../../../l10n/studio_l10n.dart';
import '../../../../shared/billing/cost_overview.dart';
import '../../../../shared/status_detail_panel.dart';
import '../../../../shared/studio_chrome.dart';
import '../../../../shared/studio_context_usage_ring.dart';
import '../../../../shared/studio_hover_detail.dart';
import '../../../status/status_bar_item.dart';
import '../../../status/status_bar_layout.dart';
import '../state/acp_view_state.dart';

/// Single-row layout with independently observed slots.
class AcpStatusBarView extends StatelessWidget {
  const AcpStatusBarView({
    super.key,
    required this.status,
    this.agentInfo,
    this.workflow = const SizedBox.shrink(),
    this.plan = const SizedBox.shrink(),
    this.steps = const SizedBox.shrink(),
    this.startedItemsEntry = const SizedBox.shrink(),
    required this.contextUsage,
    required this.cost,
    this.throughput = const SizedBox.shrink(),
    required this.externalHistory,
    this.sidebarToggle = const SizedBox.shrink(),
  });

  final Widget status;
  final Widget? agentInfo;
  final Widget workflow;
  final Widget plan;
  final Widget steps;
  final Widget startedItemsEntry;
  final Widget contextUsage;
  final Widget cost;
  final Widget throughput;
  final Widget externalHistory;
  final Widget sidebarToggle;

  @override
  Widget build(BuildContext _) => StatusBarLayout(
    leftSlot: Row(
      mainAxisSize: MainAxisSize.min,
      children: [status, ?agentInfo, workflow, plan, steps],
    ),
    rightSlot: Row(
      mainAxisSize: MainAxisSize.min,
      children: [
        contextUsage,
        throughput,
        cost,
        externalHistory,
        startedItemsEntry,
        sidebarToggle,
      ],
    ),
  );
}

class AcpConnectionStatusView extends StatelessWidget {
  const AcpConnectionStatusView({
    super.key,
    required this.state,
    this.threadId,
    this.detailBuilder,
  });

  final AcpStatusBarViewState state;
  final String? threadId;
  final WidgetBuilder? detailBuilder;

  @override
  Widget build(BuildContext context) {
    final (dotColor, statusText) = _statusPresentation(context);
    final provenanceLabel = switch (state.provenance) {
      AcpHistoryOriginKind.loadReplay => context.l10n.acpProvenanceReplay,
      AcpHistoryOriginKind.resumedWithoutHistory =>
        context.l10n.acpProvenanceResumed,
      _ => null,
    };
    final textChild = ConstrainedBox(
      constraints: const BoxConstraints(maxWidth: 220),
      child: Text(
        statusText,
        maxLines: 1,
        overflow: TextOverflow.ellipsis,
        style: context.text.labelSmall,
      ),
    );
    final triggerRow = KeyedSubtree(
      key: threadId == null
          ? null
          : ValueKey(AcpViewKeyValues.status(threadId!)),
      child: Row(
        mainAxisSize: MainAxisSize.min,
        children: [
          DecoratedBox(
            decoration: BoxDecoration(color: dotColor, shape: BoxShape.circle),
            child: const SizedBox.square(dimension: 7),
          ),
          const SizedBox(width: 6),
          if (detailBuilder == null)
            Tooltip(message: statusText, child: textChild)
          else
            textChild,
          if (provenanceLabel != null) ...[
            const SizedBox(width: 6),
            StudioCompactChip(
              icon: Icons.history_rounded,
              label: provenanceLabel,
              maxWidth: 140,
            ),
          ],
        ],
      ),
    );
    if (detailBuilder == null) {
      return triggerRow;
    }
    return StudioHoverDetail(
      maxWidth: 368,
      semanticsLabel: statusText,
      detailBuilder: (context) {
        final detail = detailBuilder!(context);
        return threadId == null
            ? detail
            : KeyedSubtree(
                key: ValueKey(AcpViewKeyValues.statusDetail(threadId!)),
                child: detail,
              );
      },
      child: triggerRow,
    );
  }

  (Color, String) _statusPresentation(BuildContext context) {
    final l10n = context.l10n;
    return switch (state.phase) {
      AcpSessionStatusPhase.connecting => (
        StudioTone.warning.indicator(context),
        l10n.acpStatusConnecting,
      ),
      AcpSessionStatusPhase.ready => (
        StudioTone.success.indicator(context),
        l10n.acpStatusReady,
      ),
      AcpSessionStatusPhase.running => (
        context.colors.primary,
        l10n.acpStatusRunning,
      ),
      AcpSessionStatusPhase.waitingInteraction => (
        StudioTone.warning.indicator(context),
        l10n.timelineToolStateWaitingInteraction,
      ),
      AcpSessionStatusPhase.parked => (
        StudioTone.active.indicator(context),
        l10n.acpStatusWaitingForWake,
      ),
      AcpSessionStatusPhase.stopping => (
        context.colors.onSurfaceVariant,
        l10n.acpStatusStopping,
      ),
      AcpSessionStatusPhase.completed
          when state.stopReason == AcpStopReasonKind.cancelled =>
        (context.colors.onSurfaceVariant, l10n.timelineTurnStopped),
      AcpSessionStatusPhase.completed
          when state.stopReason == AcpStopReasonKind.other =>
        (StudioTone.error.indicator(context), l10n.timelineTurnFailed),
      AcpSessionStatusPhase.completed => (
        StudioTone.success.indicator(context),
        l10n.acpStatusCompleted(_stopReasonLabel(context)),
      ),
      AcpSessionStatusPhase.disconnected => (
        context.colors.error,
        l10n.acpStatusDisconnected,
      ),
      AcpSessionStatusPhase.ended => (
        context.colors.onSurfaceVariant,
        l10n.acpStatusObservationEnded,
      ),
    };
  }

  String _stopReasonLabel(BuildContext context) =>
      _stopReasonText(context.l10n, state.stopReason, state.stopReasonRaw);
}

class AcpContextUsageView extends StatelessWidget {
  const AcpContextUsageView({
    super.key,
    required this.state,
    this.threadId,
    this.detailBuilder,
  });

  final AcpContextUsageViewState? state;
  final String? threadId;
  final WidgetBuilder? detailBuilder;

  @override
  Widget build(BuildContext context) {
    final usage = state;
    if (usage == null) {
      return const SizedBox.shrink();
    }
    final size = usage.size;
    final used = usage.used;
    final capacity = _knownCapacity(size);
    final hasReading = used != null && capacity != null;
    final progress = hasReading ? _contextProgress(used, capacity) : null;
    final progressColor = hasReading
        ? _contextProgressColor(
            context,
            used: used,
            size: capacity,
            clampedProgress: progress!,
          )
        : context.colors.onSurfaceVariant;
    final semanticsValue = hasReading
        ? '${context.l10n.acpUsageReadout(used.toString(), capacity.toString())}, ${_contextPercentageLabel(used, capacity)}'
        : used == null && capacity == null
        ? context.l10n.acpContextNotReported
        : '${used ?? tokenCountUnknown} / ${capacity ?? tokenCountUnknown}';

    final triggerKey = threadId == null
        ? null
        : ValueKey(AcpViewKeyValues.contextUsage(threadId!));
    final ring = KeyedSubtree(
      key: triggerKey,
      child: SizedBox(
        height: 26,
        child: Padding(
          padding: const EdgeInsets.symmetric(horizontal: 7),
          child: Center(
            child: ContextUsageRing(
              progress: progress,
              trackColor: context.colors.outlineVariant,
              progressColor: progressColor,
            ),
          ),
        ),
      ),
    );

    if (detailBuilder == null) {
      return Semantics(
        container: true,
        label: context.l10n.statusContextLabel,
        value: semanticsValue,
        child: ring,
      );
    }

    return StudioHoverDetail(
      maxWidth: 372,
      semanticsLabel: context.l10n.statusContextLabel,
      semanticsValue: semanticsValue,
      detailBuilder: (context) {
        final detail = detailBuilder!(context);
        return threadId == null
            ? detail
            : KeyedSubtree(
                key: ValueKey(AcpViewKeyValues.contextUsageDetail(threadId!)),
                child: detail,
              );
      },
      child: ring,
    );
  }
}

class AcpContextDetailView extends StatelessWidget {
  const AcpContextDetailView({super.key, required this.state, this.summary});

  final Widget? summary;

  final AcpContextDetailViewState state;

  @override
  Widget build(BuildContext context) {
    final l10n = context.l10n;
    final capacity = _knownCapacity(state.size);
    final used = state.used;
    final hasReading = used != null && capacity != null;
    final progress = hasReading ? _contextProgress(used, capacity) : null;
    final progressColor = hasReading
        ? _contextProgressColor(
            context,
            used: used,
            size: capacity,
            clampedProgress: progress!,
          )
        : context.colors.onSurfaceVariant;
    return StatusDetailPanel(
      title: l10n.acpContextWindowTitle,
      children: [
        _HeroUsageNumbers(
          usedLabel: _formatCompactBigInt(used),
          sizeLabel: _formatCompactBigInt(capacity),
          percentLabel: hasReading
              ? _contextPercentageLabel(used, capacity)
              : tokenCountUnknown,
          percentColor: progressColor,
        ),
        const SizedBox(height: 8),
        ClipRRect(
          borderRadius: BorderRadius.circular(StudioRadii.pill),
          child: LinearProgressIndicator(
            value: progress ?? 0,
            minHeight: 4,
            backgroundColor: context.colors.outlineVariant.withValues(
              alpha: 0.45,
            ),
            color: progress == null ? Colors.transparent : progressColor,
          ),
        ),
        if (hasReading)
          Text(
            used > capacity
                ? l10n.acpContextOverCapacityLabel(
                    _formatCompactBigInt(used - capacity),
                  )
                : l10n.acpContextRemainingLabel(
                    _formatCompactBigInt(capacity - used),
                  ),
            style: context.text.bodySmall?.copyWith(
              color: context.colors.onSurfaceVariant,
            ),
          )
        else
          Text(l10n.acpContextNotReported, style: context.text.bodySmall),
        if (!state.isLive && (used != null || capacity != null))
          Text(l10n.acpSnapshotRetainedBadge, style: context.text.bodySmall),
        ?summary,
      ],
    );
  }
}

class AcpThroughputReadoutView extends StatelessWidget {
  const AcpThroughputReadoutView({
    super.key,
    required this.tokensPerSecond,
    this.estimated = false,
    this.triggerKey,
  });

  final double? tokensPerSecond;

  /// The runtime estimated the rate; it reads as `≈`.
  final bool estimated;
  final Key? triggerKey;

  @override
  Widget build(BuildContext context) {
    final text = context.tokenThroughputLabel(
      tokensPerSecond,
      estimated: estimated,
    );
    return StatusBarItem(
      icon: Icons.speed_outlined,
      label: context.l10n.acpTokenSpeedSemantics(text),
      text: text,
      triggerKey: triggerKey,
      showTooltip: false,
    );
  }
}

class AcpCostDetailView extends StatelessWidget {
  const AcpCostDetailView({super.key, required this.state});
  final CostSummary state;
  @override
  Widget build(BuildContext context) => CostDetails(costs: state);
}

class AcpSessionDetailView extends StatelessWidget {
  const AcpSessionDetailView({super.key, required this.state});

  final AcpSessionDetailViewState state;

  @override
  Widget build(BuildContext context) {
    final l10n = context.l10n;
    final primaryIdentity = _primaryIdentityLabel(state);
    final secondaryIdentity = _secondaryIdentityLabel(state);
    final stopReasonLabel =
        state.lastStopReason == null && state.lastStopReasonRaw == null
        ? null
        : _stopReasonText(l10n, state.lastStopReason, state.lastStopReasonRaw);

    final sessionRows = <Widget>[
      if (primaryIdentity != null || state.serverVersion != null)
        _ServerIdentityRow(
          primary: primaryIdentity,
          secondary: secondaryIdentity,
          version: state.serverVersion,
        ),
      for (final item in state.configItems)
        StatusDetailRow(
          label: item.useModeFallbackLabel
              ? l10n.acpConfigModeFallbackLabel
              : item.label,
          value: item.booleanValue == null
              ? item.value
              : (item.booleanValue!
                    ? l10n.acpConfigBooleanOn
                    : l10n.acpConfigBooleanOff),
          valueMaxLines: 1,
        ),
      if (state.completedTurns != null)
        StatusDetailRow(
          label: l10n.acpMetricTurnsTitle,
          value: l10n.acpMetricTurnsValue(state.completedTurns!),
          valueMaxLines: 1,
        ),
      if (stopReasonLabel != null)
        StatusDetailRow(
          label: l10n.acpDetailLastStopReason,
          value: stopReasonLabel,
          valueMaxLines: 1,
        ),
      if (state.updatedAt != null)
        StatusDetailRow(
          label: l10n.acpDetailUpdatedAt,
          value: _formatLocalTime(state.updatedAt!),
          valueMaxLines: 1,
        ),
    ];

    final hasCapabilities = state.capabilities.isNotEmpty;
    final hasRemoteId =
        state.remoteSessionId != null && state.remoteSessionId!.isNotEmpty;

    return Column(
      mainAxisSize: MainAxisSize.min,
      crossAxisAlignment: CrossAxisAlignment.start,
      children: [
        _DetailHeaderRow(
          title: l10n.acpSessionDetailTitle,
          badgeLabel: _phaseLabel(l10n, state.phase, state.lastStopReason),
          badgeTone: _phaseTone(state.phase, state.lastStopReason),
        ),
        if (sessionRows.isNotEmpty) ...[
          const SizedBox(height: 8),
          StatusDetailPanel(
            title: l10n.acpDetailSessionSection,
            children: sessionRows,
          ),
        ],
        if (hasCapabilities || hasRemoteId) ...[
          const StatusDetailDivider(),
          StatusDetailPanel(
            title: l10n.acpDetailCapabilitiesSection,
            children: [
              if (hasCapabilities)
                Wrap(
                  spacing: 6,
                  runSpacing: 6,
                  children: [
                    for (final capability in state.capabilities)
                      StudioCompactChip(
                        icon: _capabilityIcon(capability),
                        label: _capabilityLabel(l10n, capability),
                        maxWidth: 160,
                      ),
                  ],
                ),
              if (hasCapabilities && hasRemoteId) const SizedBox(height: 6),
              if (hasRemoteId)
                StatusDetailRow(
                  label: l10n.acpDetailSessionId,
                  value: state.remoteSessionId!,
                  valueMaxLines: 2,
                ),
            ],
          ),
        ],
      ],
    );
  }
}

class _DetailHeaderRow extends StatelessWidget {
  const _DetailHeaderRow({
    required this.title,
    required this.badgeLabel,
    this.badgeTone = StudioTone.neutral,
  });

  final String title;
  final String? badgeLabel;
  final StudioTone badgeTone;

  @override
  Widget build(BuildContext context) {
    return Row(
      children: [
        Expanded(
          child: Text(
            title.toUpperCase(),
            maxLines: 1,
            overflow: TextOverflow.ellipsis,
            style: context.text.labelSmall?.copyWith(
              color: context.colors.onSurfaceVariant,
              fontSize: 9.5,
              fontWeight: FontWeight.w600,
              letterSpacing: 1,
            ),
          ),
        ),
        if (badgeLabel case final label?) ...[
          const SizedBox(width: 8),
          StudioPill(label: label, tone: badgeTone),
        ],
      ],
    );
  }
}

class _HeroUsageNumbers extends StatelessWidget {
  const _HeroUsageNumbers({
    required this.usedLabel,
    required this.sizeLabel,
    required this.percentLabel,
    required this.percentColor,
  });

  final String usedLabel;
  final String sizeLabel;
  final String percentLabel;
  final Color percentColor;

  @override
  Widget build(BuildContext context) {
    final amountStyle = context.text.titleLarge?.copyWith(
      fontSize: 22,
      height: 1.1,
      fontWeight: FontWeight.w600,
      color: context.colors.onSurface,
      fontFeatures: const [FontFeature.tabularFigures()],
    );
    final percentStyle = context.text.titleMedium?.copyWith(
      fontSize: 19,
      height: 1.1,
      fontWeight: FontWeight.w700,
      color: percentColor,
      fontFeatures: const [FontFeature.tabularFigures()],
    );
    return OverflowBar(
      spacing: 12,
      alignment: MainAxisAlignment.spaceBetween,
      overflowAlignment: OverflowBarAlignment.end,
      children: [
        Text('$usedLabel / $sizeLabel', style: amountStyle),
        Text(percentLabel, style: percentStyle),
      ],
    );
  }
}

String? _primaryIdentityLabel(AcpSessionDetailViewState state) {
  final service = state.serviceName?.trim();
  if (service != null && service.isNotEmpty) return service;
  final server = state.serverName?.trim();
  return server != null && server.isNotEmpty ? server : null;
}

String? _secondaryIdentityLabel(AcpSessionDetailViewState state) {
  final service = state.serviceName?.trim();
  final server = state.serverName?.trim();
  if (service == null ||
      service.isEmpty ||
      server == null ||
      server.isEmpty ||
      service.toLowerCase() == server.toLowerCase()) {
    return null;
  }
  return server;
}

StudioTone _phaseTone(AcpSessionStatusPhase phase, AcpStopReasonKind? reason) {
  return switch (phase) {
    AcpSessionStatusPhase.connecting ||
    AcpSessionStatusPhase.waitingInteraction ||
    AcpSessionStatusPhase.stopping => StudioTone.warning,
    AcpSessionStatusPhase.completed
        when reason == AcpStopReasonKind.cancelled =>
      StudioTone.neutral,
    AcpSessionStatusPhase.completed when reason == AcpStopReasonKind.other =>
      StudioTone.error,
    AcpSessionStatusPhase.ready ||
    AcpSessionStatusPhase.completed => StudioTone.success,
    AcpSessionStatusPhase.running ||
    AcpSessionStatusPhase.parked => StudioTone.active,
    AcpSessionStatusPhase.disconnected => StudioTone.error,
    AcpSessionStatusPhase.ended => StudioTone.neutral,
  };
}

class _ServerIdentityRow extends StatelessWidget {
  const _ServerIdentityRow({this.primary, this.secondary, this.version});

  final String? primary;
  final String? secondary;
  final String? version;

  @override
  Widget build(BuildContext context) {
    final titleText = secondary == null
        ? primary
        : primary == null
        ? secondary
        : '$primary · $secondary';
    final versionLabel = version == null
        ? null
        : (version!.startsWith('v') || version!.startsWith('V')
              ? version!
              : 'v$version');
    return Padding(
      padding: const EdgeInsets.only(bottom: 5),
      child: Row(
        crossAxisAlignment: CrossAxisAlignment.center,
        children: [
          if (titleText != null)
            Expanded(
              child: Text(
                titleText,
                maxLines: 2,
                overflow: TextOverflow.ellipsis,
                style: context.text.bodySmall?.copyWith(
                  color: context.colors.onSurface,
                  fontWeight: FontWeight.w600,
                  height: 1.25,
                ),
              ),
            )
          else
            const Spacer(),
          if (versionLabel != null) ...[
            const SizedBox(width: 8),
            StudioCompactChip(label: versionLabel, maxWidth: 110),
          ],
        ],
      ),
    );
  }
}

BigInt? _knownCapacity(BigInt? capacity) =>
    capacity != null && capacity > BigInt.zero ? capacity : null;

double _contextProgress(BigInt used, BigInt capacity) => used >= capacity
    ? 1
    : ((used * BigInt.from(10000)) ~/ capacity).toInt() / 10000;

Color _contextProgressColor(
  BuildContext context, {
  required BigInt used,
  required BigInt size,
  required double clampedProgress,
}) {
  if (used > size || clampedProgress >= 0.95) {
    return context.colors.error;
  }
  if (clampedProgress >= 0.72) {
    return context.statusColors.warning;
  }
  return context.statusColors.activeIndicator;
}

/// Computes an overflow-safe rounded percentage label using 64-bit-safe `BigInt` math.
String _contextPercentageLabel(BigInt used, BigInt size) {
  final percentage = (used * BigInt.from(100) + size ~/ BigInt.from(2)) ~/ size;
  if (used > BigInt.zero && percentage == BigInt.zero) {
    return '<1%';
  }
  if (used < size && percentage >= BigInt.from(100)) {
    return '<100%';
  }
  return '$percentage%';
}

String _formatCompactBigInt(BigInt? value) {
  if (value == null) return tokenCountUnknown;
  final sign = value.isNegative ? '-' : '';
  final abs = value.abs();
  if (abs <= BigInt.from(999999999)) {
    return '$sign${formatTokenCount(abs.toInt())}';
  }
  final hundredths = (abs + BigInt.from(5000000)) ~/ BigInt.from(10000000);
  final whole = hundredths ~/ BigInt.from(100);
  final frac = hundredths.remainder(BigInt.from(100)).toInt();
  if (frac == 0) return '$sign${whole}b';
  if (frac % 10 == 0) return '$sign$whole.${frac ~/ 10}b';
  return '$sign$whole.${frac.toString().padLeft(2, '0')}b';
}

String _formatLocalTime(DateTime timestamp) {
  final local = timestamp.toLocal();
  final hh = local.hour.toString().padLeft(2, '0');
  final mm = local.minute.toString().padLeft(2, '0');
  final ss = local.second.toString().padLeft(2, '0');
  return '$hh:$mm:$ss';
}

String _phaseLabel(
  AppLocalizations l10n,
  AcpSessionStatusPhase phase,
  AcpStopReasonKind? reason,
) {
  return switch (phase) {
    AcpSessionStatusPhase.connecting => l10n.acpStatusConnecting,
    AcpSessionStatusPhase.ready => l10n.acpStatusReady,
    AcpSessionStatusPhase.running => l10n.acpStatusRunning,
    AcpSessionStatusPhase.waitingInteraction =>
      l10n.timelineToolStateWaitingInteraction,
    AcpSessionStatusPhase.parked => l10n.acpStatusWaitingForWake,
    AcpSessionStatusPhase.stopping => l10n.acpStatusStopping,
    AcpSessionStatusPhase.completed
        when reason == AcpStopReasonKind.cancelled =>
      l10n.timelineTurnStopped,
    AcpSessionStatusPhase.completed when reason == AcpStopReasonKind.other =>
      l10n.timelineTurnFailed,
    AcpSessionStatusPhase.completed => l10n.acpStatusCompleted(
      _stopReasonText(l10n, reason, null),
    ),
    AcpSessionStatusPhase.disconnected => l10n.acpStatusDisconnected,
    AcpSessionStatusPhase.ended => l10n.acpStatusObservationEnded,
  };
}

String _stopReasonText(
  AppLocalizations l10n,
  AcpStopReasonKind? kind,
  String? raw,
) {
  return switch (kind) {
    AcpStopReasonKind.endTurn => l10n.acpStopReasonEndTurn,
    AcpStopReasonKind.maxTokens => l10n.acpStopReasonMaxTokens,
    AcpStopReasonKind.maxTurnRequests => l10n.acpStopReasonMaxTurnRequests,
    AcpStopReasonKind.refusal => l10n.acpStopReasonRefusal,
    AcpStopReasonKind.cancelled => l10n.acpStopReasonCancelled,
    AcpStopReasonKind.other || null => raw ?? l10n.acpStopReasonEndTurn,
  };
}

IconData _capabilityIcon(AcpCapabilityKind capability) {
  return switch (capability) {
    AcpCapabilityKind.image => Icons.image_outlined,
    AcpCapabilityKind.audio => Icons.graphic_eq_rounded,
    AcpCapabilityKind.embeddedContext => Icons.attach_file_rounded,
    AcpCapabilityKind.loadSession => Icons.history_rounded,
    AcpCapabilityKind.resumeSession => Icons.play_circle_outline_rounded,
    AcpCapabilityKind.listSessions => Icons.list_alt_rounded,
  };
}

String _capabilityLabel(AppLocalizations l10n, AcpCapabilityKind capability) {
  return switch (capability) {
    AcpCapabilityKind.image => l10n.acpCapabilityImage,
    AcpCapabilityKind.audio => l10n.acpCapabilityAudio,
    AcpCapabilityKind.embeddedContext => l10n.acpCapabilityEmbeddedContext,
    AcpCapabilityKind.loadSession => l10n.acpCapabilityLoadSession,
    AcpCapabilityKind.resumeSession => l10n.acpCapabilityResumeSession,
    AcpCapabilityKind.listSessions => l10n.acpCapabilityListSessions,
  };
}

class AcpCostReadoutView extends StatelessWidget {
  const AcpCostReadoutView({super.key, required this.state, this.threadId});

  final CostSummary? state;
  final String? threadId;

  @override
  Widget build(BuildContext context) {
    final cost = state;
    if (cost == null || cost == CostSummary.empty) {
      return const SizedBox.shrink();
    }
    return StudioHoverDetail(
      key: threadId == null ? null : ValueKey(AcpViewKeyValues.cost(threadId!)),
      semanticsLabel: context.l10n.statusCost,
      maxWidth: 360,
      detailBuilder: (_) => AcpCostDetailView(
        key: threadId == null
            ? null
            : ValueKey(AcpViewKeyValues.costDetail(threadId!)),
        state: cost,
      ),
      child: Padding(
        padding: const EdgeInsets.symmetric(horizontal: 7),
        child: CostSummaryReadout(totals: cost.standard),
      ),
    );
  }
}

class AcpExternalHistoryButtonView extends StatelessWidget {
  const AcpExternalHistoryButtonView({
    super.key,
    required this.threadId,
    required this.state,
    required this.onOpen,
  });

  final String threadId;
  final AcpExternalHistoryButtonState state;
  final VoidCallback? onOpen;

  @override
  Widget build(BuildContext context) {
    final l10n = context.l10n;
    final enabled =
        state.status == AcpExternalHistoryAvailability.available &&
        onOpen != null;
    final tooltip = switch (state.status) {
      AcpExternalHistoryAvailability.loading => l10n.acpHistoryOwnerLoading,
      AcpExternalHistoryAvailability.noOwner => l10n.acpHistoryNoOwner,
      AcpExternalHistoryAvailability.unknownCapability =>
        l10n.acpHistoryUnknownCapability,
      AcpExternalHistoryAvailability.unsupported => l10n.acpHistoryUnsupported,
      AcpExternalHistoryAvailability.notReady => l10n.acpHistoryNotReady,
      AcpExternalHistoryAvailability.available => l10n.acpHistoryOpenPanel,
    };
    return Tooltip(
      message: tooltip,
      child: TextButton.icon(
        key: ValueKey(AcpViewKeyValues.externalHistoryButton(threadId)),
        onPressed: enabled ? onOpen : null,
        style: TextButton.styleFrom(
          visualDensity: VisualDensity.compact,
          padding: const EdgeInsets.symmetric(horizontal: 8, vertical: 4),
          minimumSize: const Size(0, 28),
          tapTargetSize: MaterialTapTargetSize.shrinkWrap,
        ),
        icon: const Icon(Icons.history_rounded, size: 15),
        label: Text(
          l10n.acpHistoryButton,
          style: context.text.labelSmall?.copyWith(
            color: enabled
                ? context.colors.onSurface
                : context.colors.onSurfaceVariant.withValues(alpha: 0.55),
            fontWeight: FontWeight.w500,
          ),
        ),
      ),
    );
  }
}

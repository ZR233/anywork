import 'package:anywork_client/statistics.dart';
import 'package:material_ui/material_ui.dart';

import '../app/theme/studio_tokens.dart';
import '../l10n/studio_l10n.dart';
import 'billing/cost_overview.dart';
import 'statistics_coverage_labels.dart';
import 'status_detail_panel.dart';

/// Committed per-field totals and health flags for the agent shown above.
///
/// Each counter renders its primary value right-aligned on row 1 and any
/// coverage metadata (`n/m · reason`) on a muted right-aligned second line so
/// narrow popovers avoid orphan mid-word wraps. `liveGap` stays visually
/// separate from durable `admissionGaps` and never marks cumulative usage incomplete.
class ContextTechnicalSummary extends StatelessWidget {
  const ContextTechnicalSummary({
    super.key,
    this.input = const KnownCounter(),
    this.output = const KnownCounter(),
    this.reasoning = const KnownCounter(),
    this.total = const KnownCounter(),
    this.calls = const KnownCounter(),
    this.native = false,
    this.cacheUsage,
    this.costs = CostSummary.empty,
    this.costPending = false,
    this.costPartial = false,
    this.costReadFailed = false,
    this.liveGap = false,
    this.gapsStale = false,
    this.admissionGaps = const [],
    this.onInspectField,
  });

  final KnownCounter input;
  final KnownCounter output;
  final KnownCounter reasoning;
  final KnownCounter total;
  final KnownCounter calls;
  final bool native;
  final NativeCacheUsage? cacheUsage;
  final CostSummary costs;
  final bool costPending;
  final bool costPartial;
  final bool costReadFailed;
  final bool liveGap;
  final bool gapsStale;
  final List<AdmissionGapSummary> admissionGaps;

  /// Optional callback to open paged call diagnostics for a field (or `null` for all issues).
  final ValueChanged<UsageField?>? onInspectField;

  bool _shouldShowCounter(KnownCounter counter) =>
      counter.isKnown ||
      counter.overflow ||
      counter.applicable > 0 ||
      counter.reasons.isNotEmpty;

  bool _hasIssue(KnownCounter counter) =>
      counter.overflow ||
      counter.completeness != StatisticsCompleteness.complete ||
      counter.reasons.isNotEmpty;

  @override
  Widget build(BuildContext context) {
    final l10n = context.l10n;
    final colors = context.colors;
    final text = context.text;
    final showTotal =
        _shouldShowCounter(total) &&
        ((!input.isKnown && !output.isKnown) || _hasIssue(total));
    final cacheParts = formatNativeCacheUsageParts(l10n, cacheUsage);
    final cacheHasIssue =
        cacheUsage != null &&
        (cacheUsage!.incomplete ||
            cacheUsage!.overflow ||
            cacheUsage!.reasons.isNotEmpty);

    Widget row(
      String label,
      CounterDisplayParts parts, {
      UsageField? field,
      bool clickable = false,
    }) {
      final content = Column(
        mainAxisSize: MainAxisSize.min,
        crossAxisAlignment: CrossAxisAlignment.stretch,
        children: [
          StatusDetailRow(label: label, value: parts.value),
          if (parts.meta case final meta?)
            Padding(
              padding: const EdgeInsets.only(bottom: 3),
              child: Text(
                meta,
                textAlign: TextAlign.right,
                style: text.labelSmall?.copyWith(
                  color: colors.onSurfaceVariant,
                  height: 1.2,
                ),
              ),
            ),
        ],
      );
      if (!clickable || onInspectField == null) return content;
      return InkWell(
        borderRadius: BorderRadius.circular(4),
        onTap: () => onInspectField!(field),
        child: content,
      );
    }

    final usage = <Widget>[
      if (_shouldShowCounter(input))
        row(
          l10n.contextInputTokens,
          formatKnownCounterParts(l10n, input),
          field: UsageField.input,
          clickable: _hasIssue(input),
        ),
      if (_shouldShowCounter(output))
        row(
          l10n.contextOutputTokens,
          formatKnownCounterParts(l10n, output),
          field: UsageField.output,
          clickable: _hasIssue(output),
        ),
      if (showTotal)
        row(
          l10n.contextTotalTokens,
          formatKnownCounterParts(l10n, total),
          field: UsageField.total,
          clickable: _hasIssue(total),
        ),
      // Show reasoning whenever it is known (including explicit 0!) or carries coverage evidence.
      if (_shouldShowCounter(reasoning))
        row(
          l10n.contextReasoningTokens,
          formatKnownCounterParts(l10n, reasoning),
          field: UsageField.reasoning,
          clickable: _hasIssue(reasoning),
        ),
      if (_shouldShowCounter(calls))
        row(
          native ? l10n.contextModelCalls : l10n.contextAcpInternalCalls,
          formatKnownCounterParts(l10n, calls),
          field: UsageField.inferenceCount,
          clickable: _hasIssue(calls),
        ),
      if (cacheParts != null)
        row(
          l10n.contextCacheHitRate,
          cacheParts,
          field: UsageField.cachePair,
          clickable: cacheHasIssue,
        ),
    ];

    final hasCosts = costs != CostSummary.empty;
    final health = ledgerHealthLabels(
      context,
      pending: costPending,
      gap: costPartial && admissionGaps.isEmpty,
      readFailed: costReadFailed,
    );
    final showCosts = hasCosts || health.isNotEmpty;
    final showLiveGap = liveGap;
    final showGapsStale = gapsStale;
    final showAdmissionGaps = admissionGaps.isNotEmpty;
    if (usage.isEmpty &&
        !showCosts &&
        !showLiveGap &&
        !showGapsStale &&
        !showAdmissionGaps) {
      return const SizedBox.shrink();
    }

    final showStandardCoverage =
        hasCosts &&
        (costs.standard.completeness == CostCompleteness.unknown ||
            costs.standard.completeness == CostCompleteness.partial) &&
        costCoverageRatio(context, costs.standard.coverage) != '—';
    final showActualCoverage =
        hasCosts &&
        (costs.actual.completeness == CostCompleteness.unknown ||
            costs.actual.completeness == CostCompleteness.partial) &&
        costCoverageRatio(context, costs.actual.coverage) != '—';
    final costRows = [
      if (hasCosts) CostDetails(costs: costs, compact: true),
      if (showStandardCoverage)
        Text(
          '${l10n.costStandard} · ${costCoverageRatio(context, costs.standard.coverage)}',
          style: text.bodySmall?.copyWith(color: colors.onSurfaceVariant),
        ),
      if (showActualCoverage)
        Text(
          '${l10n.costActual} · ${costCoverageRatio(context, costs.actual.coverage)}',
          style: text.bodySmall?.copyWith(color: colors.onSurfaceVariant),
        ),
      for (final label in health)
        Text(
          label,
          style: text.bodySmall?.copyWith(color: colors.onSurfaceVariant),
        ),
    ];

    Widget admissionGapSection() => Column(
      mainAxisSize: MainAxisSize.min,
      crossAxisAlignment: CrossAxisAlignment.start,
      spacing: 2,
      children: [
        for (final gap in admissionGaps)
          InkWell(
            borderRadius: BorderRadius.circular(4),
            onTap: onInspectField == null ? null : () => onInspectField!(null),
            child: Padding(
              padding: const EdgeInsets.symmetric(vertical: 2),
              child: Column(
                mainAxisSize: MainAxisSize.min,
                crossAxisAlignment: CrossAxisAlignment.start,
                children: [
                  Text(
                    admissionGapHeading(l10n, gap),
                    style: text.bodySmall?.copyWith(
                      color: colors.error,
                      fontWeight: FontWeight.w600,
                    ),
                  ),
                  if (gap.recentRecordIds.isNotEmpty)
                    Text(
                      l10n.contextAdmissionGapIds(
                        gap.recentRecordIds.take(3).join(', '),
                      ),
                      maxLines: 2,
                      overflow: TextOverflow.ellipsis,
                      style: text.bodySmall?.copyWith(
                        color: colors.onSurfaceVariant,
                      ),
                    ),
                ],
              ),
            ),
          ),
      ],
    );

    return Column(
      mainAxisSize: MainAxisSize.min,
      crossAxisAlignment: CrossAxisAlignment.start,
      children: [
        const StatusDetailDivider(),
        if (usage.isNotEmpty)
          StatusDetailPanel(title: l10n.contextAgentUsage, children: usage),
        if (showLiveGap) ...[
          const SizedBox(height: 4),
          Text(
            l10n.contextLiveGap,
            key: const ValueKey('context_live_gap'),
            style: text.bodySmall?.copyWith(color: colors.onSurfaceVariant),
          ),
        ],
        if (showGapsStale) ...[
          const SizedBox(height: 4),
          Text(
            l10n.contextGapsStale,
            key: const ValueKey('context_gaps_stale'),
            style: text.bodySmall?.copyWith(color: colors.onSurfaceVariant),
          ),
        ],
        if (showAdmissionGaps) ...[
          const SizedBox(height: 6),
          KeyedSubtree(
            key: const ValueKey('context_admission_gaps'),
            child: admissionGapSection(),
          ),
        ],
        if ((usage.isNotEmpty ||
                showLiveGap ||
                showGapsStale ||
                showAdmissionGaps) &&
            showCosts)
          const StatusDetailDivider(),
        if (showCosts)
          if (usage.isEmpty)
            StatusDetailPanel(title: l10n.contextAgentCosts, children: costRows)
          else
            Semantics(
              container: true,
              label: l10n.contextAgentCosts,
              child: Column(
                mainAxisSize: MainAxisSize.min,
                crossAxisAlignment: CrossAxisAlignment.start,
                children: costRows,
              ),
            ),
      ],
    );
  }
}

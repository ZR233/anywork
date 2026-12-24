import 'package:anywork_client/statistics.dart';
import 'package:material_ui/material_ui.dart';

import '../app/theme/studio_tokens.dart';
import '../l10n/studio_l10n.dart';
import 'billing/cost_overview.dart';
import 'statistics_coverage_labels.dart';
import 'status_detail_panel.dart';

class _HoverCoverage extends StatefulWidget {
  const _HoverCoverage({required this.message, required this.child});

  final String message;
  final Widget child;

  @override
  State<_HoverCoverage> createState() => _HoverCoverageState();
}

class _HoverCoverageState extends State<_HoverCoverage> {
  final GlobalKey _targetKey = GlobalKey();
  final LayerLink _link = LayerLink();
  final OverlayPortalController _overlayController = OverlayPortalController();

  @override
  Widget build(BuildContext context) => OverlayPortal(
    controller: _overlayController,
    overlayChildBuilder: (overlayContext) {
      final colors = overlayContext.colors;
      final targetObject = _targetKey.currentContext?.findRenderObject();
      final maxWidth = targetObject is RenderBox && targetObject.hasSize
          ? (targetObject.localToGlobal(Offset.zero).dx - 8)
                .clamp(0.0, MediaQuery.sizeOf(overlayContext).width)
                .toDouble()
          : 0.0;
      return Align(
        alignment: Alignment.topLeft,
        child: CompositedTransformFollower(
          link: _link,
          targetAnchor: Alignment.centerLeft,
          followerAnchor: Alignment.centerRight,
          offset: const Offset(-8, 0),
          showWhenUnlinked: false,
          child: IgnorePointer(
            child: ExcludeSemantics(
              child: ConstrainedBox(
                constraints: BoxConstraints(maxWidth: maxWidth),
                child: DecoratedBox(
                  key: const ValueKey('context_coverage_tooltip'),
                  decoration: BoxDecoration(
                    color: colors.surfaceContainerHigh,
                    border: Border.all(color: colors.outlineVariant),
                    borderRadius: BorderRadius.circular(4),
                  ),
                  child: Padding(
                    padding: const EdgeInsets.symmetric(
                      horizontal: 8,
                      vertical: 4,
                    ),
                    child: Text(
                      widget.message,
                      maxLines: 4,
                      overflow: TextOverflow.ellipsis,
                      style: overlayContext.text.bodySmall?.copyWith(
                        color: colors.onSurface,
                      ),
                    ),
                  ),
                ),
              ),
            ),
          ),
        ),
      );
    },
    child: CompositedTransformTarget(
      key: _targetKey,
      link: _link,
      child: MouseRegion(
        onEnter: (_) => _overlayController.show(),
        onExit: (_) => _overlayController.hide(),
        child: widget.child,
      ),
    ),
  );
}

/// Committed per-field totals and health flags for the agent shown above.
///
/// Coverage metadata is available on hover and to assistive technology without
/// occupying a permanent line. `liveGap` stays visually separate from durable
/// `admissionGaps` and never marks cumulative usage incomplete.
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
      counter.isKnown || counter.overflow;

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
    final cache = cacheUsage;
    final cacheParts = switch (cache) {
      final cache?
          when (cache.sampleCount > 0 && cache.hitRate != null) ||
              cache.invalidCount > 0 ||
              cache.overflow =>
        formatNativeCacheUsageParts(l10n, cache),
      _ => null,
    };
    final cacheHasIssue =
        cache?.incomplete == true ||
        cache?.overflow == true ||
        cache?.reasons.isNotEmpty == true;

    Widget row(
      String label,
      CounterDisplayParts parts, {
      UsageField? field,
      bool clickable = false,
    }) {
      final content = Semantics(
        container: true,
        excludeSemantics: true,
        label: [label, parts.value, ?parts.meta].join(', '),
        child: StatusDetailRow(label: label, value: parts.value),
      );
      final inspected = clickable && onInspectField != null
          ? InkWell(
              borderRadius: BorderRadius.circular(4),
              onTap: () => onInspectField!(field),
              child: content,
            )
          : content;
      if (parts.meta case final meta?) {
        return _HoverCoverage(message: meta, child: inspected);
      }
      return inspected;
    }

    bool hasCostValue(CostTotals totals) =>
        totals.amounts.isNotEmpty ||
        totals.completeness == CostCompleteness.completeZero ||
        totals.coverage.zeroCostRecords > 0;

    CostTotals displayedCostTotals(CostTotals totals) =>
        totals.amounts.isEmpty && totals.coverage.zeroCostRecords > 0
        ? CostTotals(
            amounts: const [],
            completeness: CostCompleteness.completeZero,
            coverage: totals.coverage,
          )
        : totals;

    final cacheRow = cacheParts == null
        ? null
        : row(
            l10n.contextCacheHitRate,
            cacheParts,
            field: UsageField.cachePair,
            clickable: cacheHasIssue,
          );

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
      // Show only reported values, including explicit 0; applicability alone is not a value.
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
      ?cacheRow,
    ];

    final showStandardCost = hasCostValue(costs.standard);
    final showActualCost = hasCostValue(costs.actual);
    final hasCosts = showStandardCost || showActualCost;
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

    final standardCoverage = costCoverageRatio(
      context,
      costs.standard.coverage,
    );
    final actualCoverage = costCoverageRatio(context, costs.actual.coverage);
    final costCoverage = [
      if (showStandardCost && standardCoverage != '—')
        '${l10n.costStandard}: $standardCoverage',
      if (showActualCost && actualCoverage != '—')
        '${l10n.costActual}: $actualCoverage',
    ].join('\n');
    final costDetails = CostDetails(
      costs: CostSummary(
        standard: displayedCostTotals(costs.standard),
        actual: displayedCostTotals(costs.actual),
      ),
      compact: true,
      showStandard: showStandardCost,
      showActual: showActualCost,
    );
    final costLabel = [
      l10n.contextAgentCosts,
      if (showStandardCost)
        '${l10n.costStandard}: ${costTotalsLabel(context, displayedCostTotals(costs.standard))}',
      if (showActualCost)
        '${l10n.costActual}: ${costTotalsLabel(context, displayedCostTotals(costs.actual))}',
      if (costCoverage.isNotEmpty) costCoverage,
    ].join(', ');
    final costRows = [
      if (hasCosts)
        costCoverage.isEmpty
            ? costDetails
            : Semantics(
                container: true,
                excludeSemantics: true,
                label: costLabel,
                child: _HoverCoverage(
                  message: costCoverage,
                  child: costDetails,
                ),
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

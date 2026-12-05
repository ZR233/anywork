import 'package:anywork_client/models.dart';
import 'package:material_ui/material_ui.dart';

import '../app/theme/studio_tokens.dart';
import '../l10n/studio_l10n.dart';
import 'billing/cost_overview.dart';
import 'status_detail_panel.dart';

/// Committed totals for the agent whose context is shown above.
class ContextTechnicalSummary extends StatelessWidget {
  const ContextTechnicalSummary({
    super.key,
    this.input = const KnownCounter(),
    this.output = const KnownCounter(),
    this.reasoning = const KnownCounter(),
    this.calls = const KnownCounter(),
    this.native = false,
    this.cacheHitRate,
    this.cachePartial = false,
    this.costs = CostSummary.empty,
    this.costPending = false,
    this.costPartial = false,
    this.costReadFailed = false,
  });

  final KnownCounter input;
  final KnownCounter output;
  final KnownCounter reasoning;
  final KnownCounter calls;
  final bool native;
  final double? cacheHitRate;
  final bool cachePartial;
  final CostSummary costs;
  final bool costPending;
  final bool costPartial;
  final bool costReadFailed;

  @override
  Widget build(BuildContext context) {
    final l10n = context.l10n;
    String counter(KnownCounter value) => [
      formatTokenCount(value.knownOrNull),
      if (value.completeness == StatisticsCompleteness.partial)
        l10n.contextPartial,
    ].join(' · ');
    final usage = <Widget>[
      if (input.isKnown || output.isKnown)
        StatusDetailRow(
          label: '${l10n.contextInputTokens} / ${l10n.contextOutputTokens}',
          value: '${counter(input)} / ${counter(output)}',
        ),
      if (reasoning.isKnown && reasoning.known > 0)
        StatusDetailRow(
          label: l10n.contextReasoningTokens,
          value: counter(reasoning),
        ),
      if (calls.isKnown)
        StatusDetailRow(
          label: native ? l10n.contextModelCalls : l10n.contextAcpInternalCalls,
          value: counter(calls),
        ),
      if (cacheHitRate != null || cachePartial)
        StatusDetailRow(
          label: l10n.contextCacheHitRate,
          value: [
            if (cacheHitRate case final rate?)
              '${(rate * 100).round()}%'
            else
              tokenCountUnknown,
            if (cachePartial) l10n.contextPartial,
          ].join(' · '),
        ),
    ];
    final hasCosts = costs != CostSummary.empty;
    final health = ledgerHealthLabels(
      context,
      pending: costPending,
      gap: costPartial,
      readFailed: costReadFailed,
    );
    final showCosts = hasCosts || health.isNotEmpty;
    if (usage.isEmpty && !showCosts) return const SizedBox.shrink();

    final costRows = [
      if (hasCosts) CostDetails(costs: costs, compact: true),
      for (final label in health) Text(label, style: context.text.bodySmall),
    ];
    return Column(
      mainAxisSize: MainAxisSize.min,
      crossAxisAlignment: CrossAxisAlignment.start,
      children: [
        const StatusDetailDivider(),
        if (usage.isNotEmpty)
          StatusDetailPanel(title: l10n.contextAgentUsage, children: usage),
        if (usage.isNotEmpty && showCosts) const StatusDetailDivider(),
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

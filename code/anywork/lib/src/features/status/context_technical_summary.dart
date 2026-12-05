import 'package:anywork_client/models.dart';
import 'package:material_ui/material_ui.dart';

import '../../app/theme/studio_tokens.dart';
import '../../l10n/studio_l10n.dart';
import '../../shared/billing/cost_overview.dart';
import '../../shared/status_detail_panel.dart';

/// Committed totals for the agent whose context is shown above.
class ContextTechnicalSummary extends StatelessWidget {
  const ContextTechnicalSummary({
    super.key,
    this.inputTokens,
    this.outputTokens,
    this.reasoningTokens,
    this.calls,
    this.cacheHitRate,
    this.usagePartial = false,
    this.cachePartial = false,
    this.costs = CostSummary.empty,
    this.costPending = false,
    this.costPartial = false,
    this.costReadFailed = false,
  });

  final int? inputTokens;
  final int? outputTokens;
  final int? reasoningTokens;
  final int? calls;
  final double? cacheHitRate;
  final bool usagePartial;
  final bool cachePartial;
  final CostSummary costs;
  final bool costPending;
  final bool costPartial;
  final bool costReadFailed;

  @override
  Widget build(BuildContext context) {
    final l10n = context.l10n;
    final usage = <Widget>[
      if (inputTokens != null || outputTokens != null)
        StatusDetailRow(
          label: '${l10n.contextInputTokens} / ${l10n.contextOutputTokens}',
          value: [
            '${formatTokenCount(inputTokens)} / ${formatTokenCount(outputTokens)}',
            if (usagePartial) l10n.contextPartial,
          ].join(' · '),
        ),
      if (reasoningTokens case final value? when value > 0)
        StatusDetailRow(
          label: l10n.contextReasoningTokens,
          value: formatTokenCount(value),
        ),
      if (calls case final value?)
        StatusDetailRow(
          label: l10n.contextModelCalls,
          value: formatTokenCount(value),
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

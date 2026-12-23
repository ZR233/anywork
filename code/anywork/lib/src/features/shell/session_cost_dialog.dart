import 'package:anywork_client/statistics.dart';
import 'package:material_ui/material_ui.dart';

import '../../l10n/studio_l10n.dart';
import '../../shared/billing/cost_overview.dart';

/// Presentation and local controls for a single session's cost details.
/// The caller owns the observed totals and reads the selected ledger grouping.
class SessionCostDialog extends StatefulWidget {
  const SessionCostDialog({
    super.key,
    required this.agentCount,
    required this.costs,
    required this.groupsBuilder,
    this.extraLines = const [],
  });

  final int agentCount;
  final CostSummary? costs;
  final List<String> extraLines;
  final Widget Function(
    UsageCostGroupBy groupBy,
    CostDimension dimension,
    bool showInlineCoverage,
  )
  groupsBuilder;

  @override
  State<SessionCostDialog> createState() => _SessionCostDialogState();
}

class _SessionCostDialogState extends State<SessionCostDialog> {
  var _dimension = CostDimension.standard;
  var _groupBy = UsageCostGroupBy.agent;
  var _inlineCoverage = false;

  @override
  Widget build(BuildContext context) {
    final l10n = context.l10n;
    final theme = Theme.of(context);
    final costs = widget.costs;
    const inset = EdgeInsets.symmetric(horizontal: 20, vertical: 24);
    const padding = EdgeInsets.fromLTRB(24, 20, 24, 24);
    const width = 520.0;
    final available =
        MediaQuery.sizeOf(context).width -
        inset.horizontal -
        padding.horizontal;
    return AlertDialog(
      title: Row(
        spacing: 8,
        children: [
          Expanded(child: Text(l10n.sessionCostDialogTitle)),
          Text(
            l10n.statusAgentsCount(widget.agentCount),
            style: theme.textTheme.labelSmall?.copyWith(
              color: theme.colorScheme.onSurfaceVariant,
            ),
          ),
        ],
      ),
      scrollable: true,
      insetPadding: inset,
      contentPadding: padding,
      content: SizedBox(
        width: width,
        child: costs == null
            ? LinearProgressIndicator(semanticsLabel: l10n.statusCost)
            : Column(
                crossAxisAlignment: CrossAxisAlignment.stretch,
                spacing: 12,
                children: [
                  CostDualKpiStrip(
                    availableWidth: available.clamp(0.0, width),
                    costs: costs,
                    selected: _dimension,
                    onSelected: (value) => setState(() => _dimension = value),
                  ),
                  Wrap(
                    alignment: WrapAlignment.spaceBetween,
                    crossAxisAlignment: WrapCrossAlignment.center,
                    spacing: 8,
                    runSpacing: 4,
                    children: [
                      Wrap(
                        spacing: 6,
                        runSpacing: 4,
                        children: [
                          for (final (groupBy, label) in [
                            (UsageCostGroupBy.agent, l10n.costGroupAgent),
                            (UsageCostGroupBy.purpose, l10n.costGroupPurpose),
                            (UsageCostGroupBy.account, l10n.costGroupAccount),
                            (UsageCostGroupBy.model, l10n.costGroupModel),
                          ])
                            ChoiceChip(
                              showCheckmark: false,
                              label: Text(label),
                              selected: _groupBy == groupBy,
                              onSelected: (_) =>
                                  setState(() => _groupBy = groupBy),
                            ),
                        ],
                      ),
                      FilterChip(
                        label: Text(l10n.costInlineCoverage),
                        selected: _inlineCoverage,
                        onSelected: (value) =>
                            setState(() => _inlineCoverage = value),
                      ),
                    ],
                  ),
                  widget.groupsBuilder(_groupBy, _dimension, _inlineCoverage),
                  const Divider(height: 1),
                  CostTelemetryDrawer(
                    costs: costs,
                    extraLines: widget.extraLines,
                  ),
                ],
              ),
      ),
    );
  }
}

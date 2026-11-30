import 'package:material_ui/material_ui.dart';

import '../../../../app/theme/studio_tokens.dart';
import '../../../../l10n/studio_l10n.dart';
import 'timeline_interaction_card.dart';

/// A document entry only: the reading panel and decision dock own their actions.
class PlanSummaryCard extends StatelessWidget {
  const PlanSummaryCard({
    required this.title,
    required this.expanded,
    required this.onToggle,
    super.key,
  });

  final String title;
  final bool expanded;
  final VoidCallback? onToggle;

  @override
  Widget build(BuildContext context) {
    final l10n = context.l10n;
    final accent = context.statusColors.activeIndicator;
    return TimelineInteractionCard(
      icon: Icons.description_outlined,
      iconBackgroundColor: accent.withValues(alpha: 0.12),
      iconColor: accent,
      title: title,
      statusLabel: l10n.interactionPlanAwaitingConfirmation,
      statusIcon: Icons.schedule_outlined,
      tone: StudioTone.warning,
      trailingLabel: expanded
          ? l10n.interactionPlanCollapseDetails
          : l10n.interactionPlanViewDetails,
      expanded: expanded,
      onToggle: onToggle,
      emphasizedBorder: expanded,
    );
  }
}

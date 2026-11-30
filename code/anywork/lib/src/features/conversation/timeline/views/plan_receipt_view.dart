import 'package:material_ui/material_ui.dart';

import '../../../../app/theme/studio_tokens.dart';
import '../../../../l10n/studio_l10n.dart';
import '../widgets/timeline_interaction_card.dart';

enum PlanReceiptDecision {
  approved,
  revisionRequested,
  cancelled,
  resolved,
  unknown;

  static PlanReceiptDecision fromWire(String value) => switch (value) {
    'approved' => approved,
    'revisionRequested' => revisionRequested,
    'cancelled' => cancelled,
    'resolved' => resolved,
    _ => unknown,
  };

  (String, IconData, StudioTone) presentation(BuildContext context) {
    final l10n = context.l10n;
    return switch (this) {
      approved => (
        l10n.interactionPlanApproved,
        Icons.check_rounded,
        StudioTone.success,
      ),
      revisionRequested => (
        l10n.planDetailRevisionRequested,
        Icons.edit_outlined,
        StudioTone.brand,
      ),
      cancelled => (
        l10n.planReceiptStatusCancelled,
        Icons.close_rounded,
        StudioTone.neutral,
      ),
      resolved => (
        l10n.planReceiptStatusAnswered,
        Icons.description_outlined,
        StudioTone.neutral,
      ),
      unknown => (
        l10n.usageUnknown,
        Icons.description_outlined,
        StudioTone.neutral,
      ),
    };
  }
}

/// Extracts the leading Markdown H1 title from an inline Plan document.
/// Returns `null` when the document does not start with an H1 heading.
String? extractPlanDocumentTitle(String? markdown) {
  if (markdown == null) return null;
  for (final rawLine in markdown.split('\n')) {
    final trimmed = rawLine.trim();
    if (trimmed.isEmpty) continue;
    final match = RegExp(r'^#\s+(.+?)\s*#*$').firstMatch(trimmed);
    if (match == null) return null;
    final title = match.group(1)?.trim() ?? '';
    return title.isEmpty ? null : title;
  }
  return null;
}

/// Summary of a frozen Plan receipt. Its document opens in the workspace.
class PlanReceiptView extends StatelessWidget {
  const PlanReceiptView({
    super.key,
    required this.title,
    required this.statusLabel,
    required this.icon,
    this.tone = StudioTone.neutral,
    this.onOpen,
    this.isOpen = false,
  });

  final String title;
  final String statusLabel;
  final IconData icon;
  final StudioTone tone;
  final VoidCallback? onOpen;
  final bool isOpen;

  @override
  Widget build(BuildContext context) => TimelineInteractionCard(
    icon: icon,
    title: title,
    statusLabel: statusLabel,
    statusIcon: icon,
    tone: tone,
    expanded: onOpen == null ? null : isOpen,
    onToggle: onOpen,
    emphasizedBorder: isOpen,
  );
}

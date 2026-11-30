import 'package:material_ui/material_ui.dart';

import '../../../../app/theme/studio_tokens.dart';
import '../widgets/timeline_interaction_card.dart';
import 'plan_document_theme.dart';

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

/// A frozen, read-only Plan receipt using the unified timeline interaction card.
/// Data admission and safe body rendering remain with the timeline owner.
class PlanReceiptView extends StatelessWidget {
  const PlanReceiptView({
    super.key,
    required this.title,
    required this.statusLabel,
    required this.icon,
    this.tone = StudioTone.neutral,
    this.feedback,
    required this.children,
    this.initiallyExpanded = false,
    this.onExpansionChanged,
  });

  final String title;
  final String statusLabel;
  final IconData icon;
  final StudioTone tone;
  final Widget? feedback;
  final List<Widget> children;
  final bool initiallyExpanded;
  final ValueChanged<bool>? onExpansionChanged;

  @override
  Widget build(BuildContext context) {
    final hasBody = feedback != null || children.isNotEmpty;
    return TimelineInteractionCard(
      icon: icon,
      title: title,
      statusLabel: statusLabel,
      statusIcon: icon,
      tone: tone,
      initiallyExpanded: initiallyExpanded,
      onExpansionChanged: onExpansionChanged,
      bodyBuilder: !hasBody
          ? null
          : (context) {
              final colors = context.colors;
              return Column(
                crossAxisAlignment: CrossAxisAlignment.stretch,
                children: [
                  if (feedback case final userFeedback?) ...[
                    DecoratedBox(
                      decoration: BoxDecoration(
                        color: colors.surfaceContainerLow,
                        borderRadius: BorderRadius.circular(8),
                        border: BorderDirectional(
                          start: BorderSide(color: colors.primary, width: 3),
                        ),
                      ),
                      child: Padding(
                        padding: const EdgeInsets.symmetric(
                          horizontal: 12,
                          vertical: 10,
                        ),
                        child: Row(
                          crossAxisAlignment: CrossAxisAlignment.start,
                          children: [
                            Padding(
                              padding: const EdgeInsets.only(top: 2),
                              child: Icon(
                                Icons.edit_outlined,
                                size: 15,
                                color: colors.onSurfaceVariant,
                              ),
                            ),
                            const SizedBox(width: 8),
                            Expanded(
                              child: DefaultTextStyle.merge(
                                style: context.text.bodyMedium?.copyWith(
                                  color: colors.onSurface,
                                  height: 1.5,
                                ),
                                child: userFeedback,
                              ),
                            ),
                          ],
                        ),
                      ),
                    ),
                    if (children.isNotEmpty) ...[
                      const SizedBox(height: 12),
                      Divider(
                        height: 1,
                        thickness: 1,
                        color: colors.outlineVariant.withValues(alpha: 0.55),
                      ),
                      const SizedBox(height: 12),
                    ],
                  ],
                  if (children.isNotEmpty)
                    PlanDocumentTheme(
                      child: Column(
                        crossAxisAlignment: CrossAxisAlignment.stretch,
                        children: children,
                      ),
                    ),
                ],
              );
            },
    );
  }
}

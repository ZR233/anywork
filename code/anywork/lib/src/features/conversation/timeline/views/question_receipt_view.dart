import 'dart:async';

import 'package:material_ui/material_ui.dart';

import '../../../../app/theme/studio_tokens.dart';
import '../../../../l10n/studio_l10n.dart';
import '../../../../shared/studio_chrome.dart';
import '../widgets/timeline_interaction_card.dart';

/// One candidate option displayed inside an expanded user-question receipt.
final class TimelineQuestionOptionEntry {
  const TimelineQuestionOptionEntry({required this.label, this.description});

  final Widget label;
  final Widget? description;
}

/// One question and its resolved/redacted outcome inside a user-input receipt.
final class TimelineQuestionReceiptEntry {
  const TimelineQuestionReceiptEntry({
    required this.redacted,
    this.headers = const [],
    this.bodies = const [],
    this.options = const [],
    this.answers = const [],
    this.showNoAnswer = false,
    this.copyText,
  });

  final bool redacted;
  final List<Widget> headers;
  final List<Widget> bodies;
  final List<TimelineQuestionOptionEntry> options;
  final List<Widget> answers;
  final bool showNoAnswer;
  final FutureOr<String?> Function()? copyText;
}

/// Read-only user-input Q&A receipt using the unified timeline interaction card.
///
/// The `entriesBuilder` is strictly deferred until the user expands the card so
/// collapsed receipts never trigger deferred body reads or expose hidden items.
class TimelineQuestionReceiptView extends StatelessWidget {
  const TimelineQuestionReceiptView({
    super.key,
    required this.statusKind,
    required this.questionCount,
    required this.entriesBuilder,
    this.initiallyExpanded = false,
    this.onExpansionChanged,
  });

  final String statusKind;
  final int questionCount;
  final List<TimelineQuestionReceiptEntry> Function(BuildContext context)
  entriesBuilder;
  final bool initiallyExpanded;
  final ValueChanged<bool>? onExpansionChanged;

  @override
  Widget build(BuildContext context) {
    final l10n = context.l10n;
    final (statusLabel, statusIcon, tone) = switch (statusKind) {
      'pending' => (
        l10n.timelineUserInputStatusAwaiting,
        Icons.schedule_outlined,
        StudioTone.warning,
      ),
      'cancelled' => (
        l10n.timelineUserInputStatusCancelled,
        Icons.close_rounded,
        StudioTone.neutral,
      ),
      _ => (
        l10n.timelineUserInputStatusAnswered,
        Icons.check_rounded,
        StudioTone.success,
      ),
    };
    return TimelineInteractionCard(
      icon: Icons.question_answer_outlined,
      title: l10n.timelineUserInputTitle,
      statusLabel: statusLabel,
      statusIcon: statusIcon,
      tone: tone,
      meta: l10n.timelineUserInputQuestionCount(questionCount),
      initiallyExpanded: initiallyExpanded,
      onExpansionChanged: onExpansionChanged,
      bodyBuilder: questionCount <= 0
          ? null
          : (context) {
              final entries = entriesBuilder(context);
              final publicEntries = entries.where((entry) => !entry.redacted);
              final content = Column(
                crossAxisAlignment: CrossAxisAlignment.stretch,
                children: [
                  if (publicEntries.isNotEmpty)
                    Align(
                      alignment: AlignmentDirectional.centerEnd,
                      child: StudioCopyIconButton(
                        tooltip: l10n.timelineUserInputCopyReceipt,
                        copiedTooltip: l10n.agentInfoCopied,
                        textBuilder: () async {
                          final blocks = <String>[];
                          for (final entry in publicEntries) {
                            if (!context.mounted) return null;
                            final text = await entry.copyText?.call();
                            if (text == null) return null;
                            if (text.isNotEmpty) blocks.add(text);
                          }
                          return blocks.join('\n\n');
                        },
                      ),
                    ),
                  for (var i = 0; i < entries.length; i++) ...[
                    if (i > 0) ...[
                      const SizedBox(height: 12),
                      Divider(
                        height: 1,
                        thickness: 1,
                        color: context.colors.outlineVariant.withValues(
                          alpha: 0.55,
                        ),
                      ),
                      const SizedBox(height: 12),
                    ],
                    _QuestionEntryRow(index: i, entry: entries[i]),
                  ],
                ],
              );
              return SelectionContainer.maybeOf(context) == null
                  ? SelectionArea(child: content)
                  : content;
            },
    );
  }
}

class _QuestionEntryRow extends StatelessWidget {
  const _QuestionEntryRow({required this.index, required this.entry});

  final int index;
  final TimelineQuestionReceiptEntry entry;

  @override
  Widget build(BuildContext context) {
    final colors = context.colors;
    final statusColors = context.statusColors;
    final l10n = context.l10n;

    final row = Row(
      crossAxisAlignment: CrossAxisAlignment.start,
      children: [
        Padding(
          padding: const EdgeInsets.only(top: 1),
          child: SizedBox.square(
            dimension: 20,
            child: DecoratedBox(
              decoration: BoxDecoration(
                color: colors.surfaceContainer,
                shape: BoxShape.circle,
              ),
              child: Center(
                child: Text(
                  '${index + 1}',
                  style: context.text.labelSmall?.copyWith(
                    color: colors.onSurfaceVariant,
                    fontWeight: FontWeight.w600,
                    fontFeatures: const [FontFeature.tabularFigures()],
                  ),
                ),
              ),
            ),
          ),
        ),
        const SizedBox(width: 10),
        Expanded(
          child: entry.redacted
              ? Align(
                  alignment: AlignmentDirectional.centerStart,
                  child: DecoratedBox(
                    decoration: BoxDecoration(
                      color: colors.surfaceContainer,
                      borderRadius: BorderRadius.circular(8),
                    ),
                    child: Padding(
                      padding: const EdgeInsets.symmetric(
                        horizontal: 10,
                        vertical: 6,
                      ),
                      child: Row(
                        mainAxisSize: MainAxisSize.min,
                        children: [
                          Icon(
                            Icons.lock_outline_rounded,
                            size: 14,
                            color: colors.onSurfaceVariant,
                          ),
                          const SizedBox(width: 6),
                          Flexible(
                            child: Text(
                              l10n.timelineUserInputSecretHidden,
                              style: context.text.bodySmall?.copyWith(
                                color: colors.onSurfaceVariant,
                              ),
                            ),
                          ),
                        ],
                      ),
                    ),
                  ),
                )
              : Column(
                  crossAxisAlignment: CrossAxisAlignment.stretch,
                  children: [
                    if (entry.headers.isNotEmpty)
                      DefaultTextStyle.merge(
                        style: context.text.titleSmall?.copyWith(
                          fontWeight: FontWeight.w600,
                          color: colors.onSurface,
                        ),
                        child: Column(
                          crossAxisAlignment: CrossAxisAlignment.stretch,
                          children: entry.headers,
                        ),
                      ),
                    if (entry.bodies.isNotEmpty) ...[
                      if (entry.headers.isNotEmpty) const SizedBox(height: 3),
                      DefaultTextStyle.merge(
                        style: context.text.bodyMedium?.copyWith(
                          color: colors.onSurfaceVariant,
                          height: 1.48,
                        ),
                        child: Column(
                          crossAxisAlignment: CrossAxisAlignment.stretch,
                          children: entry.bodies,
                        ),
                      ),
                    ],
                    if (entry.options.isNotEmpty) ...[
                      const SizedBox(height: 8),
                      Wrap(
                        spacing: 6,
                        runSpacing: 6,
                        children: [
                          for (final option in entry.options)
                            DecoratedBox(
                              decoration: BoxDecoration(
                                color: colors.surfaceContainerLow,
                                borderRadius: BorderRadius.circular(6),
                                border: Border.all(
                                  color: colors.outlineVariant.withValues(
                                    alpha: 0.75,
                                  ),
                                ),
                              ),
                              child: Padding(
                                padding: const EdgeInsets.symmetric(
                                  horizontal: 8,
                                  vertical: 4,
                                ),
                                child: Wrap(
                                  spacing: 5,
                                  runSpacing: 2,
                                  crossAxisAlignment: WrapCrossAlignment.center,
                                  children: [
                                    DefaultTextStyle.merge(
                                      style: context.text.labelMedium?.copyWith(
                                        color: colors.onSurface,
                                      ),
                                      child: option.label,
                                    ),
                                    if (option.description case final desc?)
                                      DefaultTextStyle.merge(
                                        style: context.text.labelSmall
                                            ?.copyWith(
                                              color: colors.onSurfaceVariant,
                                            ),
                                        child: desc,
                                      ),
                                  ],
                                ),
                              ),
                            ),
                        ],
                      ),
                    ],
                    if (entry.answers.isNotEmpty) ...[
                      const SizedBox(height: 8),
                      Column(
                        crossAxisAlignment: CrossAxisAlignment.stretch,
                        children: [
                          for (var a = 0; a < entry.answers.length; a++) ...[
                            if (a > 0) const SizedBox(height: 6),
                            DecoratedBox(
                              decoration: BoxDecoration(
                                color: statusColors.successContainer.withValues(
                                  alpha: 0.65,
                                ),
                                borderRadius: BorderRadius.circular(8),
                              ),
                              child: Padding(
                                padding: const EdgeInsets.symmetric(
                                  horizontal: 10,
                                  vertical: 7,
                                ),
                                child: Row(
                                  crossAxisAlignment: CrossAxisAlignment.start,
                                  children: [
                                    Padding(
                                      padding: const EdgeInsets.only(top: 2),
                                      child: Icon(
                                        Icons.check_rounded,
                                        size: 14,
                                        color: statusColors.success,
                                      ),
                                    ),
                                    const SizedBox(width: 7),
                                    Expanded(
                                      child: DefaultTextStyle.merge(
                                        style: context.text.bodyMedium
                                            ?.copyWith(
                                              color: colors.onSurface,
                                              height: 1.45,
                                            ),
                                        child: entry.answers[a],
                                      ),
                                    ),
                                  ],
                                ),
                              ),
                            ),
                          ],
                        ],
                      ),
                    ] else if (entry.showNoAnswer) ...[
                      const SizedBox(height: 6),
                      Text(
                        l10n.timelineUserInputNoAnswer,
                        style: context.text.bodySmall?.copyWith(
                          color: colors.onSurfaceVariant,
                        ),
                      ),
                    ],
                  ],
                ),
        ),
      ],
    );
    return entry.redacted ? SelectionContainer.disabled(child: row) : row;
  }
}

import 'package:material_ui/material_ui.dart';

import '../../../../l10n/studio_l10n.dart';
import '../../../../shared/studio_chrome.dart';
import '../../../../shared/studio_driver_keys.dart';
import '../../../../shared/studio_markdown.dart';
import '../widgets/interaction_widgets.dart';

class FallbackQuestionDock extends StatelessWidget {
  const FallbackQuestionDock({
    super.key,
    required this.body,
    required this.controller,
    required this.trailing,
    required this.onChanged,
    required this.onSubmit,
    required this.enabled,
    this.error,
  });

  final String body;
  final bool enabled;
  final TextEditingController controller;
  final Widget? trailing;
  final VoidCallback onChanged;
  final VoidCallback? onSubmit;
  final String? error;

  @override
  Widget build(BuildContext context) {
    final prompt = body.trim();
    final content = Column(
      crossAxisAlignment: CrossAxisAlignment.start,
      mainAxisSize: MainAxisSize.min,
      children: [
        if (prompt.isNotEmpty) ...[
          Row(
            crossAxisAlignment: CrossAxisAlignment.start,
            children: [
              Expanded(
                child: StudioMarkdown(
                  id: 'fallback-question',
                  text: prompt,
                  variant: StudioMarkdownVariant.compact,
                ),
              ),
              StudioCopyIconButton(
                text: prompt,
                tooltip: context.l10n.interactionCopyQuestion,
                copiedTooltip: context.l10n.agentInfoCopied,
              ),
            ],
          ),
          const SizedBox(height: 10),
        ],
        TextField(
          key: StudioDriverKeys.fallbackUserInput,
          enabled: enabled,
          controller: controller,
          minLines: 1,
          maxLines: 4,
          decoration: InputDecoration(
            labelText: context.l10n.interactionAnswerLabel,
            prefixIcon: const Icon(Icons.short_text_outlined),
          ),
          onChanged: (_) => onChanged(),
          onSubmitted: (_) => onSubmit?.call(),
        ),
        if (error case final message?) ...[
          const SizedBox(height: 6),
          Text(
            message,
            style: Theme.of(context).textTheme.bodySmall
                ?.copyWith(color: Theme.of(context).colorScheme.error),
          ),
        ],
      ],
    );
    return InteractionDockShell(
      kind: InteractionDockKind.question,
      trailing: trailing,
      title: context.l10n.interactionNeedInputTitle,
      subtitle: context.l10n.interactionContinueAfterAnswer,
      footerHint: context.l10n.interactionAnswerHint,
      footer: DockActions(
        children: [
          FilledButton.icon(
            key: StudioDriverKeys.fallbackUserInputSubmit,
            icon: const Icon(Icons.reply),
            label: Text(context.l10n.interactionAnswerButton),
            onPressed: onSubmit,
          ),
        ],
      ),
      child: SelectionContainer.maybeOf(context) == null
          ? SelectionArea(child: content)
          : content,
    );
  }
}

import 'package:material_ui/material_ui.dart';

import '../../../../app/theme/studio_tokens.dart';
import '../../../../domain/models/studio_models.dart';
import '../../../../l10n/studio_l10n.dart';
import '../../../../shared/studio_chrome.dart';
import '../../../../shared/studio_driver_keys.dart';
import '../../../../shared/studio_markdown.dart';

class QuestionStep extends StatelessWidget {
  const QuestionStep({
    super.key,
    required this.question,
    required this.questionKey,
    this.isFirstQuestion = false,
    this.firstOptionKey,
    this.controller,
    this.selected = const {},
    this.onOptionChanged,
    this.onTextChanged,
    this.onSubmitted,
    required this.enabled,
  });

  final UserQuestionView question;
  final String questionKey;
  final bool isFirstQuestion;
  final GlobalKey? firstOptionKey;
  final TextEditingController? controller;
  final Set<String> selected;
  final void Function(String label, bool selected)? onOptionChanged;
  final ValueChanged<String>? onTextChanged;
  final VoidCallback? onSubmitted;
  final bool enabled;

  @override
  Widget build(BuildContext context) {
    final changeOption = enabled ? onOptionChanged : null;
    final header = question.header.trim();
    final prompt = question.question;
    final publicText = [
      if (header.isNotEmpty) header,
      if (prompt.trim().isNotEmpty) prompt,
      for (final option in question.options)
        if (option.label.trim().isNotEmpty ||
            option.description.trim().isNotEmpty)
          '- ${[option.label.trim(), option.description.trim()].where((text) => text.isNotEmpty).join(' — ')}',
    ].join('\n');
    final copy = publicText.isEmpty
        ? null
        : StudioCopyIconButton(
            key: ValueKey(questionKey),
            text: publicText,
            tooltip: context.l10n.interactionCopyQuestion,
            copiedTooltip: context.l10n.agentInfoCopied,
          );
    final promptView = prompt.trim().isEmpty
        ? null
        : StudioMarkdown(
            id: 'question:$questionKey',
            text: prompt,
            variant: StudioMarkdownVariant.compact,
          );
    final content = Column(
      crossAxisAlignment: CrossAxisAlignment.start,
      mainAxisSize: MainAxisSize.min,
      children: [
        if (header.isNotEmpty || promptView == null)
          Row(
            children: [
              Expanded(
                child: Text(
                  header.isEmpty
                      ? context.l10n.interactionQuestionFallback
                      : question.header,
                  style: Theme.of(context).textTheme.labelLarge,
                ),
              ),
              ?copy,
            ],
          ),
        if (promptView != null)
          if (header.isEmpty && copy != null)
            Row(
              crossAxisAlignment: CrossAxisAlignment.start,
              children: [
                Expanded(child: promptView),
                copy,
              ],
            )
          else ...[
            const SizedBox(height: 4),
            promptView,
          ],
        if (question.options.isNotEmpty) ...[
          const SizedBox(height: 10),
          for (final (optionIndex, option) in question.options.indexed)
            Padding(
              key: optionIndex == 0 && isFirstQuestion
                  ? StudioDriverKeys.userInputFirstOption
                  : StudioDriverKeys.userInputOption(questionKey, optionIndex),
              padding: const EdgeInsets.only(bottom: 7),
              child: KeyedSubtree(
                key: optionIndex == 0 && isFirstQuestion
                    ? firstOptionKey
                    : null,
                child: _QuestionOptionRow(
                  option: option,
                  selected: selected.contains(option.label),
                  onChanged: changeOption == null
                      ? null
                      : (value) => changeOption(option.label, value),
                ),
              ),
            ),
        ],
        if (controller case final draft?) ...[
          const SizedBox(height: 8),
          TextField(
            key: isFirstQuestion
                ? StudioDriverKeys.userInputFirstText
                : StudioDriverKeys.userInputText(questionKey),
            controller: draft,
            enabled: enabled,
            obscureText: question.isSecret,
            minLines: 1,
            maxLines: question.isSecret ? 1 : 4,
            decoration: InputDecoration(
              labelText: question.options.isEmpty
                  ? context.l10n.interactionAnswerLabel
                  : context.l10n.interactionCustomAnswerLabel,
              hintText: question.isSecret
                  ? context.l10n.interactionSecretHint
                  : context.l10n.interactionTextHint,
              prefixIcon: Icon(
                question.isSecret
                    ? Icons.password_outlined
                    : Icons.short_text_outlined,
              ),
            ),
            onChanged: onTextChanged,
            textInputAction: question.isSecret ? TextInputAction.done : null,
            onSubmitted: enabled && question.isSecret
                ? (_) => onSubmitted?.call()
                : null,
          ),
        ],
      ],
    );
    return SelectionContainer.maybeOf(context) == null
        ? SelectionArea(child: content)
        : content;
  }
}

class _QuestionOptionRow extends StatelessWidget {
  const _QuestionOptionRow({
    required this.option,
    required this.selected,
    required this.onChanged,
  });

  final UserQuestionOptionView option;
  final bool selected;
  final ValueChanged<bool>? onChanged;

  @override
  Widget build(BuildContext context) {
    return Material(
      color: selected
          ? context.colors.primaryContainer
          : context.colors.surfaceContainerLowest,
      shape: RoundedRectangleBorder(
        borderRadius: BorderRadius.circular(StudioRadii.sm),
        side: selected
            ? BorderSide(color: context.colors.primary)
            : BorderSide.none,
      ),
      clipBehavior: Clip.antiAlias,
      child: CheckboxListTile(
        value: selected,
        onChanged: onChanged == null
            ? null
            : (value) {
                if (value != null) onChanged!(value);
              },
        controlAffinity: ListTileControlAffinity.leading,
        contentPadding: const EdgeInsets.fromLTRB(10, 0, 12, 0),
        title: Text(option.label, style: context.text.labelLarge),
        subtitle: option.description.isEmpty
            ? null
            : Text(option.description, style: context.text.bodySmall),
      ),
    );
  }
}

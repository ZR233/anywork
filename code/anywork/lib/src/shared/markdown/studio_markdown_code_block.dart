import 'package:gpt_markdown/custom_widgets/code_field.dart';
import 'package:gpt_markdown/gpt_markdown.dart';
import 'package:material_ui/material_ui.dart';

import '../../app/theme/material3_theme.dart';
import '../../l10n/app_localizations.dart';
import '../../l10n/studio_l10n.dart';

/// The Markdown renderer's code widget, without reparsing literal source.
class StudioMarkdownCodeBlock extends StatelessWidget {
  const StudioMarkdownCodeBlock({
    required this.code,
    this.language = 'plaintext',
    this.label,
    this.showCopy = true,
    this.limitPreview = false,
    super.key,
  });

  final String code;
  final String language;
  final String? label;
  final bool showCopy;
  final bool limitPreview;

  Widget _field(BuildContext context, String text, {required bool copy}) {
    final localizations = Localizations.of<AppLocalizations>(
      context,
      AppLocalizations,
    );
    final scheme = Theme.of(context).colorScheme;
    final style = studioMarkdownCodeBlockStyle(scheme)
        .copyWith(
          showCopyButton: copy,
          copyLabel: localizations?.markdownCopyCode,
          copiedLabel: localizations?.markdownCodeCopied,
        )
        .merge(GptMarkdownTheme.of(context).styleSheet.codeBlock)
        .resolve(scheme);
    return CodeField(
      name: language.trim().isEmpty ? 'plaintext' : language,
      codes: text,
      style: style,
      scalesItsOwnText: true,
    );
  }

  @override
  Widget build(BuildContext context) {
    final preview = limitPreview ? _preview(code) : code;
    final truncated = preview.length != code.length;
    final field = _field(context, preview, copy: showCopy && !truncated);
    if (label == null && !truncated) return field;
    return Column(
      crossAxisAlignment: CrossAxisAlignment.stretch,
      mainAxisSize: MainAxisSize.min,
      spacing: 4,
      children: [
        if (label case final label?)
          Text(label, style: Theme.of(context).textTheme.labelMedium),
        field,
        if (truncated)
          Align(
            alignment: AlignmentDirectional.centerEnd,
            child: TextButton(
              onPressed: () => showDialog<void>(
                context: context,
                builder: (context) => AlertDialog(
                  title: label == null ? null : Text(label!),
                  content: SizedBox(
                    width: 720,
                    child: SingleChildScrollView(
                      child: _field(context, code, copy: showCopy),
                    ),
                  ),
                  actions: [
                    TextButton(
                      onPressed: () => Navigator.of(context).pop(),
                      child: Text(
                        MaterialLocalizations.of(context).closeButtonLabel,
                      ),
                    ),
                  ],
                ),
              ),
              child: Text('… ${context.l10n.timelineOutcomeShowMore}'),
            ),
          ),
      ],
    );
  }

  static String _preview(String text) {
    var end = 0;
    var lines = 1;
    for (final rune in text.runes) {
      if (end >= 2048 || (rune == 0x0a && lines == 14)) {
        return text.substring(0, end);
      }
      if (rune == 0x0a) lines++;
      end += rune > 0xffff ? 2 : 1;
    }
    return text;
  }
}

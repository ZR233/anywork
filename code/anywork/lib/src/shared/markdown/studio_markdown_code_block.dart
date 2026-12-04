import 'package:material_ui/material_ui.dart';

import 'studio_markdown.dart';
import 'studio_markdown_variant.dart';

/// Fences literal content without letting embedded Markdown escape.
/// An additional separator LF preserves an existing trailing LF in CodeField.
String buildStudioMarkdownCodeFence(String code, {String language = ''}) {
  var longest = 0;
  for (final match in RegExp(r'`+').allMatches(code)) {
    if (match.end - match.start > longest) longest = match.end - match.start;
  }
  final fence = '`' * (longest < 3 ? 3 : longest + 1);
  final token = language.trim();
  if (token.isNotEmpty && !RegExp(r'^[A-Za-z0-9_+-]+$').hasMatch(token)) {
    throw ArgumentError.value(
      language,
      'language',
      'Expected a language token',
    );
  }
  return '$fence$token\n$code\n$fence';
}

/// Native Markdown code block: syntax highlighting and localized copy control.
class StudioMarkdownCodeBlock extends StatelessWidget {
  const StudioMarkdownCodeBlock({
    required this.code,
    this.language = 'plaintext',
    this.label,
    super.key,
  });

  final String code;
  final String language;
  final String? label;

  @override
  Widget build(BuildContext context) {
    final block = StudioMarkdown(
      id: 'literal-code',
      text: buildStudioMarkdownCodeFence(
        code,
        language: language.trim().isEmpty ? 'plaintext' : language,
      ),
      variant: StudioMarkdownVariant.compact,
      isSafeLink: (_) => false,
      onLink: (_) {},
    );
    return label == null
        ? block
        : Column(
            crossAxisAlignment: CrossAxisAlignment.stretch,
            mainAxisSize: MainAxisSize.min,
            children: [
              Text(label!, style: Theme.of(context).textTheme.labelMedium),
              const SizedBox(height: 4),
              block,
            ],
          );
  }
}

import 'package:gpt_markdown/custom_widgets/code_field.dart';
import 'package:gpt_markdown/gpt_markdown.dart';
import 'package:material_ui/material_ui.dart';

import 'studio_markdown.dart';
import 'studio_markdown_variant.dart';

/// Renders source already identified by its producer, without Markdown parsing.
/// The internal package import is pinned by pubspec.lock and intentionally
/// centralized in this Markdown module.
class StudioMarkdownCodeField extends StatelessWidget {
  const StudioMarkdownCodeField({
    required this.name,
    required this.code,
    this.showCopyButton = true,
    super.key,
  });

  final String name;
  final String code;
  final bool showCopyButton;

  @override
  Widget build(BuildContext context) {
    final override = studioMarkdownCodeBlockStyle(
      context,
      style: null,
      variant: StudioMarkdownVariant.conversation,
    );
    final theme = GptMarkdownTheme.of(context).styleSheet.codeBlock;
    final resolved = override
        .merge(theme)
        .copyWith(showCopyButton: showCopyButton)
        .resolve(Theme.of(context).colorScheme);
    return CodeField(
      name: name,
      codes: code,
      style: resolved,
      highlightCode: true,
      scalesItsOwnText: true,
    );
  }
}

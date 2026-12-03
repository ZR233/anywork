import 'package:material_ui/material_ui.dart';
import 'package:gpt_markdown/gpt_markdown.dart';

import '../../../../app/theme/studio_tokens.dart';
import '../../../../l10n/app_localizations.dart';
import 'timeline_plain_text.dart';

/// Shared body renderer for completed and streaming text. Only syntax-free
/// messages use standard Flutter Text; Markdown uses GptMarkdown's built-in
/// renderers (including syntax-highlighted code blocks with copy controls and
/// dollar-sign LaTeX) with explicit media/link safety actions and soft-wrapping
/// tables. Never repair, trim or insert characters into canonical text.
///
/// Newlines, indentation, colons, bare emails and single currency `$` signs do
/// not opt ordinary text into Markdown: its native Text selection preserves the
/// complete source. Paired `$` candidates route to GptMarkdown, whose
/// `DollarMathCloser` separates inline/block LaTeX from price pairs.
bool timelineNeedsSafeMarkdown(String text) =>
    // A leading dash/plus may start a list or a thematic break (`---`).
    // Route candidates, not a second Markdown parser: GptMarkdown decides.
    RegExp(r'^ {0,3}(?:[-+]|\d+[.)]\s+)', multiLine: true).hasMatch(text) ||
    RegExp(r'[\\`*_\[\]()#>~!|]').hasMatch(text) ||
    text.contains('://') ||
    RegExp(r'www\.', caseSensitive: false).hasMatch(text) ||
    text.indexOf(r'$') != text.lastIndexOf(r'$');

class TimelineMarkdown extends StatelessWidget {
  const TimelineMarkdown({
    super.key,
    required this.id,
    required this.text,
    required this.onLink,
    required this.isSafeLink,
    required this.imageBuilder,
    this.style,
    this.maxLines,
    this.overflow,
    this.inlineCodeBackgroundColor,
  });
  final String id;
  final String text;
  final ValueChanged<String> onLink;
  final bool Function(String) isSafeLink;
  final Widget Function(BuildContext, String) imageBuilder;
  final TextStyle? style;
  final int? maxLines;
  final TextOverflow? overflow;
  final Color? inlineCodeBackgroundColor;

  @override
  Widget build(BuildContext context) {
    final textStyle = style ?? context.text.bodyMedium?.copyWith(height: 1.57);
    final singleLine = maxLines == 1;
    if (!singleLine && !timelineNeedsSafeMarkdown(text)) {
      return TimelinePlainText(id: id, text: text, style: textStyle);
    }
    final l10n = Localizations.of<AppLocalizations>(context, AppLocalizations);
    return DefaultTextStyle.merge(
      softWrap: !singleLine,
      child: GptMarkdown(
        text,
        key: ValueKey('gpt-markdown-$id'),
        style: textStyle,
        maxLines: maxLines,
        overflow: overflow,
        useDollarSignsForLatex: true,
        // No global onLinkTap: unsafe targets must keep their text without any
        // gesture instead of relying on a final callback to refuse the launch.
        inlineLinkBuilder: (link) {
          if (!isSafeLink(link.url)) {
            return TextSpan(children: link.labelSpans, style: link.style);
          }
          return LinkTextSpan.wrapping(
            children: link.labelSpans,
            url: link.url,
            linkStyle: link.linkStyle,
            style: link.style,
            hoverStyle: link.hoverStyle,
            onTap: () => onLink(link.url),
          );
        },
        inlineSourceTagBuilder: (tag) {
          final url = tag.url;
          return SourceTagBuildDetails(
            context: tag.context,
            config: tag.config,
            style: tag.style,
            id: tag.id,
            url: url,
            sourceTagStyle: tag.sourceTagStyle,
            onTap: url != null && isSafeLink(url) ? () => onLink(url) : null,
          ).defaultSpan();
        },
        imageBuilder: (context, url, _, _) => imageBuilder(context, url),
        styleSheet: GptMarkdownStyleSheet(
          codeBlock: CodeBlockStyle(
            fontSize: style?.fontSize,
            copyLabel: l10n?.markdownCopyCode,
            copiedLabel: l10n?.markdownCodeCopied,
          ),
          table: TableStyle(
            overflow: TableOverflow.wrap,
            borderColor: context.colors.outlineVariant,
            headerBackground: context.colors.surfaceContainerLow,
            headerTextStyle: const TextStyle(fontWeight: FontWeight.w600),
            cellPadding: const EdgeInsets.symmetric(
              horizontal: 10,
              vertical: 8,
            ),
          ),
        ),
        inlineCodeStyle: InlineCodeStyle(
          fontFamily: studioCodeFontFamily,
          borderWidth: 0,
          backgroundColor:
              inlineCodeBackgroundColor ?? context.colors.surfaceContainerLow,
        ),
        blockQuoteBuilder: singleLine ? (_, content, _) => content : null,
        hrBuilder: singleLine ? (_, _) => const SizedBox.shrink() : null,
        codeBuilder: singleLine
            ? (context, name, code, closed) {
                final compactCode = code
                    .replaceAll(RegExp(r'[\r\n]+'), ' ')
                    .trim();
                final label = compactCode.isNotEmpty
                    ? compactCode
                    : name.trim();
                if (label.isEmpty) {
                  return const SizedBox.shrink();
                }
                return Text(
                  label,
                  maxLines: 1,
                  softWrap: false,
                  overflow: TextOverflow.ellipsis,
                  style: textStyle?.copyWith(fontFamily: studioCodeFontFamily),
                );
              }
            : null,
      ),
    );
  }
}

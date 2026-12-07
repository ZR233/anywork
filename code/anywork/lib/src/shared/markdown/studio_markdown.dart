import 'package:gpt_markdown/gpt_markdown.dart';
import 'package:material_ui/material_ui.dart';

import '../../app/theme/studio_tokens.dart';
import '../../l10n/app_localizations.dart';
import 'studio_markdown_policy.dart';
import 'studio_markdown_variant.dart';
import 'studio_plain_text.dart';

/// Shared Markdown renderer for all reading surfaces in Studio.
///
/// Only syntax-free messages use standard Flutter Text ([StudioPlainText]);
/// Markdown uses GptMarkdown's built-in renderers (including syntax-highlighted
/// code blocks with copy controls and dollar-sign LaTeX) with explicit media
/// and link safety boundaries from [StudioMarkdownScope] (or per-widget
/// overrides) and soft-wrapping tables. Never repair, trim or insert characters
/// into canonical text.
///
/// Newlines, indentation, colons, bare emails and single currency `$` signs do
/// not opt ordinary text into Markdown: its native Text selection preserves the
/// complete source. Paired `$` candidates route to GptMarkdown, whose
/// `DollarMathCloser` separates inline/block LaTeX from price pairs.
bool studioMarkdownNeedsRichRenderer(String text) =>
    // A leading dash/plus may start a list or a thematic break (`---`).
    // Route candidates, not a second Markdown parser: GptMarkdown decides.
    RegExp(r'^ {0,3}(?:[-+]|\d+[.)]\s+)', multiLine: true).hasMatch(text) ||
    RegExp(r'[\\`*_\[\]()#>~!|]').hasMatch(text) ||
    text.contains('://') ||
    RegExp(r'www\.', caseSensitive: false).hasMatch(text) ||
    text.indexOf(r'$') != text.lastIndexOf(r'$');

/// Code-block overrides shared by Markdown fences and explicitly authored
/// execution source. Keep theme resolution and localized copy labels here.
CodeBlockStyle studioMarkdownCodeBlockStyle(
  BuildContext context, {
  required TextStyle? style,
  required StudioMarkdownVariant variant,
}) {
  final textStyle =
      style ?? StudioMarkdownTheme.defaultBodyStyle(context, variant);
  final l10n = Localizations.of<AppLocalizations>(context, AppLocalizations);
  return CodeBlockStyle(
    fontSize:
        style?.fontSize ??
        (variant == StudioMarkdownVariant.compact ? textStyle?.fontSize : null),
    copyLabel: l10n?.markdownCopyCode,
    copiedLabel: l10n?.markdownCodeCopied,
  );
}

class StudioMarkdown extends StatelessWidget {
  const StudioMarkdown({
    super.key,
    required this.id,
    required this.text,
    this.variant = StudioMarkdownVariant.conversation,
    this.onLink,
    this.isSafeLink,
    this.imageBuilder,
    this.style,
    this.maxLines,
    this.overflow,
    this.inlineCodeBackgroundColor,
  });

  final String id;
  final String text;
  final StudioMarkdownVariant variant;
  final ValueChanged<String>? onLink;
  final StudioMarkdownLinkPredicate? isSafeLink;
  final StudioMarkdownImageBuilder? imageBuilder;
  final TextStyle? style;
  final int? maxLines;
  final TextOverflow? overflow;
  final Color? inlineCodeBackgroundColor;

  @override
  Widget build(BuildContext context) {
    final singleLine =
        variant == StudioMarkdownVariant.singleLineSummary || maxLines == 1;
    final effectiveMaxLines =
        maxLines ??
        (variant == StudioMarkdownVariant.singleLineSummary ? 1 : null);
    final effectiveOverflow =
        overflow ??
        (variant == StudioMarkdownVariant.singleLineSummary
            ? TextOverflow.ellipsis
            : null);
    final textStyle =
        style ?? StudioMarkdownTheme.defaultBodyStyle(context, variant);
    if (!singleLine && !studioMarkdownNeedsRichRenderer(text)) {
      return StudioPlainText(id: id, text: text, style: textStyle);
    }

    final policy = StudioMarkdownScope.of(context);
    final effectiveIsSafeLink =
        isSafeLink ?? (singleLine ? (_) => false : policy.isSafeLink);
    final effectiveOnLink =
        onLink ??
        (singleLine ? (_) {} : (String url) => policy.onLink(context, url));
    final effectiveImageBuilder = imageBuilder ?? policy.imageBuilder;

    Widget rendered = DefaultTextStyle.merge(
      softWrap: !singleLine,
      child: GptMarkdown(
        text,
        key: ValueKey('gpt-markdown-$id'),
        style: textStyle,
        maxLines: effectiveMaxLines,
        overflow: effectiveOverflow,
        useDollarSignsForLatex: true,
        // No global onLinkTap: unsafe targets must keep their text without any
        // gesture instead of relying on a final callback to refuse the launch.
        inlineLinkBuilder: (link) {
          if (!effectiveIsSafeLink(link.url)) {
            return TextSpan(children: link.labelSpans, style: link.style);
          }
          return LinkTextSpan.wrapping(
            children: link.labelSpans,
            url: link.url,
            linkStyle: link.linkStyle,
            style: link.style,
            hoverStyle: link.hoverStyle,
            onTap: () => effectiveOnLink(link.url),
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
            onTap: url != null && effectiveIsSafeLink(url)
                ? () => effectiveOnLink(url)
                : null,
          ).defaultSpan();
        },
        imageBuilder: (context, url, _, _) =>
            effectiveImageBuilder(context, url),
        styleSheet: GptMarkdownStyleSheet(
          codeBlock: studioMarkdownCodeBlockStyle(
            context,
            style: style,
            variant: variant,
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

    if (variant != StudioMarkdownVariant.conversation) {
      rendered = StudioMarkdownTheme(
        variant: variant,
        baseStyle: textStyle,
        child: rendered,
      );
    }
    return rendered;
  }
}

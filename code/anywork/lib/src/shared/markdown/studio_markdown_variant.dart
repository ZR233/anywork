import 'package:gpt_markdown/gpt_markdown.dart';
import 'package:material_ui/material_ui.dart';

import '../../app/theme/studio_tokens.dart';

/// Semantic typography and layout presets for [StudioMarkdown].
enum StudioMarkdownVariant {
  /// Standard timeline conversation body typography and heading metrics.
  conversation,

  /// Long-form document typography for Plan and Markdown file surfaces.
  document,

  /// Compact 13px typography for sidebars, agent info, LSP, and live status.
  compact,

  /// Single-line inline summary for live reasoning/work group headers.
  singleLineSummary,
}

/// Applies the [GptMarkdownTheme] adjustments corresponding to [variant] while
/// preserving the ambient `styleSheet`, `inlineCode`, and link colors.
class StudioMarkdownTheme extends StatelessWidget {
  const StudioMarkdownTheme({
    super.key,
    required this.variant,
    this.baseStyle,
    required this.child,
  });

  final StudioMarkdownVariant variant;
  final TextStyle? baseStyle;
  final Widget child;

  static TextStyle? defaultBodyStyle(
    BuildContext context,
    StudioMarkdownVariant variant,
  ) => switch (variant) {
    StudioMarkdownVariant.conversation || StudioMarkdownVariant.document =>
      context.text.bodyMedium?.copyWith(height: 1.57),
    StudioMarkdownVariant.compact => context.text.bodySmall?.copyWith(
      fontSize: 13,
      height: 1.5,
    ),
    StudioMarkdownVariant.singleLineSummary => context.text.bodySmall?.copyWith(
      color: context.colors.onSurfaceVariant,
      height: 1.5,
    ),
  };

  @override
  Widget build(BuildContext context) {
    if (variant == StudioMarkdownVariant.conversation) {
      return child;
    }
    final base = GptMarkdownTheme.of(context);
    final text = Theme.of(context).textTheme;

    switch (variant) {
      case StudioMarkdownVariant.conversation:
        return child;
      case StudioMarkdownVariant.document:
        TextStyle heading(TextStyle? style, double size, double height) =>
            (style ?? text.bodyMedium ?? DefaultTextStyle.of(context).style)
                .copyWith(
                  fontSize: size,
                  height: height,
                  fontWeight: FontWeight.w600,
                );
        TextStyle minorHeading(TextStyle? style) => heading(
          style,
          (style?.fontSize ?? 16).clamp(0, 16).toDouble(),
          1.5,
        );
        return GptMarkdownTheme(
          gptThemeData: base.copyWith(
            h1: heading(base.h1 ?? text.headlineLarge, 24, 1.4),
            h2: heading(base.h2 ?? text.headlineMedium, 18, 1.5),
            h3: heading(base.h3 ?? text.headlineSmall, 16, 1.5),
            h4: minorHeading(base.h4 ?? text.titleLarge),
            h5: minorHeading(base.h5 ?? text.titleMedium),
            h6: minorHeading(base.h6 ?? text.titleSmall),
            autoAddDividerLineAfterH1: false,
          ),
          child: child,
        );
      case StudioMarkdownVariant.compact:
        TextStyle compactHeading(
          TextStyle? style,
          double size,
          FontWeight weight,
        ) => (style ?? text.bodySmall ?? DefaultTextStyle.of(context).style)
            .copyWith(fontSize: size, fontWeight: weight, height: 1.35);
        return GptMarkdownTheme(
          gptThemeData: base.copyWith(
            h1: compactHeading(text.titleMedium, 16, FontWeight.w700),
            h2: compactHeading(text.titleSmall, 15, FontWeight.w700),
            h3: compactHeading(text.titleSmall, 14, FontWeight.w600),
            h4: compactHeading(text.titleSmall, 15, FontWeight.w700),
            h5: compactHeading(text.bodyMedium, 14, FontWeight.w600),
            h6: compactHeading(text.bodySmall, 13, FontWeight.w600),
            autoAddDividerLineAfterH1: false,
          ),
          child: child,
        );
      case StudioMarkdownVariant.singleLineSummary:
        final headingStyle = (baseStyle ?? defaultBodyStyle(context, variant))
            ?.copyWith(fontWeight: FontWeight.w600);
        return GptMarkdownTheme(
          gptThemeData: base.copyWith(
            h1: headingStyle,
            h2: headingStyle,
            h3: headingStyle,
            h4: headingStyle,
            h5: headingStyle,
            h6: headingStyle,
            autoAddDividerLineAfterH1: false,
          ),
          child: child,
        );
    }
  }
}

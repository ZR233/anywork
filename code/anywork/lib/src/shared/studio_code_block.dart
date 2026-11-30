import 'package:material_ui/material_ui.dart';

import '../app/theme/studio_tokens.dart';

class StudioCodeBlock extends StatelessWidget {
  const StudioCodeBlock({
    required this.text,
    this.language,
    this.maxHeight,
    this.margin = EdgeInsets.zero,
    this.padding = const EdgeInsets.all(12),
    this.horizontalScroll = true,
    this.showHorizontalScrollbar = false,
    this.backgroundColor,
    this.headerBackgroundColor,
    this.borderColor,
    this.borderRadius,
    this.textStyle,
    this.languageTextStyle,
    super.key,
  });

  final String text;
  final String? language;
  final double? maxHeight;
  final EdgeInsetsGeometry margin;
  final EdgeInsetsGeometry padding;
  final bool horizontalScroll;
  final bool showHorizontalScrollbar;
  final Color? backgroundColor;
  final Color? headerBackgroundColor;
  final Color? borderColor;
  final Radius? borderRadius;
  final TextStyle? textStyle;
  final TextStyle? languageTextStyle;

  @override
  Widget build(BuildContext context) {
    final colors = Theme.of(context).colorScheme;
    final textTheme = Theme.of(context).textTheme;
    final languageLabel = language?.trim() ?? '';
    final codeTextStyle =
        (textStyle ??
                textTheme.bodyMedium?.copyWith(
                  color: colors.onSurface,
                  fontSize: (textTheme.bodyMedium?.fontSize ?? 14) * 0.92,
                  height: 1.35,
                ))
            ?.copyWith(fontFamily: studioCodeFontFamily);

    Widget codeBody = Padding(
      padding: padding,
      // Join the surrounding document selection instead of creating a separate
      // editable selection boundary. Standalone code keeps its own selection.
      child: SelectionContainer.maybeOf(context) == null
          ? SelectableText(text, style: codeTextStyle)
          : Text(text, style: codeTextStyle),
    );
    if (horizontalScroll) {
      codeBody = showHorizontalScrollbar
          ? _VisibleCodeScroll(child: codeBody)
          : SingleChildScrollView(
              scrollDirection: Axis.horizontal,
              child: codeBody,
            );
    }
    if (maxHeight != null) {
      codeBody = ConstrainedBox(
        constraints: BoxConstraints(maxHeight: maxHeight!),
        child: SingleChildScrollView(child: codeBody),
      );
    }

    return Container(
      width: double.infinity,
      margin: margin,
      decoration: BoxDecoration(
        color: backgroundColor ?? colors.surfaceContainerLow,
        borderRadius: BorderRadius.all(
          borderRadius ?? Radius.circular(StudioRadii.sm),
        ),
        border: Border.all(color: borderColor ?? colors.outlineVariant),
      ),
      clipBehavior: Clip.antiAlias,
      child: languageLabel.isEmpty
          ? codeBody
          : Column(
              crossAxisAlignment: CrossAxisAlignment.stretch,
              mainAxisSize: MainAxisSize.min,
              children: [
                DecoratedBox(
                  decoration: BoxDecoration(
                    color: headerBackgroundColor ?? colors.surfaceContainerHigh,
                  ),
                  child: Padding(
                    padding: const EdgeInsets.fromLTRB(12, 7, 12, 6),
                    child: Text(
                      languageLabel,
                      style:
                          languageTextStyle ??
                          textTheme.labelSmall?.copyWith(
                            color: colors.onSurfaceVariant,
                          ),
                    ),
                  ),
                ),
                codeBody,
              ],
            ),
    );
  }
}

class _VisibleCodeScroll extends StatefulWidget {
  const _VisibleCodeScroll({required this.child});

  final Widget child;

  @override
  State<_VisibleCodeScroll> createState() => _VisibleCodeScrollState();
}

class _VisibleCodeScrollState extends State<_VisibleCodeScroll> {
  final _scrollController = ScrollController();

  @override
  void dispose() {
    _scrollController.dispose();
    super.dispose();
  }

  @override
  Widget build(BuildContext context) => Scrollbar(
    controller: _scrollController,
    thumbVisibility: true,
    child: ScrollConfiguration(
      behavior: ScrollConfiguration.of(context).copyWith(scrollbars: false),
      child: SingleChildScrollView(
        controller: _scrollController,
        primary: false,
        scrollDirection: Axis.horizontal,
        child: widget.child,
      ),
    ),
  );
}

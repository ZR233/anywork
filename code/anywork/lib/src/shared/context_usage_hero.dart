import 'package:material_ui/material_ui.dart';

import '../app/theme/studio_tokens.dart';

/// Shared layout and typography for the context-usage detail's primary row.
///
/// Callers retain ownership of their amount and percentage formatting, color,
/// and any platform-specific typography or narrow-layout adjustments.
class ContextUsageHero extends StatelessWidget {
  const ContextUsageHero({
    super.key,
    required this.amountLabel,
    required this.percentLabel,
    required this.percentColor,
    this.amountFontSize,
    this.percentFontSize,
    this.lineHeight,
    this.overflowSpacing = 0,
  });

  final String amountLabel;
  final String percentLabel;
  final Color percentColor;
  final double? amountFontSize;
  final double? percentFontSize;
  final double? lineHeight;
  final double overflowSpacing;

  @override
  Widget build(BuildContext context) {
    final amountStyle = context.text.titleLarge?.copyWith(
      fontSize: amountFontSize,
      height: lineHeight,
      fontWeight: FontWeight.w600,
      color: context.colors.onSurface,
      fontFeatures: const [FontFeature.tabularFigures()],
    );
    final percentStyle = context.text.titleMedium?.copyWith(
      fontSize: percentFontSize,
      height: lineHeight,
      fontWeight: FontWeight.w700,
      color: percentColor,
      fontFeatures: const [FontFeature.tabularFigures()],
    );

    return OverflowBar(
      spacing: 12,
      overflowSpacing: overflowSpacing,
      alignment: MainAxisAlignment.spaceBetween,
      overflowAlignment: OverflowBarAlignment.end,
      children: [
        Text(amountLabel, style: amountStyle),
        Text(percentLabel, style: percentStyle),
      ],
    );
  }
}

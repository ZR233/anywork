import 'package:material_ui/material_ui.dart';

import '../../app/theme/studio_tokens.dart';

/// Shared 38px conversation footer with independently composed left and right
/// slots. No width threshold hides entries; narrow windows can scroll the row.
class StatusBarLayout extends StatelessWidget {
  const StatusBarLayout({
    required this.leftSlot,
    required this.rightSlot,
    super.key,
  });

  final Widget leftSlot;
  final Widget rightSlot;

  @override
  Widget build(BuildContext context) => DecoratedBox(
    decoration: BoxDecoration(
      color: context.colors.surfaceContainerLow,
      border: Border(top: BorderSide(color: context.colors.outlineVariant)),
    ),
    child: SizedBox(
      width: double.infinity,
      height: 38,
      child: Padding(
        padding: const EdgeInsets.symmetric(horizontal: 8),
        child: LayoutBuilder(
          builder: (context, constraints) => SingleChildScrollView(
            scrollDirection: Axis.horizontal,
            child: ConstrainedBox(
              constraints: BoxConstraints(minWidth: constraints.maxWidth),
              child: Row(
                mainAxisAlignment: MainAxisAlignment.spaceBetween,
                children: [leftSlot, const SizedBox(width: 12), rightSlot],
              ),
            ),
          ),
        ),
      ),
    ),
  );
}

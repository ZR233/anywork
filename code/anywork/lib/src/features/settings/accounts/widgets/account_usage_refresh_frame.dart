import 'package:material_ui/material_ui.dart';

/// Keeps refresh progress on the rounded usage surface's top edge, out of flow.
class AccountUsageRefreshFrame extends StatelessWidget {
  const AccountUsageRefreshFrame({
    required this.refreshing,
    required this.child,
    this.borderRadius = const BorderRadius.all(Radius.circular(12)),
    super.key,
  });

  final bool refreshing;
  final Widget child;
  final BorderRadius borderRadius;

  @override
  Widget build(BuildContext context) => ClipRRect(
    borderRadius: borderRadius,
    child: Stack(
      children: [
        child,
        if (refreshing)
          const Positioned(
            top: 0,
            left: 0,
            right: 0,
            child: LinearProgressIndicator(minHeight: 2),
          ),
      ],
    ),
  );
}

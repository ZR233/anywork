import 'package:material_ui/material_ui.dart';

/// One selection boundary for expanded activity groups, including live lists.
class TimelineExpandedItems extends StatelessWidget {
  const TimelineExpandedItems({required this.child, super.key});
  final Widget child;

  TimelineExpandedItems.list({required List<Widget> children, super.key})
    : child = _ExpandedItemsColumn(children: children);

  @override
  Widget build(BuildContext context) =>
      SelectionContainer.maybeOf(context) == null
      ? SelectionArea(child: child)
      : child;
}

class _ExpandedItemsColumn extends StatelessWidget {
  const _ExpandedItemsColumn({required this.children});
  final List<Widget> children;

  @override
  Widget build(BuildContext context) => Column(
    mainAxisSize: MainAxisSize.min,
    crossAxisAlignment: CrossAxisAlignment.stretch,
    children: children,
  );
}

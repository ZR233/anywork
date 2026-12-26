import 'package:material_ui/material_ui.dart';

import 'timeline_activity_row.dart';

/// The live top line, whether the work currently has one item or many.
class WorkGroupActivityHeader extends StatelessWidget {
  const WorkGroupActivityHeader({
    required this.label,
    required this.icon,
    required this.expandable,
    required this.expanded,
    this.iconColor,
    this.indicatorStyle = TimelineActivityIndicatorStyle.restingCat,
    this.meta,
    this.metaKey,
    this.labelWidget,
    this.semanticsLabel,
    super.key,
  });

  final String label;
  final IconData icon;
  final Color? iconColor;
  final bool expandable;
  final bool expanded;
  final TimelineActivityIndicatorStyle indicatorStyle;
  final String? meta;
  final Key? metaKey;
  final Widget? labelWidget;
  final String? semanticsLabel;

  @override
  Widget build(BuildContext context) {
    return TimelineActivityRow(
      label: label,
      labelWidget: labelWidget,
      semanticsLabel: semanticsLabel,
      icon: icon,
      iconColor: iconColor,
      active: true,
      emphasized: true,
      header: true,
      expandable: expandable,
      expanded: expanded,
      indicatorStyle: indicatorStyle,
      meta: meta,
      metaKey: metaKey,
    );
  }
}

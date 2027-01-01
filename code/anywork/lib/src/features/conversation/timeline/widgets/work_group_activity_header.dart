import 'package:material_ui/material_ui.dart';

import '../../../../app/theme/studio_tokens.dart';
import '../../../../l10n/studio_l10n.dart';
import 'timeline_activity_clock.dart';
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

/// Native 和 ACP 共用历史工作组标题。只在起止时间已知时显示时长。
TimelineActivityRow sealedWorkGroupHeader(
  BuildContext context, {
  required int? seconds,
  required bool expanded,
  required bool expandable,
  Key? labelKey,
  Widget? trailing,
  String? trailingSemantics,
}) {
  final label = seconds == null
      ? context.l10n.timelineGroupRecord
      : activityDurationLabel(
          context,
          seconds,
          kind: ActivityDurationKind.worked,
        );
  return TimelineActivityRow(
    label: label,
    labelKey: labelKey,
    labelColor: context.colors.onSurfaceVariant,
    iconColor: context.colors.onSurfaceVariant.withValues(alpha: .78),
    expanded: expanded,
    expandable: expandable,
    trailing: trailing,
    trailingSemantics: trailingSemantics,
    semanticsLabel: trailingSemantics == null
        ? label
        : '$label，$trailingSemantics',
  );
}

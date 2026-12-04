import 'package:material_ui/material_ui.dart';

import '../tools/support/tool_detail_panel.dart';
import 'timeline_activity_row.dart';

/// Shared item disclosure for protocol adapters and Native group members.
class TimelineExpandableItem extends StatelessWidget {
  const TimelineExpandableItem({
    required this.titleBuilder,
    this.children = const [],
    this.detailChildren,
    this.initiallyExpanded = false,
    this.onExpansionChanged,
    this.enabled = true,
    this.disclosureKey,
    this.childrenPadding = EdgeInsets.zero,
    super.key,
  });

  final Widget Function(BuildContext, bool) titleBuilder;
  final List<Widget> children;
  final List<Widget>? detailChildren;
  final bool initiallyExpanded;
  final ValueChanged<bool>? onExpansionChanged;
  final bool enabled;
  final Key? disclosureKey;
  final EdgeInsetsGeometry childrenPadding;

  @override
  Widget build(BuildContext context) => TimelineActivityTileTheme(
    child: Theme(
      data: Theme.of(context).copyWith(dividerColor: Colors.transparent),
      child: TimelineActivityDisclosure(
        key: disclosureKey,
        titleBuilder: titleBuilder,
        initiallyExpanded: initiallyExpanded,
        onExpansionChanged: onExpansionChanged,
        enabled: enabled,
        childrenPadding: childrenPadding,
        children: [
          ...children,
          if (detailChildren case final details?)
            TimelineToolDetailPanel(children: details),
        ],
      ),
    ),
  );
}

import 'package:material_ui/material_ui.dart';

import '../../../../../../l10n/app_localizations.dart';
import '../../../state/tool_presentation.dart';
import '../../tool_item_adapter.dart';
import '../generic/generic_tool_item.dart';

/// A control call observes the Host, it is not itself a Program or a Process.
/// The generic body keeps the original public reply opaque.
class HostControlToolItem extends GenericToolItem {
  const HostControlToolItem(this.name);

  final String name;

  @override
  String get id => 'studio.host.$name';

  @override
  TimelineToolMatcher get matcher => TimelineToolMatcher.custom(
    (context) => context.presentationContract == id,
  );

  @override
  String displayName(AppLocalizations l10n, TimelineToolPresentation item) =>
      switch (name) {
        'api' => l10n.acpToolDiscoverTools,
        'task' => l10n.acpToolManageTasks,
        'wait' => l10n.timelineToolNameWait,
        _ => super.displayName(l10n, item),
      };

  @override
  TimelineToolIcon buildIcon(TimelineToolItemContext context) =>
      TimelineToolIcon.data(switch (name) {
        'api' => Icons.manage_search,
        'task' => Icons.task_alt,
        'wait' => Icons.hourglass_empty,
        _ => Icons.build_outlined,
      });
}

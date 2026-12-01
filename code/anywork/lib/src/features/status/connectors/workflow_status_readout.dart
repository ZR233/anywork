import 'package:anywork_client/models.dart';
import 'package:flutter_riverpod/flutter_riverpod.dart';
import 'package:material_ui/material_ui.dart';

import '../../../l10n/studio_l10n.dart';
import '../../../presentation/providers/mode_catalog_store.dart';
import '../views/workflow_graph_panel.dart';

class WorkflowStatusReadout extends ConsumerWidget {
  const WorkflowStatusReadout({
    required this.run,
    this.modeId,
    this.modeDisplayName,
    required this.expanded,
    this.onToggle,
    super.key,
  });

  final WorkflowRunView? run;
  final String? modeId;
  final String? modeDisplayName;
  final bool expanded;
  final VoidCallback? onToggle;

  @override
  Widget build(BuildContext context, WidgetRef ref) {
    final current = run;
    final id = current?.modeId ?? modeId;
    if (id == null) return const SizedBox.shrink();

    final catalog = ref.watch(modeCatalogStoreProvider).value;
    final deleted = catalog == null
        ? (current?.modeDeleted ?? false)
        : !catalog.modes.any((mode) => mode.id == id);
    final catalogFallback = modeDisplayName?.trim();
    final modeName = switch (current?.modeDisplayName) {
      final String name when name.isNotEmpty => name,
      _ when catalogFallback != null && catalogFallback.isNotEmpty =>
        catalogFallback,
      _ => context.workflowModeLabel(id),
    };
    var stateTitle = modeName;
    if (current != null) {
      stateTitle = current.currentStateTitle.isEmpty
          ? context.workflowStateLabel(current.currentStateId)
          : current.currentStateTitle;
    }
    final pill = WorkflowStatusPill(
      key: current == null
          ? null
          : ValueKey('workflow-state-${current.currentStateId}'),
      stateTitle: stateTitle,
      modeName: modeName,
      deleted: deleted,
      terminal: current?.terminal ?? false,
      expanded: expanded,
      onTap: onToggle,
    );
    return current == null
        ? pill
        : KeyedSubtree(
            key: ValueKey('workflow-runtime-${current.runId}'),
            child: pill,
          );
  }
}

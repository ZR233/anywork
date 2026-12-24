import 'package:material_ui/material_ui.dart';

import '../../app/theme/studio_tokens.dart';
import '../../domain/models/studio_models.dart';

class SettingsProjectSelector extends StatelessWidget {
  const SettingsProjectSelector({
    super.key,
    required this.projects,
    required this.selected,
    required this.label,
    required this.onSelected,
  });

  final List<StudioProject> projects;
  final StudioProject? selected;
  final String label;
  final ValueChanged<String> onSelected;

  @override
  Widget build(BuildContext context) {
    final project = selected;
    return PopupMenuButton<String>(
      enabled: projects.isNotEmpty,
      initialValue: project?.id,
      tooltip: label,
      requestFocus: true,
      onSelected: onSelected,
      itemBuilder: (context) => [
        for (final candidate in projects)
          PopupMenuItem(
            value: candidate.id,
            key: ValueKey('settings-project-${candidate.id}'),
            child: Padding(
              padding: const EdgeInsets.symmetric(vertical: 8),
              child: Column(
                crossAxisAlignment: CrossAxisAlignment.start,
                children: [
                  Text(candidate.name),
                  Text(
                    [?candidate.sshAlias, candidate.path].join(' · '),
                    style: context.text.bodySmall,
                  ),
                ],
              ),
            ),
          ),
      ],
      child: Container(
        constraints: const BoxConstraints(minHeight: 40),
        padding: const EdgeInsets.symmetric(horizontal: 10, vertical: 8),
        decoration: BoxDecoration(
          color: context.colors.surfaceContainerLowest,
          border: Border.all(color: context.colors.outlineVariant),
          borderRadius: BorderRadius.circular(StudioRadii.sm),
        ),
        child: Row(
          children: [
            Icon(
              project?.sshAlias == null
                  ? Icons.folder_outlined
                  : Icons.dns_outlined,
              size: 17,
            ),
            const SizedBox(width: 8),
            Expanded(
              child: Text(
                project == null
                    ? label
                    : [project.name, ?project.sshAlias].join(' · '),
                maxLines: 1,
                overflow: TextOverflow.ellipsis,
                style: context.text.labelMedium,
              ),
            ),
            const Icon(Icons.expand_more, size: 17),
          ],
        ),
      ),
    );
  }
}

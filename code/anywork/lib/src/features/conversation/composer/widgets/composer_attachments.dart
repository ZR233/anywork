import 'dart:async';
import 'dart:io';

import 'package:anywork_client/studio_client.dart'
    show AttachmentRef, AttachmentModalityView, ModelInputCapabilityView;
import 'package:material_ui/material_ui.dart';

import '../../../../l10n/studio_l10n.dart';
import '../../../../shared/studio_driver_keys.dart';
import '../../../../shared/widgets/studio_menu_button.dart';

class AttachmentMenu extends StatelessWidget {
  const AttachmentMenu({
    required this.enabled,
    required this.localCapabilities,
    required this.remoteCapabilities,
    required this.onPickLocal,
    required this.onAddUrl,
    super.key,
  });

  final bool enabled;
  final List<ModelInputCapabilityView> localCapabilities;
  final List<ModelInputCapabilityView> remoteCapabilities;
  final Future<void> Function(List<ModelInputCapabilityView>) onPickLocal;
  final Future<void> Function() onAddUrl;

  @override
  Widget build(BuildContext context) {
    return StudioMenuButton.icon(
      key: StudioDriverKeys.attachmentEntry,
      enabled: enabled,
      tooltip: context.l10n.composerAttachmentAddTooltip,
      icon: const Icon(Icons.attach_file),
      alignmentOffset: const Offset(6, 6),
      menuChildren: [
        MenuItemButton(
          key: StudioDriverKeys.attachmentLocal,
          overflowAxis: Axis.vertical,
          onPressed: enabled
              ? () => unawaited(onPickLocal(localCapabilities))
              : null,
          child: ListTile(
            leading: const Icon(Icons.folder_open_outlined),
            title: Text(context.l10n.composerAttachmentPickLocal),
          ),
        ),
        MenuItemButton(
          key: StudioDriverKeys.attachmentUrl,
          overflowAxis: Axis.vertical,
          onPressed: enabled ? () => unawaited(onAddUrl()) : null,
          child: ListTile(
            leading: const Icon(Icons.link),
            title: Text(context.l10n.composerAddUrlTitle),
          ),
        ),
      ],
    );
  }
}

class AttachmentReferenceRail extends StatelessWidget {
  const AttachmentReferenceRail({
    required this.attachments,
    required this.enabled,
    required this.onRemove,
    super.key,
  });

  final List<AttachmentRef> attachments;
  final bool enabled;
  final ValueChanged<String> onRemove;

  @override
  Widget build(BuildContext context) {
    return SizedBox(
      key: StudioDriverKeys.attachmentDraftRail,
      height: 72,
      child: ListView.separated(
        scrollDirection: Axis.horizontal,
        itemCount: attachments.length,
        separatorBuilder: (_, _) => const SizedBox(width: 8),
        itemBuilder: (context, index) {
          final attachment = attachments[index];
          return Container(
            key: StudioDriverKeys.attachmentDraft(attachment.id),
            width: 210,
            padding: const EdgeInsets.all(7),
            decoration: BoxDecoration(
              color: Theme.of(context).colorScheme.surfaceContainerLow,
              borderRadius: BorderRadius.circular(10),
            ),
            child: Row(
              children: [
                SizedBox.square(
                  dimension: 48,
                  child:
                      attachment.modality == AttachmentModalityView.image &&
                          attachment.previewBytes?.isNotEmpty == true
                      ? ClipRRect(
                          borderRadius: BorderRadius.circular(7),
                          child: Image.memory(
                            attachment.previewBytes!,
                            cacheWidth: 96,
                            fit: BoxFit.cover,
                            errorBuilder: (_, _, _) =>
                                const Icon(Icons.broken_image_outlined),
                          ),
                        )
                      : attachment.modality == AttachmentModalityView.image &&
                            attachment.localPath != null
                      ? Image.file(
                          File(attachment.localPath!),
                          cacheWidth: 96,
                          fit: BoxFit.cover,
                          errorBuilder: (_, _, _) =>
                              const Icon(Icons.broken_image_outlined),
                        )
                      : Icon(_attachmentIcon(attachment.modality)),
                ),
                const SizedBox(width: 8),
                Expanded(
                  child: Column(
                    crossAxisAlignment: CrossAxisAlignment.start,
                    mainAxisAlignment: MainAxisAlignment.center,
                    children: [
                      Text(
                        attachment.filename,
                        maxLines: 1,
                        overflow: TextOverflow.ellipsis,
                      ),
                      Text(
                        attachment.byteSize > 0
                            ? '${context.attachmentModalityLabel(attachment.modality)} · ${_formatBytes(attachment.byteSize)}'
                            : context.attachmentModalityLabel(
                                attachment.modality,
                              ),
                        key: StudioDriverKeys.attachmentModality(attachment.id),
                        style: Theme.of(context).textTheme.labelSmall,
                      ),
                    ],
                  ),
                ),
                IconButton(
                  key: StudioDriverKeys.attachmentRemove(attachment.id),
                  visualDensity: VisualDensity.compact,
                  tooltip: context.l10n.composerAttachmentRemoveTooltip,
                  onPressed: enabled ? () => onRemove(attachment.id) : null,
                  icon: const Icon(Icons.close, size: 18),
                ),
              ],
            ),
          );
        },
      ),
    );
  }
}

IconData _attachmentIcon(AttachmentModalityView modality) => switch (modality) {
  AttachmentModalityView.image => Icons.image_outlined,
  AttachmentModalityView.video => Icons.movie_outlined,
  AttachmentModalityView.file => Icons.insert_drive_file_outlined,
};

String _formatBytes(int bytes) {
  if (bytes < 1024) return '$bytes B';
  if (bytes < 1024 * 1024) return '${(bytes / 1024).toStringAsFixed(1)} KB';
  return '${(bytes / (1024 * 1024)).toStringAsFixed(1)} MB';
}

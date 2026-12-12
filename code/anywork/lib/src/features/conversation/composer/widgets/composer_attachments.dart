import 'dart:async';

import 'package:anywork_client/studio_client.dart'
    show
        AttachmentRef,
        AttachmentModalityView,
        ModelInputCapabilityView,
        ModelModalityView,
        SavedDraftAttachmentSource;
import 'package:material_ui/material_ui.dart';

import '../../../../l10n/studio_l10n.dart';
import '../../../../shared/draft_attachment_image.dart';
import '../../../../shared/studio_driver_keys.dart';
import '../../../../shared/widgets/attachment_display.dart';
import '../../../../shared/widgets/attachment_lightbox.dart';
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
    final audio = localCapabilities
        .where((input) => input.modality == ModelModalityView.audio)
        .toList();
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
        if (audio.isNotEmpty)
          MenuItemButton(
            overflowAxis: Axis.vertical,
            onPressed: enabled ? () => unawaited(onPickLocal(audio)) : null,
            child: ListTile(
              leading: const Icon(Icons.graphic_eq),
              title: Text(context.l10n.modalityAudio),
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

class AttachmentReferenceRail extends StatefulWidget {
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
  State<AttachmentReferenceRail> createState() =>
      _AttachmentReferenceRailState();
}

class _AttachmentReferenceRailState extends State<AttachmentReferenceRail> {
  final _storedImages = <String, ImageProvider<Object>?>{};

  Future<void> _readImage(String id, SavedDraftAttachmentSource source) async {
    try {
      final bytes = await source.read();
      if (mounted && _storedImages.containsKey(id) && bytes.isNotEmpty) {
        setState(() => _storedImages[id] = MemoryImage(bytes));
      }
    } catch (_) {
      // Keep the file card available when the preview cannot be loaded.
    }
  }

  @override
  Widget build(BuildContext context) {
    final activeAttachments = <String>{};
    for (final attachment in widget.attachments) {
      if (attachment.modality == AttachmentModalityView.image &&
          attachment.byteSize <= 2 * 1024 * 1024 &&
          (attachment.source is SavedDraftAttachmentSource)) {
        activeAttachments.add(attachment.id);
        if (!_storedImages.containsKey(attachment.id)) {
          _storedImages[attachment.id] = null;
          unawaited(
            _readImage(
              attachment.id,
              attachment.source as SavedDraftAttachmentSource,
            ),
          );
        }
      }
    }
    _storedImages.removeWhere((id, _) => !activeAttachments.contains(id));
    final images = <AttachmentImage>[];
    final thumbnails = <Widget>[];
    final files = <Widget>[];
    for (final attachment in widget.attachments) {
      final key = StudioDriverKeys.attachmentDraft(attachment.id);
      final removeKey = StudioDriverKeys.attachmentRemove(attachment.id);
      final removeTooltip = context.l10n.composerAttachmentRemoveTooltip;
      final onPressed = widget.enabled
          ? () => widget.onRemove(attachment.id)
          : null;
      if ((_storedImages[attachment.id] ?? draftAttachmentImage(attachment))
          case final provider?) {
        final index = images.length;
        final entry = AttachmentImage(
          filename: attachment.filename,
          image: provider,
        );
        images.add(entry);
        thumbnails.add(
          Stack(
            key: key,
            children: [
              AttachmentThumbnail(
                entry: entry,
                square: 60,
                draft: true,
                onOpen: () => showAttachmentLightbox(
                  context,
                  images: images,
                  initialIndex: index,
                  closeKey: StudioDriverKeys.timelineImageClose,
                ),
              ),
              PositionedDirectional(
                top: 2,
                end: 2,
                child: IconButton.filled(
                  key: removeKey,
                  tooltip: removeTooltip,
                  onPressed: onPressed,
                  style: IconButton.styleFrom(
                    minimumSize: const Size.square(20),
                    maximumSize: const Size.square(20),
                    padding: EdgeInsets.zero,
                    tapTargetSize: MaterialTapTargetSize.shrinkWrap,
                    backgroundColor: Colors.black87,
                    foregroundColor: Colors.white,
                  ),
                  icon: const Icon(Icons.close, size: 14),
                ),
              ),
            ],
          ),
        );
        continue;
      }
      files.add(
        AttachmentFilePill(
          key: key,
          filename: attachment.filename,
          byteSize: attachment.modality == AttachmentModalityView.image
              ? null
              : attachment.byteSize,
          icon: switch (attachment.modality) {
            AttachmentModalityView.image => Icons.link,
            AttachmentModalityView.video => Icons.movie_outlined,
            AttachmentModalityView.file
                when attachment.mediaType.startsWith('audio/') =>
              Icons.graphic_eq,
            _ => null,
          },
          action: IconButton(
            key: removeKey,
            tooltip: removeTooltip,
            onPressed: onPressed,
            visualDensity: VisualDensity.compact,
            constraints: const BoxConstraints.tightFor(width: 30, height: 30),
            padding: EdgeInsets.zero,
            icon: const Icon(Icons.close, size: 16),
          ),
        ),
      );
    }
    return ConstrainedBox(
      key: StudioDriverKeys.attachmentDraftRail,
      constraints: const BoxConstraints(maxHeight: 148),
      child: SingleChildScrollView(
        primary: false,
        child: Column(
          crossAxisAlignment: CrossAxisAlignment.start,
          children: [
            if (thumbnails.isNotEmpty)
              Wrap(spacing: 8, runSpacing: 8, children: thumbnails),
            if (thumbnails.isNotEmpty && files.isNotEmpty)
              const SizedBox(height: 8),
            if (files.isNotEmpty)
              Wrap(spacing: 8, runSpacing: 8, children: files),
          ],
        ),
      ),
    );
  }
}

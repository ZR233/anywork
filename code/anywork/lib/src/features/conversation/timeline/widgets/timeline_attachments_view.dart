import 'dart:math' as math;

import 'package:anywork_client/models.dart';
import 'package:material_ui/material_ui.dart';
import 'package:path/path.dart' as p;

import '../../../../app/theme/studio_tokens.dart';
import '../../../../l10n/studio_l10n.dart';
import '../../../../shared/studio_driver_keys.dart';
import '../../../../shared/widgets/attachment_display.dart';
import '../../../../shared/widgets/attachment_lightbox.dart';
import '../connectors/timeline_deferred_file_connector.dart';
import '../state/timeline_file_presentation.dart';
import '../tools/tool_item_adapter.dart';

/// Unified file and media delivery view for production and previews.
///
/// Images form a responsive gallery opening the shared lightbox; non-image
/// deliverables collapse into a single continuous list card without redundant
/// secondary descriptions.
class TimelineAttachmentsView extends StatelessWidget {
  const TimelineAttachmentsView({
    super.key,
    required this.attachments,
    required this.imageBuilder,
    this.attachmentImageBuilder,
    this.files,
    this.caption,
    this.itemId,
    this.isActive,
    this.networkImageBuilder,
    this.locationBuilder,
    this.onOpen,
    this.onOpenExternal,
    this.onSave,
    this.onReveal,
    this.busyIds = const {},
    this.errors = const {},
    this.savedPaths = const {},
  });

  final List<ThreadAttachmentView> attachments;
  final List<TimelineFileEntry>? files;
  final String? caption;
  final String? itemId;
  final bool Function()? isActive;
  final Widget Function(ThreadAttachmentView attachment) imageBuilder;
  final AttachmentImage Function(TimelineFileEntry file)?
  attachmentImageBuilder;
  final Widget Function(TimelineFileEntry file)? networkImageBuilder;
  final Widget Function(TimelineFileEntry file)? locationBuilder;
  final ValueChanged<TimelineFileEntry>? onOpen;
  final ValueChanged<TimelineFileEntry>? onOpenExternal;
  final ValueChanged<TimelineFileEntry>? onSave;
  final ValueChanged<TimelineFileEntry>? onReveal;
  final Set<String> busyIds;
  final Map<String, String> errors;
  final Map<String, String> savedPaths;

  @override
  Widget build(BuildContext context) {
    final compact =
        files == null && TimelineToolItemScope.usesCompactImageResult(context);
    final entries =
        files ?? attachments.map(TimelineFileEntry.archived).toList();
    if (compact) {
      return Wrap(
        spacing: 10,
        runSpacing: 10,
        children: [
          for (final (index, file) in entries.indexed)
            _compactEntry(context, index, file),
        ],
      );
    }

    final galleryEntries = <_IndexedFile>[];
    final legacyImages = <_IndexedFile>[];
    final locationCards = <_IndexedFile>[];
    final listRows = <_IndexedFile>[];

    for (final (index, file) in entries.indexed) {
      final attachment = file.attachment;
      final storage = attachment?.storage;
      if (storage is LocationAttachmentStorage) {
        locationCards.add(_IndexedFile(index, file));
        continue;
      }
      final isArchivedImage =
          attachment?.modality == AttachmentModalityView.image &&
          file.error == null;
      final isNetworkImage = file.networkImageUrl != null && file.error == null;
      if (isArchivedImage || isNetworkImage) {
        if (attachmentImageBuilder != null || isNetworkImage) {
          galleryEntries.add(_IndexedFile(index, file));
        } else {
          legacyImages.add(_IndexedFile(index, file));
        }
        continue;
      }
      listRows.add(_IndexedFile(index, file));
    }

    return Column(
      crossAxisAlignment: CrossAxisAlignment.start,
      mainAxisSize: MainAxisSize.min,
      children: [
        if (caption case final text?) ...[
          Text(
            text,
            style: context.text.bodyMedium?.copyWith(
              color: context.colors.onSurface,
            ),
          ),
          const SizedBox(height: 8),
        ],
        if (galleryEntries.isNotEmpty)
          _TimelineImageGallery(
            entries: galleryEntries,
            attachmentImageBuilder: attachmentImageBuilder,
            networkImageBuilder: networkImageBuilder,
            onOpenExternal: onOpenExternal,
            onReveal: onReveal,
            onSave: onSave,
            busyIds: busyIds,
            savedPaths: savedPaths,
          ),
        if (legacyImages.isNotEmpty) ...[
          if (galleryEntries.isNotEmpty) const SizedBox(height: 10),
          Wrap(
            spacing: 12,
            runSpacing: 12,
            children: [
              for (final entry in legacyImages)
                _legacyImageCard(context, entry),
            ],
          ),
        ],
        if (locationCards.isNotEmpty) ...[
          if (galleryEntries.isNotEmpty || legacyImages.isNotEmpty)
            const SizedBox(height: 10),
          Wrap(
            spacing: 12,
            runSpacing: 12,
            children: [
              for (final entry in locationCards)
                _locationCard(context, entry.file),
            ],
          ),
        ],
        if (listRows.isNotEmpty) ...[
          if (galleryEntries.isNotEmpty ||
              legacyImages.isNotEmpty ||
              locationCards.isNotEmpty)
            const SizedBox(height: 10),
          _FileListCard(
            entries: listRows,
            itemId: itemId,
            isActive: isActive,
            onOpen: onOpen,
            onOpenExternal: onOpenExternal,
            onSave: onSave,
            onReveal: onReveal,
            busyIds: busyIds,
            errors: errors,
            savedPaths: savedPaths,
          ),
        ],
      ],
    );
  }

  Widget _compactEntry(
    BuildContext context,
    int index,
    TimelineFileEntry file,
  ) {
    final attachment = file.attachment;
    if (attachment?.storage is LocationAttachmentStorage) {
      return _locationCard(context, file);
    }
    if (attachment?.modality == AttachmentModalityView.image) {
      return KeyedSubtree(
        key: ValueKey((attachment!.id, index)),
        child: imageBuilder(attachment),
      );
    }
    return _FileListCard(
      entries: [_IndexedFile(index, file)],
      itemId: itemId,
      isActive: isActive,
      onOpen: onOpen,
      onOpenExternal: onOpenExternal,
      onSave: onSave,
      onReveal: onReveal,
      busyIds: busyIds,
      errors: errors,
      savedPaths: savedPaths,
    );
  }

  Widget _legacyImageCard(BuildContext context, _IndexedFile entry) {
    final file = entry.file;
    final attachment = file.attachment!;
    final id = attachment.id;
    final busy = busyIds.contains(id);
    final localPath = file.origin == TimelineFileOrigin.local
        ? file.localPath
        : savedPaths[id];
    final hasLocal = localPath != null;
    final hasActions =
        (hasLocal && onOpenExternal != null) ||
        (hasLocal && onReveal != null) ||
        onSave != null;
    final showFooter = file.filename.isNotEmpty || hasActions;
    final l10n = context.l10n;
    final colors = context.colors;
    return KeyedSubtree(
      key: ValueKey((id, entry.index)),
      child: Column(
        crossAxisAlignment: CrossAxisAlignment.start,
        mainAxisSize: MainAxisSize.min,
        children: [
          imageBuilder(attachment),
          if (showFooter) ...[
            const SizedBox(height: 4),
            ConstrainedBox(
              constraints: BoxConstraints(maxWidth: hasActions ? 160 : 120),
              child: Row(
                mainAxisSize: MainAxisSize.min,
                children: [
                  if (file.filename.isNotEmpty)
                    Flexible(
                      child: Tooltip(
                        message: file.filename,
                        child: Text(
                          file.filename,
                          maxLines: 1,
                          overflow: TextOverflow.ellipsis,
                          style: context.text.bodySmall?.copyWith(
                            color: colors.onSurface,
                            fontWeight: FontWeight.w500,
                          ),
                        ),
                      ),
                    ),
                  if (hasLocal && onOpenExternal != null)
                    IconButton(
                      tooltip: l10n.timelineFileOpenExternal,
                      visualDensity: VisualDensity.compact,
                      constraints: const BoxConstraints.tightFor(
                        width: 28,
                        height: 28,
                      ),
                      padding: EdgeInsets.zero,
                      onPressed: busy ? null : () => onOpenExternal!(file),
                      icon: const Icon(Icons.open_in_new_rounded, size: 16),
                    ),
                  if (hasLocal && onReveal != null)
                    IconButton(
                      tooltip: l10n.timelineFileOpenFolder,
                      visualDensity: VisualDensity.compact,
                      constraints: const BoxConstraints.tightFor(
                        width: 28,
                        height: 28,
                      ),
                      padding: EdgeInsets.zero,
                      onPressed: busy ? null : () => onReveal!(file),
                      icon: const Icon(Icons.folder_open_outlined, size: 16),
                    ),
                  if (onSave != null)
                    IconButton(
                      tooltip: hasLocal
                          ? l10n.timelineFileSaveAs
                          : l10n.timelineFileDownload,
                      visualDensity: VisualDensity.compact,
                      constraints: const BoxConstraints.tightFor(
                        width: 28,
                        height: 28,
                      ),
                      padding: EdgeInsets.zero,
                      onPressed: busy ? null : () => onSave!(file),
                      icon: const Icon(Icons.download_outlined, size: 16),
                    ),
                ],
              ),
            ),
          ],
        ],
      ),
    );
  }

  Widget _locationCard(BuildContext context, TimelineFileEntry file) {
    final attachment = file.attachment!;
    final domain = (attachment.storage as LocationAttachmentStorage).domain;
    if (locationBuilder != null) return locationBuilder!(file);
    final canReveal =
        domain == AttachmentDomain.host &&
        file.localPath != null &&
        onReveal != null;
    final error = errors[attachment.id] ?? file.error;
    return TimelineLocationCard(
      filename: file.filename,
      domain: domain,
      displayPath: file.localPath,
      status:
          error ??
          (canReveal ? null : context.l10n.attachmentLocationUnavailable),
      onReveal: canReveal ? () => onReveal!(file) : null,
    );
  }
}

final class _IndexedFile {
  const _IndexedFile(this.index, this.file);
  final int index;
  final TimelineFileEntry file;
}

class _TimelineImageGallery extends StatelessWidget {
  const _TimelineImageGallery({
    required this.entries,
    required this.attachmentImageBuilder,
    required this.networkImageBuilder,
    required this.onOpenExternal,
    required this.onReveal,
    required this.onSave,
    required this.busyIds,
    required this.savedPaths,
  });

  final List<_IndexedFile> entries;
  final AttachmentImage Function(TimelineFileEntry file)?
  attachmentImageBuilder;
  final Widget Function(TimelineFileEntry file)? networkImageBuilder;
  final ValueChanged<TimelineFileEntry>? onOpenExternal;
  final ValueChanged<TimelineFileEntry>? onReveal;
  final ValueChanged<TimelineFileEntry>? onSave;
  final Set<String> busyIds;
  final Map<String, String> savedPaths;

  @override
  Widget build(BuildContext context) {
    final archivedEntries = <_IndexedFile>[
      for (final entry in entries)
        if (entry.file.attachment != null && attachmentImageBuilder != null)
          entry,
    ];
    final lightboxImages = [
      for (final entry in archivedEntries) attachmentImageBuilder!(entry.file),
    ];
    final lightboxIndexByFileIndex = <int, int>{
      for (var i = 0; i < archivedEntries.length; i++)
        archivedEntries[i].index: i,
    };

    Widget buildTile(_IndexedFile entry, {Size? tileSize}) {
      final single = tileSize == null;
      final file = entry.file;
      if (file.networkImageUrl != null) {
        final child =
            networkImageBuilder?.call(file) ??
            const SizedBox.square(
              dimension: 112,
              child: Center(child: Icon(Icons.image_outlined)),
            );
        return _ImageCardFrame(single: single, child: child);
      }
      final lbIndex = lightboxIndexByFileIndex[entry.index]!;
      final image = lightboxImages[lbIndex];
      final attachment = file.attachment!;
      final id = attachment.id;
      final hasLocalPath =
          (file.origin == TimelineFileOrigin.local && file.localPath != null) ||
          savedPaths.containsKey(id);
      final busy = busyIds.contains(id);

      return _HoverImageTile(
        single: single,
        overlayBuilder: (context) => _ImageOverlayActions(
          canOpenExternal: hasLocalPath && onOpenExternal != null && !busy,
          canReveal: hasLocalPath && onReveal != null && !busy,
          canSave: onSave != null && !busy,
          isSavedOrLocal: hasLocalPath,
          onOpenExternal: () => onOpenExternal!(file),
          onReveal: () => onReveal!(file),
          onSave: () => onSave!(file),
        ),
        child: AttachmentThumbnail(
          entry: image,
          tileSize: tileSize,
          singleConstraints: const BoxConstraints(
            maxWidth: 340,
            maxHeight: 220,
          ),
          backgroundColor: context.colors.surfaceContainerLowest,
          errorBuilder: image.onRetry == null
              ? null
              : (context) => TextButton.icon(
                  key: image.retryKey,
                  onPressed: image.active ? image.onRetry : null,
                  icon: const Icon(Icons.refresh),
                  label: Text(context.l10n.timelineImageRetry),
                ),
          onOpen: () => showAttachmentLightbox(
            context,
            images: lightboxImages,
            initialIndex: lbIndex,
            closeKey: StudioDriverKeys.timelineImageClose,
          ),
        ),
      );
    }

    if (entries.length == 1) {
      return buildTile(entries.single);
    }

    return LayoutBuilder(
      builder: (context, constraints) {
        final maxWidth = constraints.maxWidth.isFinite
            ? constraints.maxWidth
            : 520.0;
        final twoItems = entries.length == 2;
        final containerMax = twoItems ? 460.0 : 520.0;
        final effectiveWidth = math.min(maxWidth, containerMax);
        final columns = twoItems
            ? 2
            : effectiveWidth < 380
            ? 2
            : math.min(entries.length, 4);
        final spacing = twoItems ? 8.0 : 6.0;
        final tileWidth = ((effectiveWidth - spacing * (columns - 1)) / columns)
            .clamp(84.0, 240.0);
        final tileSize = Size(tileWidth, tileWidth * 0.75);
        return ConstrainedBox(
          constraints: BoxConstraints(maxWidth: containerMax),
          child: Wrap(
            spacing: spacing,
            runSpacing: spacing,
            children: [
              for (final entry in entries)
                SizedBox.fromSize(
                  size: tileSize,
                  child: buildTile(entry, tileSize: tileSize),
                ),
            ],
          ),
        );
      },
    );
  }
}

class _ImageCardFrame extends StatelessWidget {
  const _ImageCardFrame({required this.single, required this.child});

  final bool single;
  final Widget child;

  @override
  Widget build(BuildContext context) {
    final radius = BorderRadius.circular(single ? 12 : 10);
    return ConstrainedBox(
      constraints: single
          ? const BoxConstraints(maxWidth: 340, maxHeight: 220)
          : const BoxConstraints.expand(),
      child: DecoratedBox(
        position: DecorationPosition.foreground,
        decoration: BoxDecoration(
          borderRadius: radius,
          border: Border.all(color: context.colors.outlineVariant),
        ),
        child: ClipRRect(
          borderRadius: radius,
          child: ColoredBox(
            color: context.colors.surfaceContainerLowest,
            child: child,
          ),
        ),
      ),
    );
  }
}

class _HoverImageTile extends StatefulWidget {
  const _HoverImageTile({
    required this.single,
    required this.overlayBuilder,
    required this.child,
  });

  final bool single;
  final WidgetBuilder overlayBuilder;
  final Widget child;

  @override
  State<_HoverImageTile> createState() => _HoverImageTileState();
}

class _HoverImageTileState extends State<_HoverImageTile> {
  bool _hovered = false;

  @override
  Widget build(BuildContext context) {
    final overlay = widget.overlayBuilder(context);
    return MouseRegion(
      onEnter: (_) => setState(() => _hovered = true),
      onExit: (_) => setState(() => _hovered = false),
      child: Stack(
        fit: widget.single ? StackFit.passthrough : StackFit.expand,
        children: [
          widget.child,
          PositionedDirectional(
            top: 6,
            end: 6,
            child: IgnorePointer(
              ignoring: !_hovered,
              child: AnimatedOpacity(
                opacity: _hovered ? 1 : 0,
                duration: const Duration(milliseconds: 140),
                child: overlay,
              ),
            ),
          ),
        ],
      ),
    );
  }
}

class _ImageOverlayActions extends StatelessWidget {
  const _ImageOverlayActions({
    required this.canOpenExternal,
    required this.canReveal,
    required this.canSave,
    required this.isSavedOrLocal,
    required this.onOpenExternal,
    required this.onReveal,
    required this.onSave,
  });

  final bool canOpenExternal;
  final bool canReveal;
  final bool canSave;
  final bool isSavedOrLocal;
  final VoidCallback onOpenExternal;
  final VoidCallback onReveal;
  final VoidCallback onSave;

  @override
  Widget build(BuildContext context) {
    if (!canOpenExternal && !canReveal && !canSave) {
      return const SizedBox.shrink();
    }
    final l10n = context.l10n;
    const fg = Color(0xFFF6F0E7);
    IconButton button(String tooltip, IconData icon, VoidCallback onPressed) =>
        IconButton(
          tooltip: tooltip,
          onPressed: onPressed,
          visualDensity: VisualDensity.compact,
          padding: EdgeInsets.zero,
          constraints: const BoxConstraints.tightFor(width: 26, height: 26),
          icon: Icon(icon, size: 15, color: fg),
        );
    return DecoratedBox(
      decoration: BoxDecoration(
        color: const Color(0xB32A221D),
        borderRadius: BorderRadius.circular(8),
      ),
      child: Padding(
        padding: const EdgeInsets.symmetric(horizontal: 3, vertical: 2),
        child: Row(
          mainAxisSize: MainAxisSize.min,
          children: [
            if (canOpenExternal)
              button(
                l10n.timelineFileOpenExternal,
                Icons.open_in_new_rounded,
                onOpenExternal,
              ),
            if (canReveal)
              button(
                l10n.timelineFileOpenFolder,
                Icons.folder_open_outlined,
                onReveal,
              ),
            if (canSave)
              button(
                isSavedOrLocal
                    ? l10n.timelineFileSaveAs
                    : l10n.timelineFileDownload,
                Icons.download_outlined,
                onSave,
              ),
          ],
        ),
      ),
    );
  }
}

class _FileListCard extends StatelessWidget {
  const _FileListCard({
    required this.entries,
    required this.itemId,
    required this.isActive,
    required this.onOpen,
    required this.onOpenExternal,
    required this.onSave,
    required this.onReveal,
    required this.busyIds,
    required this.errors,
    required this.savedPaths,
  });

  final List<_IndexedFile> entries;
  final String? itemId;
  final bool Function()? isActive;
  final ValueChanged<TimelineFileEntry>? onOpen;
  final ValueChanged<TimelineFileEntry>? onOpenExternal;
  final ValueChanged<TimelineFileEntry>? onSave;
  final ValueChanged<TimelineFileEntry>? onReveal;
  final Set<String> busyIds;
  final Map<String, String> errors;
  final Map<String, String> savedPaths;

  @override
  Widget build(BuildContext context) {
    final colors = context.colors;
    return ConstrainedBox(
      constraints: const BoxConstraints(maxWidth: 520),
      child: Material(
        color: colors.surfaceContainerLowest,
        shape: RoundedRectangleBorder(
          borderRadius: BorderRadius.circular(12),
          side: BorderSide(color: colors.outlineVariant),
        ),
        clipBehavior: Clip.antiAlias,
        child: Column(
          mainAxisSize: MainAxisSize.min,
          crossAxisAlignment: CrossAxisAlignment.stretch,
          children: [
            for (var i = 0; i < entries.length; i++) ...[
              if (i > 0)
                Divider(
                  height: 1,
                  thickness: 0.75,
                  indent: 56,
                  endIndent: 12,
                  color: colors.outlineVariant.withValues(alpha: 0.72),
                ),
              _buildRow(context, entries[i]),
            ],
          ],
        ),
      ),
    );
  }

  Widget _buildRow(BuildContext context, _IndexedFile indexed) {
    final file = indexed.file;
    final attachment = file.attachment;
    Widget row([TimelineDeferredFileState? download]) => _FileListRow(
      file: file,
      busy: busyIds.contains(attachment?.id),
      savedPath:
          download?.savedPath ??
          (attachment != null ? savedPaths[attachment.id] : null),
      operationError: download?.error ?? errors[attachment?.id],
      download: download,
      onOpen: attachment != null && file.isMarkdown ? onOpen : null,
      onOpenExternal: onOpenExternal,
      onSave: onSave,
      onReveal: onReveal,
    );

    final size = file.deferredSize;
    if (size == null) return row();
    final id = itemId;
    final active = isActive;
    if (id == null || active == null) {
      return row(const TimelineDeferredFileState());
    }
    return TimelineDeferredFileConnector(
      key: ValueKey(indexed.index),
      itemId: id,
      index: indexed.index,
      filename: file.filename,
      size: size,
      isActive: active,
      builder: row,
    );
  }
}

class _FileListRow extends StatelessWidget {
  const _FileListRow({
    required this.file,
    required this.busy,
    required this.savedPath,
    required this.operationError,
    required this.download,
    required this.onOpen,
    required this.onOpenExternal,
    required this.onSave,
    required this.onReveal,
  });

  final TimelineFileEntry file;
  final bool busy;
  final String? savedPath;
  final String? operationError;
  final TimelineDeferredFileState? download;
  final ValueChanged<TimelineFileEntry>? onOpen;
  final ValueChanged<TimelineFileEntry>? onOpenExternal;
  final ValueChanged<TimelineFileEntry>? onSave;
  final ValueChanged<TimelineFileEntry>? onReveal;

  String? get _effectiveLocalPath {
    if (file.origin == TimelineFileOrigin.local && file.localPath != null) {
      return file.localPath;
    }
    return savedPath;
  }

  @override
  Widget build(BuildContext context) {
    final colors = context.colors;
    final statusColors = Theme.of(context).extension<StudioSemanticColors>();
    final activeColor = statusColors?.activeIndicator ?? colors.primary;
    final successColor = statusColors?.success ?? colors.primary;
    final l10n = context.l10n;
    final attachment = file.attachment;
    final downloadState = download;
    final progress = downloadState?.progress;
    final isDownloading =
        progress != null || (downloadState?.selecting ?? false);
    final isFreshlySaved =
        (downloadState?.completed ?? false) || savedPath != null;
    final localPath = _effectiveLocalPath;
    final hasLocalTarget = localPath != null;
    final displayError = file.error ?? operationError;
    final hasFileFailure = file.error != null;

    final VoidCallback? revealAction =
        (!hasLocalTarget && downloadState == null) || busy
        ? null
        : downloadState?.onRevealSaved ??
              (onReveal != null ? () => onReveal!(file) : null);
    final VoidCallback? openExternalAction =
        (!hasLocalTarget && downloadState == null) || busy
        ? null
        : downloadState?.onOpenSaved ??
              (onOpenExternal != null ? () => onOpenExternal!(file) : null);
    final VoidCallback? saveAction = busy
        ? null
        : downloadState != null
        ? downloadState.onDownload
        : attachment != null && onSave != null
        ? () => onSave!(file)
        : null;

    final VoidCallback? primaryTap;
    if (hasFileFailure || busy || isDownloading) {
      primaryTap = null;
    } else if (attachment != null && file.isMarkdown && onOpen != null) {
      primaryTap = () => onOpen!(file);
    } else if (openExternalAction != null) {
      primaryTap = openExternalAction;
    } else if (downloadState != null && !hasLocalTarget) {
      primaryTap = downloadState.onDownload;
    } else if (saveAction != null) {
      primaryTap = saveAction;
    } else {
      primaryTap = null;
    }

    final badge = _fileBadgeStyle(
      context,
      file.filename,
      failed: hasFileFailure,
    );
    final fileIcon = file.attachment?.mediaType.startsWith('audio/') == true
        ? Icons.graphic_eq
        : timelineFileIcon(file.filename);
    final byteSize = file.attachment?.byteSize ?? file.deferredSize;
    final String? inlineMeta;
    final Color metaColor;
    if (progress != null) {
      final pct = '${(progress * 100).floor()}%';
      inlineMeta = downloadState!.paused
          ? '${l10n.timelineFileDownloadPaused} · $pct'
          : pct;
      metaColor = activeColor;
    } else if (downloadState?.selecting == true) {
      inlineMeta = l10n.timelineFileDownloadSelecting;
      metaColor = colors.onSurfaceVariant;
    } else if (byteSize != null && byteSize > 0) {
      inlineMeta = _formatFileSize(byteSize);
      metaColor = colors.onSurfaceVariant;
    } else {
      inlineMeta = null;
      metaColor = colors.onSurfaceVariant;
    }

    return Stack(
      children: [
        InkWell(
          onTap: primaryTap,
          hoverColor: colors.surfaceContainerLow,
          child: ConstrainedBox(
            constraints: const BoxConstraints(minHeight: 50),
            child: Padding(
              padding: const EdgeInsets.symmetric(horizontal: 12, vertical: 9),
              child: Row(
                children: [
                  Stack(
                    clipBehavior: Clip.none,
                    children: [
                      Container(
                        width: 34,
                        height: 34,
                        decoration: BoxDecoration(
                          color: badge.background,
                          borderRadius: BorderRadius.circular(8),
                        ),
                        alignment: Alignment.center,
                        child: Icon(
                          hasFileFailure ? Icons.error_outline : fileIcon,
                          size: 18,
                          color: badge.foreground,
                        ),
                      ),
                      if (isFreshlySaved && !isDownloading && !hasFileFailure)
                        PositionedDirectional(
                          bottom: -2,
                          end: -2,
                          child: Tooltip(
                            message: l10n.timelineFileDownloadComplete,
                            child: Container(
                              width: 15,
                              height: 15,
                              decoration: BoxDecoration(
                                color: successColor,
                                shape: BoxShape.circle,
                                border: Border.all(
                                  color: colors.surfaceContainerLowest,
                                  width: 1.5,
                                ),
                              ),
                              alignment: Alignment.center,
                              child: Icon(
                                Icons.check,
                                size: 9,
                                color: colors.surfaceContainerLowest,
                              ),
                            ),
                          ),
                        ),
                    ],
                  ),
                  const SizedBox(width: 10),
                  Expanded(
                    child: Column(
                      crossAxisAlignment: CrossAxisAlignment.start,
                      mainAxisSize: MainAxisSize.min,
                      children: [
                        Row(
                          children: [
                            Flexible(
                              child: Tooltip(
                                message: file.filename,
                                child: Text(
                                  file.filename,
                                  maxLines: 1,
                                  overflow: TextOverflow.ellipsis,
                                  style: context.text.bodyMedium?.copyWith(
                                    fontWeight: FontWeight.w500,
                                    color: colors.onSurface,
                                  ),
                                ),
                              ),
                            ),
                            if (inlineMeta case final meta?) ...[
                              const SizedBox(width: 8),
                              Text(
                                meta,
                                style: context.text.labelSmall?.copyWith(
                                  color: metaColor,
                                  fontFeatures: const [
                                    FontFeature.tabularFigures(),
                                  ],
                                ),
                              ),
                            ],
                          ],
                        ),
                        if (displayError case final err?) ...[
                          const SizedBox(height: 2),
                          Text(
                            err,
                            maxLines: 2,
                            overflow: TextOverflow.ellipsis,
                            style: context.text.labelSmall?.copyWith(
                              color: colors.error,
                            ),
                          ),
                        ],
                      ],
                    ),
                  ),
                  const SizedBox(width: 6),
                  _buildTrailingActions(
                    context,
                    busy: busy,
                    hasFileFailure: hasFileFailure,
                    download: downloadState,
                    isFreshlySaved: isFreshlySaved,
                    hasLocalTarget: hasLocalTarget,
                    revealAction: revealAction,
                    openExternalAction: openExternalAction,
                    saveAction: saveAction,
                  ),
                ],
              ),
            ),
          ),
        ),
        if (progress != null)
          Positioned(
            left: 0,
            right: 0,
            bottom: 0,
            child: LinearProgressIndicator(
              value: progress,
              minHeight: 2.5,
              color: activeColor,
              backgroundColor: colors.surfaceContainer,
              semanticsLabel: l10n.timelineFileDownload,
              semanticsValue: '${(progress * 100).floor()}%',
            ),
          ),
      ],
    );
  }

  Widget _buildTrailingActions(
    BuildContext context, {
    required bool busy,
    required bool hasFileFailure,
    required TimelineDeferredFileState? download,
    required bool isFreshlySaved,
    required bool hasLocalTarget,
    required VoidCallback? revealAction,
    required VoidCallback? openExternalAction,
    required VoidCallback? saveAction,
  }) {
    if (hasFileFailure) return const SizedBox.shrink();
    if (busy) {
      return const Padding(
        padding: EdgeInsets.symmetric(horizontal: 6),
        child: SizedBox.square(
          dimension: 16,
          child: CircularProgressIndicator(strokeWidth: 2),
        ),
      );
    }
    final l10n = context.l10n;
    final colors = context.colors;
    IconButton action(
      String tooltip,
      IconData icon,
      VoidCallback? onPressed, {
      Color? color,
    }) => IconButton(
      tooltip: tooltip,
      visualDensity: VisualDensity.compact,
      constraints: const BoxConstraints.tightFor(width: 30, height: 30),
      padding: EdgeInsets.zero,
      onPressed: onPressed,
      icon: Icon(icon, size: 17, color: color ?? colors.onSurfaceVariant),
    );

    if (download != null && download.progress != null) {
      return Row(
        mainAxisSize: MainAxisSize.min,
        children: [
          action(
            download.paused
                ? l10n.timelineFileDownloadResume
                : l10n.timelineFileDownloadPause,
            download.paused ? Icons.play_arrow_rounded : Icons.pause_rounded,
            download.onPauseOrResume,
          ),
          action(
            l10n.timelineFileDownloadStop,
            Icons.close_rounded,
            download.onStop,
          ),
        ],
      );
    }
    if (download != null && !hasLocalTarget && openExternalAction == null) {
      return action(
        l10n.timelineFileDownload,
        Icons.download_outlined,
        download.onDownload,
      );
    }

    return Row(
      mainAxisSize: MainAxisSize.min,
      children: [
        if (revealAction != null)
          action(
            l10n.timelineFileOpenFolder,
            Icons.folder_open_outlined,
            revealAction,
            color: isFreshlySaved
                ? (Theme.of(context)
                          .extension<StudioSemanticColors>()
                          ?.success ??
                      colors.primary)
                : null,
          ),
        if (download?.onCopy case final copy?)
          action(l10n.openIndependentCopy, Icons.file_copy_outlined, copy),
        if (openExternalAction != null)
          action(
            l10n.timelineFileOpenExternal,
            Icons.open_in_new_rounded,
            openExternalAction,
          ),
        if (saveAction != null)
          action(
            hasLocalTarget
                ? l10n.timelineFileSaveAs
                : l10n.timelineFileDownload,
            Icons.download_outlined,
            saveAction,
          ),
      ],
    );
  }
}

/// Location facts and actions are supplied by the original backend query owner.
class TimelineLocationCard extends StatelessWidget {
  const TimelineLocationCard({
    super.key,
    required this.filename,
    required this.domain,
    this.displayPath,
    this.status,
    this.onReveal,
    this.onRetry,
  });
  final String filename;
  final AttachmentDomain domain;
  final String? displayPath;
  final String? status;
  final VoidCallback? onReveal;
  final VoidCallback? onRetry;

  @override
  Widget build(BuildContext context) => SizedBox(
    width: 240,
    child: Card(
      child: Padding(
        padding: const EdgeInsets.all(12),
        child: Column(
          crossAxisAlignment: CrossAxisAlignment.start,
          mainAxisSize: MainAxisSize.min,
          children: [
            Text('${context.l10n.attachmentLocation} · ${domain.name}'),
            const SizedBox(height: 8),
            Text(filename, maxLines: 2, overflow: TextOverflow.ellipsis),
            if (displayPath case final path?) Text(path),
            if (status case final message?) Text(message),
            Row(
              mainAxisSize: MainAxisSize.min,
              children: [
                IconButton(
                  onPressed: onReveal,
                  tooltip: context.l10n.attachmentLocate,
                  icon: const Icon(Icons.folder_open_outlined),
                ),
                if (onRetry != null)
                  IconButton(
                    onPressed: onRetry,
                    tooltip: context.l10n.sidebarRetry,
                    icon: const Icon(Icons.refresh),
                  ),
              ],
            ),
          ],
        ),
      ),
    ),
  );
}

IconData timelineFileIcon(String filename) => switch (p
    .extension(filename)
    .toLowerCase()) {
  '.md' || '.markdown' => Icons.article_outlined,
  '.pdf' => Icons.picture_as_pdf_outlined,
  '.doc' || '.docx' || '.odt' || '.rtf' || '.txt' => Icons.description_outlined,
  '.xls' ||
  '.xlsx' ||
  '.csv' ||
  '.ods' ||
  '.parquet' => Icons.table_chart_outlined,
  '.ppt' || '.pptx' || '.odp' => Icons.slideshow_outlined,
  '.zip' || '.gz' || '.tar' || '.7z' || '.rar' => Icons.folder_zip_outlined,
  '.dart' ||
  '.rs' ||
  '.py' ||
  '.js' ||
  '.ts' ||
  '.json' ||
  '.yaml' ||
  '.yml' ||
  '.toml' ||
  '.html' ||
  '.css' ||
  '.sh' => Icons.code_rounded,
  '.mp3' || '.wav' || '.ogg' || '.flac' || '.m4a' => Icons.audio_file_outlined,
  '.mp4' || '.mov' || '.webm' || '.mkv' || '.avi' => Icons.video_file_outlined,
  _ => Icons.insert_drive_file_outlined,
};

({Color background, Color foreground}) _fileBadgeStyle(
  BuildContext context,
  String filename, {
  required bool failed,
}) {
  if (failed) {
    return (
      background: context.colors.errorContainer,
      foreground: context.colors.error,
    );
  }
  return switch (p.extension(filename).toLowerCase()) {
    '.pdf' => (
      background: const Color(0x1FA14E48),
      foreground: const Color(0xFF914447),
    ),
    '.xls' || '.xlsx' || '.csv' || '.ods' || '.parquet' => (
      background: const Color(0x2142604C),
      foreground: const Color(0xFF3D634A),
    ),
    '.ppt' || '.pptx' || '.odp' => (
      background: const Color(0x249A662A),
      foreground: const Color(0xFF8C5A20),
    ),
    '.md' || '.markdown' => (
      background: const Color(0x296F94A8),
      foreground: const Color(0xFF466E83),
    ),
    '.zip' || '.gz' || '.tar' || '.7z' || '.rar' => (
      background: const Color(0x247E5F3A),
      foreground: const Color(0xFF75542F),
    ),
    _ => (
      background: context.colors.surfaceContainerHigh,
      foreground: context.colors.onSurfaceVariant,
    ),
  };
}

String _formatFileSize(int bytes) {
  if (bytes < 1024) return '$bytes B';
  if (bytes < 1024 * 1024) return '${(bytes / 1024).toStringAsFixed(1)} KB';
  if (bytes < 1024 * 1024 * 1024) {
    return '${(bytes / (1024 * 1024)).toStringAsFixed(1)} MB';
  }
  return '${(bytes / (1024 * 1024 * 1024)).toStringAsFixed(1)} GB';
}

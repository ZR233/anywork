import 'dart:math' as math;

import 'package:anywork_client/models.dart';
import 'package:material_ui/material_ui.dart';
import 'package:path/path.dart' as p;

import '../../../../app/theme/studio_tokens.dart';
import '../../../../l10n/app_localizations.dart';
import '../../../../l10n/studio_l10n.dart';
import '../../../../shared/studio_driver_keys.dart';
import '../../../../shared/widgets/attachment_display.dart';
import '../../../../shared/widgets/attachment_lightbox.dart';
import '../connectors/timeline_deferred_file_connector.dart';
import '../state/timeline_file_presentation.dart';
import '../tools/tool_item_adapter.dart';
import 'timeline_file_action_menu.dart';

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
    this.onOpenSaved,
    this.onRevealSaved,
    this.onCopyFile,
    this.onCopyPath,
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
  final ValueChanged<TimelineFileEntry>? onOpenSaved;
  final ValueChanged<TimelineFileEntry>? onRevealSaved;
  final ValueChanged<TimelineFileEntry>? onCopyFile;
  final ValueChanged<TimelineFileEntry>? onCopyPath;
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
            onOpenSaved: onOpenSaved,
            onRevealSaved: onRevealSaved,
            onCopyFile: onCopyFile,
            onCopyPath: onCopyPath,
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
            onOpenSaved: onOpenSaved,
            onRevealSaved: onRevealSaved,
            onCopyFile: onCopyFile,
            onCopyPath: onCopyPath,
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
      onOpenSaved: onOpenSaved,
      onRevealSaved: onRevealSaved,
      onCopyFile: onCopyFile,
      onCopyPath: onCopyPath,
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
    final l10n = context.l10n;
    final colors = context.colors;
    final isLocal =
        file.origin == TimelineFileOrigin.local && file.localPath != null;
    final savedPath = savedPaths[id];
    final menuActions = busy
        ? const <TimelineFileMenuAction>[]
        : _buildFileMenuActions(
            l10n: l10n,
            file: file,
            savedPath: savedPath,
            onOpenExternal: onOpenExternal,
            onReveal: onReveal,
            onOpenSaved: onOpenSaved,
            onRevealSaved: onRevealSaved,
            onSave: onSave,
            onCopyFile: onCopyFile,
            onCopyPath: onCopyPath,
          );
    final quickAction = busy
        ? null
        : _primaryImageQuickAction(
            l10n: l10n,
            file: file,
            savedPath: savedPath,
            isLocal: isLocal,
            onReveal: onReveal,
            onRevealSaved: onRevealSaved,
            onSave: onSave,
          );
    final showMore =
        menuActions.length > 1 ||
        (quickAction == null && menuActions.isNotEmpty);
    final showFooter =
        file.filename.isNotEmpty || quickAction != null || showMore;
    return KeyedSubtree(
      key: ValueKey((id, entry.index)),
      child: TimelineFileMenuHost(
        actions: menuActions,
        moreButtonSize: 28,
        moreIconSize: 16,
        builder: (context, moreButton) => Column(
          crossAxisAlignment: CrossAxisAlignment.start,
          mainAxisSize: MainAxisSize.min,
          children: [
            imageBuilder(attachment),
            if (showFooter) ...[
              const SizedBox(height: 4),
              ConstrainedBox(
                constraints: BoxConstraints(
                  maxWidth: (quickAction != null || showMore) ? 180 : 120,
                ),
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
                    if (quickAction case final action?)
                      IconButton(
                        tooltip: action.tooltip,
                        visualDensity: VisualDensity.standard,
                        constraints: const BoxConstraints.tightFor(
                          width: 28,
                          height: 28,
                        ),
                        padding: EdgeInsets.zero,
                        onPressed: action.onPressed,
                        icon: Icon(action.icon, size: 16),
                      ),
                    if (showMore && moreButton != null) moreButton,
                  ],
                ),
              ),
            ],
          ],
        ),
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
    required this.onOpenSaved,
    required this.onRevealSaved,
    required this.onCopyFile,
    required this.onCopyPath,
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
  final ValueChanged<TimelineFileEntry>? onOpenSaved;
  final ValueChanged<TimelineFileEntry>? onRevealSaved;
  final ValueChanged<TimelineFileEntry>? onCopyFile;
  final ValueChanged<TimelineFileEntry>? onCopyPath;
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
      final busy = busyIds.contains(id);
      final menuActions = busy
          ? const <TimelineFileMenuAction>[]
          : _buildFileMenuActions(
              l10n: context.l10n,
              file: file,
              savedPath: savedPaths[id],
              onOpenExternal: onOpenExternal,
              onReveal: onReveal,
              onOpenSaved: onOpenSaved,
              onRevealSaved: onRevealSaved,
              onSave: onSave,
              onCopyFile: onCopyFile,
              onCopyPath: onCopyPath,
            );

      return _HoverImageTile(
        single: single,
        menuActions: menuActions,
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
    required this.menuActions,
    required this.child,
  });

  final bool single;
  final List<TimelineFileMenuAction> menuActions;
  final Widget child;

  @override
  State<_HoverImageTile> createState() => _HoverImageTileState();
}

class _HoverImageTileState extends State<_HoverImageTile> {
  bool _hovered = false;
  bool _focused = false;
  bool _menuOpen = false;

  bool get _showOverlay => _hovered || _focused || _menuOpen;

  @override
  Widget build(BuildContext context) {
    return MouseRegion(
      onEnter: (_) => setState(() => _hovered = true),
      onExit: (_) => setState(() => _hovered = false),
      child: TimelineFileMenuHost(
        actions: widget.menuActions,
        moreButtonColor: const Color(0xFFF6F0E7),
        moreButtonSize: 26,
        moreIconSize: 16,
        onMenuOpenChanged: (open) {
          if (mounted) setState(() => _menuOpen = open);
        },
        builder: (context, moreButton) => Stack(
          fit: widget.single ? StackFit.passthrough : StackFit.expand,
          children: [
            widget.child,
            if (moreButton != null)
              PositionedDirectional(
                top: 6,
                end: 6,
                child: Focus(
                  canRequestFocus: false,
                  onFocusChange: (focused) {
                    if (mounted) setState(() => _focused = focused);
                  },
                  child: IgnorePointer(
                    ignoring: !_showOverlay,
                    child: AnimatedOpacity(
                      opacity: _showOverlay ? 1 : 0,
                      duration: const Duration(milliseconds: 140),
                      child: DecoratedBox(
                        decoration: BoxDecoration(
                          color: const Color(0xB32A221D),
                          borderRadius: BorderRadius.circular(8),
                        ),
                        child: moreButton,
                      ),
                    ),
                  ),
                ),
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
    required this.onOpenSaved,
    required this.onRevealSaved,
    required this.onCopyFile,
    required this.onCopyPath,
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
  final ValueChanged<TimelineFileEntry>? onOpenSaved;
  final ValueChanged<TimelineFileEntry>? onRevealSaved;
  final ValueChanged<TimelineFileEntry>? onCopyFile;
  final ValueChanged<TimelineFileEntry>? onCopyPath;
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
      busy: busyIds.contains(attachment?.id) || (download?.busy ?? false),
      savedPath:
          download?.savedPath ??
          (attachment != null ? savedPaths[attachment.id] : null),
      operationError: download?.error ?? errors[attachment?.id],
      download: download,
      onOpen: attachment != null && file.isMarkdown ? onOpen : null,
      onOpenExternal: onOpenExternal,
      onSave: onSave,
      onReveal: onReveal,
      onOpenSaved: onOpenSaved,
      onRevealSaved: onRevealSaved,
      onCopyFile: onCopyFile,
      onCopyPath: onCopyPath,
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
    required this.onOpenSaved,
    required this.onRevealSaved,
    required this.onCopyFile,
    required this.onCopyPath,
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
  final ValueChanged<TimelineFileEntry>? onOpenSaved;
  final ValueChanged<TimelineFileEntry>? onRevealSaved;
  final ValueChanged<TimelineFileEntry>? onCopyFile;
  final ValueChanged<TimelineFileEntry>? onCopyPath;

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
    final displayError = file.error ?? operationError;
    final hasFileFailure = file.error != null;

    final isLocalOriginal =
        file.origin == TimelineFileOrigin.local && file.localPath != null;
    final isRemoteMarkdown =
        file.origin == TimelineFileOrigin.remote &&
        file.remoteDocument != null &&
        file.isMarkdown;
    final canOriginalWorkspace = isLocalOriginal || isRemoteMarkdown;
    final isSavedDifferentFromOriginal =
        savedPath != null && savedPath != file.localPath;

    final VoidCallback? readInPanelAction =
        attachment != null && file.isMarkdown && onOpen != null
        ? () => onOpen!(file)
        : null;
    final allowDeferredQuickLaunch =
        downloadState == null || file.supportsDeferredQuickLaunch;
    final VoidCallback? openOriginalAction = !allowDeferredQuickLaunch
        ? null
        : downloadState != null
        ? downloadState.onOpenOriginal
        : canOriginalWorkspace && onOpenExternal != null
        ? () => onOpenExternal!(file)
        : null;
    final VoidCallback? revealOriginalAction = downloadState != null
        ? downloadState.onRevealOriginal
        : canOriginalWorkspace && onReveal != null
        ? () => onReveal!(file)
        : null;
    final VoidCallback? openIndependentCopyAction = allowDeferredQuickLaunch
        ? downloadState?.onOpenIndependentCopy
        : null;
    final VoidCallback? copyFileAction = !allowDeferredQuickLaunch
        ? null
        : downloadState != null
        ? downloadState.onCopyFile
        : canOriginalWorkspace && onCopyFile != null
        ? () => onCopyFile!(file)
        : null;
    final VoidCallback? saveAction = downloadState != null
        ? downloadState.onDownload
        : attachment != null && onSave != null
        ? () => onSave!(file)
        : null;
    final VoidCallback? openSavedAction = downloadState != null
        ? downloadState.onOpenSaved
        : isSavedDifferentFromOriginal && onOpenSaved != null
        ? () => onOpenSaved!(file)
        : null;
    final VoidCallback? revealSavedAction = downloadState != null
        ? downloadState.onRevealSaved
        : isSavedDifferentFromOriginal && onRevealSaved != null
        ? () => onRevealSaved!(file)
        : null;
    final copyPathLabel = _copyPathLabel(l10n, file);
    final VoidCallback? copyPathAction =
        copyPathLabel != null && onCopyPath != null
        ? () => onCopyPath!(file)
        : null;

    final blocked = hasFileFailure || busy || isDownloading;
    final VoidCallback? primaryTap;
    if (blocked) {
      primaryTap = null;
    } else if (readInPanelAction != null) {
      primaryTap = readInPanelAction;
    } else if (downloadState != null) {
      primaryTap = openOriginalAction ?? (isFreshlySaved ? null : saveAction);
    } else if (openOriginalAction != null) {
      primaryTap = openOriginalAction;
    } else if (openSavedAction != null) {
      primaryTap = openSavedAction;
    } else {
      primaryTap = saveAction;
    }

    final saveLabel = (isLocalOriginal || isFreshlySaved)
        ? l10n.timelineFileSaveAs
        : l10n.timelineFileDownload;

    final menuActions = blocked
        ? const <TimelineFileMenuAction>[]
        : _composeMenuActions(
            l10n: l10n,
            readInPanel: readInPanelAction,
            openOriginal: openOriginalAction,
            revealOriginal: revealOriginalAction,
            openIndependentCopy: openIndependentCopyAction,
            save: saveAction,
            copyFile: copyFileAction,
            copyPathLabel: copyPathLabel,
            copyPath: copyPathAction,
            openSaved: openSavedAction,
            revealSaved: revealSavedAction,
          );

    final _QuickIconAction? quickAction = blocked
        ? null
        : _selectRowQuickAction(
            l10n: l10n,
            successColor: successColor,
            isDownloadRow: downloadState != null,
            hasMarkdownPanelPrimary: readInPanelAction != null,
            isFreshlySaved: isFreshlySaved,
            saveLabel: saveLabel,
            openOriginalAction: openOriginalAction,
            revealOriginalAction: revealOriginalAction,
            saveAction: saveAction,
            revealSavedAction: revealSavedAction,
          );
    final saveAsRowIndicator =
        quickAction != null && quickAction.onPressed == primaryTap;
    final showMore =
        menuActions.length > 1 ||
        (quickAction == null && menuActions.isNotEmpty);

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
        TimelineFileMenuHost(
          actions: menuActions,
          moreButtonSize: 28,
          moreIconSize: 17,
          builder: (context, moreButton) => InkWell(
            onTap: primaryTap,
            hoverColor: colors.surfaceContainerLow,
            child: ConstrainedBox(
              constraints: const BoxConstraints(minHeight: 50),
              child: Padding(
                padding: const EdgeInsets.symmetric(
                  horizontal: 12,
                  vertical: 9,
                ),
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
                                  maxLines: 1,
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
                      quickAction: quickAction,
                      saveAsRowIndicator: saveAsRowIndicator,
                      moreButton: showMore ? moreButton : null,
                    ),
                  ],
                ),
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
    required _QuickIconAction? quickAction,
    required bool saveAsRowIndicator,
    required Widget? moreButton,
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
      visualDensity: VisualDensity.standard,
      constraints: const BoxConstraints.tightFor(width: 28, height: 28),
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
    Widget indicator(IconData icon, {Color? color}) => SizedBox.square(
      dimension: 28,
      child: Icon(icon, size: 17, color: color ?? colors.onSurfaceVariant),
    );
    if (download != null && download.selecting) {
      return indicator(
        Icons.download_outlined,
        color: colors.onSurfaceVariant.withValues(alpha: 0.38),
      );
    }

    return Row(
      mainAxisSize: MainAxisSize.min,
      children: [
        if (quickAction != null)
          saveAsRowIndicator
              ? Tooltip(
                  message: quickAction.tooltip,
                  child: indicator(quickAction.icon, color: quickAction.color),
                )
              : action(
                  quickAction.tooltip,
                  quickAction.icon,
                  quickAction.onPressed,
                  color: quickAction.color,
                ),
        ?moreButton,
      ],
    );
  }
}

final class _QuickIconAction {
  const _QuickIconAction({
    required this.tooltip,
    required this.icon,
    required this.onPressed,
    this.color,
  });

  final String tooltip;
  final IconData icon;
  final VoidCallback onPressed;
  final Color? color;
}

String? _copyPathLabel(AppLocalizations l10n, TimelineFileEntry file) {
  if (file.origin == TimelineFileOrigin.local && file.localPath != null) {
    return l10n.timelineFileCopyLocalPath;
  }
  if (file.origin == TimelineFileOrigin.remote &&
      file.deferredSize != null &&
      file.deferredPath != null) {
    return l10n.timelineFileCopyRemotePath;
  }
  if (file.origin == TimelineFileOrigin.remote && file.remoteDocument != null) {
    return l10n.timelineFileCopyRelativePath;
  }
  return null;
}

_QuickIconAction? _primaryImageQuickAction({
  required AppLocalizations l10n,
  required TimelineFileEntry file,
  required String? savedPath,
  required bool isLocal,
  required ValueChanged<TimelineFileEntry>? onReveal,
  required ValueChanged<TimelineFileEntry>? onRevealSaved,
  required ValueChanged<TimelineFileEntry>? onSave,
}) {
  if (isLocal && onReveal != null) {
    return _QuickIconAction(
      tooltip: l10n.timelineFileOpenFolder,
      icon: Icons.folder_open_outlined,
      onPressed: () => onReveal(file),
    );
  }
  if (!isLocal && savedPath != null && onRevealSaved != null) {
    return _QuickIconAction(
      tooltip: l10n.timelineFileRevealSavedCopy,
      icon: Icons.folder_open_outlined,
      onPressed: () => onRevealSaved(file),
    );
  }
  if (onSave != null) {
    return _QuickIconAction(
      tooltip: (isLocal || savedPath != null)
          ? l10n.timelineFileSaveAs
          : l10n.timelineFileDownload,
      icon: Icons.download_outlined,
      onPressed: () => onSave(file),
    );
  }
  return null;
}

List<TimelineFileMenuAction> _composeMenuActions({
  required AppLocalizations l10n,
  VoidCallback? readInPanel,
  VoidCallback? openOriginal,
  VoidCallback? revealOriginal,
  VoidCallback? openIndependentCopy,
  VoidCallback? save,
  VoidCallback? copyFile,
  String? copyPathLabel,
  VoidCallback? copyPath,
  VoidCallback? openSaved,
  VoidCallback? revealSaved,
}) => <TimelineFileMenuAction>[
  if (readInPanel != null)
    TimelineFileMenuAction(
      group: TimelineFileMenuGroup.open,
      icon: Icons.article_outlined,
      label: l10n.timelineFileReadInPanel,
      onSelected: readInPanel,
    ),
  if (openOriginal != null)
    TimelineFileMenuAction(
      group: TimelineFileMenuGroup.open,
      icon: Icons.open_in_new_rounded,
      label: l10n.timelineFileOpenExternal,
      onSelected: openOriginal,
    ),
  if (revealOriginal != null)
    TimelineFileMenuAction(
      group: TimelineFileMenuGroup.open,
      icon: Icons.folder_open_outlined,
      label: l10n.timelineFileOpenFolder,
      onSelected: revealOriginal,
    ),
  if (openIndependentCopy != null)
    TimelineFileMenuAction(
      group: TimelineFileMenuGroup.open,
      icon: Icons.file_copy_outlined,
      label: l10n.openIndependentCopy,
      onSelected: openIndependentCopy,
    ),
  if (save != null)
    TimelineFileMenuAction(
      group: TimelineFileMenuGroup.saveAndCopy,
      icon: Icons.download_outlined,
      label: l10n.timelineFileSaveAs,
      onSelected: save,
    ),
  if (copyFile != null)
    TimelineFileMenuAction(
      group: TimelineFileMenuGroup.saveAndCopy,
      icon: Icons.content_copy_rounded,
      label: l10n.timelineFileCopyFile,
      onSelected: copyFile,
    ),
  if (copyPathLabel != null && copyPath != null)
    TimelineFileMenuAction(
      group: TimelineFileMenuGroup.saveAndCopy,
      icon: Icons.link_rounded,
      label: copyPathLabel,
      onSelected: copyPath,
    ),
  if (openSaved != null)
    TimelineFileMenuAction(
      group: TimelineFileMenuGroup.savedCopy,
      icon: Icons.open_in_new_rounded,
      label: l10n.timelineFileOpenSavedCopy,
      onSelected: openSaved,
    ),
  if (revealSaved != null)
    TimelineFileMenuAction(
      group: TimelineFileMenuGroup.savedCopy,
      icon: Icons.folder_open_outlined,
      label: l10n.timelineFileRevealSavedCopy,
      onSelected: revealSaved,
    ),
];

List<TimelineFileMenuAction> _buildFileMenuActions({
  required AppLocalizations l10n,
  required TimelineFileEntry file,
  required String? savedPath,
  required ValueChanged<TimelineFileEntry>? onOpenExternal,
  required ValueChanged<TimelineFileEntry>? onReveal,
  required ValueChanged<TimelineFileEntry>? onOpenSaved,
  required ValueChanged<TimelineFileEntry>? onRevealSaved,
  required ValueChanged<TimelineFileEntry>? onSave,
  required ValueChanged<TimelineFileEntry>? onCopyFile,
  required ValueChanged<TimelineFileEntry>? onCopyPath,
}) {
  final isLocal =
      file.origin == TimelineFileOrigin.local && file.localPath != null;
  final isSavedDifferent = savedPath != null && savedPath != file.localPath;
  final copyPathLabel = _copyPathLabel(l10n, file);
  return _composeMenuActions(
    l10n: l10n,
    openOriginal: isLocal && onOpenExternal != null
        ? () => onOpenExternal(file)
        : null,
    revealOriginal: isLocal && onReveal != null ? () => onReveal(file) : null,
    save: onSave != null ? () => onSave(file) : null,
    copyFile: isLocal && onCopyFile != null ? () => onCopyFile(file) : null,
    copyPathLabel: copyPathLabel,
    copyPath: copyPathLabel != null && onCopyPath != null
        ? () => onCopyPath(file)
        : null,
    openSaved: isSavedDifferent && onOpenSaved != null
        ? () => onOpenSaved(file)
        : null,
    revealSaved: isSavedDifferent && onRevealSaved != null
        ? () => onRevealSaved(file)
        : null,
  );
}

_QuickIconAction? _selectRowQuickAction({
  required AppLocalizations l10n,
  required Color successColor,
  required bool isDownloadRow,
  required bool hasMarkdownPanelPrimary,
  required bool isFreshlySaved,
  required String saveLabel,
  required VoidCallback? openOriginalAction,
  required VoidCallback? revealOriginalAction,
  required VoidCallback? saveAction,
  required VoidCallback? revealSavedAction,
}) {
  if (hasMarkdownPanelPrimary) {
    if (openOriginalAction != null) {
      return _QuickIconAction(
        tooltip: l10n.timelineFileOpenExternal,
        icon: Icons.open_in_new_rounded,
        onPressed: openOriginalAction,
      );
    }
    if (revealOriginalAction != null) {
      return _QuickIconAction(
        tooltip: l10n.timelineFileOpenFolder,
        icon: Icons.folder_open_outlined,
        onPressed: revealOriginalAction,
      );
    }
    if (saveAction != null) {
      return _QuickIconAction(
        tooltip: saveLabel,
        icon: Icons.download_outlined,
        onPressed: saveAction,
      );
    }
    return null;
  }
  if (isDownloadRow) {
    if (openOriginalAction != null && saveAction != null) {
      return _QuickIconAction(
        tooltip: saveLabel,
        icon: Icons.download_outlined,
        onPressed: saveAction,
      );
    }
    if (revealSavedAction != null) {
      return _QuickIconAction(
        tooltip: l10n.timelineFileRevealSavedCopy,
        icon: Icons.folder_open_outlined,
        onPressed: revealSavedAction,
        color: isFreshlySaved ? successColor : null,
      );
    }
    if (saveAction != null) {
      return _QuickIconAction(
        tooltip: saveLabel,
        icon: Icons.download_outlined,
        onPressed: saveAction,
      );
    }
    return null;
  }
  if (revealOriginalAction != null) {
    return _QuickIconAction(
      tooltip: l10n.timelineFileOpenFolder,
      icon: Icons.folder_open_outlined,
      onPressed: revealOriginalAction,
    );
  }
  if (revealSavedAction != null) {
    return _QuickIconAction(
      tooltip: l10n.timelineFileRevealSavedCopy,
      icon: Icons.folder_open_outlined,
      onPressed: revealSavedAction,
      color: isFreshlySaved ? successColor : null,
    );
  }
  if (saveAction != null) {
    return _QuickIconAction(
      tooltip: saveLabel,
      icon: Icons.download_outlined,
      onPressed: saveAction,
    );
  }
  return null;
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

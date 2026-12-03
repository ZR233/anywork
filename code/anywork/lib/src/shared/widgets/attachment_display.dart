import 'package:material_ui/material_ui.dart';

import '../../l10n/app_localizations.dart';
import 'attachment_lightbox.dart';

IconData attachmentFileIcon(String filename) => switch (filename
    .split('.')
    .last
    .toLowerCase()) {
  'dart' ||
  'rs' ||
  'py' ||
  'js' ||
  'jsx' ||
  'ts' ||
  'tsx' ||
  'html' ||
  'css' ||
  'c' ||
  'h' ||
  'cpp' ||
  'go' ||
  'java' ||
  'sh' => Icons.code,
  'json' || 'yaml' || 'yml' || 'toml' || 'xml' => Icons.data_object,
  'md' ||
  'markdown' ||
  'txt' ||
  'doc' ||
  'docx' ||
  'odt' ||
  'rtf' => Icons.description_outlined,
  'pdf' => Icons.picture_as_pdf_outlined,
  'xls' || 'xlsx' || 'ods' || 'csv' => Icons.table_chart_outlined,
  'ppt' || 'pptx' || 'odp' => Icons.slideshow_outlined,
  'zip' ||
  'tar' ||
  'gz' ||
  'bz2' ||
  'xz' ||
  'rar' ||
  '7z' => Icons.folder_zip_outlined,
  'mp3' ||
  'aac' ||
  'm4a' ||
  'wav' ||
  'ogg' ||
  'flac' => Icons.audio_file_outlined,
  'mp4' || 'mov' || 'webm' || 'mkv' || 'avi' || 'mpeg' => Icons.movie_outlined,
  'png' ||
  'jpg' ||
  'jpeg' ||
  'gif' ||
  'webp' ||
  'bmp' ||
  'ico' ||
  'tif' ||
  'tiff' => Icons.image_outlined,
  _ => Icons.insert_drive_file_outlined,
};

String _attachmentSize(int bytes) {
  if (bytes < 1024) return '$bytes B';
  if (bytes < 1024 * 1024) return '${(bytes / 1024).toStringAsFixed(1)} KB';
  return '${(bytes / (1024 * 1024)).toStringAsFixed(1)} MB';
}

class AttachmentFilePill extends StatelessWidget {
  const AttachmentFilePill({
    super.key,
    required this.filename,
    this.byteSize,
    this.icon,
    this.action,
    this.onTap,
    this.status,
  });

  final String filename;
  final int? byteSize;
  final IconData? icon;
  final Widget? action;
  final VoidCallback? onTap;
  final String? status;

  @override
  Widget build(BuildContext context) {
    final theme = Theme.of(context);
    final colors = theme.colorScheme;
    return ConstrainedBox(
      constraints: const BoxConstraints(maxWidth: 220),
      child: Material(
        color: colors.surfaceContainerHigh,
        shape: RoundedRectangleBorder(
          borderRadius: BorderRadius.circular(10),
          side: BorderSide(color: colors.outlineVariant),
        ),
        clipBehavior: Clip.antiAlias,
        child: InkWell(
          onTap: onTap,
          child: ConstrainedBox(
            constraints: const BoxConstraints(minHeight: 40),
            child: Padding(
              padding: EdgeInsetsDirectional.only(
                start: 9,
                end: action == null ? 9 : 3,
              ),
              child: Row(
                mainAxisSize: MainAxisSize.min,
                children: [
                  Icon(
                    icon ?? attachmentFileIcon(filename),
                    size: 17,
                    color: colors.onSurfaceVariant,
                  ),
                  const SizedBox(width: 6),
                  Flexible(
                    child: Tooltip(
                      message: filename,
                      child: Text(
                        filename,
                        style: theme.textTheme.bodySmall,
                        maxLines: 1,
                        overflow: TextOverflow.ellipsis,
                      ),
                    ),
                  ),
                  if (status case final label?) ...[
                    const SizedBox(width: 4),
                    Tooltip(
                      message: label,
                      child: Icon(
                        Icons.info_outline,
                        size: 16,
                        color: colors.error,
                      ),
                    ),
                  ] else if (byteSize case final size? when size > 0) ...[
                    const SizedBox(width: 6),
                    Text(
                      _attachmentSize(size),
                      style: theme.textTheme.labelSmall?.copyWith(
                        color: colors.onSurfaceVariant,
                      ),
                    ),
                  ],
                  ?action,
                ],
              ),
            ),
          ),
        ),
      ),
    );
  }
}

class AttachmentGallery extends StatelessWidget {
  const AttachmentGallery({super.key, required this.images, this.closeKey});

  final List<AttachmentImage> images;
  final Key? closeKey;

  @override
  Widget build(BuildContext context) => Wrap(
    spacing: 6,
    runSpacing: 6,
    children: [
      for (final (index, entry) in images.indexed)
        AttachmentThumbnail(
          entry: entry,
          square: images.length > 1 ? 112 : null,
          onOpen: () => showAttachmentLightbox(
            context,
            images: images,
            initialIndex: index,
            closeKey: closeKey,
          ),
        ),
    ],
  );
}

class MessageAttachments extends StatelessWidget {
  const MessageAttachments({
    super.key,
    required this.images,
    required this.files,
    this.closeKey,
  });

  final List<AttachmentImage> images;
  final List<Widget> files;
  final Key? closeKey;

  @override
  Widget build(BuildContext context) => Column(
    mainAxisSize: MainAxisSize.min,
    crossAxisAlignment: CrossAxisAlignment.start,
    children: [
      if (images.isNotEmpty)
        AttachmentGallery(images: images, closeKey: closeKey),
      if (images.isNotEmpty && files.isNotEmpty) const SizedBox(height: 6),
      if (files.isNotEmpty) Wrap(spacing: 6, runSpacing: 6, children: files),
    ],
  );
}

class AttachmentThumbnail extends StatelessWidget {
  const AttachmentThumbnail({
    super.key,
    required this.entry,
    required this.onOpen,
    this.square,
    this.tileSize,
    this.draft = false,
    this.overlay,
    this.singleConstraints,
    this.backgroundColor,
    this.fit,
    this.errorBuilder,
  });

  final AttachmentImage entry;
  final VoidCallback onOpen;
  final double? square;
  final Size? tileSize;
  final bool draft;
  final Widget? overlay;
  final BoxConstraints? singleConstraints;
  final Color? backgroundColor;
  final BoxFit? fit;
  final Widget Function(BuildContext context)? errorBuilder;

  @override
  Widget build(BuildContext context) {
    final colors = Theme.of(context).colorScheme;
    final resolvedSize =
        tileSize ?? (square == null ? null : Size.square(square!));
    final border = BorderRadius.circular(resolvedSize == null ? 12 : 10);
    final placeholderSize = entry.placeholderSize ?? const Size(112, 112);
    final placeholder = SizedBox.fromSize(
      size: placeholderSize,
      child: const Center(child: Icon(Icons.image_outlined, size: 22)),
    );
    final key = entry.thumbnailKey;

    Widget failure() =>
        errorBuilder?.call(context) ??
        AttachmentFilePill(
          key: key,
          filename: entry.filename,
          icon: Icons.broken_image_outlined,
          status: AppLocalizations.of(context).timelineImageLoadFailed,
          action: entry.onRetry == null
              ? null
              : IconButton(
                  key: entry.retryKey,
                  tooltip: AppLocalizations.of(context).composerRetrySubmission,
                  icon: const Icon(Icons.refresh, size: 17),
                  onPressed: entry.active ? entry.onRetry : null,
                ),
        );

    Widget frame(Widget child, {bool canOpen = false}) {
      final constraints = resolvedSize == null
          ? (singleConstraints ??
                const BoxConstraints(maxWidth: 280, maxHeight: 220))
          : BoxConstraints.tightFor(
              width: resolvedSize.width,
              height: resolvedSize.height,
            );
      final interactive = InkWell(
        key: key,
        mouseCursor: canOpen ? SystemMouseCursors.zoomIn : null,
        onTap: canOpen && entry.active ? onOpen : null,
        child: child,
      );
      return ConstrainedBox(
        constraints: constraints,
        child: DecoratedBox(
          position: DecorationPosition.foreground,
          decoration: BoxDecoration(
            borderRadius: border,
            border: Border.all(color: colors.outlineVariant),
          ),
          child: ClipRRect(
            borderRadius: border,
            child: Material(
              color: backgroundColor ?? colors.surfaceContainerHigh,
              child: overlay == null || !canOpen
                  ? interactive
                  : Stack(
                      fit: resolvedSize == null
                          ? StackFit.passthrough
                          : StackFit.expand,
                      children: [
                        interactive,
                        PositionedDirectional(top: 6, end: 6, child: overlay!),
                      ],
                    ),
            ),
          ),
        ),
      );
    }

    return entry.build((provider, failed) {
      if (failed && !draft) return failure();
      if (provider == null) return frame(placeholder);
      return Image(
        image: entry.lightboxDecodeLimit == null
            ? ResizeImage.resizeIfNeeded(draft ? 180 : 560, null, provider)
            : ResizeImage(
                provider,
                width: 560,
                height: 560,
                policy: ResizeImagePolicy.fit,
              ),
        fit: fit ?? (resolvedSize == null ? BoxFit.contain : BoxFit.cover),
        semanticLabel: entry.filename,
        frameBuilder: (_, child, frameNumber, _) =>
            frame(frameNumber == null ? placeholder : child, canOpen: true),
        errorBuilder: (_, _, _) => draft
            ? frame(
                const Center(
                  child: Icon(Icons.broken_image_outlined, size: 22),
                ),
              )
            : failure(),
      );
    });
  }
}

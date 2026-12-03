import 'package:flutter/services.dart';
import 'package:material_ui/material_ui.dart';

typedef AttachmentImageContent = Widget Function(
  ImageProvider<Object>? image,
  bool failed,
);

/// A presentation source shared by the thumbnail and the full-size viewer.
final class AttachmentImage {
  const AttachmentImage({
    required this.filename,
    this.image,
    this.resolve,
    this.actions = const [],
    this.actionsBuilder,
    this.isActive,
    this.onRetry,
    this.thumbnailKey,
    this.dialogKey,
    this.retryKey,
    this.placeholderSize,
    this.lightboxDecodeLimit,
  });

  final String filename;
  final ImageProvider<Object>? image;
  final Widget Function(AttachmentImageContent content)? resolve;
  final List<Widget> actions;
  final List<Widget> Function(BuildContext context)? actionsBuilder;
  final bool Function()? isActive;
  final VoidCallback? onRetry;
  final Key? thumbnailKey;
  final Key? dialogKey;
  final Key? retryKey;
  final Size? placeholderSize;
  final int? lightboxDecodeLimit;

  bool get active => isActive?.call() ?? true;

  Widget build(AttachmentImageContent content) =>
      resolve?.call(content) ?? content(image, false);
}

Future<void> showAttachmentLightbox(
  BuildContext context, {
  required List<AttachmentImage> images,
  required int initialIndex,
  Key? closeKey,
}) {
  assert(initialIndex >= 0 && initialIndex < images.length);
  return showGeneralDialog<void>(
    context: context,
    barrierDismissible: true,
    barrierLabel: MaterialLocalizations.of(context).modalBarrierDismissLabel,
    barrierColor: Colors.black87,
    requestFocus: true,
    pageBuilder: (_, _, _) => _AttachmentLightbox(
      images: List.unmodifiable(images),
      initialIndex: initialIndex,
      closeKey: closeKey,
    ),
  );
}

class _AttachmentLightbox extends StatefulWidget {
  const _AttachmentLightbox({
    required this.images,
    required this.initialIndex,
    required this.closeKey,
  });

  final List<AttachmentImage> images;
  final int initialIndex;
  final Key? closeKey;

  @override
  State<_AttachmentLightbox> createState() => _AttachmentLightboxState();
}

class _AttachmentLightboxState extends State<_AttachmentLightbox> {
  late int _index = widget.initialIndex;

  void _move(int delta) {
    setState(() => _index = (_index + delta) % widget.images.length);
  }

  @override
  Widget build(BuildContext context) {
    final entry = widget.images[_index];
    final multiple = widget.images.length > 1;
    final labels = MaterialLocalizations.of(context);
    void close() => Navigator.of(context).pop();
    return CallbackShortcuts(
      bindings: {
        const SingleActivator(LogicalKeyboardKey.escape): close,
        if (multiple) ...{
          const SingleActivator(LogicalKeyboardKey.arrowLeft): () => _move(-1),
          const SingleActivator(LogicalKeyboardKey.arrowRight): () => _move(1),
        },
      },
      child: Focus(
        autofocus: true,
        child: Theme(
          data: ThemeData.dark(),
          child: SafeArea(
            key: widget.images[widget.initialIndex].dialogKey,
            child: Stack(
              fit: StackFit.expand,
              children: [
                Positioned.fill(
                  top: 54,
                  bottom: 16,
                  left: multiple ? 52 : 16,
                  right: multiple ? 52 : 16,
                  child: KeyedSubtree(
                    key: ValueKey(_index),
                    child: !entry.active
                        ? const SizedBox.shrink()
                        : entry.build((image, failed) {
                            if (!entry.active || failed || image == null) {
                              return Center(
                                child: Icon(
                                  failed
                                      ? Icons.broken_image_outlined
                                      : Icons.image_outlined,
                                  color: Colors.white,
                                  size: 36,
                                ),
                              );
                            }
                            final limit = entry.lightboxDecodeLimit;
                            return _ZoomableImage(
                              image: limit == null
                                  ? image
                                  : ResizeImage(
                                      image,
                                      width: limit,
                                      height: limit,
                                      policy: ResizeImagePolicy.fit,
                                    ),
                              filename: entry.filename,
                              onDismiss: close,
                            );
                          }),
                  ),
                ),
                if (multiple) ...[
                  Align(
                    alignment: Alignment.centerLeft,
                    child: Material(
                      type: MaterialType.transparency,
                      child: IconButton(
                        tooltip: labels.previousPageTooltip,
                        icon: const Icon(Icons.chevron_left),
                        onPressed: () => _move(-1),
                      ),
                    ),
                  ),
                  Align(
                    alignment: Alignment.centerRight,
                    child: Material(
                      type: MaterialType.transparency,
                      child: IconButton(
                        tooltip: labels.nextPageTooltip,
                        icon: const Icon(Icons.chevron_right),
                        onPressed: () => _move(1),
                      ),
                    ),
                  ),
                ],
                Align(
                  alignment: Alignment.topCenter,
                  child: Material(
                    color: const Color(0xb3000000),
                    child: Padding(
                      padding: const EdgeInsetsDirectional.only(
                        start: 16,
                        end: 4,
                      ),
                      child: Row(
                        children: [
                          Expanded(
                            child: Text(
                              entry.filename,
                              maxLines: 1,
                              overflow: TextOverflow.ellipsis,
                            ),
                          ),
                          if (multiple)
                            Padding(
                              padding: const EdgeInsets.symmetric(
                                horizontal: 8,
                              ),
                              child: Text(
                                '${_index + 1} / ${widget.images.length}',
                              ),
                            ),
                          if (entry.active)
                            ...(entry.actionsBuilder?.call(context) ??
                                entry.actions),
                          IconButton(
                            key: widget.closeKey,
                            tooltip: labels.closeButtonTooltip,
                            icon: const Icon(Icons.close),
                            onPressed: close,
                          ),
                        ],
                      ),
                    ),
                  ),
                ),
              ],
            ),
          ),
        ),
      ),
    );
  }
}

class _ZoomableImage extends StatefulWidget {
  const _ZoomableImage({
    required this.image,
    required this.filename,
    required this.onDismiss,
  });

  final ImageProvider<Object> image;
  final String filename;
  final VoidCallback onDismiss;

  @override
  State<_ZoomableImage> createState() => _ZoomableImageState();
}

class _ZoomableImageState extends State<_ZoomableImage> {
  final _imageKey = GlobalKey();

  void _dismissFromBackground(TapUpDetails details) {
    final image = _imageKey.currentContext?.findRenderObject();
    if (image is RenderBox &&
        image.size.contains(image.globalToLocal(details.globalPosition))) {
      return;
    }
    widget.onDismiss();
  }

  @override
  Widget build(BuildContext context) => GestureDetector(
    behavior: HitTestBehavior.opaque,
    onTapUp: _dismissFromBackground,
    child: LayoutBuilder(
      builder: (context, constraints) => InteractiveViewer(
        minScale: 0.5,
        maxScale: 8,
        boundaryMargin: EdgeInsets.symmetric(
          horizontal: constraints.maxWidth / 2,
          vertical: constraints.maxHeight / 2,
        ),
        child: Center(
          child: Image(
            key: _imageKey,
            image: widget.image,
            fit: BoxFit.contain,
            semanticLabel: widget.filename,
            errorBuilder: (_, _, _) => const Icon(
              Icons.broken_image_outlined,
              color: Colors.white,
              size: 36,
            ),
          ),
        ),
      ),
    ),
  );
}

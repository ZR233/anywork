import 'dart:typed_data';

import 'package:anywork_client/models.dart';
import 'package:material_ui/material_ui.dart';

import '../../../../l10n/studio_l10n.dart';
import '../../../../shared/studio_driver_keys.dart';
import '../tools/support/tool_detail_values.dart';
import '../tools/tool_item_adapter.dart';

/// Pure media presentation for immutable, already-admitted image bytes.
class TimelineImageView extends StatefulWidget {
  const TimelineImageView({
    super.key,
    required this.itemId,
    required this.attachment,
    required this.isTool,
    required this.active,
    required this.imageIdentity,
    this.bytes,
    this.error,
    this.onRetry,
    this.lightboxDecodeLimit,
  });

  final String itemId;
  final ThreadAttachmentView attachment;
  final bool isTool;
  final bool active;
  final Object imageIdentity;
  final Uint8List? bytes;
  final Object? error;
  final VoidCallback? onRetry;
  final int? lightboxDecodeLimit;

  String get _entryId =>
      StudioDriverKeys.toolImageEntryId(itemId, attachment.id);
  String get _displayId => isTool ? _entryId : attachment.id;

  @override
  State<TimelineImageView> createState() => _TimelineImageViewState();
}

class _TimelineImageViewState extends State<TimelineImageView> {
  static const _compactSize = Size(92, 84);
  static final _compactLoading = SizedBox.fromSize(
    size: _compactSize,
    child: const Center(child: CircularProgressIndicator(strokeWidth: 2)),
  );
  static const _loading = SizedBox.square(
    dimension: 120,
    child: Center(child: CircularProgressIndicator(strokeWidth: 2)),
  );
  static const _pendingFrame = Center(child: Icon(Icons.image_outlined));

  MemoryImage? _imageProvider;

  @override
  void initState() {
    super.initState();
    _prepareImage();
  }

  @override
  void didUpdateWidget(covariant TimelineImageView oldWidget) {
    super.didUpdateWidget(oldWidget);
    if (!identical(oldWidget.bytes, widget.bytes) ||
        oldWidget.imageIdentity != widget.imageIdentity) {
      _prepareImage();
    }
  }

  void _prepareImage() {
    final source = widget.bytes;
    if (source == null) {
      _imageProvider = null;
      return;
    }
    final owned = Uint8List.fromList(source);
    _imageProvider = MemoryImage(owned);
  }

  @override
  Widget build(BuildContext context) {
    final error = widget.error;
    if (error != null) {
      return TextButton.icon(
        key: StudioDriverKeys.timelineImageRetry(widget._displayId),
        onPressed: widget.active ? widget.onRetry : null,
        icon: const Icon(Icons.refresh),
        label: Text('图片读取失败：$error，重试', softWrap: true),
      );
    }
    final provider = _imageProvider;
    final compact = TimelineToolItemScope.usesCompactImageResult(
      context,
      itemId: widget.itemId,
    );
    if (provider == null) return compact ? _compactLoading : _loading;
    if (compact) return _compactThumbnail(context, provider);
    // The read and the first decoded frame share the same footprint.
    return SizedBox.square(
      dimension: 120,
      child: InkWell(
        key: StudioDriverKeys.viewImageThumbnail(widget._displayId),
        onTap: widget.active ? () => _showOriginal(context, provider) : null,
        child: Image(
          key: ValueKey(widget.imageIdentity),
          image: _thumbnailProvider(provider),
          fit: BoxFit.contain,
          errorBuilder: _decodeFailure,
          frameBuilder: (context, child, frame, _) =>
              frame == null ? _pendingFrame : child,
        ),
      ),
    );
  }

  ImageProvider<Object> _thumbnailProvider(MemoryImage provider) =>
      widget.lightboxDecodeLimit == null
      ? ResizeImage.resizeIfNeeded(720, null, provider)
      : ResizeImage(
          provider,
          width: 720,
          height: 720,
          policy: ResizeImagePolicy.fit,
        );

  Widget _compactThumbnail(BuildContext context, MemoryImage provider) {
    final colors = Theme.of(context).colorScheme;
    return Image(
      key: ValueKey(widget.imageIdentity),
      image: _thumbnailProvider(provider),
      fit: BoxFit.cover,
      semanticLabel:
          toolPathBasename(widget.attachment.filename) ??
          context.l10n.timelineToolNameViewImage,
      errorBuilder: _decodeFailure,
      frameBuilder: (context, child, frame, _) => SizedBox.fromSize(
        size: _compactSize,
        child: Material(
          color: colors.surfaceContainerLow,
          shape: RoundedRectangleBorder(
            borderRadius: BorderRadius.circular(11),
            side: BorderSide(color: colors.outlineVariant),
          ),
          clipBehavior: Clip.antiAlias,
          child: InkWell(
            key: StudioDriverKeys.viewImageThumbnail(widget._displayId),
            mouseCursor: widget.active ? SystemMouseCursors.zoomIn : null,
            onTap: widget.active
                ? () => _showOriginal(context, provider)
                : null,
            child: frame == null ? _pendingFrame : child,
          ),
        ),
      ),
    );
  }

  Widget _decodeFailure(
    BuildContext context,
    Object error,
    StackTrace? stack,
  ) => Tooltip(
    message: error.toString(),
    child: TextButton.icon(
      onPressed: widget.active ? widget.onRetry : null,
      icon: const Icon(Icons.broken_image_outlined),
      label: const Text('图片解码失败，重试'),
    ),
  );

  Future<void> _showOriginal(BuildContext context, MemoryImage provider) =>
      showTimelineImagePreview(
        context: context,
        dialogKey: widget.isTool
            ? StudioDriverKeys.viewImageDialog(widget._entryId)
            : StudioDriverKeys.timelineImageDialog(widget.attachment.id),
        filename: widget.attachment.filename ?? widget.attachment.mediaType,
        image: Image(
          image: switch (widget.lightboxDecodeLimit) {
            final limit? => ResizeImage(
              provider,
              width: limit,
              height: limit,
              policy: ResizeImagePolicy.fit,
            ),
            null => provider,
          },
          fit: BoxFit.contain,
          errorBuilder: (_, error, _) => Text('图片解码失败：$error'),
        ),
      );
}

Future<void> showTimelineImagePreview({
  required BuildContext context,
  required String filename,
  required Widget image,
  Key? dialogKey,
}) => showDialog<void>(
  context: context,
  builder: (context) => Dialog(
    key: dialogKey,
    child: Column(
      children: [
        Padding(
          padding: const EdgeInsetsDirectional.only(start: 16, end: 4),
          child: Row(
            children: [
              Expanded(
                child: Tooltip(
                  message: filename,
                  child: Text(
                    filename,
                    maxLines: 1,
                    overflow: TextOverflow.ellipsis,
                  ),
                ),
              ),
              IconButton(
                key: StudioDriverKeys.timelineImageClose,
                tooltip: MaterialLocalizations.of(context).closeButtonTooltip,
                onPressed: () => Navigator.of(context).pop(),
                icon: const Icon(Icons.close),
              ),
            ],
          ),
        ),
        Expanded(child: InteractiveViewer(maxScale: 8, child: image)),
      ],
    ),
  ),
);

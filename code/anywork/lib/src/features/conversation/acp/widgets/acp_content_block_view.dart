import 'dart:convert';

import 'package:anywork_client/models.dart'
    show AcpSubmittedAttachment, AcpAttachmentDelivery;
import 'package:material_ui/material_ui.dart';

import '../../../../app/theme/studio_tokens.dart';
import '../../../../l10n/studio_l10n.dart';
import '../../../../shared/draft_attachment_image.dart';
import '../../../../shared/studio_chrome.dart';
import '../../../../shared/studio_markdown.dart';
import '../../../../shared/widgets/attachment_display.dart';
import '../../../../shared/widgets/attachment_lightbox.dart';
import '../../timeline/widgets/timeline_activity_row.dart';
import '../state/acp_view_state.dart';

const acpImageLightboxDecodeLimit = 2048;

typedef AcpImageWidgetBuilder = Widget Function(
  String itemId,
  AcpImageBlockPresentation image,
);

typedef AcpUserImageBuilder = AttachmentImage Function(
  String filename,
  AcpImagePayload payload,
);

typedef AcpSubmittedImageBuilder = AttachmentImage Function(
  AcpSubmittedAttachment attachment,
  String previewId,
);

class AcpSubmittedAttachmentPill extends StatelessWidget {
  const AcpSubmittedAttachmentPill({
    required this.attachment,
    this.pending = false,
    super.key,
  });

  final AcpSubmittedAttachment attachment;
  final bool pending;

  @override
  Widget build(BuildContext context) => AttachmentFilePill(
    filename: attachment.filename,
    status:
        !pending &&
            attachment.delivery != AcpAttachmentDelivery.direct &&
            attachment.location?.trim().isNotEmpty != true
        ? context.l10n.attachmentLocationUnavailable
        : null,
  );
}

AttachmentImage? acpUserAttachmentImage(
  AcpContentBlockPresentation block, {
  required String id,
  AcpUserImageBuilder? userImageBuilder,
  AcpSubmittedImageBuilder? submittedImageBuilder,
}) {
  if (block case AcpSubmittedAttachmentBlockPresentation(
    :final attachment,
    :final pending,
  )) {
    if (attachment.previewAttachmentId case final previewId?) {
      return submittedImageBuilder?.call(attachment, previewId) ??
          AttachmentImage(filename: attachment.filename);
    }
    if (pending) {
      final preview = localAttachmentImage(
        previewBytes: attachment.previewBytes,
        localPath: attachment.localPath,
      );
      if (preview != null ||
          attachment.mediaType.toLowerCase().startsWith('image/')) {
        return AttachmentImage(filename: attachment.filename, image: preview);
      }
    }
    return null;
  }
  final payload = switch (block) {
    AcpImageBlockPresentation(
      :final cacheKey,
      :final dataBase64,
      :final mimeType,
      :final uri,
    ) =>
      AcpImagePayload(
        cacheKey: cacheKey,
        dataBase64: dataBase64,
        mimeType: mimeType,
        uri: uri,
      ),
    AcpBlobResourceBlockPresentation(
      :final uri,
      :final mimeType,
      :final imageDataBase64,
    )
        when mimeType != null && mimeType.toLowerCase().startsWith('image/') =>
      AcpImagePayload(
        cacheKey: id,
        dataBase64: imageDataBase64 ?? '',
        mimeType: mimeType,
        uri: uri,
      ),
    _ => null,
  };
  if (payload == null) return null;
  final uri = payload.uri == null ? null : Uri.tryParse(payload.uri!);
  final filename = uri?.pathSegments.lastOrNull ?? payload.mimeType;
  if (userImageBuilder != null) return userImageBuilder(filename, payload);
  try {
    final bytes = base64Decode(payload.dataBase64);
    if (bytes.isNotEmpty) {
      return AttachmentImage(
        filename: filename,
        image: MemoryImage(bytes),
        lightboxDecodeLimit: acpImageLightboxDecodeLimit,
      );
    }
  } on FormatException {
    // The thumbnail reports the same compact failure as an image decode error.
  }
  return AttachmentImage(
    filename: filename,
    resolve: (content) => content(null, true),
  );
}

/// Pure presentation widget for a single ACP content block.
///
/// Consumes only immutable [AcpContentBlockPresentation] values and callbacks;
/// never imports Riverpod, platform launchers, or live ACP session owners.
class AcpContentBlockView extends StatelessWidget {
  const AcpContentBlockView({
    super.key,
    required this.id,
    required this.block,
    bool Function(String url)? isSafeLink,
    this.onOpenLink,
    this.imageBuilder,
    this.onOpenMarkdownResource,
    this.textStyle,
  }) : isSafeLink = isSafeLink ?? _defaultIsSafeLink;

  final String id;
  final AcpContentBlockPresentation block;
  final bool Function(String url) isSafeLink;
  final ValueChanged<String>? onOpenLink;
  final AcpImageWidgetBuilder? imageBuilder;
  final void Function(String uri, String text)? onOpenMarkdownResource;
  final TextStyle? textStyle;

  @override
  Widget build(BuildContext context) => switch (block) {
    AcpSubmittedAttachmentBlockPresentation(
      :final attachment,
      :final pending,
    ) =>
      AcpSubmittedAttachmentPill(attachment: attachment, pending: pending),
    AcpTextBlockPresentation(:final text) => StudioMarkdown(
      id: id,
      text: text,
      style: textStyle,
      isSafeLink: isSafeLink,
      onLink: (url) {
        if (isSafeLink(url)) {
          onOpenLink?.call(url);
        }
      },
      // Markdown image links do not trigger implicit network/file reads; render
      // a safe clickable/copyable reference card instead.
      imageBuilder: (_, url) => _AcpResourceCard(
        icon: Icons.image_outlined,
        label: url,
        uri: url,
        canOpen: isSafeLink(url) && onOpenLink != null,
        onOpen: () => onOpenLink?.call(url),
      ),
    ),
    final AcpImageBlockPresentation image => _inlineImage(image),
    AcpAudioBlockPresentation(:final mimeType) => _AcpAudioCard(
      mimeType: mimeType,
    ),
    AcpResourceLinkBlockPresentation(
      :final label,
      :final uri,
      :final description,
      :final mimeType,
      :final canOpenExternal,
    ) =>
      _AcpResourceCard(
        icon: canOpenExternal
            ? Icons.open_in_new_rounded
            : Icons.insert_drive_file_outlined,
        label: label,
        uri: uri,
        description: description,
        badgeText: mimeType,
        canOpen: canOpenExternal && onOpenLink != null,
        onOpen: () => onOpenLink?.call(uri),
      ),
    AcpTextResourceBlockPresentation(
      :final uri,
      :final text,
      :final mimeType,
    ) =>
      _AcpEmbeddedTextResource(
        uri: uri,
        text: text,
        mimeType: mimeType,
        onOpenMarkdown: onOpenMarkdownResource,
      ),
    AcpBlobResourceBlockPresentation(
      :final uri,
      mimeType: final mimeType?,
      imageDataBase64: final dataBase64?,
    ) =>
      _inlineImage(
        AcpImageBlockPresentation(
          cacheKey: id,
          dataBase64: dataBase64,
          mimeType: mimeType,
          uri: uri,
        ),
      ),
    AcpBlobResourceBlockPresentation(
      :final uri,
      :final mimeType,
      :final byteCount,
    ) =>
      _AcpResourceCard(
        icon: Icons.inventory_2_outlined,
        label: context.l10n.acpContentResourceLabel,
        uri: uri,
        description: context.l10n.acpContentBinarySummary(
          mimeType ?? 'application/octet-stream',
          byteCount,
        ),
        canOpen: false,
      ),
  };

  Widget _inlineImage(AcpImageBlockPresentation image) =>
      imageBuilder?.call(id, image) ?? _FallbackImageFrame(image: image);
}

class _FallbackImageFrame extends StatelessWidget {
  const _FallbackImageFrame({required this.image});

  final AcpImageBlockPresentation image;

  @override
  Widget build(BuildContext context) {
    try {
      final bytes = base64Decode(image.dataBase64);
      return ClipRRect(
        borderRadius: BorderRadius.circular(StudioRadii.md),
        child: DecoratedBox(
          decoration: BoxDecoration(
            color: context.colors.surfaceContainerLow,
            borderRadius: BorderRadius.circular(StudioRadii.md),
            border: Border.all(color: context.colors.outlineVariant),
          ),
          child: ConstrainedBox(
            constraints: const BoxConstraints(maxWidth: 420, maxHeight: 300),
            child: Image(
              image: ResizeImage(
                MemoryImage(bytes),
                width: 720,
                height: 720,
                policy: ResizeImagePolicy.fit,
              ),
              fit: BoxFit.contain,
              errorBuilder: (_, _, _) => _failure(context),
            ),
          ),
        ),
      );
    } on FormatException {
      return _failure(context);
    }
  }

  Widget _failure(BuildContext context) => StudioInlineMessage(
    icon: Icons.broken_image_outlined,
    message: context.l10n.timelineImageLoadFailed,
    color: context.colors.error,
  );
}

class _AcpAudioCard extends StatelessWidget {
  const _AcpAudioCard({required this.mimeType});

  final String mimeType;

  @override
  Widget build(BuildContext context) {
    return StudioPanel(
      backgroundColor: context.colors.surfaceContainerLow,
      borderColor: context.colors.outlineVariant,
      radius: StudioRadii.md,
      padding: const EdgeInsets.symmetric(horizontal: 12, vertical: 10),
      child: Row(
        mainAxisSize: MainAxisSize.min,
        children: [
          StudioIconBadge(icon: Icons.graphic_eq_rounded, size: 32),
          const SizedBox(width: 10),
          Flexible(
            child: Column(
              crossAxisAlignment: CrossAxisAlignment.start,
              mainAxisSize: MainAxisSize.min,
              children: [
                Text(
                  context.l10n.acpContentAudioLabel,
                  style: context.text.labelLarge?.copyWith(
                    fontWeight: FontWeight.w600,
                  ),
                ),
                const SizedBox(height: 2),
                Text(
                  mimeType,
                  style: context.text.labelSmall?.copyWith(
                    color: context.colors.onSurfaceVariant,
                    fontFamily: studioCodeFontFamily,
                  ),
                ),
              ],
            ),
          ),
        ],
      ),
    );
  }
}

class _AcpResourceCard extends StatelessWidget {
  const _AcpResourceCard({
    required this.icon,
    required this.label,
    required this.uri,
    this.description,
    this.badgeText,
    this.canOpen = false,
    this.onOpen,
  });

  final IconData icon;
  final String label;
  final String uri;
  final String? description;
  final String? badgeText;
  final bool canOpen;
  final VoidCallback? onOpen;

  @override
  Widget build(BuildContext context) {
    final uriText = Tooltip(
      message: uri,
      child: Text(
        uri,
        maxLines: 1,
        overflow: TextOverflow.ellipsis,
        style: context.text.labelSmall?.copyWith(
          color: context.colors.onSurfaceVariant,
          fontFamily: studioCodeFontFamily,
        ),
      ),
    );
    return StudioPanel(
      backgroundColor: context.colors.surfaceContainerLow,
      borderColor: context.colors.outlineVariant,
      radius: StudioRadii.md,
      padding: const EdgeInsets.symmetric(horizontal: 12, vertical: 8),
      child: Row(
        crossAxisAlignment: CrossAxisAlignment.center,
        children: [
          StudioIconBadge(icon: icon, size: 30),
          const SizedBox(width: 10),
          Expanded(
            child: Column(
              crossAxisAlignment: CrossAxisAlignment.start,
              mainAxisSize: MainAxisSize.min,
              children: [
                Wrap(
                  spacing: 6,
                  runSpacing: 4,
                  crossAxisAlignment: WrapCrossAlignment.center,
                  children: [
                    Text(
                      label,
                      style: context.text.labelLarge?.copyWith(
                        fontWeight: FontWeight.w600,
                      ),
                    ),
                    if (badgeText case final mime? when mime.isNotEmpty)
                      StudioPill(label: mime, tone: StudioTone.neutral),
                  ],
                ),
                if (description case final desc?
                    when desc.trim().isNotEmpty) ...[
                  const SizedBox(height: 2),
                  Text(
                    desc,
                    maxLines: 2,
                    overflow: TextOverflow.ellipsis,
                    style: context.text.bodySmall?.copyWith(
                      color: context.colors.onSurfaceVariant,
                    ),
                  ),
                ],
                const SizedBox(height: 2),
                SelectionContainer.maybeOf(context) == null
                    ? SelectionArea(child: uriText)
                    : uriText,
              ],
            ),
          ),
          const SizedBox(width: 6),
          Row(
            mainAxisSize: MainAxisSize.min,
            children: [
              StudioCopyIconButton(
                text: uri,
                tooltip: context.l10n.acpContentCopyUri,
                iconSize: 15,
                padding: const EdgeInsets.all(4),
                constraints: const BoxConstraints(minWidth: 28, minHeight: 28),
              ),
              if (canOpen && onOpen != null)
                SelectionContainer.disabled(
                  child: IconButton(
                    tooltip: context.l10n.acpContentOpenLink,
                    visualDensity: VisualDensity.compact,
                    iconSize: 16,
                    padding: const EdgeInsets.all(4),
                    constraints: const BoxConstraints(
                      minWidth: 28,
                      minHeight: 28,
                    ),
                    onPressed: onOpen,
                    icon: Icon(
                      Icons.open_in_new_rounded,
                      color: context.colors.primary,
                    ),
                  ),
                ),
            ],
          ),
        ],
      ),
    );
  }
}

bool _isMarkdownResource(String uri, String? mimeType) {
  final mime = mimeType?.trim().toLowerCase();
  if (mime == 'text/markdown' || mime == 'text/x-markdown') return true;
  final cleanPath = uri.split('?').first.split('#').first.toLowerCase();
  return cleanPath.endsWith('.md') || cleanPath.endsWith('.markdown');
}

class _AcpEmbeddedTextResource extends StatelessWidget {
  const _AcpEmbeddedTextResource({
    required this.uri,
    required this.text,
    this.mimeType,
    this.onOpenMarkdown,
  });

  final String uri;
  final String text;
  final String? mimeType;
  final void Function(String uri, String text)? onOpenMarkdown;

  @override
  Widget build(BuildContext context) {
    final canOpenMarkdown =
        onOpenMarkdown != null && _isMarkdownResource(uri, mimeType);
    final disclosure = TimelineActivityDisclosure(
      childrenPadding: const EdgeInsetsDirectional.only(top: 4, bottom: 4),
      titleBuilder: (context, expanded) => TimelineActivityRow(
        icon: Icons.description_outlined,
        label: uri,
        meta: mimeType,
        expanded: expanded,
        expandable: true,
      ),
      children: [
        StudioCodeBlock(
          text: text,
          language: mimeType ?? uri,
          horizontalScroll: false,
          backgroundColor: context.colors.surfaceContainerLowest,
        ),
      ],
    );
    if (!canOpenMarkdown) return disclosure;
    return Row(
      crossAxisAlignment: CrossAxisAlignment.start,
      children: [
        Expanded(child: disclosure),
        const SizedBox(width: 4),
        SelectionContainer.disabled(
          child: IconButton(
            key: ValueKey('acp-open-markdown:$uri'),
            visualDensity: VisualDensity.compact,
            iconSize: 16,
            padding: const EdgeInsets.all(4),
            constraints: const BoxConstraints(minWidth: 28, minHeight: 28),
            tooltip: context.l10n.openMarkdownInSidebar,
            onPressed: () => onOpenMarkdown!(uri, text),
            icon: Icon(
              Icons.chrome_reader_mode_outlined,
              color: context.colors.primary,
            ),
          ),
        ),
      ],
    );
  }
}

bool _defaultIsSafeLink(String value) {
  final uri = Uri.tryParse(value.trim());
  if (uri == null || uri.host.isEmpty) return false;
  final scheme = uri.scheme.toLowerCase();
  return scheme == 'http' || scheme == 'https';
}

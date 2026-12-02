import 'dart:async';

import 'package:anywork_client/models.dart'
    show ThreadAttachmentView, AttachmentModalityView, AcpSubmittedAttachment;

import 'dart:convert';
import 'dart:typed_data';

import 'package:flutter_riverpod/flutter_riverpod.dart';
import 'package:material_ui/material_ui.dart';

import '../../../../l10n/studio_l10n.dart';
import '../../../../platform/external_url_launcher.dart';
import '../../../../presentation/providers/client_provider.dart';
import '../../timeline/connectors/file_reading_panel.dart';
import '../../timeline/widgets/timeline_image_view.dart';
import '../state/acp_view_state.dart';
import '../widgets/acp_content_block_view.dart';
import '../state/acp_timeline_row.dart';
import '../widgets/acp_timeline_process_group_view.dart';
import '../view_models/acp_content_view_model.dart';
import '../view_models/acp_timeline_view_model.dart';
import '../views/acp_conversation_content_view.dart';

class AcpTimelineConnector extends ConsumerStatefulWidget {
  const AcpTimelineConnector({super.key, required this.threadId});

  final String threadId;

  @override
  ConsumerState<AcpTimelineConnector> createState() =>
      _AcpTimelineConnectorState();
}

class _AcpTimelineConnectorState extends ConsumerState<AcpTimelineConnector> {
  final _window = AcpTimelineWindow();

  @override
  Widget build(BuildContext context) {
    final threadId = widget.threadId;
    final provider = acpTimelineRowsViewModelProvider(threadId);
    final history = ref.watch(provider);
    _window.update(history);
    final generation = _window.generation;
    final oldestId = _window.rows.firstOrNull?.id;
    return AcpConversationContentView(
      key: ValueKey((threadId, generation)),
      threadId: threadId,
      header: ref.watch(acpTimelineHeaderViewModelProvider(threadId)),
      rows: _window.rows,
      onLoadEarlier: _window.hasEarlier
          ? () async {
              if (!mounted || widget.threadId != threadId) return;
              _window.update(ref.read(provider));
              if (_window.loadEarlier(generation, oldestId)) setState(() {});
            }
          : null,
      onReadEarlier: history.replaying
          ? () => _window.retainReadingBoundary(generation)
          : null,
      replaying: history.replaying,
      onInsertSlashCommand: (name) => ref
          .read(anyworkClientProvider)
          .drafts
          .composer(threadId)
          .updateDraft('/$name '),
      itemBuilder: (context, row) =>
          _AcpTimelineItemConnector(threadId: threadId, row: row),
    );
  }
}

class _AcpTimelineItemConnector extends ConsumerWidget {
  const _AcpTimelineItemConnector({required this.threadId, required this.row});

  final String threadId;
  final AcpTimelineRow row;

  @override
  Widget build(BuildContext context, WidgetRef ref) {
    final fileScope = FileReadingScope.maybeOf(context);
    bool isSafeLink(String url) => safeExternalWebUrl(url) != null;
    void onOpenLink(String url) => _openSafeExternalLink(context, ref, url);
    Widget imageBuilder(String itemId, AcpImageBlockPresentation image) =>
        _AcpDecodedImageConnector(itemId: itemId, image: image);
    final void Function(String uri, String text)? onOpenMarkdownResource =
        fileScope == null
        ? null
        : (uri, text) => fileScope.onOpen(
            FileReadingRequest(
              identity: ('acp-resource', threadId, uri, text.hashCode),
              filename: _resourceFilename(uri),
              readBytes: () async => Uint8List.fromList(utf8.encode(text)),
              isActive: () => true,
            ),
          );
    return switch (row) {
      AcpTimelineMessageRow(:final item) => AcpTimelineEntryView(
        item: item,
        attachmentBuilder: (itemId, attachment, pending) =>
            _AcpSubmittedAttachmentConnector(
              threadId: threadId,
              itemId: itemId,
              attachment: attachment,
              pending: pending,
            ),
        isSafeLink: isSafeLink,
        onOpenLink: onOpenLink,
        imageBuilder: imageBuilder,
        onOpenMarkdownResource: onOpenMarkdownResource,
      ),
      final AcpTimelineProcessRow process => AcpTimelineProcessGroupView(
        row: process,
        isSafeLink: isSafeLink,
        onOpenLink: onOpenLink,
        imageBuilder: imageBuilder,
        onOpenMarkdownResource: onOpenMarkdownResource,
      ),
    };
  }

  static String _resourceFilename(String uri) {
    final parsed = Uri.tryParse(uri);
    final segments = parsed?.pathSegments.where((s) => s.isNotEmpty).toList();
    if (segments != null && segments.isNotEmpty) {
      return segments.last;
    }
    final fallback = uri.split('/').where((s) => s.isNotEmpty).toList();
    return fallback.isNotEmpty ? fallback.last : uri;
  }

  void _openSafeExternalLink(
    BuildContext context,
    WidgetRef ref,
    String rawUrl,
  ) {
    final safe = safeExternalWebUrl(rawUrl);
    if (safe == null) return;
    final launcher = ref.read(externalUrlLauncherProvider);
    unawaited(
      launcher(safe).catchError((Object error) {
        if (!context.mounted) return;
        ScaffoldMessenger.of(context).showSnackBar(
          SnackBar(
            content: Text(context.l10n.acpMediaOpenLinkFailed('$error')),
          ),
        );
      }),
    );
  }
}

class _AcpDecodedImageConnector extends ConsumerWidget {
  const _AcpDecodedImageConnector({required this.itemId, required this.image});

  final String itemId;
  final AcpImageBlockPresentation image;

  @override
  Widget build(BuildContext context, WidgetRef ref) {
    final payload = AcpImagePayload(
      cacheKey: image.cacheKey,
      dataBase64: image.dataBase64,
      mimeType: image.mimeType,
      uri: image.uri,
    );
    final decoded = ref.watch(acpDecodedImageProvider(payload));
    return decoded.when(
      data: (data) => TimelineImageView(
        itemId: itemId,
        attachment: data.attachment,
        isTool: false,
        active: true,
        imageIdentity: payload,
        bytes: data.bytes,
      ),
      loading: () => const SizedBox.square(
        dimension: 32,
        child: CircularProgressIndicator(strokeWidth: 2),
      ),
      error: (error, _) => Text(
        context.l10n.acpMediaImageLoadFailed('$error'),
        style: Theme.of(context).textTheme.bodySmall
            ?.copyWith(color: Theme.of(context).colorScheme.error),
      ),
    );
  }
}

class _AcpSubmittedAttachmentConnector extends ConsumerWidget {
  const _AcpSubmittedAttachmentConnector({
    required this.threadId,
    required this.itemId,
    required this.attachment,
    required this.pending,
  });
  final String threadId;
  final String itemId;
  final AcpSubmittedAttachment attachment;
  final bool pending;

  @override
  Widget build(BuildContext context, WidgetRef ref) {
    final id = attachment.previewAttachmentId;
    if (id == null) {
      return AcpSubmittedAttachmentCard(
        attachment: attachment,
        pending: pending,
      );
    }
    final preview = ref.watch(
      acpSubmittedAttachmentPreviewProvider(threadId, id),
    );
    return AcpSubmittedAttachmentCard(
      attachment: attachment,
      pending: pending,
      preview: preview.when(
        data: (bytes) => TimelineImageView(
          itemId: itemId,
          attachment: ThreadAttachmentView(
            id: id,
            filename: attachment.filename,
            modality: AttachmentModalityView.image,
            mediaType: attachment.mediaType,
            byteSize: bytes.length,
          ),
          isTool: false,
          active: true,
          imageIdentity: (threadId, id),
          bytes: bytes,
        ),
        loading: () => const CircularProgressIndicator(strokeWidth: 2),
        error: (error, _) =>
            Text(context.l10n.acpMediaImageLoadFailed('$error')),
      ),
    );
  }
}

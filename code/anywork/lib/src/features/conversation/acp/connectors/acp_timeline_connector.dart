import 'dart:async';
import 'dart:convert';
import 'dart:typed_data';

import 'package:anywork_client/models.dart';
import 'package:flutter_riverpod/flutter_riverpod.dart';
import 'package:material_ui/material_ui.dart';

import '../../../../app/app_graph.dart';
import '../../../../domain/timeline_file_download.dart';
import '../../../../l10n/studio_l10n.dart';
import '../../../../platform/external_url_launcher.dart';
import '../../../../presentation/providers/client_provider.dart';
import '../../../../shared/latest_scroll.dart';
import '../../../../shared/session_reference_widgets.dart';
import '../../../../shared/studio_driver_keys.dart';
import '../../../../shared/widgets/attachment_lightbox.dart';
import '../../composer/widgets/session_reference_catalog.dart';
import '../../timeline/connectors/file_reading_panel.dart';
import '../../timeline/connectors/timeline_file_download.dart';
import '../../timeline/state/timeline_display_models.dart' show WorkTiming;
import '../../timeline/widgets/completion_run_view.dart'
    show WorkDisplayLocation;
import '../../timeline/widgets/timeline_image_view.dart';
import '../../timeline/widgets/timeline_resource_reader.dart';
import '../state/acp_live_timeline.dart';
import '../state/acp_timeline_row.dart';
import '../state/acp_view_state.dart';
import '../view_models/acp_composer_view_model.dart';
import '../view_models/acp_content_view_model.dart';
import '../view_models/acp_session_view_model.dart';
import '../view_models/acp_timeline_view_model.dart';
import '../views/acp_conversation_content_view.dart';
import '../widgets/acp_content_block_view.dart';
import '../widgets/acp_live_activity_bar.dart';
import '../widgets/acp_timeline_process_group_view.dart';
import 'acp_file_display_connector.dart';

class AcpTimelineConnector extends ConsumerStatefulWidget {
  const AcpTimelineConnector({super.key, required this.threadId});

  final String threadId;

  @override
  ConsumerState<AcpTimelineConnector> createState() =>
      _AcpTimelineConnectorState();
}

class _AcpTimelineConnectorState extends ConsumerState<AcpTimelineConnector> {
  final _window = AcpTimelineWindow();
  final _segments = AcpWorkSegments();
  (TimelineFileDownloadStart Function(String), String)? _downloadOwner;
  TimelineFileDownloadStart? _startFileDownload;

  @override
  Widget build(BuildContext context) {
    final threadId = widget.threadId;
    final provider = acpTimelineRowsViewModelProvider(threadId);
    final history = ref.watch(provider);
    final fileDownloads = ref.watch(
      appGraphProvider.select((graph) => graph.fileDownloads),
    );
    final downloadOwner = fileDownloads == null
        ? null
        : (fileDownloads, threadId);
    if (downloadOwner != _downloadOwner) {
      _downloadOwner = downloadOwner;
      _startFileDownload = downloadOwner?.$1(threadId);
    }
    _window.update(history);
    final generation = _window.generation;
    final oldestId = _window.rows.firstOrNull?.id;
    final sessionClosed = ref.watch(acpConversationClosedProvider(threadId));
    final header = ref.watch(acpTimelineHeaderViewModelProvider(threadId));
    final observing =
        !sessionClosed &&
        !history.replaying &&
        !header.disconnected &&
        !header.observationEnded &&
        header.gapKind == null;
    final run = history.activity.promptRun ?? history.activity.parkedRun;
    final split = _segments.resolve(
      generation: generation,
      run: run == null
          ? null
          : (instance: run.instance, sequence: run.sequence),
      rows: _window.rows,
      phase: history.livePhase,
      observedAt: observing ? DateTime.now().millisecondsSinceEpoch : null,
    );
    final live = split.live;
    Widget buildRow(
      BuildContext context,
      AcpTimelineRow row,
      WorkDisplayLocation location,
    ) => _AcpTimelineItemConnector(
      threadId: threadId,
      row: row,
      location: location,
      timing: _segments.timingOf(row.id),
    );
    final content = AcpConversationContentView(
      key: ValueKey((threadId, generation)),
      threadId: threadId,
      header: header,
      rows: split.history,
      sessionClosed: sessionClosed,
      onReconnect: header.canRecover
          ? () => unawaited(
              ref
                  .read(anyworkClientProvider)
                  .openAcpConversation(threadId)
                  .then((_) {}, onError: (Object _) {}),
            )
          : null,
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
      // 列表只呈现历史位置；实时位置只在输入区上方的实时栏。
      itemBuilder: (context, row) =>
          buildRow(context, row, WorkDisplayLocation.history),
    );
    final body = LayoutBuilder(
      builder: (context, constraints) {
        final liveHeight = constraints.maxHeight * 0.4;
        return Column(
          crossAxisAlignment: CrossAxisAlignment.stretch,
          children: [
            Expanded(child: content),
            // 与 Native 一致，「回到最新」归阅读区，实时栏紧邻输入区。
            if (LatestScrollScope.hasScope(context))
              const ReturnToLatestButton(),
            if (split.barVisible)
              ConstrainedBox(
                constraints: BoxConstraints(maxHeight: liveHeight),
                child: AcpLiveActivityBar(
                  scrollable: live is AcpTimelineMessageRow || liveHeight < 96,
                  child: live == null
                      ? null
                      : buildRow(context, live, WorkDisplayLocation.live),
                ),
              ),
          ],
        );
      },
    );
    final start = _startFileDownload;
    final client = ref.watch(anyworkClientProvider);
    return TimelineResourceScope(
      reader: (
        identity: _window,
        generation: generation,
        isActive: () =>
            mounted &&
            widget.threadId == threadId &&
            _window.generation == generation,
        readResourceWindow: (id, {required offset, required maxBytes}) =>
            client.readResourceWindow(
              threadId,
              id,
              offset: offset,
              maxBytes: maxBytes,
            ),
      ),
      child: start == null
          ? body
          : TimelineFileDownloadScope(
              start: start,
              links: switch (ref.read(appGraphProvider).desktopFiles) {
                final files? => WorkspaceLinks(
                  files,
                  threadId,
                  () =>
                      mounted &&
                      widget.threadId == threadId &&
                      _window.generation == generation,
                ),
                null => null,
              },
              child: body,
            ),
    );
  }
}

class _AcpTimelineItemConnector extends ConsumerWidget {
  const _AcpTimelineItemConnector({
    required this.threadId,
    required this.row,
    required this.location,
    required this.timing,
  });

  final String threadId;
  final AcpTimelineRow row;
  final WorkDisplayLocation location;
  final WorkTiming timing;

  @override
  Widget build(BuildContext context, WidgetRef ref) {
    final fileScope = FileReadingScope.maybeOf(context);
    final links = TimelineFileDownloadScope.maybeOf(context)?.links;
    bool isSafeLink(String url) =>
        safeExternalWebUrl(url) != null || links?.accepts(url) == true;
    void onOpenLink(String url) {
      if (links?.accepts(url) == true) {
        unawaited(links!.open(context, url));
      } else {
        _openSafeExternalLink(context, ref, url);
      }
    }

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
      AcpTimelineMessageRow(item: final AcpTimelineAssistantMessage assistant)
          when location == WorkDisplayLocation.live =>
        AcpLiveResponseView(
          item: assistant,
          isSafeLink: isSafeLink,
          onOpenLink: onOpenLink,
          imageBuilder: imageBuilder,
          onOpenMarkdownResource: onOpenMarkdownResource,
        ),
      AcpTimelineMessageRow(:final item) => AcpTimelineEntryView(
        item: item,
        storageScope: row.id,
        referenceRail:
            item is AcpTimelineUserMessage && item.sessionReferences.isNotEmpty
            ? _references(item.sessionReferences)
            : null,
        userImageBuilder: (filename, payload) => AttachmentImage(
          filename: filename,
          lightboxDecodeLimit: acpImageLightboxDecodeLimit,
          isActive: () => context.mounted,
          onRetry: () => ref.invalidate(acpDecodedImageProvider(payload)),
          resolve: (content) => Consumer(
            builder: (context, ref, _) => ref
                .watch(acpDecodedImageProvider(payload))
                .when(
                  data: (image) => content(MemoryImage(image.bytes), false),
                  loading: () => content(null, false),
                  error: (_, _) => content(null, true),
                ),
          ),
        ),
        submittedImageBuilder: (attachment, previewId) {
          final preview = acpSubmittedAttachmentPreviewProvider(
            threadId,
            previewId,
          );
          return AttachmentImage(
            filename: attachment.filename,
            isActive: () => context.mounted,
            thumbnailKey: StudioDriverKeys.viewImageThumbnail(previewId),
            dialogKey: StudioDriverKeys.timelineImageDialog(previewId),
            retryKey: StudioDriverKeys.timelineImageRetry(previewId),
            onRetry: () => ref.invalidate(preview),
            resolve: (content) => Consumer(
              builder: (context, ref, _) => ref
                  .watch(preview)
                  .when(
                    data: (bytes) => content(MemoryImage(bytes), false),
                    loading: () => content(null, false),
                    error: (_, _) => content(null, true),
                  ),
            ),
          );
        },
        isSafeLink: isSafeLink,
        onOpenLink: onOpenLink,
        imageBuilder: imageBuilder,
        onOpenMarkdownResource: onOpenMarkdownResource,
        fileDisplayBuilder: (toolItem, displayId, fallback) =>
            AcpFileDisplayConnector(
              key: ValueKey((threadId, toolItem.id, displayId)),
              threadId: threadId,
              item: toolItem,
              displayId: displayId,
              fallback: fallback,
            ),
      ),
      final AcpTimelineProcessRow process => AcpTimelineProcessGroupView(
        row: process,
        location: location,
        timing: timing,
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

  Widget _references(List<SessionReference> references) => Consumer(
    builder: (context, ref, _) {
      final provider = acpComposerViewModelProvider(threadId);
      final input = ref.watch(provider);
      final writable =
          ref.watch(acpChildReadOnlyViewModelProvider(threadId)) == false;
      return SessionReferenceRail(
        references: references,
        projectNames: sessionReferenceProjectNames(context, ref),
        onOpen: (source) => ref
            .read(anyworkClientProvider)
            .directoryCommands
            .selectThread(source.threadId),
        onReference:
            writable && !input.submitting && input.sessionReferences.length < 16
            ? (source) {
                final current = ref.read(provider).sessionReferences;
                if (source.threadId == threadId ||
                    current.length >= 16 ||
                    current.any((r) => r.threadId == source.threadId)) {
                  return;
                }
                ref.read(provider.notifier).updateSessionReferences([
                  ...current,
                  source,
                ]);
              }
            : null,
      );
    },
  );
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
        lightboxDecodeLimit: acpImageLightboxDecodeLimit,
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

import 'dart:async';

import 'package:anywork_client/models.dart';
import 'package:flutter_riverpod/flutter_riverpod.dart';
import 'package:material_ui/material_ui.dart';

import '../../../../presentation/providers/client_provider.dart';
import '../../../../shared/studio_driver_keys.dart';
import '../../../../shared/widgets/attachment_lightbox.dart';
import '../../timeline/connectors/file_reading_panel.dart';
import '../../timeline/connectors/timeline_file_download.dart';
import '../../timeline/connectors/timeline_media_connector.dart';
import '../../timeline/state/timeline_file_presentation.dart';
import '../../timeline/widgets/timeline_attachments_view.dart';
import '../state/acp_view_state.dart';
import '../view_models/acp_content_view_model.dart';

class AcpFileDisplayConnector extends ConsumerStatefulWidget {
  const AcpFileDisplayConnector({
    super.key,
    required this.threadId,
    required this.item,
    required this.displayId,
    required this.fallback,
  });

  final String threadId;
  final AcpTimelineToolCallItem item;
  final String displayId;
  final Widget fallback;

  @override
  ConsumerState<AcpFileDisplayConnector> createState() =>
      _AcpFileDisplayConnectorState();
}

class _AcpFileDisplayConnectorState
    extends ConsumerState<AcpFileDisplayConnector> {
  final TimelineFileActionCoordinator _actions =
      TimelineFileActionCoordinator();

  @override
  void didUpdateWidget(covariant AcpFileDisplayConnector oldWidget) {
    super.didUpdateWidget(oldWidget);
    if (oldWidget.threadId != widget.threadId ||
        oldWidget.displayId != widget.displayId) {
      _actions.clear();
    }
  }

  Future<void> _operate(
    TimelineFileEntry file,
    TimelineFileAction action,
    bool Function() isActive, [
    WorkspaceLinks? links,
  ]) => _actions.run(
    file: file,
    action: action,
    readAttachment: (id) => ref
        .read(anyworkClientProvider)
        .readAttachmentBytes(widget.threadId, id),
    isActive: isActive,
    context: mounted ? context : null,
    links: links,
    notifyChanged: () {
      if (mounted) setState(() {});
    },
  );

  @override
  Widget build(BuildContext context) {
    final asyncReceipt = ref.watch(
      acpFileDisplayProvider(widget.threadId, widget.displayId),
    );
    return asyncReceipt.when(
      loading: () => widget.fallback,
      error: (_, _) => widget.fallback,
      data: (presentation) {
        if (presentation == null || presentation.files.isEmpty) {
          return widget.fallback;
        }
        final attachments = <ThreadAttachmentView>[
          for (final file in presentation.files) ?file.attachment,
        ];
        final displayItemId = 'acp-display:${widget.displayId}';
        bool current() => mounted;
        final fileScope = FileReadingScope.maybeOf(context);
        final workspace = TimelineFileDownloadScope.maybeOf(context)?.links;
        return TimelineAttachmentsView(
          attachments: attachments,
          files: presentation.files,
          caption: presentation.caption,
          itemId: displayItemId,
          isActive: current,
          busyIds: _actions.busyIds,
          errors: _actions.errors,
          savedPaths: Map.unmodifiable(_actions.savedPaths),
          networkImageBuilder: (file) => TimelineRemoteImageConnector(
            url: file.networkImageUrl!,
            filename: file.filename,
            isActive: current,
          ),
          imageBuilder: (_) => const SizedBox.shrink(),
          onOpen: fileScope == null
              ? null
              : (file) {
                  final attachment = file.attachment;
                  if (attachment == null || !current()) return;
                  fileScope.onOpen(
                    FileReadingRequest(
                      identity: (
                        widget.threadId,
                        widget.item.id,
                        attachment.id,
                      ),
                      filename: file.filename,
                      readBytes: () => ref
                          .read(anyworkClientProvider)
                          .readAttachmentBytes(widget.threadId, attachment.id),
                      isActive: current,
                    ),
                  );
                },
          onOpenExternal: (file) => _operate(
            file,
            TimelineFileAction.openExternal,
            current,
            workspace,
          ),
          onSave: (file) => _operate(file, TimelineFileAction.save, current),
          onReveal: (file) =>
              _operate(file, TimelineFileAction.reveal, current, workspace),
          onOpenSaved: (file) =>
              _operate(file, TimelineFileAction.openSaved, current),
          onRevealSaved: (file) =>
              _operate(file, TimelineFileAction.revealSaved, current),
          onCopyFile: (file) =>
              _operate(file, TimelineFileAction.copyFile, current, workspace),
          onCopyPath: (file) => unawaited(
            copyTimelineFileSourcePath(context, file, isActive: current),
          ),
          attachmentImageBuilder: (file) {
            final attachment = file.attachment!;
            final id = attachment.id;
            final entryId = StudioDriverKeys.toolImageEntryId(
              widget.item.id,
              id,
            );
            final width = attachment.width;
            final height = attachment.height;
            final placeholderSize =
                width != null && height != null && width > 0 && height > 0
                ? Size(width.toDouble(), height.toDouble())
                : null;
            final preview = acpSubmittedAttachmentPreviewProvider(
              widget.threadId,
              id,
            );
            return AttachmentImage(
              filename: file.filename,
              isActive: current,
              thumbnailKey: StudioDriverKeys.viewImageThumbnail(entryId),
              dialogKey: StudioDriverKeys.viewImageDialog(entryId),
              retryKey: StudioDriverKeys.timelineImageRetry(entryId),
              placeholderSize: placeholderSize,
              actionsBuilder: (context) => buildTimelineAttachmentImageActions(
                context: context,
                file: file,
                savedPath: () => _actions.savedPaths[id],
                onOpenExternal: () =>
                    _operate(file, TimelineFileAction.openExternal, current),
                onReveal: () =>
                    _operate(file, TimelineFileAction.reveal, current),
                onOpenSaved: () =>
                    _operate(file, TimelineFileAction.openSaved, current),
                onRevealSaved: () =>
                    _operate(file, TimelineFileAction.revealSaved, current),
                onSave: () => _operate(file, TimelineFileAction.save, current),
              ),
              onRetry: () {
                if (!current()) return;
                ref.invalidate(preview);
              },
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
        );
      },
    );
  }
}

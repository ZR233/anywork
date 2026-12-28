import 'dart:async';
import 'dart:convert';

import 'package:anywork_client/desktop_files.dart';
import 'package:anywork_client/models.dart';
import 'package:flutter/services.dart';
import 'package:material_ui/material_ui.dart';
import 'package:path/path.dart' as p;

import '../../../../l10n/studio_l10n.dart';
import '../../../../platform/local_file_dialogs.dart';
import '../../../../shared/studio_driver_keys.dart';
import '../../../../shared/widgets/attachment_display.dart';
import '../../../../shared/widgets/attachment_lightbox.dart';
import '../state/chat_item_presentation.dart';
import '../state/chat_payload_reading.dart';
import '../widgets/timeline_resource_range_view.dart';
import '../state/timeline_display_unit.dart';
import '../state/timeline_file_presentation.dart';
import '../state/timeline_image_resources.dart';
import '../tools/tool_item_registry.dart';
import '../widgets/content_layout_witness.dart';
import '../widgets/timeline_attachments_view.dart';
import '../widgets/timeline_image_view.dart';
import 'file_reading_panel.dart';
import 'timeline_file_download.dart';
import '../widgets/timeline_resource_reader.dart';
import 'timeline_location_connector.dart';

/// Mounted media borrows a lease-owned attempt. The item reference ledger, not
/// widget mount/unmount, determines when shared bytes are released.
class TimelineImageConnector extends StatefulWidget {
  const TimelineImageConnector({
    super.key,
    required this.itemId,
    required this.attachment,
    required this.isTool,
    required this.resources,
    required this.readBytes,
    required this.isActive,
    this.content,
    this.onErrorWidget,
  });

  final String itemId;
  final ThreadAttachmentView attachment;
  final bool isTool;
  final TimelineImageResources resources;
  final Future<Uint8List> Function() readBytes;
  final bool Function() isActive;
  final AttachmentImageContent? content;
  final Widget Function(BuildContext context, Object error, VoidCallback retry)?
  onErrorWidget;

  @override
  State<TimelineImageConnector> createState() => _TimelineImageConnectorState();
}

class _TimelineImageConnectorState extends State<TimelineImageConnector> {
  late TimelineImageResource _resource;
  late Future<Uint8List> _read;

  ThreadAttachmentView get _attachment => widget.attachment;
  bool get _isTool => widget.isTool;

  @override
  void initState() {
    super.initState();
    _bindResource();
  }

  void _bindResource() {
    _resource = widget.resources.borrow(_attachment.id);
    _resource.addListener(_attemptChanged);
    _read = _startThumbnail();
  }

  @override
  void didUpdateWidget(covariant TimelineImageConnector oldWidget) {
    super.didUpdateWidget(oldWidget);
    final oldAttachment = oldWidget.attachment;
    if (!identical(widget.resources, oldWidget.resources) ||
        _attachment.id != oldAttachment.id) {
      _resource.removeListener(_attemptChanged);
      _bindResource();
    }
  }

  @override
  void dispose() {
    _resource.removeListener(_attemptChanged);
    super.dispose();
  }

  void _attemptChanged() {
    if (!mounted) return;
    setState(() {
      _read = _startThumbnail();
    });
  }

  Future<Uint8List> _startThumbnail() {
    final read = _thumbnail();
    // Retry may fail before the next frame installs FutureBuilder's listener.
    // Observe immediately without changing the future/error presented by UI.
    read.then<void>((_) {}, onError: (Object _, StackTrace _) {});
    return read;
  }

  Future<Uint8List> _thumbnail() async {
    final isActive = widget.isActive;
    final resource = _resource;
    if (!isActive()) {
      throw StateError('The image display generation retired');
    }
    final attempt = resource.load(widget.readBytes);
    final bytes = await attempt;
    if (!isActive() || !resource.owns(attempt)) {
      throw StateError('The image read no longer belongs to this display');
    }
    return bytes;
  }

  void _retry() {
    if (!widget.isActive()) return;
    _resource.retry(widget.readBytes);
  }

  @override
  Widget build(BuildContext context) {
    return FutureBuilder<Uint8List>(
      future: _read,
      builder: (context, snapshot) {
        if (widget.content case final content?) {
          if (snapshot.hasError && widget.onErrorWidget != null) {
            return widget.onErrorWidget!(context, snapshot.error!, _retry);
          }
          final bytes = snapshot.connectionState == ConnectionState.done
              ? snapshot.data
              : null;
          return content(
            bytes == null ? null : MemoryImage(bytes),
            snapshot.hasError,
          );
        }
        return TimelineImageView(
          itemId: widget.itemId,
          attachment: _attachment,
          isTool: _isTool,
          active: widget.isActive(),
          imageIdentity: (widget.resources.threadId, _attachment.id),
          bytes: snapshot.data,
          error: snapshot.error,
          onRetry: _retry,
        );
      },
    );
  }
}

/// Media stays inside its single custom Message. The lease retains image-byte
/// resources, not another item collection; lazy rows declare only attachment ids.
class TimelineAttachmentsConnector extends StatefulWidget {
  const TimelineAttachmentsConnector({
    super.key,
    required this.item,
    required this.resources,
    required this.readAttachment,
    this.readLocation,
    required this.isActive,
  });
  final ChatItemPresentation item;
  final TimelineImageResources resources;
  final Future<Uint8List> Function(String attachmentId)? readAttachment;
  final Future<AttachmentLocationView?> Function(String attachmentId)?
  readLocation;
  final bool Function() isActive;
  @override
  State<TimelineAttachmentsConnector> createState() =>
      _TimelineAttachmentsConnectorState();
}

enum TimelineFileAction {
  save,
  reveal,
  openExternal,
  openSaved,
  revealSaved,
  copyFile,
}

({String path, String feedback})? _resolveSourcePathFeedback(
  BuildContext context,
  TimelineFileEntry file,
) {
  final l10n = context.l10n;
  if (file.origin == TimelineFileOrigin.local && file.localPath != null) {
    return (path: file.localPath!, feedback: l10n.timelineFilePathCopied);
  }
  final deferredPath = file.deferredPath;
  if (file.origin == TimelineFileOrigin.remote &&
      file.deferredSize != null &&
      deferredPath != null) {
    return (path: deferredPath, feedback: l10n.timelineFileRemotePathCopied);
  }
  if (file.origin == TimelineFileOrigin.remote && file.remoteDocument != null) {
    return (
      path: file.remoteDocument!,
      feedback: l10n.timelineFileRelativePathCopied,
    );
  }
  return null;
}

/// Copies only the verified source path text to the clipboard without mounting,
/// downloading, or substituting a saved/cache path.
Future<void> copyTimelineFileSourcePath(
  BuildContext context,
  TimelineFileEntry file, {
  required bool Function() isActive,
}) async {
  if (!isActive() || !context.mounted) return;
  final resolved = _resolveSourcePathFeedback(context, file);
  if (resolved == null) return;
  try {
    await Clipboard.setData(ClipboardData(text: resolved.path));
    if (!isActive() || !context.mounted) return;
    ScaffoldMessenger.maybeOf(context)
        ?.showSnackBar(SnackBar(content: Text(resolved.feedback)));
  } catch (error) {
    if (!isActive() || !context.mounted) return;
    ScaffoldMessenger.maybeOf(context)?.showSnackBar(
      SnackBar(
        content: Text('${context.l10n.timelineFileCopyPathFailed}\n$error'),
      ),
    );
  }
}

class TimelineFileActionCoordinator {
  final Set<String> busyIds = {};
  final Map<String, String> errors = {};
  final Map<String, String> savedPaths = {};
  int _generation = 0;

  void clear() {
    ++_generation;
    busyIds.clear();
    errors.clear();
    savedPaths.clear();
  }

  Future<void> run({
    required TimelineFileEntry file,
    required TimelineFileAction action,
    required Future<Uint8List> Function(String attachmentId)? readAttachment,
    required bool Function() isActive,
    required VoidCallback notifyChanged,
    BuildContext? context,
    WorkspaceLinks? links,
  }) async {
    final id = file.attachment?.id;
    if (id == null || busyIds.contains(id) || !isActive()) return;
    final generation = _generation;
    bool current() => generation == _generation && isActive();
    busyIds.add(id);
    errors.remove(id);
    notifyChanged();
    try {
      switch (action) {
        case TimelineFileAction.reveal:
          if (file.origin == TimelineFileOrigin.local &&
              file.localPath != null) {
            await revealLocalFile(file.localPath!, isActive: current);
          } else if (file.origin == TimelineFileOrigin.remote &&
              file.remoteDocument != null &&
              file.isMarkdown &&
              links != null &&
              context != null &&
              context.mounted) {
            await links.external(
              context,
              DesktopAction.reveal,
              path: file.remoteDocument!,
            );
          } else {
            throw StateError('文件没有有效的本地来源');
          }
        case TimelineFileAction.openExternal:
          if (file.origin == TimelineFileOrigin.local &&
              file.localPath != null) {
            await openLocalFile(file.localPath!, isActive: current);
          } else if (file.origin == TimelineFileOrigin.remote &&
              file.remoteDocument != null &&
              file.isMarkdown &&
              links != null &&
              context != null &&
              context.mounted) {
            await links.external(
              context,
              DesktopAction.open,
              path: file.remoteDocument!,
            );
          } else {
            throw StateError('文件没有有效的本地来源');
          }
        case TimelineFileAction.openSaved:
          final path = savedPaths[id];
          if (path == null) throw StateError('尚无已保存副本');
          await openLocalFile(path, isActive: current);
        case TimelineFileAction.revealSaved:
          final path = savedPaths[id];
          if (path == null) throw StateError('尚无已保存副本');
          await revealLocalFile(path, isActive: current);
        case TimelineFileAction.copyFile:
          String? localPath;
          if (file.origin == TimelineFileOrigin.local &&
              file.localPath != null) {
            localPath = file.localPath;
          } else if (file.origin == TimelineFileOrigin.remote &&
              file.remoteDocument != null &&
              file.isMarkdown &&
              links != null) {
            localPath = await links.fetchCopyFilePath(
              path: file.remoteDocument!,
            );
          }
          if (!current()) return;
          if (localPath == null) throw StateError('文件没有可复制的来源');
          final copied = await copyLocalFileToClipboard(
            localPath,
            isActive: current,
          );
          if (copied && context != null && context.mounted && current()) {
            ScaffoldMessenger.maybeOf(context)?.showSnackBar(
              SnackBar(content: Text(context.l10n.timelineFileCopied)),
            );
          }
        case TimelineFileAction.save:
          final read = readAttachment;
          if (read == null) throw StateError('附件读取尚未就绪');
          final saved = await saveArchivedFile(
            filename: suggestedTimelineSaveFilename(file),
            readBytes: () => read(id),
            isActive: current,
          );
          if (saved != null && current()) {
            savedPaths[id] = saved;
          }
      }
    } catch (error) {
      if (current()) {
        errors[id] = error.toString();
        if (action == TimelineFileAction.copyFile &&
            context != null &&
            context.mounted) {
          ScaffoldMessenger.maybeOf(context)?.showSnackBar(
            SnackBar(
              content: Text('${context.l10n.timelineFileCopyFailed}\n$error'),
            ),
          );
        }
      }
    } finally {
      if (current()) {
        busyIds.remove(id);
        notifyChanged();
      }
    }
  }
}

class _TimelineAttachmentsConnectorState
    extends State<TimelineAttachmentsConnector> {
  final Object _imageOwner = Object();
  final TimelineFileActionCoordinator _actions =
      TimelineFileActionCoordinator();
  List<ThreadAttachmentView> _attachments = const [];
  Object? _error;
  TimelineFilesPresentation? _files;
  ({TimelineImageResources resources, String itemId, String? callId})?
  _itemBinding;
  late Object _source;
  int _generation = 0;
  TimelineResourceReader? _reader;
  TimelineExpansionIntent? _group;
  Object? _groupGeneration;

  static Object _mediaSource(ChatItemPresentation item) {
    try {
      if (timelineToolItemRegistry
          .resolveForChatItem(item)
          .usesFileReceiptMedia) {
        return <String, Object?>{
          'files': item.payload['files'],
          'caption': item.payload['caption'],
        };
      }
      return item.attachments;
    } on FormatException catch (error) {
      return error;
    }
  }

  static Object _attachmentValue(ThreadAttachmentView attachment) => (
    attachment.id,
    attachment.modality,
    attachment.mediaType,
    attachment.byteSize,
    attachment.filename,
    attachment.width,
    attachment.height,
    switch (attachment.storage) {
      LocationAttachmentStorage(:final domain, :final hasPreview) => (
        domain,
        hasPreview,
      ),
      SnapshotAttachmentStorage() => null,
    },
  );

  static bool _sameSource(Object previous, Object next) {
    if (previous == next) return true;
    return switch ((previous, next)) {
      (Map<String, Object?> left, Map<String, Object?> right) =>
        jsonEncode(left) == jsonEncode(right),
      (List<ThreadAttachmentView> left, List<ThreadAttachmentView> right) =>
        left.length == right.length &&
            left.indexed.every(
              (entry) =>
                  _attachmentValue(entry.$2) ==
                  _attachmentValue(right[entry.$1]),
            ),
      (FormatException left, FormatException right) =>
        left.message == right.message,
      _ => false,
    };
  }

  void _updateBinding() {
    final item = widget.item;
    final binding = (
      resources: widget.resources,
      itemId: item.id,
      callId: item.toolCallId,
    );
    final source = _mediaSource(item);
    final reader = TimelineResourceScope.of(context);
    final group = TimelineGroupBodyIntent.of(context);
    final groupGeneration = group?.bodyGeneration;
    final changed =
        _itemBinding != binding ||
        !identical(_reader?.identity, reader?.identity) ||
        _reader?.generation != reader?.generation ||
        !identical(_group, group) ||
        !identical(_groupGeneration, groupGeneration) ||
        !_sameSource(_source, source);
    final previousResources = _itemBinding?.resources;
    if (!identical(previousResources, binding.resources)) {
      previousResources?.dropItem(_imageOwner);
    }
    if (!identical(_group, group)) {
      _group?.removeListener(_groupChanged);
      group?.addListener(_groupChanged);
    }
    _itemBinding = binding;
    _source = source;
    _reader = reader;
    _group = group;
    _groupGeneration = groupGeneration;
    if (changed) _bind();
  }

  void _groupChanged() {
    // Group disclosure can change while an ancestor is building or disposing.
    scheduleMicrotask(() {
      if (mounted && !identical(_groupGeneration, _group?.bodyGeneration)) {
        setState(() {});
      }
    });
  }

  void _bind() {
    ++_generation;
    _actions.clear();
    _files = null;
    _error = null;
    try {
      switch (_source) {
        case Map<String, Object?> payload:
          final files = TimelineFilesPresentation.fromPayload(payload);
          _setAttachments([for (final file in files.files) ?file.attachment]);
          _files = files;
        case List<ThreadAttachmentView> attachments:
          _setAttachments(attachments);
        case FormatException error:
          _error = error;
      }
    } catch (error) {
      _error = error;
    }
  }

  void _setAttachments(List<ThreadAttachmentView> attachments) {
    widget.resources.retainItem(_imageOwner, attachments);
    _attachments = attachments;
  }

  Future<Uint8List> _readMedia(
    String id, {
    required bool Function() current,
  }) async {
    final ref =
        _files?.files
            .where((file) => file.attachment?.id == id)
            .firstOrNull
            ?.resource ??
        widget.item.attachmentResources[id];
    final reader = _reader;
    if (ref != null && reader != null) {
      final bytes = await readTimelineResourceBytes(
        reader,
        ref,
        isCurrent: current,
      );
      if (bytes == null) throw StateError('File display retired');
      return bytes;
    }
    final read = widget.readAttachment;
    if (read == null) throw StateError('Attachment reader unavailable');
    return read(id);
  }

  @override
  void dispose() {
    ++_generation;
    _group?.removeListener(_groupChanged);
    _itemBinding?.resources.dropItem(_imageOwner);
    super.dispose();
  }

  @override
  Widget build(BuildContext context) {
    _updateBinding();
    final generation = _generation;
    final reader = _reader;
    final group = _group;
    final groupGeneration = _groupGeneration;
    final isActive = widget.isActive;
    bool active() =>
        isActive() &&
        (reader?.isActive() ?? true) &&
        (group == null ||
            group.bodyActive &&
                identical(group.bodyGeneration, groupGeneration));
    bool current() => mounted && generation == _generation && active();

    if (_error != null) {
      return Column(
        crossAxisAlignment: CrossAxisAlignment.start,
        children: [
          Text('附件读取失败：$_error'),
          TextButton(
            onPressed: current()
                ? () {
                    if (current()) setState(_bind);
                  }
                : null,
            child: const Text('重试'),
          ),
        ],
      );
    }
    if (widget.item.type == 'text' && widget.item.authorId == 'user') {
      return _userAttachments(context, current, active);
    }
    final workspace = TimelineFileDownloadScope.maybeOf(context)?.links;
    final scope = FileReadingScope.maybeOf(context);
    final gallery = TimelineAttachmentsView(
      key: ValueKey(_generation),
      attachments: _attachments,
      files: _files?.files,
      caption: _files?.caption,
      itemId: switch (widget.item.toolCallId) {
        final id? when id.isNotEmpty => 'call:$id',
        _ => null,
      },
      isActive: current,
      busyIds: _actions.busyIds,
      errors: _actions.errors,
      savedPaths: Map.unmodifiable(_actions.savedPaths),
      locationBuilder: widget.readLocation == null
          ? null
          : (file) => TimelineLocationConnector(
              key: ValueKey((
                widget.resources,
                _generation,
                file.attachment!.id,
              )),
              attachment: file.attachment!,
              filename: file.filename,
              readLocation: () => widget.readLocation!(file.attachment!.id),
              isActive: current,
            ),
      networkImageBuilder: (file) => TimelineRemoteImageConnector(
        url: file.networkImageUrl!,
        filename: file.filename,
        isActive: current,
      ),
      onOpen: scope == null
          ? null
          : (file) async {
              final read = widget.readAttachment;
              final attachment = file.attachment;
              if (attachment == null ||
                  !current() ||
                  (read == null && (file.resource == null || reader == null))) {
                return;
              }
              // The panel borrows the original attachment authority, not the
              // widget mount (virtualization may remove this row while reading).
              final document = file.remoteDocument ?? file.localPath;
              final links = document == null || workspace == null
                  ? null
                  : await workspace.forSnapshot(
                      document,
                      remote: file.remoteDocument != null,
                    );
              if (!current()) return;
              scope.onOpen(
                FileReadingRequest(
                  identity: (
                    widget.resources.threadId,
                    widget.item.id,
                    attachment.id,
                  ),
                  filename: file.filename,
                  readBytes: () => read!(attachment.id),
                  links: links,
                  resource: file.resource,
                  resourceReader: reader,
                  isActive: active,
                ),
              );
            },
      onOpenExternal: (file) =>
          _operate(file, TimelineFileAction.openExternal, current, workspace),
      onSave: widget.readAttachment == null
          ? null
          : (file) => _operate(file, TimelineFileAction.save, current),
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
      attachmentImageBuilder:
          (_files == null || (widget.readAttachment == null && reader == null))
          ? null
          : (file) => buildTimelineAttachmentImage(
              file: file,
              itemId: widget.item.id,
              isTool: widget.item.type == 'tool',
              resources: widget.resources,
              readAttachment: (id) => _readMedia(id, current: current),
              isActive: current,
              savedPath: () => _actions.savedPaths[file.attachment!.id],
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
      imageBuilder: (attachment) {
        final read = widget.readAttachment;
        if (read == null && reader == null) return const Text('图片读取尚未就绪');
        return TimelineImageConnector(
          key: ValueKey((widget.resources, attachment.id)),
          itemId: widget.item.id,
          attachment: attachment,
          isTool: widget.item.type == 'tool',
          resources: widget.resources,
          readBytes: () => _readMedia(attachment.id, current: current),
          isActive: current,
        );
      },
    );
    final payload = _source;
    if (payload is! Map<String, Object?>) return gallery;
    final details = chatFileDisplayResources(payload)
        .where((leaf) => !leaf.path.endsWith('/resource'));
    if (details.isEmpty) return gallery;
    return Column(
      crossAxisAlignment: CrossAxisAlignment.stretch,
      children: [
        gallery,
        for (final leaf in details)
          TimelineResourceRangeView(
            key: ValueKey((widget.item.id, leaf.path)),
            itemId: widget.item.id,
            field: leaf.path,
            label: leaf.path == '/caption'
                ? context.l10n.timelineToolDetailDescription
                : leaf.path,
            resource: leaf.resource,
          ),
      ],
    );
  }

  Widget _userAttachments(
    BuildContext context,
    bool Function() current,
    bool Function() active,
  ) {
    final images = <AttachmentImage>[];
    final files = <Widget>[];
    final read = widget.readAttachment;
    final readLocation = widget.readLocation;
    final scope = FileReadingScope.maybeOf(context);

    for (final attachment in _attachments) {
      final file = TimelineFileEntry.archived(attachment);
      final id = attachment.id;
      final location = attachment.storage;
      final image = attachment.modality == AttachmentModalityView.image;
      final save = read != null && location is SnapshotAttachmentStorage
          ? IconButton(
              tooltip: context.l10n.timelineFileDownload,
              visualDensity: VisualDensity.compact,
              icon: const Icon(Icons.download_outlined, size: 18),
              onPressed: current() && !_actions.busyIds.contains(id)
                  ? () => _operate(file, TimelineFileAction.save, current)
                  : null,
            )
          : null;
      Widget locationWidget({bool actionOnly = false}) =>
          TimelineLocationConnector(
            key: ValueKey((widget.resources, _generation, id)),
            attachment: attachment,
            filename: file.filename,
            readLocation: () => readLocation!(id),
            isActive: current,
            compact: !actionOnly,
            actionOnly: actionOnly,
          );

      if (image &&
          (location is SnapshotAttachmentStorage ||
              location is LocationAttachmentStorage && location.hasPreview)) {
        images.add(
          AttachmentImage(
            filename: file.filename,
            isActive: current,
            thumbnailKey: StudioDriverKeys.viewImageThumbnail(id),
            dialogKey: StudioDriverKeys.timelineImageDialog(id),
            retryKey: StudioDriverKeys.timelineImageRetry(id),
            placeholderSize: _imageSize(attachment),
            actions: [
              ?save,
              if (readLocation != null && location is LocationAttachmentStorage)
                locationWidget(actionOnly: true),
            ],
            onRetry: read == null
                ? null
                : () {
                    if (!current()) return;
                    widget.resources.borrow(id).retry(() => read(id));
                  },
            resolve: (content) => read == null
                ? content(null, true)
                : TimelineImageConnector(
                    key: ValueKey((widget.resources, id)),
                    itemId: widget.item.id,
                    attachment: attachment,
                    isTool: false,
                    resources: widget.resources,
                    readBytes: () => read(id),
                    isActive: current,
                    content: content,
                  ),
          ),
        );
        continue;
      }

      if (location is LocationAttachmentStorage && readLocation != null) {
        files.add(locationWidget());
        continue;
      }
      files.add(
        AttachmentFilePill(
          key: ValueKey(id),
          filename: file.filename,
          byteSize: attachment.byteSize,
          icon: image ? Icons.image_outlined : null,
          status:
              _actions.errors[id] ??
              (location is LocationAttachmentStorage
                  ? context.l10n.attachmentLocationUnavailable
                  : null),
          action: save,
          onTap:
              file.isMarkdown &&
                  scope != null &&
                  read != null &&
                  location is SnapshotAttachmentStorage
              ? () {
                  if (!current()) return;
                  scope.onOpen(
                    FileReadingRequest(
                      identity: (widget.resources.threadId, widget.item.id, id),
                      filename: file.filename,
                      readBytes: () => read(id),
                      isActive: active,
                    ),
                  );
                }
              : null,
        ),
      );
    }
    return MessageAttachments(
      key: ValueKey(_generation),
      images: images,
      files: files,
      closeKey: StudioDriverKeys.timelineImageClose,
    );
  }

  static Size? _imageSize(ThreadAttachmentView attachment) {
    final width = attachment.width;
    final height = attachment.height;
    if (width == null || height == null || width <= 0 || height <= 0) {
      return null;
    }
    return Size(width.toDouble(), height.toDouble());
  }

  Future<void> _operate(
    TimelineFileEntry file,
    TimelineFileAction action,
    bool Function() current, [
    WorkspaceLinks? links,
  ]) => _actions.run(
    file: file,
    action: action,
    readAttachment: widget.readAttachment,
    isActive: current,
    context: mounted ? context : null,
    links: links,
    notifyChanged: () {
      if (mounted) setState(() {});
    },
  );
}

String suggestedTimelineSaveFilename(TimelineFileEntry file) {
  final filename = file.filename;
  final attachment = file.attachment;
  if (attachment == null ||
      attachment.storage is! SnapshotAttachmentStorage ||
      attachment.modality != AttachmentModalityView.image ||
      !const {
        '.bmp',
        '.ico',
        '.tif',
        '.tiff',
      }.contains(p.extension(filename).toLowerCase())) {
    return filename;
  }
  return switch (attachment.mediaType.toLowerCase()) {
    'image/png' => '${p.withoutExtension(filename)}.png',
    'image/jpeg' => '${p.withoutExtension(filename)}.jpg',
    _ => filename,
  };
}

List<Widget> buildTimelineAttachmentImageActions({
  required BuildContext context,
  required TimelineFileEntry file,
  String? Function()? savedPath,
  VoidCallback? onOpenExternal,
  VoidCallback? onReveal,
  VoidCallback? onOpenSaved,
  VoidCallback? onRevealSaved,
  VoidCallback? onSave,
}) {
  final isLocal =
      file.origin == TimelineFileOrigin.local && file.localPath != null;
  final saved = savedPath?.call();
  final effectiveOpen = isLocal
      ? onOpenExternal
      : (saved != null ? onOpenSaved : null);
  final effectiveReveal = isLocal
      ? onReveal
      : (saved != null ? onRevealSaved : null);
  final hasLocal = isLocal || saved != null;
  final l10n = context.l10n;
  return [
    if (effectiveOpen != null)
      IconButton(
        tooltip: isLocal
            ? l10n.timelineFileOpenExternal
            : l10n.timelineFileOpenSavedCopy,
        visualDensity: VisualDensity.compact,
        icon: const Icon(Icons.open_in_new_rounded, size: 18),
        onPressed: effectiveOpen,
      ),
    if (effectiveReveal != null)
      IconButton(
        tooltip: isLocal
            ? l10n.timelineFileOpenFolder
            : l10n.timelineFileRevealSavedCopy,
        visualDensity: VisualDensity.compact,
        icon: const Icon(Icons.folder_open_outlined, size: 18),
        onPressed: effectiveReveal,
      ),
    if (onSave != null)
      IconButton(
        tooltip: hasLocal ? l10n.timelineFileSaveAs : l10n.timelineFileDownload,
        visualDensity: VisualDensity.compact,
        icon: const Icon(Icons.download_outlined, size: 18),
        onPressed: onSave,
      ),
  ];
}

AttachmentImage buildTimelineAttachmentImage({
  required TimelineFileEntry file,
  required String itemId,
  required bool isTool,
  required TimelineImageResources resources,
  required Future<Uint8List> Function(String attachmentId) readAttachment,
  required bool Function() isActive,
  String? Function()? savedPath,
  VoidCallback? onOpenExternal,
  VoidCallback? onReveal,
  VoidCallback? onOpenSaved,
  VoidCallback? onRevealSaved,
  VoidCallback? onSave,
}) {
  final attachment = file.attachment!;
  final id = attachment.id;
  final entryId = StudioDriverKeys.toolImageEntryId(itemId, id);
  final displayId = isTool ? entryId : id;
  final width = attachment.width;
  final height = attachment.height;
  final placeholderSize =
      width != null && height != null && width > 0 && height > 0
      ? Size(width.toDouble(), height.toDouble())
      : null;

  return AttachmentImage(
    filename: file.filename,
    isActive: isActive,
    thumbnailKey: StudioDriverKeys.viewImageThumbnail(displayId),
    dialogKey: isTool
        ? StudioDriverKeys.viewImageDialog(entryId)
        : StudioDriverKeys.timelineImageDialog(id),
    retryKey: StudioDriverKeys.timelineImageRetry(displayId),
    placeholderSize: placeholderSize,
    actionsBuilder: (context) => buildTimelineAttachmentImageActions(
      context: context,
      file: file,
      savedPath: savedPath,
      onOpenExternal: onOpenExternal,
      onReveal: onReveal,
      onOpenSaved: onOpenSaved,
      onRevealSaved: onRevealSaved,
      onSave: onSave,
    ),
    onRetry: () {
      if (!isActive()) return;
      resources.borrow(id).retry(() => readAttachment(id));
    },
    resolve: (content) => TimelineImageConnector(
      key: ValueKey((resources, id)),
      itemId: itemId,
      attachment: attachment,
      isTool: isTool,
      resources: resources,
      readBytes: () => readAttachment(id),
      isActive: isActive,
      content: content,
      onErrorWidget: (context, error, retry) => TextButton.icon(
        key: StudioDriverKeys.timelineImageRetry(displayId),
        onPressed: isActive() ? retry : null,
        icon: const Icon(Icons.refresh),
        label: Text('图片读取失败：$error，重试', softWrap: true),
      ),
    ),
  );
}

class TimelineRemoteImageConnector extends StatelessWidget {
  const TimelineRemoteImageConnector({
    super.key,
    required this.url,
    this.filename,
    this.isActive,
  });
  final String url;
  final String? filename;
  final bool Function()? isActive;

  @override
  Widget build(BuildContext context) {
    final uri = Uri.tryParse(url);
    final allowed =
        url.length <= 8192 &&
        !url.codeUnits.any((unit) => unit < 0x20 || unit == 0x7f) &&
        uri != null &&
        uri.scheme == 'https' &&
        uri.host.isNotEmpty &&
        uri.userInfo.isEmpty;
    final l10n = context.l10n;
    final name = filename;
    if (!allowed) {
      return _imageStatus(
        context,
        l10n.timelineRemoteImageRejected,
        icon: Icons.broken_image_outlined,
      );
    }
    final provider = NetworkImage(url);
    Widget failure(BuildContext context, Object error, StackTrace? stack) =>
        _imageStatus(
          context,
          l10n.timelineImageLoadFailed,
          icon: Icons.broken_image_outlined,
        );

    return ConstrainedBox(
      constraints: BoxConstraints(maxHeight: name == null ? 240 : 120),
      child: Image(
        image: provider,
        fit: BoxFit.contain,
        semanticLabel: name,
        frameBuilder: (context, child, frame, _) {
          if (frame == null) {
            return _imageStatus(context, l10n.timelineRemoteImageLoading);
          }
          if (name == null) return child;
          return InkWell(
            onTap: (isActive?.call() ?? true)
                ? () {
                    if (!(isActive?.call() ?? true)) return;
                    unawaited(
                      showTimelineImagePreview(
                        context: context,
                        filename: name,
                        image: Image(
                          image: provider,
                          fit: BoxFit.contain,
                          errorBuilder: failure,
                        ),
                      ),
                    );
                  }
                : null,
            child: child,
          );
        },
        errorBuilder: failure,
      ),
    );
  }

  Widget _imageStatus(BuildContext context, String label, {IconData? icon}) =>
      MetaData(
        metaData: ContentLayoutWitness.nonContent,
        child: SelectionContainer.disabled(
          child: Center(
            child: Column(
              mainAxisSize: MainAxisSize.min,
              children: [
                if (icon == null)
                  const SizedBox.square(
                    dimension: 20,
                    child: CircularProgressIndicator(strokeWidth: 2),
                  )
                else
                  Icon(icon, color: Theme.of(context).colorScheme.error),
                const SizedBox(height: 4),
                Text(
                  label,
                  textAlign: TextAlign.center,
                  style: Theme.of(context).textTheme.labelSmall?.copyWith(
                    color: Theme.of(context).colorScheme.onSurfaceVariant,
                  ),
                ),
              ],
            ),
          ),
        ),
      );
}

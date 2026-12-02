import 'dart:async';
import 'dart:convert';
import 'dart:typed_data';

import 'package:anywork_client/models.dart';
import 'package:flutter/foundation.dart' show listEquals;
import 'package:material_ui/material_ui.dart';

import '../../../../l10n/studio_l10n.dart';
import '../../../../platform/local_file_dialogs.dart';
import '../state/chat_item_presentation.dart';
import '../state/timeline_display_unit.dart';
import '../state/timeline_file_presentation.dart';
import '../state/timeline_image_resources.dart';
import '../tools/tool_item_registry.dart';
import '../widgets/content_layout_witness.dart';
import '../widgets/timeline_attachments_view.dart';
import '../widgets/timeline_image_view.dart';
import 'file_reading_panel.dart';
import 'timeline_feed_body_connector.dart';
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
  });

  final String itemId;
  final ThreadAttachmentView attachment;
  final bool isTool;
  final TimelineImageResources resources;
  final Future<Uint8List> Function() readBytes;
  final bool Function() isActive;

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

class _TimelineAttachmentsConnectorState
    extends State<TimelineAttachmentsConnector> {
  final Object _imageOwner = Object();
  List<ThreadAttachmentView> _attachments = const [];
  Object? _error;
  TimelineFilesPresentation? _files;
  bool _loading = false;
  final Set<String> _busyIds = {};
  final Map<String, String> _operationErrors = {};
  ({TimelineImageResources resources, String itemId, String? callId})?
  _itemBinding;
  late Object _source;
  int _generation = 0;
  TimelineFeedBodyReader? _reader;
  TimelineExpansionIntent? _group;
  Object? _groupGeneration;
  bool _deferredStarted = false;

  static Object _mediaSource(ChatItemPresentation item) {
    try {
      if (timelineToolItemRegistry
          .resolveForChatItem(item)
          .usesFileArtifactsMedia) {
        final body = item.body('tool.output-artifacts');
        return body?.inlineText ??
            body?.inline ??
            body?.feedReference ??
            const FormatException('缺少文件展示回执');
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
      LocationAttachmentStorage(:final domain) => domain,
      SnapshotAttachmentStorage() => null,
    },
  );

  static bool _sameSource(Object previous, Object next) {
    if (previous == next) return true;
    return switch ((previous, next)) {
      (Uint8List left, Uint8List right) => listEquals(left, right),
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
    final reader = TimelineFeedContent.of(context)?.bodyReader;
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
    _busyIds.clear();
    _operationErrors.clear();
    _files = null;
    _error = null;
    _loading = _source is BodyRef;
    _deferredStarted = false;
    try {
      switch (_source) {
        case String text:
          _acceptFiles(text);
        case Uint8List bytes:
          _acceptFiles(utf8.decode(bytes));
        case List<ThreadAttachmentView> attachments:
          _setAttachments(attachments);
        case FormatException error:
          _error = error;
      }
    } catch (error) {
      _error = error;
    }
  }

  void _scheduleDeferred(bool Function() current) {
    final reference = _source;
    final reader = _reader;
    if (reference is! BodyRef || reader == null || _deferredStarted) {
      return;
    }
    // Reconcile the item and inherited qualification in the same build before
    // dispatching a read. A retiring binding can no longer start or publish.
    scheduleMicrotask(() {
      if (_deferredStarted || !current()) return;
      _deferredStarted = true;
      unawaited(_loadFiles(reference, reader, current));
    });
  }

  void _acceptFiles(String artifacts) {
    final files = TimelineFilesPresentation.fromArtifacts(artifacts);
    _setAttachments([for (final file in files.files) ?file.attachment]);
    _files = files;
  }

  void _setAttachments(List<ThreadAttachmentView> attachments) {
    widget.resources.retainItem(_imageOwner, attachments);
    _attachments = attachments;
  }

  Future<void> _loadFiles(
    BodyRef reference,
    TimelineFeedBodyReader reader,
    bool Function() current,
  ) async {
    try {
      final bytes = BytesBuilder(copy: false);
      while (bytes.length < reference.byteLength) {
        final offset = bytes.length;
        final remaining = reference.byteLength - offset;
        final limit = remaining < 65536 ? remaining : 65536;
        final window = await reader.readBodyWindow(
          reference,
          offset: offset,
          maxBytes: limit,
        );
        if (!current()) return;
        final encoded = window.bytesBase64;
        final segment = encoded == null
            ? utf8.encode(window.text ?? '')
            : base64Decode(encoded);
        if (window.offset != offset ||
            segment.isEmpty ||
            segment.length > limit ||
            window.totalBytes != reference.byteLength) {
          throw const FormatException('文件展示回执读取不连续');
        }
        bytes.add(segment);
      }
      if (!current()) return;
      setState(() {
        _acceptFiles(utf8.decode(bytes.takeBytes()));
        _loading = false;
      });
    } catch (error) {
      if (!current()) return;
      setState(() {
        _loading = false;
        _error = error;
      });
    }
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

    if (_loading) {
      _scheduleDeferred(current);
      return const Center(child: CircularProgressIndicator());
    }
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
    return TimelineAttachmentsView(
      key: ValueKey(_generation),
      attachments: _attachments,
      files: _files?.files,
      caption: _files?.caption,
      itemId: switch (widget.item.toolCallId) {
        final id? when id.isNotEmpty => 'call:$id',
        _ => null,
      },
      isActive: current,
      busyIds: _busyIds,
      errors: _operationErrors,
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
      onOpen: FileReadingScope.maybeOf(context) == null
          ? null
          : (file) {
              final read = widget.readAttachment;
              final attachment = file.attachment;
              if (read == null || attachment == null || !current()) {
                return;
              }
              // The panel borrows the original attachment authority, not the
              // widget mount (virtualization may remove this row while reading).
              FileReadingScope.maybeOf(context)!.onOpen(
                FileReadingRequest(
                  identity: (
                    widget.resources.threadId,
                    widget.item.id,
                    attachment.id,
                  ),
                  filename: file.filename,
                  readBytes: () => read(attachment.id),
                  isActive: active,
                ),
              );
            },
      onSave: widget.readAttachment == null
          ? null
          : (file) => _operate(file, false, current),
      onReveal: (file) => _operate(file, true, current),
      imageBuilder: (attachment) {
        final read = widget.readAttachment;
        if (read == null) return const Text('图片读取尚未就绪');
        return TimelineImageConnector(
          key: ValueKey((widget.resources, attachment.id)),
          itemId: widget.item.id,
          attachment: attachment,
          isTool: widget.item.type == 'tool',
          resources: widget.resources,
          readBytes: () => read(attachment.id),
          isActive: current,
        );
      },
    );
  }

  Future<void> _operate(
    TimelineFileEntry file,
    bool reveal,
    bool Function() current,
  ) async {
    final id = file.attachment?.id;
    if (id == null || _busyIds.contains(id) || !current()) return;
    setState(() {
      _busyIds.add(id);
      _operationErrors.remove(id);
    });
    try {
      if (reveal) {
        if (file.origin != TimelineFileOrigin.local || file.localPath == null) {
          throw StateError('文件没有有效的本地来源');
        }
        await revealLocalFile(file.localPath!, isActive: current);
      } else {
        final read = widget.readAttachment!;
        await saveArchivedFile(
          filename: file.filename,
          readBytes: () => read(id),
          isActive: current,
        );
      }
    } catch (error) {
      if (current()) setState(() => _operationErrors[id] = error.toString());
    } finally {
      if (current()) setState(() => _busyIds.remove(id));
    }
  }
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

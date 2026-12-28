import 'dart:async';
import 'dart:convert';
import 'dart:typed_data';

import 'package:anywork_client/desktop_files.dart';
import 'package:material_ui/material_ui.dart';
import 'package:anywork_client/models.dart';
import 'package:flutter_riverpod/flutter_riverpod.dart';

import '../../../../l10n/studio_l10n.dart';
import '../../../../platform/external_url_launcher.dart';
import '../../../../platform/local_file_dialogs.dart';
import '../../../../shared/studio_markdown.dart';
import '../../workspace/conversation_workspace.dart';
import '../views/markdown_document_body.dart';
import 'timeline_media_connector.dart';
import '../widgets/timeline_image_view.dart';
import '../widgets/timeline_resource_reader.dart';
import '../widgets/timeline_resource_range_view.dart';

/// A user-selected read, local to the shell. It never enters business state.
final class FileReadingRequest {
  const FileReadingRequest({
    required this.identity,
    required this.filename,
    required this.readBytes,
    required this.isActive,
    this.links,
    this.resource,
    this.resourceReader,
  });
  final WorkspaceLinks? links;
  final Object identity;
  final String filename;
  final Future<Uint8List> Function() readBytes;
  final bool Function() isActive;
  final ResourceContentRef? resource;
  final TimelineResourceReader? resourceReader;
}

class FileReadingScope extends InheritedWidget {
  const FileReadingScope({
    super.key,
    required this.onOpen,
    required super.child,
  });

  /// The reading area and the sidebar are siblings. Both need the same
  /// navigation handler, but the sidebar owns its own display lifetime.
  factory FileReadingScope.workspace({
    required ConversationWorkspaceSidebar sidebar,
    required Widget child,
    bool Function() Function()? retain,
  }) {
    void open(FileReadingRequest request) {
      if (!request.isActive()) return;
      sidebar.openFile(
        ConversationWorkspaceFile(
          identity: request.identity,
          filename: request.filename,
          isCurrent: retain?.call() ?? request.isActive,
          builder: (isActive) => FileReadingScope(
            onOpen: open,
            child: FileReadingPanel(
              request: FileReadingRequest(
                identity: request.identity,
                filename: request.filename,
                readBytes: request.readBytes,
                isActive: isActive,
                links: request.links,
                resource: request.resource,
                resourceReader: request.resourceReader,
              ),
            ),
          ),
        ),
      );
    }

    return FileReadingScope(onOpen: open, child: child);
  }

  final ValueChanged<FileReadingRequest> onOpen;

  static FileReadingScope? maybeOf(BuildContext context) =>
      context.dependOnInheritedWidgetOfExactType<FileReadingScope>();

  @override
  bool updateShouldNotify(FileReadingScope oldWidget) =>
      onOpen != oldWidget.onOpen;
}

class _FileReadingExpiredException implements Exception {
  const _FileReadingExpiredException();
}

class _FileReadingClosedException implements Exception {
  const _FileReadingClosedException();
}

class FileReadingPanel extends ConsumerStatefulWidget {
  const FileReadingPanel({super.key, required this.request});

  final FileReadingRequest request;

  @override
  ConsumerState<FileReadingPanel> createState() => _FileReadingPanelState();
}

class _FileReadingPanelState extends ConsumerState<FileReadingPanel> {
  late Future<String> _text;
  int _attempt = 0;

  @override
  void initState() {
    super.initState();
    _start();
  }

  @override
  void didUpdateWidget(covariant FileReadingPanel oldWidget) {
    super.didUpdateWidget(oldWidget);
    if (widget.request.identity != oldWidget.request.identity) _start();
  }

  void _start() {
    final attempt = ++_attempt;
    final request = widget.request;
    if (request.resource != null && request.resourceReader != null) return;
    _text = () async {
      if (!request.isActive()) throw const _FileReadingExpiredException();
      final bytes = await request.readBytes();
      if (!mounted || attempt != _attempt || !request.isActive()) {
        throw const _FileReadingClosedException();
      }
      return utf8.decode(bytes);
    }();
    _text.then<void>((_) {}, onError: (Object _, StackTrace _) {});
  }

  @override
  void dispose() {
    ++_attempt;
    super.dispose();
  }

  String _formatError(BuildContext context, Object error) {
    final l10n = context.l10n;
    if (error is _FileReadingExpiredException) return l10n.fileReadingExpired;
    if (error is _FileReadingClosedException) return l10n.fileReadingClosed;
    return l10n.fileReadingFailed('$error');
  }

  @override
  Widget build(BuildContext context) {
    final request = widget.request;
    if (request.resource != null && request.resourceReader != null) {
      return FileDocumentView(
        identity: request.identity,
        body: TimelineResourceRangeView(
          key: ValueKey(request.identity),
          itemId: 'file:${request.identity}',
          field: 'content',
          label: request.filename,
          resource: request.resource,
          reader: request.resourceReader,
          isDisplayActive: request.isActive,
          disclosed: true,
          bodyBuilder: (text) => _markdown(context, text),
        ),
      );
    }
    return FutureBuilder<String>(
      key: ValueKey(request.identity),
      future: _text,
      builder: (context, snapshot) => FileDocumentView(
        identity: request.identity,
        body: snapshot.connectionState != ConnectionState.done
            ? const Center(child: CircularProgressIndicator())
            : snapshot.hasError
            ? Column(
                crossAxisAlignment: CrossAxisAlignment.start,
                children: [
                  Text(_formatError(context, snapshot.error!)),
                  const SizedBox(height: 8),
                  TextButton.icon(
                    onPressed: request.isActive()
                        ? () => setState(_start)
                        : null,
                    icon: const Icon(Icons.refresh),
                    label: Text(context.l10n.sidebarRetry),
                  ),
                ],
              )
            : _markdown(context, snapshot.requireData),
      ),
    );
  }

  Widget _markdown(BuildContext context, String text) {
    final links = widget.request.links;
    final markdown = StudioMarkdown(
      id: 'file:${widget.request.identity}',
      text: text,
      isSafeLink: (url) =>
          safeExternalWebUrl(url) != null || links?.accepts(url) == true,
      onLink: (raw) {
        if (links?.accepts(raw) == true) {
          unawaited(links!.open(context, raw));
          return;
        }
        openSafeExternalWebUrl(
          context,
          ref.read(externalUrlLauncherProvider),
          raw,
          isActive: () => mounted && widget.request.isActive(),
        );
      },
      imageBuilder: (_, url) =>
          links?.image(url) ?? TimelineRemoteImageConnector(url: url),
    );
    if (links == null || widget.request.resource != null) return markdown;
    return Column(
      crossAxisAlignment: CrossAxisAlignment.stretch,
      children: [
        Align(
          alignment: Alignment.centerRight,
          child: IconButton(
            tooltip: context.l10n.openExternalDocument,
            icon: const Icon(Icons.open_in_new),
            onPressed: () => links.external(
              context,
              DesktopAction.open,
              path: _documentFilename(links.base!.document),
            ),
          ),
        ),
        markdown,
      ],
    );
  }
}

/// Pure document reading surface shared across Plan and Markdown files.
class FileDocumentView extends StatefulWidget {
  const FileDocumentView({
    super.key,
    required this.identity,
    required this.body,
  });

  final Object identity;
  final Widget body;

  @override
  State<FileDocumentView> createState() => _FileDocumentViewState();
}

class _FileDocumentViewState extends State<FileDocumentView> {
  final _scroll = ScrollController();

  @override
  void didUpdateWidget(covariant FileDocumentView oldWidget) {
    super.didUpdateWidget(oldWidget);
    if (widget.identity != oldWidget.identity && _scroll.hasClients) {
      _scroll.jumpTo(0);
    }
  }

  @override
  void dispose() {
    _scroll.dispose();
    super.dispose();
  }

  @override
  Widget build(BuildContext context) {
    final body = MarkdownDocumentBody(child: widget.body);
    return Material(
      key: const ValueKey('file-reading-panel'),
      color: Theme.of(context).colorScheme.surfaceContainerLowest,
      child: SelectionArea(
        child: Scrollbar(
          controller: _scroll,
          child: SingleChildScrollView(
            key: const ValueKey('file-reading-scroll'),
            controller: _scroll,
            primary: false,
            child: body,
          ),
        ),
      ),
    );
  }
}

/// Decode once without collapsing link/.. before the target OS sees it.
String? workspaceLinkPath(String value) {
  if (value.isEmpty || value.length > 8192 || value.startsWith('//')) {
    return null;
  }
  // Strip URI suffixes before decoding so %3F and %23 remain filename data.
  final suffix = value.indexOf(RegExp(r'[?#]'));
  var path = suffix < 0 ? value : value.substring(0, suffix);
  if (path.startsWith('file:///')) {
    path = path.substring(7);
  } else if (RegExp(r'^[A-Za-z][A-Za-z0-9+.-]*:').hasMatch(path)) {
    return null;
  }
  if (path.isEmpty ||
      RegExp(r'%(2f|5c|00)', caseSensitive: false).hasMatch(path)) {
    return null;
  }
  try {
    // decodeComponent accepts ASCII only. Markdown can mix literal Unicode
    // with escaped UTF-8 and spaces in the same path segment.
    if (path.contains('%')) {
      path = path.replaceAllMapped(
        RegExp(r'[\x00-\x7f]+'),
        (run) => Uri.decodeComponent(run[0]!),
      );
    }
  } on FormatException {
    return null;
  } on ArgumentError {
    return null;
  }
  if (path.startsWith('//') ||
      path.contains('\\') ||
      path.contains(':') ||
      RegExp(r'[\x00-\x1F\x7F]').hasMatch(path)) {
    return null;
  }
  return path;
}

String _documentFilename(String document) {
  final parts = document.split(RegExp(r'[/\\]'));
  for (var i = parts.length - 1; i >= 0; i--) {
    if (parts[i].isNotEmpty) return parts[i];
  }
  return document;
}

class WorkspaceLinks {
  const WorkspaceLinks(this.files, this.threadId, this.active, {this.base});
  final DesktopFiles files;
  final String threadId;
  final bool Function() active;
  final DesktopSource? base;

  /// Keep the archived text readable even when its live workspace is gone.
  Future<WorkspaceLinks?> forSnapshot(
    String document, {
    required bool remote,
  }) async {
    if (!active()) return null;
    try {
      final status = await files.access(threadId, DesktopAction.status);
      if (!active() || status.remote != remote) return null;
      return WorkspaceLinks(
        files,
        threadId,
        active,
        base: (document: document, connection: status.connection),
      );
    } on Exception {
      return null;
    }
  }

  bool accepts(String raw) => workspaceLinkPath(raw) != null;
  Widget image(String raw) {
    final path = workspaceLinkPath(raw);
    if (path == null) return TimelineRemoteImageConnector(url: raw);
    return _WorkspaceImage(
      key: ValueKey((threadId, base, path)),
      links: this,
      path: path,
    );
  }

  Future<void> open(BuildContext context, String raw) async {
    final path = workspaceLinkPath(raw);
    if (path == null || !active()) return;
    if (RegExp(r'\.(md|markdown|txt)$', caseSensitive: false).hasMatch(path) &&
        FileReadingScope.maybeOf(context) != null) {
      try {
        final result = await files.access(
          threadId,
          DesktopAction.text,
          path: path,
          base: base,
        );
        if (!context.mounted || !active()) return;
        FileReadingScope.maybeOf(context)?.onOpen(
          FileReadingRequest(
            identity: Object(),
            filename: path.split('/').last,
            readBytes: () async => result.bytes,
            isActive: active,
            links: WorkspaceLinks(
              files,
              threadId,
              active,
              base: (document: result.source, connection: result.connection),
            ),
          ),
        );
      } catch (e) {
        if (context.mounted && active()) _failure(context, e);
      }
      return;
    }
    await external(context, DesktopAction.open, path: path);
  }

  /// Obtains a controlled local copy path via [DesktopAction.copy] without
  /// launching an external application.
  Future<String?> fetchCopyFilePath({
    String path = '',
    FileReceipt? receipt,
  }) async {
    if (!active()) return null;
    final file = await files.access(
      threadId,
      DesktopAction.copy,
      path: path,
      base: base,
      receipt: receipt,
    );
    if (!active()) return null;
    return file.path;
  }

  Future<void> external(
    BuildContext context,
    DesktopAction action, {
    String path = '',
    FileReceipt? receipt,
  }) async {
    bool current() => context.mounted && active();
    if (!current()) return;
    try {
      final file = await files.access(
        threadId,
        action,
        path: path,
        base: base,
        receipt: receipt,
      );
      if (!current()) return;
      final local = file.path;
      if (local == null) throw StateError('未返回可用本机文件路径');
      if (action == DesktopAction.reveal) {
        await revealLocalFile(local, isActive: current);
      } else {
        await openLocalFile(local, isActive: current);
        if (context.mounted && active() && file.copyReason != null) {
          final reason = file.copyReason!;
          final label = context.l10n.openedIndependentCopy;
          ScaffoldMessenger.maybeOf(context)?.showSnackBar(
            SnackBar(
              content: Text(reason.isEmpty ? label : '$label\n$reason'),
              action: SnackBarAction(
                label: context.l10n.attachmentLocate,
                onPressed: () => revealLocalFile(local, isActive: active),
              ),
            ),
          );
        }
      }
    } catch (e) {
      if (context.mounted && active()) _failure(context, e);
    }
  }

  void _failure(BuildContext context, Object e) {
    final message = context.l10n.workspaceLinkFailure;
    ScaffoldMessenger.maybeOf(context)
        ?.showSnackBar(SnackBar(content: Text('$message\n$e')));
  }
}

class _WorkspaceImage extends StatefulWidget {
  const _WorkspaceImage({super.key, required this.links, required this.path});
  final WorkspaceLinks links;
  final String path;
  @override
  State<_WorkspaceImage> createState() => _WorkspaceImageState();
}

class _WorkspaceImageState extends State<_WorkspaceImage> {
  late Future<DesktopFile> _data = _load();
  Future<DesktopFile> _load() {
    final links = widget.links;
    return links.files.access(
      links.threadId,
      DesktopAction.image,
      path: widget.path,
      base: links.base,
    );
  }

  @override
  Widget build(BuildContext context) {
    if (!widget.links.active()) return const SizedBox.shrink();
    Widget retry() => IconButton(
      tooltip: context.l10n.workspaceUnavailableImage,
      onPressed: () {
        final next = _load();
        setState(() {
          _data = next;
        });
      },
      icon: const Icon(Icons.broken_image_outlined),
    );
    return FutureBuilder<DesktopFile>(
      future: _data,
      builder: (context, data) {
        if (!widget.links.active()) return const SizedBox.shrink();
        if (data.hasError) return retry();
        if (!data.hasData) {
          return const SizedBox.square(
            dimension: 20,
            child: CircularProgressIndicator(strokeWidth: 2),
          );
        }
        final provider = MemoryImage(data.requireData.bytes);
        final filename = widget.path.split('/').last;
        return ConstrainedBox(
          constraints: const BoxConstraints(maxHeight: 240),
          child: InkWell(
            onTap: () {
              if (!widget.links.active()) return;
              unawaited(
                showTimelineImagePreview(
                  context: context,
                  filename: filename,
                  image: Image(
                    image: provider,
                    fit: BoxFit.contain,
                    errorBuilder: (context, _, _) =>
                        Text(context.l10n.workspaceUnavailableImage),
                  ),
                ),
              );
            },
            child: Image(
              image: ResizeImage(
                provider,
                width: 1440,
                height: 720,
                policy: ResizeImagePolicy.fit,
              ),
              semanticLabel: filename,
              fit: BoxFit.contain,
              errorBuilder: (_, _, _) => retry(),
            ),
          ),
        );
      },
    );
  }
}

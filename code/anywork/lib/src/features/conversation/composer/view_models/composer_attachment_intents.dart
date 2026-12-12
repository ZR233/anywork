import 'dart:typed_data';

import 'package:anywork_client/studio_client.dart';

import '../../../../platform/clipboard_attachments.dart';
import '../../../../platform/clipboard_image_preprocessor.dart';
import '../../../../platform/dropped_attachments.dart';
import '../../../../platform/dropped_file.dart';
import '../../../../platform/file_picking.dart';
import '../state/composer_input_state.dart';
import '../state/composer_view_state.dart';
import 'composer_actions.dart';

/// Platform work bound to the originating target, never to global selection.
final class ComposerAttachmentIntents {
  const ComposerAttachmentIntents({
    required this.target,
    required this.client,
    required this.clipboard,
    required this.pickPaths,
    required this.input,
    required this.mode,
  });

  final ComposerTarget target;
  final AnyworkClient client;
  final ClipboardAttachmentReader clipboard;
  final AttachmentPathPicker pickPaths;
  final ComposerInputState? Function() input;
  final ThreadModeId? mode;

  bool get _enabled => input()?.enabled ?? false;

  String get _clipboardWorkKey => switch (target) {
    ThreadComposerTarget(:final threadId) => 'thread:$threadId',
    StartComposerTarget(:final workspaceId) => 'start:$workspaceId',
  };

  Future<void> _local(List<String> paths) {
    if (!_enabled) return Future.value();
    return switch (target) {
      ThreadComposerTarget(:final threadId) =>
        client.drafts.composer(threadId).addLocalAttachments(paths),
      StartComposerTarget(:final workspaceId) =>
        client.drafts.attachments.admitNewThread(
          workspaceId: workspaceId,
          mode: mode!,
          sources: [for (final path in paths) AttachmentSource.localFile(path)],
        ),
    };
  }

  Future<void> addUrl(String url) {
    if (!_enabled) return Future.value();
    return switch (target) {
      ThreadComposerTarget(:final threadId) =>
        client.drafts.composer(threadId).addRemoteAttachment(url),
      StartComposerTarget(:final workspaceId) =>
        client.drafts.attachments.addNewThreadRemote(
          workspaceId: workspaceId,
          mode: mode!,
          url: url,
        ),
    };
  }

  Future<void> remove(String draftId) {
    if (!_enabled) return Future.value();
    return switch (target) {
      ThreadComposerTarget(:final threadId) =>
        client.drafts.composer(threadId).removeAttachment(draftId),
      StartComposerTarget(:final workspaceId) =>
        client.drafts.attachments.removeNewThreadDraft(workspaceId, draftId),
    };
  }

  Future<void> _image(Uint8List bytes) => switch (target) {
    ThreadComposerTarget(:final threadId) =>
      client.drafts.composer(threadId).addClipboardImage(bytes),
    StartComposerTarget(:final workspaceId) =>
      client.drafts.attachments.addNewThreadClipboard(
        workspaceId: workspaceId,
        mode: mode!,
        pngBytes: bytes,
      ),
  };

  Future<void> paste(ComposerTextPaste textPaste) async {
    if (!_enabled || !textPaste.isCurrent()) return;
    await ClipboardImageWork.run(_clipboardWorkKey, () async {
      await _paste(textPaste);
    });
  }

  Future<void> _paste(ComposerTextPaste textPaste) async {
    if (!_enabled || !textPaste.isCurrent()) return;
    ClipboardAttachment? attachment;
    try {
      attachment = await clipboard.read();
    } catch (_) {
      if (!_enabled || !textPaste.isCurrent()) return;
      throw ComposerClipboardFailure.readFailed;
    }
    if (!_enabled || !textPaste.isCurrent()) return;
    switch (attachment) {
      case ClipboardAttachmentFiles(:final paths):
        await _local(paths);
      case ClipboardAttachmentImage(:final encodedBytes):
        final processed = await ClipboardImageWork.processImage(
          () => preprocessClipboardImage(encodedBytes),
        );
        if (!_enabled || !textPaste.isCurrent()) return;
        await _image(processed);
      case null:
        await textPaste.invoke();
    }
  }

  Future<void> pick(
    List<ModelInputCapabilityView> capabilities,
    bool Function() isCurrent,
  ) async {
    if (!_enabled || !isCurrent()) return;
    final extensions = <String>[];
    if (capabilities.length == 1 &&
        capabilities.single.modality == ModelModalityView.audio) {
      final types = capabilities.single.mediaTypes;
      if (types.contains('audio/mpeg')) extensions.add('mp3');
      if (types.contains('audio/wav')) extensions.add('wav');
      if (types.contains('audio/mp4')) extensions.add('m4a');
      if (types.contains('audio/ogg')) extensions.add('ogg');
      if (types.contains('audio/webm')) extensions.add('webm');
    }
    final paths = await pickPaths(extensions: extensions);
    if (!_enabled || !isCurrent() || paths.isEmpty) return;
    await _local(paths);
  }

  Future<void> drop(
    List<DroppedFileTransfer> files,
    bool Function() isCurrent,
  ) async {
    if (!_enabled || !isCurrent()) return;
    await captureDroppedAttachments(files, (sources) {
      if (!_enabled || !isCurrent()) return Future<void>.value();
      return switch (target) {
        ThreadComposerTarget(:final threadId) =>
          client.drafts.composer(threadId).addAttachmentSources(sources),
        StartComposerTarget(:final workspaceId) =>
          client.drafts.attachments.admitNewThread(
            workspaceId: workspaceId,
            mode: mode!,
            sources: sources,
          ),
      };
    });
  }
}

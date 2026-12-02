import 'dart:typed_data';

import '../../contracts/stamps.dart';
import '../../observation/read_model.dart';
import '../../../models.dart';
import 'attachment_ledger.dart';
import 'drafts_dependencies.dart';
import 'draft_attachment_operations.dart';
import '../../studio/commands/command_lane.dart';

/// Owns borrowed references until the draft and every frozen send release them.
/// No attachment transport is used while editing a draft.
final class AttachmentReferencesImpl extends ReadModel<AttachmentReferenceBoard>
    implements DraftAttachmentOperations {
  AttachmentReferencesImpl(this._dependencies)
    : super(const AttachmentReferenceBoard());

  final DraftsDependencies _dependencies;
  final _ownership = AttachmentReferenceStore();
  final _managed = <String, ({AttachmentFileLease lease, Object owner})>{};

  void _remember(Iterable<AttachmentRef> refs) {
    for (final ref in refs) {
      final source = ref.source;
      if (source is LocalFileAttachmentSource &&
          source.lease != null &&
          !_managed.containsKey(ref.id)) {
        final token = Object();
        source.lease!.retain(token);
        _managed[ref.id] = (lease: source.lease!, owner: token);
      }
    }
  }

  Future<void> _release(Iterable<String> ids) async {
    for (final id in {
      ...ids,
      ..._managed.keys.where((id) => !_ownership.contains(id)),
    }) {
      final held = _managed[id];
      if (held == null) continue;
      await held.lease.release(held.owner);
      _managed.remove(id);
    }
  }

  final Map<OperationId, _FrozenAttachments> _submissions = {};
  final Map<String, CommandLane> _lanes = {};
  final Map<String, int> _generations = {};
  final Map<String, int> _revisions = {};
  int _sequence = 0;
  bool _closed = false;
  bool _sealed = false;

  void sealAdmissions() => _sealed = true;
  Future<T> runLocked<T>(String key, Future<T> Function() action) =>
      _lanes.putIfAbsent(key, CommandLane.new).enqueue(action);

  AttachmentRef _reference(AttachmentSource source) {
    final filename = switch (source) {
      LocalFileAttachmentSource(:final path) =>
        path.replaceAll('\\', '/').split('/').last,
      RemoteUrlAttachmentSource(:final filename, :final url) =>
        filename ?? Uri.tryParse(url)?.pathSegments.lastOrNull ?? url,
      BytesAttachmentSource(:final filename) => filename,
    };
    final extension = filename.split('.').last.toLowerCase();
    final mime = switch (extension) {
      'png' => 'image/png',
      'jpg' || 'jpeg' => 'image/jpeg',
      'gif' => 'image/gif',
      'webp' => 'image/webp',
      'bmp' => 'image/bmp',
      'tiff' => 'image/tiff',
      'mp4' => 'video/mp4',
      'pdf' => 'application/pdf',
      _ => 'application/octet-stream',
    };
    return AttachmentRef(
      id: 'attachment-${++_sequence}-0',
      filename: filename,
      mediaType: mime,
      modality: mime.startsWith('image/')
          ? AttachmentModalityView.image
          : mime.startsWith('video/')
          ? AttachmentModalityView.video
          : AttachmentModalityView.file,
      byteSize: source is BytesAttachmentSource ? source.bytes.length : 0,
      previewBytes: source is BytesAttachmentSource ? source.bytes : null,
      source: source,
    );
  }

  Future<void> _add(
    ComposerDraftBinding binding,
    List<AttachmentSource> sources,
  ) async {
    if (_closed || _sealed || !binding.mounted()) return;
    final refs = sources.map(_reference).toList();
    _remember(refs);
    _ownership.adopt(binding.draftId, refs.map((item) => item.id));
    try {
      binding.write(
        binding.read().updateAttachments([
          ...binding.read().attachments,
          ...refs,
        ]),
      );
    } catch (_) {
      await _release(
        _ownership.detach(binding.draftId, refs.map((ref) => ref.id)),
      );
      rethrow;
    }
  }

  Future<void> admitThread({
    required String threadId,
    required ComposerDraftBinding binding,
    required List<AttachmentSource> sources,
    required String? workspaceId,
  }) {
    final row = _dependencies.directory != null
        ? _dependencies.directory!.observedThread(threadId)
        : _dependencies.conversations.session(threadId).state.directoryRow;
    if (row?.isChildRow == true) return Future.value();
    return _add(binding, sources);
  }

  Future<void> addThreadClipboard({
    required String threadId,
    required Uint8List pngBytes,
    required ComposerDraftBinding binding,
    required String? workspaceId,
  }) => _add(binding, [
    AttachmentSource.bytes(clipboardImageFilename(pngBytes), pngBytes),
  ]);

  Future<void> removeThreadDraft({
    required String threadId,
    required String draftId,
    required ComposerDraftBinding binding,
    required String? workspaceId,
  }) => _remove(binding, draftId);

  Future<void> _remove(ComposerDraftBinding binding, String id) async {
    if (!binding.mounted()) return;
    final released = _ownership.detach(binding.draftId, [id]);
    binding.write(binding.read().removeAttachment(id));
    await _release(released);
  }

  Future<void> admitNewThread({
    required String workspaceId,
    required ThreadModeId mode,
    required List<AttachmentSource> sources,
  }) => _add(newThreadBinding(workspaceId), sources);

  Future<void> addNewThreadRemote({
    required String workspaceId,
    required ThreadModeId mode,
    required String url,
  }) => _add(newThreadBinding(workspaceId), [
    AttachmentSource.remoteUrl(url.trim()),
  ]);

  Future<void> addNewThreadClipboard({
    required String workspaceId,
    required ThreadModeId mode,
    required Uint8List pngBytes,
  }) => _add(newThreadBinding(workspaceId), [
    AttachmentSource.bytes(clipboardImageFilename(pngBytes), pngBytes),
  ]);

  Future<void> removeNewThreadDraft(String workspaceId, String draftId) =>
      _remove(newThreadBinding(workspaceId), draftId);

  void seedNewThreadIfEmpty(String workspaceId, ComposerThreadState incoming) {
    if (_closed ||
        _sealed ||
        state.newThread(workspaceId).attachments.isNotEmpty)
      return;
    _remember(incoming.attachments);
    _ownership.adopt(
      'start:$workspaceId',
      incoming.attachments.map((item) => item.id),
    );
    _put(workspaceId, incoming);
  }

  void reportNewThreadFailure(String workspaceId, Object error) =>
      _put(workspaceId, state.newThread(workspaceId).reportFailure(error));

  ComposerDraftBinding newThreadBinding(String workspaceId) =>
      ComposerDraftBinding(
        read: () => state.newThread(workspaceId),
        write: (next) => _put(workspaceId, next),
        mounted: () => !_closed,
        draftId: 'start:$workspaceId',
        generation: () => _generations[workspaceId] ?? 0,
      );

  void _put(String workspaceId, ComposerThreadState next) {
    if (_closed) return;
    _revisions[workspaceId] = (_revisions[workspaceId] ?? 0) + 1;
    state = state.copyWith(
      newThreadDrafts: {...state.newThreadDrafts, workspaceId: next},
    );
  }

  DraftStamp newThreadStamp(String workspaceId) => DraftStamp(
    draftId: 'start:$workspaceId',
    revision: _revisions[workspaceId] ?? 0,
  );

  void retainFrozen({
    required OperationId operationId,
    required ComposerDraftBinding binding,
    required Iterable<String> attachmentIds,
  }) {
    _remember(binding.read().attachments);
    _ownership.adopt(binding.draftId, attachmentIds);
    retainRetryFrozen(
      operationId: operationId,
      draftId: binding.draftId,
      attachmentIds: attachmentIds,
    );
  }

  @override
  void retainRetryFrozen({
    required OperationId operationId,
    required String draftId,
    required Iterable<String> attachmentIds,
  }) {
    if (_submissions.containsKey(operationId))
      throw StateError('Submission already registered');
    final ids = List<String>.unmodifiable(attachmentIds);
    _ownership.freeze(operationId, ids);
    _submissions[operationId] = _FrozenAttachments(draftId, ids);
  }

  @override
  void detachFrozenDraft(OperationId operationId) {
    final frozen = _submissions[operationId];
    if (frozen != null) _ownership.detach(frozen.draftId, frozen.ids);
  }

  Future<void> completeFrozen({
    required OperationId operationId,
    required bool accepted,
    required bool clearCurrent,
    required String? workspaceId,
    required String? threadId,
    bool retainForRetry = false,
  }) async {
    if (retainForRetry) return;
    final frozen = _submissions.remove(operationId);
    if (frozen == null) {
      await _release(const []);
      return;
    }
    if (clearCurrent) _ownership.detach(frozen.draftId, frozen.ids);
    await _release(_ownership.completeSubmission(operationId));
  }

  Future<void> transferNewThread({
    required String workspaceId,
    required String threadId,
    required ComposerDraftBinding destination,
    required String Function() text,
    required bool Function() isCurrent,
    List<AttachmentRef>? frozenAttachments,
  }) => runLocked(attachmentLaneKeyForNewThread(workspaceId), () async {
    if (_closed || !destination.mounted() || !isCurrent()) return;
    final incoming = state.newThread(workspaceId);
    final current = destination.read();
    if (current.draft.isNotEmpty || current.attachments.isNotEmpty) {
      throw StateError('The created conversation already has a draft');
    }
    final transferred = frozenAttachments ?? incoming.attachments;
    final ids = transferred.map((item) => item.id).toSet();
    _ownership.adopt(destination.draftId, ids);
    _ownership.detach('start:$workspaceId', ids);
    _put(
      workspaceId,
      incoming.updateAttachments([
        for (final ref in incoming.attachments)
          if (!ids.contains(ref.id)) ref,
      ]),
    );
    destination.write(
      ComposerThreadState.idle(draft: text(), attachments: transferred),
    );
  });

  Future<void> discard({
    required ComposerDraftBinding binding,
    required String? workspaceId,
    required String? threadId,
  }) async {
    final released = _ownership.discardDraft(binding.draftId);
    binding.write(const ComposerThreadState.idle());
    await _release(released);
  }

  Future<void> discardProject(String workspaceId) async {
    _generations[workspaceId] = (_generations[workspaceId] ?? 0) + 1;
    await discard(
      binding: newThreadBinding(workspaceId),
      workspaceId: workspaceId,
      threadId: null,
    );
  }

  Future<void> close() async {
    _sealed = true;
    state = const AttachmentReferenceBoard();
    _closed = true;
    _ownership.releaseDrafts();
    await _release(
      _managed.keys.where((id) => !_ownership.contains(id)).toList(),
    );
  }
}

final class _FrozenAttachments {
  const _FrozenAttachments(this.draftId, this.ids);
  final String draftId;
  final List<String> ids;
}

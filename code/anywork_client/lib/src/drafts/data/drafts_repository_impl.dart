import '../../observation/latest_value.dart';
import '../domain/draft_owners.dart';
import '../domain/drafts_repository.dart';
import 'drafts_dependencies.dart';
import 'attachment_drafts_impl.dart';
import 'composer_draft_impl.dart';
import 'start_draft_impl.dart';

final class DraftsRepositoryImpl implements DraftsRepository {
  DraftsRepositoryImpl(this.dependencies) {
    attachments = AttachmentReferencesImpl(dependencies);
    dependencies.attachments = attachments;
    dependencies.composer = composer;
    startDraft = StartSessionDraftImpl(dependencies);
    dependencies.startDraft = startDraft;
  }
  final DraftsDependencies dependencies;
  final Map<String, ComposerDraftOwner> _composers = {};
  final LatestValue<int> _composerRegistrations = LatestValue(0);
  Future<void>? _closing;
  @override
  late final AttachmentReferencesImpl attachments;
  @override
  late final StartSessionDraftOwner startDraft;
  @override
  ValueObservation<int> get composerRegistrations => _composerRegistrations;

  @override
  ComposerDraftOwner composer(String threadId) {
    final existing = _composers[threadId];
    if (existing != null) return existing;
    if (dependencies.isClosed) throw StateError('Drafts repository is closed');
    final created = ComposerDraftImpl(dependencies, threadId);
    _composers[threadId] = created;
    _composerRegistrations.publish(_composerRegistrations.value + 1);
    return created;
  }

  @override
  Future<void> evictComposer(
    String threadId, {
    bool onlyIfEmpty = false,
  }) async {
    final owner = _composers[threadId];
    if (owner == null) return;
    if (onlyIfEmpty) {
      final snapshot = owner.state;
      if (snapshot.draft.isNotEmpty ||
          snapshot.attachments.isNotEmpty ||
          snapshot.sessionReferences.isNotEmpty ||
          owner.submissions.value.isNotEmpty) {
        return;
      }
    }
    if (identical(_composers[threadId], owner)) {
      _composers.remove(threadId);
    }
    await owner.close();
  }

  @override
  ComposerDraftOwner? existingComposer(String threadId) => _composers[threadId];
  @override
  List<ComposerDraftOwner> projectComposers(String workspaceId) =>
      List.unmodifiable([
        for (final owner in _composers.values)
          if ((dependencies.directory != null
                  ? dependencies.directory!
                        .observedThread(owner.threadId)
                        ?.workspaceId
                  : dependencies.conversations
                        .sessionState(owner.threadId)
                        ?.workspace
                        ?.thread
                        .workspaceId) ==
              workspaceId)
            owner,
      ]);
  @override
  Future<void> discardProjectDrafts(
    String workspaceId,
    List<ComposerDraftOwner> owners,
  ) async {
    await Future.wait<void>([
      startDraft.discardProject(workspaceId),
      for (final owner in owners)
        () async {
          await owner.discard();
          await owner.close();
          if (identical(_composers[owner.threadId], owner))
            _composers.remove(owner.threadId);
        }(),
    ]);
  }

  @override
  Future<void> close() => _closing ??= _close().then<void>(
    (_) {},
    onError: (Object error, StackTrace stack) {
      _closing = null;
      Error.throwWithStackTrace(error, stack);
    },
  );
  Future<void> _close() async {
    dependencies.isClosed = true;
    attachments.sealAdmissions();
    try {
      await Future.wait<void>([
        startDraft.close(),
        for (final owner in _composers.values) owner.close(),
      ]);
    } finally {
      _composerRegistrations.close();
      await attachments.close();
    }
  }
}

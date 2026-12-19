import '../../observation/latest_value.dart';
import 'draft_owners.dart';

abstract interface class DraftsRepository {
  ComposerDraftOwner composer(String threadId);
  ComposerDraftOwner? existingComposer(String threadId);
  ValueObservation<int> get composerRegistrations;
  StartSessionDraftOwner get startDraft;
  AttachmentReferencesOwner get attachments;
  List<ComposerDraftOwner> projectComposers(String workspaceId);
  Future<void> evictComposer(String threadId, {bool onlyIfEmpty = false});
  Future<void> discardProjectDrafts(
    String workspaceId,
    List<ComposerDraftOwner> owners,
  );
  Future<void> close();
}

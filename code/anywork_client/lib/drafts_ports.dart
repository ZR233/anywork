import 'models.dart';
export 'src/drafts/domain/session_draft_transport.dart';
export 'studio_ports.dart' show AttachmentTransport, CommandTransport;

/// Cross-domain submission coordination. It exposes no application Client.
abstract interface class DraftSubmissionCommands {
  Future<SubmitPromptReceipt> submitComposer(
    String threadId,
    StudioPromptInput input, {
    required int expectedModelRouteRevision,
    Future<void> Function()? beforeDispatch,
  });
}

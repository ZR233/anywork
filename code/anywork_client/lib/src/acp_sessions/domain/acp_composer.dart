import '../../models/attachment_models.dart';
import '../../models/session_reference_models.dart';
import '../../models/acp_composer_models.dart';
import 'acp_business_models.dart';

export '../../models/acp_composer_models.dart';

final class AcpComposerReceipt {
  AcpComposerReceipt({
    required this.operationId,
    required this.targetInstance,
    required this.run,
    required Iterable<AcpSubmittedAttachment> submittedPresentation,
  }) : submittedPresentation = List.unmodifiable(submittedPresentation);
  final String operationId;
  final BigInt targetInstance;
  final AcpRunIdView run;
  final List<AcpSubmittedAttachment> submittedPresentation;
}

final class AcpComposerRequest {
  AcpComposerRequest({
    required this.target,
    required this.operationId,
    required this.text,
    required Iterable<AttachmentRef> attachments,
    Iterable<SessionReference> sessionReferences = const [],
    this.expectedActiveRun,
  }) : sessionReferences = normalizeSessionReferences(sessionReferences),
       attachments = List.unmodifiable(attachments.map((ref) => ref.freeze()));
  final AcpSessionTargetView target;
  final String operationId;
  final String text;
  final List<AttachmentRef> attachments;
  final List<SessionReference> sessionReferences;

  /// The observed run to stop atomically before submitting this input.
  final AcpRunIdView? expectedActiveRun;
}

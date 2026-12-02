import 'attachment_models.dart';

enum ComposerSubmissionPhase { sending, accepted, failed, unknownOutcome }

/// A temporary, immutable view of a submitted composer input.
final class ComposerSubmission {
  ComposerSubmission({
    required this.inputId,
    required this.text,
    required Iterable<AttachmentRef> attachments,
    required this.phase,
    this.error,
  }) : attachments = freezeAttachments(attachments);

  ComposerSubmission._({
    required this.inputId,
    required this.text,
    required this.attachments,
    required this.phase,
    this.error,
  });

  final String inputId;
  final String text;
  final List<AttachmentRef> attachments;
  final ComposerSubmissionPhase phase;
  final Object? error;

  bool get canRetry => phase == ComposerSubmissionPhase.failed;

  ComposerSubmission withPhase(
    ComposerSubmissionPhase phase, {
    Object? error,
  }) => ComposerSubmission._(
    inputId: inputId,
    text: text,
    attachments: attachments,
    phase: phase,
    error: error,
  );

  static List<AttachmentRef> freezeAttachments(
    Iterable<AttachmentRef> attachments,
  ) => List.unmodifiable(attachments.map((attachment) => attachment.freeze()));
}

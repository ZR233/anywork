import 'attachment_models.dart';

/// Compact display values shared by the ACP owner and pure UI projections.
enum AcpAttachmentDelivery { direct, locationLink, locationText }

enum AcpAttachmentFallbackReason { unsupported, unsafeInlineSource, budget }

final class AcpSubmittedAttachment {
  const AcpSubmittedAttachment({
    required this.slot,
    required this.filename,
    required this.mediaType,
    required this.delivery,
    this.fallbackReason,
    this.previewAttachmentId,
    this.domain,
    this.location,
  });
  final int slot;
  final String filename;
  final String mediaType;
  final AcpAttachmentDelivery delivery;
  final AcpAttachmentFallbackReason? fallbackReason;
  final String? previewAttachmentId;
  final AttachmentDomain? domain;
  final String? location;
}

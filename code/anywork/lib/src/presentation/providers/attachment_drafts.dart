import 'package:anywork_client/models.dart' show AttachmentReferenceBoard;
import 'package:riverpod_annotation/riverpod_annotation.dart';

import 'client_provider.dart';
import 'observe_client.dart';

export 'package:anywork_client/models.dart' show AttachmentReferenceBoard;

part 'attachment_drafts.g.dart';

/// This observer borrows the Client's logical draft across routes.
@riverpod
AttachmentReferenceBoard attachmentReferences(Ref ref) {
  final source = ref.read(anyworkClientProvider).drafts.attachments.source;
  return observeClient(ref, source, (_) => ref.invalidateSelf());
}

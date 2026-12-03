// GENERATED CODE - DO NOT MODIFY BY HAND

part of 'attachment_drafts.dart';

// **************************************************************************
// RiverpodGenerator
// **************************************************************************

// GENERATED CODE - DO NOT MODIFY BY HAND
// ignore_for_file: type=lint, type=warning
/// This observer borrows the Client's logical draft across routes.

@ProviderFor(attachmentReferences)
final attachmentReferencesProvider = AttachmentReferencesProvider._();

/// This observer borrows the Client's logical draft across routes.

final class AttachmentReferencesProvider
    extends
        $FunctionalProvider<
          AttachmentReferenceBoard,
          AttachmentReferenceBoard,
          AttachmentReferenceBoard
        >
    with $Provider<AttachmentReferenceBoard> {
  /// This observer borrows the Client's logical draft across routes.
  AttachmentReferencesProvider._()
    : super(
        from: null,
        argument: null,
        retry: null,
        name: r'attachmentReferencesProvider',
        isAutoDispose: true,
        dependencies: null,
        $allTransitiveDependencies: null,
      );

  @override
  String debugGetCreateSourceHash() => _$attachmentReferencesHash();

  @$internal
  @override
  $ProviderElement<AttachmentReferenceBoard> $createElement(
    $ProviderPointer pointer,
  ) => $ProviderElement(pointer);

  @override
  AttachmentReferenceBoard create(Ref ref) {
    return attachmentReferences(ref);
  }

  /// {@macro riverpod.override_with_value}
  Override overrideWithValue(AttachmentReferenceBoard value) {
    return $ProviderOverride(
      origin: this,
      providerOverride: $SyncValueProvider<AttachmentReferenceBoard>(value),
    );
  }
}

String _$attachmentReferencesHash() =>
    r'0f187c880a510c042746c6bc95ee5ea4fe1f76a5';

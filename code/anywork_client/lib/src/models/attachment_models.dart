import 'dart:typed_data';

import 'session_reference_models.dart';

enum AttachmentModalityView { image, video, file }

/// A borrowed source. Selecting it does not inspect, copy or upload the file.
sealed class AttachmentSource {
  const AttachmentSource();
  const factory AttachmentSource.localFile(
    String path, {
    Uint8List? securityBookmark,
    AttachmentFileLease? lease,
  }) = LocalFileAttachmentSource;
  const factory AttachmentSource.remoteUrl(String url, {String? filename}) =
      RemoteUrlAttachmentSource;
  const factory AttachmentSource.bytes(String filename, Uint8List bytes) =
      BytesAttachmentSource;
}

final class LocalFileAttachmentSource extends AttachmentSource {
  const LocalFileAttachmentSource(
    this.path, {
    this.securityBookmark,
    this.lease,
  });
  final String path;
  final Uint8List? securityBookmark;
  final AttachmentFileLease? lease;
}

/// A managed capture is shared by its capture callback, draft and frozen sends.
/// The platform supplies deletion; ordinary borrowed files never have a lease.
final class AttachmentFileLease {
  AttachmentFileLease({required this.dispose});
  final Future<void> Function() dispose;
  final Set<Object> _owners = {};
  Future<void>? _disposing;
  bool _disposed = false;
  void retain(Object owner) {
    if (_disposed || _disposing != null)
      throw StateError('Attachment file released');
    _owners.add(owner);
  }

  Future<void> release(Object owner) async {
    _owners.remove(owner);
    if (_owners.isNotEmpty || _disposed) return;
    final task = _disposing ??= dispose();
    try {
      await task;
      _disposed = true;
    } finally {
      _disposing = null;
    }
  }
}

final class RemoteUrlAttachmentSource extends AttachmentSource {
  const RemoteUrlAttachmentSource(this.url, {this.filename});
  final String url;
  final String? filename;
}

final class BytesAttachmentSource extends AttachmentSource {
  const BytesAttachmentSource(this.filename, this.bytes);
  final String filename;
  final Uint8List bytes;
}

/// A saved resource is read only when a formal composer retries its input.
final class SavedDraftAttachmentSource extends AttachmentSource {
  const SavedDraftAttachmentSource(this.filename, this.read);

  final String filename;
  final Future<Uint8List> Function() read;
}

/// Frontend identity and optional hints, never a backend draft or admission.
final class AttachmentRef {
  const AttachmentRef({
    required this.id,
    required this.modality,
    required this.mediaType,
    required this.filename,
    this.byteSize = 0,
    this.width,
    this.height,
    this.previewBytes,
    required this.source,
  }) : _frozen = false;

  AttachmentRef._frozen(AttachmentRef ref, this.source, this.previewBytes)
    : id = ref.id,
      modality = ref.modality,
      mediaType = ref.mediaType,
      filename = ref.filename,
      byteSize = ref.byteSize,
      width = ref.width,
      height = ref.height,
      _frozen = true;
  final bool _frozen;

  final String id;
  final AttachmentModalityView modality;
  final String mediaType;
  final String filename;
  final int byteSize;
  final int? width;
  final int? height;
  final Uint8List? previewBytes;
  final AttachmentSource source;

  String? get localPath => switch (source) {
    LocalFileAttachmentSource(:final path) => path,
    _ => null,
  };

  AttachmentRef freeze() {
    if (_frozen) return this;
    final frozenSource = switch (source) {
      BytesAttachmentSource(:final filename, :final bytes) =>
        AttachmentSource.bytes(
          filename,
          Uint8List.fromList(bytes).asUnmodifiableView(),
        ),
      LocalFileAttachmentSource(
        :final path,
        :final securityBookmark,
        :final lease,
      ) =>
        AttachmentSource.localFile(
          path,
          securityBookmark: securityBookmark == null
              ? null
              : Uint8List.fromList(securityBookmark).asUnmodifiableView(),
          lease: lease,
        ),
      RemoteUrlAttachmentSource() || SavedDraftAttachmentSource() => source,
    };
    final preview = previewBytes == null
        ? null
        : source is BytesAttachmentSource &&
              identical(previewBytes, (source as BytesAttachmentSource).bytes)
        ? (frozenSource as BytesAttachmentSource).bytes
        : Uint8List.fromList(previewBytes!).asUnmodifiableView();
    return AttachmentRef._frozen(this, frozenSource, preview);
  }
}

String? _sniffImageExtension(Uint8List bytes) {
  bool starts(List<int> signature, [int offset = 0]) {
    if (bytes.length < offset + signature.length) return false;
    for (var i = 0; i < signature.length; i++) {
      if (bytes[offset + i] != signature[i]) return false;
    }
    return true;
  }

  if (starts([137, 80, 78, 71, 13, 10, 26, 10])) return 'png';
  if (starts([255, 216, 255])) return 'jpg';
  if (starts([71, 73, 70, 56, 55, 97]) || starts([71, 73, 70, 56, 57, 97])) {
    return 'gif';
  }
  if (starts([82, 73, 70, 70]) && starts([87, 69, 66, 80], 8)) return 'webp';
  if (starts([66, 77])) return 'bmp';
  if (starts([0, 0, 1, 0])) return 'ico';
  if (starts([73, 73, 42, 0]) || starts([77, 77, 0, 42])) return 'tiff';
  return null;
}

String clipboardImageFilename(Uint8List bytes) =>
    'clipboard-image.${_sniffImageExtension(bytes) ?? 'bin'}';

/// Presentation hint for a borrowed source. Byte signatures take precedence
/// when the caller already holds the bytes.
String? attachmentImageMediaType(String filename, {Uint8List? bytes}) {
  final dot = filename.lastIndexOf('.');
  final suffix = dot == -1 ? '' : filename.substring(dot + 1).toLowerCase();
  final extension =
      (bytes == null ? null : _sniffImageExtension(bytes)) ?? suffix;
  return switch (extension) {
    'png' => 'image/png',
    'jpg' || 'jpeg' => 'image/jpeg',
    'gif' => 'image/gif',
    'webp' => 'image/webp',
    'bmp' => 'image/bmp',
    'ico' => 'image/x-icon',
    'tif' || 'tiff' => 'image/tiff',
    'wbmp' => 'image/vnd.wap.wbmp',
    _ => null,
  };
}

final class StudioPromptInput {
  const StudioPromptInput({
    required this.inputId,
    required this.text,
    required this.attachments,
    this.sessionReferences = const [],
  });
  final String inputId;
  final String text;
  final List<AttachmentRef> attachments;
  final List<SessionReference> sessionReferences;
  Iterable<String> get attachmentIds => attachments.map((item) => item.id);
}

enum AttachmentDomain { host, workspace }

/// The backend's current location check for one owned historical attachment.
/// displayPath is presentation only; localPath is the verified device path.
final class AttachmentLocationView {
  const AttachmentLocationView({
    required this.domain,
    required this.displayPath,
    this.localPath,
  });
  final AttachmentDomain domain;
  final String displayPath;
  final String? localPath;
}

sealed class AttachmentStorage {
  const AttachmentStorage();
}

final class SnapshotAttachmentStorage extends AttachmentStorage {
  const SnapshotAttachmentStorage();
}

final class LocationAttachmentStorage extends AttachmentStorage {
  const LocationAttachmentStorage(this.domain, {this.hasPreview = false});
  final AttachmentDomain domain;
  final bool hasPreview;
}

final class AttachmentRecordView {
  const AttachmentRecordView({
    required this.id,
    required this.modality,
    required this.mediaType,
    required this.storage,
    this.filename,
    this.byteSize,
    this.width,
    this.height,
  });
  final String id;
  final AttachmentModalityView modality;
  final String mediaType;
  final AttachmentStorage storage;
  final String? filename;
  final int? byteSize;
  final int? width;
  final int? height;
}

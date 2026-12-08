import 'package:flutter/foundation.dart';
import 'package:flutter_riverpod/flutter_riverpod.dart';
import 'package:pasteboard/pasteboard.dart';

sealed class ClipboardAttachment {
  const ClipboardAttachment();
}

final class ClipboardAttachmentFiles extends ClipboardAttachment {
  const ClipboardAttachmentFiles(this.paths);

  final List<String> paths;
}

final class ClipboardAttachmentImage extends ClipboardAttachment {
  const ClipboardAttachmentImage(this.encodedBytes);

  /// Bytes returned by the platform; the format is determined from signature.
  final Uint8List encodedBytes;
}

abstract interface class ClipboardAttachmentReader {
  Future<ClipboardAttachment?> read();
}

final clipboardAttachmentReaderProvider = Provider<ClipboardAttachmentReader>(
  (ref) => const SystemClipboardAttachmentReader(),
);

final class SystemClipboardAttachmentReader
    implements ClipboardAttachmentReader {
  const SystemClipboardAttachmentReader();

  @override
  Future<ClipboardAttachment?> read() async {
    final paths = await Pasteboard.files();
    if (paths.isNotEmpty) return ClipboardAttachmentFiles(paths);

    final encoded = await Pasteboard.image;
    if (encoded == null || encoded.isEmpty) return null;

    return ClipboardAttachmentImage(encoded);
  }
}

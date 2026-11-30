import 'dart:io';
import 'dart:ui' as ui;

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
  const ClipboardAttachmentImage(this.pngBytes);

  final Uint8List pngBytes;
}

abstract interface class ClipboardAttachmentReader {
  Future<ClipboardAttachment?> read();
}

final clipboardAttachmentReaderProvider = Provider<ClipboardAttachmentReader>(
  (ref) => const SystemClipboardAttachmentReader(),
);

abstract interface class ClipboardImageStager {
  Future<StagedClipboardImage> stage(Uint8List pngBytes);
}

final clipboardImageStagerProvider = Provider<ClipboardImageStager>(
  (ref) => const SystemClipboardImageStager(),
);

final class StagedClipboardImage {
  StagedClipboardImage({required this.path, required this.dispose});

  final String path;
  final Future<void> Function() dispose;
}

final class SystemClipboardImageStager implements ClipboardImageStager {
  const SystemClipboardImageStager();

  @override
  Future<StagedClipboardImage> stage(Uint8List pngBytes) async {
    final directory = await Directory.systemTemp.createTemp(
      'anywork-clipboard-',
    );
    try {
      final image = File('${directory.path}/clipboard-image.png');
      await image.writeAsBytes(pngBytes, flush: true);
      return StagedClipboardImage(
        path: image.path,
        dispose: () async {
          try {
            await directory.delete(recursive: true);
          } catch (error) {
            debugPrint('failed to remove clipboard image directory: $error');
          }
        },
      );
    } catch (_) {
      await directory.delete(recursive: true);
      rethrow;
    }
  }
}

final class SystemClipboardAttachmentReader
    implements ClipboardAttachmentReader {
  const SystemClipboardAttachmentReader();

  @override
  Future<ClipboardAttachment?> read() async {
    final paths = await Pasteboard.files();
    if (paths.isNotEmpty) return ClipboardAttachmentFiles(paths);

    final encoded = await Pasteboard.image;
    if (encoded == null || encoded.isEmpty) return null;

    final codec = await ui.instantiateImageCodec(encoded);
    try {
      final frame = await codec.getNextFrame();
      try {
        final png = await frame.image.toByteData(
          format: ui.ImageByteFormat.png,
        );
        if (png == null) {
          throw StateError('Clipboard image could not be encoded as PNG.');
        }
        return ClipboardAttachmentImage(
          png.buffer.asUint8List(png.offsetInBytes, png.lengthInBytes),
        );
      } finally {
        frame.image.dispose();
      }
    } finally {
      codec.dispose();
    }
  }
}

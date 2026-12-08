import 'dart:typed_data';
import 'dart:ui' as ui;

const int clipboardImageSoftLimitBytes = 3 * 1024 * 1024;
const int clipboardImageMaxEncodedBytes = 32 * 1024 * 1024;
const int clipboardImageMaxPixels = 24 * 1000 * 1000;

/// Decodes clipboard images only after bounding encoded bytes and pixel count.
/// Small accepted images retain their exact original encoding.
Future<Uint8List> preprocessClipboardImage(Uint8List bytes) async {
  if (bytes.isEmpty || bytes.length > clipboardImageMaxEncodedBytes) {
    throw const ClipboardImageProcessingException();
  }

  final buffer = await ui.ImmutableBuffer.fromUint8List(bytes);
  ui.ImageDescriptor? descriptor;
  try {
    descriptor = await ui.ImageDescriptor.encoded(buffer);
    final width = descriptor.width;
    final height = descriptor.height;
    if (width <= 0 ||
        height <= 0 ||
        width > clipboardImageMaxPixels ~/ height) {
      throw const ClipboardImageProcessingException();
    }
    // Verifying dimensions first also rejects malformed encodings; do not
    // decode an over-budget image just to decide whether it is small.
    if (bytes.length <= clipboardImageSoftLimitBytes) return bytes;
  } on ClipboardImageProcessingException {
    rethrow;
  } catch (_) {
    throw const ClipboardImageProcessingException();
  } finally {
    descriptor?.dispose();
    buffer.dispose();
  }

  return _shrinkStaticImage(bytes);
}

Future<Uint8List> _shrinkStaticImage(Uint8List bytes) async {
  final descriptorBuffer = await ui.ImmutableBuffer.fromUint8List(bytes);
  late final int sourceWidth;
  late final int sourceHeight;
  try {
    final descriptor = await ui.ImageDescriptor.encoded(descriptorBuffer);
    try {
      sourceWidth = descriptor.width;
      sourceHeight = descriptor.height;
    } finally {
      descriptor.dispose();
    }
  } finally {
    descriptorBuffer.dispose();
  }

  try {
    Uint8List? bestCandidate;
    (int, int)? previousSize;
    for (final edge in const [2560, 2000]) {
      final longestSide = sourceWidth > sourceHeight
          ? sourceWidth
          : sourceHeight;
      final targetEdge = edge < longestSide ? edge : longestSide;
      final scale = targetEdge / longestSide;
      final width = (sourceWidth * scale).round().clamp(1, edge).toInt();
      final height = (sourceHeight * scale).round().clamp(1, edge).toInt();
      final size = (width, height);
      if (size == previousSize) continue;
      previousSize = size;
      final codecBuffer = await ui.ImmutableBuffer.fromUint8List(bytes);
      ui.Codec? codec;
      try {
        codec = await ui.instantiateImageCodecWithSize(
          codecBuffer,
          getTargetSize: (_, _) =>
              ui.TargetImageSize(width: width, height: height),
        );
        if (codec.frameCount != 1) {
          throw const ClipboardImageProcessingException();
        }
        final frame = await codec.getNextFrame();
        try {
          final encoded = await frame.image.toByteData(
            format: ui.ImageByteFormat.png,
          );
          if (encoded == null) continue;
          final candidate = encoded.buffer.asUint8List(
            encoded.offsetInBytes,
            encoded.lengthInBytes,
          );
          if (candidate.length > bytes.length) continue;
          if (candidate.length <= clipboardImageSoftLimitBytes) {
            return Uint8List.fromList(candidate);
          }
          if (bestCandidate == null ||
              candidate.length < bestCandidate.length) {
            bestCandidate = candidate;
          }
        } finally {
          frame.image.dispose();
        }
      } finally {
        codec?.dispose();
      }
    }
    if (bestCandidate != null) {
      return Uint8List.fromList(bestCandidate);
    }
    throw const ClipboardImageProcessingException();
  } on ClipboardImageProcessingException {
    rethrow;
  } catch (_) {
    throw const ClipboardImageProcessingException();
  }
}

final class ClipboardImageProcessingException implements Exception {
  const ClipboardImageProcessingException();

  @override
  String toString() => 'Clipboard image processing failed';
}

/// Tracks only pending work for the originating composer. Duplicate paste
/// events share one operation instead of queuing repeated large decodes.
final class ClipboardImageWork {
  ClipboardImageWork._();

  static final Map<String, Future<void>> _pending = {};
  static final Set<String> _failed = {};
  static bool _imageProcessing = false;

  /// Non-queuing app-wide codec admission. Hold until all image resources have
  /// been released by [operation].
  static Future<T> processImage<T>(Future<T> Function() operation) async {
    if (_imageProcessing) {
      throw const ClipboardImageProcessingException();
    }
    _imageProcessing = true;
    try {
      return await operation();
    } finally {
      _imageProcessing = false;
    }
  }

  static Future<void> run(String key, Future<void> Function() operation) {
    final active = _pending[key];
    if (active != null) return active;
    _failed.remove(key);
    late final Future<void> task;
    task = Future<void>.sync(operation).whenComplete(() {
      if (identical(_pending[key], task)) _pending.remove(key);
    });
    _pending[key] = task;
    return task;
  }

  static void markFailed(String key) => _failed.add(key);

  static Future<bool> wait(String key) async {
    final pending = _pending[key];
    if (pending != null) {
      try {
        await pending;
      } catch (_) {
        _failed.add(key);
      }
    }
    return !_failed.remove(key);
  }

  /// Shared submission barrier for Native and ACP composer surfaces.
  static Future<void> submitAfterPending(
    String key,
    Future<void> Function() submit,
  ) async {
    if (await wait(key)) await submit();
  }
}

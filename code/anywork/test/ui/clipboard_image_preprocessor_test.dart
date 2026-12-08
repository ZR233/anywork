import 'dart:async';
import 'dart:typed_data';
import 'dart:ui' as ui;

import 'package:anywork/src/platform/clipboard_image_preprocessor.dart';
import 'package:flutter_test/flutter_test.dart';

Future<Uint8List> _png({
  required int width,
  required int height,
  required int Function(int x, int y) alphaAt,
}) async {
  final pixels = Uint8List(width * height * 4);
  var offset = 0;
  for (var y = 0; y < height; y++) {
    for (var x = 0; x < width; x++) {
      pixels[offset++] = (x * 255 ~/ width);
      pixels[offset++] = (y * 255 ~/ height);
      pixels[offset++] = (x + y) & 255;
      pixels[offset++] = alphaAt(x, y);
    }
  }
  final buffer = await ui.ImmutableBuffer.fromUint8List(pixels);
  final descriptor = ui.ImageDescriptor.raw(
    buffer,
    width: width,
    height: height,
    pixelFormat: ui.PixelFormat.rgba8888,
  );
  ui.Codec? codec;
  try {
    codec = await descriptor.instantiateCodec();
    final frame = await codec.getNextFrame();
    try {
      final data = await frame.image.toByteData(format: ui.ImageByteFormat.png);
      return data!.buffer.asUint8List(data.offsetInBytes, data.lengthInBytes);
    } finally {
      frame.image.dispose();
    }
  } finally {
    codec?.dispose();
    descriptor.dispose();
    buffer.dispose();
  }
}

Uint8List _appendPngTextChunk(Uint8List png, int size) {
  // Append a standards-valid uncompressed tEXt chunk before IEND. This makes
  // an otherwise smooth synthetic screenshot exceed 20 MiB without a huge
  // checked-in fixture or arbitrary byte corruption. It specifically exercises
  // the Flutter preprocessing budget above the Rust reader's existing limit;
  // the separate tiny alpha fixture protects byte-preserving behavior.
  final payload = Uint8List(size);
  payload[0] = 120;
  payload[1] = 0;
  final chunk = Uint8List(12 + payload.length);
  final data = ByteData.sublistView(chunk);
  data.setUint32(0, payload.length, Endian.big);
  chunk.setRange(4, 8, [116, 69, 88, 116]); // tEXt
  chunk.setRange(8, chunk.length - 4, payload);
  data.setUint32(
    chunk.length - 4,
    _crc32(chunk, 4, chunk.length - 4),
    Endian.big,
  );
  final iend = png.length - 12;
  final output = Uint8List(png.length + chunk.length);
  output.setRange(0, iend, png);
  output.setRange(iend, iend + chunk.length, chunk);
  output.setRange(iend + chunk.length, output.length, png, iend);
  return output;
}

int _crc32(Uint8List bytes, int start, int end) {
  var crc = 0xffffffff;
  for (var i = start; i < end; i++) {
    crc ^= bytes[i];
    for (var bit = 0; bit < 8; bit++) {
      crc = (crc & 1) == 1 ? (crc >> 1) ^ 0xedb88320 : crc >> 1;
    }
  }
  return (crc ^ 0xffffffff) & 0xffffffff;
}

Future<(int, int, int)> _decode(Uint8List bytes, int x, int y) async {
  final buffer = await ui.ImmutableBuffer.fromUint8List(bytes);
  ui.Codec? codec;
  try {
    codec = await ui.instantiateImageCodecWithSize(buffer);
    final frame = await codec.getNextFrame();
    try {
      final data = await frame.image.toByteData(
        format: ui.ImageByteFormat.rawRgba,
      );
      final at = (y * frame.image.width + x) * 4;
      return (frame.image.width, frame.image.height, data!.getUint8(at + 3));
    } finally {
      frame.image.dispose();
    }
  } finally {
    codec?.dispose();
  }
}

void main() {
  TestWidgetsFlutterBinding.ensureInitialized();

  test('小型透明 PNG 校验后仍使用原始编码字节', () async {
    final original = await _png(
      width: 2,
      height: 2,
      alphaAt: (x, y) => x == 0 && y == 0 ? 63 : 255,
    );
    final result = await preprocessClipboardImage(original);
    expect(identical(result, original), isTrue);
    expect((await _decode(result, 0, 0)).$3, 63);
  });

  test('大图以透明 PNG 等比缩小并优先达到软体积目标', () async {
    final source = await _png(
      width: 3000,
      height: 2000,
      alphaAt: (x, y) => 100 + ((x + y) % 156),
    );
    final oversized = _appendPngTextChunk(source, 21 * 1024 * 1024);
    expect(oversized.length, greaterThan(20 * 1024 * 1024));
    expect(oversized.length, greaterThan(clipboardImageSoftLimitBytes));
    final result = await preprocessClipboardImage(oversized);
    expect(result.length, lessThanOrEqualTo(clipboardImageSoftLimitBytes));
    expect(result.length, lessThanOrEqualTo(oversized.length));
    expect(result.take(8), [137, 80, 78, 71, 13, 10, 26, 10]);
    final (width, height, alpha) = await _decode(result, 0, 0);
    expect(width, 2560);
    expect(height, 1707);
    expect(alpha, lessThan(255));
  });

  test('超过编码输入安全上限时明确失败', () async {
    await expectLater(
      preprocessClipboardImage(Uint8List(clipboardImageMaxEncodedBytes + 1)),
      throwsA(isA<ClipboardImageProcessingException>()),
    );
  });

  test('同一草稿不重复排队，其他草稿等待互不阻塞', () async {
    final gate = Completer<void>();
    var calls = 0;
    final first = ClipboardImageWork.run('thread:a', () async {
      calls++;
      await gate.future;
    });
    final duplicate = ClipboardImageWork.run('thread:a', () async {
      calls++;
    });
    var submitted = false;
    final pendingSubmit = ClipboardImageWork.wait('thread:a').then((ready) {
      submitted = ready;
    });
    var otherFinished = false;
    await ClipboardImageWork.run('thread:b', () async {
      otherFinished = true;
    });
    expect(identical(first, duplicate), isTrue);
    expect(calls, 1);
    expect(otherFinished, isTrue);
    expect(submitted, isFalse);
    gate.complete();
    await first;
    await pendingSubmit;
    expect(submitted, isTrue);
    await ClipboardImageWork.wait('thread:a');
    ClipboardImageWork.markFailed('thread:failed');
    expect(await ClipboardImageWork.wait('thread:failed'), isFalse);
  });

  test('全应用图片槽拒绝跨草稿并发，提交等待 payload 且忙后可重试', () async {
    final releaseCodecAndResources = Completer<void>();
    final draftAttachments = <Uint8List>[];
    List<Uint8List>? submittedAttachments;

    final imagePaste = ClipboardImageWork.run('thread:image', () async {
      final processed = await ClipboardImageWork.processImage(() async {
        await releaseCodecAndResources.future;
        // Represents PNG bytes returned only after the codec and its resources
        // have been disposed by the processing operation.
        return Uint8List.fromList([137, 80, 78, 71]);
      });
      draftAttachments.add(processed);
    });
    final submit = ClipboardImageWork.submitAfterPending(
      'thread:image',
      () async {
        submittedAttachments = List.of(draftAttachments);
      },
    );

    expect(submittedAttachments, isNull);
    await ClipboardImageWork.run('thread:busy', () async {
      try {
        await ClipboardImageWork.processImage(
          () async => Uint8List.fromList([1]),
        );
      } catch (error) {
        ClipboardImageWork.markFailed('thread:busy');
        expect(error, isA<ClipboardImageProcessingException>());
      }
    });
    var busyDraftSubmitted = false;
    await ClipboardImageWork.submitAfterPending('thread:busy', () async {
      busyDraftSubmitted = true;
    });
    expect(busyDraftSubmitted, isFalse);

    var unrelatedTextSubmitted = false;
    await ClipboardImageWork.submitAfterPending('thread:text-only', () async {
      unrelatedTextSubmitted = true;
    });
    expect(unrelatedTextSubmitted, isTrue);
    expect(submittedAttachments, isNull);

    releaseCodecAndResources.complete();
    await imagePaste;
    await submit;
    expect(submittedAttachments, hasLength(1));
    expect(submittedAttachments!.single, [137, 80, 78, 71]);

    // The single app-wide slot is freed even after a competing request failed.
    expect(
      await ClipboardImageWork.processImage(
        () async => Uint8List.fromList([2]),
      ),
      [2],
    );

    // Native existing/new and ACP existing/new all share this exact
    // submission barrier; assert their distinct draft keys carry the staged
    // image into the committed payload only after pending work resolves.
    for (final key in const [
      'thread:native-existing',
      'start:native-new',
      'thread:acp-existing',
      'start:acp-new',
    ]) {
      final gate = Completer<void>();
      final attachments = <Uint8List>[];
      List<Uint8List>? committed;
      final paste = ClipboardImageWork.run(key, () async {
        final encoded = await ClipboardImageWork.processImage(() async {
          await gate.future;
          return Uint8List.fromList([key.length, 8, 9]);
        });
        attachments.add(encoded);
      });
      final commit = ClipboardImageWork.submitAfterPending(key, () async {
        committed = List.of(attachments);
      });
      expect(committed, isNull, reason: key);
      gate.complete();
      await paste;
      await commit;
      expect(committed, hasLength(1), reason: key);
      expect(committed!.single, [key.length, 8, 9], reason: key);
    }
  });
}

import 'dart:convert';
import 'dart:io';
import 'dart:ui' as ui;

import 'package:anywork/src/platform/clipboard_attachments.dart';
import 'package:anywork/src/platform/local_file_dialogs.dart';
import 'package:flutter/services.dart';
import 'package:flutter_test/flutter_test.dart';

Future<Object> _platformImage(Uint8List bytes) async {
  if (!Platform.isWindows) return bytes;
  // Pasteboard's Windows implementation receives a temporary file path.
  final directory = await Directory.systemTemp.createTemp('clipboard-test-');
  addTearDown(() => directory.delete(recursive: true));
  final image = File('${directory.path}/image');
  await image.writeAsBytes(bytes);
  return image.path;
}

void main() {
  const reader = SystemClipboardAttachmentReader();
  const channel = MethodChannel('pasteboard');
  const gifBase64 =
      'R0lGODdhAQABAIEAAB9/QQAAAAAAAAAAACwAAAAAAQABAAAIBAABBAQAOw==';

  testWidgets('文件优先于图片，整批路径与名称原样交付', (tester) async {
    const paths = ['/clipboard/项目说明.txt', '/clipboard/diagram.png'];
    tester.binding.defaultBinaryMessenger.setMockMethodCallHandler(channel, (
      call,
    ) async {
      if (call.method == 'files') return paths;
      throw StateError('Files must take precedence over image reads.');
    });
    addTearDown(
      () => tester.binding.defaultBinaryMessenger.setMockMethodCallHandler(
        channel,
        null,
      ),
    );
    final result = await reader.read() as ClipboardAttachmentFiles;
    expect(result.paths, paths);
  });

  testWidgets('没有文件时原样交付图片编码字节', (tester) async {
    tester.binding.defaultBinaryMessenger.setMockMethodCallHandler(
      channel,
      (call) async => switch (call.method) {
        'files' => <String>[],
        'image' => await _platformImage(base64Decode(gifBase64)),
        _ => throw StateError('Unexpected clipboard method: ${call.method}'),
      },
    );
    addTearDown(
      () => tester.binding.defaultBinaryMessenger.setMockMethodCallHandler(
        channel,
        null,
      ),
    );
    final result = await tester.runAsync(reader.read);
    final bytes = (result as ClipboardAttachmentImage).encodedBytes;
    expect(bytes, base64Decode(gifBase64));
    await tester.runAsync(() async {
      final codec = await ui.instantiateImageCodec(bytes);
      try {
        final frame = await codec.getNextFrame();
        try {
          expect((frame.image.width, frame.image.height), (1, 1));
        } finally {
          frame.image.dispose();
        }
      } finally {
        codec.dispose();
      }
    });
  });

  testWidgets('空剪贴板交回文本动作，读取失败传播且添加时不解码图片', (tester) async {
    Object? image;
    var failFiles = false;
    tester.binding.defaultBinaryMessenger.setMockMethodCallHandler(channel, (
      call,
    ) async {
      if (call.method == 'files') {
        if (failFiles) throw PlatformException(code: 'clipboard-unavailable');
        return <String>[];
      }
      if (call.method == 'image') {
        final value = image;
        return value is Uint8List ? await _platformImage(value) : value;
      }
      throw StateError('Unexpected clipboard method: ${call.method}');
    });
    addTearDown(
      () => tester.binding.defaultBinaryMessenger.setMockMethodCallHandler(
        channel,
        null,
      ),
    );
    expect(await reader.read(), isNull);
    image = Uint8List(0);
    expect(await tester.runAsync(reader.read), isNull);
    failFiles = true;
    await expectLater(reader.read(), throwsA(isA<PlatformException>()));
    failFiles = false;
    image = Uint8List.fromList([1, 2, 3]);
    final result = await tester.runAsync(reader.read);
    expect((result as ClipboardAttachmentImage).encodedBytes, [1, 2, 3]);
  });

  testWidgets(
    'copyLocalFileToClipboard validates path, active state and platform failures',
    (tester) async {
      final dir = await tester.runAsync(
        () => Directory.systemTemp.createTemp('copy-file-test-'),
      );
      addTearDown(() => dir!.delete(recursive: true));
      final file = File('${dir!.path}/report.pdf');
      await tester.runAsync(() => file.writeAsString('pdf-body'));

      final calls = <List<Object?>>[];
      var failWrite = false;
      tester.binding.defaultBinaryMessenger.setMockMethodCallHandler(channel, (
        call,
      ) async {
        if (call.method == 'writeFiles') {
          calls.add((call.arguments as List).cast<Object?>());
          if (failWrite) throw PlatformException(code: 'clipboard-denied');
          return true;
        }
        throw StateError('Unexpected clipboard method: ${call.method}');
      });
      addTearDown(
        () => tester.binding.defaultBinaryMessenger.setMockMethodCallHandler(
          channel,
          null,
        ),
      );

      expect(
        await tester.runAsync(
          () => copyLocalFileToClipboard(file.path, isActive: () => false),
        ),
        isFalse,
      );
      expect(calls, isEmpty);

      await tester.runAsync(
        () => expectLater(
          copyLocalFileToClipboard('relative.pdf', isActive: () => true),
          throwsA(isA<StateError>()),
        ),
      );
      await tester.runAsync(
        () => expectLater(
          copyLocalFileToClipboard(
            '${dir.path}/missing.pdf',
            isActive: () => true,
          ),
          throwsA(isA<StateError>()),
        ),
      );
      expect(calls, isEmpty);

      expect(
        await tester.runAsync(
          () => copyLocalFileToClipboard(file.path, isActive: () => true),
        ),
        isTrue,
      );
      expect(calls, [
        [file.path],
      ]);

      failWrite = true;
      await tester.runAsync(
        () => expectLater(
          copyLocalFileToClipboard(file.path, isActive: () => true),
          throwsA(isA<StateError>()),
        ),
      );

      expect(calls, [
        [file.path],
        [file.path],
      ]);
    },
  );
}

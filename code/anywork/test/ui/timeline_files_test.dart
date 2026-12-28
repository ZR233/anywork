import 'dart:async';
import 'dart:convert';
import 'dart:io';
import 'dart:ui' as ui;

import 'package:anywork/src/app/theme/material3_theme.dart';
import 'package:anywork/src/domain/timeline_file_download.dart';
import 'package:anywork/src/features/conversation/timeline/connectors/file_reading_panel.dart';
import 'package:anywork/src/features/conversation/timeline/connectors/timeline_file_download.dart';
import 'package:anywork/src/features/conversation/timeline/connectors/timeline_media_connector.dart';
import 'package:anywork/src/features/conversation/timeline/state/chat_item_presentation.dart';
import 'package:anywork/src/features/conversation/timeline/widgets/timeline_resource_reader.dart';
import 'package:anywork/src/features/conversation/timeline/state/timeline_display_unit.dart';
import 'package:anywork/src/features/conversation/timeline/state/timeline_file_presentation.dart';
import 'package:anywork/src/features/conversation/timeline/state/timeline_image_resources.dart';
import 'package:anywork/src/features/conversation/timeline/views/markdown_document_body.dart';
import 'package:anywork/src/features/conversation/timeline/views/plan_detail_view.dart';
import 'package:anywork/src/features/conversation/timeline/widgets/chat_item_view.dart';
import 'package:anywork/src/features/conversation/timeline/widgets/timeline_attachments_view.dart';
import 'package:anywork/src/features/conversation/timeline/widgets/timeline_image_view.dart';
import 'package:anywork/src/features/conversation/timeline/work_group/historical_work_member_view.dart';
import 'package:anywork/src/l10n/app_localizations.dart';
import 'package:anywork/src/shared/studio_markdown.dart';
import 'package:anywork/src/shared/widgets/attachment_display.dart';
import 'package:anywork/src/shared/widgets/attachment_lightbox.dart';
import 'package:anywork_client/desktop_files.dart';
import 'package:anywork_client/models.dart';
import 'package:flutter/gestures.dart';
import 'package:material_ui/material_ui.dart';
import 'package:flutter/services.dart';
import 'package:flutter_riverpod/flutter_riverpod.dart';
import 'package:flutter_test/flutter_test.dart';

import 'package:anywork/src/features/conversation/timeline/widgets/timeline_resource_range_view.dart';

import '../support/chat_fixtures.dart';
import '../support/pump_client_future.dart';

Map<String, Object?> readyFile(String id, String name, String origin) => {
  'status': 'ready',
  'filename': name,
  'modality': 'file',
  'resource': {'resourceId': id, 'bytes': 8, 'mediaType': 'text/markdown'},
  'origin': {'kind': origin, if (origin == 'local') 'path': '/workspace/$name'},
};

Map<String, Object?> deferredFile(String filename, int size) => {
  'status': 'deferred',
  'filename': filename,
  'target': {
    'canonicalPath': '/workspace/$filename',
    'size': size,
    'modifiedAt': null,
    'executorInstance': 'executor-instance',
    'workspaceRoot': '/workspace',
    'workspaceBinding': null,
    'hostWorkspaceAccess': true,
  },
};

Map<String, Object?> fileDisplayPayload(List<Map<String, Object?>> files) => {
  'caption': '交付文件',
  'files': files,
};

String artifacts(List<Map<String, Object?>> files) =>
    jsonEncode(fileDisplayPayload(files));

ChatItemPresentation fileItem(
  String receipts, {
  ResourceContentRef? reference,
  String arguments = '{"files":[]}',
}) {
  final payload = jsonDecode(receipts) as Map<String, Object?>;
  return ChatItemPresentation.decodePayloadJson(
    'files-call',
    jsonEncode({
      'contract': 'anywork.event/3',
      'meta': {
        'tool': {'callId': 'files-call', 'name': 'show_files'},
      },
      'type': 'tool',
      'head': const {'status': 'succeeded'},
      'arguments': arguments,
      'data': const {
        'invocation': {'presentationContract': 'builtin.show_files@1'},
        'state': {'kind': 'succeeded'},
      },
      ...payload,
      if (reference != null) ...{'caption': resourceFields(reference)},
    }),
  );
}

ResourceContentRef fileReference(String id, String content) =>
    ResourceContentRef(
      resourceId: id,
      bytes: utf8.encode(content).length,
      mediaType: 'text/plain',
    );

TimelineFilesPresentation decodeFiles(String text) {
  final payload = jsonDecode(text);
  if (payload is! Map<String, Object?>) {
    throw const FormatException('expected a file payload');
  }
  return TimelineFilesPresentation.fromPayload(payload);
}

ResourceWindow receiptWindow(String receipt) => ResourceWindow(
  offset: 0,
  text: receipt,
  totalBytes: utf8.encode(receipt).length,
  eof: true,
);

Widget app(Widget child) => ProviderScope(
  child: MaterialApp(
    theme: pureStudioTheme(locale: const Locale('zh')),
    locale: const Locale('zh'),
    localizationsDelegates: [
      AppLocalizations.delegate,
      ...GlobalMaterialLocalizations.delegates,
    ],
    supportedLocales: AppLocalizations.supportedLocales,
    home: Scaffold(body: child),
  ),
);

class _Download implements TimelineFileDownload {
  final written = StreamController<int>();
  final result = Completer<void>();
  final cleanup = Completer<void>();
  int pauses = 0;
  int resumes = 0;
  int stops = 0;

  @override
  Stream<int> get progress => written.stream;

  @override
  Future<void> get finished => result.future;

  @override
  Future<void> pause() async => pauses++;

  @override
  Future<void> resume() async => resumes++;

  @override
  Future<void> stop() {
    stops++;
    return cleanup.future;
  }

  void close() => unawaited(written.close());
}

Finder _downloadButton(String label) => find.byWidgetPredicate(
  (widget) => widget is IconButton && widget.tooltip == label,
);

Future<void> _waitForLocalFileCall(
  WidgetTester tester,
  String path,
  Completer<void> called,
  String stage,
) async {
  final deadline = Stopwatch()..start();
  while (!called.isCompleted && deadline.elapsed < const Duration(seconds: 2)) {
    await tester.runAsync(() => File(path).exists());
    await tester.pump();
  }
  if (!called.isCompleted) {
    fail('Platform call did not arrive: $stage');
  }
}

void main() {
  testWidgets(
    'late image decoder failure stays local and offers explicit retry',
    (tester) async {
      const attachment = ThreadAttachmentView(
        id: 'corrupt-image',
        modality: AttachmentModalityView.image,
        mediaType: 'image/png',
        byteSize: 3,
        filename: 'broken.png',
      );
      var retries = 0;
      await tester.pumpWidget(
        app(
          TimelineAttachmentsView(
            attachments: const [attachment],
            imageBuilder: (value) => TimelineImageView(
              itemId: 'file-call',
              attachment: value,
              isTool: true,
              active: true,
              imageIdentity: 'corrupt-image',
              bytes: Uint8List.fromList([1, 2, 3]),
              onRetry: () => retries++,
            ),
          ),
        ),
      );
      await pumpClientUntil(
        tester,
        () => find.text('图片解码失败，重试').evaluate().isNotEmpty,
        'image decoder failure',
      );
      await tester.tap(find.text('图片解码失败，重试'));
      expect(retries, 1);
      expect(find.text('broken.png'), findsOneWidget);
      expect(tester.takeException(), isNull);
    },
  );

  test(
    'direct fileDisplay receipt preserves order, failures and source authority',
    () {
      final value = decodeFiles(
        artifacts([
          readyFile('a', 'first.md', 'remote'),
          {
            'status': 'failed',
            'filename': 'missing.zip',
            'message': 'permission denied',
          },
          readyFile('b', 'last.MARKDOWN', 'local'),
        ]),
      );
      expect(value.files.map((file) => file.filename), [
        'first.md',
        'missing.zip',
        'last.MARKDOWN',
      ]);
      expect(value.files.first.localPath, isNull);
      expect(value.files[1].error, 'permission denied');
      expect(value.files.last.localPath, '/workspace/last.MARKDOWN');
      expect(value.files.last.isMarkdown, isTrue);
      expect(value.files.first.attachment!.id, 'a');
      expect(() => decodeFiles('[]'), throwsFormatException);
      expect(
        () => decodeFiles(
          jsonEncode([
            {'fileDisplay': 'not-an-object'},
          ]),
        ),
        throwsFormatException,
      );
      expect(
        () => decodeFiles(
          jsonEncode([
            fileDisplayPayload([readyFile('a', 'a.md', 'archive')]),
            fileDisplayPayload([readyFile('b', 'b.md', 'archive')]),
          ]),
        ),
        throwsFormatException,
      );
      expect(
        () => decodeFiles(
          jsonEncode([
            {
              'kind': 'opaque',
              'payload': {
                'format': 'pl.tool.files',
                'version': 2,
                'content': jsonEncode({'caption': '旧格式', 'files': []}),
              },
            },
          ]),
        ),
        throwsFormatException,
      );
      final invalid = readyFile('c', 'invalid.md', 'local');
      invalid['origin'] = {'kind': 'local', 'path': 'relative.md'};
      expect(() => decodeFiles(artifacts([invalid])), throwsFormatException);
    },
  );

  test('receipt accepts deferred size and HTTPS-image descriptor in original order', () {
    final entries = [
      readyFile('a', 'first.md', 'archive'),
      deferredFile('large.tar', 360),
      {
        'status': 'networkImage',
        'filename': 'image.png',
        'url': 'https://example.invalid/image.png',
      },
      {'status': 'failed', 'filename': 'missing.zip', 'message': 'denied'},
    ];
    final files = decodeFiles(artifacts(entries)).files;
    expect(files.map((file) => file.filename), [
      'first.md',
      'large.tar',
      'image.png',
      'missing.zip',
    ]);
    expect(files.map((file) => file.attachment?.id), ['a', null, null, null]);
    expect(files[1].deferredSize, 360);
    expect(files[1].localPath, isNull);
    expect(files[1].origin, TimelineFileOrigin.remote);
    expect(files[1].deferredPath, '/workspace/large.tar');
    expect(files[2].networkImageUrl, 'https://example.invalid/image.png');
    expect(files[3].error, 'denied');
    expect(
      () => decodeFiles(artifacts([deferredFile('invalid.tar', -1)])),
      throwsFormatException,
    );
  });

  test(
    'Rust production receipt parses all file states and deferred target fields',
    () {
      final artifacts = jsonDecode(
        File('test/fixtures/file_display_rust.json').readAsStringSync(),
      );
      final receipt = TimelineFilesPresentation.fromPayload(
        (artifacts as List).single['fileDisplay'] as Map<String, Object?>,
      );
      expect(receipt.caption, '交付文件');
      expect(receipt.files.map((file) => file.filename), [
        'first.md',
        'download.tar',
        'image.png',
        'network-image',
      ]);

      final ready = receipt.files[0];
      expect(ready.attachment, isNotNull);
      expect(ready.attachment!.modality, AttachmentModalityView.file);
      expect(ready.origin, TimelineFileOrigin.local);
      expect(ready.localPath, startsWith('/tmp/'));

      final deferred = receipt.files[1];
      expect(deferred.deferredSize, 360);
      expect(deferred.localPath, isNull);
      final artifact =
          (artifacts as List<Object?>).single as Map<String, Object?>;
      final fileDisplay = artifact['fileDisplay'] as Map<String, Object?>;
      final entries = fileDisplay['files'] as List<Object?>;
      final deferredSource = entries[1] as Map<String, Object?>;
      final target = deferredSource['target'] as Map<String, Object?>;
      expect(deferred.origin, TimelineFileOrigin.remote);
      expect(deferred.deferredPath, target['canonicalPath']);
      expect(deferredSource['status'], 'deferred');
      expect(deferredSource['filename'], deferred.filename);
      expect(target['canonicalPath'], startsWith('/tmp/'));
      expect(target['size'], deferred.deferredSize);
      expect(target['modifiedAt'], isA<int>());
      expect(target['executorInstance'], isA<String>());
      expect(target['workspaceRoot'], startsWith('/tmp/'));
      expect(target['workspaceBinding'], isA<String>());
      expect(target['hostWorkspaceAccess'], isA<bool>());

      expect(
        receipt.files[2].networkImageUrl,
        'https://example.invalid/image.png',
      );
      expect(
        receipt.files[3].error,
        'network image URL requires HTTPS, a host and no credentials',
      );
    },
  );

  testWidgets(
    'download picks a destination first, retains progress and waits for file commit',
    (tester) async {
      const channel = MethodChannel('io.github.zr233.anywork/file_dialogs');
      final messenger = tester.binding.defaultBinaryMessenger;
      addTearDown(() => messenger.setMockMethodCallHandler(channel, null));
      final choices = [for (var i = 0; i < 3; i++) Completer<String?>()];
      var chosen = 0;
      final name = 'long-deferred-release-archive.tar.gz';
      messenger.setMockMethodCallHandler(channel, (call) {
        expect(call.method, 'saveFile');
        expect(call.arguments, name);
        return choices[chosen++].future;
      });
      final downloads = <_Download>[];
      addTearDown(() {
        for (final download in downloads) {
          download.close();
        }
      });
      final resources = TimelineImageResources(threadId: 'thread');
      addTearDown(resources.release);
      final receipt = artifacts([
        readyFile('a', 'first.md', 'archive'),
        {
          'status': 'failed',
          'filename': 'missing.tgz',
          'message': 'Unavailable',
        },
        deferredFile(name, 800),
      ]);
      TimelineFileDownload start({
        required String itemId,
        required int index,
        required String destination,
      }) {
        expect(
          (itemId, index, destination),
          ('call:files-call', 2, '/picked/renamed.tar.gz'),
        );
        final download = _Download();
        downloads.add(download);
        return download;
      }

      Widget scene(ChatItemPresentation item) => app(
        TimelineFileDownloadScope(
          start: start,
          child: TimelineAttachmentsConnector(
            item: item,
            resources: resources,
            readAttachment: (_) async =>
                throw StateError('must not read archived bytes'),
            isActive: () => true,
          ),
        ),
      );
      final item = fileItem(receipt);
      await tester.pumpWidget(scene(item));
      expect(find.byTooltip(name), findsOneWidget);
      expect(tester.widget<Text>(find.text(name)).maxLines, 1);
      expect(find.text('无内置预览'), findsNothing);

      final row = find
          .ancestor(of: find.text(name), matching: find.byType(InkWell))
          .first;
      final indicator = find.descendant(
        of: row,
        matching: find.byIcon(Icons.download_outlined),
      );
      expect(indicator, findsOneWidget);
      expect(
        find.descendant(of: row, matching: _downloadButton('下载')),
        findsNothing,
      );
      expect(
        find.descendant(of: row, matching: find.byTooltip('更多操作')),
        findsOneWidget,
      );
      expect(tester.widget<InkWell>(row).onTap, isNotNull);
      await tester.tap(indicator);
      await tester.pump();
      expect(tester.widget<InkWell>(row).onTap, isNull);
      expect(downloads, isEmpty);
      choices[0].complete(null);
      await pumpClientUntil(
        tester,
        () => tester.widget<InkWell>(row).onTap != null,
        'native chooser cancellation restores download',
      );
      expect(downloads, isEmpty);
      expect(tester.widget<InkWell>(row).onTap, isNotNull);

      await tester.tap(indicator);
      choices[1].complete('/picked/renamed.tar.gz');
      await pumpClientUntil(
        tester,
        () => downloads.isNotEmpty,
        'native chooser starts transfer',
      );
      final first = downloads.single;
      first.written.add(200);
      await tester.pump();
      final progress = find.byType(LinearProgressIndicator);
      expect(tester.widget<LinearProgressIndicator>(progress).value, 0.25);
      expect(find.text('25%'), findsOneWidget);
      final updated = fileItem(receipt, arguments: '{"files":["unchanged"]}');
      expect(updated.raw, isNot(item.raw));
      await tester.pumpWidget(scene(updated));
      expect(find.text(name), findsOneWidget);
      expect(find.text('25%'), findsOneWidget);
      expect(first.stops, 0);
      await tester.tap(find.byTooltip('暂停下载'));
      await tester.pump();
      expect(first.pauses, 1);
      expect(tester.widget<LinearProgressIndicator>(progress).value, 0.25);
      expect(find.text('已暂停 · 25%'), findsOneWidget);
      await tester.tap(find.byTooltip('继续下载'));
      await tester.pump();
      expect(first.resumes, 1);
      first.written.add(800);
      await tester.pump();
      expect(tester.widget<LinearProgressIndicator>(progress).value, 1);
      expect(find.byTooltip('下载完成'), findsNothing);
      first.result.completeError(StateError('disk full'));
      await tester.pump();
      expect(find.textContaining('disk full'), findsOneWidget);

      await tester.tap(indicator);
      choices[2].complete('/picked/renamed.tar.gz');
      await pumpClientUntil(
        tester,
        () => downloads.length == 2,
        'native chooser starts retry',
      );
      expect(downloads, hasLength(2));
      expect(find.textContaining('disk full'), findsNothing);
      downloads.last.result.complete();
      await tester.pump();
      expect(find.byTooltip('下载完成'), findsOneWidget);
      expect(find.byTooltip('定位已保存副本'), findsOneWidget);
      expect(find.byTooltip('用默认程序打开'), findsNothing);
      await tester.tap(find.text(name));
      await tester.pump();
      expect(downloads, hasLength(2));
      await tester.tap(find.byTooltip('更多操作'));
      await tester.pumpAndSettle();
      expect(find.text('打开已保存副本'), findsOneWidget);
      expect(find.text('定位已保存副本'), findsOneWidget);
      expect(find.text('另存为'), findsOneWidget);
      expect(find.text('复制远程路径'), findsOneWidget);
      expect(find.text('用默认程序打开'), findsNothing);
      expect(find.text('以本地副本打开'), findsNothing);
      expect(find.text('复制文件'), findsNothing);
      expect(first.stops, 0);
      expect(downloads.last.stops, 0);
    },
  );

  testWidgets(
    'stop awaits cleanup and scope replacement retires choices and transfers',
    (tester) async {
      final resources = TimelineImageResources(threadId: 'thread');
      addTearDown(resources.release);
      final item = fileItem(artifacts([deferredFile('remote.zip', 600)]));
      final retired = _Download();
      final current = _Download();
      final disposed = _Download();
      final lateChoice = Completer<String?>();
      addTearDown(retired.close);
      addTearDown(current.close);
      addTearDown(disposed.close);
      var selections = 0;
      var oldStarts = 0;
      TimelineFileDownload startOld({
        required String itemId,
        required int index,
        required String destination,
      }) {
        oldStarts++;
        return retired;
      }

      var newStarts = 0;
      TimelineFileDownload startNew({
        required String itemId,
        required int index,
        required String destination,
      }) => newStarts++ == 0 ? current : disposed;

      Future<String?> pick(String _) async =>
          ++selections == 2 ? lateChoice.future : '/picked/remote.zip';
      Widget scene(TimelineFileDownloadStart start) => app(
        TimelineFileDownloadScope(
          start: start,
          pickSavePath: pick,
          child: TimelineAttachmentsConnector(
            item: item,
            resources: resources,
            readAttachment: null,
            isActive: () => true,
          ),
        ),
      );

      await tester.pumpWidget(scene(startOld));
      await tester.sendKeyEvent(LogicalKeyboardKey.tab);
      await tester.pump();
      await tester.sendKeyEvent(LogicalKeyboardKey.enter);
      await tester.pump();
      expect(
        oldStarts,
        1,
        reason:
            'the archive row primary download action is keyboard actionable',
      );
      await tester.pumpWidget(scene(startNew));
      expect(retired.stops, 1);
      retired.result.completeError(StateError('stale transfer'));
      retired.cleanup.complete();
      await tester.pump();
      expect(find.textContaining('stale transfer'), findsNothing);

      await tester.tap(find.byIcon(Icons.download_outlined));
      await tester.pump();
      await tester.pumpWidget(scene(startOld));
      lateChoice.complete('/picked/must-not-start.zip');
      await tester.pump();
      expect(oldStarts, 1);
      expect(newStarts, 0);

      await tester.pumpWidget(scene(startNew));
      await tester.tap(find.byIcon(Icons.download_outlined));
      await tester.pump();
      await tester.tap(find.byTooltip('停止下载'));
      current.result.completeError(StateError('expected cancellation'));
      await tester.pump();
      expect(current.stops, 1);
      expect(find.byTooltip('下载'), findsNothing);
      expect(
        tester.widget<IconButton>(_downloadButton('停止下载')).onPressed,
        isNull,
      );
      current.cleanup.complete();
      await tester.pump();
      expect(find.textContaining('expected cancellation'), findsNothing);

      await tester.tap(find.byTooltip('下载'));
      await tester.pump();
      await tester.pumpWidget(const SizedBox());
      expect(disposed.stops, 1);
      disposed.result.completeError(StateError('disposed'));
      disposed.cleanup.complete();
      await tester.pump();
      expect(tester.takeException(), isNull);
    },
  );

  testWidgets(
    'HTTPS images start loading directly and explicit image opens zoom',
    (tester) async {
      const url = 'https://example.invalid/large-photo.png';
      const badUrl = 'https://example.invalid/missing-photo.png';
      final cache = PaintingBinding.instance.imageCache;
      final frame = Completer<ImageInfo>();
      final failure = Completer<ImageInfo>();
      cache.putIfAbsent(
        const NetworkImage(url),
        () => OneFrameImageStreamCompleter(frame.future),
      );
      cache.putIfAbsent(
        const NetworkImage(badUrl),
        () => OneFrameImageStreamCompleter(failure.future),
      );
      addTearDown(() {
        cache.evict(const NetworkImage(url));
        cache.evict(const NetworkImage(badUrl));
      });
      final resources = TimelineImageResources(threadId: 'thread');
      addTearDown(resources.release);
      await tester.pumpWidget(
        app(
          Column(
            children: [
              TimelineAttachmentsConnector(
                item: fileItem(
                  artifacts([
                    {
                      'status': 'networkImage',
                      'filename': 'large-photo.png',
                      'url': url,
                    },
                    {
                      'status': 'networkImage',
                      'filename': 'unsafe.png',
                      'url': 'http://example.invalid/unsafe.png',
                    },
                  ]),
                ),
                resources: resources,
                readAttachment: null,
                isActive: () => true,
              ),
              const TimelineRemoteImageConnector(url: badUrl),
            ],
          ),
        ),
      );
      expect(find.text('正在加载图片'), findsNWidgets(2));
      expect(find.text('无法加载此外部图片。'), findsOneWidget);
      final recorder = ui.PictureRecorder();
      ui.Canvas(recorder).drawColor(const Color(0xff336677), ui.BlendMode.src);
      final drawing = recorder.endRecording();
      frame.complete(ImageInfo(image: drawing.toImageSync(20, 10)));
      drawing.dispose();
      failure.completeError(StateError('image missing'));
      await tester.pumpAndSettle();
      expect(find.text('正在加载图片'), findsNothing);
      expect(find.text('无法加载此图片。'), findsOneWidget);
      await tester.tap(find.image(const NetworkImage(url)));
      await tester.pumpAndSettle();
      expect(find.byType(InteractiveViewer), findsOneWidget);
    },
  );

  test('opaque content rejects non-string values and malformed JSON', () {
    for (final content in <Object?>[
      {'caption': '不能兼容对象封装', 'files': <Object?>[]},
      null,
      42,
      '{"files":',
    ]) {
      final text = jsonEncode([
        {
          'kind': 'opaque',
          'payload': {
            'format': 'pl.tool.files',
            'version': 1,
            'content': content,
          },
        },
      ]);
      expect(
        () => decodeFiles(text),
        throwsFormatException,
        reason: 'content 必须是有效的 JSON 字符串，不接受其他类型：$content',
      );
    }
  });

  testWidgets(
    'file receipt renders mixed rows without generic JSON or binary reads',
    (tester) async {
      final resources = TimelineImageResources(threadId: 'thread');
      addTearDown(resources.release);
      var reads = 0;
      FileReadingRequest? opened;
      final item = fileItem(
        artifacts([
          readyFile('a', 'notes.md', 'archive'),
          {
            'status': 'failed',
            'filename': 'missing.pdf',
            'message': 'file missing',
          },
          readyFile('b', 'report.pdf', 'remote'),
        ]),
      );
      await tester.pumpWidget(
        app(
          FileReadingScope(
            onOpen: (request) => opened = request,
            child: SizedBox(
              width: 320,
              child: ChatItemView(
                item: item,
                attachmentBuilder: (value) => TimelineAttachmentsConnector(
                  item: value,
                  resources: resources,
                  readAttachment: (_) async {
                    reads++;
                    return Uint8List(0);
                  },
                  isActive: () => true,
                ),
              ),
            ),
          ),
        ),
      );
      expect(find.text('notes.md'), findsOneWidget);
      expect(find.text('file missing'), findsOneWidget);
      expect(find.text('report.pdf'), findsOneWidget);
      expect(find.textContaining('"files"'), findsNothing);
      expect(reads, 0);
      expect(
        tester.getTopLeft(find.text('report.pdf')).dy,
        greaterThan(tester.getBottomLeft(find.text('notes.md')).dy),
      );
      await tester.tap(find.byIcon(Icons.article_outlined));
      expect(opened!.filename, 'notes.md');
      expect(reads, 0, reason: 'opening emits a reading intent, not eager IO');
      expect(tester.takeException(), isNull);
    },
  );

  testWidgets(
    'historical show_files keeps the typed receipt when supplementary data is external',
    (tester) async {
      final resources = TimelineImageResources(threadId: 'thread');
      addTearDown(resources.release);
      const original = '# Original archived Markdown';
      for (final status in ['succeeded', 'failed']) {
        final payload = jsonEncode({
          'contract': 'anywork.event/3',
          'type': 'tool',
          'head': {'status': status},
          'meta': {
            'tool': {'callId': 'files-call', 'name': 'show_files'},
          },
          'data': {
            'invocation': {'presentationContract': 'builtin.show_files@1'},
            'state': {'kind': status},
          },
          'content': {
            'producerSource': resourceFields(
              fileReference('unrequested', 'a' * 5300),
            ),
          },
          ...fileDisplayPayload([
            readyFile('a', 'notes.md', 'archive'),
            {
              'status': 'failed',
              'filename': 'missing.pdf',
              'message': 'file missing',
            },
          ]),
        });
        final member = WorkGroupToolCall(
          id: 'call:files-call',
          seq: 5,
          callId: 'files-call',
          toolName: 'show_files',
          presentationContract: 'builtin.show_files@1',
          status: status,
          summary: 'show_files',
          payloadJson: payload,
        );
        FileReadingRequest? opened;
        ChatItemPresentation? shown;
        await tester.pumpWidget(
          app(
            FileReadingScope(
              onOpen: (request) => opened = request,
              child: SizedBox(
                width: 650,
                child: HistoricalWorkMemberView(
                  head: WorkMemberHead(
                    reference: 'member:$status',
                    id: member.id,
                    firstSeq: 5,
                    kind: ToolMemberHead(
                      callId: member.callId,
                      toolName: member.toolName,
                      status: status,
                      presentationContract: member.presentationContract,
                    ),
                  ),
                  read: (_, _, _) async => WorkMemberDetail(
                    member,
                    latest: WorkMemberStage(
                      seq: 5,
                      eventId: 'event',
                      contract: 'anywork.event/3',
                      payloadJson: payload,
                    ),
                  ),
                  initiallyExpanded: true,
                  isDisplayActive: () => true,
                  attachmentBuilder: (item) {
                    shown = item;
                    return TimelineAttachmentsConnector(
                      item: item,
                      resources: resources,
                      isActive: () => true,
                      readAttachment: (id) async {
                        expect(id, 'a');
                        return Uint8List.fromList(utf8.encode(original));
                      },
                    );
                  },
                ),
              ),
            ),
          ),
        );
        await pumpClientUntil(
          tester,
          () => find.text('notes.md').evaluate().isNotEmpty,
          'typed $status receipt',
        );
        expect(shown?.publicStatus, status);
        expect(
          shown?.body('producerSource')?.resource?.resourceId,
          'unrequested',
        );
        expect(find.text('file missing'), findsOneWidget);
        await tester.tap(find.byIcon(Icons.article_outlined));
        expect(opened?.filename, 'notes.md');
        await tester.pumpWidget(app(FileReadingPanel(request: opened!)));
        await pumpClientUntil(
          tester,
          () => find.byType(StudioMarkdown).evaluate().isNotEmpty,
          'archived Markdown',
        );
        expect(tester.takeException(), isNull);
      }
    },
  );

  for (final origin in ['local', 'remote', 'archive']) {
    testWidgets('$origin row exposes only authorized inline operations', (
      tester,
    ) async {
      final files = decodeFiles(
        artifacts([readyFile('a', 'notes.md', origin)]),
      );
      var saves = 0;
      var reveals = 0;
      var opensExternal = 0;
      var copiesFile = 0;
      var copiesPath = 0;
      await tester.pumpWidget(
        app(
          TimelineAttachmentsView(
            attachments: const [],
            files: files.files,
            imageBuilder: (_) => const SizedBox(),
            onSave: (_) => saves++,
            onReveal: (_) => reveals++,
            onOpenExternal: (_) => opensExternal++,
            onCopyFile: (_) => copiesFile++,
            onCopyPath: (_) => copiesPath++,
          ),
        ),
      );
      final saveTooltip = origin == 'local' ? '另存为' : '下载';
      expect(find.text('快照'), findsNothing);
      if (origin == 'local') {
        expect(find.byTooltip('打开所在文件夹'), findsOneWidget);
        expect(find.byTooltip('更多操作'), findsOneWidget);
        expect(find.byTooltip('用默认程序打开'), findsNothing);
        await tester.tap(find.text('notes.md'));
        await tester.pump();
        expect(opensExternal, 1);
        await tester.tap(find.byTooltip('更多操作'));
        await tester.pumpAndSettle();
        expect(find.text('用默认程序打开'), findsOneWidget);
        expect(find.text('打开所在文件夹'), findsOneWidget);
        expect(find.text('复制文件'), findsOneWidget);
        expect(find.text('复制本地路径'), findsOneWidget);
        await tester.tap(find.text(saveTooltip));
        await tester.pumpAndSettle();
        expect(opensExternal, 1);
        expect(saves, 1);
        expect(reveals, 0);
        expect(copiesFile, 0);
        expect(copiesPath, 0);
      } else {
        expect(find.byTooltip(saveTooltip), findsOneWidget);
        expect(find.byTooltip('打开所在文件夹'), findsNothing);
        expect(find.byTooltip('用默认程序打开'), findsNothing);
        expect(find.byTooltip('更多操作'), findsNothing);
        await tester.tap(find.byTooltip(saveTooltip));
        await tester.pump();
        expect(saves, 1);
        expect(reveals, 0);
        expect(opensExternal, 0);
        expect(copiesFile, 0);
        expect(copiesPath, 0);
      }
    });
  }

  testWidgets(
    'migrated receipt retries and survives unrelated envelope updates',
    (tester) async {
      const receipt = 'report.md';
      final reference = fileReference('receipt', receipt);
      final retry = Completer<ResourceWindow>();
      var count = 0;
      final identity = Object();
      Widget build({String itemId = "same"}) => app(
        TimelineResourceScope(
          reader: (
            generation: null,
            identity: identity,
            isActive: () => true,
            readResourceWindow:
                (actualReference, {required offset, required maxBytes}) {
                  expect(actualReference, reference.resourceId);
                  expect(offset, 0);
                  count++;
                  if (count == 1) {
                    return Future.error(StateError('read denied'));
                  }
                  return retry.future;
                },
          ),
          child: TimelineResourceRangeView(
            key: const ValueKey('same-range'),
            itemId: itemId,
            field: 'caption',
            label: 'Caption',
            resource: reference,
            disclosed: true,
          ),
        ),
      );
      await tester.pumpWidget(build());
      await pumpClientUntil(
        tester,
        () => find.textContaining('read denied').evaluate().isNotEmpty,
        'deferred receipt failure',
      );
      await tester.tap(
        find.widgetWithText(TextButton, '重试 · Bad state: read denied'),
      );
      await tester.pump();
      expect(count, 2);
      await tester.pumpWidget(build());
      expect(count, 2, reason: '相同不可变回执的重建不重启在途读取');
      retry.complete(receiptWindow(receipt));
      await tester.pump();
      expect(find.text('report.md'), findsOneWidget);

      await tester.pumpWidget(build());
      expect(find.text('report.md'), findsOneWidget);
      expect(find.byType(LinearProgressIndicator), findsNothing);
      expect(count, 2);
      expect(tester.takeException(), isNull);
    },
  );

  testWidgets(
    'new receipt and feed qualification retire reads before starting the next',
    (tester) async {
      final identity = Object();
      final receipts = [
        for (final name in ['old.md', 'retired.md', 'current.md']) name,
      ];
      final references = [
        for (final (index, receipt) in receipts.indexed)
          fileReference('receipt-$index', receipt),
      ];
      final windows = [for (final _ in receipts) Completer<ResourceWindow>()];
      final reads = <(int, String)>[];
      Widget scene(int index, int generation) => app(
        TimelineResourceScope(
          reader: (
            identity: identity,
            generation: generation,
            isActive: () => true,
            readResourceWindow:
                (reference, {required offset, required maxBytes}) {
                  reads.add((generation, reference));
                  return windows[references.indexWhere(
                        (candidate) => candidate.resourceId == reference,
                      )]
                      .future;
                },
          ),
          child: TimelineResourceRangeView(
            itemId: 'row',
            field: 'caption',
            label: 'Caption',
            resource: references[index],
            disclosed: true,
          ),
        ),
      );

      await tester.pumpWidget(scene(0, 1));
      await tester.pumpWidget(scene(1, 1));
      windows[0].complete(receiptWindow(receipts[0]));
      await tester.pump();
      expect(find.text('old.md'), findsNothing);
      expect(find.byType(LinearProgressIndicator), findsOneWidget);

      await tester.pumpWidget(scene(2, 2));
      expect(reads, [
        (1, references[0].resourceId),
        (1, references[1].resourceId),
        (2, references[2].resourceId),
      ]);
      windows[1].complete(receiptWindow(receipts[1]));
      await tester.pump();
      expect(find.text('retired.md'), findsNothing);
      expect(find.byType(LinearProgressIndicator), findsOneWidget);
      windows[2].complete(receiptWindow(receipts[2]));
      await tester.pump();
      expect(find.text('current.md'), findsOneWidget);
      expect(tester.takeException(), isNull);
    },
  );

  testWidgets(
    'a reopened work group reads again and ignores its closed generation',
    (tester) async {
      final group = TimelineExpansionIntent();
      addTearDown(group.dispose);
      final visible = Object();
      group.setBodyVisible(visible, true);
      const receipt = 'report.md';
      final reference = fileReference('receipt', receipt);
      final reads = <Completer<ResourceWindow>>[];
      await tester.pumpWidget(
        app(
          TimelineResourceScope(
            reader: (
              generation: null,
              identity: Object(),
              isActive: () => true,
              readResourceWindow:
                  (actual, {required offset, required maxBytes}) {
                    expect(actual, reference.resourceId);
                    final read = Completer<ResourceWindow>();
                    reads.add(read);
                    return read.future;
                  },
            ),
            child: TimelineGroupBodyIntent(
              intent: group,
              child: TimelineResourceRangeView(
                itemId: 'row',
                field: 'caption',
                label: 'Caption',
                resource: reference,
                disclosed: true,
              ),
            ),
          ),
        ),
      );
      expect(reads, hasLength(1));
      group.setBodyVisible(visible, false);
      reads.first.completeError(StateError('closed group'));
      await tester.pump();
      expect(reads, hasLength(1));
      expect(find.textContaining('closed group'), findsNothing);

      group.setBodyVisible(visible, true);
      await tester.pump();
      expect(reads, hasLength(2));
      reads.last.complete(receiptWindow(receipt));
      await tester.pump();
      expect(find.text('report.md'), findsOneWidget);
      expect(tester.takeException(), isNull);
    },
  );

  testWidgets('malformed inline receipt keeps the attachment error UI', (
    tester,
  ) async {
    final resources = TimelineImageResources(threadId: 'thread');
    addTearDown(resources.release);
    Widget scene(ChatItemPresentation item) => app(
      TimelineAttachmentsConnector(
        item: item,
        resources: resources,
        readAttachment: null,
        isActive: () => true,
      ),
    );
    final receipt = artifacts([readyFile('a', 'report.md', 'archive')]);
    await tester.pumpWidget(scene(fileItem(receipt)));
    expect(find.text('report.md'), findsOneWidget);
    await tester.pumpWidget(scene(fileItem('{"files":42}')));
    expect(find.text('report.md'), findsNothing);
    expect(find.textContaining('附件读取失败'), findsOneWidget);
    expect(find.text('重试'), findsOneWidget);
    expect(tester.takeException(), isNull);
  });

  testWidgets('Markdown switch, retry and close isolate late results', (
    tester,
  ) async {
    final first = Completer<Uint8List>();
    var currentReads = 0;
    FileReadingRequest request(String id, Future<Uint8List> Function() read) =>
        FileReadingRequest(
          identity: id,
          filename: '$id.md',
          readBytes: read,
          isActive: () => true,
        );
    Widget panel(FileReadingRequest value) =>
        app(FileReadingPanel(key: const ValueKey('panel'), request: value));
    await tester.pumpWidget(panel(request('old', () => first.future)));
    final current = request('new', () async {
      currentReads++;
      if (currentReads == 1) throw StateError('read unavailable');
      return Uint8List.fromList(utf8.encode('# Current document'));
    });
    await tester.pumpWidget(panel(current));
    await tester.pump();
    expect(find.textContaining('read unavailable'), findsOneWidget);
    await tester.tap(find.text('重试'));
    await tester.pump();
    await tester.pump();
    expect(find.textContaining('Current document'), findsWidgets);
    first.complete(
      Uint8List.fromList(utf8.encode('old result must not appear')),
    );
    await tester.pump();
    expect(find.textContaining('old result must not appear'), findsNothing);
    final closing = Completer<Uint8List>();
    await tester.pumpWidget(panel(request('closing', () => closing.future)));
    await tester.pumpWidget(app(const SizedBox()));
    closing.complete(Uint8List.fromList(utf8.encode('closed')));
    await tester.pump();
    expect(find.byType(FileReadingPanel), findsNothing);
    expect(tester.takeException(), isNull);
  });

  for (final plan in [false, true]) {
    testWidgets(
      '${plan ? 'Plan' : 'Markdown'} uses actual reading width and preserves copied code',
      (tester) async {
        const code =
            '  long_identifier_abcdefghijklmnopqrstuvwxyz0123456789_abcdefghijklmnopqrstuvwxyz();';
        const text = 'Before\n\n```dart\n$code\n```\n\nAfter';
        String? copied;
        final messenger =
            TestDefaultBinaryMessengerBinding.instance.defaultBinaryMessenger;
        messenger.setMockMethodCallHandler(SystemChannels.platform, (
          call,
        ) async {
          if (call.method == 'Clipboard.setData') {
            copied = (call.arguments as Map)['text'] as String;
          }
          return null;
        });
        addTearDown(
          () =>
              messenger.setMockMethodCallHandler(SystemChannels.platform, null),
        );
        Widget body() => StudioMarkdown(
          id: 'width-test',
          text: text,
          imageBuilder: (_, _) => const SizedBox(),
        );
        Widget view(double width) => app(
          Center(
            child: SizedBox(
              width: width,
              child: plan
                  ? PlanDetailView(identity: 'plan', body: body())
                  : FileDocumentView(identity: 'file', body: body()),
            ),
          ),
        );
        await tester.binding.setSurfaceSize(const Size(1200, 700));
        addTearDown(() => tester.binding.setSurfaceSize(null));
        await tester.pumpWidget(view(1100));
        await tester.pumpAndSettle();
        expect(
          tester.getSize(find.byType(StudioMarkdown)).width,
          closeTo(1052, 1),
        );
        await tester.pumpWidget(view(300));
        await tester.pumpAndSettle();
        expect(
          tester.getSize(find.byType(StudioMarkdown)).width,
          closeTo(260, 1),
        );
        expect(find.byType(MarkdownDocumentBody), findsOneWidget);
        expect(tester.takeException(), isNull);
        final selection = tester.state<SelectableRegionState>(
          find.byType(SelectableRegion),
        );
        selection.selectAll(SelectionChangedCause.keyboard);
        await tester.pump();
        selection.contextMenuButtonItems
            .firstWhere((item) => item.type == ContextMenuButtonType.copy)
            .onPressed!();
        await tester.pump();
        expect(copied, contains(code));
        expect(copied, isNot(contains('\u200b')));
      },
    );
  }

  testWidgets(
    'SSH deferred row always opens original after save and separates saved copy actions',
    (tester) async {
      const dialogs = MethodChannel('io.github.zr233.anywork/file_dialogs');
      final messenger = tester.binding.defaultBinaryMessenger;
      final dialogCalls = <(String, Object?)>[];
      final tempDir = await tester.runAsync(
        () => Directory.systemTemp.createTemp('ssh-deferred-saved-'),
      );
      addTearDown(() => tempDir!.delete(recursive: true));
      final savedFile = File('${tempDir!.path}/saved-report.pdf');
      await tester.runAsync(() => savedFile.writeAsString('saved'));
      final remoteOpenFile = File('${tempDir.path}/mounted-report.pdf');
      await tester.runAsync(() => remoteOpenFile.writeAsString('remote'));

      var dialogCalled = Completer<void>();
      messenger.setMockMethodCallHandler(dialogs, (call) async {
        dialogCalls.add((call.method, call.arguments));
        if (!dialogCalled.isCompleted) dialogCalled.complete();
        return null;
      });
      addTearDown(() => messenger.setMockMethodCallHandler(dialogs, null));

      final desktop = _FakeDesktopFiles(
        onAccess: (threadId, action, {path = '', base, receipt}) async =>
            DesktopFile(
              source: '/srv/docs/report.pdf',
              connection: 'conn-1',
              bytes: Uint8List(0),
              enabled: true,
              remote: true,
              path: remoteOpenFile.path,
            ),
      );
      final resources = TimelineImageResources(threadId: 'ssh-thread');
      addTearDown(resources.release);
      final item = fileItem(
        artifacts([
          readyFile('md', 'intro.md', 'archive'),
          deferredFile('report.pdf', 1200),
        ]),
      );
      final download = _Download();
      addTearDown(download.close);

      await tester.pumpWidget(
        app(
          TimelineFileDownloadScope(
            links: WorkspaceLinks(desktop, 'ssh-thread', () => true),
            pickSavePath: (_) async => savedFile.path,
            start: ({required itemId, required index, required destination}) =>
                download,
            child: TimelineAttachmentsConnector(
              item: item,
              resources: resources,
              readAttachment: null,
              isActive: () => true,
            ),
          ),
        ),
      );

      dialogCalled = Completer<void>();
      await tester.tap(find.text('report.pdf'));
      await _waitForLocalFileCall(
        tester,
        remoteOpenFile.path,
        dialogCalled,
        'open deferred SSH original',
      );
      await tester.pumpAndSettle();
      expect(desktop.calls.length, 1);
      expect(desktop.calls.single.$2, DesktopAction.open);
      expect(desktop.calls.single.$4, (itemId: 'call:files-call', index: 1));
      expect(dialogCalls, [('openFile', remoteOpenFile.path)]);

      await tester.tap(find.byTooltip('下载'));
      await tester.pump();
      download.result.complete();
      await tester.pumpAndSettle();
      expect(find.byTooltip('下载完成'), findsOneWidget);

      desktop.calls.clear();
      dialogCalls.clear();
      dialogCalled = Completer<void>();
      await tester.tap(find.text('report.pdf'));
      await _waitForLocalFileCall(
        tester,
        remoteOpenFile.path,
        dialogCalled,
        'open deferred SSH original after save',
      );
      await tester.pumpAndSettle();
      expect(desktop.calls.length, 1);
      expect(desktop.calls.single.$2, DesktopAction.open);
      expect(desktop.calls.single.$4, (itemId: 'call:files-call', index: 1));
      expect(dialogCalls, [('openFile', remoteOpenFile.path)]);

      desktop.calls.clear();
      dialogCalls.clear();
      await tester.tap(find.byTooltip('更多操作').last);
      await tester.pumpAndSettle();
      expect(find.text('打开已保存副本'), findsOneWidget);
      expect(find.text('定位已保存副本'), findsOneWidget);
      expect(find.text('另存为'), findsOneWidget);
      expect(find.text('复制文件'), findsOneWidget);
      expect(find.text('复制远程路径'), findsOneWidget);
      expect(find.text('以本地副本打开'), findsOneWidget);
      dialogCalled = Completer<void>();
      await tester.tap(find.text('打开已保存副本'));
      await _waitForLocalFileCall(
        tester,
        savedFile.path,
        dialogCalled,
        'open saved copy',
      );
      await tester.pumpAndSettle();
      expect(desktop.calls, isEmpty);
      expect(dialogCalls, [('openFile', savedFile.path)]);

      dialogCalls.clear();
      await tester.tap(find.byTooltip('更多操作').last);
      await tester.pumpAndSettle();
      dialogCalled = Completer<void>();
      await tester.tap(find.text('定位已保存副本'));
      await _waitForLocalFileCall(
        tester,
        savedFile.path,
        dialogCalled,
        'reveal saved copy',
      );
      await tester.pumpAndSettle();
      expect(dialogCalls, [('revealFile', savedFile.path)]);
    },
  );

  testWidgets(
    'right-click and More button share menu without triggering row tap and support keyboard',
    (tester) async {
      final files = decodeFiles(
        artifacts([readyFile('pdf', 'spec.pdf', 'local')]),
      );
      var opens = 0;
      var reveals = 0;
      var copiesPath = 0;
      await tester.pumpWidget(
        app(
          TimelineAttachmentsView(
            attachments: const [],
            files: files.files,
            imageBuilder: (_) => const SizedBox(),
            onOpenExternal: (_) => opens++,
            onReveal: (_) => reveals++,
            onSave: (_) {},
            onCopyFile: (_) {},
            onCopyPath: (_) => copiesPath++,
          ),
        ),
      );

      await tester.tap(find.text('spec.pdf'), buttons: kSecondaryMouseButton);
      await tester.pumpAndSettle();
      expect(opens, 0);
      expect(find.text('用默认程序打开'), findsOneWidget);
      expect(find.text('打开所在文件夹'), findsOneWidget);
      expect(find.text('另存为'), findsOneWidget);
      expect(find.text('复制文件'), findsOneWidget);
      expect(find.text('复制本地路径'), findsOneWidget);
      await tester.tap(find.text('复制本地路径'));
      await tester.pumpAndSettle();
      expect(copiesPath, 1);
      expect(opens, 0);

      await tester.tap(find.byTooltip('打开所在文件夹'));
      await tester.pump();
      expect(reveals, 1);
      expect(opens, 0);

      await tester.tap(find.byTooltip('更多操作'));
      await tester.pumpAndSettle();
      expect(find.text('复制本地路径'), findsOneWidget);
      expect(opens, 0);
      final moreCenter = tester.getCenter(find.byTooltip('更多操作'));
      final menuLeft = tester.getTopLeft(find.text('复制本地路径')).dx;
      final rowLeft = tester.getTopLeft(find.text('spec.pdf')).dx;
      expect(
        (menuLeft - rowLeft).abs(),
        greaterThan(100),
        reason: 'more menu should open near the right-end button, not row left',
      );
      expect(
        tester.getTopRight(find.text('复制本地路径')).dx,
        greaterThanOrEqualTo(moreCenter.dx - 16),
      );
      await tester.sendKeyEvent(LogicalKeyboardKey.escape);
      await tester.pumpAndSettle();
      expect(find.text('复制本地路径'), findsNothing);
      await tester.sendKeyEvent(LogicalKeyboardKey.enter);
      await tester.pumpAndSettle();
      expect(find.text('复制本地路径'), findsOneWidget);
      await tester.sendKeyEvent(LogicalKeyboardKey.escape);
      await tester.pumpAndSettle();
    },
  );

  testWidgets(
    'copy file uses Pasteboard.writeFiles for local and deferred SSH without openFile and guards duplicates/cancellation',
    (tester) async {
      const dialogs = MethodChannel('io.github.zr233.anywork/file_dialogs');
      const pasteboard = MethodChannel('pasteboard');
      final messenger = tester.binding.defaultBinaryMessenger;
      final tempDir = await tester.runAsync(
        () => Directory.systemTemp.createTemp('copy-file-action-'),
      );
      addTearDown(() => tempDir!.delete(recursive: true));
      final localFile = File('${tempDir!.path}/local.pdf');
      final remoteCopy = File('${tempDir.path}/remote-copy.pdf');
      await tester.runAsync(() => localFile.writeAsString('local'));
      await tester.runAsync(() => remoteCopy.writeAsString('remote'));

      final copiedPaths = <List<String>>[];
      var failClipboard = false;
      messenger.setMockMethodCallHandler(dialogs, (call) async {
        throw StateError('copy file must never call ${call.method}');
      });
      var writeCalled = Completer<void>();
      messenger.setMockMethodCallHandler(pasteboard, (call) async {
        if (call.method == 'writeFiles') {
          copiedPaths.add((call.arguments as List).cast<String>());
          if (!writeCalled.isCompleted) writeCalled.complete();
          if (failClipboard) throw PlatformException(code: 'denied');
          return true;
        }
        return null;
      });
      addTearDown(() {
        messenger.setMockMethodCallHandler(dialogs, null);
        messenger.setMockMethodCallHandler(pasteboard, null);
      });

      final pendingCopy = Completer<DesktopFile>();
      var copyCount = 0;
      final desktop = _FakeDesktopFiles(
        onAccess: (threadId, action, {path = '', base, receipt}) {
          if (action == DesktopAction.copy) {
            copyCount++;
            return pendingCopy.future;
          }
          throw StateError('unexpected action: $action');
        },
      );
      final resources = TimelineImageResources(threadId: 'thread');
      addTearDown(resources.release);
      var active = true;
      final item = fileItem(
        artifacts([
          {
            'status': 'ready',
            'filename': 'local.pdf',
            'modality': 'file',
            'resource': {
              'resourceId': 'local-id',
              'bytes': 5,
              'mediaType': 'application/pdf',
            },
            'origin': {'kind': 'local', 'path': localFile.path},
          },
          deferredFile('remote.pdf', 100),
        ]),
      );
      await tester.pumpWidget(
        app(
          TimelineFileDownloadScope(
            links: WorkspaceLinks(desktop, 'thread', () => active),
            start: ({required itemId, required index, required destination}) =>
                _Download(),
            child: TimelineAttachmentsConnector(
              item: item,
              resources: resources,
              readAttachment: null,
              isActive: () => active,
            ),
          ),
        ),
      );

      await tester.tap(find.byTooltip('更多操作').first);
      await tester.pumpAndSettle();
      writeCalled = Completer<void>();
      await tester.tap(find.text('复制文件'));
      await _waitForLocalFileCall(
        tester,
        localFile.path,
        writeCalled,
        'copy local file',
      );
      await tester.pumpAndSettle();
      expect(copiedPaths, [
        [localFile.path],
      ]);
      expect(find.text('已复制文件到剪贴板'), findsOneWidget);
      ScaffoldMessenger.of(tester.element(find.text('local.pdf')))
          .removeCurrentSnackBar();

      copiedPaths.clear();
      await tester.tap(find.byTooltip('更多操作').last);
      await tester.pumpAndSettle();
      writeCalled = Completer<void>();
      await tester.tap(find.text('复制文件'));
      // MenuAnchor delays onPressed until post-frame; pump once to invoke it
      // and a second time to render the busy CircularProgressIndicator frame.
      await tester.pump();
      await tester.pump();
      expect(copyCount, 1);
      expect(find.byType(CircularProgressIndicator), findsOneWidget);
      await tester.tap(find.text('remote.pdf'));
      await tester.pump();
      expect(copyCount, 1);
      expect(desktop.calls, hasLength(1));
      pendingCopy.complete(
        DesktopFile(
          source: '/workspace/remote.pdf',
          connection: 'c',
          bytes: Uint8List(0),
          enabled: true,
          remote: true,
          path: remoteCopy.path,
          copyReason: '',
        ),
      );
      await _waitForLocalFileCall(
        tester,
        remoteCopy.path,
        writeCalled,
        'copy deferred SSH file',
      );
      await tester.pumpAndSettle();
      expect(copiedPaths, [
        [remoteCopy.path],
      ]);
      expect(desktop.calls.single.$2, DesktopAction.copy);
      ScaffoldMessenger.of(tester.element(find.text('remote.pdf')))
          .removeCurrentSnackBar();

      copiedPaths.clear();
      failClipboard = true;
      await tester.tap(find.byTooltip('更多操作').first);
      await tester.pumpAndSettle();
      writeCalled = Completer<void>();
      await tester.tap(find.text('复制文件'));
      await _waitForLocalFileCall(
        tester,
        localFile.path,
        writeCalled,
        'copy local file failure',
      );
      await tester.pumpAndSettle();
      expect(find.textContaining('无法复制文件到剪贴板'), findsOneWidget);
      expect(find.textContaining('拒绝'), findsWidgets);

      copiedPaths.clear();
      failClipboard = false;
      final lateCopy = Completer<DesktopFile>();
      final lateDesktop = _FakeDesktopFiles(
        onAccess: (_, action, {path = '', base, receipt}) => lateCopy.future,
      );
      await tester.pumpWidget(
        app(
          TimelineFileDownloadScope(
            links: WorkspaceLinks(lateDesktop, 'thread-2', () => active),
            start: ({required itemId, required index, required destination}) =>
                _Download(),
            child: TimelineAttachmentsConnector(
              item: fileItem(artifacts([deferredFile('late.pdf', 10)])),
              resources: resources,
              readAttachment: null,
              isActive: () => active,
            ),
          ),
        ),
      );
      await tester.tap(find.byTooltip('更多操作'));
      await tester.pumpAndSettle();
      await tester.tap(find.text('复制文件'));
      await tester.pump();
      await tester.pump();
      expect(lateDesktop.calls, hasLength(1));
      expect(find.byType(CircularProgressIndicator), findsOneWidget);
      active = false;
      lateCopy.complete(
        DesktopFile(
          source: '/workspace/late.pdf',
          connection: 'c',
          bytes: Uint8List(0),
          enabled: true,
          remote: true,
          path: remoteCopy.path,
          copyReason: '',
        ),
      );
      await tester.pumpAndSettle();
      expect(copiedPaths, isEmpty);
      expect(find.byType(CircularProgressIndicator), findsNothing);
      expect(tester.takeException(), isNull);
    },
  );

  testWidgets(
    'copy source path distinguishes origins and hides unavailable or archive paths',
    (tester) async {
      String? copiedText;
      tester.binding.defaultBinaryMessenger.setMockMethodCallHandler(
        SystemChannels.platform,
        (call) async {
          if (call.method == 'Clipboard.setData') {
            copiedText = (call.arguments as Map)['text'] as String?;
          }
          return null;
        },
      );
      addTearDown(
        () => tester.binding.defaultBinaryMessenger.setMockMethodCallHandler(
          SystemChannels.platform,
          null,
        ),
      );
      final entries = [
        const TimelineFileEntry(
          filename: 'local.txt',
          origin: TimelineFileOrigin.local,
          localPath: '/local/dir/local.txt',
          attachment: ThreadAttachmentView(
            id: 'l',
            modality: AttachmentModalityView.file,
            mediaType: 'text/plain',
            byteSize: 10,
          ),
        ),
        const TimelineFileEntry(
          filename: 'guide.md',
          origin: TimelineFileOrigin.remote,
          remoteDocument: 'docs/guide.md',
          attachment: ThreadAttachmentView(
            id: 'r',
            modality: AttachmentModalityView.file,
            mediaType: 'text/markdown',
            byteSize: 10,
          ),
        ),
        const TimelineFileEntry(
          filename: 'remote.bin',
          origin: TimelineFileOrigin.remote,
          deferredSize: 100,
          deferredPath: '/srv/remote.bin',
        ),
        const TimelineFileEntry(
          filename: 'no-path.bin',
          origin: TimelineFileOrigin.remote,
          deferredSize: 100,
        ),
        const TimelineFileEntry(
          filename: 'archived.zip',
          origin: TimelineFileOrigin.archive,
          attachment: ThreadAttachmentView(
            id: 'arch',
            modality: AttachmentModalityView.file,
            mediaType: 'application/zip',
            byteSize: 10,
          ),
        ),
      ];
      await tester.pumpWidget(
        app(
          Builder(
            builder: (context) => TimelineAttachmentsView(
              attachments: const [],
              files: entries,
              savedPaths: const {'arch': '/Downloads/archived.zip'},
              imageBuilder: (_) => const SizedBox(),
              onSave: (_) {},
              onOpenSaved: (_) {},
              onRevealSaved: (_) {},
              onCopyPath: (file) => unawaited(
                copyTimelineFileSourcePath(context, file, isActive: () => true),
              ),
            ),
          ),
        ),
      );
      await tester.tap(find.byTooltip('更多操作').at(0));
      await tester.pumpAndSettle();
      await tester.tap(find.text('复制本地路径'));
      await tester.pumpAndSettle();
      expect(copiedText, '/local/dir/local.txt');

      await tester.tap(find.byTooltip('更多操作').at(1));
      await tester.pumpAndSettle();
      await tester.tap(find.text('复制相对路径'));
      await tester.pumpAndSettle();
      expect(copiedText, 'docs/guide.md');

      await tester.tap(find.byTooltip('更多操作').at(2));
      await tester.pumpAndSettle();
      await tester.tap(find.text('复制远程路径'));
      await tester.pumpAndSettle();
      expect(copiedText, '/srv/remote.bin');

      expect(find.byTooltip('更多操作'), findsNWidgets(4));
      await tester.tap(find.byTooltip('更多操作').at(3));
      await tester.pumpAndSettle();
      expect(find.byType(MenuItemButton), findsNWidgets(3));
      expect(
        find.descendant(
          of: find.byType(MenuItemButton),
          matching: find.textContaining('复制'),
        ),
        findsNothing,
      );
    },
  );

  testWidgets(
    'gallery image simplifies hover overlay to More button without opening lightbox',
    (tester) async {
      const entry = TimelineFileEntry(
        filename: 'shot.png',
        origin: TimelineFileOrigin.local,
        localPath: '/local/shot.png',
        attachment: ThreadAttachmentView(
          id: 'img-1',
          filename: 'shot.png',
          modality: AttachmentModalityView.image,
          mediaType: 'image/png',
          byteSize: 67,
        ),
      );
      final png = base64Decode(
        'iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mP8z8BQDwAEhQGAhKmMIQAAAABJRU5ErkJggg==',
      );
      var copies = 0;
      await tester.pumpWidget(
        app(
          TimelineAttachmentsView(
            attachments: const [],
            files: const [entry],
            imageBuilder: (_) => const SizedBox(),
            attachmentImageBuilder: (file) => AttachmentImage(
              filename: file.filename,
              image: MemoryImage(png),
            ),
            onOpenExternal: (_) {},
            onReveal: (_) {},
            onSave: (_) {},
            onCopyFile: (_) => copies++,
            onCopyPath: (_) {},
          ),
        ),
      );
      await tester.pumpAndSettle();
      expect(find.byTooltip('更多操作'), findsOneWidget);
      expect(find.byTooltip('用默认程序打开'), findsNothing);
      expect(find.byTooltip('打开所在文件夹'), findsNothing);
      expect(find.byTooltip('另存为'), findsNothing);

      final mouse = await tester.createGesture(kind: PointerDeviceKind.mouse);
      addTearDown(mouse.removePointer);
      await mouse.moveTo(tester.getCenter(find.byType(AttachmentThumbnail)));
      await tester.pumpAndSettle();
      await tester.tap(find.byTooltip('更多操作'));
      await tester.pumpAndSettle();
      await tester.tap(find.text('复制文件'));
      await tester.pumpAndSettle();
      expect(copies, 1);
      expect(find.byIcon(Icons.close), findsNothing);
      expect(find.byType(InteractiveViewer), findsNothing);

      await tester.tap(find.byType(AttachmentThumbnail));
      await tester.pumpAndSettle();
      expect(find.byType(InteractiveViewer), findsOneWidget);
      expect(
        find.byTooltip(
          MaterialLocalizations.of(tester.element(find.byType(Scaffold)))
              .closeButtonTooltip,
        ),
        findsOneWidget,
      );
    },
  );

  testWidgets(
    'gallery image More button is reachable and activates menu via keyboard without opening lightbox',
    (tester) async {
      const entry = TimelineFileEntry(
        filename: 'shot.png',
        origin: TimelineFileOrigin.local,
        localPath: '/local/shot.png',
        attachment: ThreadAttachmentView(
          id: 'img-1',
          filename: 'shot.png',
          modality: AttachmentModalityView.image,
          mediaType: 'image/png',
          byteSize: 67,
        ),
      );
      final png = base64Decode(
        'iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mP8z8BQDwAEhQGAhKmMIQAAAABJRU5ErkJggg==',
      );
      var copies = 0;
      await tester.pumpWidget(
        app(
          TimelineAttachmentsView(
            attachments: const [],
            files: const [entry],
            imageBuilder: (_) => const SizedBox(),
            attachmentImageBuilder: (file) => AttachmentImage(
              filename: file.filename,
              image: MemoryImage(png),
            ),
            onOpenExternal: (_) {},
            onReveal: (_) {},
            onSave: (_) {},
            onCopyFile: (_) => copies++,
            onCopyPath: (_) {},
          ),
        ),
      );
      await tester.pumpAndSettle();
      final moreFinder = _downloadButton('更多操作');
      final opacityFinder = find
          .ancestor(of: moreFinder, matching: find.byType(AnimatedOpacity))
          .first;
      final ignorePointerFinder = find
          .ancestor(of: opacityFinder, matching: find.byType(IgnorePointer))
          .first;
      expect(tester.widget<AnimatedOpacity>(opacityFinder).opacity, 0);
      expect(
        tester.widget<IgnorePointer>(ignorePointerFinder).ignoring,
        isTrue,
      );

      var focused = false;
      for (var i = 0; i < 4; i++) {
        await tester.sendKeyEvent(LogicalKeyboardKey.tab);
        await tester.pumpAndSettle();
        if (tester.widget<IconButton>(moreFinder).focusNode?.hasPrimaryFocus ==
            true) {
          focused = true;
          break;
        }
      }
      expect(
        focused,
        isTrue,
        reason: 'Tab should move focus to image More button',
      );
      expect(tester.widget<AnimatedOpacity>(opacityFinder).opacity, 1);
      expect(
        tester.widget<IgnorePointer>(ignorePointerFinder).ignoring,
        isFalse,
      );

      await tester.sendKeyEvent(LogicalKeyboardKey.enter);
      await tester.pumpAndSettle();
      expect(find.widgetWithText(MenuItemButton, '复制文件'), findsOneWidget);
      expect(find.byType(InteractiveViewer), findsNothing);
      expect(copies, 0);

      await tester.sendKeyEvent(LogicalKeyboardKey.escape);
      await tester.pumpAndSettle();
      expect(find.widgetWithText(MenuItemButton, '复制文件'), findsNothing);
      expect(find.byType(InteractiveViewer), findsNothing);
    },
  );

  testWidgets(
    'narrow English window with long filenames opens menu without overflow',
    (tester) async {
      await tester.binding.setSurfaceSize(const Size(340, 600));
      addTearDown(() => tester.binding.setSurfaceSize(null));
      await tester.pumpWidget(
        ProviderScope(
          child: MaterialApp(
            theme: pureStudioTheme(locale: const Locale('en')),
            locale: const Locale('en'),
            localizationsDelegates: [
              AppLocalizations.delegate,
              ...GlobalMaterialLocalizations.delegates,
            ],
            supportedLocales: AppLocalizations.supportedLocales,
            home: Scaffold(
              body: TimelineAttachmentsView(
                attachments: const [],
                files: const [
                  TimelineFileEntry(
                    filename: 'extremely-long-quarterly-architecture-review-report-2026-final-approved.pdf',
                    origin: TimelineFileOrigin.local,
                    localPath: '/workspace/reports/extremely-long-quarterly-architecture-review-report-2026-final-approved.pdf',
                    attachment: ThreadAttachmentView(
                      id: 'long-pdf',
                      modality: AttachmentModalityView.file,
                      mediaType: 'application/pdf',
                      byteSize: 2048000,
                    ),
                  ),
                ],
                imageBuilder: (_) => const SizedBox(),
                onOpenExternal: (_) {},
                onReveal: (_) {},
                onSave: (_) {},
                onCopyFile: (_) {},
                onCopyPath: (_) {},
              ),
            ),
          ),
        ),
      );
      await tester.pumpAndSettle();
      await tester.tap(find.byTooltip('More actions'));
      await tester.pumpAndSettle();
      expect(find.text('Open with default app'), findsOneWidget);
      expect(find.text('Copy local path'), findsOneWidget);
      expect(tester.takeException(), isNull);
    },
  );

  test(
    'supportsDeferredQuickLaunch matches canonical basename final extension',
    () {
      TimelineFileEntry entry(String filename, {String? deferredPath}) =>
          TimelineFileEntry(
            filename: filename,
            origin: TimelineFileOrigin.remote,
            deferredSize: 100,
            deferredPath: deferredPath,
          );

      expect(entry('report.PDF').supportsDeferredQuickLaunch, isTrue);
      expect(entry('demo.blend').supportsDeferredQuickLaunch, isTrue);
      expect(entry('song.wav').supportsDeferredQuickLaunch, isTrue);
      expect(entry('clip.mkv').supportsDeferredQuickLaunch, isTrue);
      expect(entry('art.psd').supportsDeferredQuickLaunch, isTrue);
      expect(
        entry(
          'safe.pdf',
          deferredPath: '/srv/x.pdf.exe',
        ).supportsDeferredQuickLaunch,
        isFalse,
      );
      expect(
        entry(
          'safe.pdf',
          deferredPath: '/srv/archive.ZIP',
        ).supportsDeferredQuickLaunch,
        isFalse,
      );
      expect(
        entry(
          'safe.pdf',
          deferredPath: '/srv/dir.pdf/noext',
        ).supportsDeferredQuickLaunch,
        isFalse,
      );
      expect(
        entry(
          'safe.pdf',
          deferredPath: r'\\?\C:\dir.pdf\Cargo.TOML',
        ).supportsDeferredQuickLaunch,
        isFalse,
      );
      expect(
        entry(
          'safe.pdf',
          deferredPath: '/srv/.pdf',
        ).supportsDeferredQuickLaunch,
        isFalse,
      );
      expect(entry('bundle.tar.gz').supportsDeferredQuickLaunch, isFalse);
    },
  );

  testWidgets(
    'deferred remote archive, toml and extensionless rows default to save and hide unsupported quick actions',
    (tester) async {
      final desktop = _FakeDesktopFiles(
        onAccess: (threadId, action, {path = '', base, receipt}) =>
            throw StateError(
              'must not launch restricted deferred file: $action',
            ),
      );
      final resources = TimelineImageResources(threadId: 'ssh-thread');
      addTearDown(resources.release);
      final pickedNames = <String>[];
      final downloads = <_Download>[];
      addTearDown(() {
        for (final d in downloads) {
          d.close();
        }
      });
      final item = fileItem(
        artifacts([
          deferredFile('archive.zip', 500),
          deferredFile('Cargo.toml', 120),
          deferredFile('Makefile', 80),
        ]),
      );
      await tester.pumpWidget(
        app(
          TimelineFileDownloadScope(
            links: WorkspaceLinks(desktop, 'ssh-thread', () => true),
            pickSavePath: (name) async {
              pickedNames.add(name);
              return '/saved/$name';
            },
            start: ({required itemId, required index, required destination}) {
              final d = _Download();
              downloads.add(d);
              return d;
            },
            child: TimelineAttachmentsConnector(
              item: item,
              resources: resources,
              readAttachment: null,
              isActive: () => true,
            ),
          ),
        ),
      );

      for (final name in ['archive.zip', 'Cargo.toml', 'Makefile']) {
        final row = find
            .ancestor(of: find.text(name), matching: find.byType(InkWell))
            .first;
        expect(
          find.descendant(of: row, matching: _downloadButton('下载')),
          findsNothing,
          reason:
              '$name should not duplicate download as a separate IconButton',
        );
        expect(
          find.descendant(
            of: row,
            matching: find.byIcon(Icons.download_outlined),
          ),
          findsOneWidget,
        );
        await tester.tap(
          find.descendant(of: row, matching: find.byTooltip('更多操作')),
        );
        await tester.pumpAndSettle();
        expect(find.widgetWithText(MenuItemButton, '打开所在文件夹'), findsOneWidget);
        expect(find.widgetWithText(MenuItemButton, '另存为'), findsOneWidget);
        expect(find.widgetWithText(MenuItemButton, '复制远程路径'), findsOneWidget);
        expect(find.widgetWithText(MenuItemButton, '用默认程序打开'), findsNothing);
        expect(find.widgetWithText(MenuItemButton, '以本地副本打开'), findsNothing);
        expect(find.widgetWithText(MenuItemButton, '复制文件'), findsNothing);
        await tester.sendKeyEvent(LogicalKeyboardKey.escape);
        await tester.pumpAndSettle();
      }

      final zipRow = find
          .ancestor(
            of: find.text('archive.zip'),
            matching: find.byType(InkWell),
          )
          .first;
      await tester.tap(
        find.descendant(
          of: zipRow,
          matching: find.byIcon(Icons.download_outlined),
        ),
      );
      await tester.pump();
      expect(pickedNames, ['archive.zip']);
      expect(downloads, hasLength(1));
      expect(desktop.calls, isEmpty);

      downloads.single.result.complete();
      await tester.pumpAndSettle();
      await tester.tap(find.text('archive.zip'));
      await tester.pumpAndSettle();
      expect(desktop.calls, isEmpty);
      expect(pickedNames, ['archive.zip']);

      await tester.tap(
        find.descendant(of: zipRow, matching: find.byTooltip('更多操作')),
      );
      await tester.pumpAndSettle();
      expect(find.widgetWithText(MenuItemButton, '打开已保存副本'), findsOneWidget);
      expect(find.widgetWithText(MenuItemButton, '定位已保存副本'), findsOneWidget);
      expect(find.widgetWithText(MenuItemButton, '用默认程序打开'), findsNothing);
      expect(find.widgetWithText(MenuItemButton, '以本地副本打开'), findsNothing);
      expect(find.widgetWithText(MenuItemButton, '复制文件'), findsNothing);
    },
  );
}

class _FakeDesktopFiles implements DesktopFiles {
  _FakeDesktopFiles({required this.onAccess});

  final Future<DesktopFile> Function(
    String threadId,
    DesktopAction action, {
    String path,
    DesktopSource? base,
    FileReceipt? receipt,
  })
  onAccess;
  final calls = <(String, DesktopAction, String, FileReceipt?)>[];

  @override
  Future<bool> enabled() async => true;

  @override
  Future<void> setEnabled(bool enabled) async {}

  @override
  Future<DesktopFile> access(
    String threadId,
    DesktopAction action, {
    String path = '',
    DesktopSource? base,
    FileReceipt? receipt,
  }) {
    calls.add((threadId, action, path, receipt));
    return onAccess(threadId, action, path: path, base: base, receipt: receipt);
  }
}

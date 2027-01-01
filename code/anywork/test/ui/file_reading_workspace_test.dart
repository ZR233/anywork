import '../support/test_app_lifecycle.dart';

import 'dart:async';
import 'dart:convert';
import 'dart:io';

import 'package:anywork/src/app/app_graph.dart';
import 'package:anywork/src/app/theme/material3_theme.dart';
import 'package:anywork/src/features/conversation/timeline/connectors/file_reading_panel.dart';
import 'package:anywork/src/features/conversation/timeline/connectors/timeline_connector.dart';
import 'package:anywork/src/features/conversation/timeline/connectors/timeline_media_connector.dart';
import 'package:anywork/src/features/shell/studio_shell.dart';
import 'package:anywork/src/l10n/app_localizations.dart';
import 'package:anywork/src/platform/local_file_paths.dart';
import 'package:anywork/src/shared/studio_driver_keys.dart';
import 'package:anywork/src/shared/studio_markdown.dart';
import 'package:anywork_client/conversation.dart';
import 'package:anywork_client/desktop_files.dart';
import 'package:anywork_client/studio_client.dart';
import 'package:material_ui/material_ui.dart';
import 'package:flutter_riverpod/flutter_riverpod.dart';
import 'package:flutter/services.dart';
import 'package:flutter_test/flutter_test.dart';

import '../support/chat_fixtures.dart';
import '../support/pump_client_future.dart';
import '../support/recording_demo_transport.dart';
import '../support/test_statistics_feed.dart';

const _document = '# Read after row unmount';

class _AttachmentTransport extends RecordingDemoTransport {
  _AttachmentTransport(this.remote);
  final bool remote;
  final reads = <(String, String)>[];
  final bytes = Completer<Uint8List>();

  @override
  Future<Uint8List> readThreadAttachment(String threadId, String attachmentId) {
    reads.add((threadId, attachmentId));
    return bytes.future;
  }

  @override
  Future<ConversationFeedHandle> openConversationFeed(
    String threadId, {
    int initialLimit = 50,
  }) async {
    final feed = await super.openConversationFeed(
      threadId,
      initialLimit: initialLimit,
    ) as RecordingConversationFeed;
    if (threadId == 'thread-main') {
      feed.onReadResource = (owner, id, offset, maxBytes) async {
        reads.add((owner, id));
        final text = utf8.decode(await bytes.future);
        expect(offset, 0);
        return ResourceWindow(
          offset: offset,
          text: text,
          totalBytes: utf8.encode(text).length,
          eof: true,
        );
      };
      feed.mapReset = (reset) => TimelineReset(
        items: [
          TimelineStandaloneTool(
            id: 'files-call',
            seq: 5,
            callId: 'files-call',
            toolName: 'show_files',
            presentationContract: 'builtin.show_files@1',
            state: 'succeeded',
            summary: 'Show files',
            payloadJson: jsonEncode({
              'contract': 'anywork.event/3',
              'type': 'tool',
              'meta': {
                'entityId': 'files-call',
                'entityKind': 'receipt',
                'delivery': 'independent',
                'state': {'kind': 'knownTerminal', 'outcome': 'completed'},
                'presentationContract': 'builtin.show_files@1',
                'contentPresent': true,
              },
              'data': {
                'invocation': {
                  'toolCallId': 'files-call',
                  'name': 'show_files',
                  'presentationContract': 'builtin.show_files@1',
                },
                'state': {
                  'kind': 'succeeded',
                  'output': {'attachments': <Object?>[]},
                },
              },
              'arguments': '{"files":[]}',
              'files': [
                {
                  'status': 'ready',
                  'filename': 'notes.md',
                  'modality': 'file',
                  'resource': {
                    'resourceId': 'notes',
                    'bytes': utf8.encode(_document).length,
                    'mediaType': 'text/markdown',
                  },
                  'origin': remote
                      ? {'kind': 'remote', 'document': 'docs/notes.md'}
                      : {'kind': 'archive'},
                },
              ],
            }),
          ),
        ],
        hasMoreOlder: false,
        revision: reset.revision,
      );
    }
    return feed;
  }
}

class _DocumentFiles implements DesktopFiles {
  _DocumentFiles({this.image, this.openPath});
  final Uint8List? image;
  final String? openPath;
  String connection = 'original';
  bool offline = false;
  final reads = <(String, DesktopAction, String, DesktopSource?)>[];

  @override
  Future<DesktopFile> access(
    String threadId,
    DesktopAction action, {
    String path = '',
    DesktopSource? base,
    FileReceipt? receipt,
  }) async {
    reads.add((threadId, action, path, base));
    if (offline) throw StateError('SSH disconnected');
    if (base != null && base.connection != connection) {
      throw StateError(
        'Workspace connection changed. Reopen the document from the conversation.',
      );
    }
    return DesktopFile(
      source: '/project/docs/guide.md',
      connection: connection,
      bytes: action == DesktopAction.image
          ? image!
          : Uint8List.fromList(utf8.encode('text')),
      enabled: true,
      remote: true,
      path: openPath,
    );
  }

  @override
  Future<bool> enabled() async => true;
  @override
  Future<void> setEnabled(bool enabled) => throw UnimplementedError();
}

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
  for (final document in [
    '/project/docs/guide.md',
    r'\\?\C:\project\docs\guide.md',
    r'\\?\UNC\server\share\docs\guide.md',
  ]) {
    testWidgets(
      'Markdown resolves versioned images and links relative to $document',
      (tester) async {
        final base = (document: document, connection: 'original');
        const body =
            '![cat](../图片/a%20b.png?v=2#preview)\n\n'
            '[Next](./next%20part.md?raw=true#section)';
        final bytes = await tester.runAsync(
          () => rootBundle.load('assets/branding/anywork-startup-cat.png'),
        );
        final files = _DocumentFiles(image: bytes!.buffer.asUint8List());
        FileReadingRequest? opened;
        await tester.pumpWidget(
          ProviderScope(
            child: MaterialApp(
              localizationsDelegates: const [AppLocalizations.delegate],
              home: Scaffold(
                body: FileReadingScope(
                  onOpen: (request) => opened = request,
                  child: FileReadingPanel(
                    request: FileReadingRequest(
                      identity: Object(),
                      filename: 'guide.md',
                      readBytes: () async => utf8.encode(body),
                      isActive: () => true,
                      links: WorkspaceLinks(
                        files,
                        'thread',
                        () => true,
                        base: base,
                      ),
                    ),
                  ),
                ),
              ),
            ),
          ),
        );
        await tester.pumpAndSettle();
        final thumbnail = find.byType(Image);
        await tester.runAsync(
          () => precacheImage(
            tester.widget<Image>(thumbnail).image,
            tester.element(thumbnail),
          ),
        );
        await tester.pumpAndSettle();
        expect(tester.getSize(thumbnail).height, greaterThan(0));
        await tester.tap(find.text('Next', findRichText: true));
        await tester.pumpAndSettle();
        expect(opened?.filename, 'next part.md');
        expect(files.reads, [
          ('thread', DesktopAction.image, '../图片/a b.png', base),
          ('thread', DesktopAction.text, './next part.md', base),
        ]);
      },
    );
  }
  testWidgets('failed inline image retries after reconnect', (tester) async {
    const path = 'assets/branding/anywork-startup-cat.png';
    final bytes = await tester.runAsync(() => rootBundle.load(path));
    final files = _DocumentFiles(image: bytes!.buffer.asUint8List())
      ..offline = true;
    final links = WorkspaceLinks(files, 'thread', () => true);
    await tester.pumpWidget(
      MaterialApp(
        localizationsDelegates: const [AppLocalizations.delegate],
        home: Scaffold(body: links.image(path)),
      ),
    );
    await tester.pump();
    files.offline = false;
    await tester.tap(find.byIcon(Icons.broken_image_outlined));
    await tester.pump();
    await tester.pump();
    expect(find.byType(Image), findsOneWidget);
    expect(find.byIcon(Icons.broken_image_outlined), findsNothing);
    expect(
      files.reads,
      List.filled(2, ('thread', DesktopAction.image, path, null)),
    );
  });
  testWidgets(
    'project images stay inline and open the full image without another read',
    (tester) async {
      const path = 'assets/branding/anywork-startup-cat.png';
      final bytes = await tester.runAsync(() => rootBundle.load(path));
      final files = _DocumentFiles(image: bytes!.buffer.asUint8List());
      final links = WorkspaceLinks(files, 'thread', () => true);
      await tester.pumpWidget(
        MaterialApp(
          localizationsDelegates: const [AppLocalizations.delegate],
          home: Scaffold(body: Center(child: links.image(path))),
        ),
      );
      await tester.pump();
      final thumbnail = find.byType(Image);
      await tester.runAsync(
        () => precacheImage(
          tester.widget<Image>(thumbnail).image,
          tester.element(thumbnail),
        ),
      );
      await tester.pump();
      expect(tester.getSize(thumbnail).height, greaterThan(0));
      expect(tester.getSize(find.byType(Image)).height, lessThanOrEqualTo(240));
      await tester.tap(find.byType(Image));
      await tester.pumpAndSettle();
      expect(find.text('anywork-startup-cat.png'), findsOneWidget);
      expect(find.byType(InteractiveViewer), findsOneWidget);
      expect(files.reads, [('thread', DesktopAction.image, path, null)]);
      await tester.tap(find.byKey(StudioDriverKeys.timelineImageClose));
      await tester.pumpAndSettle();
      expect(find.byType(InteractiveViewer), findsNothing);
    },
  );

  testWidgets(
    'nested Markdown reads retain the original connection and document while active',
    (tester) async {
      final files = _DocumentFiles();
      var active = true;
      final chat = WorkspaceLinks(files, 'thread', () => active);
      late FileReadingRequest request;
      const key = ValueKey('link-host');
      await tester.pumpWidget(
        MaterialApp(
          home: FileReadingScope(
            onOpen: (value) => request = value,
            child: const SizedBox(key: key),
          ),
        ),
      );
      final context = tester.element(find.byKey(key));
      await chat.open(context, 'docs/guide.md');
      final document = request.links!;
      await document.open(context, 'next%20part.md');
      active = false;
      await document.open(context, 'stale.md');
      expect(files.reads, [
        ('thread', DesktopAction.text, 'docs/guide.md', null),
        (
          'thread',
          DesktopAction.text,
          'next part.md',
          (connection: 'original', document: '/project/docs/guide.md'),
        ),
      ]);
    },
  );

  test('workspace links preserve target path semantics and reject foreign authorities', () {
    expect(workspaceLinkPath('images/a%20b+c.png#preview'), 'images/a b+c.png');
    expect(workspaceLinkPath('图片/工作猫.png'), '图片/工作猫.png');
    expect(workspaceLinkPath('章节/说明%20文档.md'), '章节/说明 文档.md');
    expect(workspaceLinkPath('章节/%E8%AF%B4明.md'), '章节/说明.md');
    expect(workspaceLinkPath('docs/../a%2520b.txt'), 'docs/../a%20b.txt');
    expect(workspaceLinkPath('a%3Fb%23c.png?v=2'), 'a?b#c.png');
    expect(workspaceLinkPath('file:///home/a.md'), '/home/a.md');
    for (final value in [
      '#heading',
      '?raw=true',
      'https://example.org/a.png?v=1',
      '//host/file?v=1',
      r'C:\docs\guide.md?v=1',
      r'\\server\share\guide.md?v=1',
      r'\\?\C:\docs\guide.md',
      'file:///C:/docs/guide.md?v=1',
      'docs%5Cguide.md?v=1',
      'a%2fb.txt?raw=true',
      '//host/file',
      'file://server/share',
      'https://example.org',
      'javascript:alert(1)',
      'data:text/plain,abc',
      'a%00.png',
      'a%2fb.txt',
      'a%5cb.txt',
      '%ZZ',
      '图片/%FF.jpg',
      '图%2F片.png',
    ]) {
      expect(workspaceLinkPath(value), isNull, reason: value);
    }
  });
  for (final document in [
    'docs/guide.md',
    '/project/docs/guide.md',
    r'\\?\C:\project\docs\guide.md',
    r'\\?\UNC\server\share\docs\guide.md',
  ]) {
    testWidgets(
      'open external document passes bound base and filename ($document)',
      (tester) async {
        const dialogs = MethodChannel('io.github.zr233.anywork/file_dialogs');
        final openedPaths = <String>[];
        final openCalled = Completer<void>();
        final tempDir = await tester.runAsync(
          () => Directory.systemTemp.createTemp('file-reading-open-'),
        );
        addTearDown(() => tempDir!.delete(recursive: true));
        final localCopy = File('${tempDir!.path}/guide.md');
        await tester.runAsync(() => localCopy.writeAsString('# Guide'));
        tester.binding.defaultBinaryMessenger.setMockMethodCallHandler(
          dialogs,
          (call) async {
            if (call.method == 'openFile') {
              openedPaths.add(call.arguments as String);
              if (!openCalled.isCompleted) openCalled.complete();
            }
            return null;
          },
        );
        addTearDown(
          () => tester.binding.defaultBinaryMessenger.setMockMethodCallHandler(
            dialogs,
            null,
          ),
        );
        final files = _DocumentFiles(openPath: localCopy.path);
        final expectedBase = (document: document, connection: 'original');
        await tester.pumpWidget(
          ProviderScope(
            child: MaterialApp(
              localizationsDelegates: const [AppLocalizations.delegate],
              home: Scaffold(
                body: FileReadingPanel(
                  request: FileReadingRequest(
                    identity: Object(),
                    filename: 'guide.md',
                    readBytes: () async => utf8.encode('# Guide'),
                    isActive: () => true,
                    links: WorkspaceLinks(
                      files,
                      'thread',
                      () => true,
                      base: expectedBase,
                    ),
                  ),
                ),
              ),
            ),
          ),
        );
        await tester.pumpAndSettle();
        await tester.tap(find.byTooltip('Open with default app'));
        await _waitForLocalFileCall(
          tester,
          localCopy.path,
          openCalled,
          'open external document ($document)',
        );
        await tester.pumpAndSettle();
        expect(files.reads, [
          ('thread', DesktopAction.open, 'guide.md', expectedBase),
        ]);
        expect(openedPaths, [localCopy.path]);

        files.reads.clear();
        openedPaths.clear();
        files.connection = 'changed';
        await tester.tap(find.byTooltip('Open with default app'));
        await tester.pumpAndSettle();
        expect(files.reads, [
          ('thread', DesktopAction.open, 'guide.md', expectedBase),
        ]);
        expect(openedPaths, isEmpty);
        expect(
          find.textContaining('Workspace connection changed'),
          findsOneWidget,
        );
      },
    );
  }
  for (final revokeDuringRead in [false, true]) {
    testWidgets(
      revokeDuringRead
          ? 'switching Thread revokes a pending production attachment read'
          : 'file reading keeps the timeline mounted across split/full/narrow',
      (tester) async {
        await tester.binding.setSurfaceSize(const Size(1200, 900));
        addTearDown(() => tester.binding.setSurfaceSize(null));
        final transport = _AttachmentTransport(!revokeDuringRead);
        final desktop = _DocumentFiles();
        final graph = testAppGraph(
          statisticsFeed: const TestStatisticsFeedPort(),
          transport: transport,
          clientId: 'file-reading-workspace',
          desktopFiles: desktop,
          fileDownloads: (_) =>
              ({required itemId, required index, required destination}) =>
                  throw UnimplementedError(),
        );
        await pumpClientFuture(tester, graph.client.bootstrap(), 'bootstrap');
        await pumpClientFuture(
          tester,
          (graph
                ..timeline.updateReadDemand(chatDemand)
                ..setConversationPageVisible(true))
              .client
              .directoryCommands
              .selectThread('thread-main'),
          'select thread',
        );
        await pumpClientUntil(
          tester,
          () =>
              graph.client.conversations.visibleThreadId.value ==
                  'thread-main' &&
              graph.client.conversations
                      .existingSession('thread-main')
                      ?.state
                      .hasSnapshot ==
                  true,
          'visible snapshot',
        );
        await pumpClientFuture(
          tester,
          timelineReady(graph.timeline, 'thread-main'),
          'timeline ready',
        );
        var width = 1100.0;
        var threadId = 'thread-main';
        late StateSetter resize;
        await tester.pumpWidget(
          ProviderScope(
            overrides: [appGraphProvider.overrideWithValue(graph)],
            child: MaterialApp(
              theme: pureStudioTheme(),
              locale: const Locale('zh'),
              localizationsDelegates: [
                AppLocalizations.delegate,
                ...GlobalMaterialLocalizations.delegates,
              ],
              supportedLocales: AppLocalizations.supportedLocales,
              home: StatefulBuilder(
                builder: (context, setState) {
                  resize = setState;
                  return Scaffold(
                    body: SizedBox(
                      width: width,
                      height: 720,
                      child: AgentWorkspacePane(threadId: threadId),
                    ),
                  );
                },
              ),
            ),
          ),
        );
        await tester.pumpAndSettle();
        await pumpClientUntil(
          tester,
          () => find.text('notes.md').evaluate().isNotEmpty,
          'production file card',
        );
        final timelineFinder = find.byType(
          TimelineConnector,
          skipOffstage: false,
        );
        final timeline = tester.element(timelineFinder);
        final sourceFinder = find.ancestor(
          of: find.text('notes.md'),
          matching: find.byType(TimelineAttachmentsConnector),
        );
        expect(sourceFinder, findsOneWidget);
        final read = tester
            .widget<TimelineAttachmentsConnector>(sourceFinder)
            .readAttachment!;
        await tester.tap(find.text('notes.md'));
        await tester.pump();
        await tester.pump();
        final request = tester
            .widget<FileReadingPanel>(find.byType(FileReadingPanel))
            .request;
        if (revokeDuringRead) {
          expect(request.links, isNull);
          expect(desktop.reads, isEmpty);
        } else {
          expect(request.links?.base, (
            connection: 'original',
            document: 'docs/notes.md',
          ));
        }
        expect(find.textContaining('ancestor'), findsNothing);
        expect(transport.reads, [('thread-main', 'notes')]);
        final panel = tester.state(find.byType(FileReadingPanel));
        final splitWidth = tester.getSize(find.byType(FileReadingPanel)).width;
        expect(splitWidth, lessThan(width));
        await tester.tap(find.byTooltip('展开阅读'));
        await tester.pump();
        expect(
          tester.getSize(find.byType(FileReadingPanel)).width,
          closeTo(width, 1),
        );
        expect(tester.state(find.byType(FileReadingPanel)), same(panel));
        expect(find.byType(TimelineConnector), findsNothing);
        expect(tester.element(timelineFinder), same(timeline));
        await tester.tap(find.byTooltip('恢复并排'));
        await tester.pump();
        expect(
          tester.getSize(find.byType(FileReadingPanel)).width,
          closeTo(splitWidth, 1),
        );
        resize(() => width = 600);
        await tester.pump();
        expect(
          find.byKey(StudioDriverKeys.rightSidebarOverlayScrim),
          findsOneWidget,
        );
        expect(
          tester.getSize(find.byType(FileReadingPanel)).width,
          closeTo(440, 1),
        );
        expect(tester.element(timelineFinder), same(timeline));
        expect(tester.state(find.byType(FileReadingPanel)), same(panel));
        Future<void>? revokedRead;
        if (revokeDuringRead) {
          revokedRead = expectLater(read('notes'), throwsA(isA<StateError>()));
          await pumpClientUntil(
            tester,
            () => transport.reads.length == 2,
            'second read admitted under original lease',
          );
          await pumpClientFuture(
            tester,
            graph.client.directoryCommands.selectThread('thread-alt'),
            'switch during read',
          );
          resize(() => threadId = 'thread-alt');
          await tester.pump();
          expect(find.byType(FileReadingPanel), findsNothing);
        }
        transport.bytes.complete(Uint8List.fromList(utf8.encode(_document)));
        await tester.pump();
        await tester.pump();
        if (revokedRead != null) {
          await pumpClientFuture(tester, revokedRead, 'late bytes rejected');
          expect(find.byType(FileReadingPanel), findsNothing);
          expect(find.textContaining('Read after row unmount'), findsNothing);
        } else {
          final document = find.descendant(
            of: find.byType(FileReadingPanel),
            matching: find.byType(StudioMarkdown),
          );
          expect(
            tester.widget<StudioMarkdown>(document).text,
            '# Read after row unmount',
          );
          await tester.tap(find.byKey(StudioDriverKeys.rightSidebarFileClose));
          await tester.pump();
          expect(find.byType(FileReadingPanel), findsNothing);
          expect(tester.element(timelineFinder), same(timeline));

          // Cross the production sidebar boundary, including the nested reader.
          final files = _DocumentFiles();
          final links = WorkspaceLinks(files, threadId, () => true);
          await links.open(tester.element(timelineFinder), 'docs/guide.md');
          await tester.pump();
          await tester.pump();
          final markdown = tester.widget<StudioMarkdown>(document);
          expect(markdown.isSafeLink!('next%20part.md'), isTrue);
          markdown.onLink!('next%20part.md');
          await tester.pump();
          await tester.pump();
          expect(files.reads.last, (
            threadId,
            DesktopAction.text,
            'next part.md',
            (connection: 'original', document: '/project/docs/guide.md'),
          ));
          expect(
            tester
                .widget<FileReadingPanel>(find.byType(FileReadingPanel))
                .request
                .filename,
            'next part.md',
          );
        }
        expect(tester.takeException(), isNull);
        // Retiring the real Thread lease revokes the retained production reader.
        await pumpClientFuture(
          tester,
          graph.client.directoryCommands.selectThread('thread-alt'),
          'switch thread',
        );
        await pumpClientFuture(
          tester,
          expectLater(read('notes'), throwsA(isA<StateError>())),
          'retired attachment read',
        );
        expect(
          transport.reads,
          List.filled(revokeDuringRead ? 2 : 1, ('thread-main', 'notes')),
        );
        await tester.pumpWidget(const SizedBox());
        await pumpClientFuture(
          tester,
          graph.close(budget: ClientCloseBudget(const Duration(seconds: 5))),
          'graph close',
        );
      },
    );
  }
}

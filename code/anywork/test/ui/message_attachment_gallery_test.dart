import 'dart:convert';
import 'dart:io';
import 'dart:typed_data' show Endian;

import 'package:anywork/src/features/conversation/acp/state/acp_view_state.dart';
import 'package:anywork/src/features/conversation/acp/view_models/acp_content_view_model.dart';
import 'package:anywork/src/features/conversation/acp/views/acp_conversation_content_view.dart';
import 'package:anywork/src/features/conversation/composer/widgets/composer_attachments.dart';
import 'package:anywork/src/features/conversation/timeline/connectors/timeline_media_connector.dart';
import 'package:anywork/src/features/conversation/timeline/state/chat_item_presentation.dart';
import 'package:anywork/src/features/conversation/timeline/state/timeline_image_resources.dart';
import 'package:anywork/src/features/conversation/timeline/views/timeline_view.dart';
import 'package:anywork/src/features/conversation/timeline/widgets/chat_item_view.dart';
import 'package:anywork/src/features/conversation/timeline/widgets/timeline_attachments_view.dart';
import 'package:anywork/src/shared/studio_driver_keys.dart';
import 'package:anywork/src/shared/widgets/attachment_display.dart';
import 'package:anywork_client/acp_sessions.dart';
import 'package:anywork_client/models.dart';
import 'package:anywork_previews/src/features/conversation/timeline/previews/message_attachment_previews.dart';
import 'package:anywork_previews/src/features/conversation/timeline/previews/timeline_preview_fixtures.dart';
import 'package:flutter/gestures.dart' show PointerDeviceKind;
import 'package:flutter/services.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:material_ui/material_ui.dart';

import 'acp_components_support.dart';

final _bmp = attachmentPreviewBmp();
final _png = TimelinePreviewFixtures.imageBytes;

AttachmentRef _clipboard(String name, Uint8List bytes) => AttachmentRef(
  id: name,
  filename: name,
  mediaType: name.endsWith('.bmp') ? 'image/bmp' : 'image/png',
  modality: AttachmentModalityView.image,
  byteSize: bytes.length,
  previewBytes: bytes,
  source: AttachmentSource.bytes(name, bytes),
);

const _file = AttachmentRef(
  id: 'notes',
  filename: 'long-technical-notes-for-the-project.md',
  mediaType: 'text/markdown',
  modality: AttachmentModalityView.file,
  byteSize: 2048,
  source: AttachmentSource.localFile('/notes.md'),
);

Future<void> _loadImages(WidgetTester tester, Finder finder) async {
  final elements = finder.evaluate().toList();
  expect(elements, isNotEmpty);
  await tester.runAsync(() async {
    for (final element in elements) {
      await precacheImage((element.widget as Image).image, element);
    }
  });
  await tester.pumpAndSettle();
}

Finder _paintedImages(Finder parent) => find.descendant(
  of: parent,
  matching: find.byWidgetPredicate(
    (widget) => widget is RawImage && widget.image != null,
  ),
);

void main() {
  testWidgets('audio picker follows the local model capability', (
    tester,
  ) async {
    const audio = ModelInputCapabilityView(
      modality: ModelModalityView.audio,
      sources: [ModelInputSourceView.local],
      mediaTypes: ['audio/mpeg', 'audio/wav'],
    );
    const image = ModelInputCapabilityView(
      modality: ModelModalityView.image,
      sources: [ModelInputSourceView.local],
    );
    final picked = <ModelInputCapabilityView>[];
    for (final supported in [true, false]) {
      await tester.pumpWidget(
        acpTestApp(
          AttachmentMenu(
            enabled: true,
            localCapabilities: [image, if (supported) audio],
            remoteCapabilities: const [],
            onPickLocal: (inputs) async => picked.addAll(inputs),
            onAddUrl: () async {},
          ),
        ),
      );
      await tester.tap(find.byIcon(Icons.attach_file));
      await tester.pumpAndSettle();
      final entry = find.byIcon(Icons.graphic_eq);
      expect(entry, supported ? findsOneWidget : findsNothing);
      if (supported) {
        await tester.tap(entry);
        await tester.pumpAndSettle();
        expect(picked, [audio]);
      }
    }
  });

  testWidgets('audio draft keeps its name and remove action', (tester) async {
    String? removed;
    await tester.pumpWidget(
      acpTestApp(
        AttachmentReferenceRail(
          attachments: const [
            AttachmentRef(
              id: 'clip',
              filename: 'voice.wav',
              mediaType: 'audio/wav',
              modality: AttachmentModalityView.file,
              byteSize: 1024,
              source: AttachmentSource.localFile('/voice.wav'),
            ),
          ],
          enabled: true,
          onRemove: (id) => removed = id,
        ),
      ),
    );
    expect(find.byIcon(Icons.graphic_eq), findsOneWidget);
    expect(find.text('voice.wav'), findsOneWidget);
    await tester.tap(find.byIcon(Icons.close));
    expect(removed, 'clip');
  });

  testWidgets(
    'composer displays image-only squares and opens the gallery at the clicked image',
    (tester) async {
      final removed = <String>[];
      await tester.pumpWidget(
        acpTestApp(
          AttachmentReferenceRail(
            attachments: [
              _clipboard('first.bmp', _bmp),
              _clipboard('second.png', _png),
              const AttachmentRef(
                id: 'remote',
                filename: 'remote.png',
                mediaType: 'image/png',
                modality: AttachmentModalityView.image,
                source: AttachmentSource.remoteUrl(
                  'https://example.com/remote.png',
                ),
              ),
              _file,
            ],
            enabled: true,
            onRemove: removed.add,
          ),
        ),
      );
      final rail = find.byKey(StudioDriverKeys.attachmentDraftRail);
      await _loadImages(
        tester,
        find.descendant(of: rail, matching: find.byType(Image)),
      );
      final first = find.byKey(StudioDriverKeys.attachmentDraft('first.bmp'));
      final second = find.byKey(StudioDriverKeys.attachmentDraft('second.png'));
      expect(tester.getSize(first), const Size.square(60));
      expect(
        find.descendant(of: first, matching: find.byType(Text)),
        findsNothing,
      );
      expect(
        find.descendant(of: second, matching: find.byType(Text)),
        findsNothing,
      );
      expect(_paintedImages(rail), findsNWidgets(2));
      final mouse = await tester.createGesture(kind: PointerDeviceKind.mouse);
      await mouse.addPointer(location: tester.getCenter(first));
      await tester.pumpAndSettle();
      expect(find.byTooltip('first.bmp'), findsNothing);
      await mouse.removePointer();
      expect(find.text('remote.png'), findsOneWidget);
      expect(find.text('2.0 KB'), findsOneWidget);
      expect(
        tester
            .getTopLeft(find.byKey(StudioDriverKeys.attachmentDraft('notes')))
            .dy,
        greaterThan(tester.getBottomLeft(first).dy),
      );

      final remove = find.byKey(StudioDriverKeys.attachmentRemove('first.bmp'));
      expect(tester.getSize(remove), const Size.square(20));
      await tester.tap(remove);
      expect(removed, ['first.bmp']);
      expect(find.byType(InteractiveViewer), findsNothing);

      await tester.tap(second);
      await tester.pumpAndSettle();
      expect(find.text('2 / 2'), findsOneWidget);
      expect(find.text('second.png'), findsOneWidget);
      final viewer = tester.widget<InteractiveViewer>(
        find.byType(InteractiveViewer),
      );
      expect((viewer.minScale, viewer.maxScale), (0.5, 8.0));
      await tester.sendKeyEvent(LogicalKeyboardKey.arrowLeft);
      await tester.pumpAndSettle();
      expect(find.text('first.bmp'), findsOneWidget);
      expect(find.text('1 / 2'), findsOneWidget);
      await tester.tap(find.byIcon(Icons.chevron_right));
      await tester.pumpAndSettle();
      expect(find.text('second.png'), findsOneWidget);
      await tester.sendKeyEvent(LogicalKeyboardKey.escape);
      await tester.pumpAndSettle();
      expect(find.byType(InteractiveViewer), findsNothing);
      await tester.tap(second);
      await tester.pumpAndSettle();
      await tester.tapAt(const Offset(70, 65));
      await tester.pumpAndSettle();
      expect(find.byType(InteractiveViewer), findsNothing);
    },
  );

  testWidgets(
    'native user message reads bounded location imagery and retries without a tool card',
    (tester) async {
      final resources = TimelineImageResources(threadId: 'thread');
      addTearDown(resources.release);
      var fail = true;
      final reads = <String>[];
      final locationReads = <String>[];
      final item = ChatItemPresentation(
        id: 'user',
        authorId: 'user',
        type: 'text',
        compatibility: ChatItemCompatibility.current,
        bodies: const [],
        data: const {
          'attachments': [
            {
              'id': 'location',
              'filename': 'bounded.bmp',
              'mediaType': 'image/bmp',
              'modality': 'image',
              'storage': {
                'kind': 'location',
                'domain': 'workspace',
                'hasPreview': true,
              },
            },
            {
              'id': 'older',
              'filename': 'historical.png',
              'mediaType': 'image/png',
              'modality': 'image',
              'storage': {'kind': 'location', 'domain': 'workspace'},
            },
            {
              'id': 'file',
              'filename': 'notes.md',
              'mediaType': 'text/markdown',
              'modality': 'file',
            },
          ],
        },
      );
      await tester.pumpWidget(
        acpTestApp(
          ChatItemView(
            item: item,
            promptBubble: true,
            attachmentBuilder: (item) => TimelineAttachmentsConnector(
              item: item,
              resources: resources,
              isActive: () => true,
              readAttachment: (id) async {
                reads.add(id);
                if (fail) throw StateError('unreadable');
                return _png;
              },
              readLocation: (id) async {
                final first = !locationReads.contains(id);
                locationReads.add(id);
                return AttachmentLocationView(
                  domain: AttachmentDomain.workspace,
                  displayPath: '/display-only/$id',
                  localPath: id == 'location' && first
                      ? '/verified/original.bmp'
                      : null,
                );
              },
            ),
          ),
        ),
      );
      await tester.pumpAndSettle();
      expect(find.byType(TimelineLocationCard), findsNothing);
      expect(find.text('historical.png'), findsOneWidget);
      expect(find.text('notes.md'), findsOneWidget);
      expect(reads, ['location']);
      expect(locationReads, ['older']);
      fail = false;
      await tester.tap(
        find.byKey(StudioDriverKeys.timelineImageRetry('location')),
      );
      await tester.pumpAndSettle();
      await _loadImages(tester, find.byType(Image));
      expect(reads, ['location', 'location']);
      expect(_paintedImages(find.byType(AttachmentGallery)), findsOneWidget);
      expect(find.text('bounded.bmp'), findsNothing);
      expect(find.byIcon(Icons.more_horiz), findsNothing);
      final thumb = find.byKey(StudioDriverKeys.viewImageThumbnail('location'));
      final size = tester.getSize(thumb);
      expect(size.width, lessThanOrEqualTo(280));
      expect(size.height, lessThanOrEqualTo(220));
      expect(size.aspectRatio, closeTo(16 / 9, 0.03));
      await tester.tap(thumb);
      await tester.pumpAndSettle();
      expect(find.text('bounded.bmp'), findsOneWidget);
      expect(reads, ['location', 'location']);
      final reveal = find.byIcon(Icons.folder_open_outlined);
      expect(reveal, findsOneWidget);
      expect(locationReads, ['older', 'location']);
      await tester.tap(reveal);
      await tester.pumpAndSettle();
      expect(locationReads, ['older', 'location', 'location']);
      expect(
        reveal,
        findsNothing,
        reason: 'permission is rechecked before revealing',
      );
      await tester.pumpWidget(const SizedBox.shrink());
    },
  );

  testWidgets(
    'native pending bubble presents local BMP and clipboard previews in the same message grid',
    (tester) async {
      final directory = Directory.systemTemp.createTempSync(
        'attachment-gallery-',
      );
      addTearDown(() => directory.deleteSync(recursive: true));
      final file = File('${directory.path}/local.bmp')..writeAsBytesSync(_bmp);
      await tester.runAsync(() async {
        await tester.pumpWidget(
          acpTestApp(
            ComposerSubmissionList(
              submissions: [
                ComposerSubmission(
                  inputId: 'pending',
                  text: '',
                  phase: ComposerSubmissionPhase.sending,
                  attachments: [
                    AttachmentRef(
                      id: 'local',
                      filename: 'local.bmp',
                      mediaType: 'image/bmp',
                      modality: AttachmentModalityView.image,
                      source: AttachmentSource.localFile(file.path),
                    ),
                    _clipboard('clipboard.png', _png),
                  ],
                ),
              ],
              bodyBuilder: (_, text) => Text(text),
            ),
          ),
        );
        for (final element in find.byType(Image).evaluate()) {
          await precacheImage((element.widget as Image).image, element);
        }
      });
      final gallery = find.byType(AttachmentGallery);
      final thumbnails = find.byType(AttachmentThumbnail);
      expect(tester.getSize(thumbnails.first), const Size.square(112));
      final local =
          tester.widget<Image>(find.byType(Image).first).image as ResizeImage;
      expect(local.imageProvider, isA<FileImage>());
      await tester.pumpAndSettle();
      expect(_paintedImages(gallery), findsNWidgets(2));
      expect(find.text('local.bmp'), findsNothing);
      expect(find.byIcon(Icons.attach_file), findsNothing);
      expect(tester.getSize(thumbnails.first), const Size.square(112));
    },
  );

  testWidgets(
    'ACP protocol Image and image Blob Resource share a message gallery',
    (tester) async {
      // A narrow, tall BMP exposes decoders that cap only the width.
      const width = 64;
      const height = 2304;
      const pixelBytes = width * 3 * height;
      final tallBmp = Uint8List(54 + pixelBytes)..setRange(0, 54, _bmp);
      ByteData.sublistView(tallBmp)
        ..setUint32(2, tallBmp.length, Endian.little)
        ..setInt32(18, width, Endian.little)
        ..setInt32(22, height, Endian.little)
        ..setUint32(34, pixelBytes, Endian.little);
      final blob = mapAcpContentBlock(
        AcpEmbeddedResourceView(
          resource: AcpBlobResourceContentsView(
            uri: 'file:///bands.bmp',
            blob: base64Encode(tallBmp),
            mimeType: 'image/bmp',
          ),
        ),
        fallbackKey: 'blob',
      );
      await tester.pumpWidget(
        acpTestApp(
          AcpTimelineEntryView(
            item: AcpTimelineItemPresentation.userMessage(
              id: 'protocol-image',
              blocks: [
                AcpContentBlockPresentation.image(
                  cacheKey: 'image',
                  dataBase64: base64Encode(_png),
                  mimeType: 'image/png',
                  uri: 'file:///outdoor.png',
                ),
                blob,
              ],
            ),
          ),
        ),
      );
      await _loadImages(tester, find.byType(Image));
      expect(_paintedImages(find.byType(AttachmentGallery)), findsNWidgets(2));
      final blobThumbnail = _paintedImages(
        find.byType(AttachmentThumbnail).last,
      );
      expect(tester.widget<RawImage>(blobThumbnail).image!.height, 560);
      expect(find.text('bands.bmp'), findsNothing);
      await tester.tap(find.byType(AttachmentThumbnail).last);
      await tester.pumpAndSettle();
      expect(find.text('bands.bmp'), findsOneWidget);
      expect(find.text('2 / 2'), findsOneWidget);
      final viewer = find.byType(InteractiveViewer);
      await _loadImages(
        tester,
        find.descendant(of: viewer, matching: find.byType(Image)),
      );
      expect(
        tester.widget<RawImage>(_paintedImages(viewer)).image!.height,
        2048,
      );
    },
  );
}

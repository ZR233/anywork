import 'package:anywork/src/features/conversation/timeline/widgets/timeline_attachments_view.dart';
import 'package:anywork/src/features/conversation/timeline/state/chat_payload_reading.dart';
import 'package:anywork/src/features/conversation/timeline/state/timeline_file_presentation.dart';
import 'package:anywork/src/l10n/app_localizations.dart';
import 'package:anywork/src/features/conversation/acp/widgets/acp_content_block_view.dart';
import 'package:anywork_client/models.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:material_ui/material_ui.dart';

Widget _app(Widget child, {String locale = 'zh'}) => MaterialApp(
  locale: Locale(locale),
  localizationsDelegates: [
    AppLocalizations.delegate,
    ...GlobalMaterialLocalizations.delegates,
  ],
  supportedLocales: AppLocalizations.supportedLocales,
  home: Scaffold(body: child),
);

void main() {
  for (final domain in AttachmentDomain.values) {
    for (final location in [null, '/original/location.txt']) {
      testWidgets(
        'ACP receipt renders ${domain.name} location=$location without inventing local authority',
        (tester) async {
          await tester.pumpWidget(
            _app(
              AcpSubmittedAttachmentPill(
                attachment: AcpSubmittedAttachment(
                  slot: 0,
                  filename: 'location.txt',
                  mediaType: 'text/plain',
                  delivery: AcpAttachmentDelivery.locationLink,
                  domain: domain,
                  location: location,
                ),
              ),
            ),
          );
          expect(find.text('location.txt'), findsOneWidget);
          expect(find.text('位置引用 · ${domain.name}'), findsNothing);
          expect(
            find.byTooltip('未提供可打开路径'),
            location == null ? findsOneWidget : findsNothing,
          );
          if (location != null) expect(find.text(location), findsNothing);
          expect(find.byType(IconButton), findsNothing);
        },
      );
    }
  }

  for (final locale in ['zh', 'en']) {
    testWidgets(
      'missing Location path has one localized reason and a distinct action in $locale',
      (tester) async {
        await tester.pumpWidget(
          _app(
            TimelineAttachmentsView(
              attachments: const [
                ThreadAttachmentView(
                  id: 'missing',
                  filename: 'missing.txt',
                  modality: AttachmentModalityView.file,
                  mediaType: 'text/plain',
                  byteSize: null,
                  storage: LocationAttachmentStorage(AttachmentDomain.host),
                ),
              ],
              imageBuilder: (_) => throw StateError('must not read Location'),
            ),
            locale: locale,
          ),
        );
        final reason = locale == 'zh'
            ? '未提供可打开路径'
            : 'No accessible path is available';
        expect(find.text(reason), findsOneWidget);
        final button = tester.widget<IconButton>(find.byType(IconButton));
        expect(button.tooltip, locale == 'zh' ? '定位文件' : 'Show file location');
        expect(button.onPressed, isNull);
      },
    );
  }

  test(
    'Location preview marker is decoded and defaults to false for history',
    () {
      final attachments = chatAttachments([
        for (final flag in [true, false, null])
          {
            'id': 'image-$flag',
            'modality': 'image',
            'mediaType': 'image/bmp',
            'storage': {
              'kind': 'location',
              'domain': 'host',
              'hasPreview': ?flag,
            },
          },
      ]);
      expect(
        attachments.map(
          (a) => (a.storage as LocationAttachmentStorage).hasPreview,
        ),
        [true, false, false],
      );
    },
  );

  for (final domain in AttachmentDomain.values) {
    testWidgets(
      'Location ${domain.name} keeps its name and unreachable state without snapshot reads',
      (tester) async {
        var imageReads = 0;
        await tester.pumpWidget(
          _app(
            TimelineAttachmentsView(
              attachments: chatAttachments([
                {
                  'id': 'location',
                  'filename': '原图.png',
                  'modality': 'image',
                  'mediaType': 'image/png',
                  'storage': {'kind': 'location', 'domain': domain.name},
                },
              ]),
              errors: const {'location': '文件缺失或不可达'},
              imageBuilder: (_) {
                imageReads++;
                return const SizedBox();
              },
            ),
          ),
        );
        expect(find.text('位置引用 · ${domain.name}'), findsOneWidget);
        expect(find.text('原图.png'), findsOneWidget);
        expect(find.text('文件缺失或不可达'), findsOneWidget);
        expect(imageReads, 0);
        expect(
          tester.widget<IconButton>(find.byType(IconButton)).onPressed,
          isNull,
        );
      },
    );
  }

  testWidgets(
    'Location with an explicit host path uses the available reveal action',
    (tester) async {
      const file = TimelineFileEntry(
        filename: 'host.txt',
        localPath: '/host/host.txt',
        origin: TimelineFileOrigin.local,
        attachment: ThreadAttachmentView(
          id: 'host-file',
          filename: 'host.txt',
          modality: AttachmentModalityView.file,
          mediaType: 'text/plain',
          byteSize: null,
          storage: LocationAttachmentStorage(AttachmentDomain.host),
        ),
      );
      TimelineFileEntry? revealed;
      await tester.pumpWidget(
        _app(
          TimelineAttachmentsView(
            attachments: const [],
            files: const [file],
            imageBuilder: (_) =>
                throw StateError('Location must not read a snapshot'),
            onReveal: (value) => revealed = value,
          ),
        ),
      );
      expect(find.text('/host/host.txt'), findsOneWidget);
      expect(find.text('未提供可打开路径'), findsNothing);
      await tester.tap(find.byTooltip('定位文件'));
      expect(revealed, same(file));
    },
  );

  testWidgets(
    'Snapshot renders archived image without secondary description and allows saving',
    (tester) async {
      var imageReads = 0;
      var saves = 0;
      await tester.pumpWidget(
        _app(
          TimelineAttachmentsView(
            attachments: const [
              ThreadAttachmentView(
                id: 'snapshot',
                filename: '归档.png',
                modality: AttachmentModalityView.image,
                mediaType: 'image/png',
                byteSize: 12,
              ),
            ],
            files: const [
              TimelineFileEntry(
                filename: '归档.png',
                origin: TimelineFileOrigin.archive,
                attachment: ThreadAttachmentView(
                  id: 'snapshot',
                  filename: '归档.png',
                  modality: AttachmentModalityView.image,
                  mediaType: 'image/png',
                  byteSize: 12,
                ),
              ),
            ],
            imageBuilder: (_) {
              imageReads++;
              return const Text('归档预览');
            },
            onSave: (_) => saves++,
          ),
        ),
      );
      expect(find.text('快照'), findsNothing);
      expect(find.text('归档预览'), findsOneWidget);
      expect(imageReads, 1);
      final downloadButton = find.byIcon(Icons.download_outlined);
      expect(downloadButton, findsOneWidget);
      await tester.tap(downloadButton, warnIfMissed: false);
      expect(saves, 1);
    },
  );
}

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
              AcpSubmittedAttachmentCard(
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
          expect(find.text('位置引用 · ${domain.name}'), findsOneWidget);
          if (location == null) {
            expect(find.text('未提供可打开路径'), findsOneWidget);
          } else {
            expect(find.text(location), findsOneWidget);
            expect(find.text('未提供可打开路径'), findsNothing);
          }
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

  testWidgets(
    'ACP compact attachment keeps pending, Snapshot and fallback presentation distinct',
    (tester) async {
      const snapshot = AcpSubmittedAttachment(
        slot: 0,
        filename: '回执原图.png',
        mediaType: 'image/png',
        delivery: AcpAttachmentDelivery.direct,
        previewAttachmentId: 'preview',
      );
      await tester.pumpWidget(
        _app(
          const AcpSubmittedAttachmentCard(attachment: snapshot, pending: true),
        ),
      );
      expect(find.text('待确认'), findsOneWidget);
      expect(find.text('回执原图.png'), findsOneWidget);
      await tester.pumpWidget(
        _app(
          const AcpSubmittedAttachmentCard(
            attachment: snapshot,
            preview: Text('已归档预览'),
          ),
        ),
      );
      expect(find.text('待确认'), findsNothing);
      expect(find.text('快照'), findsOneWidget);
      expect(find.text('已归档预览'), findsOneWidget);
      await tester.pumpWidget(
        _app(
          const AcpSubmittedAttachmentCard(
            attachment: AcpSubmittedAttachment(
              slot: 0,
              filename: '回退文件.pdf',
              mediaType: 'application/pdf',
              delivery: AcpAttachmentDelivery.locationText,
              fallbackReason: AcpAttachmentFallbackReason.budget,
            ),
          ),
        ),
      );
      expect(find.text('位置引用'), findsOneWidget);
      expect(find.text('回退文件.pdf'), findsOneWidget);
      expect(find.text('超过直接接收预算'), findsOneWidget);
      expect(find.text('已归档预览'), findsNothing);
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
    'Snapshot renders archived image and save action with its storage label',
    (tester) async {
      var imageReads = 0;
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
            imageBuilder: (_) {
              imageReads++;
              return const Text('归档预览');
            },
            onSave: (_) {},
          ),
        ),
      );
      expect(find.text('快照'), findsOneWidget);
      expect(find.text('归档.png'), findsOneWidget);
      expect(find.text('归档预览'), findsOneWidget);
      expect(imageReads, 1);
      expect(
        tester
            .widget<IconButton>(
              find.ancestor(
                of: find.byIcon(Icons.more_horiz),
                matching: find.byType(IconButton),
              ),
            )
            .onPressed,
        isNotNull,
      );
    },
  );
}

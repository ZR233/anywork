import 'dart:io';

import 'package:anywork/src/features/conversation/timeline/connectors/timeline_media_connector.dart';
import 'package:anywork/src/features/conversation/timeline/state/timeline_image_resources.dart';
import 'package:anywork/src/l10n/app_localizations.dart';
import 'package:anywork/src/rust/api/studio/types/attachment.dart' as wire;
import 'package:anywork/src/rust/frb_generated.dart' show RustLibApi;
import 'package:anywork_client/studio_client.dart';
import 'package:anywork_client/lifecycle.dart';
import 'package:flutter/services.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:material_ui/material_ui.dart';

import '../support/chat_fixtures.dart';
import '../support/frb_test_lifecycle.dart';
import '../support/pump_client_future.dart';

// Only the generated API and platform action are substituted. History decoding,
// Client query lifetime, FRB mapping and the production connector are real.
final class _Api implements RustLibApi {
  late wire.BridgeThreadAttachmentLocation location;
  final requests = <(String, String)>[];
  @override
  Future<wire.BridgeThreadAttachmentLocation?>
  crateApiStudioHandlersAttachmentThreadAttachmentLocation({
    required String threadId,
    required String attachmentId,
  }) async {
    requests.add((threadId, attachmentId));
    return location;
  }

  @override
  dynamic noSuchMethod(Invocation invocation) => throw StateError(
    'Location must not read snapshot bytes: ${invocation.memberName}',
  );
}

Widget _app(Widget child) => MaterialApp(
  locale: const Locale('zh'),
  localizationsDelegates: [
    AppLocalizations.delegate,
    ...GlobalMaterialLocalizations.delegates,
  ],
  supportedLocales: AppLocalizations.supportedLocales,
  home: Scaffold(body: child),
);

void main() {
  for (final domain in AttachmentDomain.values) {
    for (final reachable in [true, false]) {
      testWidgets(
        'Native historical ${domain.name} Location uses backend projection, reachable=$reachable',
        (tester) async {
          final directory = await tester.runAsync(
            () => Directory.systemTemp.createTemp('history-location-'),
          );
          final file = File('${directory!.path}/history.txt');
          await tester.runAsync(() => file.writeAsString('original'));
          addTearDown(() async {
            await directory.delete(recursive: true);
          });
          final path = domain == AttachmentDomain.host
              ? file.path
              : '/workspace/original/history.txt';
          final api = _Api()
            ..location = wire.BridgeThreadAttachmentLocation(
              domain: wire.BridgeAttachmentDomain.values[domain.index],
              displayPath: path,
              localPath: reachable ? file.path : null,
            );
          final transport = TestFrbStudioTransport(mockApi: api);
          final scope = ClientScope(owner: 'history-location');
          final client = AnyworkClient(
            transport: transport,
            clientId: 'location-test',
            scope: scope,
          );
          final images = TimelineImageResources(threadId: 'history-thread');
          addTearDown(() async {
            await tester.pumpWidget(const SizedBox.shrink());
            images.release();
            final report = await pumpClientFuture(
              tester,
              client.close(
                budget: ClientCloseBudget(const Duration(seconds: 5)),
              ),
              'location client close',
            );
            expect(report.complete, isTrue);
          });
          const channel = MethodChannel('io.github.zr233.anywork/file_dialogs');
          final reveals = <String>[];
          final messenger =
              TestDefaultBinaryMessengerBinding.instance.defaultBinaryMessenger;
          messenger.setMockMethodCallHandler(channel, (call) async {
            expect(call.method, 'revealFile');
            reveals.add(call.arguments as String);
            return null;
          });
          addTearDown(() => messenger.setMockMethodCallHandler(channel, null));
          final item = chatPresentation(
            'original-history-row',
            type: 'text',
            data: {
              'text': 'historical input',
              'attachments': [
                {
                  'id': 'owned-attachment',
                  'filename': 'history.txt',
                  'modality': 'file',
                  'mediaType': 'text/plain',
                  'storage': {'kind': 'location', 'domain': domain.name},
                },
              ],
            },
          );
          await tester.pumpWidget(
            _app(
              TimelineAttachmentsConnector(
                item: item,
                resources: images,
                readAttachment: (id) =>
                    client.readAttachmentBytes('history-thread', id),
                readLocation: (id) =>
                    client.threadAttachmentLocation('history-thread', id),
                isActive: () => true,
              ),
            ),
          );
          await tester.pumpAndSettle();
          expect(api.requests, [('history-thread', 'owned-attachment')]);
          expect(find.text('位置引用 · ${domain.name}'), findsOneWidget);
          expect(find.text(path), findsOneWidget);
          final locate = find.byWidgetPredicate(
            (widget) => widget is IconButton && widget.tooltip == '定位文件',
          );
          if (reachable && domain == AttachmentDomain.host) {
            expect(tester.widget<IconButton>(locate).onPressed, isNotNull);
            // Await the actual production button action in the real IO zone.
            // Widget FakeAsync cannot drive File.exists completion itself.
            final action =
                tester.widget<IconButton>(locate).onPressed!
                    as Future<void> Function();
            await tester.runAsync(action);
            await tester.pumpAndSettle();
            expect(
              api.requests,
              hasLength(2),
              reason: 'The real locate action must re-query backend authority',
            );
            expect(
              find.text('无法定位文件'),
              findsNothing,
              reason: 'The platform action must not fail before reveal',
            );
            expect(reveals, [file.path]);
            expect(api.requests, hasLength(2));
            // The file still exists, but the backend no longer grants a local path.
            api.location = wire.BridgeThreadAttachmentLocation(
              domain: wire.BridgeAttachmentDomain.host,
              displayPath: path,
            );
            await tester.pumpAndSettle();
            await pumpClientUntil(
              tester,
              () => tester.widget<IconButton>(locate).onPressed != null,
              'fresh location projection rendered',
            );
            final recheck =
                tester.widget<IconButton>(locate).onPressed!
                    as Future<void> Function();
            await tester.runAsync(recheck);
            await pumpClientUntil(
              tester,
              () => find.text('文件缺失或当前设备不可达').evaluate().isNotEmpty,
              'revoked backend location rendered',
            );
            expect(api.requests, hasLength(3));
            expect(reveals, [file.path]);
            expect(find.text('文件缺失或当前设备不可达'), findsOneWidget);
            expect(tester.widget<IconButton>(locate).onPressed, isNull);
          } else {
            expect(tester.widget<IconButton>(locate).onPressed, isNull);
            expect(
              find.text('文件缺失或当前设备不可达'),
              reachable ? findsNothing : findsOneWidget,
            );
            expect(reveals, isEmpty);
          }
        },
      );
    }
  }
}

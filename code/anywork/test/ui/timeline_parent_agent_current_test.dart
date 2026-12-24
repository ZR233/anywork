import 'dart:ui' show PointerDeviceKind;

import 'package:anywork/src/app/theme/material3_theme.dart';
import 'package:anywork/src/features/conversation/timeline/state/chat_item_presentation.dart';
import 'package:anywork/src/features/conversation/timeline/state/timeline_feed_projection.dart';
import 'package:anywork/src/features/conversation/timeline/widgets/chat_item_view.dart';
import 'package:anywork/src/l10n/app_localizations.dart';
import 'package:anywork/src/shared/studio_driver_keys.dart';
import 'package:anywork_client/models.dart';
import 'package:flutter/services.dart';
import 'package:material_ui/material_ui.dart';
import 'package:flutter_test/flutter_test.dart';

ChatItemPresentation _message(String id, String channel) =>
    chatItemPresentationOf(
      timelineFeedMessage(
        TimelineUserMessage(
          id: id,
          seq: 1,
          channel: channel,
          text: '家长消息',
          attachments: const [],
        ),
      ),
    )!;

Widget _host(
  ChatItemPresentation item, {
  required Widget Function(String, String) bodyBuilder,
  Widget Function(ChatItemPresentation)? attachmentBuilder,
}) => MaterialApp(
  theme: pureStudioTheme(),
  locale: const Locale('zh'),
  localizationsDelegates: [
    AppLocalizations.delegate,
    ...GlobalMaterialLocalizations.delegates,
  ],
  supportedLocales: AppLocalizations.supportedLocales,
  home: Scaffold(
    body: ChatItemView(
      item: item,
      bodyBuilder: bodyBuilder,
      attachmentBuilder: attachmentBuilder,
    ),
  ),
);

void main() {
  testWidgets(
    'parent channel renders a parent badge and user channel has none',
    (tester) async {
      final trustedItem = _message('trusted-parent', 'parentAgent');
      expect(trustedItem.authorId, 'parentAgent');
      await tester.pumpWidget(
        _host(
          trustedItem,
          bodyBuilder: (id, text) {
            expect(text, '家长消息');
            return Text('$id:$text');
          },
        ),
      );
      expect(
        find.byKey(StudioDriverKeys.parentAgentLabel('trusted-parent')),
        findsOneWidget,
      );
      expect(find.textContaining('家长消息'), findsOneWidget);

      final untrustedItem = _message('untrusted-parent', 'user');
      expect(untrustedItem.authorId, 'user');
      await tester.pumpWidget(
        _host(untrustedItem, bodyBuilder: (_, text) => Text(text)),
      );
      expect(
        find.byKey(StudioDriverKeys.parentAgentLabel('untrusted-parent')),
        findsNothing,
      );
      expect(tester.takeException(), isNull);
    },
  );
  testWidgets(
    'user message copies only its public text and keeps attachments',
    (tester) async {
      String? copied;
      final messenger =
          TestDefaultBinaryMessengerBinding.instance.defaultBinaryMessenger;
      messenger.setMockMethodCallHandler(SystemChannels.platform, (call) async {
        if (call.method == 'Clipboard.setData') {
          copied = (call.arguments as Map)['text'] as String?;
        }
        return null;
      });
      addTearDown(
        () => messenger.setMockMethodCallHandler(SystemChannels.platform, null),
      );

      for (final text in ['Public prompt', '']) {
        final item = chatItemPresentationOf(
          timelineFeedMessage(
            TimelineUserMessage(
              id: 'msg:1',
              seq: 1,
              channel: 'user',
              text: text,
              attachments: const [
                {
                  'id': 'original-image',
                  'threadId': 'thread',
                  'modality': 'image',
                  'mediaType': 'image/png',
                  'filename': 'original.png',
                  'byteSize': 31,
                },
              ],
            ),
          ),
        )!;
        await tester.pumpWidget(
          _host(
            item,
            bodyBuilder: (_, body) => Text(body),
            attachmentBuilder: (item) => Text(item.attachments.single.id),
          ),
        );
        expect(find.text('original-image'), findsOneWidget);
        final copy = find.byKey(
          StudioDriverKeys.timelineContentCopyWindow('msg:1', 'body'),
        );
        if (text.isEmpty) {
          expect(copy, findsNothing);
        } else {
          expect(find.text(text), findsOneWidget);
          final mouse = await tester.createGesture(
            kind: PointerDeviceKind.mouse,
          );
          await mouse.addPointer(location: tester.getCenter(find.text(text)));
          await tester.pumpAndSettle();
          await tester.tap(copy);
          await mouse.removePointer();
          await tester.pump();
          expect(copied, text);
        }
        expect(tester.takeException(), isNull);
      }
    },
  );
}
